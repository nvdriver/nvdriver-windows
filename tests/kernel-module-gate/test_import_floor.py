#!/usr/bin/env python3
"""Every kernel import must exist on the oldest Windows build the INF installs on.

`kernel-wddm/defs/import-floor.csv` records, for each name in the WDK-less import
libraries, the lowest Windows 10 build whose `ntoskrnl.exe` / `HAL.dll` export table was
checked for it. A driver that imports a newer export does not load on an older build.

[A] The rows come from the export tables of Microsoft binaries fetched from the public
Microsoft symbol server and read offline. No Microsoft file is stored in this repository.
  ntoskrnl.exe 10.0.17763.1     sha256 1bb29ea42923e145d74a74c802a46f5debcfcba218166e75503cf0f041760acb
  ntoskrnl.exe 10.0.17763.9623  sha256 f27bf2a1b12e6e18c0f03b4cd1888a9576981ec5ec6cfcb9407725c8867b5686
  ntoskrnl.exe 10.0.18362.418   sha256 bf8b1023243dd8764d2b71a9156b782b4b84c61509c8d7edceb062ff798715b5
  ntoskrnl.exe 10.0.18362.2274  sha256 96880d2301204dd76b315ab35ae17e962ac20a169870bcdc397a2465c06cfd90
  ntoskrnl.exe 10.0.19041.264   sha256 c95935ab90796a0707027d87ab3beb018a366df653d340f29283cb7066d9124e
  ntoskrnl.exe 10.0.19041.6392  sha256 1c53302f17112b1a2cfd589e96439b0e69027a83cee3b6474c2ffcb67de5d92b
  hal.dll      10.0.17763.10000 sha256 14811de84442a389e1dd4a41269f7e8d4a3f145452354be78684245388915ab0
  hal.dll      10.0.18362.592   sha256 32d84993bb1b3593d939e9f2859314501090d372d62f732ab29bd1857bd0e103
  hal.dll      10.0.19041.7660  sha256 14ed446f9f323d6a22d9bb756c4b7a73dc37b43636a307b75b2b147772bacba2
"""

from __future__ import annotations

import struct
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools"), str(Path(__file__).resolve().parent)]

from _pe64_reader import parse_pe64
from check_kernel_module import audit_import_floor, inf_min_build, load_import_floor
from test_ntoskrnl_def import DEF, HAL_DEF, def_exports

DEFS = {"ntoskrnl.exe": DEF, "hal.dll": HAL_DEF}
FLOOR = {("ntoskrnl.exe", "ExAllocatePool2"): 19041, ("ntoskrnl.exe", "DbgPrintEx"): 17763}


def imports_of(
    *tables, moved: dict[int, int] | None = None, last: str = "directory", cut: int = 0, by: str = "file"
) -> dict[str, list[str]]:
    """What `parse_pe64` reads from a PE32+ file with these `(dll, entries)` import tables.

    An entry is a name, or the raw value of an entry that leads to no name. `moved[i]` adds to the
    address of thunk table `i`. The only section is 0x1000 to 0x2000, its data ends early, and the
    file goes on with a decoy where RVA 0x1F00 would be. `cut` takes bytes off the end of the
    section, where the `last` part lies: from the `file`, or only from the `raw` or `virtual` size
    in the header, so that the file still holds them.
    """
    names, at = b"", {}
    for dll, entries in tables:
        for text in (dll, *(e for e in entries if isinstance(e, str))):
            at[text] = len(names)
            names += b"\0\0" + text.encode() + b"\0"
    size = {"names": len(names), "thunks": sum(8 * len(e) + 8 for _, e in tables), "directory": 20 * len(tables) + 20}
    order, start, end = sorted(size, key=lambda part: part == last), {}, 0x1000
    for part in order:
        start[part] = end
        end += size[part]
    thunks, rows = b"", b""
    for i, (dll, entries) in enumerate(tables):
        rva = start["thunks"] + len(thunks) + (moved or {}).get(i, 0)
        rows += struct.pack("<IIIII", rva, 0, 0, start["names"] + at[dll] + 2, rva)
        values = (start["names"] + at[e] if isinstance(e, str) else e for e in entries)
        thunks += struct.pack(f"<{len(entries) + 1}Q", *values, 0)
    parts = {"names": names, "thunks": thunks, "directory": rows + bytes(20)}
    data = b"".join(parts[part] for part in order)
    raw, virtual = len(data) - cut * (by == "raw"), len(data) - cut if by == "virtual" else 0x1000
    head = bytearray(0x200)
    head[:2], head[0x40:0x44] = b"MZ", b"PE\0\0"
    struct.pack_into("<I", head, 0x3C, 0x40)
    struct.pack_into("<HHIIIHH", head, 0x44, 0x8664, 1, 0, 0, 0, 0xF0, 0x22)
    struct.pack_into("<H", head, 0x58, 0x20B)
    struct.pack_into("<I", head, 0x58 + 108, 16)
    struct.pack_into("<II", head, 0x58 + 120, start["directory"], size["directory"])
    struct.pack_into("<8sIIII", head, 0x58 + 0xF0, b".idata", virtual, 0x1000, raw, 0x200)
    file = bytes(head) + data
    file = file[: len(file) - cut] if by == "file" and cut else file.ljust(0x200 + 0xF00, b"\0") + b"\0\0DbgPrintEx\0"
    with tempfile.TemporaryDirectory() as folder:
        image = Path(folder) / "test.sys"
        image.write_bytes(file)
        return parse_pe64(image).imports


class ImportFloorTests(unittest.TestCase):
    def test_table_rows_are_exactly_the_names_of_the_import_libraries(self) -> None:
        declared = {(dll, n) for dll, f in DEFS.items() for n in def_exports(f.read_text(encoding="utf-8"))}
        self.assertEqual(set(load_import_floor()), declared)

    def test_the_row_that_sets_the_floor(self) -> None:
        self.assertEqual(load_import_floor()["ntoskrnl.exe", "ExAllocatePool2"], 19041)

    def test_inf_installs_only_where_every_import_exists(self) -> None:
        newest = max(load_import_floor().items(), key=lambda item: item[1])
        self.assertLessEqual(newest[1], inf_min_build(), f"{newest[0]} is newer than the INF floor")

    def _inf_floor(self, targets: str, *sections: str) -> int:
        text = f"[Manufacturer]\n%P% = M{targets}\n" + "".join(f"[M.{s}]\n" for s in sections)
        with tempfile.TemporaryDirectory() as folder:
            inf = Path(folder) / "test.inf"
            inf.write_text(text, encoding="utf-8")
            return inf_min_build(inf)

    def test_inf_floor_is_the_lowest_build_of_all_targets(self) -> None:
        old, new = "NTamd64.10.0...19041", "NTamd64.10.0...22000"
        self.assertEqual(self._inf_floor(f",{new}, {old} ; comment", old, new), 19041)
        self.assertEqual(self._inf_floor(f",{old.lower()}", old), 19041)

    def test_rejects_an_inf_target_whose_lowest_build_is_unknown(self) -> None:
        known = "NTamd64.10.0...19041"
        for other in ("NTamd64", "NTamd64.10.0", "NTamd64.10.0.3..17763", f"{known}.1", "NTx86"):
            with self.subTest(other), self.assertRaisesRegex(ValueError, "cannot tell which Windows"):
                self._inf_floor(f",{known},{other}", known, other)
        # No target at all, a listed section that is missing, and one that no target lists.
        for targets, *sections in (("",), (f",{known}",), (f",{known}", known, "NTamd64")):
            with self.subTest(sections), self.assertRaisesRegex(ValueError, "cannot tell which Windows"):
                self._inf_floor(targets, *sections)

    def test_rejects_a_duplicate_row_and_an_inf_without_manufacturer(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            table, inf = Path(folder) / "t.csv", Path(folder) / "t.inf"
            table.write_text("dll,symbol,min_build\nHAL.dll,F,1\nhal.dll,F,2\n", encoding="utf-8")
            inf.write_text("[Version]\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate"):
                load_import_floor(table)
            with self.assertRaisesRegex(ValueError, "no .Manufacturer. entry"):
                inf_min_build(inf)

    def test_accepts_imports_at_or_below_the_inf_floor(self) -> None:
        imports = {"ntoskrnl.exe": ["ExAllocatePool2", "DbgPrintEx"]}
        self.assertEqual(audit_import_floor(imports, FLOOR, 19041), [])

    def test_rejects_an_import_newer_than_the_inf_floor(self) -> None:
        errors = audit_import_floor({"ntoskrnl.exe": ["ExAllocatePool2"]}, FLOOR, 17763)
        self.assertEqual(
            errors,
            ["import ntoskrnl.exe!ExAllocatePool2 needs Windows build 19041, "
             "but the INF installs from build 17763"],
        )

    def test_rejects_an_import_without_a_row(self) -> None:
        errors = audit_import_floor({"ntoskrnl.exe": ["ExAllocatePool3"]}, FLOOR, 19041)
        self.assertTrue(any("ExAllocatePool3 has no row" in e for e in errors), errors)

    def test_rejects_ordinal_imports(self) -> None:
        errors = audit_import_floor({"ntoskrnl.exe": ["ordinal#7"]}, FLOOR, 19041)
        self.assertTrue(any("import by ordinal" in e for e in errors), errors)

    def test_fails_closed_on_an_unreadable_import_table(self) -> None:
        for imports in ({}, {"ntoskrnl.exe": []}, {"HAL.dll": ["KeStallExecutionProcessor"]}):
            errors = audit_import_floor(imports, FLOOR, 19041)
            self.assertTrue(any("no ntoskrnl.exe imports" in e for e in errors), (imports, errors))
        errors = audit_import_floor({"ntoskrnl.exe": ["DbgPrintEx"], "HAL.dll": []}, FLOOR, 19041)
        self.assertEqual(errors, ["import table of HAL.dll is empty or unreadable"])

    def test_rejects_an_import_whose_name_cannot_be_read(self) -> None:
        good = ("HAL.dll", ["KeStallExecutionProcessor"])
        for last in ("directory", "thunks", "names"):
            imports = imports_of(("ntoskrnl.exe", ["DbgPrintEx"]), good, last=last)
            self.assertEqual(imports, {"ntoskrnl.exe": ["DbgPrintEx"], "HAL.dll": good[1]})
        # Outside the section, behind its data, and above 32 bits with a low half that leads to DbgPrintEx.
        for entry in (0x9000, 0x1F00, 0x100_0000_100F):
            with self.subTest(hex(entry)):
                errors = audit_import_floor(imports_of(("ntoskrnl.exe", ["DbgPrintEx", entry])), FLOOR, 19041)
                self.assertEqual(
                    errors,
                    [f"import ntoskrnl.exe!unmapped#{entry:#x} has a name that cannot be read from the image"],
                )

    def test_reads_every_import_table_of_the_same_dll(self) -> None:
        imports = imports_of(("ntoskrnl.exe", ["ExAllocatePool2"]), ("ntoskrnl.exe", ["DbgPrintEx"]))
        self.assertEqual(imports, {"ntoskrnl.exe": ["ExAllocatePool2", "DbgPrintEx"]})

    def test_keeps_an_ordinal_and_a_table_without_a_readable_dll_name(self) -> None:
        tables = (("ntoskrnl.exe", ["DbgPrintEx"]), ("HAL.dll", [1 << 63 | 7]))
        for cut, dll in ((0, "HAL.dll"), (1, "<unknown>")):  # the cut takes the end mark of "HAL.dll"
            for by in ("file", "raw", "virtual"):
                with self.subTest(dll, by=by):
                    imports = imports_of(*tables, last="names", cut=cut, by=by)
                    self.assertEqual(imports, {"ntoskrnl.exe": ["DbgPrintEx"], dll: ["ordinal#7"]})

    def test_refuses_an_import_table_outside_the_section_data(self) -> None:
        one, two = ("ntoskrnl.exe", ["DbgPrintEx"]), ("ntoskrnl.exe", ["ExAllocatePool2"])
        for tables, bad in (((one,), 0), ((one, two), 0), ((one, two), 1)):
            for distance in (0x4000, 0x800):  # outside the section, behind its data
                with self.subTest(tables=len(tables), bad=bad, distance=hex(distance)):
                    with self.assertRaisesRegex(ValueError, "cannot read an import table of ntoskrnl.exe to its end"):
                        imports_of(*tables, moved={bad: distance})

    def test_never_reads_on_behind_the_section_data(self) -> None:
        tables = (("ntoskrnl.exe", ["ExAllocatePool2"]), ("ntoskrnl.exe", ["DbgPrintEx"]))
        for by in ("file", "raw", "virtual"):
            # A part of the end mark, all of it, and with it a part or all of the last row or table.
            for last, cuts, message in (
                ("directory", (4, 20, 24, 40, 60), "cannot read the import directory to its end"),
                ("thunks", (4, 8, 12, 16), "cannot read an import table of ntoskrnl.exe to its end"),
            ):
                for cut in cuts:
                    with self.subTest(by=by, last=last, cut=cut), self.assertRaisesRegex(ValueError, message):
                        imports_of(*tables, last=last, cut=cut, by=by)
            # The end mark of the last name, and with it "Ex".
            for cut in (1, 3):
                with self.subTest(by=by, last="names", cut=cut):
                    errors = audit_import_floor(imports_of(*tables, last="names", cut=cut, by=by), FLOOR, 19041)
                    self.assertEqual(len(errors), 1, errors)
                    self.assertRegex(errors[0], "ntoskrnl.exe!unmapped#0x[0-9a-f]{4} has a name that cannot be read")


if __name__ == "__main__":
    unittest.main()
