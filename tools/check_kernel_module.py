#!/usr/bin/env python3
"""Windows PE32+ kernel-mode driver (`.sys`) ABI and hygiene gate.

Mirrors `nvdriver/tools/check_kernel_module.py` for Windows WDDM `.sys` images:
- PE32+ AMD64, IMAGE_SUBSYSTEM_NATIVE (1), non-zero DriverEntry RVA
- Kernel hardening: DYNAMIC_BASE, HIGH_ENTROPY_VA, NX_COMPAT, FORCE_INTEGRITY
- Strict kernel-only PE imports (refuses user-mode / CRT DLLs)
- Disassembly audit (`llvm-objdump`):
  - Zero unintended SIMD / x87 instructions in kernel code
  - Per-function stack frame allocations <= 1,024 bytes
  - Zero `__chkstk` calls
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Tuple

from _pe64_reader import (
    DLL_CHAR_DYNAMIC_BASE,
    DLL_CHAR_FORCE_INTEGRITY,
    DLL_CHAR_HIGH_ENTROPY_VA,
    DLL_CHAR_NX_COMPAT,
    IMAGE_FILE_MACHINE_AMD64,
    IMAGE_SUBSYSTEM_NATIVE,
    Pe64Image,
    parse_pe64,
)

MAX_STACK_BYTES = 1024

ALLOWED_KERNEL_DLLS = {
    "ntoskrnl.exe",
    "hal.dll",
    "dxgkrnl.sys",
    "netio.sys",
    "ksecdd.sys",
    "wdmsec.sys",
    "fltmgr.sys",
    "cng.sys",
}

# Windows x64 kernel mode saves baseline XMM integer state across traps,
# but forbids extended AVX/AVX-512 (ymm/zmm), x87/MMX, and floating-point arithmetic
# without KeSaveExtendedProcessorState.
FORBIDDEN_FP_EXT_RE = re.compile(
    r"\b(?:ymm\d+|zmm\d+|mm[0-7]|st\(\d+\)|fld|fstp?|fadd|fsub|fmul|fdiv|fxsave|fxrstor|xsave|xrstor|vmov\w+|vpxor\w*|vxor\w+|addss|addsd|subss|subsd|mulss|mulsd|divss|divsd|cvtsi2ss|cvtsi2sd|_fltused)\b",
    re.IGNORECASE,
)

STACK_SUB_RE = re.compile(
    r"\bsubq?\s+(?:\$(0x[0-9a-fA-F]+|\d+),\s*%rsp|rsp,\s*(0x[0-9a-fA-F]+|\d+))\b"
)

CHKSTK_RE = re.compile(r"\b__chkstk\b", re.IGNORECASE)


def audit_disassembly(disasm: str) -> Tuple[List[str], int, List[str]]:
    errors: List[str] = []
    simd_hits: List[str] = []
    largest_stack = 0
    current_fn = "<entry>"

    for raw_line in disasm.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if line.endswith(":") and "<" in line and ">" in line:
            current_fn = line
            continue

        if CHKSTK_RE.search(line):
            errors.append(f"forbidden __chkstk reference in {current_fn}: {line}")

        if FORBIDDEN_FP_EXT_RE.search(line):
            simd_hits.append(f"{current_fn}: {line}")

        m = STACK_SUB_RE.search(line)
        if m:
            val_str = m.group(1) or m.group(2)
            frame = int(val_str, 0)
            if frame > largest_stack:
                largest_stack = frame
            if frame > MAX_STACK_BYTES:
                errors.append(
                    f"stack frame {frame} bytes exceeds {MAX_STACK_BYTES}-byte limit in {current_fn}: {line}"
                )

    if simd_hits:
        errors.append(
            f"found {len(simd_hits)} unintended SIMD/x87 instruction(s); first: {simd_hits[0]}"
        )

    return errors, largest_stack, simd_hits


def audit_pe_image(img: Pe64Image, disasm: str | None = None) -> Dict[str, object]:
    errors: List[str] = []

    if img.machine != IMAGE_FILE_MACHINE_AMD64:
        errors.append(f"expected AMD64 machine 0x8664, got 0x{img.machine:x}")
    if img.subsystem != IMAGE_SUBSYSTEM_NATIVE:
        errors.append(f"expected IMAGE_SUBSYSTEM_NATIVE (1), got {img.subsystem}")
    if img.entry_rva == 0:
        errors.append("entry point RVA is 0")

    required_flags = [
        ("DYNAMIC_BASE", DLL_CHAR_DYNAMIC_BASE),
        ("HIGH_ENTROPY_VA", DLL_CHAR_HIGH_ENTROPY_VA),
        ("NX_COMPAT", DLL_CHAR_NX_COMPAT),
        ("FORCE_INTEGRITY", DLL_CHAR_FORCE_INTEGRITY),
    ]
    for name, bit in required_flags:
        if (img.dll_characteristics & bit) == 0:
            errors.append(f"missing required kernel DllCharacteristics flag: {name}")

    forbidden_dlls: List[str] = []
    for dll_name in img.imports:
        if dll_name.lower() not in ALLOWED_KERNEL_DLLS:
            forbidden_dlls.append(dll_name)
    if forbidden_dlls:
        errors.append(f"forbidden non-kernel PE import DLL(s): {', '.join(sorted(forbidden_dlls))}")

    largest_stack = 0
    simd_count = 0
    if disasm is not None:
        dis_errors, largest_stack, simd_hits = audit_disassembly(disasm)
        errors.extend(dis_errors)
        simd_count = len(simd_hits)

    return {
        "path": str(img.path),
        "bytes": img.size,
        "machine": f"0x{img.machine:04x}",
        "subsystem": img.subsystem,
        "entry_rva": f"0x{img.entry_rva:x}",
        "dll_characteristics": f"0x{img.dll_characteristics:04x}",
        "import_dlls": {k: len(v) for k, v in img.imports.items()},
        "largest_stack": largest_stack,
        "simd_instructions": simd_count,
        "passed": len(errors) == 0,
        "errors": errors,
    }


def run_llvm_objdump(pe_path: Path) -> str:
    objdump = shutil.which("llvm-objdump")
    if not objdump:
        for candidate in (
            Path(r"C:\Program Files\LLVM\bin\llvm-objdump.exe"),
            Path(r"C:\Program Files (x86)\LLVM\bin\llvm-objdump.exe"),
        ):
            if candidate.is_file():
                objdump = str(candidate)
                break
    if not objdump:
        raise RuntimeError("llvm-objdump not found in PATH")
    proc = subprocess.run(
        [objdump, "-d", "--no-show-raw-insn", str(pe_path)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"llvm-objdump failed ({proc.returncode}): {proc.stderr.strip()}")
    return proc.stdout


def main(argv: List[str]) -> int:
    if len(argv) != 2:
        print(f"usage: {argv[0]} <path/to/driver.sys>", file=sys.stderr)
        return 2
    pe_path = Path(argv[1])
    img = parse_pe64(pe_path)
    disasm = run_llvm_objdump(pe_path)
    report = audit_pe_image(img, disasm)
    print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
