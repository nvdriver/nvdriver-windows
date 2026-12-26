# WDDM adapter queries (D3DKMTQueryAdapterInfo, read-only) and the display-side capability list.
# Display features that need a physical sink on an NVIDIA head are listed as NOT TESTABLE HERE with the measured
# reason (what is attached to the NVIDIA adapter); nothing is guessed.
import ctypes, sys
from common import (Results, hx, vcall, failed, release, dxgi_adapters, nvidia_adapter, adesc_dict,
                    c_void_p, c_uint, c_long, c_uint64, P)

R = Results("display")
gdi = ctypes.windll.gdi32


class OPENLUID(ctypes.Structure):
    _fields_ = [("LuidLow", c_uint), ("LuidHigh", c_long), ("hAdapter", c_uint)]


class QAI(ctypes.Structure):
    _fields_ = [("hAdapter", c_uint), ("Type", c_uint), ("pData", c_void_p), ("Size", c_uint)]


hAdapter = None
adapter = desc = None
with R.test("wddm.open_adapter") as t:
    idx, adapter, desc = nvidia_adapter()
    o = OPENLUID(desc.LuidLow, desc.LuidHigh, 0)
    r = gdi.D3DKMTOpenAdapterFromLuid(ctypes.byref(o))
    t.ev["D3DKMTOpenAdapterFromLuid"] = hx(r)
    if r != 0:
        t.fail("NTSTATUS %s" % hx(r))
    else:
        hAdapter = o.hAdapter


def query(typ, buf):
    q = QAI(hAdapter, typ, ctypes.cast(ctypes.byref(buf), c_void_p), ctypes.sizeof(buf))
    return gdi.D3DKMTQueryAdapterInfo(ctypes.byref(q)) & 0xffffffff


if hAdapter is not None:
    with R.test("wddm.driver_model_version") as t:
        v = c_uint(0)
        r = query(13, v)  # KMTQAITYPE_DRIVERVERSION
        t.ev["NTSTATUS"] = hx(r)
        t.ev["KMT_DRIVERVERSION_raw"] = v.value
        t.ev["wddm_version"] = "%d.%d" % (v.value // 1000, (v.value % 1000) // 100) if v.value >= 1000 else "raw %d" % v.value
        if r != 0:
            t.fail("KMTQAITYPE_DRIVERVERSION NTSTATUS %s" % hx(r))

    with R.test("wddm.adapter_type") as t:
        v = c_uint(0)
        r = query(15, v)  # KMTQAITYPE_ADAPTERTYPE
        t.ev["NTSTATUS"] = hx(r)
        t.ev["raw"] = hx(v.value)
        names = ["RenderSupported", "DisplaySupported", "SoftwareDevice", "PostDevice", "HybridDiscrete", "HybridIntegrated",
                 "IndirectDisplayDevice", "Paravirtualized", "ACGSupported", "SupportSetTimingsFromVidPn", "Detachable",
                 "ComputeOnly", "Prototype", "RuntimePowerManagement"]
        t.ev["flags"] = {n: (v.value >> i) & 1 for i, n in enumerate(names)}
        if r != 0:
            t.fail("KMTQAITYPE_ADAPTERTYPE NTSTATUS %s" % hx(r))

    with R.test("wddm.hardware_scheduling_caps") as t:
        v = c_uint(0)
        r = query(70, v)  # KMTQAITYPE_WDDM_2_7_CAPS
        t.ev["NTSTATUS"] = hx(r)
        t.ev["raw"] = hx(v.value)
        t.ev["HwSchSupported"], t.ev["HwSchEnabled"], t.ev["HwSchEnabledByDefault"], t.ev["IndependentVidPnVSyncControl"] = \
            v.value & 1, (v.value >> 1) & 1, (v.value >> 2) & 1, (v.value >> 3) & 1
        if r != 0:
            t.fail("KMTQAITYPE_WDDM_2_7_CAPS NTSTATUS %s" % hx(r))
        elif not (v.value & 1):
            t.fail("HwSchSupported = 0")

    with R.test("wddm.adapter_perfdata") as t:
        class PERF(ctypes.Structure):
            _fields_ = [("PhysicalAdapterIndex", c_uint), ("MemoryFrequency", c_uint64), ("MaxMemoryFrequency", c_uint64),
                        ("MaxMemoryFrequencyOC", c_uint64), ("MemoryBandwidth", c_uint64), ("PCIEBandwidth", c_uint64),
                        ("FanRPM", c_uint), ("Power", c_uint), ("Temperature", c_uint), ("PowerStateOverride", ctypes.c_ubyte)]
        p = PERF()
        r = query(62, p)  # KMTQAITYPE_ADAPTERPERFDATA
        t.ev["NTSTATUS"] = hx(r)
        for n, _ in PERF._fields_:
            t.ev[n] = getattr(p, n)
        t.ev["temperature_c"] = p.Temperature / 10.0
        t.ev["power_percent_of_max"] = p.Power / 10.0
        if r != 0:
            t.fail("KMTQAITYPE_ADAPTERPERFDATA NTSTATUS %s" % hx(r))

    class CLOSE(ctypes.Structure):
        _fields_ = [("hAdapter", c_uint)]
    gdi.D3DKMTCloseAdapter(ctypes.byref(CLOSE(hAdapter)))

# ---- what is actually attached ----
nv_outputs = None
attached = {}
with R.test("display.attached_outputs") as t:
    class DD(ctypes.Structure):
        _fields_ = [("cb", c_uint), ("DeviceName", ctypes.c_wchar * 32), ("DeviceString", ctypes.c_wchar * 128),
                    ("StateFlags", c_uint), ("DeviceID", ctypes.c_wchar * 128), ("DeviceKey", ctypes.c_wchar * 128)]

    class ODESC(ctypes.Structure):
        _fields_ = [("DeviceName", ctypes.c_wchar * 32), ("l", c_long), ("t", c_long), ("r", c_long), ("b", c_long),
                    ("AttachedToDesktop", ctypes.c_int), ("Rotation", c_uint), ("Monitor", c_void_p)]
    u32 = ctypes.windll.user32
    devs = []
    i = 0
    while True:
        d = DD(); d.cb = ctypes.sizeof(DD)
        if not u32.EnumDisplayDevicesW(None, i, ctypes.byref(d), 0):
            break
        if d.StateFlags & 1:  # attached to desktop
            m = DD(); m.cb = ctypes.sizeof(DD)
            mon = m.DeviceString if u32.EnumDisplayDevicesW(d.DeviceName, 0, ctypes.byref(m), 0) else None
            devs.append({"device": d.DeviceName, "adapter_string": d.DeviceString, "monitor_string": mon,
                         "primary": bool(d.StateFlags & 4)})
        i += 1
    t.ev["desktop_display_devices"] = devs
    per = []
    for idx, a, ad in dxgi_adapters():
        outs = []
        k = 0
        while True:
            o = c_void_p()
            if vcall(a, 7, c_long, [c_uint, P(c_void_p)], k, ctypes.byref(o)) != 0:
                break
            od = ODESC()
            vcall(o, 7, c_long, [P(ODESC)], ctypes.byref(od))
            outs.append({"name": od.DeviceName, "rect": [od.l, od.t, od.r, od.b], "attached": bool(od.AttachedToDesktop)})
            release(o)
            k += 1
        per.append({"adapter": ad.Description, "vendor_id": hx(ad.VendorId, 16), "outputs": outs})
        if ad.VendorId == 0x10de and nv_outputs is None:
            nv_outputs = len(outs)
    t.ev["dxgi_outputs_by_adapter"] = per
    t.ev["nvidia_adapter_dxgi_output_count"] = nv_outputs
    attached = {"desktop_display_devices": devs, "nvidia_adapter_dxgi_output_count": nv_outputs}
    t.ok("%d desktop display device(s); DXGI outputs enumerated on the NVIDIA adapter: %s" % (len(devs), nv_outputs))

NOT_TESTABLE = [
    ("display.hdr_output", "HDR10 / scRGB output (HDR metadata to a sink)"),
    ("display.vrr_gsync", "VRR / G-SYNC / G-SYNC Compatible"),
    ("display.dsc", "Display Stream Compression"),
    ("display.dp_mst", "DisplayPort MST topologies"),
    ("display.hdmi21_frl", "HDMI 2.1 FRL link training / 4K120, 8K60 modes"),
    ("display.physical_scanout_mpo", "scanout and multi-plane overlays on a physical NVIDIA head"),
    ("display.deep_color_scanout", "10-bit / 12-bit per component scanout"),
    ("display.hdmi_dp_audio", "audio over HDMI / DisplayPort"),
    ("display.hdcp", "HDCP 1.4 / 2.3 link protection"),
    ("display.multi_monitor", "multi-monitor modesetting / hot-plug on NVIDIA heads"),
    ("display.edid_dpaux", "EDID / DP-AUX / DDC reads from a real monitor"),
]
adapters_txt = ", ".join("%s on adapter '%s'" % (d["device"], d["adapter_string"]) for d in attached.get("desktop_display_devices", [])) or "none enumerated"
for cid, what in NOT_TESTABLE:
    R.add(cid, "NOT TESTABLE HERE", dict(attached),
          "%s needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated "
          "by EnumDisplayDevices: %s. The sweep has no test for this feature and changes no display settings."
          % (what, adapters_txt))

R.done()
