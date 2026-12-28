#!/usr/bin/env python3
"""The WDK-less import libraries must export every kernel FFI the miniport calls.

`kernel-wddm/build.rs` links `ntoskrnl.lib` / `hal.lib` from the WDK when that
directory exists, and otherwise builds import libraries from `kernel-wddm/defs/*.def`.
A missing EXPORTS line or unbacked link library only shows up on the second path,
as LNK2019 or LNK1181.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MINIPORT_SRC = ROOT / "kernel-wddm" / "src"
NT_RS = MINIPORT_SRC / "nt.rs"
DEFS_DIR = ROOT / "kernel-wddm" / "defs"
DEF = DEFS_DIR / "ntoskrnl.def"
HAL_DEF = DEFS_DIR / "hal.def"
BUILD_RS = ROOT / "kernel-wddm" / "build.rs"

_LINK_LIB_RE = re.compile(r'\blink\s*\([^)]*\bname\s*=\s*"([^"]+)"')
_LINK_NAME_RE = re.compile(r'\blink_name\s*=\s*"([^"]+)"')
_EXTERN_RE = re.compile(r"^\s*(?:unsafe\s+)?extern\b")
_ITEM_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?:const\s+|static\s+|fn\s+|struct\s+|enum\s+|type\s+|trait\s+|impl\b|mod\s+|use\s+)"
)
_FN_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[<(]"
)
_STATIC_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?static\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*:"
)


def _extract_decl(line: str, pending_link_name: str | None) -> tuple[str | None, str | None]:
    link_name_match = _LINK_NAME_RE.search(line)
    if link_name_match:
        pending_link_name = link_name_match.group(1)
    decl_match = _FN_RE.match(line) or _STATIC_RE.match(line)
    if decl_match:
        return (pending_link_name or decl_match.group(1), None)
    return (None, pending_link_name)


def ffi_names_by_lib(source: str) -> dict[str, set[str]]:
    """Extract imported symbol names grouped by `link(name = "<lib>")` from Rust source."""
    by_lib: dict[str, set[str]] = {}
    pending_lib: str | None = None
    active_lib: str | None = None
    pending_link_name: str | None = None
    seen_open_brace = False
    depth = 0

    for raw_line in source.splitlines():
        line = raw_line.split("//", 1)[0]

        if active_lib is None:
            link_match = _LINK_LIB_RE.search(line)
            if link_match:
                pending_lib = link_match.group(1)
                continue
            if pending_lib is not None:
                if _EXTERN_RE.match(line):
                    active_lib = pending_lib
                    pending_lib = None
                    pending_link_name = None
                    by_lib.setdefault(active_lib, set())
                    depth = line.count("{") - line.count("}")
                    seen_open_brace = "{" in line
                    if seen_open_brace:
                        after_brace = line.split("{", 1)[1]
                        sym, pending_link_name = _extract_decl(after_brace, pending_link_name)
                        if sym:
                            by_lib[active_lib].add(sym)
                        if depth <= 0:
                            active_lib = None
                            pending_link_name = None
                            seen_open_brace = False
                    continue
                if _ITEM_RE.match(line):
                    pending_lib = None
            continue

        if "{" in line:
            seen_open_brace = True
        depth += line.count("{") - line.count("}")
        sym, pending_link_name = _extract_decl(line, pending_link_name)
        if sym:
            by_lib[active_lib].add(sym)
        if seen_open_brace and depth <= 0:
            active_lib = None
            pending_link_name = None
            seen_open_brace = False

    return by_lib


def ntoskrnl_ffi_names(source: str) -> set[str]:
    return ffi_names_by_lib(source).get("ntoskrnl", set())


def collect_miniport_ffi_by_lib(src_dir: Path = MINIPORT_SRC) -> dict[str, set[str]]:
    combined: dict[str, set[str]] = {}
    for rs_path in sorted(src_dir.rglob("*.rs")):
        for lib, names in ffi_names_by_lib(rs_path.read_text(encoding="utf-8")).items():
            combined.setdefault(lib, set()).update(names)
    return combined


def def_exports_list(text: str) -> list[str]:
    names: list[str] = []
    in_exports = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped == "EXPORTS":
            in_exports = True
            continue
        if not in_exports or not stripped or stripped.startswith(";"):
            continue
        token = stripped.split()[0].split("=", 1)[0]
        if token:
            names.append(token)
    return names


def def_exports(text: str) -> set[str]:
    return set(def_exports_list(text))


class NtoskrnlDefTests(unittest.TestCase):
    def test_def_covers_every_ntoskrnl_ffi(self) -> None:
        ffi = collect_miniport_ffi_by_lib().get("ntoskrnl", set())
        exports = def_exports(DEF.read_text(encoding="utf-8"))
        self.assertTrue(ffi, "parsed no ntoskrnl FFI names from kernel-wddm/src")
        missing = sorted(ffi - exports)
        self.assertEqual(missing, [])

    def test_def_covers_every_hal_ffi(self) -> None:
        ffi = collect_miniport_ffi_by_lib().get("hal", set())
        exports = def_exports(HAL_DEF.read_text(encoding="utf-8"))
        self.assertTrue(ffi, "parsed no hal FFI names from kernel-wddm/src")
        missing = sorted(ffi - exports)
        self.assertEqual(missing, [])

    def test_every_linked_library_has_def_and_build_rs_wiring(self) -> None:
        by_lib = collect_miniport_ffi_by_lib()
        self.assertTrue(by_lib, "parsed no linked kernel libraries from kernel-wddm/src")
        build_rs = BUILD_RS.read_text(encoding="utf-8")
        for lib, symbols in sorted(by_lib.items()):
            def_path = DEFS_DIR / f"{lib}.def"
            self.assertTrue(
                def_path.is_file(),
                f"missing WDK-less import definition file for link(name = {lib!r}): {def_path}",
            )
            self.assertIn(
                f'"{lib}.def"',
                build_rs,
                f"kernel-wddm/build.rs does not generate an import library from {lib}.def",
            )
            exports = def_exports(def_path.read_text(encoding="utf-8"))
            self.assertEqual(
                sorted(symbols - exports),
                [],
                f"{def_path.name} is missing FFI symbols declared for {lib!r}",
            )

    def test_no_duplicate_exports_in_defs(self) -> None:
        for def_path in sorted(DEFS_DIR.glob("*.def")):
            exports = def_exports_list(def_path.read_text(encoding="utf-8"))
            seen: set[str] = set()
            duplicates: list[str] = []
            for sym in exports:
                if sym in seen:
                    duplicates.append(sym)
                seen.add(sym)
            self.assertEqual(
                duplicates,
                [],
                f"duplicate EXPORTS entries in {def_path.name}: {duplicates}",
            )

    def test_parser_handles_link_name_visibility_statics_and_multiline_forms(self) -> None:
        sample = """
        // #[link(name = "fake")]
        #[cfg_attr(
            not(test),
            link(name = "hal")
        )]
        #[allow(dead_code)]
        unsafe extern "system"
        {
            pub(crate) fn KeStallExecutionProcessor(us: u32);
            #[link_name = "KeQueryPerformanceCounter"]
            fn query_perf(freq: *mut i64) -> i64;
            pub static KdDebuggerEnabled: *const u8;
        }
        #[link(name = "ntoskrnl")]
        extern "C" { fn DbgPrintEx(comp: u32, level: u32, fmt: *const u8) -> u32; }
        """
        parsed = ffi_names_by_lib(sample)
        self.assertEqual(
            parsed,
            {
                "hal": {
                    "KeStallExecutionProcessor",
                    "KeQueryPerformanceCounter",
                    "KdDebuggerEnabled",
                },
                "ntoskrnl": {"DbgPrintEx"},
            },
        )
        self.assertEqual(ntoskrnl_ffi_names(sample), {"DbgPrintEx"})

    def test_def_exports_ignores_comments_and_handles_aliases(self) -> None:
        sample = """
        LIBRARY HAL.dll
        EXPORTS
            ; comment line
            KeQueryPerformanceCounter
            KeStallExecutionProcessor = HalStall
            ExAllocatePool2 @42
        """
        self.assertEqual(
            def_exports_list(sample),
            [
                "KeQueryPerformanceCounter",
                "KeStallExecutionProcessor",
                "ExAllocatePool2",
            ],
        )


if __name__ == "__main__":
    unittest.main()
