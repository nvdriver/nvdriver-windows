# Shared helpers for the capability sweep groups. stdlib + ctypes only.
import ctypes, json, os, subprocess, sys, traceback, uuid

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
TOOLS = os.path.join(ROOT, "tools")
WORK = os.path.join(ROOT, "work")
os.makedirs(WORK, exist_ok=True)

c_void_p, c_uint, c_long, c_uint64, c_int, c_size_t = (ctypes.c_void_p, ctypes.c_uint, ctypes.c_long,
                                                       ctypes.c_uint64, ctypes.c_int, ctypes.c_size_t)
P = ctypes.POINTER


def hx(v, bits=32):
    return "0x%0*X" % (bits // 4, v & ((1 << bits) - 1))


class _Test:
    def __init__(self, res, cid):
        self.res, self.id, self.ev = res, cid, {}
        self.status, self.detail = None, ""

    def ok(self, detail=""):
        self.status, self.detail = "PASS", detail

    def fail(self, detail=""):
        self.status, self.detail = "FAIL", detail

    def nt(self, detail=""):
        self.status, self.detail = "NOT TESTABLE HERE", detail

    def __enter__(self):
        return self

    def __exit__(self, et, ev, tb):
        if et is not None:
            if et in (KeyboardInterrupt, SystemExit):
                return False
            self.status = "FAIL"
            self.detail = "exception: %s: %s" % (et.__name__, ev)
            self.ev["traceback_tail"] = traceback.format_exception(et, ev, tb)[-3:]
        elif self.status is None:
            self.status = "PASS"
        self.res.add(self.id, self.status, self.ev, self.detail)
        return True


class Results:
    """Collects capability records; rewrites the output file after every record so a later crash loses nothing."""

    def __init__(self, group, out=None):
        self.group = group
        self.out = out or (sys.argv[1] if len(sys.argv) > 1 else None)
        self.items = []
        self._flush()

    def add(self, cid, status, evidence=None, detail=""):
        self.items.append({"id": cid, "group": self.group, "status": status,
                           "evidence": evidence or {}, "detail": detail})
        self._flush()

    def test(self, cid):
        return _Test(self, cid)

    def _flush(self):
        if self.out:
            tmp = self.out + ".tmp"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(self.items, f, indent=1, default=str)
            os.replace(tmp, self.out)
        else:
            pass

    def done(self):
        if not self.out:
            print(json.dumps(self.items, indent=1, default=str))


# ---------------- COM / DXGI ----------------
def guid(s):
    return (ctypes.c_ubyte * 16).from_buffer_copy(uuid.UUID(s).bytes_le)


def guid_str(buf):
    return str(uuid.UUID(bytes_le=bytes(buf))).lower()


def vcall(obj, idx, restype, argtypes, *args):
    vtbl = ctypes.cast(obj, P(c_void_p))[0]
    fn_ptr = ctypes.cast(vtbl, P(c_void_p))[idx]
    return ctypes.WINFUNCTYPE(restype, c_void_p, *argtypes)(fn_ptr)(obj, *args)


def failed(hrv):
    return (hrv & 0xffffffff) >= 0x80000000


class HrError(RuntimeError):
    def __init__(self, what, hrv):
        self.hr = hrv & 0xffffffff
        RuntimeError.__init__(self, "%s hr=%s" % (what, hx(hrv)))


def hr(v, what):
    if failed(v):
        raise HrError(what, v)
    return v


def release(o):
    if o:
        vcall(o, 2, c_uint, [])


def qi(obj, iid):
    out = c_void_p()
    r = vcall(obj, 0, c_long, [c_void_p, P(c_void_p)], guid(iid), ctypes.byref(out))
    return (out if not failed(r) and out else None), r & 0xffffffff


class ADESC1(ctypes.Structure):
    _fields_ = [("Description", ctypes.c_wchar * 128), ("VendorId", c_uint), ("DeviceId", c_uint),
                ("SubSysId", c_uint), ("Revision", c_uint), ("VMem", c_size_t), ("SMem", c_size_t),
                ("ShMem", c_size_t), ("LuidLow", c_uint), ("LuidHigh", c_long), ("Flags", c_uint)]


def dxgi_adapters():
    """Return list of (index, adapter_ptr, ADESC1) for every DXGI adapter."""
    dxgi = ctypes.windll.dxgi
    fac = c_void_p()
    hr(dxgi.CreateDXGIFactory1(guid("770aae78-f26f-4dba-a829-253c83d1b387"), ctypes.byref(fac)), "CreateDXGIFactory1")
    out, i = [], 0
    while True:
        a = c_void_p()
        if vcall(fac, 12, c_long, [c_uint, P(c_void_p)], i, ctypes.byref(a)) != 0:
            break
        d = ADESC1()
        vcall(a, 10, c_long, [P(ADESC1)], ctypes.byref(d))
        out.append((i, a, d))
        i += 1
    return out


def nvidia_adapter():
    """First DXGI adapter with VendorId 0x10DE (hardware, not software). Returns (index, ptr, desc) or raises."""
    for i, a, d in dxgi_adapters():
        if d.VendorId == 0x10de and not (d.Flags & 2):
            return i, a, d
    raise RuntimeError("no DXGI adapter with VendorId 0x10DE")


def adesc_dict(d):
    return {"description": d.Description, "vendor_id": hx(d.VendorId, 16), "device_id": hx(d.DeviceId, 16),
            "subsys_id": hx(d.SubSysId), "revision": d.Revision,
            "dedicated_video_memory": d.VMem, "dedicated_system_memory": d.SMem, "shared_system_memory": d.ShMem,
            "dedicated_video_memory_mib": d.VMem // (1 << 20), "shared_system_memory_mib": d.ShMem // (1 << 20),
            "luid": "%08x:%08x" % (d.LuidHigh & 0xffffffff, d.LuidLow), "flags": d.Flags}


def d3dcompile(src, target, entry=b"main"):
    d3dcompiler = ctypes.WinDLL("d3dcompiler_47.dll")
    code, err = c_void_p(), c_void_p()
    r = d3dcompiler.D3DCompile(src, len(src), None, None, None, entry, target, 0, 0,
                               ctypes.byref(code), ctypes.byref(err))
    if r != 0:
        msg = ctypes.string_at(vcall(err, 3, c_void_p, []), vcall(err, 4, c_size_t, [])) if err else b""
        raise RuntimeError("D3DCompile %s %s %s" % (target, hx(r), msg.decode(errors="replace")))
    return vcall(code, 3, c_void_p, []), vcall(code, 4, c_size_t, [])


# ---------------- processes ----------------
def run(cmd, timeout=60, **kw):
    """Run a command; never raises. Returns (rc, stdout, stderr); rc is None on timeout, -1 if not startable."""
    try:
        p = subprocess.run(cmd, check=False, capture_output=True, timeout=timeout, text=True, errors="replace",
                           creationflags=0x08000000, **kw)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired as e:
        return None, (e.stdout or b"").decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or ""), "TIMEOUT after %ss" % timeout
    except OSError as e:
        return -1, "", "OSError: %s" % e


def find_ffmpeg():
    """Locate tools\\ffmpeg\\**\\bin\\ffmpeg.exe (downloaded static build)."""
    base = os.path.join(TOOLS, "ffmpeg")
    for dp, _dn, fn in os.walk(base):
        if "ffmpeg.exe" in fn:
            return os.path.join(dp, "ffmpeg.exe")
    return None


def gpu_temp():
    rc, out, _ = run(["nvidia-smi", "--query-gpu=temperature.gpu", "--format=csv,noheader"], timeout=15)
    if rc != 0:
        return None
    try:
        return float(out.strip().splitlines()[0].split()[0])
    except Exception:
        return None
