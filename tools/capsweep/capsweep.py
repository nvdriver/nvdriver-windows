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
    k.CreateJobObjectW.restype = ctypes.c_void_p
    k.CreateJobObjectW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p]
    k.SetInformationJobObject.restype = ctypes.c_int
    k.SetInformationJobObject.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_ulong]
    k.QueryInformationJobObject.restype = ctypes.c_int
    k.QueryInformationJobObject.argtypes = [
        ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong)
    ]
    k.AssignProcessToJobObject.restype = ctypes.c_int
    k.AssignProcessToJobObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    k.TerminateJobObject.restype = ctypes.c_int
    k.TerminateJobObject.argtypes = [ctypes.c_void_p, ctypes.c_uint]
    return k


_JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION = 1
_JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9
_JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000
_CREATE_SUSPENDED = 0x00000004
_CREATE_NO_WINDOW = 0x08000000


class _ProcessTreeJob:
    """Windows Job Object wrapping a helper process and all of its descendants."""

    def __init__(self):
        import ctypes

        class _BasicLimitInfo(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", ctypes.c_uint32),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", ctypes.c_uint32),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", ctypes.c_uint32),
                ("SchedulingClass", ctypes.c_uint32),
            ]

        class _IoCounters(ctypes.Structure):
            _fields_ = [
                ("ReadOperationCount", ctypes.c_uint64),
                ("WriteOperationCount", ctypes.c_uint64),
                ("OtherOperationCount", ctypes.c_uint64),
                ("ReadTransferCount", ctypes.c_uint64),
                ("WriteTransferCount", ctypes.c_uint64),
                ("OtherTransferCount", ctypes.c_uint64),
            ]

        class _ExtendedLimitInfo(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", _BasicLimitInfo),
                ("IoInfo", _IoCounters),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        class _BasicAccountingInfo(ctypes.Structure):
            _fields_ = [
                ("TotalUserTime", ctypes.c_int64),
                ("TotalKernelTime", ctypes.c_int64),
                ("ThisPeriodTotalUserTime", ctypes.c_int64),
                ("ThisPeriodTotalKernelTime", ctypes.c_int64),
                ("TotalPageFaultCount", ctypes.c_uint32),
                ("TotalProcesses", ctypes.c_uint32),
                ("ActiveProcesses", ctypes.c_uint32),
                ("TotalTerminatedProcesses", ctypes.c_uint32),
            ]

        self._ctypes = ctypes
        self._accounting_cls = _BasicAccountingInfo
        self._k = _k32()
        ntdll = ctypes.WinDLL("ntdll")
        ntdll.NtResumeProcess.restype = ctypes.c_long
        ntdll.NtResumeProcess.argtypes = [ctypes.c_void_p]
        self._ntdll = ntdll
        handle = self._k.CreateJobObjectW(None, None)
        if not handle:
            raise OSError("CreateJobObjectW failed (winerr=%d)" % ctypes.get_last_error())
        info = _ExtendedLimitInfo()
        info.BasicLimitInformation.LimitFlags = _JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        ok = self._k.SetInformationJobObject(
            handle, _JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, ctypes.byref(info), ctypes.sizeof(info)
        )
        if not ok:
            err = ctypes.get_last_error()
            self._k.CloseHandle(handle)
            raise OSError("SetInformationJobObject failed (winerr=%d)" % err)
        self._handle = handle

    def assign(self, proc):
        if not self._handle or not hasattr(proc, "_handle"):
            return False
        return bool(self._k.AssignProcessToJobObject(self._handle, self._ctypes.c_void_p(int(proc._handle))))

    def resume(self, proc):
        if not hasattr(proc, "_handle"):
            return False
        return self._ntdll.NtResumeProcess(self._ctypes.c_void_p(int(proc._handle))) == 0

    def active_processes(self):
        if not self._handle:
            return None
        info = self._accounting_cls()
        ok = self._k.QueryInformationJobObject(
            self._handle,
            _JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION,
            self._ctypes.byref(info),
            self._ctypes.sizeof(info),
            None,
        )
        if not ok:
            return None
        return int(info.ActiveProcesses)

    def terminate(self, exit_code=1):
        if not self._handle:
            return False
        return bool(self._k.TerminateJobObject(self._handle, exit_code))

    def close(self):
        if self._handle:
            self._k.CloseHandle(self._handle)
            self._handle = None


def _open_process_tree_job():
    if sys.platform != "win32":
        return None
    try:
        return _ProcessTreeJob()
    except OSError:
        return None


def _wait_process_tree_stopped(proc, job, wait_timeout=30.0):
    deadline = time.monotonic() + wait_timeout
    while True:
        remaining = deadline - time.monotonic()
        if proc.poll() is None:
            try:
                proc.wait(timeout=max(0.0, min(0.5, remaining)))
            except subprocess.TimeoutExpired:
                pass
        active = job.active_processes()
        if active == 0 and proc.poll() is not None:
            return True
        if time.monotonic() >= deadline:
            return job.active_processes() == 0 and proc.poll() is not None
        time.sleep(min(0.1, max(0.0, deadline - time.monotonic())))


def _terminate_process_tree(proc, job, assigned, wait_timeout=30.0):
    """Terminate the helper process and every descendant, returning True only on proof that all exited."""
    if job is not None and assigned:
        job.terminate(1)
        if _wait_process_tree_stopped(proc, job, wait_timeout=wait_timeout):
            return True
        try:
            subprocess.run(
                ["taskkill", "/F", "/T", "/PID", str(proc.pid)],
                capture_output=True,
                timeout=30,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired):
            pass
        return _wait_process_tree_stopped(proc, job, wait_timeout=5.0)

    # Fallback when no Job Object is attached: only confirm cleanup when taskkill succeeds cleanly
    # and the helper itself has exited. Never fall back to proc.kill() and claim children died.
    taskkill_ok = False
    try:
        res = subprocess.run(
            ["taskkill", "/F", "/T", "/PID", str(proc.pid)],
            capture_output=True,
            timeout=30,
            check=False,
        )
        taskkill_ok = res.returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        try:
            proc.kill()
        except OSError:
            pass
    try:
        proc.wait(timeout=wait_timeout)
    except subprocess.TimeoutExpired:
        pass
    return taskkill_ok and proc.poll() is not None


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
    tree_stopped = True
    assigned = False
    with open(log, "w", encoding="utf-8", errors="replace") as lf:
        job = _open_process_tree_job()
        try:
            creationflags = 0
            if sys.platform == "win32":
                creationflags = _CREATE_NO_WINDOW | (_CREATE_SUSPENDED if job is not None else 0)
            p = subprocess.Popen([sys.executable, os.path.join(HELPERS, script), out], cwd=HELPERS, stdout=lf, stderr=lf,
                                 stdin=subprocess.DEVNULL, creationflags=creationflags)
            start_ok = True
            if job is not None:
                assigned = job.assign(p)
                if not assigned:
                    start_ok = False
                    try:
                        p.kill()
                    except OSError:
                        pass
                    try:
                        p.wait(30)
                    except subprocess.TimeoutExpired:
                        pass
                    tree_stopped = p.poll() is not None
                    note = "could not assign suspended helper to Windows Job Object"
                elif not job.resume(p):
                    start_ok = False
                    tree_stopped = _terminate_process_tree(p, job, assigned, wait_timeout=30.0)
                    note = "could not resume suspended helper process"
            if start_ok:
                try:
                    rc = p.wait(timeout)
                except subprocess.TimeoutExpired:
                    tree_stopped = _terminate_process_tree(p, job, assigned, wait_timeout=30.0)
                    if tree_stopped:
                        note = "TIMEOUT after %ds; process tree killed" % timeout
                    else:
                        note = (
                            "TIMEOUT after %ds; process tree termination NOT confirmed "
                            "(GPU workloads may still be running)" % timeout
                        )
                else:
                    if job is not None and assigned and not _wait_process_tree_stopped(p, job, wait_timeout=2.0):
                        tree_stopped = _terminate_process_tree(p, job, assigned, wait_timeout=30.0)
                        if tree_stopped:
                            note = "orphaned child process(es) survived helper exit; process tree killed"
                        else:
                            note = (
                                "orphaned child process(es) survived helper exit; "
                                "process tree termination NOT confirmed (GPU workloads may still be running)"
                            )
        except OSError as e:
            note = "could not start: %s" % e
        finally:
            if job is not None:
                job.close()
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
    proc_ok = (rc == 0 and not note and tree_stopped)
    items.append({"id": "%s.__process__" % name, "group": name, "status": "PASS" if proc_ok else "FAIL",
                  "evidence": {"exit_code": rc, "exit_code_hex": ("0x%08X" % (rc & 0xffffffff)) if rc is not None else None,
                               "seconds": secs, "records_written": len(items), "job_assigned": assigned,
                               "tree_stopped": tree_stopped, "log_tail": tail if not proc_ok else []},
                  "detail": "group subprocess completed" if proc_ok else
                            (note or "group subprocess exited with code %s after writing %d record(s); later tests in this group did not run" % (rc, len(items)))})
    return items, secs, tree_stopped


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
    unclean_group = None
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
            items, secs, tree_stopped = run_group(name, script, timeout)
            timing[name] = secs
            caps += items
            c = {s: sum(1 for i in items if i["status"] == s) for s in ("PASS", "FAIL", "NOT TESTABLE HERE")}
            print("[%s] %.1fs  PASS %d  FAIL %d  NOT TESTABLE %d" % (name, secs, c["PASS"], c["FAIL"], c["NOT TESTABLE HERE"]), flush=True)
            if not tree_stopped:
                unclean_group = name
                print(
                    "ERROR: [%s] process tree termination could not be confirmed; "
                    "aborting remaining groups and keeping --gpu-lock held" % name,
                    flush=True,
                )
                break
        summary = {}
        for i in caps:
            g = summary.setdefault(i["group"], {"PASS": 0, "FAIL": 0, "NOT TESTABLE HERE": 0})
            g[i["status"]] += 1
        header["group_seconds"] = timing
        header["summary"] = summary
        if unclean_group is not None:
            header["aborted_unclean_cleanup"] = unclean_group
        with open(a.out, "w", encoding="utf-8") as f:
            json.dump({"header": header, "capabilities": caps}, f, indent=1, default=str)
        print("wrote", a.out, flush=True)
    finally:
        if locked:
            if unclean_group is not None:
                # Keep the lock directory in place and remove owner.txt so lock_is_stale()
                # will not automatically reclaim it while orphaned GPU workloads may still run.
                try:
                    os.remove(os.path.join(a.gpu_lock, "owner.txt"))
                except OSError:
                    pass
                try:
                    with open(os.path.join(a.gpu_lock, "unclean.txt"), "w", encoding="utf-8") as f:
                        f.write(
                            "unconfirmed cleanup for group %s (pid=%d); verify GPU is idle before deleting this lock\n"
                            % (unclean_group, os.getpid())
                        )
                except OSError:
                    pass
                print(
                    "WARNING: retaining gpu lock %s because [%s] cleanup was not confirmed"
                    % (a.gpu_lock, unclean_group),
                    flush=True,
                )
            else:
                try:
                    try:
                        os.remove(os.path.join(a.gpu_lock, "owner.txt"))
                    except OSError:
                        pass
                    os.rmdir(a.gpu_lock)
                except OSError as e:
                    print("WARNING: could not remove gpu lock: %s" % e, flush=True)
    report_rc = 0
    if a.md:
        # The JSON is already saved; a failed report must still be visible to the caller.
        report_rc = subprocess.run(
            [sys.executable, os.path.join(ROOT, "report.py"), a.out, a.md, "--claims", a.claims],
            timeout=120,
            check=False,
        ).returncode
    if unclean_group is not None:
        return 4
    return report_rc


if __name__ == "__main__":
    sys.exit(main())
