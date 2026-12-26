# usage: gr_state.py [count [interval_s]]   reads IOCTL_NV_ADMIN_GR_STATE (read-only, no lock): counters of the graphics stall vector (issue #277, Trial\GrException) and the cause of a fatal GSP-RM; words named at State::report in kernel-wddm/src/dxgk/gr_exc.rs
import ctypes, sys, struct, time
from ctypes import wintypes as w
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.CreateFileW.restype = w.HANDLE
k.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, ctypes.c_void_p, w.DWORD, w.DWORD, w.HANDLE]
k.DeviceIoControl.argtypes = [w.HANDLE, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD), ctypes.c_void_p]
h = k.CreateFileW(r'\\.\NvAdminDevice', 0xC0000000, 3, None, 3, 0, None)
if h in (None, ctypes.c_void_p(-1).value): sys.exit('open error %d' % ctypes.get_last_error())
NAMES = ('version mode flags start route_before route_after interrupts methods methods_other exceptions unknown empty '
         'holds rearms bursts last_intr last_exception last_method last_data last_unknown '
         'fatal fatal_fn0 fatal_fn1 fatal_fn2 fatal_seq timeouts '
         'scans scan_us scan_gpcs_tpcs scan_sms_err scan_first scan_error scan_error2 scan_pc '
         + ' '.join('other%d_method other%d_data' % (i, i) for i in range(8))).split()
HEX = {'scan_gpcs_tpcs', 'scan_sms_err', 'scan_first', 'scan_error', 'scan_error2', 'scan_pc', *('other%d_%s' % (i, s) for i in range(8) for s in ('method', 'data')), 'flags', 'route_before', 'route_after', 'last_intr', 'last_exception', 'last_method', 'last_data', 'last_unknown', 'fatal_fn0', 'fatal_fn1', 'fatal_fn2'}
START = ('not tried', 'routed', 'refused', 'no route', 'stopping')
FATAL = ('no', 'firmware event', 'three requests unanswered')
N = len(NAMES)
count = int(sys.argv[1]) if len(sys.argv) > 1 else 1
interval = float(sys.argv[2]) if len(sys.argv) > 2 else 1.0
for i in range(count):
    buf = ctypes.create_string_buffer(N * 4)
    ret = w.DWORD(0)
    if not k.DeviceIoControl(h, 0x08DE00FC, buf, N * 4, buf, N * 4, ctypes.byref(ret), None):
        sys.exit('ioctl error %d' % ctypes.get_last_error())
    words = struct.unpack('<%dI' % N, buf.raw)
    def show(name, v):
        if name == 'start': return START[v] if v < len(START) else str(v)
        if name == 'fatal': return FATAL[v] if v < len(FATAL) else str(v)
        if name == 'flags': return '%x(%s)' % (v, ','.join(n for b, n in enumerate(('live', 'held', 'stopping', 'armed')) if v >> b & 1) or '-')
        return '%08x' % v if name in HEX else str(v)
    print(time.strftime('%H:%M:%S'), ' '.join('%s=%s' % (n, show(n, v).replace(' ', '_')) for n, v in zip(NAMES, words)), flush=True)
    if i + 1 < count: time.sleep(interval)
k.CloseHandle(h)
