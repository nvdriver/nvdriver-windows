"""Compare the miniport's compile-time slot proofs and assignments to WDK names.

Rust checks the actual layout while building the SYS. This independent check catches
a mistaken proof copied along with a field and a handler wired to the wrong field.
It does not infer whether a capability should be enabled or a handler is correct.
"""

import csv
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = ROOT / "analysis/closed-driver-621/wddm-callback-inventory.csv"
SOURCE = ROOT / "kernel-wddm/src/dxgk.rs"


def signature(source, handler):
    """Match the Windows x64 register/stack types in the WDK call probes."""
    match = re.search(
        rf'\bfn {handler}\(([^()]*)\)\s*(?:->\s*(\w+))?\s*\{{', source
    )
    if not match:
        raise ValueError(f"Cannot read prototype of {handler}")

    def lowered(ty):
        if ty.startswith(("*mut ", "*const ")) or ty == "Pvoid":
            return "ptr"
        # DXGKARG_CONTROLINTERRUPT2 is passed by value. Rust checks its size.
        types = {"NtStatusRaw": "i32", "u32": "i32", "u8": "i8", "usize": "i64",
                 "DxgkArgControlInterrupt2": "i64", "void": "void"}
        if ty not in types:
            raise ValueError(f"Review x64 calling convention for {handler} type {ty}")
        return types[ty]

    args = [lowered(p.partition(":")[2].strip()) for p in match[1].split(",") if p.strip()]
    return f"{lowered(match[2] or 'void')}({','.join(args)})"


def check(source):
    with INVENTORY.open(encoding="utf-8", newline="") as stream:
        rows = list(csv.DictReader(stream))
    offsets = [int(row["offset"], 16) for row in rows]
    if offsets != list(range(0, 0x608, 8)):
        raise ValueError("Missing or duplicated WDK offsets")
    by_offset = dict(zip(offsets, rows, strict=True))
    code = re.sub(r"//.*", "", source.read_text(encoding="utf-8"))
    proofs = {}
    for field, raw_offset in re.findall(
        r"offset_of!\(\s*DriverInitializationData,\s*(\w+)\s*\)\s*==\s*(0x[\da-fA-F]+)",
        code,
    ):
        offset_val = int(raw_offset, 16)
        if field in proofs and proofs[field] != offset_val:
            raise ValueError(f"Conflicting offset_of! proofs for {field}")
        proofs[field] = offset_val
    assignments = re.findall(
        r"table\.(dxgk_ddi_\w+)\s*=\s*Some\(\s*(\w+)\s*\)", code,
    )
    if len(assignments) != len(re.findall(r"table\.dxgk_ddi_\w+\s*=", code)):
        raise ValueError("Unrecognized registration syntax")
    errors = []
    seen = set()
    for field, handler in assignments:
        if field in seen or field != handler:
            errors.append(f"Unexpected registration {field} -> {handler}")
        seen.add(field)
        if field not in proofs:
            errors.append(f"Missing offset_of! proof for {field}")
            continue
        offset = proofs[field]
        if offset not in by_offset:
            errors.append(f"Unknown WDK offset {offset:#05x} for {field}")
            continue
        wdk = by_offset[offset]["wdk_field"]
        name = field.replace("_mpo3", "_with_multi_plane_overlay3")
        if name.replace("_", "") != wdk.lower():
            errors.append(f"{offset:#05x} expected {wdk}, found {field}")
        actual = signature(code, handler)
        expected_abi = by_offset[offset]["wdk_x64_abi"]
        if actual != expected_abi:
            errors.append(f"{field} expected {expected_abi}, found {actual}")
    expected = {r["rust_candidate"] for r in rows[1:] if r["rust_candidate"]}
    if seen != expected:
        errors.append(f"Registrations changed, review inventory for {sorted(seen ^ expected)}")
    if errors:
        raise ValueError("\n".join(errors))
    print(f"Checked {len(seen)} WDDM callback assignments against WDK offsets and x64 signatures")


if __name__ == "__main__":
    try:
        check(Path(sys.argv[1]) if len(sys.argv) > 1 else SOURCE)
    except ValueError as exc:
        sys.exit(str(exc))
