# Video decode group: nvcuvid decoder caps, ffmpeg hwaccel decode (cuda / d3d11va / d3d12va) checked bit-exact
# against software decode, and the D3D11 / D3D12 video decoder profile lists.
import ctypes, os, re, sys
from common import (Results, hx, run, find_ffmpeg, WORK, guid, guid_str, vcall, hr, failed, qi, nvidia_adapter,
                    c_void_p, c_uint, c_long, P)

R = Results("video_decode")

PROFILE_NAMES = {  # best-effort names from the public dxva.h / d3d11.h / d3d12video.h GUID lists; the GUID is the datum
    "e6a9f44b-61b0-4563-9ea4-63d2a3c6fe66": "MPEG2_MOCOMP", "bf22ad00-03ea-4690-8077-473346209b7e": "MPEG2_IDCT",
    "ee27417f-5e28-4e65-beea-1d26b508adc9": "MPEG2_VLD", "6f3ec719-3735-42cc-8063-65cc3cb36616": "MPEG1_VLD",
    "86695f12-340e-4f04-9fd3-9253dd327460": "MPEG2and1_VLD",
    "1b81be64-a0c7-11d3-b984-00c04f2e73c5": "H264_MOCOMP_NOFGT", "1b81be65-a0c7-11d3-b984-00c04f2e73c5": "H264_MOCOMP_FGT",
    "1b81be66-a0c7-11d3-b984-00c04f2e73c5": "H264_IDCT_NOFGT", "1b81be67-a0c7-11d3-b984-00c04f2e73c5": "H264_IDCT_FGT",
    "1b81be68-a0c7-11d3-b984-00c04f2e73c5": "H264_VLD_NOFGT", "1b81be69-a0c7-11d3-b984-00c04f2e73c5": "H264_VLD_FGT",
    "d5f04ff9-3418-45d8-9561-32a76aae2ddd": "H264_VLD_WITHFMOASO_NOFGT",
    "d79be8da-0cf1-4c81-b82a-69a4e236f43d": "H264_VLD_STEREO_PROGRESSIVE_NOFGT",
    "f9aaccbb-c2b6-4cfc-8779-5707b1760552": "H264_VLD_STEREO_NOFGT",
    "705b9d82-76cf-49d6-b7e6-ac8872db013c": "H264_VLD_MULTIVIEW_NOFGT",
    "1b81be80-a0c7-11d3-b984-00c04f2e73c5": "WMV8_POSTPROC", "1b81be81-a0c7-11d3-b984-00c04f2e73c5": "WMV8_MOCOMP",
    "1b81be90-a0c7-11d3-b984-00c04f2e73c5": "WMV9_POSTPROC", "1b81be91-a0c7-11d3-b984-00c04f2e73c5": "WMV9_MOCOMP",
    "1b81be94-a0c7-11d3-b984-00c04f2e73c5": "WMV9_IDCT",
    "1b81bea0-a0c7-11d3-b984-00c04f2e73c5": "VC1_POSTPROC", "1b81bea1-a0c7-11d3-b984-00c04f2e73c5": "VC1_MOCOMP",
    "1b81bea2-a0c7-11d3-b984-00c04f2e73c5": "VC1_IDCT", "1b81bea3-a0c7-11d3-b984-00c04f2e73c5": "VC1_VLD",
    "1b81bea4-a0c7-11d3-b984-00c04f2e73c5": "VC1_D2010",
    "efd64d74-c9e8-41d7-a5e9-e9b0e39fa319": "MPEG4PT2_VLD_SIMPLE",
    "ed418a9f-010d-4eda-9ae3-9a65358d8d2e": "MPEG4PT2_VLD_ADVSIMPLE_NOGMC",
    "ab998b5b-4258-44a9-9feb-94e597a6baae": "MPEG4PT2_VLD_ADVSIMPLE_GMC",
    "5b11d51b-2f4c-4452-bcc3-09f2a1160cc0": "HEVC_VLD_MAIN", "107af0e0-ef1a-4d19-aba8-67a163073d13": "HEVC_VLD_MAIN10",
    "1a72925f-0c2c-4f15-96fb-b17d1473603f": "HEVC_VLD_MAIN12", "0bac4fe5-1532-4429-a854-f84de04953db": "HEVC_VLD_MAIN10_422",
    "55bcac81-f311-4093-a7d0-1cbc0b849bee": "HEVC_VLD_MAIN12_422", "4008018f-f537-4b36-98cf-61af8a2c1a33": "HEVC_VLD_MAIN_444",
    "9cc55490-e37c-4932-8684-4920f9f6409c": "HEVC_VLD_MAIN10_EXT", "0dabeffa-4458-4602-bc03-0795659d617c": "HEVC_VLD_MAIN10_444",
    "9798634d-fe9d-48e5-b4da-dbec45b3df01": "HEVC_VLD_MAIN12_444", "a4fbdbb0-a113-482b-a232-635cc0697f6d": "HEVC_VLD_MAIN16",
    "463707f8-a1d0-4585-876d-83aa6d60b89e": "VP9_VLD_PROFILE0", "a4c749ef-6ecf-48aa-8448-50a7a1165ff7": "VP9_VLD_10BIT_PROFILE2",
    "90b899ea-3a62-4705-88b3-8df04b2744e7": "VP8_VLD",
    "b8be4ccb-cf53-46ba-8d59-d6b8a6da5d2a": "AV1_VLD_PROFILE0", "6936ff0f-45b1-4163-9cc1-646ef6946108": "AV1_VLD_PROFILE1",
    "0c5f2aa1-e541-4089-bb7b-98110a19d7c8": "AV1_VLD_PROFILE2", "17127009-a00f-4ce1-994e-bf4081f6f3f0": "AV1_VLD_12BIT_PROFILE2",
    "2d80bed6-9cac-4835-9e91-327bbc4f9ee8": "AV1_VLD_12BIT_PROFILE2_420",
    "725cb506-0c29-43c4-9440-8e9397903a04": "MJPEG_VLD_420", "5b77b9cd-1a35-4c30-9fd8-ef4b60c035dd": "MJPEG_VLD_422",
    "d95161f9-0d44-47e6-bcf5-1bfbfb268f97": "MJPEG_VLD_444", "c91748d5-fd18-4aca-9db3-3a6634ab547d": "MJPEG_VLD_4444",
}


def named(guids):
    return [{"guid": g, "name": PROFILE_NAMES.get(g, "(not in the sweep's name table)")} for g in guids]


adapter_index = 0
adapter = None
try:
    adapter_index, adapter, _desc = nvidia_adapter()
except Exception:
    pass

# ---- nvcuvid decoder capabilities ----
with R.test("nvdec.cuvid_caps") as t:
    cu = ctypes.WinDLL("nvcuda.dll")
    cv = ctypes.WinDLL("nvcuvid.dll")
    r = cu.cuInit(0)
    t.ev["cuInit"] = r
    if r != 0:
        raise RuntimeError("cuInit CUresult %d" % r)
    ctx = c_void_p()
    cu.cuCtxCreate_v2.argtypes = [c_void_p, c_uint, ctypes.c_int]
    r = cu.cuCtxCreate_v2(ctypes.byref(ctx), 0, 0)
    t.ev["cuCtxCreate_v2"] = r
    if r != 0:
        raise RuntimeError("cuCtxCreate_v2 CUresult %d" % r)

    class CAPS(ctypes.Structure):
        _fields_ = [("eCodecType", c_uint), ("eChromaFormat", c_uint), ("nBitDepthMinus8", c_uint), ("reserved1", c_uint * 3),
                    ("bIsSupported", ctypes.c_ubyte), ("nNumNVDECs", ctypes.c_ubyte), ("nOutputFormatMask", ctypes.c_ushort),
                    ("nMaxWidth", c_uint), ("nMaxHeight", c_uint), ("nMaxMBCount", c_uint), ("nMinWidth", ctypes.c_ushort),
                    ("nMinHeight", ctypes.c_ushort), ("bIsHistogramSupported", ctypes.c_ubyte),
                    ("nCounterBitDepth", ctypes.c_ubyte), ("nMaxHistogramBins", ctypes.c_ushort), ("reserved3", c_uint * 10)]
    codecs = {"MPEG1": 0, "MPEG2": 1, "MPEG4": 2, "VC1": 3, "H264": 4, "JPEG": 5, "HEVC": 8, "VP8": 9, "VP9": 10, "AV1": 11}
    caps = {}
    supported = []
    for name, cid in codecs.items():
        for depth in (0, 2, 4):
            for chroma, cname in ((1, "420"), (2, "422"), (3, "444")):
                c = CAPS(); c.eCodecType = cid; c.eChromaFormat = chroma; c.nBitDepthMinus8 = depth
                rr = cv.cuvidGetDecoderCaps(ctypes.byref(c))
                key = "%s_%s_%dbit" % (name, cname, 8 + depth)
                if rr != 0:
                    caps[key] = {"cuvidGetDecoderCaps": rr}
                elif c.bIsSupported:
                    caps[key] = {"supported": 1, "num_nvdecs": c.nNumNVDECs, "max_width": c.nMaxWidth,
                                 "max_height": c.nMaxHeight, "max_mb_count": c.nMaxMBCount, "min_width": c.nMinWidth,
                                 "min_height": c.nMinHeight, "output_format_mask": hx(c.nOutputFormatMask, 16)}
                    supported.append(key)
    t.ev["supported_configs"] = supported
    t.ev["caps"] = caps
    t.ev["num_nvdecs_max"] = max([v.get("num_nvdecs", 0) for v in caps.values()] or [0])
    cu.cuCtxDestroy_v2.argtypes = [c_void_p]
    cu.cuCtxDestroy_v2(ctx)
    if not supported:
        t.fail("cuvidGetDecoderCaps reported no supported codec configuration")
    else:
        t.ok("%d supported codec/chroma/depth configurations" % len(supported))

# ---- ffmpeg hwaccel decode ----
ff = find_ffmpeg()
samples = {}
with R.test("nvdec.sample_clips") as t:
    if not ff:
        t.nt("tools\\ffmpeg\\...\\bin\\ffmpeg.exe not found; see README.md for the download")
    else:
        plans = {"h264": [["-c:v", "libx264", "-preset", "veryfast"]],
                 "hevc": [["-c:v", "libx265", "-preset", "veryfast"]],
                 "av1": [["-c:v", "libsvtav1", "-preset", "10"], ["-c:v", "libaom-av1", "-cpu-used", "8"],
                         ["-c:v", "librav1e", "-speed", "10"]]}
        for codec, variants in plans.items():
            out = os.path.join(WORK, "sample_%s.mkv" % codec)
            for enc in variants:
                rc, so, se = run([ff, "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
                                  "testsrc2=size=1280x720:rate=30", "-frames:v", "60", "-pix_fmt", "yuv420p"] + enc + [out], 300)
                if rc == 0 and os.path.exists(out) and os.path.getsize(out) > 1000:
                    samples[codec] = out
                    t.ev[codec] = {"software_encoder": enc[1], "bytes": os.path.getsize(out)}
                    break
                t.ev.setdefault(codec + "_errors", []).append({"encoder": enc[1], "rc": rc, "stderr": se.strip().splitlines()[-1:]})
        if len(samples) < 3:
            t.fail("could not create software-encoded sample clips for: %s" % ", ".join(sorted(set(plans) - set(samples))))
        else:
            t.ok("software-encoded (CPU) 60-frame 1280x720 4:2:0 8-bit clips, independent of NVENC")


def md5_of(args):
    rc, so, se = run([ff, "-hide_banner", "-loglevel", "error"] + args + ["-f", "md5", "-"], 180)
    m = re.search(r"MD5=([0-9a-f]{32})", so or "")
    return rc, (m.group(1) if m else None), [l for l in (se or "").strip().splitlines() if l.strip()][-3:]


HW = {"cuda": (["-hwaccel", "cuda", "-hwaccel_device", "0", "-hwaccel_output_format", "cuda"], "NVDEC through CUDA (cuvid/nvdec hwaccel)"),
      "d3d11va": (["-hwaccel", "d3d11va", "-hwaccel_device", str(adapter_index), "-hwaccel_output_format", "d3d11"], "D3D11 video decode (DXVA2 on D3D11)"),
      "d3d12va": (["-hwaccel", "d3d12va", "-hwaccel_device", str(adapter_index), "-hwaccel_output_format", "d3d12"], "D3D12 video decode")}

ref = {}
for codec in ("h264", "hevc", "av1"):
    for hw, (hwargs, desc) in HW.items():
        with R.test("nvdec.%s.%s" % (hw, codec)) as t:
            if not ff:
                t.nt("ffmpeg tool missing")
                continue
            if codec not in samples:
                t.nt("no %s sample clip could be created (see nvdec.sample_clips)" % codec)
                continue
            if codec not in ref:
                ref[codec] = md5_of(["-i", samples[codec], "-pix_fmt", "nv12"])
            t.ev["path"] = desc
            t.ev["ffmpeg_hw_args"] = " ".join(hwargs) + " -vf hwdownload,format=nv12"
            t.ev["software_decode_md5"] = ref[codec][1]
            rc, md5, tail = md5_of(hwargs + ["-i", samples[codec], "-vf", "hwdownload,format=nv12"])
            t.ev["ffmpeg_rc"] = rc
            t.ev["hw_decode_md5"] = md5
            if rc != 0 or md5 is None:
                t.ev["stderr_tail"] = tail
                t.fail("ffmpeg exited %s: %s" % (rc, " | ".join(tail[-2:])))
            elif md5 != ref[codec][1]:
                t.fail("hardware decode ran but the frame MD5 differs from software decode")
            else:
                t.ok("60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode")

# ---- D3D11 video decoder profiles ----
with R.test("video.d3d11_decoder_profiles") as t:
    if adapter is None:
        raise RuntimeError("no NVIDIA DXGI adapter")
    d3d11 = ctypes.windll.d3d11
    lv = (c_uint * 2)(0xb100, 0xb000)
    dev, ctx, fl = c_void_p(), c_void_p(), c_uint(0)
    r = d3d11.D3D11CreateDevice(adapter, 0, None, 0x800, lv, 2, 7, ctypes.byref(dev), ctypes.byref(fl), ctypes.byref(ctx))
    t.ev["D3D11CreateDevice(VIDEO_SUPPORT)"] = hx(r)
    hr(r, "D3D11CreateDevice")
    vd, r = qi(dev, "10ec4d5b-975a-4689-b9e4-d0aac30fe333")
    t.ev["QueryInterface_ID3D11VideoDevice"] = hx(r)
    if not vd:
        t.fail("ID3D11VideoDevice not available")
    else:
        n = vcall(vd, 11, c_uint, [])
        guids = []
        for i in range(n):
            g = (ctypes.c_ubyte * 16)()
            if not failed(vcall(vd, 12, c_long, [c_uint, c_void_p], i, g)):
                guids.append(guid_str(g))
        t.ev["count"] = n
        t.ev["profiles"] = named(guids)
        if n == 0:
            t.fail("GetVideoDecoderProfileCount = 0")

# ---- D3D12 video decode profiles + encoder codec support ----
with R.test("video.d3d12_decode_profiles") as t:
    if adapter is None:
        raise RuntimeError("no NVIDIA DXGI adapter")
    d3d12 = ctypes.windll.d3d12
    dev = c_void_p()
    hr(d3d12.D3D12CreateDevice(adapter, 0xb000, guid("189819f1-1db6-4b57-be54-1821339b85f7"), ctypes.byref(dev)), "D3D12CreateDevice")
    vd, r = qi(dev, "1f052807-0b46-4acc-8a89-364f793718a4")
    t.ev["QueryInterface_ID3D12VideoDevice"] = hx(r)
    if not vd:
        t.fail("ID3D12VideoDevice not available")
    else:
        cnt = (c_uint * 2)(0, 0)
        r = vcall(vd, 3, c_long, [c_uint, c_void_p, c_uint], 10, cnt, 8)
        t.ev["DECODE_PROFILE_COUNT_hr"] = hx(r)
        n = cnt[1]
        t.ev["count"] = n
        if failed(r) or n == 0:
            t.fail("D3D12_FEATURE_VIDEO_DECODE_PROFILE_COUNT hr=%s count=%d" % (hx(r), n))
        else:
            arr = (ctypes.c_ubyte * (16 * n))()

            class PROF(ctypes.Structure):
                _fields_ = [("NodeIndex", c_uint), ("ProfileCount", c_uint), ("pProfiles", c_void_p)]
            p = PROF(0, n, ctypes.cast(arr, c_void_p))
            r = vcall(vd, 3, c_long, [c_uint, c_void_p, c_uint], 1, ctypes.byref(p), ctypes.sizeof(p))
            t.ev["DECODE_PROFILES_hr"] = hx(r)
            t.ev["profiles"] = named([guid_str(arr[i * 16:(i + 1) * 16]) for i in range(n)])
            if failed(r):
                t.fail("D3D12_FEATURE_VIDEO_DECODE_PROFILES hr=%s" % hx(r))
        globals()["_vd12"] = vd

with R.test("video.d3d12_encoder_codecs") as t:
    vd = globals().get("_vd12")
    if not vd:
        raise RuntimeError("ID3D12VideoDevice not available")
    sup = {}
    for name, codec in (("H264", 0), ("HEVC", 1), ("AV1", 2)):
        d = (c_uint * 3)(0, codec, 0)
        r = vcall(vd, 3, c_long, [c_uint, c_void_p, c_uint], 33, d, 12)
        sup[name] = {"hr": hx(r), "IsSupported": int(d[2])}
    t.ev["D3D12_FEATURE_VIDEO_ENCODER_CODEC"] = sup
    ok = [k for k, v in sup.items() if v["IsSupported"]]
    if not ok:
        t.fail("no D3D12 video encoder codec reported as supported")
    else:
        t.ok("D3D12 video encode supported for: " + ", ".join(ok))

R.done()
