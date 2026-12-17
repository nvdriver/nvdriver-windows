"""Opt-in RTX 2070 inventory and small CUDA inference correctness probe.

No driver installation, privileged changes, downloads, model files, network I/O,
or hardware reset. Run on stock Windows first; experimental driver use belongs
inside a disposable passthrough VM after the repository's validation gate.
"""
from __future__ import annotations

import argparse
import csv
import json
import math
import platform
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

RTX2070_IDS = frozenset({"1F02", "1F07", "1F10", "1F14", "1F50", "1F54"})
FIELDS = ("index", "name", "pci.bus_id", "pci.device_id", "driver_version", "memory.total")


def pci_device_id(value: str) -> str:
    # NVIDIA-SMI reports a packed device/vendor ID, e.g. 0x1F1010DE.
    match = re.fullmatch(r"(?:0x)?([0-9a-f]{4})10de", value.strip(), re.IGNORECASE)
    if match is None:
        raise ValueError(f"Expected NVIDIA PCI device/vendor ID: {value!r}")
    return match.group(1).upper()


def is_rtx2070(name: str, capability: tuple[int, int]) -> bool:
    return capability == (7, 5) and bool(
        re.search(r"\bRTX\s+2070\b(?!\s+SUPER\b)", name, re.IGNORECASE)
    )


def parse_inventory(text: str) -> list[dict]:
    rows = []
    for row in csv.reader(text.splitlines(), skipinitialspace=True):
        if not row:
            continue
        if len(row) != len(FIELDS):
            raise ValueError(f"Expected {len(FIELDS)} columns, got {len(row)}")
        item = dict(zip(FIELDS, (value.strip() for value in row)))
        item["device_id"] = pci_device_id(item["pci.device_id"])
        item["rtx2070_candidate"] = item["device_id"] in RTX2070_IDS
        rows.append(item)
    return rows


def inventory() -> list[dict]:
    nvidia_smi = shutil.which("nvidia-smi")
    if not nvidia_smi:
        raise RuntimeError("nvidia-smi not found; no inventory evidence collected")
    completed = subprocess.run(
        [nvidia_smi, "--query-gpu=" + ",".join(FIELDS), "--format=csv,noheader,nounits"],
        capture_output=True, text=True, timeout=15, check=True,
    )
    return parse_inventory(completed.stdout)


def compute(device_index: int) -> dict:
    import torch  # Optional dependency; inventory and offline tests never import it.

    if not torch.cuda.is_available():
        raise RuntimeError("CUDA is unavailable; CPU fallback is not a pass")
    if not 0 <= device_index < torch.cuda.device_count():
        raise ValueError("CUDA device ordinal is out of range")
    device = torch.device("cuda", device_index)
    name = torch.cuda.get_device_name(device)
    capability = torch.cuda.get_device_capability(device)
    if not is_rtx2070(name, capability):
        raise RuntimeError(f"Selected device {name!r} / CC {capability} is not RTX 2070 Turing")

    # Small exact-integer fixtures; the operations fit comfortably in FP16.
    # Same inputs for stock / experimental, no random seed or model download.
    x = (torch.arange(8 * 32, dtype=torch.float32).reshape(8, 32) % 5) - 2
    w1 = (torch.arange(32 * 16, dtype=torch.float32).reshape(32, 16) % 3) - 1
    w2 = (torch.arange(16 * 8, dtype=torch.float32).reshape(16, 8) % 3) - 1
    expected = torch.relu(x @ w1) @ w2
    checks = []
    with torch.inference_mode():
        for dtype in (torch.float32, torch.float16):
            start = time.perf_counter()
            x_gpu, w1_gpu, w2_gpu = (t.to(device=device, dtype=dtype) for t in (x, w1, w2))
            if not torch.equal(x_gpu.cpu().float(), x):
                raise RuntimeError(f"{dtype}: host/device copy mismatch")
            actual_gpu = torch.relu(x_gpu @ w1_gpu) @ w2_gpu
            if actual_gpu.device != device:
                raise RuntimeError("Unexpected CPU fallback")
            torch.cuda.synchronize(device)
            actual = actual_gpu.cpu().float()
            error = (actual - expected).abs().max().item()
            passed = math.isfinite(error) and torch.equal(actual, expected)
            checks.append({
                "dtype": str(dtype),
                "max_abs_error": error if math.isfinite(error) else None,
                "passed": bool(passed),
                "elapsed_ms_including_transfer": round((time.perf_counter() - start) * 1000, 3),
            })
            if not passed:
                break
    return {
        "device": name,
        "cuda_ordinal": device_index,
        "capability": list(capability),
        "torch_version": str(torch.__version__),
        "torch_cuda_build": torch.version.cuda,
        "checks": checks,
        "passed": len(checks) == 2 and all(check["passed"] for check in checks),
    }


def run_compute_worker(device_index: int, timeout: int) -> dict:
    # Separate process to bound hangs in context initialization or dispatch.
    process = subprocess.run(
        [sys.executable, str(Path(__file__).resolve()), "--worker", "--device", str(device_index)],
        capture_output=True, text=True, timeout=timeout, check=True,
    )
    return json.loads(process.stdout)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compute", action="store_true", help="Explicitly run the small CUDA probe")
    parser.add_argument("--device", type=int, help="Explicit CUDA ordinal for compute (not the SMI index)")
    parser.add_argument("--timeout", type=int, default=60, choices=range(10, 121), metavar="10..120")
    parser.add_argument("--driver-label", choices=("stock", "experimental", "unknown"), default="unknown",
                        help="Operator-supplied label, not independent driver provenance")
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if (args.compute or args.worker) and args.device is None:
        parser.error("compute requires --device; no implicit GPU selection")

    if args.worker:
        # The parent handles the timeout and records failures.
        print(json.dumps(compute(args.device), allow_nan=False))
        return 0

    report = {
        "schema": 1,
        "platform": platform.system(),
        "os_release": platform.release(),
        "driver_label_operator_supplied": args.driver_label,
        "inventory": [],
        "compute": None,
        "passed": False,
    }
    try:
        report["inventory"] = inventory()
        if not any(row["rtx2070_candidate"] for row in report["inventory"]):
            raise RuntimeError("No known RTX 2070 PCI ID found in inventory")
        if args.compute:
            report["compute"] = run_compute_worker(args.device, args.timeout)
            report["passed"] = report["compute"]["passed"] is True
        else:
            report["passed"] = True  # Inventory only, never a compute result.
    except subprocess.TimeoutExpired:
        report["error"] = "Probe timed out; stop testing and inspect logs before retrying"
    except subprocess.CalledProcessError as error:
        report["error"] = f"Probe subprocess failed (exit {error.returncode})"
        report["diagnostic"] = (error.stderr or "").strip()[-2000:]
    except (OSError, ValueError, RuntimeError) as error:
        report["error"] = str(error)
    report["stage"] = "cuda_compute" if args.compute else "pci_inventory"
    print(json.dumps(report, indent=2, allow_nan=False))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
