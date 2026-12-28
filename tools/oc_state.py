# usage: oc_state.py [count [interval_s]]   reads IOCTL_NV_ADMIN_OC_STATE (read-only): the safety watchdog of docs/OVERCLOCK_DESIGN.md 4.1.1; words named in kernel-wddm/src/dxgk/oc.rs
import ctypes, sys, struct, time
from ctypes import wintypes as w
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.CreateFileW.restype = w.HANDLE
k.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, ctypes.c_void_p, w.DWORD, w.DWORD, w.HANDLE]
k.DeviceIoControl.argtypes = [w.HANDLE, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD), ctypes.c_void_p]
h = k.CreateFileW(r'\\.\NvAdminDevice', 0xC0000000, 3, None, 3, 0, None)
if h in (None, ctypes.c_void_p(-1).value): sys.exit('open error %d' % ctypes.get_last_error())
NAMES = ('version state armed back_off_mc stop_mc gpu_mc hotspot_mc memory_mc source reason back_offs stops '
         'last_action deepest_step blocked refused ticks missed power_default_mw flags poll_max_us').split()
count = int(sys.argv[1]) if len(sys.argv) > 1 else 1
interval = float(sys.argv[2]) if len(sys.argv) > 2 else 1.0
for i in range(count):
    buf = ctypes.create_string_buffer(84)
    ret = w.DWORD(0)
    if not k.DeviceIoControl(h, 0x08DE00F8, buf, 84, buf, 84, ctypes.byref(ret), None):
        sys.exit('ioctl error %d' % ctypes.get_last_error())
    words = struct.unpack('<21I', buf.raw)
    def show(name, v):
        if name.endswith('_mc') and name[0] in 'ghm': return 'none' if v == 0x80000000 else '%.2f' % (struct.unpack('<i', struct.pack('<I', v))[0] / 1000)
        if name == 'last_action': return '%d/%d' % (v & 0xff, v >> 8)
        return str(v)
    print(time.strftime('%H:%M:%S'), ' '.join('%s=%s' % (n, show(n, v)) for n, v in zip(NAMES, words, strict=True)), flush=True)
    if i + 1 < count: time.sleep(interval)
k.CloseHandle(h)
