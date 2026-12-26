"""Synthetic offline tests for stage_gsp_firmware.py (R617 + R620/R621 & OEM DriverStore discovery)."""

from __future__ import annotations

import hashlib
import struct
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

import stage_gsp_firmware as stager


def build_synthetic_pe(text_bytes: bytes, rdata_bytes: bytes, image_base: int = 0x140000000) -> bytes:
    """Constructs a minimal valid PE32+ image with `.text` (RVA 0x1000) and `.rdata` (RVA 0x2000)."""
    text_raw = 0x400
    text_rsz = max((len(text_bytes) + 0x1FF) & ~0x1FF, 0x200)
    rdata_raw = text_raw + text_rsz
    rdata_rsz = max((len(rdata_bytes) + 0x1FF) & ~0x1FF, 0x200)

    buf = bytearray(rdata_raw + rdata_rsz)
    buf[0:2] = b"MZ"
    pe_off = 0x80
    struct.pack_into("<I", buf, 0x3C, pe_off)
    buf[pe_off : pe_off + 4] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", buf, pe_off + 4, 0x8664, 2, 0, 0, 0, 0xF0, 0x22)
    opt_off = pe_off + 24
    struct.pack_into("<H", buf, opt_off, 0x20B)
    struct.pack_into("<Q", buf, opt_off + 24, image_base)

    sec_off = opt_off + 0xF0
    buf[sec_off : sec_off + 8] = b".text\0\0\0"
    struct.pack_into("<IIII", buf, sec_off + 8, max(len(text_bytes), 0x1000), 0x1000, text_rsz, text_raw)
    buf[sec_off + 40 : sec_off + 48] = b".rdata\0\0"
    struct.pack_into("<IIII", buf, sec_off + 48, max(len(rdata_bytes), 0x1000), 0x2000, rdata_rsz, rdata_raw)

    buf[text_raw : text_raw + len(text_bytes)] = text_bytes
    buf[rdata_raw : rdata_raw + len(rdata_bytes)] = rdata_bytes
    return bytes(buf)


def pack_bindata_archive(rdata: bytearray, rdata_va: int, entries: list[tuple[int, bytes]]) -> int:
    """Appends uncompressed BINDATA_STORAGE + BINDATA_ARCHIVE into `rdata` and returns archive VA."""
    storages: list[tuple[int, int]] = []
    for label, payload in entries:
        data_va = rdata_va + len(rdata)
        rdata.extend(payload)
        while len(rdata) % 8 != 0:
            rdata.append(0)
        sto_va = rdata_va + len(rdata)
        rdata.extend(struct.pack("<IIQI", len(payload), len(payload), data_va, 0))
        storages.append((label, sto_va))

    arch_va = rdata_va + len(rdata)
    rdata.extend(struct.pack("<II", len(storages), 0))
    for label, sto_va in storages:
        rdata.extend(struct.pack("<IIQ", label, 0, sto_va))
    return arch_va


class StageGspFirmwareTests(unittest.TestCase):
    def _build_pe_for_variant(self, r617: bool) -> stager.PeImage:
        image_base = 0x140000000
        text_va = image_base + 0x1000
        rdata_va = image_base + 0x2000
        rdata = bytearray()

        fmc_img = b"\xAA" * 512
        fmc_arch_va = pack_bindata_archive(
            rdata,
            rdata_va,
            [
                (0x23, fmc_img),
                (0x17, hashlib.sha384(fmc_img).digest()),
                (0x34, b"\xBB" * 97),
                (0x39, b"\xCC" * 96),
            ],
        )

        bl_desc = struct.pack("<I", 6) + b"\x00" * 0x30
        bl_img = b"\xDD" * 0x10000
        bl_arch_va = pack_bindata_archive(
            rdata,
            rdata_va,
            [(0x14, bl_desc), (0x25, b"\x11" * 48), (0x13, b"\x22" * 64), (0x27, bl_img)],
        )

        other_bl_arch_va = pack_bindata_archive(
            rdata,
            rdata_va,
            [(0x14, bl_desc), (0x25, b"\x33" * 48), (0x13, b"\x44" * 64), (0x27, b"\xEE" * 0x10000)],
        )

        text = bytearray(0x400)
        fmc_stub_va = text_va + 0x10
        text[0x10:0x18] = b"\x48\x8d\x05" + struct.pack("<i", fmc_arch_va - (fmc_stub_va + 7)) + b"\xc3"

        bl_stub_va = text_va + 0x20
        text[0x20:0x28] = b"\x48\x8d\x05" + struct.pack("<i", bl_arch_va - (bl_stub_va + 7)) + b"\xc3"

        other_bl_stub_va = text_va + 0x30
        text[0x30:0x38] = b"\x48\x8d\x05" + struct.pack("<i", other_bl_arch_va - (other_bl_stub_va + 7)) + b"\xc3"

        if r617:
            p = 0x80
            text[p : p + 17] = b"\x8d\x41\xe5\x83\xf8\x04\x76\x09\x83\xfa\x02\x75\x49\x85\xc9\x75\x45"
            lea_off = p + 17
            lea_va = text_va + lea_off
            text[lea_off : lea_off + 7] = b"\x48\x8d\x05" + struct.pack("<i", fmc_stub_va - (lea_va + 7))
            text[lea_off + 7 : lea_off + 14] = b"\x49\x89\x81" + struct.pack("<I", 0x7B0)

            p2 = 0x120
            text[p2 : p2 + 6] = b"\x8d\x41\xff\x83\xf8\x04"
            lea2_off = p2 + 6
            lea2_va = text_va + lea2_off
            text[lea2_off : lea2_off + 7] = b"\x48\x8d\x05" + struct.pack("<i", bl_stub_va - (lea2_va + 7))
            text[lea2_off + 7 : lea2_off + 9] = b"\x76\x07"
            fall_off = lea2_off + 9
            fall_va = text_va + fall_off
            text[fall_off : fall_off + 7] = b"\x48\x8d\x05" + struct.pack("<i", other_bl_stub_va - (fall_va + 7))
            text[fall_off + 7 : fall_off + 14] = b"\x49\x89\x81" + struct.pack("<I", 0x778)
        else:
            p = 0x80
            text[p : p + 5] = b"\xff\xc8\x83\xf8\x04"
            lea_off = p + 5
            lea_va = text_va + lea_off
            text[lea_off : lea_off + 7] = b"\x48\x8d\x05" + struct.pack("<i", fmc_stub_va - (lea_va + 7))
            text[lea_off + 7 : lea_off + 14] = b"\x49\x89\x81" + struct.pack("<I", 0x7D0)

            p2 = 0x120
            text[p2 : p2 + 5] = b"\xff\xc8\x83\xf8\x04"
            lea2_off = p2 + 5
            lea2_va = text_va + lea2_off
            text[lea2_off : lea2_off + 7] = b"\x48\x8d\x05" + struct.pack("<i", bl_stub_va - (lea2_va + 7))
            text[lea2_off + 7 : lea2_off + 14] = b"\x49\x89\x81" + struct.pack("<I", 0x790)

        return stager.PeImage(build_synthetic_pe(bytes(text), bytes(rdata), image_base))

    def test_finds_r620_gb202_hal_archives(self) -> None:
        pe = self._build_pe_for_variant(r617=False)
        fmc, bl = stager.find_gb202_hal_archives(pe)
        self.assertEqual(fmc[0x23], b"\xAA" * 512)
        self.assertEqual(bl[0x27], b"\xDD" * 0x10000)

    def test_finds_r617_gb202_hal_archives(self) -> None:
        pe = self._build_pe_for_variant(r617=True)
        fmc, bl = stager.find_gb202_hal_archives(pe)
        self.assertEqual(fmc[0x23], b"\xAA" * 512)
        self.assertEqual(bl[0x27], b"\xDD" * 0x10000)

    def test_locate_driver_store_discovers_oem_and_skips_nvdimm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            nvdimm = Path(tmp) / "nvdimm.inf_amd64_1111111111111111"
            nvdimm.mkdir()
            (nvdimm / "nvdimm.sys").write_bytes(b"inbox")

            oem = Path(tmp) / "nvmdi.inf_amd64_3990df11758b8744"
            oem.mkdir()
            (oem / "gsp_ga10x.bin").write_bytes(b"gsp")
            (oem / "nvlddmkm.sys").write_bytes(b"sys")

            found = stager.locate_driver_store(None, repo_root=tmp)
            self.assertEqual(found, oem)

    def test_check_nvucodes_accepts_a_valid_header_and_rejects_bad_ones(self) -> None:
        header = b"NVUCODES" + struct.pack("<IIQ", 1, 2, 0x1122334455667788)
        good = header + bytes(2 * 24)
        self.assertEqual(stager.check_nvucodes(good), (2, 0x1122334455667788))
        with self.assertRaises(ValueError):
            stager.check_nvucodes(b"NOTUCODE" + good[8:])
        with self.assertRaises(ValueError):
            stager.check_nvucodes(header + bytes(24))  # second entry missing
        with self.assertRaises(ValueError):
            stager.check_nvucodes(b"NVUCODES" + struct.pack("<IIQ", 2, 2, 0) + bytes(48))

    def _run_main_with_store(self, store: Path, out: Path, extra: list[str]) -> None:
        archives = ({0x23: b"a", 0x17: b"b", 0x34: b"c", 0x39: b"d"}, {0x14: bytes(0x40), 0x27: b"e"})
        with mock.patch.object(stager, "locate_driver_store", return_value=store), \
                mock.patch.object(stager, "PeImage", return_value=None), \
                mock.patch.object(stager, "find_gb202_hal_archives", return_value=archives), \
                mock.patch.object(stager, "build_elf32_fmc", return_value=b"FMC"), \
                mock.patch.object(stager, "build_nvfw_bootloader", return_value=b"BL"), \
                mock.patch.object(sys, "argv", ["stage", "--out-dir", str(out), *extra]):
            stager.main()

    def test_bad_or_missing_ucodes_leaves_the_destination_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store, out = Path(tmp) / "store", Path(tmp) / "out"
            store.mkdir()
            out.mkdir()
            (store / "gsp_ga10x.bin").write_bytes(b"NEW-GSP")
            (store / "nvlddmkm.sys").write_bytes(b"MZ")
            old = {"gsp_ga10x.bin": b"OLD-GSP", "ucodes_ga10x.bin": b"OLD-UC"}
            for name, data in old.items():
                (out / name).write_bytes(data)

            (store / "ucodes_ga10x.bin").write_bytes(b"NVUCODES" + struct.pack("<IIQ", 1, 9, 0))
            with self.assertRaises(ValueError):  # entry table runs past the end
                self._run_main_with_store(store, out, [])
            (store / "ucodes_ga10x.bin").unlink()
            with self.assertRaises(FileNotFoundError):
                self._run_main_with_store(store, out, [])

            self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(old))
            for name, data in old.items():
                self.assertEqual((out / name).read_bytes(), data)

    def test_valid_ucodes_is_staged_with_the_other_three(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store, out = Path(tmp) / "store", Path(tmp) / "out"
            store.mkdir()
            (store / "gsp_ga10x.bin").write_bytes(b"NEW-GSP")
            (store / "nvlddmkm.sys").write_bytes(b"MZ")
            uc = b"NVUCODES" + struct.pack("<IIQ", 1, 1, 7) + bytes(24)
            (store / "ucodes_ga10x.bin").write_bytes(uc)
            self._run_main_with_store(store, out, [])
            self.assertEqual((out / "ucodes_ga10x.bin").read_bytes(), uc)
            self.assertEqual((out / "gsp_ga10x.bin").read_bytes(), b"NEW-GSP")
            self.assertEqual((out / "fmc_gb202.bin").read_bytes(), b"FMC")
            self.assertEqual((out / "bootloader_gb202.bin").read_bytes(), b"BL")
            self.assertFalse(any(p.name.endswith(".staging") for p in out.iterdir()))


    def test_failed_later_replacement_restores_the_previous_set(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store, out = Path(tmp) / "store", Path(tmp) / "out"
            store.mkdir()
            out.mkdir()
            (store / "gsp_ga10x.bin").write_bytes(b"NEW-GSP")
            (store / "nvlddmkm.sys").write_bytes(b"MZ")
            uc = b"NVUCODES" + struct.pack("<IIQ", 1, 1, 7) + bytes(24)
            (store / "ucodes_ga10x.bin").write_bytes(uc)
            old = {"gsp_ga10x.bin": b"OLD-GSP", "fmc_gb202.bin": b"OLD-FMC", "ucodes_ga10x.bin": b"OLD-UC"}
            for name, data in old.items():
                (out / name).write_bytes(data)
            real_replace = stager.os.replace

            def locked(src, dst):
                # The destination archive is open without delete sharing.
                if Path(src).name == "ucodes_ga10x.bin.staging":
                    raise PermissionError(13, "in use", str(dst))
                return real_replace(src, dst)

            with mock.patch.object(stager.os, "replace", side_effect=locked):
                with self.assertRaises(PermissionError):
                    self._run_main_with_store(store, out, [])
            # The old set is back, the new bootloader had no predecessor and is gone,
            # and no .staging or .bak file is left behind.
            self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(old))
            for name, data in old.items():
                self.assertEqual((out / name).read_bytes(), data)

    def test_failed_staging_write_leaves_no_partial_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store, out = Path(tmp) / "store", Path(tmp) / "out"
            store.mkdir()
            out.mkdir()
            (store / "gsp_ga10x.bin").write_bytes(b"NEW-GSP")
            (store / "nvlddmkm.sys").write_bytes(b"MZ")
            (store / "ucodes_ga10x.bin").write_bytes(b"NVUCODES" + struct.pack("<IIQ", 1, 1, 7) + bytes(24))
            old = {"gsp_ga10x.bin": b"OLD-GSP", "fmc_gb202.bin": b"OLD-FMC"}
            for name, data in old.items():
                (out / name).write_bytes(data)
            real_write = Path.write_bytes

            def disk_full(path, data):
                # The second staging file is created and partly written, then the disk is full.
                if path.name.endswith(".staging") and any(p.name.endswith(".staging") for p in out.iterdir()):
                    real_write(path, data[:1])
                    raise OSError(28, "No space left on device", str(path))
                return real_write(path, data)

            with mock.patch.object(Path, "write_bytes", autospec=True, side_effect=disk_full):
                with self.assertRaises(OSError) as err:
                    self._run_main_with_store(store, out, [])
            self.assertEqual(err.exception.errno, 28)
            self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(old))
            for name, data in old.items():
                self.assertEqual((out / name).read_bytes(), data)


if __name__ == "__main__":
    unittest.main()
