# NVML + nvidia-smi group. READ-ONLY: only nvml*Get* / nvmlInit / nvmlShutdown are called.
import ctypes as C, os, re, sys
from common import Results, hx, run

R = Results("nvml")
vp, u32, u64 = C.c_void_p, C.c_uint32, C.c_uint64

# ---------- nvidia-smi ----------
with R.test("nvidia_smi.summary") as t:
    rc, out, err = run(["nvidia-smi"], 60)
    t.ev["rc"] = rc
    t.ev["ERR_cells"] = out.count("ERR!")
    m = re.search(r"NVIDIA-SMI\s+(\S+)\s+Driver Version:\s+(\S+)(?:\s+CUDA Version:\s+(\S+))?", out)
    if m:
        t.ev["nvidia_smi_version"], t.ev["driver_version"], t.ev["cuda_version"] = m.group(1), m.group(2), m.group(3)
    t.ev["stdout_head"] = out.splitlines()[:14]
    if rc != 0:
        t.ev["stderr"] = err.strip()[:500]
        t.fail("nvidia-smi exited %s" % rc)
    elif out.count("ERR!"):
        t.fail("%d ERR! cell(s) in nvidia-smi output" % out.count("ERR!"))

with R.test("nvidia_smi.query_full") as t:
    rc, out, err = run(["nvidia-smi", "-q"], 60)
    t.ev["rc"] = rc
    t.ev["ERR_cells"] = out.count("ERR!")
    t.ev["NA_cells"] = len(re.findall(r":\s+N/A\s*$", out, re.M))
    t.ev["line_count"] = len(out.splitlines())
    # every "key : value" line, keyed by its section path (GPU heading and banner lines dropped)
    fields, stack = {}, []
    for l in out.splitlines():
        if not l.strip() or l.startswith("="):
            continue
        indent = len(l) - len(l.lstrip())
        while stack and stack[-1][0] >= indent:
            stack.pop()
        if " : " in l or l.rstrip().endswith(" :"):
            k, v = l.split(" :", 1)
            path = " / ".join([n for i, n in stack if i > 0] + [k.strip()])
            base, n = path, 2
            while path in fields:
                path = "%s #%d" % (base, n)
                n += 1
            fields[path] = v.strip()
        else:
            stack.append((indent, l.strip()))
    t.ev["fields"] = fields
    t.ev["fields_NA"] = sorted(k for k, v in fields.items() if v == "N/A")
    if rc != 0:
        t.fail("nvidia-smi -q exited %s" % rc)
    elif out.count("ERR!"):
        t.fail("%d ERR! cell(s) in nvidia-smi -q output" % out.count("ERR!"))

with R.test("nvidia_smi.query_gpu_csv") as t:
    fields = ["name", "driver_version", "vbios_version", "pci.bus_id", "pstate", "temperature.gpu", "fan.speed",
              "power.draw", "power.limit", "power.default_limit", "power.min_limit", "power.max_limit",
              "enforced.power.limit", "clocks.current.graphics", "clocks.current.sm", "clocks.current.memory",
              "clocks.current.video", "clocks.max.graphics", "clocks.max.sm", "clocks.max.memory",
              "memory.total", "memory.used", "memory.free", "memory.reserved", "utilization.gpu", "utilization.memory",
              "utilization.encoder", "utilization.decoder", "encoder.stats.sessionCount", "encoder.stats.averageFps",
              "pcie.link.gen.current", "pcie.link.gen.max", "pcie.link.width.current", "pcie.link.width.max",
              "display_mode", "display_active"]
    vals = {}
    bad = []
    for f in fields:
        rc, out, err = run(["nvidia-smi", "--query-gpu=" + f, "--format=csv,noheader"], 30)
        v = out.strip().splitlines()[0].strip() if rc == 0 and out.strip() else "rc=%s %s" % (rc, (out + err).strip()[:80])
        vals[f] = v
        if rc != 0 or "ERR" in v:
            bad.append(f)
    t.ev["fields"] = vals
    t.ev["fields_not_readable"] = bad
    t.ev["fields_reporting_NA"] = [k for k, v in vals.items() if "N/A" in v or "Not Supported" in v]
    if bad:
        t.fail("%d of %d query fields failed: %s" % (len(bad), len(fields), ", ".join(bad)))

# ---------- NVML ----------
nv = None
h = None


def estr(r):
    try:
        nv.nvmlErrorString.restype = C.c_char_p
        return nv.nvmlErrorString(r).decode()
    except Exception:
        return "?"


with R.test("nvml.init") as t:
    try:
        nv = C.WinDLL("nvml.dll")
    except OSError:
        nv = C.WinDLL(os.path.join(os.environ.get("ProgramW6432", r"C:\Program Files"), "NVIDIA Corporation", "NVSMI", "nvml.dll"))
    r = nv.nvmlInit_v2()
    t.ev["nvmlInit_v2"] = r
    if r != 0:
        t.fail("nvmlInit_v2 = %d (%s)" % (r, estr(r)))
        nv = None
    else:
        b = C.create_string_buffer(96)
        t.ev["nvmlSystemGetDriverVersion"] = nv.nvmlSystemGetDriverVersion(b, 96)
        t.ev["driver_version"] = b.value.decode()
        b = C.create_string_buffer(96)
        t.ev["nvmlSystemGetNVMLVersion"] = nv.nvmlSystemGetNVMLVersion(b, 96)
        t.ev["nvml_version"] = b.value.decode()
        n = u32(0)
        t.ev["nvmlDeviceGetCount_v2"] = nv.nvmlDeviceGetCount_v2(C.byref(n))
        t.ev["device_count"] = n.value
        hh = vp()
        r = nv.nvmlDeviceGetHandleByIndex_v2(0, C.byref(hh))
        t.ev["nvmlDeviceGetHandleByIndex_v2"] = r
        if r != 0:
            t.fail("nvmlDeviceGetHandleByIndex_v2 = %d (%s)" % (r, estr(r)))
        else:
            h = hh

if nv is None or h is None:
    R.done(); sys.exit(0)


def call(name, *args):
    f = getattr(nv, name)
    f.argtypes = [vp] + [type(a) if not isinstance(a, int) else u32 for a in args]
    return f(h, *args)


OPTIONAL_NVML_MOBILE = {
    "nvmlDeviceGetSerial",
    "threshold_mem_max",
    "threshold_acoustic_min",
    "threshold_acoustic_curr",
    "threshold_acoustic_max",
    "nvmlDeviceGetPowerManagementLimit",
    "nvmlDeviceGetNumFans",
    "nvmlDeviceGetFanSpeed",
}

def is_mobile_gpu_name(name):
    u = (name or "").upper()
    return any(k in u for k in ("LAPTOP", "MOBILE", "MAX-Q"))

def classify_nvml_results(rcs, is_mobile=False):
    allowed = OPTIONAL_NVML_MOBILE if is_mobile else set()
    def is_opt(k):
        return k in allowed or (is_mobile and k.startswith("nvmlDeviceGetFanSpeed_v2["))
    bad = [k for k, v in rcs if v != 0 and not (v == 3 and is_opt(k))]
    unsup = [k for k, v in rcs if v == 3 and is_opt(k)]
    passed = [k for k, v in rcs if v == 0]
    if bad:
        return "FAIL", bad, unsup, passed
    if unsup and not passed:
        return "NOT TESTABLE HERE", bad, unsup, passed
    return "PASS", bad, unsup, passed

def q(cid, fn):
    with R.test(cid) as t:
        rcs = fn(t)
        t.ev["return_codes"] = {k: (v if v == 0 else "%d (%s)" % (v, estr(v))) for k, v in rcs}
        _, gname = s_get("nvmlDeviceGetName")
        st_name, bad, unsup, passed = classify_nvml_results(rcs, is_mobile=is_mobile_gpu_name(gname))
        if st_name == "FAIL":
            t.fail("non-zero NVML return: " + ", ".join("%s=%s" % (k, t.ev["return_codes"][k]) for k in bad))
        elif st_name == "NOT TESTABLE HERE":
            t.nt("NVML_ERROR_NOT_SUPPORTED (3) on this SKU: " + ", ".join(unsup))
        elif unsup:
            t.ok("passed (%s); optional SKU-unsupported: %s" % (", ".join(passed), ", ".join(unsup)))


def s_get(name, size=96):
    b = C.create_string_buffer(size)
    r = call(name, C.cast(b, vp), u32(size))
    return r, b.value.decode(errors="replace")


def u_get(name, *pre):
    v = u32(0)
    r = call(name, *pre, C.cast(C.pointer(v), vp))
    return r, v.value


def f_name(t):
    r, s = s_get("nvmlDeviceGetName")
    t.ev["name"] = s
    return [("nvmlDeviceGetName", r)]


def f_ident(t):
    out = []
    for key, fn in (("uuid", "nvmlDeviceGetUUID"), ("vbios_version", "nvmlDeviceGetVbiosVersion"),
                    ("board_part_number", "nvmlDeviceGetBoardPartNumber"), ("serial", "nvmlDeviceGetSerial")):
        r, s = s_get(fn)
        t.ev[key] = s if r == 0 else None
        out.append((fn, r))
    r, a = u_get("nvmlDeviceGetArchitecture")
    t.ev["architecture_enum"] = a
    out.append(("nvmlDeviceGetArchitecture", r))
    return out


def f_pci(t):
    class PCI(C.Structure):
        _fields_ = [("busIdLegacy", C.c_char * 16), ("domain", u32), ("bus", u32), ("device", u32),
                    ("pciDeviceId", u32), ("pciSubSystemId", u32), ("busId", C.c_char * 32)]
    p = PCI()
    r = call("nvmlDeviceGetPciInfo_v3", C.cast(C.pointer(p), vp))
    t.ev.update({"bus_id": p.busId.decode(errors="replace"), "domain": p.domain, "bus": p.bus, "device": p.device,
                 "pci_device_id": hx(p.pciDeviceId), "pci_subsystem_id": hx(p.pciSubSystemId)})
    out = [("nvmlDeviceGetPciInfo_v3", r)]
    for key, fn in (("link_gen_current", "nvmlDeviceGetCurrPcieLinkGeneration"), ("link_gen_max", "nvmlDeviceGetMaxPcieLinkGeneration"),
                    ("link_width_current", "nvmlDeviceGetCurrPcieLinkWidth"), ("link_width_max", "nvmlDeviceGetMaxPcieLinkWidth")):
        r, v = u_get(fn)
        t.ev[key] = v if r == 0 else None
        out.append((fn, r))
    return out


def f_temp(t):
    r, v = u_get("nvmlDeviceGetTemperature", u32(0))
    t.ev["gpu_temp_c"] = v
    return [("nvmlDeviceGetTemperature", r)]


THR = ("shutdown", "slowdown", "mem_max", "gpu_max", "acoustic_min", "acoustic_curr", "acoustic_max")


def thr(t, wanted):
    out = []
    for i, name in enumerate(THR):
        if name in wanted:
            r, v = u_get("nvmlDeviceGetTemperatureThreshold", u32(i))
            t.ev[name + "_c"] = v if r == 0 else None
            out.append(("threshold_" + name, r))
    return out


def f_temp_thr(t):
    return thr(t, ("shutdown", "slowdown", "gpu_max"))


def f_temp_thr_opt(t):
    return thr(t, ("mem_max", "acoustic_min", "acoustic_curr", "acoustic_max"))


def f_power(t):
    r, v = u_get("nvmlDeviceGetPowerUsage")
    t.ev["power_draw_mw"] = v
    t.ev["power_draw_w"] = round(v / 1000.0, 2)
    return [("nvmlDeviceGetPowerUsage", r)]


def f_plimit(t):
    out = []
    for key, fn in (("limit_mw", "nvmlDeviceGetPowerManagementLimit"), ("default_limit_mw", "nvmlDeviceGetPowerManagementDefaultLimit"),
                    ("enforced_limit_mw", "nvmlDeviceGetEnforcedPowerLimit")):
        r, v = u_get(fn)
        t.ev[key] = v if r == 0 else None
        out.append((fn, r))
    mn, mx = u32(0), u32(0)
    r = call("nvmlDeviceGetPowerManagementLimitConstraints", C.cast(C.pointer(mn), vp), C.cast(C.pointer(mx), vp))
    t.ev["min_limit_mw"], t.ev["max_limit_mw"] = (mn.value, mx.value) if r == 0 else (None, None)
    out.append(("nvmlDeviceGetPowerManagementLimitConstraints", r))
    for k in ("limit_mw", "default_limit_mw", "enforced_limit_mw", "min_limit_mw", "max_limit_mw"):
        if t.ev.get(k) is not None:
            t.ev[k.replace("_mw", "_w")] = t.ev[k] / 1000.0
    return out


def f_energy(t):
    v = u64(0)
    r = call("nvmlDeviceGetTotalEnergyConsumption", C.cast(C.pointer(v), vp))
    t.ev["total_energy_mj"] = v.value
    return [("nvmlDeviceGetTotalEnergyConsumption", r)]


def f_clocks(t):
    out = []
    for i, name in enumerate(("graphics", "sm", "mem", "video")):
        r, v = u_get("nvmlDeviceGetClockInfo", u32(i))
        t.ev["current_%s_mhz" % name] = v if r == 0 else None
        out.append(("nvmlDeviceGetClockInfo(%s)" % name, r))
        r, v = u_get("nvmlDeviceGetMaxClockInfo", u32(i))
        t.ev["max_%s_mhz" % name] = v if r == 0 else None
        out.append(("nvmlDeviceGetMaxClockInfo(%s)" % name, r))
    return out


def f_pstate(t):
    r, v = u_get("nvmlDeviceGetPerformanceState")
    t.ev["performance_state"] = ("P%d" % v) if v < 16 else "unknown (%d)" % v
    t.ev["raw"] = v
    return [("nvmlDeviceGetPerformanceState", r)]


def f_fan(t):
    out = []
    r, n = u_get("nvmlDeviceGetNumFans")
    t.ev["num_fans"] = n if r == 0 else None
    out.append(("nvmlDeviceGetNumFans", r))
    r, v = u_get("nvmlDeviceGetFanSpeed")
    t.ev["fan_speed_percent"] = v if r == 0 else None
    out.append(("nvmlDeviceGetFanSpeed", r))
    per = []
    for i in range(min(n, 8)):
        r2, v2 = u_get("nvmlDeviceGetFanSpeed_v2", u32(i))
        per.append({"fan": i, "rc": r2, "percent": v2})
        out.append(("nvmlDeviceGetFanSpeed_v2[%d]" % i, r2))
    t.ev["per_fan"] = per
    return out


def f_mem(t):
    class M1(C.Structure):
        _fields_ = [("total", u64), ("free", u64), ("used", u64)]

    class M2(C.Structure):
        _fields_ = [("version", u32), ("total", u64), ("reserved", u64), ("free", u64), ("used", u64)]
    m = M1()
    r = call("nvmlDeviceGetMemoryInfo", C.cast(C.pointer(m), vp))
    t.ev.update({"total_mib": m.total // (1 << 20), "free_mib": m.free // (1 << 20), "used_mib": m.used // (1 << 20)})
    out = [("nvmlDeviceGetMemoryInfo", r)]
    m2 = M2(); m2.version = C.sizeof(M2) | (2 << 24)
    r = call("nvmlDeviceGetMemoryInfo_v2", C.cast(C.pointer(m2), vp))
    if r == 0:
        t.ev["v2"] = {"total_mib": m2.total // (1 << 20), "reserved_mib": m2.reserved // (1 << 20),
                      "free_mib": m2.free // (1 << 20), "used_mib": m2.used // (1 << 20)}
    out.append(("nvmlDeviceGetMemoryInfo_v2", r))
    return out


def f_util(t):
    class U(C.Structure):
        _fields_ = [("gpu", u32), ("memory", u32)]
    u = U()
    r = call("nvmlDeviceGetUtilizationRates", C.cast(C.pointer(u), vp))
    t.ev["gpu_percent"], t.ev["memory_percent"] = u.gpu, u.memory
    return [("nvmlDeviceGetUtilizationRates", r)]


def f_enc(t):
    a, b = u32(0), u32(0)
    r = call("nvmlDeviceGetEncoderUtilization", C.cast(C.pointer(a), vp), C.cast(C.pointer(b), vp))
    t.ev["encoder_utilization_percent"], t.ev["sampling_period_us"] = a.value, b.value
    out = [("nvmlDeviceGetEncoderUtilization", r)]
    for i, name in enumerate(("h264", "hevc", "av1")):
        r2, v = u_get("nvmlDeviceGetEncoderCapacity", u32(i))
        t.ev["encoder_capacity_%s_percent" % name] = v if r2 == 0 else "rc %d (%s)" % (r2, estr(r2))
        out.append(("nvmlDeviceGetEncoderCapacity[%s]" % name, r2))
    c, f, l = u32(0), u32(0), u32(0)
    r = call("nvmlDeviceGetEncoderStats", C.cast(C.pointer(c), vp), C.cast(C.pointer(f), vp), C.cast(C.pointer(l), vp))
    t.ev["encoder_stats"] = {"session_count": c.value, "average_fps": f.value, "average_latency_us": l.value}
    out.append(("nvmlDeviceGetEncoderStats", r))
    n = u32(0)
    r = call("nvmlDeviceGetEncoderSessions", C.cast(C.pointer(n), vp), vp(None))
    t.ev["encoder_sessions_count"] = n.value
    out.append(("nvmlDeviceGetEncoderSessions", r))
    return out


def f_dec(t):
    a, b = u32(0), u32(0)
    r = call("nvmlDeviceGetDecoderUtilization", C.cast(C.pointer(a), vp), C.cast(C.pointer(b), vp))
    t.ev["decoder_utilization_percent"], t.ev["sampling_period_us"] = a.value, b.value
    return [("nvmlDeviceGetDecoderUtilization", r)]


def f_procs(t):
    out = []
    for fn in ("nvmlDeviceGetComputeRunningProcesses_v3", "nvmlDeviceGetGraphicsRunningProcesses_v3"):
        n = u32(0)
        r = call(fn, C.cast(C.pointer(n), vp), vp(None))
        t.ev[fn + "_count_reported"] = n.value
        out.append((fn, 0 if r in (0, 7) else r))  # 7 = INSUFFICIENT_SIZE is the expected answer to a count query
        t.ev[fn + "_raw_rc"] = r
    return out


q("nvml.name", f_name)
q("nvml.identity", f_ident)
q("nvml.pci_info", f_pci)
q("nvml.temperature", f_temp)
q("nvml.temperature_thresholds", f_temp_thr)
q("nvml.temperature_thresholds_memory_acoustic", f_temp_thr_opt)
q("nvml.power_draw", f_power)
q("nvml.power_limits", f_plimit)
q("nvml.total_energy", f_energy)
q("nvml.clocks", f_clocks)
q("nvml.pstate", f_pstate)
q("nvml.fan", f_fan)
q("nvml.memory", f_mem)
q("nvml.utilization", f_util)
q("nvml.encoder", f_enc)
q("nvml.decoder", f_dec)
q("nvml.process_lists", f_procs)

with R.test("nvml.shutdown") as t:
    r = nv.nvmlShutdown()
    t.ev["nvmlShutdown"] = r
    if r != 0:
        t.fail("nvmlShutdown = %d" % r)

R.done()
