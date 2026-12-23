# CUDA group: nvcuda.dll driver API, device info, context, hand-written PTX kernel through cuModuleLoadData.
import ctypes as C, struct, sys
from common import Results, hx

R = Results("cuda")
vp, u32, i32, u64 = C.c_void_p, C.c_uint32, C.c_int32, C.c_uint64

PTX = """//
// hand-written PTX, capsweep
//
.version %s
.target %s
.address_size 64

.visible .entry fill(
    .param .u64 p_out,
    .param .u32 p_n
)
{
    .reg .pred %%p<2>;
    .reg .b32 %%r<8>;
    .reg .b64 %%rd<4>;

    ld.param.u64 %%rd1, [p_out];
    ld.param.u32 %%r1, [p_n];
    mov.u32 %%r2, %%ctaid.x;
    mov.u32 %%r3, %%ntid.x;
    mov.u32 %%r4, %%tid.x;
    mad.lo.s32 %%r5, %%r2, %%r3, %%r4;
    setp.ge.u32 %%p1, %%r5, %%r1;
    @%%p1 bra L_end;
    mul.lo.u32 %%r6, %%r5, 3;
    add.u32 %%r7, %%r6, 7;
    cvta.to.global.u64 %%rd2, %%rd1;
    mul.wide.u32 %%rd3, %%r5, 4;
    add.u64 %%rd2, %%rd2, %%rd3;
    st.global.u32 [%%rd2], %%r7;
L_end:
    ret;
}
"""

cu = None
dev = None
with R.test("cuda.init") as t:
    cu = C.WinDLL("nvcuda.dll")
    r = cu.cuInit(0)
    t.ev["cuInit"] = r
    v = i32(0)
    rv = cu.cuDriverGetVersion(C.byref(v))
    t.ev["cuDriverGetVersion"] = rv
    t.ev["driver_api_version_raw"] = v.value
    t.ev["driver_api_version"] = "%d.%d" % (v.value // 1000, (v.value % 1000) // 10)
    if r != 0:
        t.fail("cuInit returned CUresult %d" % r)
        cu = None

if cu is None:
    R.done(); sys.exit(0)

with R.test("cuda.device") as t:
    n = i32(0)
    r = cu.cuDeviceGetCount(C.byref(n))
    t.ev["cuDeviceGetCount"] = r
    t.ev["device_count"] = n.value
    if r != 0 or n.value < 1:
        t.fail("cuDeviceGetCount=%d count=%d" % (r, n.value))
    else:
        d = i32(0)
        r = cu.cuDeviceGet(C.byref(d), 0)
        t.ev["cuDeviceGet"] = r
        name = C.create_string_buffer(256)
        t.ev["cuDeviceGetName"] = cu.cuDeviceGetName(name, 256, d)
        t.ev["name"] = name.value.decode(errors="replace")
        tot = C.c_size_t(0)
        t.ev["cuDeviceTotalMem_v2"] = cu.cuDeviceTotalMem_v2(C.byref(tot), d)
        t.ev["total_memory"] = tot.value
        t.ev["total_memory_mib"] = tot.value // (1 << 20)
        attrs = {"compute_capability_major": 75, "compute_capability_minor": 76, "multiprocessor_count": 16,
                 "max_threads_per_block": 1, "clock_rate_khz": 13, "pci_bus_id": 33, "pci_device_id": 34,
                 "pci_domain_id": 50, "unified_addressing": 41, "tcc_driver": 35, "global_memory_bus_width": 37,
                 "memory_clock_rate_khz": 36}
        bad = ["%s=%d" % (n, t.ev[n]) for n in ("cuDeviceGet", "cuDeviceGetName", "cuDeviceTotalMem_v2") if t.ev[n] != 0]
        for k, a in attrs.items():
            v = i32(0)
            rr = cu.cuDeviceGetAttribute(C.byref(v), a, d)
            t.ev[k] = v.value if rr == 0 else "CUresult %d" % rr
            if rr != 0:
                bad.append("cuDeviceGetAttribute(%s)=%d" % (k, rr))
        t.ev["compute_capability"] = "%s.%s" % (t.ev["compute_capability_major"], t.ev["compute_capability_minor"])
        if r == 0:
            dev = d
        if bad:
            t.fail("non-zero CUresult: " + ", ".join(bad))

ctx = None
if dev is not None:
    with R.test("cuda.context") as t:
        c = vp()
        cu.cuCtxCreate_v2.argtypes = [vp, u32, i32]
        r = cu.cuCtxCreate_v2(C.byref(c), 0, dev)
        t.ev["cuCtxCreate_v2"] = r
        if r != 0:
            t.fail("cuCtxCreate_v2 returned CUresult %d" % r)
        else:
            ctx = c
            fr, tot = C.c_size_t(0), C.c_size_t(0)
            t.ev["cuMemGetInfo_v2"] = cu.cuMemGetInfo_v2(C.byref(fr), C.byref(tot))
            t.ev["free_mib"], t.ev["total_mib"] = fr.value // (1 << 20), tot.value // (1 << 20)
            v = u32(0)
            cu.cuCtxGetApiVersion.argtypes = [vp, vp]
            t.ev["cuCtxGetApiVersion"] = cu.cuCtxGetApiVersion(ctx, C.byref(v))
            t.ev["ctx_api_version"] = v.value

if ctx is not None:
    with R.test("cuda.ptx_kernel") as t:
        N = 1024
        mod = vp()
        attempts = []
        r = -1
        for ver, tgt in (("7.0", "sm_75"), ("8.5", "sm_75"), ("6.4", "sm_52"), ("9.0", "sm_120")):
            ptx = (PTX % (ver, tgt)).encode() + b"\0"
            cu.cuModuleLoadData.argtypes = [vp, C.c_char_p]
            r = cu.cuModuleLoadData(C.byref(mod), ptx)
            attempts.append({"ptx_version": ver, "target": tgt, "cuModuleLoadData": r})
            if r == 0:
                break
        t.ev["module_load_attempts"] = attempts
        if r != 0:
            raise RuntimeError("cuModuleLoadData failed for every PTX header variant (last CUresult %d)" % r)
        fn = vp()
        cu.cuModuleGetFunction.argtypes = [vp, vp, C.c_char_p]
        r = cu.cuModuleGetFunction(C.byref(fn), mod, b"fill")
        t.ev["cuModuleGetFunction"] = r
        if r != 0:
            raise RuntimeError("cuModuleGetFunction CUresult %d" % r)
        dptr = u64(0)
        cu.cuMemAlloc_v2.argtypes = [vp, C.c_size_t]
        r = cu.cuMemAlloc_v2(C.byref(dptr), N * 4)
        t.ev["cuMemAlloc_v2"] = r
        if r != 0:
            raise RuntimeError("cuMemAlloc_v2 CUresult %d" % r)
        nval = u32(N)
        params = (vp * 2)(C.cast(C.pointer(dptr), vp), C.cast(C.pointer(nval), vp))
        cu.cuLaunchKernel.argtypes = [vp, u32, u32, u32, u32, u32, u32, u32, vp, vp, vp]
        r = cu.cuLaunchKernel(fn, N // 128, 1, 1, 128, 1, 1, 0, None, params, None)
        t.ev["cuLaunchKernel"] = r
        rs = cu.cuCtxSynchronize()
        t.ev["cuCtxSynchronize"] = rs
        out = (u32 * N)()
        cu.cuMemcpyDtoH_v2.argtypes = [vp, u64, C.c_size_t]
        rc = cu.cuMemcpyDtoH_v2(out, dptr, N * 4)
        t.ev["cuMemcpyDtoH_v2"] = rc
        bad = [i for i in range(N) if out[i] != i * 3 + 7]
        t.ev["elements"] = N
        t.ev["mismatches"] = len(bad)
        t.ev["first_values"] = list(out[:6])
        cu.cuMemFree_v2.argtypes = [u64]
        t.ev["cuMemFree_v2"] = cu.cuMemFree_v2(dptr)
        cu.cuModuleUnload.argtypes = [vp]
        t.ev["cuModuleUnload"] = cu.cuModuleUnload(mod)
        if r or rs or rc or bad:
            t.fail("launch=%d sync=%d copy=%d mismatches=%d" % (r, rs, rc, len(bad)))
        else:
            t.ok("hand-written PTX kernel wrote %d uints, cuMemcpyDtoH readback identical" % N)
    with R.test("cuda.context_destroy") as t:
        cu.cuCtxDestroy_v2.argtypes = [vp]
        r = cu.cuCtxDestroy_v2(ctx)
        t.ev["cuCtxDestroy_v2"] = r
        if r != 0:
            t.fail("CUresult %d" % r)

R.done()
