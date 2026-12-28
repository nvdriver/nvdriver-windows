# NVENC group: API version, H.264/HEVC/AV1 encodes through ffmpeg, concurrent-session ramp (1..12) with thermal guard.
import ctypes, json, os, re, subprocess, sys, time
from common import Results, hx, run, find_ffmpeg, gpu_temp, WORK

R = Results("nvenc")
MAX_SESSIONS = 12
T_STOP, T_KILL = 83, 87

with R.test("nvenc.api_version") as t:
    dll = ctypes.WinDLL("nvEncodeAPI64.dll")
    v = ctypes.c_uint32(0)
    r = dll.NvEncodeAPIGetMaxSupportedVersion(ctypes.byref(v))
    t.ev["NvEncodeAPIGetMaxSupportedVersion"] = r
    t.ev["max_supported_version_raw"] = hx(v.value, 16)
    t.ev["max_supported_version"] = "%d.%d" % (v.value >> 4, v.value & 0xf)
    if r != 0:
        t.fail("NVENCSTATUS %d" % r)

ff = find_ffmpeg()
with R.test("nvenc.ffmpeg_tool") as t:
    if not ff:
        t.nt("tools\\ffmpeg\\...\\bin\\ffmpeg.exe not found; see README.md for the download")
    else:
        rc, out, err = run([ff, "-hide_banner", "-version"], 30)
        t.ev["path_relative"] = os.path.relpath(ff, os.path.dirname(WORK))
        t.ev["version_line"] = (out.splitlines() or [""])[0]
        rc, out, err = run([ff, "-hide_banner", "-encoders"], 30)
        t.ev["nvenc_encoders_built_in"] = sorted(set(re.findall(r"\b(\w+_nvenc)\b", out)))

if not ff:
    for cid in ("nvenc.h264", "nvenc.hevc", "nvenc.hevc_main10", "nvenc.av1", "nvenc.av1_10bit", "nvenc.session_limit"):
        R.add(cid, "NOT TESTABLE HERE", {}, "ffmpeg tool missing")
    R.done(); sys.exit(0)

ffprobe = os.path.join(os.path.dirname(ff), "ffprobe.exe")
SRC = ["-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30"]


def err_tail(err, n=4):
    return [l for l in err.strip().splitlines() if l.strip()][-n:]


def encode_test(cid, codec, extra, expect_codec, expect_pix_fmt=None, expect_profile=None):
    with R.test(cid) as t:
        out = os.path.join(WORK, cid.replace(".", "_") + ".mkv")
        if os.path.exists(out):
            os.remove(out)
        cmd = [ff, "-hide_banner", "-loglevel", "error", "-y"] + SRC + ["-frames:v", "60", "-c:v", codec] + extra + [out]
        t.ev["ffmpeg_args"] = " ".join(cmd[1:-1])
        t0 = time.time()
        rc, so, se = run(cmd, 120)
        t.ev["ffmpeg_rc"] = rc
        t.ev["seconds"] = round(time.time() - t0, 2)
        if rc != 0:
            t.ev["stderr_tail"] = err_tail(se)
            t.fail("ffmpeg %s exited %s: %s" % (codec, rc, " | ".join(err_tail(se, 2))))
            return
        t.ev["output_bytes"] = os.path.getsize(out)
        rc, so, se = run([ffprobe, "-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries",
                          "stream=codec_name,profile,pix_fmt,width,height,nb_read_frames", "-of", "json", out], 120)
        st = (json.loads(so).get("streams") or [{}])[0] if rc == 0 and so.strip() else {}
        t.ev["ffprobe"] = st
        if st.get("codec_name") != expect_codec or str(st.get("nb_read_frames")) != "60":
            t.fail("ffprobe saw codec=%s frames=%s (expected %s / 60)" % (st.get("codec_name"), st.get("nb_read_frames"), expect_codec))
        elif expect_pix_fmt and st.get("pix_fmt") != expect_pix_fmt:
            t.fail("ffprobe saw pix_fmt=%s (expected %s)" % (st.get("pix_fmt"), expect_pix_fmt))
        elif expect_profile and expect_profile.lower() not in str(st.get("profile", "")).lower():
            t.fail("ffprobe saw profile=%s (expected %s)" % (st.get("profile"), expect_profile))
        else:
            t.ok("60 frames 1280x720 encoded, %s %s %s" % (st.get("codec_name"), st.get("profile"), st.get("pix_fmt")))


encode_test("nvenc.h264", "h264_nvenc", ["-preset", "p4", "-b:v", "4M"], "h264")
encode_test("nvenc.hevc", "hevc_nvenc", ["-preset", "p4", "-b:v", "4M"], "hevc")
encode_test("nvenc.hevc_main10", "hevc_nvenc", ["-preset", "p4", "-b:v", "4M", "-pix_fmt", "p010le", "-profile:v", "main10"], "hevc",
            expect_pix_fmt="yuv420p10le", expect_profile="Main 10")
encode_test("nvenc.av1", "av1_nvenc", ["-preset", "p4", "-b:v", "4M"], "av1")
encode_test("nvenc.av1_10bit", "av1_nvenc", ["-preset", "p4", "-b:v", "4M", "-pix_fmt", "p010le"], "av1",
            expect_pix_fmt="yuv420p10le")


def smi_sessions():
    rc, out, _ = run(["nvidia-smi", "--query-gpu=encoder.stats.sessionCount,encoder.stats.averageFps,utilization.encoder",
                      "--format=csv,noheader,nounits"], 15)
    return out.strip() if rc == 0 else "nvidia-smi rc=%s" % rc


def last_frame(path):
    try:
        with open(path, "r", errors="replace") as f:
            m = re.findall(r"^frame=\s*(\d+)", f.read(), re.M)
        return int(m[-1]) if m else 0
    except OSError:
        return 0


def fresh_temp():
    """One retry: a missing reading must stop the ramp, not disable the guard."""
    tc = gpu_temp()
    return tc if tc is not None else gpu_temp()


with R.test("nvenc.session_limit") as t:
    procs = []
    refused_at = None
    refusal = None
    thermal = None
    temps = []
    t.ev["method"] = ("ramp: start one more 'ffmpeg -re testsrc2 1280x720@30 -> h264_nvenc -> null' process at a time, "
                      "holding all earlier ones open; a session counts when its process is alive and has encoded frames")
    t.ev["max_tested"] = MAX_SESSIONS
    try:
        for k in range(1, MAX_SESSIONS + 1):
            tc = fresh_temp()
            temps.append(tc)
            if tc is None:
                thermal = "no GPU temperature reading before session %d; ramp stopped (the guard needs one)" % k
                break
            if tc >= T_STOP:
                thermal = "GPU %.1f C >= %d C before starting session %d; ramp stopped" % (tc, T_STOP, k)
                break
            prog = os.path.join(WORK, "ramp_%02d.progress" % k)
            errf = os.path.join(WORK, "ramp_%02d.stderr" % k)
            for p in (prog, errf):
                if os.path.exists(p):
                    os.remove(p)
            cmd = [ff, "-hide_banner", "-loglevel", "error", "-nostats", "-progress", prog, "-re"] + SRC + \
                  ["-t", "180", "-c:v", "h264_nvenc", "-preset", "p1", "-b:v", "2M", "-f", "null", "-"]
            eh = open(errf, "w")
            p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=eh, creationflags=0x08000000)
            eh.close()
            procs.append((p, prog, errf))
            ok = False
            deadline = time.time() + 25
            while time.time() < deadline:
                if p.poll() is not None:
                    break
                if last_frame(prog) >= 5:
                    ok = True
                    break
                time.sleep(0.5)
                tc = fresh_temp()
                if tc is None:
                    thermal = "GPU temperature reading lost during ramp; stopped"
                    break
                if tc >= T_KILL:
                    thermal = "GPU %.1f C >= %d C during ramp; killed, test not repeated" % (tc, T_KILL)
                    break
            if thermal:
                break
            if not ok:
                refused_at = k
                try:
                    with open(errf, "r", errors="replace") as f:
                        se = f.read()
                except OSError:
                    se = ""
                refusal = {"session_index": k, "process_rc": p.poll(), "stderr_tail": err_tail(se, 5),
                           "frames_encoded": last_frame(prog)}
                procs.pop()
                if p.poll() is None:
                    p.kill()
                break
        advancing = 0
        t.ev["sessions_opened"] = len(procs)
        if thermal:
            # Thermal abort: take the load off first, measure nothing at peak.
            for p, _pr, _e in procs:
                if p.poll() is None:
                    p.kill()
        else:
            # all sessions that were opened must still be alive and advancing
            alive_before = [last_frame(pr) for (_p, pr, _e) in procs]
            time.sleep(2.5)
            alive_after = [last_frame(pr) for (_p, pr, _e) in procs]
            advancing = sum(1 for (p, _pr, _e), a, b in zip(procs, alive_before, alive_after, strict=True) if p.poll() is None and b > a)
            t.ev["nvidia_smi_at_peak(sessionCount, averageFps, utilization.encoder)"] = smi_sessions()
            t.ev["gpu_temp_c_at_peak"] = gpu_temp()
        t.ev["sessions_alive_and_advancing_at_peak"] = advancing
    finally:
        for p, _pr, _e in procs:
            if p.poll() is None:
                p.terminate()
        for p, _pr, _e in procs:
            try:
                p.wait(10)
            except Exception:
                p.kill()
    time.sleep(1.5)
    t.ev["nvidia_smi_after_teardown"] = smi_sessions()
    t.ev["gpu_temps_c_during_ramp"] = temps
    t.ev["refused_at_session"] = refused_at
    t.ev["refusal"] = refusal
    t.ev["max_concurrent_sessions"] = advancing
    t.ev["limit_hit"] = refused_at is not None
    if thermal:
        t.ev["thermal_abort"] = thermal
        t.fail(thermal)
    elif advancing == 0:
        t.fail("not even one NVENC session could be opened")
    elif refused_at is None:
        t.ok("%d concurrent sessions open and encoding; no refusal up to the test ceiling of %d" % (advancing, MAX_SESSIONS))
    else:
        t.ok("%d concurrent sessions open and encoding; session %d was refused" % (advancing, refused_at))

R.done()
