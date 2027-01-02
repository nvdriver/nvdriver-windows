# DirectML group: one small Conv+Relu+GlobalAveragePool+MatMul inference through onnxruntime-directml on the
# NVIDIA adapter, compared with the CPU execution provider. The ONNX model is built by hand (no onnx package).
import os, struct, sys
from common import Results, TOOLS, nvidia_adapter

R = Results("directml")


# ---- minimal protobuf writer ----
def varint(n):
    out = bytearray()
    while True:
        b = n & 0x7f
        n >>= 7
        out.append(b | (0x80 if n else 0))
        if not n:
            return bytes(out)


def fv(field, n):
    return varint(field << 3) + varint(n)


def fb(field, data):
    if isinstance(data, str):
        data = data.encode()
    return varint((field << 3) | 2) + varint(len(data)) + data


def tensor(name, dims, floats):
    return b"".join(fv(1, d) for d in dims) + fv(2, 1) + fb(8, name) + fb(9, struct.pack("<%df" % len(floats), *floats))


def value_info(name, dims):
    shape = b"".join(fb(1, fv(1, d)) for d in dims)
    return fb(1, name) + fb(2, fb(1, fv(1, 1) + fb(2, shape)))


def attr_ints(name, ints):
    return fb(1, name) + b"".join(fv(8, i) for i in ints) + fv(20, 7)


def node(op, inputs, outputs, attrs=()):
    return b"".join(fb(1, i) for i in inputs) + b"".join(fb(2, o) for o in outputs) + fb(3, op + "_" + outputs[0]) + \
        fb(4, op) + b"".join(fb(5, a) for a in attrs)


def build_model():
    import random
    rnd = random.Random(1234)
    w = [rnd.uniform(-0.5, 0.5) for _ in range(8 * 3 * 3 * 3)]
    b = [rnd.uniform(-0.1, 0.1) for _ in range(8)]
    fc = [rnd.uniform(-0.5, 0.5) for _ in range(8 * 4)]
    g = b""
    g += fb(1, node("Conv", ["x", "w", "b"], ["c"], [attr_ints("kernel_shape", [3, 3]), attr_ints("pads", [1, 1, 1, 1])]))
    g += fb(1, node("Relu", ["c"], ["r"]))
    g += fb(1, node("GlobalAveragePool", ["r"], ["p"]))
    g += fb(1, node("Flatten", ["p"], ["f"]))
    g += fb(1, node("MatMul", ["f", "fc"], ["y"]))
    g += fb(2, "capsweep_tiny")
    g += fb(5, tensor("w", [8, 3, 3, 3], w)) + fb(5, tensor("b", [8], b)) + fb(5, tensor("fc", [8, 4], fc))
    g += fb(11, value_info("x", [1, 3, 64, 64]))
    g += fb(12, value_info("y", [1, 4]))
    return fv(1, 8) + fb(2, "capsweep") + fb(8, fb(1, "") + fv(2, 13)) + fb(7, g)


def is_missing_optional_dml_pkg(exc):
    return isinstance(exc, ModuleNotFoundError) and exc.name in ('numpy', 'onnxruntime')

ort = np = None
with R.test("directml.runtime") as t:
    p = os.path.join(TOOLS, "ort_dml")
    t.ev["package_dir_present"] = os.path.isdir(os.path.join(p, "onnxruntime"))
    sys.path.insert(0, p)
    try:
        import numpy as np
        import onnxruntime as ort
    except ModuleNotFoundError as exc:
        if not is_missing_optional_dml_pkg(exc):
            raise
        ort = np = None
        t.nt(f"DirectML dependency missing: {exc}")
    if ort is not None and np is not None:
        t.ev["onnxruntime_version"] = ort.__version__
        t.ev["numpy_version"] = np.__version__
        t.ev["available_providers"] = ort.get_available_providers()
        dml = os.path.join(p, "onnxruntime", "capi", "DirectML.dll")
        t.ev["bundled_DirectML_dll"] = os.path.exists(dml)
        if "DmlExecutionProvider" not in ort.get_available_providers():
            t.fail("DmlExecutionProvider not in onnxruntime.get_available_providers()")

if ort is not None and np is not None:
    with R.test("directml.inference") as t:
        idx, adapter, desc = nvidia_adapter()
        t.ev["dxgi_adapter_index"] = idx
        t.ev["adapter"] = desc.Description
        model = build_model()
        x = np.random.default_rng(7).standard_normal((1, 3, 64, 64), dtype=np.float32)
        cpu = ort.InferenceSession(model, providers=["CPUExecutionProvider"])
        ref = cpu.run(None, {"x": x})[0]
        so = ort.SessionOptions()
        so.add_session_config_entry("session.disable_cpu_ep_fallback", "1")  # every node must run on DML
        sess = ort.InferenceSession(model, sess_options=so,
                                    providers=[("DmlExecutionProvider", {"device_id": idx})])
        t.ev["session_providers"] = sess.get_providers()
        import time
        y = sess.run(None, {"x": x})[0]
        t0 = time.perf_counter()
        for _ in range(20):
            y = sess.run(None, {"x": x})[0]
        t.ev["avg_ms_over_20_runs"] = round((time.perf_counter() - t0) * 1000 / 20, 3)
        err = float(np.max(np.abs(y - ref)))
        cos = float(np.dot(y.ravel(), ref.ravel()) / (np.linalg.norm(y) * np.linalg.norm(ref)))
        t.ev["output_dml"] = [float(v) for v in y.ravel()]
        t.ev["output_cpu"] = [float(v) for v in ref.ravel()]
        t.ev["max_abs_err_vs_cpu"] = err
        t.ev["cos_sim_vs_cpu"] = cos
        t.ev["cpu_fallback_disabled"] = True
        if sess.get_providers()[0] != "DmlExecutionProvider":
            t.fail("session did not bind DmlExecutionProvider: %s" % sess.get_providers())
        elif not np.all(np.isfinite(y)) or not np.all(np.isfinite(ref)) or not np.isfinite(err) or err > 1e-3:
            t.fail("DirectML output differs from CPU reference or is not finite, max_abs_err=%g" % err)
        else:
            t.ok("Conv/Relu/GlobalAveragePool/Flatten/MatMul ran on DirectML (CPU fallback disabled), max_abs_err=%.3g" % err)

R.done()
