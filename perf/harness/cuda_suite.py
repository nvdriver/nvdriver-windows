"""One CUDA run under the paired suite timeout. Importing never loads CUDA."""
import ast
import ctypes as C
import hashlib
import json
import re
import sys
from array import array
from fractions import Fraction
from pathlib import Path
from statistics import median
from time import perf_counter_ns

N = 1 << 20
BATCH = {"fill": 32, "dtoh": 1}
UNITS = {"fill": "Gelem/s", "dtoh": "GB/s"}
SAMPLES = 9
ZERO_DEVICE = hashlib.sha256(bytes(16)).hexdigest()


def unique_keys(items):
    obj = dict(items)
    if len(obj) != len(items):
        raise ValueError("duplicate JSON key")
    return obj


def kernel():
    # g_cuda runs the entire probe at import time. Read only its literal PTX template.
    path = Path(__file__).resolve().parents[2] / "tools/capsweep/helpers/g_cuda.py"
    for node in ast.parse(path.read_bytes()).body:
        if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) == "PTX":
            return (ast.literal_eval(node.value) % ("7.0", "sm_75")).encode()
    raise ValueError("capsweep PTX missing")


def expected():
    return array("I", (3 * i + 7 for i in range(N))).tobytes()


def contract(test, ptx, reference):
    return dict(test=test, elements=N, batch=BATCH[test],
                ptx_sha256=hashlib.sha256(ptx).hexdigest(),
                verified_sha256=hashlib.sha256(reference).hexdigest())


def rate(run, spec, tag, settings, seen):
    test = spec["test"]
    device = run["device"]
    times = run["ns"]
    if (run.get("failed", False) is not False or run.get("ok", True) is not True or run.get("error")
            or run["tag"] != tag or any(type(run[k]) != type(v) or run[k] != v for k, v in spec.items())
            or run.keys() - spec.keys() - {"device", "ns", "tag", "rate", "failed", "ok", "error"}
            or not isinstance(device, str) or not re.fullmatch("[0-9a-f]{64}", device)
            or device in (ZERO_DEVICE, "0" * 64) or settings.setdefault("device", device) != device
            or not isinstance(times, list) or len(times) != SAMPLES
            or any(type(t) is not int or t <= 0 for t in times) or sum(times) >= 120_000_000_000):
        raise ValueError(f"{test} {tag}: invalid CUDA result")
    record = (test, tuple(times))
    if record in seen:
        raise ValueError(f"{test} {tag}: duplicate timing record")
    seen.add(record)
    # Keep integer timings exact through the target comparison, even at 6:5.
    return Fraction(N * (BATCH[test] if test == "fill" else 4), median(times))


def measure(test, clear, launch, sync, readback, host, reference):
    times = []
    for sample in range(SAMPLES + 1):
        C.memset(host, 0, len(reference))
        clear()
        sync()
        if test == "fill":
            start = perf_counter_ns()
            for _ in range(BATCH[test]):
                launch()
            sync()
            elapsed = perf_counter_ns() - start
            readback()
        else:
            launch()
            sync()
            start = perf_counter_ns()
            readback()
            elapsed = perf_counter_ns() - start
        if elapsed <= 0 or host.raw != reference:
            raise ValueError(f"{test} sample {sample}: invalid timing or readback mismatch")
        if sample:
            times.append(elapsed)
    return times


def run(test, tag):
    if test not in UNITS or not re.fullmatch(r"warm|r[1-9][0-9]*", tag):
        raise ValueError("invalid CUDA workload or tag")
    if C.sizeof(C.c_void_p) != 8 or sys.version_info < (3, 9):
        raise RuntimeError("64-bit Python 3.9+ required")
    ptx, reference = kernel(), expected()
    cu = C.WinDLL("nvcuda.dll", winmode=0x800)  # LOAD_LIBRARY_SEARCH_SYSTEM32

    def check(function, *args):
        result = function(*args)
        if result:
            raise RuntimeError(f"{function.__name__}: CUresult {result}")

    dev, ctx, mod, fn = C.c_int(), C.c_void_p(), C.c_void_p(), C.c_void_p()
    uuid = C.create_string_buffer(16)
    check(cu.cuInit, 0)
    count_devices = C.c_int()
    check(cu.cuDeviceGetCount, C.byref(count_devices))
    if count_devices.value != 1:
        raise ValueError("expected exactly one CUDA device")
    check(cu.cuDeviceGet, C.byref(dev), 0)
    check(cu.cuDeviceGetUuid, uuid, dev)
    if not any(uuid.raw):
        raise ValueError("invalid CUDA device UUID")
    check(cu.cuCtxCreate_v2, C.byref(ctx), 0, dev)
    try:
        check(cu.cuModuleLoadData, C.byref(mod), C.c_char_p(ptx))
        check(cu.cuModuleGetFunction, C.byref(fn), mod, b"fill")
        ptr, count = C.c_uint64(), C.c_uint32(N)
        size = C.c_size_t(len(reference))
        host = C.create_string_buffer(size.value)
        check(cu.cuMemAlloc_v2, C.byref(ptr), size)
        params = (C.c_void_p * 2)(C.addressof(ptr), C.addressof(count))
        times = measure(test,
                        lambda: check(cu.cuMemsetD8_v2, ptr, 0, size),
                        lambda: check(cu.cuLaunchKernel, fn, N // 128, 1, 1, 128, 1, 1, 0, None, params, None),
                        lambda: check(cu.cuCtxSynchronize),
                        lambda: check(cu.cuMemcpyDtoH_v2, host, ptr, size), host, reference)
    finally:
        # Destroying this private context releases its module and allocation together.
        check(cu.cuCtxDestroy_v2, ctx)
    return dict(contract(test, ptx, reference), tag=tag, device=hashlib.sha256(uuid.raw).hexdigest(), ns=times)


if __name__ == "__main__":
    print(json.dumps(run(*sys.argv[1:])))
