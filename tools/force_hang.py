# usage: force_hang.py <node>   arms IOCTL_NV_ADMIN_FORCE_HANG (needs Trial\Hang = 1 at device start); see docs/GPU_BRINGUP_GUIDE.md section 4
import ctypes, sys, struct
from ctypes import wintypes as w
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.CreateFileW.restype = w.HANDLE
k.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, ctypes.c_void_p, w.DWORD, w.DWORD, w.HANDLE]
k.DeviceIoControl.argtypes = [w.HANDLE, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD), ctypes.c_void_p]
h = k.CreateFileW(r'\\.\NvAdminDevice', 0xC0000000, 3, None, 3, 0, None)
if h in (None, ctypes.c_void_p(-1).value): sys.exit('open error %d' % ctypes.get_last_error())
buf = ctypes.create_string_buffer(struct.pack('<I', int(sys.argv[1], 0)), 16)
ret = w.DWORD(0)
ok = k.DeviceIoControl(h, 0x08DE00E4, buf, 16, buf, 16, ctypes.byref(ret), None)
e = ctypes.get_last_error(); k.CloseHandle(h)
print('ARMED node', sys.argv[1]) if ok else sys.exit('ioctl error %d' % e)
