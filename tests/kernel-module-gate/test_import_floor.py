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

import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools"), str(Path(__file__).resolve().parent)]

from check_kernel_module import audit_import_floor, inf_min_build, load_import_floor
from test_ntoskrnl_def import DEF, HAL_DEF, def_exports

DEFS = {"ntoskrnl.exe": DEF, "hal.dll": HAL_DEF}
FLOOR = {("ntoskrnl.exe", "ExAllocatePool2"): 19041, ("ntoskrnl.exe", "DbgPrintEx"): 17763}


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


if __name__ == "__main__":
    unittest.main()
