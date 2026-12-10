#!/usr/bin/env python3
"""The WDK-less import library must export every ntoskrnl FFI the miniport calls.

`kernel-wddm/build.rs` links `ntoskrnl.lib` from the WDK when that file exists,
and otherwise builds an import library from `kernel-wddm/defs/ntoskrnl.def`.
A missing EXPORTS line only shows up on the second path, as LNK2019.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NT_RS = ROOT / "kernel-wddm" / "src" / "nt.rs"
DEF = ROOT / "kernel-wddm" / "defs" / "ntoskrnl.def"


def ntoskrnl_ffi_names(source: str) -> set[str]:
    names: set[str] = set()
    in_ntoskrnl = False
    in_extern = False
    depth = 0
    for line in source.splitlines():
        if '#[link(name = "ntoskrnl")]' in line:
            in_ntoskrnl = True
            continue
        if in_ntoskrnl and line.startswith("unsafe extern "):
            in_extern = True
            depth = line.count("{") - line.count("}")
            continue
        if not in_extern:
            continue
        depth += line.count("{") - line.count("}")
        match = re.match(r"\s*pub fn ([A-Za-z0-9_]+)\(", line)
        if match:
            names.add(match.group(1))
        if depth <= 0:
            in_extern = False
            in_ntoskrnl = False
    return names


def def_exports(text: str) -> set[str]:
    names: set[str] = set()
    in_exports = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped == "EXPORTS":
            in_exports = True
            continue
        if not in_exports or not stripped or stripped.startswith(";"):
            continue
        names.add(stripped.split()[0])
    return names


class NtoskrnlDefTests(unittest.TestCase):
    def test_def_covers_every_ntoskrnl_ffi(self) -> None:
        ffi = ntoskrnl_ffi_names(NT_RS.read_text(encoding="utf-8"))
        exports = def_exports(DEF.read_text(encoding="utf-8"))
        self.assertTrue(ffi, "parsed no ntoskrnl FFI names from nt.rs")
        missing = sorted(ffi - exports)
        self.assertEqual(missing, [])


if __name__ == "__main__":
    unittest.main()
