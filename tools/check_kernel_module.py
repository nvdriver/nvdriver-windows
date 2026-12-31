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

import csv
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

ROOT = Path(__file__).resolve().parents[1]
IMPORT_FLOOR = ROOT / "kernel-wddm" / "defs" / "import-floor.csv"
INF = ROOT / "packaging" / "inf" / "nvdriver_wddm.inf"

_INF_TARGET_RE = re.compile(r"ntamd64\.10\.0\.\.\.(\d+)")


def load_import_floor(path: Path = IMPORT_FLOOR) -> Dict[Tuple[str, str], int]:
    """(DLL name in lower case, symbol) -> lowest Windows build whose export table was checked."""
    with path.open(encoding="utf-8", newline="") as stream:
        rows = list(csv.DictReader(stream))
    floor = {(row["dll"].lower(), row["symbol"]): int(row["min_build"]) for row in rows}
    if len(floor) != len(rows):
        raise ValueError(f"{path}: duplicate dll,symbol row")
    return floor


def inf_min_build(path: Path = INF) -> int:
    """Lowest Windows build the INF installs on, read from its [Manufacturer] entries.

    Fails closed: every target must be `NTamd64.10.0...<build>`, and the Models sections of an
    entry must be exactly the listed ones. Windows can fall back to a less specific section, so
    any other INF could install on builds this gate does not see.
    """
    lines = [line.split(";", 1)[0].strip() for line in path.read_text(encoding="utf-8").splitlines()]
    sections = {line.split("]")[0].lower() for line in lines if line.startswith("[")}
    section, builds = "", []
    for line in lines:
        if line.startswith("["):
            section = line.split("]")[0].lower()
        elif line and section == "[manufacturer":
            models, *targets = [part.strip().lower() for part in line.partition("=")[2].split(",")]
            matches = [_INF_TARGET_RE.fullmatch(target) for target in targets]
            present = {name for name in sections if name.split(".")[0] == f"[{models}"}
            if not targets or not all(matches) or present != {f"[{models}.{t}" for t in targets}:
                raise ValueError(f"{path}: cannot tell which Windows builds this entry installs on: {line}")
            builds += [int(match[1]) for match in matches]
    if not builds:
        raise ValueError(f"{path}: no [Manufacturer] entry")
    return min(builds)


def audit_import_floor(
    imports: Dict[str, List[str]], floor: Dict[Tuple[str, str], int], target_build: int
) -> List[str]:
    """Every import must be exported by the oldest Windows build the INF installs on.

    Fails closed on a missing or empty import list and on an entry whose name `parse_pe64` could not
    read (`unmapped#...`). Delay imports are not read; the driver image has none.
    """
    errors: List[str] = []
    if not any(dll.lower() == "ntoskrnl.exe" and funcs for dll, funcs in imports.items()):
        errors.append("no ntoskrnl.exe imports were read from the image")
    for dll, funcs in imports.items():
        if not funcs:
            errors.append(f"import table of {dll} is empty or unreadable")
        for name in funcs:
            build = floor.get((dll.lower(), name))
            if name.startswith("ordinal#"):
                errors.append(f"import by ordinal {dll}!{name} cannot be checked against a Windows build")
            elif name.startswith("unmapped#"):
                errors.append(f"import {dll}!{name} has a name that cannot be read from the image")
            elif build is None:
                errors.append(f"import {dll}!{name} has no row in kernel-wddm/defs/import-floor.csv")
            elif build > target_build:
                errors.append(
                    f"import {dll}!{name} needs Windows build {build}, but the INF installs from build {target_build}"
                )
    return errors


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


def audit_pe_image(
    img: Pe64Image,
    disasm: str | None = None,
    import_floor: Dict[Tuple[str, str], int] | None = None,
    target_build: int | None = None,
) -> Dict[str, object]:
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

    if (import_floor is None) != (target_build is None):
        raise ValueError("import_floor and target_build belong together: pass both or neither")
    if import_floor is not None and target_build is not None:
        errors.extend(audit_import_floor(img.imports, import_floor, target_build))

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
        "inf_min_build": target_build,
        "largest_stack": largest_stack,
        "simd_instructions": simd_count,
        "passed": len(errors) == 0,
        "errors": errors,
    }


OBJDUMP_TIMEOUT_SECONDS = 120


def run_llvm_objdump(pe_path: Path) -> str:
    objdump = shutil.which("llvm-objdump")
    if not objdump:
        raise RuntimeError("llvm-objdump not found in PATH")
    try:
        proc = subprocess.run(
            [objdump, "-d", "--no-show-raw-insn", str(pe_path)],
            capture_output=True,
            text=True,
            check=False,
            timeout=OBJDUMP_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        raise RuntimeError(
            f"llvm-objdump timed out after {OBJDUMP_TIMEOUT_SECONDS}s"
        ) from exc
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
    report = audit_pe_image(img, disasm, load_import_floor(), inf_min_build())
    print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
