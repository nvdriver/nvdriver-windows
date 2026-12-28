#!/usr/bin/env python3
"""GPU driver capability sweep (driver-agnostic; stdlib + ctypes, optional tools under tools\\).

    python capsweep.py --out result.json [--only vulkan,d3d12,...] [--gpu-lock C:\\path\\gpu.lock] [--md result.md]

One subprocess per capability group, each with a timeout: a crash or hang in a group is recorded as a FAIL record
(with the exit code) and the sweep continues. Every capability record is
    {"id", "group", "status": "PASS"|"FAIL"|"NOT TESTABLE HERE", "evidence": {...}, "detail"}.
The sweep performs READ-ONLY queries and small offscreen workloads only; it never sets power/clock/fan state.
"""
import argparse, datetime, json, os, subprocess, sys, time

ROOT = os.path.dirname(os.path.abspath(__file__))
HELPERS = os.path.join(ROOT, "helpers")
WORK = os.path.join(ROOT, "work")

# (group name, helper script, timeout seconds)
GROUPS = [
    ("display", "g_display.py", 120),
    ("nvml", "g_nvml.py", 300),
    ("nvapi", "g_nvapi.py", 120),
    ("vulkan", "g_vulkan.py", 180),
    ("d3d12", "g_d3d12.py", 180),
    ("d3d11", "g_d3d11.py", 120),
    ("opengl", "g_opengl.py", 120),
    ("opencl", "g_opencl.py", 180),
    ("cuda", "g_cuda.py", 180),
    ("directml", "g_directml.py", 300),
    ("ngx", "g_ngx.py", 300),
    ("video_decode", "g_nvdec.py", 900),
    ("nvenc", "g_nvenc.py", 900),
]
ALIASES = {"nvdec": "video_decode", "video": "video_decode", "wddm": "display", "nvidia-smi": "nvml", "dlss": "ngx",
           "dml": "directml"}


def video_controllers():
    ps = ("Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,DriverDate,PNPDeviceID,"
          "AdapterCompatibility,VideoProcessor | ConvertTo-Json -Compress")
    try:
        out = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", ps], capture_output=True,
                             text=True, timeout=90, check=False, creationflags=0x08000000).stdout.strip()
        data = json.loads(out)
        if isinstance(data, dict):
            data = [data]
        for d in data:
            d["DriverDate"] = str(d.get("DriverDate"))
        return data
    except Exception as e:
        return [{"error": "Win32_VideoController query failed: %s" % e}]


def nvidia_marketing_version(drv):
    """32.0.16.2147 -> 621.47 (last five digits of the last two fields, 'xyy.zz'); None if not that shape."""
    try:
        p = drv.split(".")
        digits = (p[2] + p[3])[-5:]
        return "%s.%s" % (digits[:3], digits[3:]) if len(p) == 4 and len(digits) == 5 and p[0] in ("30", "31", "32") else None
    except Exception:
        return None


def boot_time():
    """Seconds since the epoch at which Windows booted (stable to a second or two within one boot)."""
    import ctypes
    ctypes.windll.kernel32.GetTickCount64.restype = ctypes.c_uint64
    return time.time() - ctypes.windll.kernel32.GetTickCount64() / 1000.0


def _k32():
    import ctypes
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.OpenProcess.restype = ctypes.c_void_p
    k.OpenProcess.argtypes = [ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
    k.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong)]
    k.CloseHandle.argtypes = [ctypes.c_void_p]
    k.CreateMutexW.restype = ctypes.c_void_p
    k.CreateMutexW.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_wchar_p]
    k.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    k.ReleaseMutex.argtypes = [ctypes.c_void_p]
    return k


def lock_is_stale(owner):
    """True only on proof that owner.txt names a sweep that cannot be running: another boot, or a process id
    that no longer exists or has exited. Anything that cannot be determined (no owner.txt, which is how a lock
    taken by a plain mkdir looks; unreadable content; access denied on the process) counts as a live owner."""
    import ctypes
    try:
        with open(owner) as f:
            pid, boot = (int(x) for x in f.read().split()[:2])
    except (OSError, ValueError):
        return False
    if abs(boot - boot_time()) > 30:
        return True
    k = _k32()
    h = k.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return ctypes.get_last_error() == 87  # ERROR_INVALID_PARAMETER: no such process id
    code = ctypes.c_ulong(0)
    got = k.GetExitCodeProcess(h, ctypes.byref(code))
    k.CloseHandle(h)
    return bool(got) and code.value != 259  # 259 = STILL_ACTIVE


def try_take_lock(path):
    """One attempt to take the mkdir lock, including the takeover of an abandoned one. Every sweep does its
    check, removal and mkdir while holding one named mutex, so a waiter can never delete the lock that another
    sweep has just created. Returns True when the lock is now ours."""
    k = _k32()
    owner = os.path.join(path, "owner.txt")
    m = k.CreateMutexW(None, False, "capsweep-gpu-lock-acquire")
    if not m:
        raise OSError("CreateMutexW failed")
    r = k.WaitForSingleObject(m, 60000)
    if r not in (0, 0x80):  # WAIT_OBJECT_0, WAIT_ABANDONED
        k.CloseHandle(m)
        return False
    try:
        if os.path.isdir(path) and lock_is_stale(owner):
            print("gpu lock left by a sweep that no longer exists (crash or reboot); taking it over", flush=True)
            try:
                os.remove(owner)
                os.rmdir(path)
            except OSError:
                return False
        try:
            os.mkdir(path)
        except FileExistsError:
            return False
        with open(owner, "w") as f:
            f.write("%d %d\n" % (os.getpid(), int(boot_time())))
        return True
    finally:
        k.ReleaseMutex(m)
        k.CloseHandle(m)


def run_group(name, script, timeout):
    out = os.path.join(WORK, "group_%s.json" % name)
    log = os.path.join(WORK, "group_%s.log" % name)
    if os.path.exists(out):
        os.remove(out)
    t0 = time.time()
    rc, note = None, ""
    with open(log, "w", encoding="utf-8", errors="replace") as lf:
        try:
            p = subprocess.Popen([sys.executable, os.path.join(HELPERS, script), out], cwd=HELPERS, stdout=lf, stderr=lf,
                                 stdin=subprocess.DEVNULL, creationflags=0x08000000)
            try:
                rc = p.wait(timeout)
            except subprocess.TimeoutExpired:
                try:
                    subprocess.run(
                        ["taskkill", "/F", "/T", "/PID", str(p.pid)],
                        capture_output=True,
                        timeout=30,
                        check=False,
                    )
                except (OSError, subprocess.TimeoutExpired):
                    p.kill()
                try:
                    p.wait(30)
                except subprocess.TimeoutExpired:
                    p.kill()
                note = "TIMEOUT after %ds; process tree killed" % timeout
        except OSError as e:
            note = "could not start: %s" % e
    secs = round(time.time() - t0, 1)
    items = []
    try:
        with open(out, "r", encoding="utf-8") as f:
            items = json.load(f)
    except Exception:
        pass
    try:
        with open(log, "r", encoding="utf-8", errors="replace") as f:
            tail = [l.rstrip() for l in f.read().splitlines() if l.strip()][-8:]
    except OSError:
        tail = []
    proc_ok = (rc == 0 and not note)
    items.append({"id": "%s.__process__" % name, "group": name, "status": "PASS" if proc_ok else "FAIL",
                  "evidence": {"exit_code": rc, "exit_code_hex": ("0x%08X" % (rc & 0xffffffff)) if rc is not None else None,
                               "seconds": secs, "records_written": len(items), "log_tail": tail if not proc_ok else []},
                  "detail": "group subprocess completed" if proc_ok else
                            (note or "group subprocess exited with code %s after writing %d record(s); later tests in this group did not run" % (rc, len(items)))})
    return items, secs


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", required=True, help="result JSON path")
    ap.add_argument("--only", default="", help="comma-separated group names: " + ",".join(g[0] for g in GROUPS))
    ap.add_argument("--gpu-lock", default="", help="directory used as a mkdir-lock; held for the whole sweep")
    ap.add_argument("--lock-timeout", type=int, default=3600, help="seconds to wait for a busy --gpu-lock before giving up")
    ap.add_argument("--md", default="", help="also write a Markdown report (see report.py)")
    ap.add_argument("--claims", default=os.path.join(ROOT, "claims.json"), help="claims table for the report")
    a = ap.parse_args()
    only = [ALIASES.get(x.strip().lower(), x.strip().lower()) for x in a.only.split(",") if x.strip()]
    unknown = [x for x in only if x not in [g[0] for g in GROUPS]]
    if unknown:
        ap.error("unknown group(s): %s" % ", ".join(unknown))
    os.makedirs(WORK, exist_ok=True)

    locked = False
    if a.gpu_lock:
        waited = 0
        while True:
            if try_take_lock(a.gpu_lock):
                locked = True
                break
            if waited >= a.lock_timeout:
                print("gpu lock %s still held after %d s; if no sweep or probe is running, delete that directory "
                      "and start again" % (a.gpu_lock, waited), flush=True)
                return 3
            print("gpu lock busy, waiting 30 s ...", flush=True)
            time.sleep(30)
            waited += 30
    try:
        vcs = video_controllers()
        nv = next((v for v in vcs if "NVIDIA" in str(v.get("Name", "")).upper() or "VEN_10DE" in str(v.get("PNPDeviceID", "")).upper()), None)
        drv = (nv or {}).get("DriverVersion")
        header = {"tool": "capsweep", "schema": 1,
                  "date_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                  "driver_version": drv, "driver_version_nvidia_style": nvidia_marketing_version(drv or ""),
                  "gpu_name": (nv or {}).get("Name"), "gpu_pnp_device_id": (nv or {}).get("PNPDeviceID"),
                  "win32_video_controllers": vcs, "python": sys.version.split()[0],
                  "os_build": ".".join(str(x) for x in sys.getwindowsversion()[:3]),
                  "groups_requested": only or [g[0] for g in GROUPS]}
        caps, timing = [], {}
        for name, script, timeout in GROUPS:
            if only and name not in only:
                continue
            print("[%s] running ..." % name, flush=True)
            items, secs = run_group(name, script, timeout)
            timing[name] = secs
            caps += items
            c = {s: sum(1 for i in items if i["status"] == s) for s in ("PASS", "FAIL", "NOT TESTABLE HERE")}
            print("[%s] %.1fs  PASS %d  FAIL %d  NOT TESTABLE %d" % (name, secs, c["PASS"], c["FAIL"], c["NOT TESTABLE HERE"]), flush=True)
        summary = {}
        for i in caps:
            g = summary.setdefault(i["group"], {"PASS": 0, "FAIL": 0, "NOT TESTABLE HERE": 0})
            g[i["status"]] += 1
        header["group_seconds"] = timing
        header["summary"] = summary
        with open(a.out, "w", encoding="utf-8") as f:
            json.dump({"header": header, "capabilities": caps}, f, indent=1, default=str)
        print("wrote", a.out, flush=True)
    finally:
        if locked:
            try:
                try:
                    os.remove(os.path.join(a.gpu_lock, "owner.txt"))
                except OSError:
                    pass
                os.rmdir(a.gpu_lock)
            except OSError as e:
                print("WARNING: could not remove gpu lock: %s" % e, flush=True)
    if a.md:
        # The JSON is already saved; a failed report must still be visible to the caller.
        return subprocess.run(
            [sys.executable, os.path.join(ROOT, "report.py"), a.out, a.md, "--claims", a.claims],
            timeout=120,
            check=False,
        ).returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
