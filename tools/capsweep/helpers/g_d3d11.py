# Direct3D 11 group: device creation on the NVIDIA adapter, feature level, compute-shader smoke test.
import ctypes, struct, sys
from common import (Results, hx, guid, vcall, hr, failed, release, nvidia_adapter, d3dcompile,
                    c_void_p, c_uint, c_long, c_uint64, c_int, c_size_t, P)

R = Results("d3d11")
FL_NAMES = {0x9100: "9_1", 0x9200: "9_2", 0x9300: "9_3", 0xa000: "10_0", 0xa100: "10_1", 0xb000: "11_0",
            0xb100: "11_1", 0xc000: "12_0", 0xc100: "12_1", 0xc200: "12_2"}
dev = ctx = None
with R.test("d3d11.create_device") as t:
    idx, adapter, desc = nvidia_adapter()
    t.ev["adapter"] = desc.Description
    d3d11 = ctypes.windll.d3d11
    attempts = []
    for levels in ((0xc100, 0xc000, 0xb100, 0xb000), (0xb100, 0xb000), (0xb000,)):
        lv = (c_uint * len(levels))(*levels)
        d, c, fl = c_void_p(), c_void_p(), c_uint(0)
        r = d3d11.D3D11CreateDevice(adapter, 0, None, 0, lv, len(levels), 7, ctypes.byref(d), ctypes.byref(fl), ctypes.byref(c))
        attempts.append({"requested": [FL_NAMES[x] for x in levels], "hr": hx(r), "feature_level": FL_NAMES.get(fl.value, hx(fl.value, 16))})
        if not failed(r):
            dev, ctx = d, c
            t.ev["feature_level"] = FL_NAMES.get(fl.value, hx(fl.value, 16))
            t.ev["feature_level_raw"] = hx(fl.value, 16)
            break
    t.ev["attempts"] = attempts
    if dev is None:
        t.fail("D3D11CreateDevice failed: " + attempts[-1]["hr"])

if dev is None:
    R.done(); sys.exit(0)

with R.test("d3d11.compute_smoke") as t:
    N = 1024

    class BDESC(ctypes.Structure):
        _fields_ = [("ByteWidth", c_uint), ("Usage", c_uint), ("BindFlags", c_uint), ("CPUAccessFlags", c_uint),
                    ("MiscFlags", c_uint), ("StructureByteStride", c_uint)]

    class MAPPED(ctypes.Structure):
        _fields_ = [("pData", c_void_p), ("RowPitch", c_uint), ("DepthPitch", c_uint)]

    sp, sn = d3dcompile(b"RWStructuredBuffer<uint> o:register(u0);\n[numthreads(64,1,1)] void main(uint3 id:SV_DispatchThreadID){ o[id.x]=id.x*3+7; }\n", b"cs_5_0")
    cs = c_void_p()
    hr(vcall(dev, 18, c_long, [c_void_p, c_size_t, c_void_p, P(c_void_p)], sp, sn, None, ctypes.byref(cs)), "CreateComputeShader")
    bd = BDESC(N * 4, 0, 0x80, 0, 0x40, 4)
    buf = c_void_p()
    hr(vcall(dev, 3, c_long, [P(BDESC), c_void_p, P(c_void_p)], ctypes.byref(bd), None, ctypes.byref(buf)), "CreateBuffer(UAV)")
    sd = BDESC(N * 4, 3, 0, 0x20000, 0x40, 4)
    stg = c_void_p()
    hr(vcall(dev, 3, c_long, [P(BDESC), c_void_p, P(c_void_p)], ctypes.byref(sd), None, ctypes.byref(stg)), "CreateBuffer(staging)")
    uav = c_void_p()
    hr(vcall(dev, 8, c_long, [c_void_p, c_void_p, P(c_void_p)], buf, None, ctypes.byref(uav)), "CreateUnorderedAccessView")
    vcall(ctx, 69, None, [c_void_p, c_void_p, c_uint], cs, None, 0)
    vcall(ctx, 68, None, [c_uint, c_uint, P(c_void_p), c_void_p], 0, 1, (c_void_p * 1)(uav), None)
    vcall(ctx, 41, None, [c_uint, c_uint, c_uint], N // 64, 1, 1)
    vcall(ctx, 47, None, [c_void_p, c_void_p], stg, buf)
    m = MAPPED()
    hr(vcall(ctx, 14, c_long, [c_void_p, c_uint, c_uint, c_uint, P(MAPPED)], stg, 0, 1, 0, ctypes.byref(m)), "Map")
    got = struct.unpack("<%dI" % N, ctypes.string_at(m.pData, N * 4))
    vcall(ctx, 15, None, [c_void_p, c_uint], stg, 0)
    rr = vcall(dev, 39, c_long, []) & 0xffffffff
    t.ev["GetDeviceRemovedReason"] = hx(rr)
    bad = [k for k in range(N) if got[k] != k * 3 + 7]
    t.ev["elements"] = N
    t.ev["mismatches"] = len(bad)
    t.ev["first_values"] = list(got[:6])
    if bad:
        t.fail("%d of %d elements wrong" % (len(bad), N))
    else:
        t.ok("cs_5_0 compute shader wrote %d uints, staging readback identical" % N)

R.done()
