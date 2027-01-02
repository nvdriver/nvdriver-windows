# NVAPI group (nvapi64.dll, nvapi_QueryInterface). READ-ONLY: only Initialize / Get* / Enum* / Unload are called.
# Interface ids and struct layouts are the public NVAPI SDK ones, except the entries marked "undocumented",
# whose layouts come from public open-source monitoring tools and whose decoded values are therefore INFERRED.
import ctypes as C, sys
from common import Results, hx

R = Results("nvapi")
vp, u32, i32, u64 = C.c_void_p, C.c_uint32, C.c_int32, C.c_uint64
STATUS = {0: "NVAPI_OK", -1: "NVAPI_ERROR", -2: "NVAPI_LIBRARY_NOT_FOUND", -3: "NVAPI_NO_IMPLEMENTATION",
          -4: "NVAPI_API_NOT_INITIALIZED", -5: "NVAPI_INVALID_ARGUMENT", -6: "NVAPI_NVIDIA_DEVICE_NOT_FOUND",
          -7: "NVAPI_END_ENUMERATION", -8: "NVAPI_INVALID_HANDLE", -9: "NVAPI_INCOMPATIBLE_STRUCT_VERSION",
          -10: "NVAPI_HANDLE_INVALIDATED", -14: "NVAPI_INVALID_POINTER", -101: "NVAPI_EXPECTED_LOGICAL_GPU_HANDLE",
          -102: "NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE", -104: "NVAPI_NOT_SUPPORTED", -137: "NVAPI_INVALID_USER_PRIVILEGE",
          -175: "NVAPI_SETTING_NOT_FOUND"}
IDS = {
    "NvAPI_Initialize": 0x0150E828, "NvAPI_Unload": 0xD22BDD7E, "NvAPI_GetInterfaceVersionString": 0x01053FA5,
    "NvAPI_SYS_GetDriverAndBranchVersion": 0x2926AAAD, "NvAPI_EnumPhysicalGPUs": 0xE5AC921F,
    "NvAPI_GPU_GetFullName": 0xCEEE8E9F, "NvAPI_GPU_GetThermalSettings": 0xE3640A56,
    "NvAPI_GPU_GetAllClockFrequencies": 0xDCB616C3, "NvAPI_GPU_GetPstates20": 0x6FF81213,
    "NvAPI_GPU_GetPstatesInfoEx": 0x843C0256, "NvAPI_GPU_GetCurrentPstate": 0x927DA4F6,
    "NvAPI_GPU_GetDynamicPstatesInfoEx": 0x60DED2ED, "NvAPI_GPU_GetUsages": 0x189A1FDF,
    "NvAPI_GPU_GetMemoryInfo": 0x07F9B368, "NvAPI_GPU_GetMemoryInfoEx": 0xC0599498,
    "NvAPI_GPU_GetTachReading": 0x5F608315, "NvAPI_GPU_GetPCIIdentifiers": 0x2DDFB66E,
    "NvAPI_GPU_GetBusId": 0x1BE0B8E5, "NvAPI_GPU_GetVbiosVersionString": 0xA561FD7D,
    "NvAPI_GPU_GetPhysicalFrameBufferSize": 0x46FBEB03, "NvAPI_GPU_GetVirtualFrameBufferSize": 0x5A04B644,
    "NvAPI_GPU_GetGPUType": 0xC33BAEB1, "NvAPI_GPU_GetBusType": 0x1BB18724, "NvAPI_GPU_GetArchInfo": 0xD8265D24,
    "NvAPI_GPU_GetGpuCoreCount": 0xC7026A87, "NvAPI_GPU_GetCurrentPCIEDownstreamWidth": 0xD048C3B1,
    "NvAPI_GPU_GetConnectedDisplayIds": 0x0078DBA2,
    "NvAPI_GPU_ClientPowerPoliciesGetInfo": 0x34206D86, "NvAPI_GPU_ClientPowerPoliciesGetStatus": 0x70916171,
    "NvAPI_GPU_ClientPowerTopologyGetStatus": 0xEDCF624E,
}

qi = None
gpu = None
missing = []


def fn(name, *argtypes):
    p = qi(IDS[name])
    if not p:
        raise RuntimeError("nvapi_QueryInterface(%s = 0x%08X) returned NULL (interface not exported)" % (name, IDS[name]))
    return C.CFUNCTYPE(i32, *argtypes)(p)


def st(r):
    return "%d (%s)" % (r, STATUS.get(r, "?"))


def ver(size, v):
    return size | (v << 16)


with R.test("nvapi.initialize") as t:
    dll = C.WinDLL("nvapi64.dll")
    dll.nvapi_QueryInterface.restype = vp
    dll.nvapi_QueryInterface.argtypes = [u32]
    qi = dll.nvapi_QueryInterface
    r = fn("NvAPI_Initialize")()
    t.ev["NvAPI_Initialize"] = st(r)
    if r != 0:
        t.fail("NvAPI_Initialize = %s" % st(r))
        qi = None

if qi is None:
    R.done(); sys.exit(0)

with R.test("nvapi.interface_version") as t:
    b = C.create_string_buffer(64)
    r = fn("NvAPI_GetInterfaceVersionString", vp)(b)
    t.ev["NvAPI_GetInterfaceVersionString"] = st(r)
    t.ev["interface_version"] = b.value.decode(errors="replace")
    v = u32(0); br = C.create_string_buffer(64)
    r2 = fn("NvAPI_SYS_GetDriverAndBranchVersion", vp, vp)(C.byref(v), br)
    t.ev["NvAPI_SYS_GetDriverAndBranchVersion"] = st(r2)
    t.ev["driver_version"] = v.value
    t.ev["build_branch"] = br.value.decode(errors="replace")
    if r != 0 or r2 != 0:
        t.fail("version query failed")

with R.test("nvapi.enum_physical_gpus") as t:
    hs = (vp * 64)()
    n = u32(0)
    r = fn("NvAPI_EnumPhysicalGPUs", vp, vp)(hs, C.byref(n))
    t.ev["NvAPI_EnumPhysicalGPUs"] = st(r)
    t.ev["gpu_count"] = n.value
    if r != 0 or n.value == 0:
        t.fail("NvAPI_EnumPhysicalGPUs = %s, count %d" % (st(r), n.value))
    else:
        gpu = vp(hs[0])

if gpu is None:
    R.done(); sys.exit(0)


OPTIONAL_NVAPI_MOBILE = {"NvAPI_GPU_GetTachReading"}

def is_mobile_nvapi_name(name):
    u = (name or "").upper()
    return any(k in u for k in ("LAPTOP", "MOBILE", "MAX-Q"))

def classify_nvapi_results(rcs, is_mobile=False):
    allowed = OPTIONAL_NVAPI_MOBILE if is_mobile else set()
    bad = [k for k, v in rcs if v != 0 and not (v == -104 and k in allowed)]
    unsup = [k for k, v in rcs if v == -104 and k in allowed]
    passed = [k for k, v in rcs if v == 0]
    if bad:
        return "FAIL", bad, unsup, passed
    if unsup and not passed:
        return "NOT TESTABLE HERE", bad, unsup, passed
    return "PASS", bad, unsup, passed

def simple(cid, body):
    with R.test(cid) as t:
        rcs = body(t)
        t.ev["status"] = {k: st(v) for k, v in rcs}
        nb = C.create_string_buffer(64)
        is_mob = (fn("NvAPI_GPU_GetFullName", vp, vp)(gpu, nb) == 0 and is_mobile_nvapi_name(nb.value.decode(errors="replace")))
        st_name, bad, unsup, passed = classify_nvapi_results(rcs, is_mobile=is_mob)
        if st_name == "FAIL":
            t.fail("; ".join("%s = %s" % (k, t.ev["status"][k]) for k in bad))
        elif st_name == "NOT TESTABLE HERE":
            t.nt("NVAPI_NOT_SUPPORTED (-104) on mobile SKU: " + ", ".join(unsup))
        elif unsup:
            t.ok("passed (%s); optional SKU-unsupported: %s" % (", ".join(passed), ", ".join(unsup)))


def b_name(t):
    b = C.create_string_buffer(64)
    r = fn("NvAPI_GPU_GetFullName", vp, vp)(gpu, b)
    t.ev["full_name"] = b.value.decode(errors="replace")
    return [("NvAPI_GPU_GetFullName", r)]


def b_ident(t):
    out = []
    a = (u32 * 4)()
    r = fn("NvAPI_GPU_GetPCIIdentifiers", vp, vp, vp, vp, vp)(gpu, C.byref(a, 0), C.byref(a, 4), C.byref(a, 8), C.byref(a, 12))
    t.ev.update({"device_id": hx(a[0]), "subsystem_id": hx(a[1]), "revision_id": hx(a[2], 8), "ext_device_id": hx(a[3], 16)})
    out.append(("NvAPI_GPU_GetPCIIdentifiers", r))
    for key, name in (("bus_id", "NvAPI_GPU_GetBusId"), ("gpu_type", "NvAPI_GPU_GetGPUType"), ("bus_type", "NvAPI_GPU_GetBusType"),
                      ("physical_framebuffer_kb", "NvAPI_GPU_GetPhysicalFrameBufferSize"),
                      ("virtual_framebuffer_kb", "NvAPI_GPU_GetVirtualFrameBufferSize"),
                      ("gpu_core_count", "NvAPI_GPU_GetGpuCoreCount"),
                      ("pcie_downstream_width", "NvAPI_GPU_GetCurrentPCIEDownstreamWidth")):
        v = u32(0)
        try:
            r = fn(name, vp, vp)(gpu, C.byref(v))
        except RuntimeError as e:
            t.ev[key] = str(e)
            out.append((name, -3))
            continue
        t.ev[key] = v.value if r == 0 else None
        out.append((name, r))
    b = C.create_string_buffer(64)
    r = fn("NvAPI_GPU_GetVbiosVersionString", vp, vp)(gpu, b)
    t.ev["vbios_version"] = b.value.decode(errors="replace")
    out.append(("NvAPI_GPU_GetVbiosVersionString", r))
    a = (u32 * 4)(); a[0] = ver(16, 2)
    r = fn("NvAPI_GPU_GetArchInfo", vp, vp)(gpu, a)
    t.ev["arch_info"] = {"architecture": hx(a[1]), "implementation": hx(a[2]), "revision": hx(a[3])}
    out.append(("NvAPI_GPU_GetArchInfo", r))
    return out


def b_thermal(t):
    class SENSOR(C.Structure):
        _fields_ = [("controller", i32), ("defaultMinTemp", i32), ("defaultMaxTemp", i32), ("currentTemp", i32), ("target", i32)]

    class TS(C.Structure):
        _fields_ = [("version", u32), ("count", u32), ("sensor", SENSOR * 3)]
    s = TS(); s.version = ver(C.sizeof(TS), 2)
    r = fn("NvAPI_GPU_GetThermalSettings", vp, u32, vp)(gpu, 15, C.byref(s))
    t.ev["sensor_count"] = s.count
    t.ev["sensors"] = [{"controller": x.controller, "target": x.target, "current_c": x.currentTemp,
                        "default_min_c": x.defaultMinTemp, "default_max_c": x.defaultMaxTemp} for x in s.sensor[:min(s.count, 3)]]
    return [("NvAPI_GPU_GetThermalSettings", r)]


DOMAINS = {0: "GRAPHICS", 4: "MEMORY", 7: "PROCESSOR", 8: "VIDEO"}


def b_clocks(t):
    class DOM(C.Structure):
        _fields_ = [("flags", u32), ("frequency", u32)]

    class CF(C.Structure):
        _fields_ = [("version", u32), ("clockType", u32), ("domain", DOM * 32)]
    out = []
    f = fn("NvAPI_GPU_GetAllClockFrequencies", vp, vp)
    for ct, cname in ((0, "current"), (1, "base"), (2, "boost")):
        r = None
        for v in (3, 2, 1):
            c = CF(); c.version = ver(C.sizeof(CF), v); c.clockType = ct
            r = f(gpu, C.byref(c))
            if r != -9:
                t.ev[cname + "_struct_version"] = v
                break
        t.ev[cname + "_khz"] = {DOMAINS.get(i, "domain%d" % i): c.domain[i].frequency
                                for i in range(32) if c.domain[i].flags & 1} if r == 0 else None
        out.append(("NvAPI_GPU_GetAllClockFrequencies(%s)" % cname, r))
    return out


def b_pstates20(t):
    class DELTA(C.Structure):
        _fields_ = [("value", i32), ("min", i32), ("max", i32)]

    class CLK(C.Structure):
        _fields_ = [("domainId", u32), ("typeId", u32), ("bIsEditable", u32), ("freqDelta_kHz", DELTA), ("data", u32 * 5)]

    class VOLT(C.Structure):
        _fields_ = [("domainId", u32), ("bIsEditable", u32), ("volt_uV", u32), ("voltDelta_uV", DELTA)]

    class PS(C.Structure):
        _fields_ = [("pstateId", u32), ("bIsEditable", u32), ("clocks", CLK * 8), ("baseVoltages", VOLT * 4)]

    class INFO(C.Structure):
        _fields_ = [("version", u32), ("bIsEditable", u32), ("numPstates", u32), ("numClocks", u32),
                    ("numBaseVoltages", u32), ("pstates", PS * 16), ("ovNumVoltages", u32), ("ovVoltages", VOLT * 4)]
    t.ev["sizeof_struct"] = C.sizeof(INFO)
    f = fn("NvAPI_GPU_GetPstates20", vp, vp)
    r = None
    for v in (3, 2):
        p = INFO(); p.version = ver(C.sizeof(INFO), v)
        r = f(gpu, C.byref(p))
        t.ev["struct_version_tried_last"] = v
        if r != -9:
            break
    if r == 0:
        t.ev["num_pstates"], t.ev["num_clocks"], t.ev["num_base_voltages"] = p.numPstates, p.numClocks, p.numBaseVoltages
        t.ev["is_editable_flag"] = p.bIsEditable & 1
        ps = []
        for i in range(min(p.numPstates, 16)):
            s = p.pstates[i]
            clocks = []
            for j in range(min(p.numClocks, 8)):
                c = s.clocks[j]
                d = {"domain": DOMAINS.get(c.domainId, c.domainId), "type": "single" if c.typeId == 0 else "range",
                     "editable": c.bIsEditable & 1, "delta_khz": c.freqDelta_kHz.value,
                     "delta_range_khz": [c.freqDelta_kHz.min, c.freqDelta_kHz.max]}
                if c.typeId == 0:
                    d["freq_khz"] = c.data[0]
                else:
                    d.update({"min_freq_khz": c.data[0], "max_freq_khz": c.data[1], "voltage_domain": c.data[2],
                              "min_voltage_uv": c.data[3], "max_voltage_uv": c.data[4]})
                clocks.append(d)
            volts = [{"domain": s.baseVoltages[j].domainId, "editable": s.baseVoltages[j].bIsEditable & 1,
                      "volt_uv": s.baseVoltages[j].volt_uV} for j in range(min(p.numBaseVoltages, 4))]
            ps.append({"pstate": "P%d" % s.pstateId, "editable": s.bIsEditable & 1, "clocks": clocks, "base_voltages": volts})
        t.ev["pstates"] = ps
    return [("NvAPI_GPU_GetPstates20", r)]


def b_pstates_info(t):
    size = 20 + 16 * (8 + 32 * 12 + 16 * 12)
    buf = (C.c_ubyte * size)()
    C.cast(buf, C.POINTER(u32))[0] = ver(size, 2)
    r = fn("NvAPI_GPU_GetPstatesInfoEx", vp, vp, u32)(gpu, buf, 0)
    w = C.cast(buf, C.POINTER(u32))
    if r == 0:
        t.ev["num_pstates"], t.ev["num_clocks"], t.ev["num_voltages"] = w[2], w[3], w[4]
    return [("NvAPI_GPU_GetPstatesInfoEx", r)]


def b_cur_pstate(t):
    v = u32(0)
    r = fn("NvAPI_GPU_GetCurrentPstate", vp, vp)(gpu, C.byref(v))
    t.ev["current_pstate"] = ("P%d" % v.value) if r == 0 else None
    return [("NvAPI_GPU_GetCurrentPstate", r)]


def b_dyn(t):
    a = (u32 * 18)(); a[0] = ver(72, 1)
    r = fn("NvAPI_GPU_GetDynamicPstatesInfoEx", vp, vp)(gpu, a)
    names = ["GPU", "FB", "VID", "BUS"]
    t.ev["utilization_percent"] = {names[i] if i < 4 else "domain%d" % i: a[3 + 2 * i] for i in range(8) if a[2 + 2 * i] & 1} if r == 0 else None
    return [("NvAPI_GPU_GetDynamicPstatesInfoEx", r)]


def b_usages(t):
    t.ev["note"] = "undocumented interface; layout from public open-source tools, decoded values INFERRED"
    a = (u32 * 34)(); a[0] = ver(136, 1)
    r = fn("NvAPI_GPU_GetUsages", vp, vp)(gpu, a)
    t.ev["raw_words_1_to_12"] = list(a[1:13]) if r == 0 else None
    return [("NvAPI_GPU_GetUsages", r)]


def b_mem(t):
    out = []
    a = (u32 * 8)(); a[0] = ver(32, 3)
    try:
        r = fn("NvAPI_GPU_GetMemoryInfo", vp, vp)(gpu, a)
        if r == 0:
            t.ev["memory_info_v3_kb"] = dict(zip(["dedicatedVideoMemory", "availableDedicatedVideoMemory", "systemVideoMemory",
                                                  "sharedSystemMemory", "curAvailableDedicatedVideoMemory",
                                                  "dedicatedVideoMemoryEvictionsSize", "dedicatedVideoMemoryEvictionCount"], list(a[1:8]), strict=True))
        out.append(("NvAPI_GPU_GetMemoryInfo", r))
    except RuntimeError as e:
        t.ev["NvAPI_GPU_GetMemoryInfo"] = str(e)
        out.append(("NvAPI_GPU_GetMemoryInfo", -3))

    class MEX(C.Structure):
        _fields_ = [("version", u32), ("v", u64 * 9)]
    m = MEX(); m.version = ver(C.sizeof(MEX), 1)
    r = fn("NvAPI_GPU_GetMemoryInfoEx", vp, vp)(gpu, C.byref(m))
    if r == 0:
        t.ev["memory_info_ex_bytes"] = dict(zip(["dedicatedVideoMemory", "availableDedicatedVideoMemory", "systemVideoMemory",
                                                 "sharedSystemMemory", "curAvailableDedicatedVideoMemory",
                                                 "dedicatedVideoMemoryEvictionsSize", "dedicatedVideoMemoryEvictionCount",
                                                 "dedicatedVideoMemoryPromotionsSize", "dedicatedVideoMemoryPromotionCount"], list(m.v), strict=True))
    out.append(("NvAPI_GPU_GetMemoryInfoEx", r))
    return out


def b_tach(t):
    v = u32(0)
    r = fn("NvAPI_GPU_GetTachReading", vp, vp)(gpu, C.byref(v))
    t.ev["tach_rpm"] = v.value if r == 0 else None
    return [("NvAPI_GPU_GetTachReading", r)]


def b_power(t):
    t.ev["note"] = "undocumented interfaces; layouts from public open-source tools, decoded values INFERRED"
    out = []
    a = (u32 * 46)(); a[0] = ver(184, 1)
    r = fn("NvAPI_GPU_ClientPowerPoliciesGetInfo", vp, vp)(gpu, a)
    if r == 0:
        cnt = (a[1] >> 8) & 0xff
        t.ev["policies_info"] = {"valid": a[1] & 0xff, "count": cnt,
                                 "entries": [{"policy_id": a[2 + 11 * i], "min_power_pcm": a[2 + 11 * i + 3],
                                              "default_power_pcm": a[2 + 11 * i + 6], "max_power_pcm": a[2 + 11 * i + 9]}
                                             for i in range(min(cnt, 4))]}
        t.ev["policies_info_units"] = "pcm = thousandths of a percent of the default power target (INFERRED)"
    out.append(("NvAPI_GPU_ClientPowerPoliciesGetInfo", r))
    a = (u32 * 18)(); a[0] = ver(72, 1)
    r = fn("NvAPI_GPU_ClientPowerPoliciesGetStatus", vp, vp)(gpu, a)
    if r == 0:
        t.ev["policies_status"] = {"count": a[1], "entries": [{"policy_id": a[2 + 4 * i], "power_pcm": a[2 + 4 * i + 2]} for i in range(min(a[1], 4))]}
    out.append(("NvAPI_GPU_ClientPowerPoliciesGetStatus", r))
    a = (u32 * 18)(); a[0] = ver(72, 1)
    r = fn("NvAPI_GPU_ClientPowerTopologyGetStatus", vp, vp)(gpu, a)
    if r == 0:
        t.ev["topology_status"] = {"count": a[1], "entries": [{"channel_id": a[2 + 4 * i], "power_pcm": a[2 + 4 * i + 2]} for i in range(min(a[1], 4))]}
    out.append(("NvAPI_GPU_ClientPowerTopologyGetStatus", r))
    return out


def b_displays(t):
    n = u32(0)
    r = fn("NvAPI_GPU_GetConnectedDisplayIds", vp, vp, vp, u32)(gpu, None, C.byref(n), 0)
    t.ev["connected_display_count"] = n.value if r == 0 else None
    return [("NvAPI_GPU_GetConnectedDisplayIds", r)]


simple("nvapi.full_name", b_name)
simple("nvapi.identity", b_ident)
simple("nvapi.thermal_settings", b_thermal)
simple("nvapi.all_clock_frequencies", b_clocks)
simple("nvapi.pstates20", b_pstates20)
simple("nvapi.pstates_info_ex", b_pstates_info)
simple("nvapi.current_pstate", b_cur_pstate)
simple("nvapi.dynamic_pstates_utilization", b_dyn)
simple("nvapi.usages", b_usages)
simple("nvapi.memory_info", b_mem)
simple("nvapi.tach_reading", b_tach)
simple("nvapi.power_policies_topology", b_power)
simple("nvapi.connected_display_ids", b_displays)

with R.test("nvapi.unload") as t:
    r = fn("NvAPI_Unload")()
    t.ev["NvAPI_Unload"] = st(r)
    if r != 0:
        t.fail(st(r))

R.done()
