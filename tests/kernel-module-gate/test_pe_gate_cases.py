#!/usr/bin/env python3
"""Unit tests for the Windows PE32+ kernel-module hygiene gate.

Mirrors `nvdriver/tests/kernel-module-gate/test_gate_cases.py`.
"""

from __future__ import annotations

import contextlib
import io
import sys
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

from _pe64_reader import (
    DLL_CHAR_DYNAMIC_BASE,
    DLL_CHAR_FORCE_INTEGRITY,
    DLL_CHAR_HIGH_ENTROPY_VA,
    DLL_CHAR_NX_COMPAT,
    IMAGE_FILE_MACHINE_AMD64,
    IMAGE_SUBSYSTEM_NATIVE,
    PE32_PLUS_MAGIC,
    Pe64Image,
)
import check_kernel_module
from check_kernel_module import audit_pe_image


def make_clean_image(**overrides) -> Pe64Image:
    base = dict(
        path=Path("synthetic.sys"),
        size=16384,
        machine=IMAGE_FILE_MACHINE_AMD64,
        magic=PE32_PLUS_MAGIC,
        subsystem=IMAGE_SUBSYSTEM_NATIVE,
        dll_characteristics=(
            DLL_CHAR_DYNAMIC_BASE
            | DLL_CHAR_HIGH_ENTROPY_VA
            | DLL_CHAR_NX_COMPAT
            | DLL_CHAR_FORCE_INTEGRITY
        ),
        entry_rva=0x1000,
        image_base=0x140000000,
        sections=[],
        imports={"ntoskrnl.exe": ["ExAllocatePool2"], "HAL.dll": ["KeStallExecutionProcessor"]},
    )
    base.update(overrides)
    return Pe64Image(**base)


CLEAN_DISASM = """
0000000140001000 <DriverEntry>:
  subq $0x48, %rsp
  xorl %eax, %eax
  addq $0x48, %rsp
  retq
"""


class PeKernelGateTests(unittest.TestCase):
    def test_accepts_clean_native_kernel_image(self):
        report = audit_pe_image(make_clean_image(), CLEAN_DISASM)
        self.assertTrue(report["passed"], report["errors"])
        self.assertEqual(report["largest_stack"], 0x48)
        self.assertEqual(report["simd_instructions"], 0)

    def test_main_fails_on_an_import_the_inf_floor_does_not_cover(self):
        for name, code in (("ExAllocatePool2", 0), ("ExAllocatePool3", 1)):
            img = make_clean_image(imports={"ntoskrnl.exe": [name]})
            with (
                self.subTest(name),
                mock.patch.object(check_kernel_module, "parse_pe64", return_value=img),
                mock.patch.object(check_kernel_module, "run_llvm_objdump", return_value=CLEAN_DISASM),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                self.assertEqual(check_kernel_module.main(["check_kernel_module.py", "x.sys"]), code)

    def test_refuses_an_import_floor_without_a_target_build(self):
        floor = {("ntoskrnl.exe", "ExAllocatePool2"): 19041}
        for pair in ((floor, None), (None, 19041)):
            with self.subTest(pair), self.assertRaisesRegex(ValueError, "both or neither"):
                audit_pe_image(make_clean_image(), CLEAN_DISASM, *pair)

    def test_rejects_non_native_subsystem(self):
        report = audit_pe_image(make_clean_image(subsystem=3), CLEAN_DISASM)
        self.assertFalse(report["passed"])
        self.assertTrue(any("IMAGE_SUBSYSTEM_NATIVE" in e for e in report["errors"]))

    def test_rejects_missing_force_integrity(self):
        chars = DLL_CHAR_DYNAMIC_BASE | DLL_CHAR_HIGH_ENTROPY_VA | DLL_CHAR_NX_COMPAT
        report = audit_pe_image(make_clean_image(dll_characteristics=chars), CLEAN_DISASM)
        self.assertFalse(report["passed"])
        self.assertTrue(any("FORCE_INTEGRITY" in e for e in report["errors"]))

    def test_rejects_user_mode_or_crt_imports(self):
        img = make_clean_image(imports={"ntoskrnl.exe": ["ExAllocatePool2"], "KERNEL32.dll": ["ExitProcess"]})
        report = audit_pe_image(img, CLEAN_DISASM)
        self.assertFalse(report["passed"])
        self.assertTrue(any("KERNEL32.dll" in e for e in report["errors"]))

    def test_rejects_oversized_stack_frame(self):
        big_stack = """
0000000140001000 <big_fn>:
  subq $0x410, %rsp
  retq
"""
        report = audit_pe_image(make_clean_image(), big_stack)
        self.assertFalse(report["passed"])
        self.assertEqual(report["largest_stack"], 0x410)
        self.assertTrue(any("exceeds 1024-byte limit" in e for e in report["errors"]))

    def test_rejects_avx_fp_and_x87_instructions(self):
        simd_disasm = """
0000000140001000 <simd_fn>:
  vmovdqu %ymm0, (%rsp)
  retq
"""
        report = audit_pe_image(make_clean_image(), simd_disasm)
        self.assertFalse(report["passed"])
        self.assertEqual(report["simd_instructions"], 1)

        fp_disasm = """
0000000140001000 <fp_fn>:
  addsd %xmm1, %xmm0
  retq
"""
        report_fp = audit_pe_image(make_clean_image(), fp_disasm)
        self.assertFalse(report_fp["passed"])
        self.assertEqual(report_fp["simd_instructions"], 1)

    def test_rejects_chkstk_reference(self):
        chkstk_disasm = """
0000000140001000 <probe_fn>:
  callq 0x140002000 <__chkstk>
  retq
"""
        report = audit_pe_image(make_clean_image(), chkstk_disasm)
        self.assertFalse(report["passed"])
        self.assertTrue(any("__chkstk" in e for e in report["errors"]))

    def test_run_llvm_objdump_bounds_subprocess_with_timeout(self):
        import subprocess
        from unittest import mock

        import check_kernel_module

        with (
            mock.patch.object(check_kernel_module.shutil, "which", return_value="/usr/bin/llvm-objdump"),
            mock.patch.object(
                check_kernel_module.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(
                    ["/usr/bin/llvm-objdump"],
                    check_kernel_module.OBJDUMP_TIMEOUT_SECONDS,
                ),
            ) as run_mock,
        ):
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                check_kernel_module.run_llvm_objdump(Path("nvdriver_wddm.sys"))
            _, kwargs = run_mock.call_args
            self.assertEqual(kwargs.get("timeout"), check_kernel_module.OBJDUMP_TIMEOUT_SECONDS)
            self.assertIs(kwargs.get("check"), False)


if __name__ == "__main__":
    unittest.main()
