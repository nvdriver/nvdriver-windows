"""RTX 2070 / SM75 user-space SGLang preflight (not a server or driver test).

Default: package metadata only, no third-party imports. Explicit --device
runs tiny FP16 operations in separate, time-bounded subprocesses on the stock
driver. No installs, model downloads, server launch, or privileged actions.
"""
from __future__ import annotations

import argparse
from importlib import metadata
import json
import math
import platform
from pathlib import Path
import subprocess
import sys

from turing_inference_probe import is_rtx2070

PACKAGES = ("torch", "sglang", "sgl-kernel", "sglang-kernel",
            "flashinfer-python", "triton")
OPERATIONS = ("torch_attention", "sgl_rmsnorm", "sgl_silu_and_mul")
MARKER = "SM75_RESULT="
ATOL = 0.005
RTOL = 0.005


def installed_versions():
    versions = {}
    for package in PACKAGES:
        try:
            versions[package] = metadata.version(package)
        except metadata.PackageNotFoundError:
            versions[package] = None
    return versions


def host_kind(system, release):
    if system == "Linux" and "microsoft" in release.lower():
        return "wsl"
    return system.lower()


def failure_category(message):
    lowered = message.lower()
    if any(s in lowered for s in ("no kernel image", "nokernelimage", "invalid device function")):
        return "kernel_architecture_error"
    if "out of memory" in lowered:
        return "out_of_memory"
    return "error"


def accuracy(actual, expected, correct_device):
    """Finite, elementwise FP16 comparison against CPU FP32 reference."""
    if not correct_device or len(actual) != len(expected) or not actual:
        return {"passed": False, "max_abs_error": None}
    if not all(math.isfinite(x) for x in (*actual, *expected)):
        return {"passed": False, "max_abs_error": None}
    errors = [abs(a - e) for a, e in zip(actual, expected)]
    return {
        "passed": all(err <= ATOL + RTOL * abs(e) for err, e in zip(errors, expected)),
        "max_abs_error": max(errors),
    }


def compute(operation, index):
    import torch
    from torch.nn import functional as F

    if not torch.cuda.is_available():
        raise RuntimeError("CUDA unavailable")
    if not 0 <= index < torch.cuda.device_count():
        raise ValueError("CUDA ordinal out of range")
    device = torch.device("cuda", index)
    name = torch.cuda.get_device_name(device)
    capability = torch.cuda.get_device_capability(device)
    if not is_rtx2070(name, capability):
        raise RuntimeError("Selected device is not an RTX 2070 / SM75")
    torch.cuda.set_device(device)

    info = {"device": name, "capability": list(capability), "cuda_ordinal": index,
            "torch_version": str(torch.__version__), "torch_cuda_build": torch.version.cuda,
            "torch_arch_list": torch.cuda.get_arch_list()}
    with torch.inference_mode():
        x = ((torch.arange(256, dtype=torch.float32) % 17) - 8) / 8
        if operation == "torch_attention":
            # Small causal attention, using PyTorch's math backend explicitly,
            # not FlashAttention or a silently selected fused kernel.
            from torch.nn.attention import SDPBackend, sdpa_kernel
            q = x.reshape(1, 1, 4, 64)
            k = q.flip(-1)
            v = q.flip(-2)
            expected = torch.softmax(
                (q @ k.transpose(-2, -1) / 8).masked_fill(
                    torch.ones(4, 4, dtype=torch.bool).triu(1), float("-inf")), dim=-1
            ) @ v
            with sdpa_kernel(SDPBackend.MATH):
                result = F.scaled_dot_product_attention(
                    q.to(device, torch.float16), k.to(device, torch.float16),
                    v.to(device, torch.float16), is_causal=True)
        elif operation == "sgl_rmsnorm":
            import sgl_kernel
            x = x.reshape(4, 64)
            weight = torch.ones(64, dtype=torch.float32)
            eps = 1e-6
            expected = x * torch.rsqrt(x.square().mean(-1, keepdim=True) + eps) * weight
            result = sgl_kernel.rmsnorm(x.to(device, torch.float16),
                                        weight.to(device, torch.float16), eps=eps)
        elif operation == "sgl_silu_and_mul":
            import sgl_kernel
            x = x.reshape(2, 128)
            a, b = x.chunk(2, dim=-1)
            expected = F.silu(a) * b
            result = sgl_kernel.silu_and_mul(x.to(device, torch.float16))
        else:
            raise ValueError("Unknown operation")

        torch.cuda.synchronize(device)
        good = (result.device == device and result.dtype == torch.float16
                and result.shape == expected.shape)
        comparison = accuracy(result.float().cpu().flatten().tolist(),
                              expected.flatten().tolist(), good)
    return {**info, **comparison, "status": "pass" if comparison["passed"] else "mismatch"}


def run_worker(operation, index, timeout):
    command = [sys.executable, str(Path(__file__).resolve()), "--device", str(index),
               "--worker", operation]
    try:
        proc = subprocess.run(command, capture_output=True, text=True, timeout=timeout,
                              check=False)
    except subprocess.TimeoutExpired:
        return {"status": "timeout", "passed": False}
    except OSError:
        return {"status": "worker_start_error", "passed": False}
    if proc.returncode != 0:
        return {"status": "worker_exit", "exit_code": proc.returncode, "passed": False}
    try:
        payload = next(line[len(MARKER):] for line in reversed(proc.stdout.splitlines())
                       if line.startswith(MARKER))
        result = json.loads(payload)
        if (not isinstance(result, dict) or not isinstance(result.get("passed"), bool)
                or not isinstance(result.get("status"), str)
                or result["passed"] != (result["status"] == "pass")):
            raise ValueError("Invalid result")
        return result
    except (StopIteration, ValueError, TypeError):
        return {"status": "invalid_worker_output", "passed": False}


def run_checks(index, timeout):
    results = {}
    # Stop after unexpected failures or timeouts. A missing compiled image is
    # the one targeted failure for which the independent SiLU contrast is useful.
    for operation in OPERATIONS:
        results[operation] = run_worker(operation, index, timeout)
        result = results[operation]
        if not result["passed"] and not (
            operation == "sgl_rmsnorm" and result["status"] == "kernel_architecture_error"
        ):
            break
    for operation in OPERATIONS:
        results.setdefault(operation, {"status": "not_run", "passed": False})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", type=int, help="Explicit CUDA ordinal; enables GPU checks")
    parser.add_argument("--timeout", type=int, choices=range(10, 121), default=60,
                        metavar="10..120", help="Seconds per GPU worker")
    parser.add_argument("--worker", choices=OPERATIONS, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.device is not None and args.device < 0:
        parser.error("CUDA ordinal must be nonnegative")
    if args.worker:
        if args.device is None:
            parser.error("worker requires --device")
        try:
            result = compute(args.worker, args.device)
        except Exception as exc:
            result = {"status": failure_category(str(exc)), "passed": False,
                      "error_type": type(exc).__name__, "error": str(exc)[:400]}
        print(MARKER + json.dumps(result, allow_nan=False))
        return 0

    versions = installed_versions()
    report = {
        "schema": 1,
        "host": host_kind(platform.system(), platform.release()),
        "python": platform.python_version(),
        "packages": versions,
        "mode": "inventory" if args.device is None else "gpu_operations",
        "cuda_ordinal": args.device,
        "gpu_operations": {},
        "operation_checks_passed": None,
        "sglang_server_verified": False,
    }
    if args.device is not None:
        report["gpu_operations"] = run_checks(args.device, args.timeout)
        report["operation_checks_passed"] = all(
            result["passed"] is True for result in report["gpu_operations"].values()
        )
    print(json.dumps(report, indent=2, allow_nan=False))
    return 0 if args.device is None or report["operation_checks_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
