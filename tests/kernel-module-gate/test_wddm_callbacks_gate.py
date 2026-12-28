#!/usr/bin/env python3
"""Self-tests for tools/check_wddm_callbacks.py.

Verifies that the WDDM callback gate accepts the real miniport source and
rejects each class of callback table or x64 ABI regression it guards against.
"""

from __future__ import annotations

import importlib.util
import io
import re
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOL_PATH = ROOT / "tools" / "check_wddm_callbacks.py"

SPEC = importlib.util.spec_from_file_location("check_wddm_callbacks", TOOL_PATH)
assert SPEC is not None and SPEC.loader is not None
GATE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GATE)


class WddmCallbacksGateTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.real_source = GATE.SOURCE.read_text(encoding="utf-8")

    def _check_text(self, text: str) -> str:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "dxgk.rs"
            path.write_text(text, encoding="utf-8")
            buf = io.StringIO()
            with redirect_stdout(buf):
                GATE.check(path)
            return buf.getvalue()

    def test_accepts_live_miniport_source(self) -> None:
        out = self._check_text(self.real_source)
        self.assertIn("Checked 104 WDDM callback assignments", out)

    def test_rejects_missing_offset_proof(self) -> None:
        mutated, count = re.subn(
            r"assert!\(\s*offset_of!\(\s*DriverInitializationData,\s*dxgk_ddi_add_device\s*\)\s*==\s*0x[\da-fA-F]+\s*\);",
            "",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, "Missing offset_of! proof for dxgk_ddi_add_device"):
            self._check_text(mutated)

    def test_rejects_unknown_out_of_range_offset_as_value_error(self) -> None:
        mutated, count = re.subn(
            r"(offset_of!\(\s*DriverInitializationData,\s*dxgk_ddi_add_device\s*\)\s*==\s*)0x[\da-fA-F]+",
            r"\g<1>0x7fff",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, "Unknown WDK offset 0x7fff for dxgk_ddi_add_device"):
            self._check_text(mutated)

    def test_rejects_conflicting_offset_proofs(self) -> None:
        mutated = (
            self.real_source
            + "\nconst _: () = { assert!(offset_of!(DriverInitializationData, dxgk_ddi_add_device) == 0x10); };\n"
        )
        with self.assertRaisesRegex(ValueError, "Conflicting offset_of! proofs for dxgk_ddi_add_device"):
            self._check_text(mutated)

    def test_rejects_swapped_wdk_offset(self) -> None:
        mutated, count = re.subn(
            r"(offset_of!\(\s*DriverInitializationData,\s*dxgk_ddi_add_device\s*\)\s*==\s*)0x[\da-fA-F]+",
            r"\g<1>0x10",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, "0x010 expected DxgkDdiStartDevice, found dxgk_ddi_add_device"):
            self._check_text(mutated)

    def test_rejects_mismatched_handler_name(self) -> None:
        mutated, count = re.subn(
            r"table\.dxgk_ddi_add_device\s*=\s*Some\(\s*dxgk_ddi_add_device\s*\)",
            "table.dxgk_ddi_add_device = Some(dxgk_ddi_start_device)",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(
            ValueError,
            "Unexpected registration dxgk_ddi_add_device -> dxgk_ddi_start_device",
        ):
            self._check_text(mutated)

    def test_rejects_duplicate_registration(self) -> None:
        mutated, count = re.subn(
            r"(table\.dxgk_ddi_add_device\s*=\s*Some\(\s*dxgk_ddi_add_device\s*\);)",
            r"\1\n            \1",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(
            ValueError,
            "Unexpected registration dxgk_ddi_add_device -> dxgk_ddi_add_device",
        ):
            self._check_text(mutated)

    def test_rejects_unrecognized_registration_syntax(self) -> None:
        mutated, count = re.subn(
            r"table\.dxgk_ddi_add_device\s*=\s*Some\(\s*dxgk_ddi_add_device\s*\);",
            "table.dxgk_ddi_add_device = None;",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, "Unrecognized registration syntax"):
            self._check_text(mutated)

    def test_rejects_x64_abi_signature_mismatch(self) -> None:
        mutated, count = re.subn(
            r"(fn dxgk_ddi_unload\([^)]*\)\s*)\{",
            r"\1-> NtStatusRaw {",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, r"dxgk_ddi_unload expected void\(\), found i32\(\)"):
            self._check_text(mutated)

    def test_rejects_missing_inventory_registration(self) -> None:
        mutated, count = re.subn(
            r"table\.dxgk_ddi_unload\s*=\s*Some\(\s*dxgk_ddi_unload\s*\);",
            "",
            self.real_source,
            count=1,
        )
        self.assertEqual(count, 1)
        with self.assertRaisesRegex(ValueError, r"Registrations changed.*dxgk_ddi_unload"):
            self._check_text(mutated)

    def test_signature_rejects_unknown_type(self) -> None:
        with self.assertRaisesRegex(ValueError, "Review x64 calling convention for bad_fn type WeirdType"):
            GATE.signature("extern \"system\" fn bad_fn(x: WeirdType) {}", "bad_fn")


if __name__ == "__main__":
    unittest.main()
