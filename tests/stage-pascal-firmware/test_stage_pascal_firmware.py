#!/usr/bin/env python3
"""Unit tests for tools/stage_pascal_firmware.py: default paths and DriverStore discovery.

The mock tests need no NVIDIA files. Set NV_WIN_PASCAL_SYS to an R580
nvlddmkm.sys (582.78) to also run the discovery path end to end against the
real driver; that test is skipped otherwise and stages only into a temp dir.
"""

from __future__ import annotations

import hashlib
import io
import os
import shutil
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from typing import Dict, List
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import stage_pascal_firmware as stage  # noqa: E402

PACKAGE_A = "nv_dispi.inf_amd64_0a1b2c3d4e5f6a7b"
PACKAGE_B = "nv_dispi.inf_amd64_f0e1d2c3b4a59687"  # sorts after PACKAGE_A


def make_windows_tree(root: Path, packages: List[str]) -> Dict[str, Path]:
    """A fake %SystemRoot% with DriverStore packages that each hold an nvlddmkm.sys."""
    repo = root / "System32" / "DriverStore" / "FileRepository"
    paths = {}
    for name in packages:
        (repo / name).mkdir(parents=True)
        sys_path = repo / name / "nvlddmkm.sys"
        sys_path.write_bytes(name.encode())
        paths[name] = sys_path
    return paths


def fake_loader(missing_by_package: Dict[str, List[str]]):
    """load_source stand-in: the package name decides which roles are missing."""
    calls: List[Path] = []

    def load(path: Path) -> stage.Source:
        calls.append(path)
        return stage.Source(path, path.read_bytes(), [], list(missing_by_package[path.parent.name]))

    return load, calls


def truncated_pe() -> bytes:
    """88 bytes: MZ, e_lfanew = 0x40, PE signature, and no optional header."""
    data = bytearray(88)
    data[:2] = b"MZ"
    data[0x3C:0x40] = (0x40).to_bytes(4, "little")
    data[0x40:0x44] = b"PE\0\0"
    return bytes(data)


def run_main(argv: List[str]) -> int:
    with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
        return stage.main(argv)


class SystemRootDefaults(unittest.TestCase):
    def test_default_out_follows_systemroot(self) -> None:
        with mock.patch.dict(os.environ, {"SystemRoot": r"D:\Windows"}, clear=True):
            self.assertEqual(
                stage.default_out(),
                Path(os.path.join(r"D:\Windows", "System32", "drivers", "pascal_gp10x.bin")),
            )

    def test_driver_store_glob_follows_systemroot(self) -> None:
        with mock.patch.dict(os.environ, {"SystemRoot": r"D:\Windows"}, clear=True):
            self.assertEqual(
                stage.driver_store_glob(),
                os.path.join(r"D:\Windows", "System32", "DriverStore", "FileRepository", "nv_dispi.inf_amd64_*"),
            )

    def test_windir_is_used_when_systemroot_is_absent(self) -> None:
        with mock.patch.dict(os.environ, {"windir": r"E:\WIN"}, clear=True):
            self.assertTrue(str(stage.default_out()).startswith(r"E:\WIN"))

    def test_no_systemroot_fails_with_a_hint(self) -> None:
        with mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(SystemExit) as ctx:
                stage.default_out()
        self.assertIn("--out", str(ctx.exception.code))

    def test_no_hardcoded_c_windows(self) -> None:
        source = (ROOT / "tools" / "stage_pascal_firmware.py").read_text(encoding="utf-8")
        self.assertNotIn("C:\\Windows", source)

    def test_sys_alone_writes_under_systemroot(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "Windows"
            sys_path = Path(tmp) / "nvlddmkm.sys"
            sys_path.write_bytes(b"x")
            load, _ = fake_loader({Path(tmp).name: []})
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "load_source", load
            ):
                self.assertEqual(run_main(["--sys", str(sys_path)]), 0)
            self.assertTrue((root / "System32" / "drivers" / "pascal_gp10x.bin").is_file())

    def test_explicit_out_overrides_systemroot(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "Windows"
            sys_path = Path(tmp) / "nvlddmkm.sys"
            sys_path.write_bytes(b"x")
            out = Path(tmp) / "elsewhere" / "fw.bin"
            load, _ = fake_loader({Path(tmp).name: []})
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "load_source", load
            ):
                self.assertEqual(run_main(["--sys", str(sys_path), "--out", str(out)]), 0)
            self.assertTrue(out.is_file())
            self.assertFalse((root / "System32").exists())

    def test_dry_run_needs_no_systemroot(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sys_path = Path(tmp) / "nvlddmkm.sys"
            sys_path.write_bytes(b"x")
            load, _ = fake_loader({Path(tmp).name: []})
            with mock.patch.dict(os.environ, {}, clear=True), mock.patch.object(stage, "load_source", load):
                self.assertEqual(run_main(["--sys", str(sys_path), "--dry-run"]), 0)


class DriverStoreDiscovery(unittest.TestCase):
    def discover(self, missing: Dict[str, List[str]]):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = make_windows_tree(root, list(missing))
            load, calls = fake_loader(missing)
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "load_source", load
            ), redirect_stderr(io.StringIO()):
                source = stage.locate_sys(None, None)
            return source, paths, calls

    def test_searches_the_systemroot_driver_store(self) -> None:
        source, paths, _ = self.discover({PACKAGE_A: []})
        self.assertEqual(source.path, paths[PACKAGE_A])

    def test_newest_sorted_complete_package_wins(self) -> None:
        source, paths, calls = self.discover({PACKAGE_A: [], PACKAGE_B: []})
        self.assertEqual(source.path, paths[PACKAGE_B])
        self.assertEqual(calls, [paths[PACKAGE_B]])  # the older one is not even read

    def test_incomplete_newest_package_is_passed_over(self) -> None:
        source, paths, _ = self.discover({PACKAGE_A: [], PACKAGE_B: ["acr_load_image"]})
        self.assertEqual(source.path, paths[PACKAGE_A])
        self.assertEqual(source.missing, [])

    def test_no_complete_package_reports_the_newest(self) -> None:
        source, paths, _ = self.discover({PACKAGE_A: ["a", "b"], PACKAGE_B: ["c"]})
        self.assertEqual(source.path, paths[PACKAGE_B])
        self.assertEqual(source.missing, ["c"])

    def test_unreadable_package_is_skipped(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = make_windows_tree(root, [PACKAGE_A, PACKAGE_B])
            paths[PACKAGE_B].write_bytes(b"not a PE image")

            def pe_image(data: bytes) -> object:
                if data.startswith(b"not"):
                    raise ValueError("not a PE image (no MZ header)")
                return object()

            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "PeImage", pe_image
            ), mock.patch.object(stage, "select", lambda pe: ([], [])), redirect_stderr(io.StringIO()):
                source = stage.locate_sys(None, None)
            self.assertEqual(source.path, paths[PACKAGE_A])

    def test_truncated_or_unreadable_packages_are_skipped(self) -> None:
        # Real PeImage: an 88-byte MZ/PE image (e_lfanew 0x40) passes the first header
        # checks and ends inside the optional header. Plus a newer package that cannot be
        # read. Discovery must pass over both and use the older complete package.
        package_c = "nv_dispi.inf_amd64_ff00000000000000"  # sorts last
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = make_windows_tree(root, [PACKAGE_A, PACKAGE_B, package_c])
            paths[PACKAGE_B].write_bytes(truncated_pe())
            real_read = Path.read_bytes
            real_pe = stage.PeImage

            def read_bytes(path: Path) -> bytes:
                if path == paths[package_c]:
                    raise PermissionError(13, "Permission denied")
                return real_read(path)

            def pe_image(data: bytes) -> object:
                return real_pe(data) if data.startswith(b"MZ") else object()

            err = io.StringIO()
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                Path, "read_bytes", read_bytes
            ), mock.patch.object(stage, "PeImage", pe_image), mock.patch.object(
                stage, "select", lambda pe: ([], [])
            ), redirect_stderr(err):
                source = stage.locate_sys(None, None)
            self.assertEqual(source.path, paths[PACKAGE_A])
            self.assertIn("cannot read", err.getvalue())
            self.assertIn("truncated headers", err.getvalue())

    def test_explicit_truncated_or_unreadable_sys_fails_cleanly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sys_path = Path(tmp) / "nvlddmkm.sys"
            sys_path.write_bytes(truncated_pe())
            out = Path(tmp) / "out.bin"
            with self.assertRaises(SystemExit) as ctx:
                run_main(["--sys", str(sys_path), "--out", str(out)])
            self.assertIn("truncated headers", str(ctx.exception.code))
            with mock.patch.object(Path, "read_bytes", side_effect=PermissionError(13, "Permission denied")):
                with self.assertRaises(SystemExit) as ctx:
                    run_main(["--sys", str(sys_path), "--out", str(out)])
            self.assertIn("cannot read", str(ctx.exception.code))
            self.assertFalse(out.exists())

    def test_no_package_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.dict(os.environ, {"SystemRoot": tmp}, clear=True):
                with self.assertRaises(SystemExit) as ctx:
                    stage.locate_sys(None, None)
        self.assertIn("nv_dispi.inf_amd64_*", str(ctx.exception.code))

    def test_explicit_driver_store_is_authoritative(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = make_windows_tree(root, [PACKAGE_A, PACKAGE_B])
            load, calls = fake_loader({PACKAGE_A: ["acr_load_image"], PACKAGE_B: []})
            out = root / "out.bin"
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "load_source", load
            ):
                rc = run_main(["--driver-store", str(paths[PACKAGE_A].parent), "--out", str(out)])
            self.assertEqual(rc, 1)
            self.assertEqual(calls, [paths[PACKAGE_A]])
            self.assertFalse(out.exists())

    def test_explicit_sys_is_authoritative(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = make_windows_tree(root, [PACKAGE_A, PACKAGE_B])
            load, calls = fake_loader({PACKAGE_A: ["acr_load_image"], PACKAGE_B: []})
            out = root / "out.bin"
            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}, clear=True), mock.patch.object(
                stage, "load_source", load
            ):
                rc = run_main(["--sys", str(paths[PACKAGE_A]), "--out", str(out)])
            self.assertEqual(rc, 1)
            self.assertEqual(calls, [paths[PACKAGE_A]])
            self.assertFalse(out.exists())


@unittest.skipUnless(os.environ.get("NV_WIN_PASCAL_SYS"), "NV_WIN_PASCAL_SYS not set")
class RealDriverDiscovery(unittest.TestCase):
    """Discovery picks the intact package over a damaged newer one; output is unchanged."""

    def test_discovered_container_matches_explicit_sys(self) -> None:
        real = Path(os.environ["NV_WIN_PASCAL_SYS"])
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            explicit = base / "explicit.bin"
            self.assertEqual(run_main(["--sys", str(real), "--out", str(explicit)]), 0)

            root = base / "Windows"
            paths = make_windows_tree(root, [PACKAGE_A, PACKAGE_B])
            shutil.copyfile(real, paths[PACKAGE_A])
            # PACKAGE_B sorts newest but has one byte of the first role's stored payload flipped.
            first = stage.load_source(real).selected[0].record
            damaged = bytearray(real.read_bytes())
            damaged[first.data_offset] ^= 0xFF
            paths[PACKAGE_B].write_bytes(bytes(damaged))
            self.assertTrue(stage.load_source(paths[PACKAGE_B]).missing)

            with mock.patch.dict(os.environ, {"SystemRoot": str(root)}):
                self.assertEqual(run_main([]), 0)
            discovered = root / "System32" / "drivers" / "pascal_gp10x.bin"
            self.assertEqual(
                hashlib.sha256(discovered.read_bytes()).hexdigest(),
                hashlib.sha256(explicit.read_bytes()).hexdigest(),
            )


if __name__ == "__main__":
    unittest.main()
