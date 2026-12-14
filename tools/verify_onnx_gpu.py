"""User-mode GPU check: DXGI adapter list, ONNX Runtime DirectML (D3D12) and CUDA.

Runs one ONNX model on the CPU as the reference and on the GPU execution providers available in
this Python environment, and checks the GPU output against the CPU output (max_abs_err, cos_sim)
plus the fastest and median of N timed runs. A provider that silently falls back to the CPU
counts as a failure. onnxruntime-directml and onnxruntime-gpu cannot be installed in the same
environment, so tools/verify_onnx_gpu.ps1 runs this script once in each of two venvs.

Usage: python verify_onnx_gpu.py --model resnet50.onnx [--runs 20] [--dxgi] [--log out.txt]
"""

import argparse
import ctypes
import os
import sys
import time

os.environ.setdefault("NVIDIA_TF32_OVERRIDE", "0")  # FP32 math on the CUDA path, as in upstream's runs

import numpy as np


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
        method(adapter, 10, ctypes.POINTER(DESC1))(adapter, ctypes.byref(d))
        out.append(d)
        method(adapter, 2)(adapter)  # Release
        i += 1
    method(factory, 2)(factory)
    return out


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
    ap.add_argument("--log", default="")
    args = ap.parse_args()
    fh = open(args.log, "a", encoding="utf-8") if args.log else None
    failures = 0

    if args.dxgi:
        log("[DXGI] adapters:", fh)
        try:
            for d in dxgi_adapters():
                log(
                    f"  {d.Description}  VEN_{d.VendorId:04X} DEV_{d.DeviceId:04X}  "
                    f"dedicated {d.DedicatedVideoMemory >> 20:,} MiB  shared {d.SharedSystemMemory >> 20:,} MiB  "
                    f"flags 0x{d.Flags:x}",
                    fh,
                )
        except OSError as e:
            log(f"  FAIL: {e}", fh)
            failures += 1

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

    targets = [
        ("DirectML", "DmlExecutionProvider", [("DmlExecutionProvider", {"device_id": 0}), "CPUExecutionProvider"]),
        ("CUDA", "CUDAExecutionProvider", [("CUDAExecutionProvider", {"device_id": 0}), "CPUExecutionProvider"]),
    ]
    for name, ep, providers in targets:
        if ep not in avail:
            continue
        try:
            out, used, load_ms, mn, med = run_ep(ort, args.model, providers, feed, args.runs)
        except Exception as e:  # noqa: BLE001
            log(f"[{name}] FAIL: {e}", fh)
            failures += 1
            continue
        if used[0] != ep:
            log(f"[{name}] FAIL: session fell back to {used}", fh)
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
    log(f"RESULT: {'PASS' if failures == 0 else f'{failures} FAILURE(S)'}", fh)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
