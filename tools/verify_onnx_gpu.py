"""User-mode GPU check: DXGI adapter list, ONNX Runtime DirectML (D3D12) and CUDA.

Runs one ONNX model on the CPU as the reference and on the GPU execution providers available in
this Python environment, and checks the GPU output against the CPU output (max_abs_err, cos_sim)
plus the fastest and median of N timed runs. A provider that silently falls back to the CPU
counts as a failure, and so does a GPU session in which the GPU ran none of the model's nodes
(node placement is read from an ONNX Runtime profile). onnxruntime-directml and onnxruntime-gpu
cannot be installed in the same environment, so tools/verify_onnx_gpu.ps1 runs this script once
in each of two venvs, with --require naming the GPU check each venv must run, and bounds each run
with a timeout (AGENTS.md). Run directly, this script has no time limit of its own.

DirectML runs on the first NVIDIA (VEN_10DE) DXGI adapter unless --dml-adapter gives a DXGI
adapter index; the chosen adapter is logged. CUDA math is forced to FP32 (NVIDIA_TF32_OVERRIDE=0).

Usage: python verify_onnx_gpu.py --model resnet50.onnx [--runs 20] [--dxgi] [--require DirectML]
       [--dml-adapter N] [--log out.txt]
"""

import argparse
import collections
import ctypes
import json
import os
import sys
import tempfile
import time

TF32_PREVIOUS = os.environ.get("NVIDIA_TF32_OVERRIDE")
os.environ["NVIDIA_TF32_OVERRIDE"] = "0"  # FP32 math on the CUDA path, as in upstream's runs

import numpy as np

NVIDIA_VENDOR_ID = 0x10DE
DXGI_ADAPTER_FLAG_SOFTWARE = 0x2
TARGETS = {"DirectML": "DmlExecutionProvider", "CUDA": "CUDAExecutionProvider"}


def log(msg, fh):
    print(msg, flush=True)
    if fh:
        fh.write(msg + "\n")
        fh.flush()


def dxgi_adapters():
    """Lists DXGI adapters via CreateDXGIFactory1 / EnumAdapters1 / GetDesc1 (ctypes, no extras)."""

    class LUID(ctypes.Structure):
        _fields_ = [("Low", ctypes.c_uint32), ("High", ctypes.c_int32)]

    class DESC1(ctypes.Structure):
        _fields_ = [
            ("Description", ctypes.c_wchar * 128),
            ("VendorId", ctypes.c_uint),
            ("DeviceId", ctypes.c_uint),
            ("SubSysId", ctypes.c_uint),
            ("Revision", ctypes.c_uint),
            ("DedicatedVideoMemory", ctypes.c_size_t),
            ("DedicatedSystemMemory", ctypes.c_size_t),
            ("SharedSystemMemory", ctypes.c_size_t),
            ("AdapterLuid", LUID),
            ("Flags", ctypes.c_uint),
        ]

    class GUID(ctypes.Structure):
        _fields_ = [("a", ctypes.c_uint32), ("b", ctypes.c_uint16), ("c", ctypes.c_uint16), ("d", ctypes.c_ubyte * 8)]

    iid = GUID(0x770AAE78, 0xF26F, 0x4DBA, (ctypes.c_ubyte * 8)(0xA8, 0x29, 0x25, 0x3C, 0x83, 0xD1, 0xB3, 0x87))
    factory = ctypes.c_void_p()
    hr = ctypes.windll.dxgi.CreateDXGIFactory1(ctypes.byref(iid), ctypes.byref(factory))
    if hr != 0:
        raise OSError(f"CreateDXGIFactory1 failed: 0x{hr & 0xFFFFFFFF:08x}")

    def method(obj, index, *argtypes):
        vtbl = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        return ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *argtypes)(vtbl[index])

    out = []
    i = 0
    while True:
        adapter = ctypes.c_void_p()
        hr = method(factory, 12, ctypes.c_uint, ctypes.POINTER(ctypes.c_void_p))(factory, i, ctypes.byref(adapter))
        if hr != 0:  # DXGI_ERROR_NOT_FOUND ends the list
            break
        d = DESC1()
        hr = method(adapter, 10, ctypes.POINTER(DESC1))(adapter, ctypes.byref(d))
        method(adapter, 2)(adapter)  # Release
        if hr != 0:
            # Skipping it would shift every later index, and DirectML's device_id is that index.
            method(factory, 2)(factory)
            raise OSError(f"IDXGIAdapter1::GetDesc1 failed for adapter {i}: 0x{hr & 0xFFFFFFFF:08x}")
        out.append(d)
        i += 1
    method(factory, 2)(factory)
    return out


def pick_dml_adapter(adapters, requested):
    """DXGI adapter index for DirectML, or None: the requested index, else the first NVIDIA one.

    DirectML's device_id is the adapter's position in DXGI enumeration order.
    """
    if requested is not None:
        return requested if 0 <= requested < len(adapters) else None
    for i, d in enumerate(adapters):
        if d.VendorId == NVIDIA_VENDOR_ID and not d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE:
            return i
    return None


def node_placement(events):
    """Counts the profiled model nodes per execution provider (one count per node, not per run)."""
    seen = {}
    for ev in events:
        if ev.get("cat") != "Node" or not ev.get("name", "").endswith("_kernel_time"):
            continue
        provider = ev.get("args", {}).get("provider")
        if provider:
            seen[ev["name"]] = provider
    return collections.Counter(seen.values())


def profile_placement(ort, model, providers, feed):
    """Runs the model once in a profiled session and returns node counts per provider."""
    with tempfile.TemporaryDirectory(prefix="onnx_gpu_prof_") as tmp:
        so = ort.SessionOptions()
        so.log_severity_level = 3
        so.enable_profiling = True
        so.profile_file_prefix = os.path.join(tmp, "prof")
        sess = ort.InferenceSession(model, sess_options=so, providers=providers)
        sess.run(None, feed)
        path = sess.end_profiling()
        with open(path, encoding="utf-8") as f:
            events = json.load(f)
        del sess
    return node_placement(events)


def compare(ref, out):
    a = ref.astype(np.float64).ravel()
    b = out.astype(np.float64).ravel()
    err = float(np.max(np.abs(a - b)))
    cos = float(np.dot(a, b) / (np.linalg.norm(a) * np.linalg.norm(b) + 1e-300))
    return err, cos


def run_ep(ort, model, providers, feed, runs):
    so = ort.SessionOptions()
    so.log_severity_level = 3
    t0 = time.perf_counter()
    sess = ort.InferenceSession(model, sess_options=so, providers=providers)
    load_ms = (time.perf_counter() - t0) * 1000
    used = sess.get_providers()
    out = sess.run(None, feed)[0]  # warm-up
    sess.run(None, feed)
    times = []
    for _ in range(runs):
        t = time.perf_counter()
        out = sess.run(None, feed)[0]
        times.append((time.perf_counter() - t) * 1000)
    return out, used, load_ms, min(times), float(np.median(times))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--runs", type=int, default=20)
    ap.add_argument("--dxgi", action="store_true", help="also list DXGI adapters")
    ap.add_argument(
        "--require",
        action="append",
        choices=sorted(TARGETS),
        default=[],
        help="GPU check that must run; a missing provider is a failure (repeatable)",
    )
    ap.add_argument("--dml-adapter", type=int, default=None, help="DXGI adapter index for DirectML")
    ap.add_argument("--log", default="")
    args = ap.parse_args()
    if args.runs < 1:
        ap.error("--runs must be at least 1")
    if args.dml_adapter is not None and args.dml_adapter < 0:
        ap.error("--dml-adapter must be 0 or more")
    fh = open(args.log, "a", encoding="utf-8") if args.log else None
    failures = 0

    if TF32_PREVIOUS not in (None, "0"):
        log(f"note: NVIDIA_TF32_OVERRIDE was {TF32_PREVIOUS!r}, forced to '0'", fh)
    log("NVIDIA_TF32_OVERRIDE=0 (FP32 CUDA math)", fh)

    # Read the adapter list whenever it may be needed (DirectML picks its adapter from it);
    # --dxgi only decides whether it is printed.
    adapters = None
    adapter_error = None
    try:
        adapters = dxgi_adapters()
    except (OSError, AttributeError) as e:  # AttributeError: no ctypes.windll off Windows
        adapter_error = str(e)
    if args.dxgi:
        log("[DXGI] adapters:", fh)
        if adapter_error:
            log(f"  FAIL: {adapter_error}", fh)
            failures += 1
        for i, d in enumerate(adapters or []):
            log(
                f"  {i}: {d.Description}  VEN_{d.VendorId:04X} DEV_{d.DeviceId:04X}  "
                f"dedicated {d.DedicatedVideoMemory >> 20:,} MiB  shared {d.SharedSystemMemory >> 20:,} MiB  "
                f"flags 0x{d.Flags:x}",
                fh,
            )

    import onnxruntime as ort

    if hasattr(ort, "preload_dlls"):
        try:
            ort.preload_dlls()  # CUDA / cuDNN DLLs from the nvidia-* pip packages, if installed
        except Exception as e:  # noqa: BLE001
            log(f"  note: preload_dlls: {e}", fh)
    avail = ort.get_available_providers()
    log(f"onnxruntime {ort.__version__}  providers: {', '.join(avail)}", fh)

    probe = ort.InferenceSession(args.model, providers=["CPUExecutionProvider"])
    inp = probe.get_inputs()[0]
    shape = [d if isinstance(d, int) else 1 for d in inp.shape]
    rng = np.random.default_rng(1234)
    feed = {inp.name: rng.standard_normal(shape, dtype=np.float32)}
    ref, _, _, cpu_min, cpu_med = run_ep(ort, args.model, ["CPUExecutionProvider"], feed, max(3, args.runs // 4))
    try:
        import onnx

        nodes = len(onnx.load(args.model).graph.node)
    except ImportError:
        nodes = "?"
    log(f"model {os.path.basename(args.model)}  nodes {nodes}  input {inp.name} {shape}", fh)
    log(f"[CPU]  min {cpu_min:.3f} ms  median {cpu_med:.3f} ms (reference)", fh)

    checked = 0
    for name, ep in TARGETS.items():
        if ep not in avail:
            if name in args.require:
                log(f"[{name}] FAIL: {ep} is not available in this environment", fh)
                failures += 1
            continue
        checked += 1  # this GPU provider is present; any failure below is reported for it
        device_id = 0
        if name == "DirectML":
            if adapters is None:
                log(f"[{name}] FAIL: no DXGI adapter list ({adapter_error or 'not read'})", fh)
                failures += 1
                continue
            device_id = pick_dml_adapter(adapters, args.dml_adapter)
            if device_id is None:
                want = f"index {args.dml_adapter}" if args.dml_adapter is not None else "an NVIDIA adapter"
                log(f"[{name}] FAIL: DXGI has no {want}", fh)
                failures += 1
                continue
            d = adapters[device_id]
            log(f"[{name}] adapter {device_id}: {d.Description}  VEN_{d.VendorId:04X} DEV_{d.DeviceId:04X}", fh)
        providers = [(ep, {"device_id": device_id}), "CPUExecutionProvider"]
        try:
            out, used, load_ms, mn, med = run_ep(ort, args.model, providers, feed, args.runs)
        except Exception as e:  # noqa: BLE001
            log(f"[{name}] FAIL: {e}", fh)
            failures += 1
            continue
        # A session that fell back to the CPU gets no second, profiled session.
        if used[0] != ep:
            log(f"[{name}] FAIL: session fell back to {used}", fh)
            failures += 1
            continue
        try:
            placement = profile_placement(ort, args.model, providers, feed)
        except Exception as e:  # noqa: BLE001
            log(f"[{name}] FAIL: {e}", fh)
            failures += 1
            continue
        split = ", ".join(f"{p} {n}" for p, n in placement.most_common()) or "none"
        log(f"[{name}] nodes per provider: {split}", fh)
        if placement[ep] == 0:
            log(f"[{name}] FAIL: {ep} ran none of the model's nodes", fh)
            failures += 1
            continue
        err, cos = compare(ref, out)
        ok = cos > 0.99999 and err < 1e-3
        failures += 0 if ok else 1
        log(
            f"[{name}] {'PASS' if ok else 'FAIL'}  min {mn:.3f} ms  median {med:.3f} ms  load {load_ms:.0f} ms  "
            f"max_abs_err {err:.6e}  cos_sim {cos:.8f}",
            fh,
        )
    if checked == 0:
        log("FAIL: no GPU check ran (no GPU execution provider in this environment)", fh)
        failures += 1
    log(f"RESULT: {'PASS' if failures == 0 else f'{failures} FAILURE(S)'}", fh)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
