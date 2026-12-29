# Direct3D 12 + DXGI group: adapter description, video memory budgets, feature tiers, compute smoke test.
import ctypes, struct, sys
from common import (Results, hx, guid, vcall, hr, failed, release, qi, nvidia_adapter, adesc_dict, dxgi_adapters,
                    d3dcompile, c_void_p, c_uint, c_long, c_uint64, c_int, c_size_t, P)

R = Results("d3d12")
IID_DEVICE = "189819f1-1db6-4b57-be54-1821339b85f7"
FL_NAMES = {0x9100: "9_1", 0x9200: "9_2", 0x9300: "9_3", 0xa000: "10_0", 0xa100: "10_1", 0xb000: "11_0",
            0xb100: "11_1", 0xc000: "12_0", 0xc100: "12_1", 0xc200: "12_2"}

adapter = None
with R.test("dxgi.adapter_desc") as t:
    t.ev["all_adapters"] = [dict(adesc_dict(d), index=i) for i, a, d in dxgi_adapters()]
    idx, adapter, desc = nvidia_adapter()
    t.ev.update(adesc_dict(desc))
    t.ev["dxgi_adapter_index"] = idx

if adapter is None:
    R.done(); sys.exit(0)

with R.test("dxgi.video_memory_info") as t:
    a3, r = qi(adapter, "645967a4-1392-4310-a798-8053ce3e93fd")
    t.ev["QueryInterface_IDXGIAdapter3"] = hx(r)
    if not a3:
        t.fail("IDXGIAdapter3 not available")
    else:
        class VMI(ctypes.Structure):
            _fields_ = [("Budget", c_uint64), ("CurrentUsage", c_uint64), ("AvailableForReservation", c_uint64),
                        ("CurrentReservation", c_uint64)]
        for seg, name in ((0, "local"), (1, "non_local")):
            v = VMI()
            r = vcall(a3, 14, c_long, [c_uint, c_uint, P(VMI)], 0, seg, ctypes.byref(v))
            t.ev[name] = {"hr": hx(r), "budget": v.Budget, "budget_mib": v.Budget // (1 << 20),
                          "current_usage": v.CurrentUsage, "available_for_reservation": v.AvailableForReservation,
                          "current_reservation": v.CurrentReservation}
            if failed(r):
                t.fail("QueryVideoMemoryInfo(%s) hr=%s" % (name, hx(r)))
        release(a3)

d3d12 = dev = None
with R.test("d3d12.create_device") as t:
    d3d12 = ctypes.windll.d3d12
    per = {}
    for fl in (0xc200, 0xc100, 0xc000, 0xb100, 0xb000):
        d = c_void_p()
        r = d3d12.D3D12CreateDevice(adapter, fl, guid(IID_DEVICE), ctypes.byref(d))
        per[FL_NAMES[fl]] = hx(r)
        if not failed(r):
            if dev is None:
                dev = d
                t.ev["created_at_feature_level"] = FL_NAMES[fl]
            else:
                release(d)
    t.ev["D3D12CreateDevice_hr_by_min_feature_level"] = per
    if dev is None:
        t.fail("D3D12CreateDevice failed at every feature level")

if dev is None:
    R.done(); sys.exit(0)


def feature(fid, struct_obj):
    return vcall(dev, 13, c_long, [c_uint, c_void_p, c_uint], fid, ctypes.byref(struct_obj), ctypes.sizeof(struct_obj)) & 0xffffffff


def U(n):
    return (c_uint * n)()


with R.test("d3d12.max_feature_level") as t:
    lv = (c_uint * 5)(0xb000, 0xb100, 0xc000, 0xc100, 0xc200)

    class FL(ctypes.Structure):
        _fields_ = [("n", c_uint), ("p", c_void_p), ("max", c_uint)]
    f = FL(5, ctypes.cast(lv, c_void_p), 0)
    r = feature(2, f)
    t.ev["hr"] = hx(r)
    t.ev["max_feature_level"] = FL_NAMES.get(f.max, hx(f.max, 16))
    t.ev["max_feature_level_raw"] = hx(f.max, 16)
    if failed(r):
        t.fail("CheckFeatureSupport(FEATURE_LEVELS) hr=%s" % hx(r))

with R.test("d3d12.shader_model") as t:
    tried = {}
    got = None
    for sm in range(0x69, 0x5f, -1):
        v = U(1); v[0] = sm
        r = feature(7, v)
        tried["%d.%d" % (sm >> 4, sm & 15)] = hx(r)
        if not failed(r):
            got = v[0]
            break
    t.ev["requests"] = tried
    if got is None:
        t.fail("CheckFeatureSupport(SHADER_MODEL) failed for 6.0..6.9")
    else:
        t.ev["highest_shader_model"] = "%d.%d" % (got >> 4, got & 15)
        t.ev["raw"] = hx(got, 8)

opts = None
with R.test("d3d12.options") as t:
    v = U(15)
    r = feature(0, v)
    t.ev["hr"] = hx(r)
    names = ["DoublePrecisionFloatShaderOps", "OutputMergerLogicOp", "MinPrecisionSupport", "TiledResourcesTier",
             "ResourceBindingTier", "PSSpecifiedStencilRefSupported", "TypedUAVLoadAdditionalFormats", "ROVsSupported",
             "ConservativeRasterizationTier", "MaxGPUVirtualAddressBitsPerResource", "StandardSwizzle64KBSupported",
             "CrossNodeSharingTier", "CrossAdapterRowMajorTextureSupported",
             "VPAndRTArrayIndexFromAnyShaderFeedingRasterizerSupportedWithoutGSEmulation", "ResourceHeapTier"]
    t.ev.update(dict(zip(names, list(v), strict=True)))
    if failed(r):
        t.fail("CheckFeatureSupport(D3D12_OPTIONS) hr=%s" % hx(r))
    else:
        opts = dict(zip(names, list(v), strict=True))


def tier_test(cid, fid, nfields, names, pick, describe):
    with R.test(cid) as t:
        v = U(nfields)
        r = feature(fid, v)
        t.ev["feature_id"] = fid
        t.ev["hr"] = hx(r)
        if failed(r):
            t.fail("CheckFeatureSupport(feature %d) hr=%s (runtime or driver does not report it)" % (fid, hx(r)))
            return
        vals = dict(zip(names, list(v), strict=True))
        t.ev.update(vals)
        val = vals[pick]
        t.ev["value"] = val
        t.ev["meaning"] = describe(val)
        if val == 0:
            t.fail("%s = 0 (not supported)" % pick)
        else:
            t.ok("%s = %s (%s)" % (pick, val, describe(val)))


with R.test("d3d12.tiled_resources_tier") as t:
    if opts is None:
        t.fail("D3D12_OPTIONS unavailable")
    else:
        t.ev["value"] = opts["TiledResourcesTier"]
        t.ev["resource_binding_tier"] = opts["ResourceBindingTier"]
        t.ev["resource_heap_tier"] = opts["ResourceHeapTier"]
        t.ev["conservative_rasterization_tier"] = opts["ConservativeRasterizationTier"]
        if opts["TiledResourcesTier"] == 0:
            t.fail("TiledResourcesTier = 0")

tier_test("d3d12.dxr_tier", 27, 3, ["SRGBTiledResourceTier3", "RenderPassesTier", "RaytracingTier"], "RaytracingTier",
          lambda v: {0: "NOT_SUPPORTED", 10: "TIER_1_0", 11: "TIER_1_1", 12: "TIER_1_2"}.get(v, "raw %d" % v))
tier_test("d3d12.vrs_tier", 30, 5, ["AdditionalShadingRatesSupported", "PerPrimitiveShadingRateSupportedWithViewportIndexing",
                                     "VariableShadingRateTier", "ShadingRateImageTileSize", "BackgroundProcessingSupported"],
          "VariableShadingRateTier", lambda v: {0: "NOT_SUPPORTED", 1: "TIER_1", 2: "TIER_2"}.get(v, "raw %d" % v))
tier_test("d3d12.mesh_shader_tier", 32, 2, ["MeshShaderTier", "SamplerFeedbackTier"], "MeshShaderTier",
          lambda v: {0: "NOT_SUPPORTED", 10: "TIER_1"}.get(v, "raw %d" % v))
tier_test("d3d12.sampler_feedback_tier", 32, 2, ["MeshShaderTier", "SamplerFeedbackTier"], "SamplerFeedbackTier",
          lambda v: {0: "NOT_SUPPORTED", 90: "TIER_0_9", 100: "TIER_1_0"}.get(v, "raw %d" % v))
tier_test("d3d12.enhanced_barriers", 41, 3, ["MSPrimitivesPipelineStatisticIncludesCulledPrimitives",
                                              "EnhancedBarriersSupported", "RelaxedFormatCastingSupported"],
          "EnhancedBarriersSupported", lambda v: "supported" if v else "not supported")
tier_test("d3d12.gpu_upload_heaps", 45, 2, ["DynamicDepthBiasSupported", "GPUUploadHeapSupported"],
          "GPUUploadHeapSupported", lambda v: "supported" if v else "not supported")
tier_test("d3d12.work_graphs_tier", 53, 4, ["WorkGraphsTier", "ExecuteIndirectTier", "SampleCmpGradientAndBiasSupported",
                                             "ExtendedCommandInfoSupported"],
          "WorkGraphsTier", lambda v: {0: "NOT_SUPPORTED", 10: "TIER_1_0"}.get(v, "raw %d" % v))

with R.test("d3d12.compute_smoke") as t:
    N = 1024
    k32 = ctypes.windll.kernel32
    k32.CreateEventW.restype = c_void_p
    k32.WaitForSingleObject.argtypes = [c_void_p, c_uint]

    class QDESC(ctypes.Structure):
        _fields_ = [("Type", c_uint), ("Priority", c_int), ("Flags", c_uint), ("NodeMask", c_uint)]

    class BARRIER(ctypes.Structure):
        _fields_ = [("Type", c_uint), ("Flags", c_uint), ("pRes", c_void_p), ("Subres", c_uint), ("Before", c_uint),
                    ("After", c_uint)]

    class SHADER_BYTECODE(ctypes.Structure):
        _fields_ = [("p", c_void_p), ("n", c_size_t)]

    class CPSO_DESC(ctypes.Structure):
        _fields_ = [("pRootSignature", c_void_p), ("CS", SHADER_BYTECODE), ("NodeMask", c_uint),
                    ("CachedPSO", SHADER_BYTECODE), ("Flags", c_uint)]

    class HEAPP(ctypes.Structure):
        _fields_ = [("Type", c_uint), ("CPUPage", c_uint), ("Pool", c_uint), ("CreationMask", c_uint), ("VisibleMask", c_uint)]

    class RDESC(ctypes.Structure):
        _fields_ = [("Dimension", c_uint), ("Alignment", c_uint64), ("Width", c_uint64), ("Height", c_uint),
                    ("Depth", ctypes.c_uint16), ("Mips", ctypes.c_uint16), ("Format", c_uint), ("Count", c_uint),
                    ("Quality", c_uint), ("Layout", c_uint), ("Flags", c_uint)]

    IID_RES = guid("696442be-a72e-4059-bc79-5b5c98040fad")
    cq = c_void_p(); qd = QDESC(0, 0, 0, 0)
    hr(vcall(dev, 8, c_long, [P(QDESC), c_void_p, P(c_void_p)], ctypes.byref(qd), guid("0ec870a6-5d7e-4c22-8cfc-5baae07616ed"), ctypes.byref(cq)), "CreateCommandQueue")
    ca, cl = c_void_p(), c_void_p()
    hr(vcall(dev, 9, c_long, [c_uint, c_void_p, P(c_void_p)], 0, guid("6102dee4-af59-4b09-b999-b44d73f09b24"), ctypes.byref(ca)), "CreateCommandAllocator")
    hr(vcall(dev, 12, c_long, [c_uint, c_uint, c_void_p, c_void_p, c_void_p, P(c_void_p)], 0, 0, ca, None, guid("5b160d0f-ac1b-4185-8ba8-b3ae42a5a455"), ctypes.byref(cl)), "CreateCommandList")
    fence = c_void_p()
    hr(vcall(dev, 36, c_long, [c_uint64, c_uint, c_void_p, P(c_void_p)], 0, 0, guid("0a753dcf-c4d8-4b91-adf6-be5a60d95a76"), ctypes.byref(fence)), "CreateFence")
    p, n = d3dcompile(b'#define RS "UAV(u0)"\n', b"rootsig_1_0", b"RS")
    rs = c_void_p()
    hr(vcall(dev, 16, c_long, [c_uint, c_void_p, c_size_t, c_void_p, P(c_void_p)], 0, p, n, guid("c54a6b66-72df-4ee8-8be5-a946a1429214"), ctypes.byref(rs)), "CreateRootSignature")
    sp, sn = d3dcompile(b"RWStructuredBuffer<uint> o:register(u0);\n[numthreads(64,1,1)] void main(uint3 id:SV_DispatchThreadID){ o[id.x]=id.x*3+7; }\n", b"cs_5_0")
    pd = CPSO_DESC(); pd.pRootSignature = rs; pd.CS = SHADER_BYTECODE(sp, sn)
    pso = c_void_p()
    hr(vcall(dev, 11, c_long, [P(CPSO_DESC), c_void_p, P(c_void_p)], ctypes.byref(pd), guid("765a30f3-f624-4c6f-a828-ace948622445"), ctypes.byref(pso)), "CreateComputePipelineState")

    def committed(heap_type, flags, state):
        hp = HEAPP(heap_type, 0, 0, 1, 1)
        rd = RDESC(1, 0, N * 4, 1, 1, 1, 0, 1, 0, 1, flags)
        res = c_void_p()
        hr(vcall(dev, 27, c_long, [c_void_p, c_uint, c_void_p, c_uint, c_void_p, c_void_p, c_void_p],
                 ctypes.byref(hp), 0, ctypes.byref(rd), state, None, IID_RES, ctypes.byref(res)), "CreateCommittedResource(heap %d)" % heap_type)
        return res
    uav = committed(1, 0x4, 0x8)
    rb = committed(3, 0, 0x400)
    vcall(cl, 25, None, [c_void_p], pso)
    vcall(cl, 29, None, [c_void_p], rs)
    vcall(cl, 41, None, [c_uint, c_uint64], 0, vcall(uav, 11, c_uint64, []))
    vcall(cl, 14, None, [c_uint, c_uint, c_uint], N // 64, 1, 1)
    b = BARRIER(0, 0, uav, 0xffffffff, 0x8, 0x800)
    vcall(cl, 26, None, [c_uint, P(BARRIER)], 1, ctypes.byref(b))
    vcall(cl, 17, None, [c_void_p, c_void_p], rb, uav)
    hr(vcall(cl, 9, c_long, []), "Close")
    vcall(cq, 10, None, [c_uint, P(c_void_p)], 1, (c_void_p * 1)(cl))
    hr(vcall(cq, 14, c_long, [c_void_p, c_uint64], fence, 1), "Signal")
    ev = k32.CreateEventW(None, 0, 0, None)
    hr(vcall(fence, 9, c_long, [c_uint64, c_void_p], 1, ev), "SetEventOnCompletion")
    w = k32.WaitForSingleObject(ev, 30000)
    t.ev["fence_wait"] = w
    rr = vcall(dev, 37, c_long, []) & 0xffffffff
    t.ev["GetDeviceRemovedReason"] = hx(rr)
    if w != 0:
        raise RuntimeError("fence wait returned %d (timeout=258)" % w)
    if rr != 0:
        raise RuntimeError("device removed %s" % hx(rr))
    ptr = c_void_p()
    hr(vcall(rb, 8, c_long, [c_uint, c_void_p, P(c_void_p)], 0, None, ctypes.byref(ptr)), "Map")
    got = struct.unpack("<%dI" % N, ctypes.string_at(ptr, N * 4))
    bad = [k for k in range(N) if got[k] != k * 3 + 7]
    t.ev["elements"] = N
    t.ev["mismatches"] = len(bad)
    t.ev["first_values"] = list(got[:6])
    if bad:
        t.fail("%d of %d elements wrong" % (len(bad), N))
    else:
        t.ok("cs_5_0 compute shader wrote %d uints to a UAV buffer, readback identical" % N)

R.done()
