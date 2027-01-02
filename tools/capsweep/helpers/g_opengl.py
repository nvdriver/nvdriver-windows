import re
# OpenGL group: hidden window + WGL context, GL strings, core-profile context via WGL_ARB_create_context, FBO smoke.
import ctypes
from ctypes import wintypes as W
from common import Results, dxgi_adapters, hx

R = Results("opengl")
u32, g32, k32 = ctypes.windll.user32, ctypes.windll.gdi32, ctypes.windll.kernel32
ogl = None
LRESULT = ctypes.c_ssize_t
WNDPROC = ctypes.WINFUNCTYPE(LRESULT, W.HWND, ctypes.c_uint, W.WPARAM, W.LPARAM)
u32.DefWindowProcW.restype = LRESULT
u32.DefWindowProcW.argtypes = [W.HWND, ctypes.c_uint, W.WPARAM, W.LPARAM]
u32.CreateWindowExW.restype = W.HWND
u32.CreateWindowExW.argtypes = [W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                ctypes.c_int, W.HWND, W.HMENU, W.HINSTANCE, ctypes.c_void_p]
u32.GetDC.restype = W.HDC
u32.GetDC.argtypes = [W.HWND]
k32.GetModuleHandleW.restype = W.HMODULE
k32.GetModuleHandleW.argtypes = [W.LPCWSTR]


class WNDCLASS(ctypes.Structure):
    _fields_ = [("style", ctypes.c_uint), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", W.HINSTANCE), ("hIcon", W.HICON), ("hCursor", W.HANDLE),
                ("hbrBackground", W.HBRUSH), ("lpszMenuName", W.LPCWSTR), ("lpszClassName", W.LPCWSTR)]


class PFD(ctypes.Structure):
    _fields_ = [("nSize", W.WORD), ("nVersion", W.WORD), ("dwFlags", W.DWORD), ("iPixelType", ctypes.c_ubyte),
                ("cColorBits", ctypes.c_ubyte), ("pad1", ctypes.c_ubyte * 13), ("cDepthBits", ctypes.c_ubyte),
                ("cStencilBits", ctypes.c_ubyte), ("cAuxBuffers", ctypes.c_ubyte), ("iLayerType", ctypes.c_ubyte),
                ("bReserved", ctypes.c_ubyte), ("dwLayerMask", W.DWORD), ("dwVisibleMask", W.DWORD),
                ("dwDamageMask", W.DWORD)]


wndproc = WNDPROC(lambda h, m, w, l: u32.DefWindowProcW(h, m, w, l))
def _norm_gpu_name(name):
    u = re.sub(r"\((?:TM|R)\)", "", (name or "").upper())
    return " ".join(u.split())

def is_igpu_name(name):
    u = (name or "").upper()
    if re.search(r"\b(?:RX|PRO)\b|ARC(?:\(TM\))?\s+(?:PRO\s+)?[AB]\d{3}\b|IRIS(?:\(R\))?\s+XE\s+MAX\b|VEGA\s+(?:56|64|FRONTIER)\b", u):
        return False
    return bool(re.search(r"RADEON(?:\(TM\))?\s+(?:GRAPHICS|\d{3}M\b|VEGA\s+(?:[1-9]|1[01])\b)|ARC(?:\(TM\))?\s+(?:GRAPHICS|\d{3}[VT]\b)|(?:UHD|HD)\s+GRAPHICS|\bIRIS\b", u))

def classify_opengl_vendor(ven, ren, adapters=None):
    vu, ru = (ven or "").upper(), (ren or "").upper()
    is_nv = "NVIDIA" in vu
    if is_nv or "MICROSOFT" in vu or "GDI GENERIC" in ru:
        return is_nv, False
    exp_vid = 0x1002 if re.search(r"\b(?:ATI|AMD)\b", vu) else (0x8086 if re.search(r"\bINTEL\b", vu) else None)
    if exp_vid is None or not is_igpu_name(ru) or not adapters:
        return False, False
    hw = [a[2] for a in adapters if not (a[2].Flags & 2)]
    has_nv = any(d.VendorId == 0x10DE for d in hw)
    norm_ren = _norm_gpu_name(ren)
    has_igpu = any(d.VendorId == exp_vid and is_igpu_name(d.Description) and _norm_gpu_name(d.Description) == norm_ren for d in hw)
    return False, (has_nv and has_igpu)

hdc = hglrc = None
is_nvidia = is_hw_igpu = False
ven = ""

with R.test("opengl.context") as t:
    ogl = ctypes.windll.opengl32
    ogl.wglCreateContext.restype = ctypes.c_void_p
    ogl.wglCreateContext.argtypes = [W.HDC]
    ogl.wglMakeCurrent.argtypes = [W.HDC, ctypes.c_void_p]
    ogl.wglGetProcAddress.restype = ctypes.c_void_p
    ogl.wglGetProcAddress.argtypes = [ctypes.c_char_p]
    ogl.glGetString.restype = ctypes.c_char_p
    ogl.glGetString.argtypes = [ctypes.c_uint]
    g32.ChoosePixelFormat.argtypes = [W.HDC, ctypes.c_void_p]
    g32.SetPixelFormat.argtypes = [W.HDC, ctypes.c_int, ctypes.c_void_p]
    hinst = k32.GetModuleHandleW(None)
    wc = WNDCLASS(); wc.style = 0x20; wc.lpfnWndProc = wndproc; wc.hInstance = hinst; wc.lpszClassName = "capsweep_gl"
    atom = u32.RegisterClassW(ctypes.byref(wc))
    t.ev["RegisterClassW"] = atom
    hwnd = u32.CreateWindowExW(0, "capsweep_gl", "capsweep", 0x00CF0000, 0, 0, 64, 64, None, None, hinst, None)
    t.ev["CreateWindowExW"] = bool(hwnd)
    if not hwnd:
        raise RuntimeError("CreateWindowExW failed, GetLastError=%d" % k32.GetLastError())
    hdc = u32.GetDC(hwnd)
    pfd = PFD(); pfd.nSize = ctypes.sizeof(PFD); pfd.nVersion = 1
    pfd.dwFlags = 0x4 | 0x20 | 0x1  # DRAW_TO_WINDOW | SUPPORT_OPENGL | DOUBLEBUFFER
    pfd.cColorBits = 32; pfd.cDepthBits = 24; pfd.cStencilBits = 8
    pf = g32.ChoosePixelFormat(hdc, ctypes.byref(pfd))
    t.ev["ChoosePixelFormat"] = pf
    if not pf:
        raise RuntimeError("ChoosePixelFormat failed, GetLastError=%d" % k32.GetLastError())
    if not g32.SetPixelFormat(hdc, pf, ctypes.byref(pfd)):
        raise RuntimeError("SetPixelFormat failed, GetLastError=%d" % k32.GetLastError())
    hglrc = ogl.wglCreateContext(hdc)
    if not hglrc:
        raise RuntimeError("wglCreateContext failed, GetLastError=%d" % k32.GetLastError())
    if not ogl.wglMakeCurrent(hdc, hglrc):
        raise RuntimeError("wglMakeCurrent failed, GetLastError=%d" % k32.GetLastError())
    for name, e in (("GL_VENDOR", 0x1F00), ("GL_RENDERER", 0x1F01), ("GL_VERSION", 0x1F02),
                    ("GL_SHADING_LANGUAGE_VERSION", 0x8B8C)):
        s = ogl.glGetString(e)
        t.ev[name] = s.decode(errors="replace") if s else None
    ven = (t.ev.get("GL_VENDOR") or "")
    ren = (t.ev.get("GL_RENDERER") or "")
    try:
        adapters = dxgi_adapters()
    except Exception:
        adapters = None
    is_nvidia, is_hw_igpu = classify_opengl_vendor(ven, ren, adapters)
    if not is_nvidia:
        if is_hw_igpu:
            t.nt("hybrid GPU routed opengl32.dll to primary iGPU (%s / %s)" % (ven, ren))
        else:
            t.fail("context created but GL_VENDOR is %r (not the NVIDIA ICD)" % ven)
    else:
        t.ok("%s / %s" % (t.ev["GL_VERSION"], ren))

if hglrc and not is_nvidia:
    for follow_cid in ("opengl.core_profile_context", "opengl.fbo_smoke"):
        with R.test(follow_cid) as t:
            if is_hw_igpu:
                t.nt("skipped because opengl32.dll routed to hybrid iGPU (%s)" % ven)
            else:
                t.fail("skipped because opengl32.dll routed to non-NVIDIA vendor (%s)" % ven)
    ogl.wglMakeCurrent(None, None)

if hglrc and is_nvidia:
    def proc(name, restype, *argtypes):
        p = ogl.wglGetProcAddress(name)
        if not p:
            raise RuntimeError("wglGetProcAddress(%s) returned NULL" % name.decode())
        return ctypes.WINFUNCTYPE(restype, *argtypes)(p)

    core = None
    with R.test("opengl.core_profile_context") as t:
        cca = proc(b"wglCreateContextAttribsARB", ctypes.c_void_p, W.HDC, ctypes.c_void_p, ctypes.POINTER(ctypes.c_int))
        tried = {}
        for major, minor in ((4, 6), (4, 5), (4, 3), (3, 3)):
            attrs = (ctypes.c_int * 7)(0x2091, major, 0x2092, minor, 0x9126, 0x1, 0)
            h = cca(hdc, None, attrs)
            tried["%d.%d" % (major, minor)] = bool(h)
            if h:
                core = h
                ogl.wglMakeCurrent(hdc, core)
                s = ogl.glGetString(0x1F02)
                t.ev["core_version_requested"] = "%d.%d" % (major, minor)
                t.ev["GL_VERSION"] = s.decode(errors="replace") if s else None
                s = ogl.glGetString(0x1F01)
                t.ev["GL_RENDERER"] = s.decode(errors="replace") if s else None
                n = ctypes.c_int(0)
                ogl.glGetIntegerv(0x821D, ctypes.byref(n))
                t.ev["GL_NUM_EXTENSIONS"] = n.value
                mj, mn = ctypes.c_int(0), ctypes.c_int(0)
                ogl.glGetIntegerv(0x821B, ctypes.byref(mj)); ogl.glGetIntegerv(0x821C, ctypes.byref(mn))
                t.ev["GL_MAJOR_VERSION"], t.ev["GL_MINOR_VERSION"] = mj.value, mn.value
                break
        t.ev["attempts"] = tried
        if not core:
            t.fail("wglCreateContextAttribsARB failed for 4.6/4.5/4.3/3.3 core")

    with R.test("opengl.fbo_smoke") as t:
        ui = ctypes.c_uint
        gen_fb = proc(b"glGenFramebuffers", None, ctypes.c_int, ctypes.POINTER(ui))
        bind_fb = proc(b"glBindFramebuffer", None, ui, ui)
        gen_rb = proc(b"glGenRenderbuffers", None, ctypes.c_int, ctypes.POINTER(ui))
        bind_rb = proc(b"glBindRenderbuffer", None, ui, ui)
        rb_storage = proc(b"glRenderbufferStorage", None, ui, ui, ctypes.c_int, ctypes.c_int)
        fb_rb = proc(b"glFramebufferRenderbuffer", None, ui, ui, ui, ui)
        check = proc(b"glCheckFramebufferStatus", ui, ui)
        fb, rb = ui(0), ui(0)
        gen_fb(1, ctypes.byref(fb)); bind_fb(0x8D40, fb)
        gen_rb(1, ctypes.byref(rb)); bind_rb(0x8D41, rb)
        rb_storage(0x8D41, 0x8058, 64, 64)  # GL_RGBA8
        fb_rb(0x8D40, 0x8CE0, 0x8D41, rb)
        st = check(0x8D40)
        t.ev["framebuffer_status"] = hx(st, 16)
        if st != 0x8CD5:
            raise RuntimeError("framebuffer incomplete %s" % hx(st, 16))
        ogl.glClearColor.argtypes = [ctypes.c_float] * 4
        ogl.glViewport(0, 0, 64, 64)
        ogl.glClearColor(0.25, 0.5, 0.75, 1.0)
        ogl.glClear(0x4000)
        ogl.glFinish()
        px = (ctypes.c_ubyte * 4)()
        ogl.glReadPixels(10, 10, 1, 1, 0x1908, 0x1401, px)
        t.ev["pixel_rgba"] = list(px)
        t.ev["expected_rgba"] = [64, 128, 191, 255]
        t.ev["glGetError"] = hx(ogl.glGetError(), 16)
        if any(abs(a - b) > 1 for a, b in zip(px, (64, 128, 191, 255), strict=True)):
            t.fail("readback %s differs from the clear colour" % list(px))
        else:
            t.ok("offscreen RGBA8 FBO clear + glReadPixels returned the clear colour")
    ogl.wglMakeCurrent(None, None)

R.done()
