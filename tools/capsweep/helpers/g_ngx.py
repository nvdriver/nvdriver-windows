# DLSS / NGX group: NGX core DLL in the driver store, D3D12 init, capability query "SuperSampling.Available".
#
# ABI NOTE (INFERRED, not from the NGX SDK): the NGX SDK (headers + static shim lib) is not installed here. The
# export names of _nvngx.dll are read from the loaded DLL; the argument order used for NVSDK_NGX_D3D12_Init_Ext /
# GetCapabilityParameters and the NVSDK_NGX_Parameter vtable slot used for Get(const char*, int*) follow what public
# open-source NGX loaders use. The group validates the ABI empirically (a bogus parameter name must fail while a
# real one succeeds, and three typed getters must agree) and reports NOT TESTABLE HERE if that validation fails.
import ctypes, glob, os, sys, time
from common import Results, hx, guid, vcall, hr, failed, nvidia_adapter, WORK, c_void_p, c_uint, c_long, P

R = Results("ngx")
NGX_FAIL = {1: "FeatureNotSupported", 2: "PlatformError", 3: "FeatureAlreadyExists", 4: "FeatureNotFound",
            5: "InvalidParameter", 6: "ScratchBufferTooSmall", 7: "NotInitialized", 8: "UnsupportedInputFormat",
            9: "RWFlagMissing", 10: "MissingInput", 11: "UnableToInitializeFeature", 12: "OutOfDate",
            13: "OutOfGPUMemory", 14: "UnsupportedFormat", 15: "UnableToWriteToAppDataPath", 16: "UnsupportedParameter",
            17: "Denied", 18: "NotImplemented"}


def rs(r):
    r &= 0xffffffff
    if r == 1:
        return "0x00000001 (Success)"
    if (r & 0xfff00000) == 0xbad00000:
        return "%s (Fail_%s)" % (hx(r), NGX_FAIL.get(r & 0xfffff, "?"))
    return hx(r)


def file_version(path):
    v = ctypes.windll.version
    n = v.GetFileVersionInfoSizeW(path, None)
    if not n:
        return None
    buf = ctypes.create_string_buffer(n)
    if not v.GetFileVersionInfoW(path, 0, n, buf):
        return None
    p, l = c_void_p(), c_uint(0)
    if not v.VerQueryValueW(buf, "\\", ctypes.byref(p), ctypes.byref(l)):
        return None
    ms, ls = ctypes.cast(p.value + 8, P(c_uint))[0], ctypes.cast(p.value + 12, P(c_uint))[0]
    return "%d.%d.%d.%d" % (ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff)


EXPORTS = ["NVSDK_NGX_D3D12_Init", "NVSDK_NGX_D3D12_Init_Ext", "NVSDK_NGX_D3D12_Init_ProjectID", "NVSDK_NGX_D3D12_Shutdown",
           "NVSDK_NGX_D3D12_Shutdown1", "NVSDK_NGX_D3D12_GetCapabilityParameters", "NVSDK_NGX_D3D12_GetParameters",
           "NVSDK_NGX_D3D12_AllocateParameters", "NVSDK_NGX_D3D12_DestroyParameters", "NVSDK_NGX_D3D12_CreateFeature",
           "NVSDK_NGX_D3D12_EvaluateFeature", "NVSDK_NGX_D3D12_ReleaseFeature", "NVSDK_NGX_D3D12_GetFeatureRequirements",
           "NVSDK_NGX_D3D11_Init", "NVSDK_NGX_VULKAN_Init", "NVSDK_NGX_CUDA_Init"]

core = None
ngx = None
with R.test("ngx.core_dll") as t:
    sysroot = os.environ.get("SystemRoot", r"C:\Windows")
    cands = glob.glob(os.path.join(sysroot, "System32", "DriverStore", "FileRepository", "nv*", "**", "_nvngx.dll"), recursive=True)
    cands += [p for p in [os.path.join(sysroot, "System32", "_nvngx.dll")] if os.path.exists(p)]
    t.ev["candidates"] = cands
    if not cands:
        t.fail("_nvngx.dll not found in the driver store (nv* packages) or System32")
    else:
        core = max(cands, key=os.path.getmtime)
        t.ev["path"] = core
        t.ev["file_version"] = file_version(core)
        t.ev["bytes"] = os.path.getsize(core)
        ngx = ctypes.WinDLL(core)
        t.ev["exports_present"] = [e for e in EXPORTS if hasattr(ngx, e)]
        t.ev["exports_missing"] = [e for e in EXPORTS if not hasattr(ngx, e)]

dlss = []
with R.test("ngx.dlss_feature_dll_search") as t:
    t0 = time.time()
    budget = 45
    roots = []
    for d in "CDEFGHIJ":
        r = d + ":\\"
        if os.path.exists(r) and ctypes.windll.kernel32.GetDriveTypeW(r) == 3:
            for sub in ("Program Files (x86)\\Steam\\steamapps", "Program Files\\Steam\\steamapps", "SteamLibrary", "Games",
                        "Program Files\\Epic Games", "XboxGames", "Program Files (x86)", "Program Files", "ProgramData\\NVIDIA"):
                if os.path.isdir(r + sub):
                    roots.append(r + sub)
    skip = set()
    seen = set()
    complete = True
    for root in roots:
        for dp, dn, fn in os.walk(root):
            if time.time() - t0 > budget:
                complete = False
                break
            dn[:] = [x for x in dn if os.path.join(dp, x).lower() not in seen]
            seen.add(dp.lower())
            for f in fn:
                if f.lower() in ("nvngx_dlss.dll", "nvngx_dlssg.dll", "nvngx_dlssd.dll") and os.path.join(dp, f) not in dlss:
                    dlss.append(os.path.join(dp, f))
    t.ev["roots_searched"] = roots
    t.ev["search_complete"] = complete
    t.ev["seconds"] = round(time.time() - t0, 1)
    t.ev["found"] = [{"path": p, "file_version": file_version(p)} for p in dlss[:40]]
    t.ev["found_count"] = len(dlss)
    if not any(os.path.basename(p).lower() == "nvngx_dlss.dll" for p in dlss):
        t.nt("no nvngx_dlss.dll under the searched game/program folders (search %s); none was downloaded" % ("complete" if complete else "stopped at the %ds budget" % budget))

dev = None
params = None
abi_ok = False
if ngx is not None:
    with R.test("ngx.d3d12_init") as t:
        t.ev["abi_source"] = "INFERRED (see header of helpers\\g_ngx.py); not taken from the NGX SDK"
        idx, adapter, desc = nvidia_adapter()
        d = c_void_p()
        hr(ctypes.windll.d3d12.D3D12CreateDevice(adapter, 0xb000, guid("189819f1-1db6-4b57-be54-1821339b85f7"), ctypes.byref(d)), "D3D12CreateDevice")
        dev = d
        appdir = os.path.join(WORK, "ngx_appdata")
        os.makedirs(appdir, exist_ok=True)
        dirs = sorted({os.path.dirname(p) for p in dlss if os.path.basename(p).lower() == "nvngx_dlss.dll"})[:8]
        arr = (ctypes.c_wchar_p * max(len(dirs), 1))(*dirs)

        class FCI(ctypes.Structure):
            _fields_ = [("Path", c_void_p), ("Length", c_uint), ("InternalData", c_void_p), ("LoggingCallback", c_void_p),
                        ("MinimumLoggingLevel", ctypes.c_int), ("DisableOtherLoggingSinks", ctypes.c_bool)]
        fci = FCI(ctypes.cast(arr, c_void_p) if dirs else None, len(dirs), None, None, 0, False)
        t.ev["feature_dll_search_paths_passed"] = dirs
        APP_ID = 231313132  # arbitrary non-zero application id (no NVIDIA-assigned id is used)
        f = ngx.NVSDK_NGX_D3D12_Init_Ext
        f.restype = ctypes.c_uint
        f.argtypes = [ctypes.c_uint64, ctypes.c_wchar_p, c_void_p, ctypes.c_int, c_void_p]
        tried = {}
        r = None
        for sdkver in (0x15, 0x14, 0x13):
            r = f(APP_ID, appdir, dev, sdkver, ctypes.byref(fci))
            tried[hx(sdkver, 8)] = rs(r)
            if r == 1:
                t.ev["sdk_api_version_passed"] = hx(sdkver, 8)
                break
        t.ev["NVSDK_NGX_D3D12_Init_Ext"] = tried
        if r != 1:
            t.fail("NVSDK_NGX_D3D12_Init_Ext = %s" % rs(r))
            dev_ok = False
        else:
            g = ngx.NVSDK_NGX_D3D12_GetCapabilityParameters
            g.restype = ctypes.c_uint
            g.argtypes = [P(c_void_p)]
            p = c_void_p()
            r = g(ctypes.byref(p))
            t.ev["NVSDK_NGX_D3D12_GetCapabilityParameters"] = rs(r)
            if r == 1 and p:
                params = p
            else:
                t.fail("GetCapabilityParameters = %s" % rs(r))

if params:
    def get(name, slot, ctype):
        v = (ctypes.c_uint64 * 2)(0, 0)
        r = vcall(params, slot, ctypes.c_uint, [ctypes.c_char_p, c_void_p], name.encode(), v)
        return r & 0xffffffff, ctypes.cast(v, P(ctype))[0]

    GET_ULL, GET_FLOAT, GET_UINT, GET_INT = 8, 9, 11, 12
    with R.test("ngx.parameter_abi_check") as t:
        t.ev["abi_source"] = "INFERRED vtable slots (Get ull=8, float=9, uint=11, int=12)"
        rb, vb = get("capsweep.DoesNotExist", GET_INT, ctypes.c_int)
        rg, vg = get("SuperSampling.Available", GET_INT, ctypes.c_int)
        ru, vu = get("SuperSampling.Available", GET_UINT, ctypes.c_uint)
        rl, vl = get("SuperSampling.Available", GET_ULL, ctypes.c_uint64)
        rf, vf = get("SuperSampling.Available", GET_FLOAT, ctypes.c_float)
        t.ev["bogus_name_result"] = rs(rb)
        t.ev["real_name"] = {"int": [rs(rg), vg], "uint": [rs(ru), vu], "ull": [rs(rl), vl], "float": [rs(rf), vf]}
        t.ev["note"] = ("validation rule: a made-up name must return a well-formed NGX failure code while the real name "
                        "returns Success with the same value through the int and the uint getter; the ull/float getter "
                        "results are recorded but not required to succeed")
        if (rb & 0xfff00000) == 0xbad00000 and rg == 1 and ru == 1 and vg == vu and vg in (0, 1):
            abi_ok = True
            t.ok("bogus name fails with an NGX error code, real name succeeds, int and uint getters agree (value %d)" % vg)
        else:
            t.nt("the inferred NVSDK_NGX_Parameter ABI did not validate; capability values cannot be read without the NGX SDK")

    KEYS = ["SuperSampling.Available", "SuperSampling.NeedsUpdatedDriver", "SuperSampling.MinDriverVersionMajor",
            "SuperSampling.MinDriverVersionMinor", "SuperSampling.FeatureInitResult",
            "FrameGeneration.Available", "FrameGeneration.NeedsUpdatedDriver", "FrameGeneration.FeatureInitResult",
            "SuperSamplingDenoising.Available", "SuperSamplingDenoising.NeedsUpdatedDriver",
            "SuperSamplingDenoising.FeatureInitResult"]

    def read_all():
        out = {}
        for k in KEYS:
            r, v = get(k, GET_INT, ctypes.c_int)
            out[k] = v if r == 1 else rs(r)
        return out

    def feature_test(cid, prefix, dllname, label):
        with R.test(cid) as t:
            if not abi_ok:
                t.nt("NGX parameter ABI not validated (see ngx.parameter_abi_check); cannot be driven without the NGX SDK")
                return
            vals = {k: v for k, v in read_all().items() if k.startswith(prefix + ".")}
            t.ev["values"] = vals
            t.ev["abi_source"] = "INFERRED, empirically validated in ngx.parameter_abi_check"
            have = [p for p in dlss if os.path.basename(p).lower() == dllname]
            t.ev["feature_dll_found"] = have[:5]
            av = vals.get(prefix + ".Available")
            fir = vals.get(prefix + ".FeatureInitResult")
            if av == 1:
                t.ok("%s.Available = 1 (FeatureInitResult %s)" % (prefix, rs(fir) if isinstance(fir, int) else fir))
            elif not have:
                t.nt("%s.Available = %r, and no %s (%s feature DLL) exists on this VM, so the answer cannot be attributed to the driver"
                     % (prefix, av, dllname, label))
            else:
                t.fail("%s.Available = %r with %s present; FeatureInitResult = %s" % (prefix, av, dllname, rs(fir) if isinstance(fir, int) else fir))

    feature_test("ngx.dlss_super_resolution", "SuperSampling", "nvngx_dlss.dll", "DLSS Super Resolution")
    feature_test("ngx.dlss_frame_generation", "FrameGeneration", "nvngx_dlssg.dll", "DLSS Frame Generation")
    feature_test("ngx.dlss_ray_reconstruction", "SuperSamplingDenoising", "nvngx_dlssd.dll", "DLSS Ray Reconstruction")
else:
    for cid in ("ngx.dlss_super_resolution", "ngx.dlss_frame_generation", "ngx.dlss_ray_reconstruction"):
        R.add(cid, "FAIL" if ngx is not None else "FAIL", {}, "NGX did not initialise (see ngx.core_dll / ngx.d3d12_init)")

if ngx is not None and dev is not None:
    with R.test("ngx.shutdown") as t:
        t.ev["abi_source"] = "INFERRED"
        if params and hasattr(ngx, "NVSDK_NGX_D3D12_DestroyParameters") and os.environ.get("CAPSWEEP_NGX_DESTROY", "1") == "1":
            f = ngx.NVSDK_NGX_D3D12_DestroyParameters
            f.restype = ctypes.c_uint
            f.argtypes = [c_void_p]
            t.ev["NVSDK_NGX_D3D12_DestroyParameters"] = rs(f(params))
        mode = os.environ.get("CAPSWEEP_NGX_SHUTDOWN", "0")
        if mode == "1":
            f = ngx.NVSDK_NGX_D3D12_Shutdown1
            f.restype = ctypes.c_uint
            f.argtypes = [c_void_p]
            r = f(dev)
            t.ev["NVSDK_NGX_D3D12_Shutdown1"] = rs(r)
        else:
            f = ngx.NVSDK_NGX_D3D12_Shutdown
            f.restype = ctypes.c_uint
            f.argtypes = []
            r = f()
            t.ev["NVSDK_NGX_D3D12_Shutdown"] = rs(r)
        if r != 1:
            t.fail(rs(r))

R.done()
