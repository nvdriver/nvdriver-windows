//! Fixed 4 KiB NonPaged kernel-mode ring/linear diagnostic log readable via
//! `\\.\NvAdminDevice` (`IOCTL_NV_ADMIN_READ_KLOG = 0x08DE_00F0`).
//!
//! Zero heap allocation, zero SIMD, minimal stack frame — lets live bring-up inspect
//! every `DriverEntry` / `StartDevice` / `QueryAdapterInfo` / `QueryChildRelations` /
//! `GetNodeMetadata` / `StopDevice` event directly from user mode without requiring KDNET.

use crate::sync::SpinLock;

pub const IOCTL_NV_ADMIN_READ_KLOG: u32 = 0x08DE_00F0;
pub const IOCTL_NV_ADMIN_CLEAR_KLOG: u32 = 0x08DE_00F4;

const KLOG_CAP: usize = 16384;

struct KlogBuf {
    head: usize,
    total: usize,
    data: [u8; KLOG_CAP],
}

static KLOG_LOCK: SpinLock = SpinLock::uninit();
static mut KLOG: KlogBuf = KlogBuf {
    head: 0,
    total: 0,
    data: [0; KLOG_CAP],
};

/// Initializes the global kernel diagnostic log spinlock and clears the ring buffer.
///
/// # Safety
///
/// Must be called once during single-threaded driver initialization (`DriverEntry`)
/// before any concurrent `klog` reads, writes, or flushes.
pub unsafe fn init() {
    unsafe { KLOG_LOCK.init() };
    clear();
}

/// Resets the kernel diagnostic log buffer so targeted live traces start clean.
#[inline(never)]
pub fn clear() {
    let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
    unsafe {
        KLOG.head = 0;
        KLOG.total = 0;
    }
}

fn push_bytes_locked(buf: &mut KlogBuf, s: &[u8]) {
    for &b in s {
        buf.data[buf.head] = b;
        buf.head = (buf.head + 1) % KLOG_CAP;
        buf.total = buf.total.saturating_add(1);
    }
}

fn push_hex_u64_locked(buf: &mut KlogBuf, val: u64, digits: usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut tmp = [0u8; 18];
    tmp[0] = b'0';
    tmp[1] = b'x';
    let d = digits.clamp(1, 16);
    for i in 0..d {
        let shift = (d - 1 - i) * 4;
        tmp[2 + i] = HEX[((val >> shift) & 0xf) as usize];
    }
    push_bytes_locked(buf, &tmp[..2 + d]);
}

/// Appends one tagged event line: `<tag> a=0x... b=0x... c=0x... d=0x...\n`.
#[inline(never)]
pub fn record(tag: &[u8], a: u64, b: u64, c: u64, d: u64) {
    let ms =
        (unsafe { crate::nt::KeQueryPerformanceCounter(core::ptr::null_mut()) } as u64) / 10_000;
    let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(KLOG) };
    push_hex_u64_locked(buf, ms, 8);
    push_bytes_locked(buf, b" ");
    push_bytes_locked(buf, tag);
    push_bytes_locked(buf, b" a=");
    push_hex_u64_locked(buf, a, 8);
    push_bytes_locked(buf, b" b=");
    push_hex_u64_locked(buf, b, 8);
    push_bytes_locked(buf, b" c=");
    push_hex_u64_locked(buf, c, 8);
    push_bytes_locked(buf, b" d=");
    push_hex_u64_locked(buf, d, 8);
    push_bytes_locked(buf, b"\n");
}

/// Appends a 64-bit pair line: `<tag> x=0x................ y=0x................\n`.
#[inline(never)]
pub fn record_u64x2(tag: &[u8], x: u64, y: u64) {
    let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(KLOG) };
    push_bytes_locked(buf, tag);
    push_bytes_locked(buf, b" x=");
    push_hex_u64_locked(buf, x, 16);
    push_bytes_locked(buf, b" y=");
    push_hex_u64_locked(buf, y, 16);
    push_bytes_locked(buf, b"\n");
}

/// Appends a tagged printable ASCII string line: `<tag> <text>\n`.
#[inline(never)]
pub fn record_str(tag: &[u8], text: &[u8]) {
    let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(KLOG) };
    push_bytes_locked(buf, tag);
    push_bytes_locked(buf, b" ");
    let mut len = 0usize;
    while len < text.len() && len < 160 && text[len] != 0 {
        len += 1;
    }
    push_bytes_locked(buf, &text[..len]);
    push_bytes_locked(buf, b"\n");
}

/// Copies the most recent kernel log bytes (oldest-to-newest) into `out`, returning bytes written.
#[inline(never)]
pub fn read_into(out: &mut [u8]) -> usize {
    let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
    let buf = unsafe { &*core::ptr::addr_of!(KLOG) };
    let used = buf.total.min(KLOG_CAP);
    let n = used.min(out.len());
    if n == 0 {
        return 0;
    }
    let start = if buf.total <= KLOG_CAP {
        used - n
    } else {
        (buf.head + KLOG_CAP - n) % KLOG_CAP
    };
    let first = (KLOG_CAP - start).min(n);
    out[..first].copy_from_slice(&buf.data[start..start + first]);
    if first < n {
        out[first..n].copy_from_slice(&buf.data[..n - first]);
    }
    n
}

/// Converts a NUL-terminated ASCII byte string into a UTF-16LE array at compile time.
pub const fn ascii_utf16<const N: usize>(s: &[u8; N]) -> [u16; N] {
    let mut out = [0u16; N];
    let mut i = 0;
    while i < N {
        out[i] = s[i] as u16;
        i += 1;
    }
    out
}

/// Writes `len` bytes at `data` to the NUL-terminated UTF-16 NT path `path`, overwriting any
/// existing file. Returns the NTSTATUS of the create (or write) step; must be called at
/// PASSIVE_LEVEL and is a no-op (returning `-1`) at or above DISPATCH_LEVEL.
///
/// # Safety
///
/// `data` must be valid for reads of `len` bytes for the whole call, and `path` must hold a
/// NUL-terminated NT path.
#[inline(never)]
pub unsafe fn write_blob_to_file(path: &[u16], data: *const u8, len: usize) -> i32 {
    use crate::nt::{
        Handle, IoStatusBlock, ObjectAttributes, RtlInitUnicodeString, UnicodeString, ZwClose,
        ZwCreateFile, ZwWriteFile, FILE_ATTRIBUTE_NORMAL, FILE_NON_DIRECTORY_FILE,
        FILE_OVERWRITE_IF, FILE_SHARE_READ, FILE_SYNCHRONOUS_IO_NONALERT, GENERIC_WRITE,
        OBJ_CASE_INSENSITIVE, OBJ_KERNEL_HANDLE,
    };

    if crate::sync::SpinLock::at_or_above_dpc() || data.is_null() || path.last() != Some(&0) {
        return -1;
    }

    let mut ustr = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut ustr, path.as_ptr()) };
    let mut oa = ObjectAttributes {
        length: core::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: core::ptr::null_mut(),
        object_name: &mut ustr,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE,
        security_descriptor: core::ptr::null_mut(),
        security_quality_of_service: core::ptr::null_mut(),
    };
    let mut handle: Handle = core::ptr::null_mut();
    let mut iosb = IoStatusBlock::default();
    let st = unsafe {
        ZwCreateFile(
            &mut handle,
            GENERIC_WRITE,
            &mut oa,
            &mut iosb,
            core::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ,
            FILE_OVERWRITE_IF,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE,
            core::ptr::null_mut(),
            0,
        )
    };
    if st < 0 || handle.is_null() {
        return st;
    }
    let mut wst = 0;
    if len > 0 {
        let offset: i64 = 0;
        wst = unsafe {
            ZwWriteFile(
                handle,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                &mut iosb,
                data as *mut core::ffi::c_void,
                u32::try_from(len).unwrap_or(u32::MAX),
                &offset,
                core::ptr::null(),
            )
        };
    }
    unsafe { ZwClose(handle) };
    wst
}

/// Flushes the current kernel log to `\SystemRoot\Temp\nvwin_klog.txt` (must be called at PASSIVE_LEVEL).
///
/// # Safety
///
/// Must be called after [`init`] at `PASSIVE_LEVEL` with special kernel APCs
/// enabled (not inside a guarded/critical region) and no spinlocks held
/// (`ZwCreateFile`/`ZwWriteFile` require synchronous kernel file I/O).
#[inline(never)]
pub unsafe fn flush_to_file() {
    const PATH_UTF16: [u16; 32] = ascii_utf16(b"\\SystemRoot\\Temp\\nvwin_klog.txt\0");
    unsafe { flush_to(&PATH_UTF16, false) };
}

/// Flushes the current kernel log to `\SystemRoot\Temp\nvwin_klog_tdr.txt`
/// (PASSIVE_LEVEL). The start of the next boot rewrites `nvwin_klog.txt`;
/// this file keeps what the log held when a timeout was being handled.
///
/// # Safety
///
/// Must be called after [`init`] at `PASSIVE_LEVEL` with special kernel APCs
/// enabled (not inside a guarded/critical region) and no spinlocks held.
#[inline(never)]
pub unsafe fn flush_to_tdr_file() {
    const PATH_UTF16: [u16; 36] = ascii_utf16(b"\\SystemRoot\\Temp\\nvwin_klog_tdr.txt\0");
    unsafe { flush_to(&PATH_UTF16, true) };
}

#[inline(never)]
unsafe fn flush_to(path: &[u16], durable: bool) {
    use crate::nt::{
        Handle, IoStatusBlock, ObjectAttributes, RtlInitUnicodeString, UnicodeString, ZwClose,
        ZwCreateFile, ZwFlushBuffersFile, ZwWriteFile, FILE_ATTRIBUTE_NORMAL,
        FILE_NON_DIRECTORY_FILE, FILE_OVERWRITE_IF, FILE_SHARE_READ, FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_WRITE_THROUGH, GENERIC_WRITE, OBJ_CASE_INSENSITIVE, OBJ_KERNEL_HANDLE,
    };

    // ZwCreateFile and ZwWriteFile are PASSIVE_LEVEL routines; at
    // APC_LEVEL the completion of the synchronous write cannot be
    // delivered.
    if crate::sync::SpinLock::current_irql() != crate::nt::PASSIVE_LEVEL || path.last() != Some(&0)
    {
        return;
    }

    let mut ustr = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut ustr, path.as_ptr()) };
    let mut oa = ObjectAttributes {
        length: core::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: core::ptr::null_mut(),
        object_name: &mut ustr,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE,
        security_descriptor: core::ptr::null_mut(),
        security_quality_of_service: core::ptr::null_mut(),
    };
    // A bugcheck right after the call loses a cached write: the file keeps
    // its length and reads back as zeros.
    let through = if durable { FILE_WRITE_THROUGH } else { 0 };
    let mut handle: Handle = core::ptr::null_mut();
    let mut iosb = IoStatusBlock::default();
    let st = unsafe {
        ZwCreateFile(
            &mut handle,
            GENERIC_WRITE,
            &mut oa,
            &mut iosb,
            core::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ,
            FILE_OVERWRITE_IF,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE | through,
            core::ptr::null_mut(),
            0,
        )
    };
    if st < 0 || handle.is_null() {
        return;
    }

    let (ptr, len) = {
        let _g = unsafe { KLOG_LOCK.lock_raise_to_dpc() };
        let buf = unsafe { &*core::ptr::addr_of!(KLOG) };
        (buf.data.as_ptr(), buf.total.min(KLOG_CAP))
    };
    if len > 0 {
        let offset: i64 = 0;
        let _ = unsafe {
            ZwWriteFile(
                handle,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                &mut iosb,
                ptr as *mut core::ffi::c_void,
                len as u32,
                &offset,
                core::ptr::null(),
            )
        };
    }
    if durable {
        let _ = unsafe { ZwFlushBuffersFile(handle, &mut iosb) };
    }
    unsafe { ZwClose(handle) };
}
