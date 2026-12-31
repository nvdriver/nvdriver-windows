//! `\Device\NvAdminDevice` / `\DosDevices\NvAdminDevice` control device and
//! `DriverObject->MajorFunction` hook-and-chain IRP dispatcher.
//!
//! REA `[A]`: `621.47` `nvlddmkm.sys` (`0x1461f05bd..0x1461f0a15`, `0x141996c70`, `0x141997ed0`):
//! - Creates `\Device\NvAdminDevice` (`DeviceType = 0x90DE`) and `\DosDevices\NvAdminDevice`.
//! - Saves `dxgkrnl`'s 28 `MajorFunction` pointers after `DxgkInitialize` and installs a
//!   multiplexer that inspects `DeviceObject->DeviceType` (`+0x48`):
//!   - `0x90DE` -> handles `IRP_MJ_CREATE`, `IRP_MJ_CLOSE`, and `IRP_MJ_DEVICE_CONTROL(0x08DE0008)`.
//!   - All other devices -> chains directly to `dxgkrnl`'s saved `MajorFunction[mj]`.

use crate::dxgk::WddmAdapterContext;
use crate::klog::{self, IOCTL_NV_ADMIN_CLEAR_KLOG, IOCTL_NV_ADMIN_READ_KLOG};
use crate::nt::{
    copy_from_user, copy_to_user, DeviceObject, DriverDispatchFn, DriverObject, ExAllocatePool2,
    ExFreePoolWithTag, IoCreateDevice, IoCreateSymbolicLink, IoDeleteDevice, IoDeleteSymbolicLink,
    IofCompleteRequest, Irp, NtStatusRaw, RtlInitUnicodeString, UnicodeString,
    DO_DEVICE_INITIALIZING, IO_NO_INCREMENT, IRP_MJ_CLOSE, IRP_MJ_COUNT, IRP_MJ_CREATE,
    IRP_MJ_DEVICE_CONTROL, NVWIN_POOL_TAG, POOL_FLAG_NON_PAGED,
};
use crate::process_exit;
use crate::sync::SpinLock;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use nv_win_abi::wddm::{
    esc_id, NvAdminIoctlHeader, NvlEscapeHeader, IOCTL_NV_ADMIN_ENUM_ADAPTERS,
    IOCTL_NV_ADMIN_ESCAPE, NVL_ESC_HEADER_BYTES, NVL_ESC_STATUS_SUCCESS,
};
use nv_win_abi::{NtStatus, NvStatus, RmControl, Wire};
use nv_win_core::rmapi::{rm_class, RmServer};

/// Verified `DeviceType` passed to `IoCreateDeviceSecure` in `nvlddmkm.sys` (`0x141996a55`).
pub const NV_ADMIN_DEVICE_TYPE: u32 = 0x90DE;
pub const FILE_DEVICE_SECURE_OPEN: u32 = 0x0000_0100;

static ADMIN_DEVICE_OBJ: AtomicPtr<DeviceObject> = AtomicPtr::new(core::ptr::null_mut());
static ADMIN_RM_SERVER: AtomicPtr<RmServer> = AtomicPtr::new(core::ptr::null_mut());
static ADMIN_DRIVER_OBJ: AtomicPtr<DriverObject> = AtomicPtr::new(core::ptr::null_mut());
static ADMIN_USE_FALLBACK_NAME: AtomicBool = AtomicBool::new(false);
static ACTIVE_ADAPTER_CTX: AtomicPtr<WddmAdapterContext> = AtomicPtr::new(core::ptr::null_mut());
static ADMIN_LOCK: SpinLock = SpinLock::uninit();

/// Diagnostic of build 2526: read-only inspection of BAR0 registers and of
/// video memory through the BAR0 window. Refused unless the experimenter
/// created `Trial\Peek` = 1 before the device started.
pub const IOCTL_NV_ADMIN_PEEK: u32 = 0x08DE_00E0;
pub static PEEK_TRIAL: AtomicU32 = AtomicU32::new(0);
/// Request: `{ u32 kind, u32 words, u64 address }`. Kind 0 reads 32-bit
/// BAR0 registers at offset `address`, kind 1 reads video memory at
/// `address`. The reply is `words` 32-bit values.
const PEEK_REQUEST_BYTES: usize = 16;
const PEEK_MAX_WORDS: usize = 1024;

/// Fault injection for the timeout reset (hardening stage 1). Refused
/// unless the experimenter created `Trial\Hang` = 1 before the device
/// started. Request: `{ u32 node }`, a scheduler node other than the
/// paging node. The next submission of a channel of that node is written
/// to its GPFIFO but its doorbell is withheld, and so is every later one
/// of that channel: the fence never completes and Dxgkrnl's timeout
/// detection runs `DxgkDdiResetEngine` and `DxgkDdiResetFromTimeout`.
pub const IOCTL_NV_ADMIN_FORCE_HANG: u32 = 0x08DE_00E4;

/// Fault injection for accepted work that cannot be dispatched. Refused
/// unless `Trial\Hang` = 1 at device start. Request: `{ u32 pid }`. The
/// next `DxgkDdiSetRootPageTable` of a context of that process is dropped
/// (`hw_exec::trial_drop_root`), once.
pub const IOCTL_NV_ADMIN_FORCE_NO_ROOT: u32 = 0x08DE_00EC;

/// Read-only report of the channel slots in use and of the address spaces
/// that hold them (`HwExecManager::slot_report`): which process holds how
/// many channels, and how many slots are left. No input.
pub const IOCTL_NV_ADMIN_CHANNELS: u32 = 0x08DE_00E8;

/// Read-only state of the safety watchdog (`docs/OVERCLOCK_DESIGN.md` 4.1): no input,
/// the reply is `dxgk::oc::STATE_WORDS` 32-bit words (state, thresholds, temperatures,
/// reason and counters; the words are named in `dxgk/oc.rs`). It changes nothing, so any
/// caller that can open the control device may read it. (`0x08DE_00F0` and `0x08DE_00F4`
/// are the kernel log's, `klog.rs`.)
pub const IOCTL_NV_ADMIN_OC_STATE: u32 = 0x08DE_00F8;

/// Experiment switch and diagnostic counters. Request: empty, or
/// `{ u32 mask }` or `{ u32 mask, u32 interrupt_mode }` to replace the
/// experiment mask (and the completion mode), which is refused unless
/// the experimenter created `Trial\Exp` before the device started, and
/// refused with `STATUS_ACCESS_DENIED` for a caller without administrator
/// rights: the mask holds the bit that arms the safety watchdog, and an
/// unelevated process must not be able to clear it. Anyone may read. Reply:
/// `{ u32 mask, u32 admitted, u32 counters[16], { u32 site, u32 count }[32],
/// u32 interrupt_mode, u32 interrupt_counters[intr::COUNTERS] }`
/// (`hw_exec::TRIAL_COUNT`, `hw_exec::FLUSH_SITE_*`, `dxgk::intr`).
pub const IOCTL_NV_ADMIN_TRIAL: u32 = 0x08DE_00DC;
const TRIAL_REPLY_BYTES: usize = 4
    * (2 + crate::hw_exec::TRIAL_COUNTERS
        + 2 * crate::hw_exec::FLUSH_SITES
        + 1
        + crate::dxgk::intr::COUNTERS);

/// The words a trial request may replace.
struct TrialWords<'a> {
    admitted: &'a AtomicU32,
    mask: &'a AtomicU32,
    mode: &'a AtomicU32,
    /// The caller may replace the mask and the mode.
    administrator: bool,
}

fn handle_trial(buf: &mut [u8], in_len: usize) -> Result<usize, NtStatus> {
    trial_exchange(
        buf,
        in_len,
        &TrialWords {
            admitted: &crate::hw_exec::EXP_ADMITTED,
            mask: &crate::hw_exec::EXP,
            mode: &crate::dxgk::intr::MODE,
            // Asked only for a request that carries a mask; a report needs no rights.
            // PASSIVE_LEVEL in the requesting thread (see `refuse_unelevated_set`).
            administrator: in_len >= 4 && crate::nt::caller_is_administrator(),
        },
    )
}

fn trial_exchange(buf: &mut [u8], in_len: usize, live: &TrialWords) -> Result<usize, NtStatus> {
    use crate::hw_exec as hw;
    // Before anything is stored: a request whose reply does not fit is
    // refused with the mask and the completion mode as they were.
    if buf.len() < TRIAL_REPLY_BYTES {
        return Err(NtStatus::BUFFER_TOO_SMALL);
    }
    if let Some(mask) = buf
        .get(..in_len)
        .and_then(|b| b.first_chunk::<4>())
        .map(|w| u32::from_le_bytes(*w))
    {
        if live.admitted.load(Ordering::Relaxed) != 1 {
            return Err(NtStatus::INVALID_DEVICE_REQUEST);
        }
        if !live.administrator {
            klog::record(b"TrialDeny", u64::from(mask), 0, 0, 0);
            return Err(NtStatus::ACCESS_DENIED);
        }
        live.mask.store(mask, Ordering::Release);
        klog::record(b"TrialExp", u64::from(mask), 1, 0, 0xa);
        // Optional second word: completion by interrupt on or off.
        if let Some(mode) = buf
            .get(4..in_len)
            .and_then(|b| b.first_chunk::<4>())
            .map(|w| u32::from_le_bytes(*w))
        {
            live.mode.store(mode, Ordering::Release);
            klog::record(b"TrialIntr", u64::from(mode), 1, 0, 0xa);
        }
    }
    let sites = hw::FLUSH_SITE_KEY
        .iter()
        .zip(hw::FLUSH_SITE_COUNT.iter())
        .flat_map(|(k, n)| [k, n]);
    let words = [live.mask, live.admitted]
        .into_iter()
        .chain(hw::TRIAL_COUNT.iter())
        .chain(sites)
        .chain([live.mode])
        .chain(crate::dxgk::intr::COUNT.iter());
    for (dst, word) in buf.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dst = word.load(Ordering::Relaxed).to_le_bytes();
    }
    Ok(TRIAL_REPLY_BYTES)
}

/// # Safety
/// PASSIVE_LEVEL, with `out` the METHOD_BUFFERED system buffer.
#[inline(never)]
unsafe fn handle_channels(out: &mut [u8]) -> Result<usize, NtStatus> {
    let Some(adapter) = AdapterUse::enter() else {
        return Err(NtStatus::NO_SUCH_DEVICE);
    };
    // SAFETY: StopDevice waits for the counted use before it frees the
    // context. The channel table changes only under the GSP owner guard.
    let ctx = unsafe { &*adapter.0 };
    let _owner = crate::dxgk::GspLockGuard::acquire(&ctx.gsp_lock);
    let Some(hw) = (unsafe { ctx.hw_exec.as_ref() }) else {
        return Err(NtStatus::NO_SUCH_DEVICE);
    };
    hw.slot_report(out).ok_or(NtStatus::BUFFER_TOO_SMALL)
}

fn handle_oc_state(out: &mut [u8]) -> Result<usize, NtStatus> {
    let Some(adapter) = AdapterUse::enter() else {
        return Err(NtStatus::NO_SUCH_DEVICE);
    };
    // SAFETY: StopDevice waits for the counted use before it frees the context. The
    // report is atomics only.
    let ctx = unsafe { &*adapter.0 };
    ctx.oc.report(out).ok_or(NtStatus::BUFFER_TOO_SMALL)
}

fn handle_force_hang(buf: &[u8], in_len: usize) -> Result<usize, NtStatus> {
    if crate::hw_exec::HANG_TRIAL.load(Ordering::Relaxed) != 1 {
        return Err(NtStatus::INVALID_DEVICE_REQUEST);
    }
    let Some(node) = buf
        .get(..in_len)
        .and_then(|b| b.first_chunk::<4>())
        .map(|w| u32::from_le_bytes(*w))
    else {
        return Err(NtStatus::INVALID_PARAMETER);
    };
    if node >= nv_win_core::wddm_state::SCHEDULER_NODES
        || node == nv_win_core::wddm_state::PAGING_NODE
    {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    crate::hw_exec::HANG_ARMED.store(node + 1, Ordering::Release);
    klog::record(b"TrialHang", u64::from(node), 0, 0, 0xa);
    Ok(0)
}

fn handle_force_no_root(buf: &[u8], in_len: usize) -> Result<usize, NtStatus> {
    if crate::hw_exec::HANG_TRIAL.load(Ordering::Relaxed) != 1 {
        return Err(NtStatus::INVALID_DEVICE_REQUEST);
    }
    let Some(pid) = buf
        .get(..in_len)
        .and_then(|b| b.first_chunk::<4>())
        .map(|w| u32::from_le_bytes(*w))
    else {
        return Err(NtStatus::INVALID_PARAMETER);
    };
    crate::hw_exec::ROOT_DROP_ARMED.store(pid, Ordering::Release);
    klog::record(b"TrialRoot", u64::from(pid), 0, 0, 0xa);
    Ok(0)
}

/// A counted use of the published adapter context by this control device.
/// The count is taken before the pointer is read and both sides use
/// `SeqCst`, so either the user sees the pointer already withdrawn or
/// [`drain_adapter_users`] sees the count: StopDevice withdraws the
/// pointer, waits for the count to reach zero and only then releases what
/// the context owns.
struct AdapterUse(*mut WddmAdapterContext);

static ADAPTER_USERS: AtomicU32 = AtomicU32::new(0);

impl AdapterUse {
    fn enter() -> Option<Self> {
        ADAPTER_USERS.fetch_add(1, Ordering::SeqCst);
        let ctx = ACTIVE_ADAPTER_CTX.load(Ordering::SeqCst);
        if ctx.is_null() {
            ADAPTER_USERS.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(ctx))
    }
}

impl Drop for AdapterUse {
    fn drop(&mut self) {
        ADAPTER_USERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// KMT mappings need the same lifetime as the admin path once the spinlocks drop.
pub(crate) fn complete_readings_escape(ctx: *mut WddmAdapterContext, buf: &mut [u8]) {
    if let Some(adapter) = AdapterUse::enter().filter(|a| a.0 == ctx) {
        unsafe { crate::dxgk::readings::complete(adapter.0, buf) };
    }
}

/// Wait until no request of this control device uses an adapter context.
/// Call after [`clear_active_adapter_ctx`], before unmapping BAR0 or
/// freeing the context. The requests are bounded, so the wait ends.
///
/// # Safety
/// PASSIVE_LEVEL, holding no lock a request of this device takes.
pub unsafe fn drain_adapter_users() {
    // Relative, 1 ms in 100 ns units.
    let interval: i64 = -10_000;
    while ADAPTER_USERS.load(Ordering::SeqCst) != 0 {
        if crate::sync::SpinLock::current_irql() != crate::nt::PASSIVE_LEVEL {
            core::hint::spin_loop();
            continue;
        }
        unsafe { crate::nt::KeDelayExecutionThread(0, 0, &interval) };
    }
}

fn le32(b: &[u8; PEEK_REQUEST_BYTES], at: usize) -> u32 {
    match b.get(at..).and_then(|s| s.first_chunk::<4>()) {
        Some(w) => u32::from_le_bytes(*w),
        None => 0,
    }
}

/// # Safety
/// PASSIVE_LEVEL, with `buf` the METHOD_BUFFERED system buffer.
#[inline(never)]
unsafe fn handle_peek(buf: &mut [u8], in_len: usize) -> Result<usize, NtStatus> {
    use nv_win_core::gpu::MmioAccess;
    if PEEK_TRIAL.load(Ordering::Relaxed) != 1 {
        return Err(NtStatus::INVALID_DEVICE_REQUEST);
    }
    if in_len < PEEK_REQUEST_BYTES {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    let Some(request) = buf.first_chunk::<PEEK_REQUEST_BYTES>().copied() else {
        return Err(NtStatus::INVALID_PARAMETER);
    };
    let kind = le32(&request, 0);
    let words = le32(&request, 4) as usize;
    let address = u64::from(le32(&request, 8)) | (u64::from(le32(&request, 12)) << 32);
    if words == 0 || words > PEEK_MAX_WORDS || words * 4 > buf.len() || address & 3 != 0 {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    // The use is counted before the context is read, and StopDevice waits
    // for it: BAR0 stays mapped and the context allocated until `adapter`
    // is dropped.
    let Some(adapter) = AdapterUse::enter() else {
        return Err(NtStatus::NO_SUCH_DEVICE);
    };
    let ctx_ptr = adapter.0;
    // No reference to the adapter's `bar0_map`: the DDIs borrow that field
    // under locks this request does not hold.
    // SAFETY: the mapping is not changed while the use is counted.
    let mut bar0 = unsafe { crate::pci::RawBar0::of(&raw const (*ctx_ptr).bar0_map) };
    match kind {
        0 => {
            // Plain register reads, bounded by the mapped length of BAR0.
            let end = address.checked_add(words as u64 * 4);
            if end.is_none_or(|end| end > bar0.len() as u64) {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            for (i, out) in buf
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .take(words)
                .enumerate()
            {
                let value = bar0.read32(address as u32 + (i as u32) * 4);
                *out = value.to_le_bytes();
            }
        }
        1 => {
            // The window register is shared with the BAR1 tables; every
            // other user of it holds this mutex.
            let Some(_window) = (unsafe {
                crate::sync::DispatchMutex::acquire_resident(&raw const (*ctx_ptr).bar1_mutex)
            }) else {
                return Err(NtStatus::UNSUCCESSFUL);
            };
            let mut done = 0;
            while done < words {
                let mut chunk = [0u32; 32];
                let n = (words - done).min(chunk.len());
                if nv_win_core::mmu::window::read32s(
                    &mut bar0,
                    address + done as u64 * 4,
                    &mut chunk[..n],
                )
                .is_err()
                {
                    return Err(NtStatus::INVALID_PARAMETER);
                }
                for (value, out) in chunk[..n]
                    .iter()
                    .zip(buf.as_chunks_mut::<4>().0.iter_mut().skip(done).take(n))
                {
                    *out = value.to_le_bytes();
                }
                done += n;
            }
        }
        _ => return Err(NtStatus::INVALID_PARAMETER),
    }
    Ok(words * 4)
}
static SAVED_DXGK_MAJOR: [AtomicUsize; IRP_MJ_COUNT] =
    [const { AtomicUsize::new(0) }; IRP_MJ_COUNT];

/// Publishes the active started `WddmAdapterContext` so `\\.\NvAdminDevice` reports live silicon identity.
pub fn set_active_adapter_ctx(ctx: *mut WddmAdapterContext) {
    process_exit::add_adapter(ctx);
    ACTIVE_ADAPTER_CTX.store(ctx, Ordering::SeqCst);
}

/// Clears the active `WddmAdapterContext` if it matches `ctx` (called during `StopDevice`/`RemoveDevice`).
/// Requests already counted keep using it until [`drain_adapter_users`] returns.
///
/// # Safety
/// If `ctx` is non-null, it must point to a valid, live [`WddmAdapterContext`] that remains
/// allocated until this function returns.
pub unsafe fn clear_active_adapter_ctx(ctx: *mut WddmAdapterContext) {
    unsafe { process_exit::remove_adapter(ctx) };
    let _ = ACTIVE_ADAPTER_CTX.compare_exchange(
        ctx,
        core::ptr::null_mut(),
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

// UTF-16LE "\Device\NvAdminDevice"
const DEV_NAME_UTF16: [u16; 22] = [
    b'\\' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b'\\' as u16,
    b'N' as u16,
    b'v' as u16,
    b'A' as u16,
    b'd' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    0,
];

// UTF-16LE "\DosDevices\NvAdminDevice"
const LINK_NAME_UTF16: [u16; 26] = [
    b'\\' as u16,
    b'D' as u16,
    b'o' as u16,
    b's' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b's' as u16,
    b'\\' as u16,
    b'N' as u16,
    b'v' as u16,
    b'A' as u16,
    b'd' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    0,
];

// Fallback UTF-16LE "\Device\NvAdminDeviceDiag" when another loaded driver holds "\Device\NvAdminDevice"
const FALLBACK_DEV_NAME_UTF16: [u16; 26] = [
    b'\\' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b'\\' as u16,
    b'N' as u16,
    b'v' as u16,
    b'A' as u16,
    b'd' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b'D' as u16,
    b'i' as u16,
    b'a' as u16,
    b'g' as u16,
    0,
];

// Fallback UTF-16LE "\DosDevices\NvAdminDeviceDiag"
const FALLBACK_LINK_NAME_UTF16: [u16; 30] = [
    b'\\' as u16,
    b'D' as u16,
    b'o' as u16,
    b's' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b's' as u16,
    b'\\' as u16,
    b'N' as u16,
    b'v' as u16,
    b'A' as u16,
    b'd' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'D' as u16,
    b'e' as u16,
    b'v' as u16,
    b'i' as u16,
    b'c' as u16,
    b'e' as u16,
    b'D' as u16,
    b'i' as u16,
    b'a' as u16,
    b'g' as u16,
    0,
];

unsafe fn complete_irp(irp: *mut Irp, status: NtStatus, info: usize) -> NtStatusRaw {
    unsafe {
        (*irp).io_status.status = status.raw();
        (*irp).io_status.information = info;
        IofCompleteRequest(irp, IO_NO_INCREMENT);
    }
    status.raw()
}

/// Validates `(h_client, h_object)` ownership and answers `NV2080_CTRL_CMD_GR_GET_INFO`
/// (`0x2080_1201`) over `\Device\NvAdmin` using caller-provided user-copy closures (#278).
#[inline(never)]
pub(crate) unsafe fn admin_gr_get_info(
    ctx_ptr: *mut WddmAdapterContext,
    h_client: u32,
    h_object: u32,
    cnt: usize,
    ptr: u64,
    copy_in: impl FnOnce(u64, &mut [u8]) -> bool,
    copy_out: impl FnOnce(u64, &[u8]) -> bool,
) -> NvStatus {
    let (handle_check, identity) = if !ctx_ptr.is_null() {
        let identity = unsafe { (&raw const (*ctx_ptr).adapter.identity).read() };
        let _state_guard = unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
        let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
        (
            rm_server.check_control_handles(h_client, h_object),
            identity,
        )
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            (Err(NvStatus::INVALID_CLIENT), None)
        } else {
            let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
            let srv = unsafe { &*srv_ptr };
            (srv.check_control_handles(h_client, h_object), None)
        }
    };
    if let Err(st) = handle_check {
        return st;
    }
    if !(1..=64).contains(&cnt) || ptr == 0 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let bytes = cnt * 8;
    let ep = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, bytes, NVWIN_POOL_TAG) };
    if ep.is_null() {
        return NvStatus::INVALID_ARGUMENT;
    }
    let mut st_gr = NvStatus::INVALID_ARGUMENT;
    let eslice = unsafe { core::slice::from_raw_parts_mut(ep.cast::<u8>(), bytes) };
    if copy_in(ptr, eslice) {
        if ctx_ptr.is_null() {
            nv_win_core::rmapi::fill_gr_info_entries(identity, eslice);
        } else {
            let _state_guard =
                unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
            unsafe { &*(&raw const (*ctx_ptr).rm_server) }.fill_gr_info(identity, eslice);
        }
        if copy_out(ptr, eslice) {
            st_gr = NvStatus::OK;
        }
    }
    unsafe { ExFreePoolWithTag(ep, NVWIN_POOL_TAG) };
    st_gr
}

/// Validates `(h_client, h_object)` ownership and answers `NV2080_CTRL_CMD_GPU_GET_ENGINES`
/// (`0x2080_0123`, 16 B) at `PASSIVE_LEVEL`, copying the discovered engine IDs out via
/// `copy_out` outside any spinlock (#297).
#[inline(never)]
pub(crate) unsafe fn admin_gpu_get_engines_v1(
    ctx_ptr: *mut WddmAdapterContext,
    h_client: u32,
    h_object: u32,
    params: &mut [u8],
    copy_out: impl FnOnce(u64, &[u8]) -> bool,
) -> NvStatus {
    use nv_win_core::rmapi::engines::{EngineInventory, CAPACITY};

    if params.len() != EngineInventory::V1_SIZE {
        return NvStatus(0x3a);
    }
    let mut list_bytes = [0u8; CAPACITY * 4];
    let snapshot = if !ctx_ptr.is_null() {
        let _state_guard = unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
        let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
        rm_server
            .check_control_handles(h_client, h_object)
            .and_then(|()| rm_server.engines.write_v1_list_bytes(&mut list_bytes))
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            Err(NvStatus::INVALID_CLIENT)
        } else {
            let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
            let srv = unsafe { &*srv_ptr };
            srv.check_control_handles(h_client, h_object)
                .and_then(|()| srv.engines.write_v1_list_bytes(&mut list_bytes))
        }
    };
    let count = match snapshot {
        Ok(n) => n,
        Err(st) => return st,
    };
    let requested = nv_win_core::le::idx::u32(params, 0) as usize;
    let list_ptr = nv_win_core::le::idx::u64(params, 8);
    if list_ptr != 0 {
        if requested < count {
            return NvStatus::BUFFER_TOO_SMALL;
        }
        if !copy_out(list_ptr, &list_bytes[..count * 4]) {
            return NvStatus::INVALID_ARGUMENT;
        }
    }
    params[0..4].copy_from_slice(&(count as u32).to_le_bytes());
    NvStatus::OK
}

/// Validates `(h_client, h_object)` ownership and translates the 7 pointer-bearing v1
/// `*_GET_CAPS` controls (`0x0080_1102`, `0x0080_1301`, `0x0080_1401`, `0x0080_1701`,
/// `0x0080_1b01`, `0x0080_1c01`, `0x2080_2a01`) into their flat V2 counterparts at
/// `PASSIVE_LEVEL`, copying `capsTbl` out via `copy_out` AFTER dropping every lock (#280).
#[inline(never)]
pub(crate) unsafe fn admin_caps_v1(
    ctx_ptr: *mut WddmAdapterContext,
    h_client: u32,
    h_object: u32,
    cmd: u32,
    params: &[u8],
    copy_out: impl FnOnce(u64, &[u8]) -> bool,
) -> Option<NvStatus> {
    use nv_win_core::gpu::gsp_pointer_controls;
    use nv_win_core::gpu::gsp_rpc::GspAbiVersion;
    use nv_win_core::rmapi::caps_v1;

    caps_v1::execute_caps_v1(
        cmd,
        params,
        |v2_cmd, v2_params| {
            if !ctx_ptr.is_null() {
                let identity = unsafe { (&raw const (*ctx_ptr).adapter.identity).read() };
                let _gsp_guard = crate::dxgk::GspLockGuard::acquire(unsafe {
                    &*(&raw const (*ctx_ptr).gsp_lock)
                });
                let _state_guard =
                    unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
                let gsp_ptr = unsafe { (&raw const (*ctx_ptr).gsp_session).read() };
                let rm_server = unsafe { &mut *(&raw mut (*ctx_ptr).rm_server) };
                if let Err(st) = rm_server.check_control_handles(h_client, h_object) {
                    return st;
                }
                if !gsp_ptr.is_null()
                    && gsp_pointer_controls::forwards_flat(GspAbiVersion::R620, v2_cmd)
                    && !nv_win_core::rmapi::stock_local::keeps_local_for(identity, v2_cmd)
                {
                    let gsp = unsafe { &mut *gsp_ptr };
                    if gsp.ready {
                        let mut bar0 = unsafe {
                            crate::pci::MappedBar0::registers(&raw const (*ctx_ptr).bar0_map)
                        };
                        match gsp.forward_rm_control_live(&mut bar0, v2_cmd, v2_params) {
                            Ok(st) => return st,
                            Err(st) if gsp.refusal().is_some() || st != NvStatus::NOT_SUPPORTED => {
                                return st;
                            }
                            Err(_) => {}
                        }
                    }
                }
                rm_server.dispatch_control_params(identity, h_client, h_object, v2_cmd, v2_params)
            } else {
                let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
                if srv_ptr.is_null() {
                    NvStatus::INVALID_CLIENT
                } else {
                    let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
                    let srv = unsafe { &mut *srv_ptr };
                    if let Err(st) = srv.check_control_handles(h_client, h_object) {
                        return st;
                    }
                    srv.dispatch_control_params(None, h_client, h_object, v2_cmd, v2_params)
                }
            }
        },
        copy_out,
    )
}

/// Validates `(h_client, h_object)` ownership and translates pointer-bearing
/// `NV0073_CTRL_CMD_DP_SET_MSA_PROPERTIES` (`0x0073_136a`, 64 B) into inline
/// `NV0073_CTRL_CMD_DP_SET_MSA_PROPERTIES_V2` (`0x0073_1381`, 80 B) at `PASSIVE_LEVEL`,
/// copying the optional 26-byte debug buffer in before acquiring locks and out after
/// dropping every lock.
#[inline(never)]
pub(crate) unsafe fn admin_set_msa_properties(
    ctx_ptr: *mut WddmAdapterContext,
    h_client: u32,
    h_object: u32,
    params: Option<&[u8]>,
    copy_in: impl FnOnce(u64, &mut [u8]) -> bool,
    copy_out: impl FnOnce(u64, &[u8]) -> bool,
) -> NvStatus {
    use nv_win_core::gpu::gsp_pointer_controls;
    use nv_win_core::gpu::gsp_rpc::GspAbiVersion;

    let handle_check = if !ctx_ptr.is_null() {
        let _state_guard = unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
        let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
        rm_server.check_control_handles(h_client, h_object)
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            Err(NvStatus::INVALID_CLIENT)
        } else {
            let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
            let srv = unsafe { &*srv_ptr };
            srv.check_control_handles(h_client, h_object)
        }
    };
    if let Err(st) = handle_check {
        return st;
    }
    let Some(raw_params) = params else {
        return NvStatus::INVALID_ARGUMENT;
    };
    let st = gsp_pointer_controls::execute_set_msa_properties(
        raw_params,
        copy_in,
        |v2_cmd, v2_params| {
            if !ctx_ptr.is_null() {
                let identity = unsafe { (&raw const (*ctx_ptr).adapter.identity).read() };
                let abi = identity.map_or(GspAbiVersion::R620, |id| id.gsp_abi);
                let _gsp_guard = crate::dxgk::GspLockGuard::acquire(unsafe {
                    &*(&raw const (*ctx_ptr).gsp_lock)
                });
                // Brief `state_lock` scope for handle verification only; drop before the
                // GSP-RM round trip so firmware waits run at PASSIVE_LEVEL under `gsp_lock`
                // only and never block `dxgk_ddi_dpc_routine` at DISPATCH_LEVEL.
                {
                    let _state_guard =
                        unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
                    let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
                    if let Err(st) = rm_server.check_control_handles(h_client, h_object) {
                        return st.0;
                    }
                }
                let gsp_ptr = unsafe { (&raw const (*ctx_ptr).gsp_session).read() };
                if !gsp_ptr.is_null()
                    && gsp_pointer_controls::forwards_flat(abi, v2_cmd)
                    && !nv_win_core::rmapi::stock_local::keeps_local_for(identity, v2_cmd)
                {
                    let gsp = unsafe { &mut *gsp_ptr };
                    if gsp.ready {
                        let mut bar0 = unsafe {
                            crate::pci::MappedBar0::registers(&raw const (*ctx_ptr).bar0_map)
                        };
                        match gsp.forward_rm_control_live(&mut bar0, v2_cmd, v2_params) {
                            Ok(st) => return st.0,
                            Err(st) if gsp.refusal().is_some() || st != NvStatus::NOT_SUPPORTED => {
                                return st.0;
                            }
                            Err(_) => {}
                        }
                    }
                }
                let _state_guard =
                    unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
                let rm_server = unsafe { &mut *(&raw mut (*ctx_ptr).rm_server) };
                if let Err(st) = rm_server.check_control_handles(h_client, h_object) {
                    return st.0;
                }
                rm_server
                    .dispatch_control_params(identity, h_client, h_object, v2_cmd, v2_params)
                    .0
            } else {
                let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
                if srv_ptr.is_null() {
                    NvStatus::INVALID_CLIENT.0
                } else {
                    let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
                    let srv = unsafe { &mut *srv_ptr };
                    if let Err(st) = srv.check_control_handles(h_client, h_object) {
                        return st.0;
                    }
                    srv.dispatch_control_params(None, h_client, h_object, v2_cmd, v2_params)
                        .0
                }
            }
        },
        copy_out,
    );
    NvStatus(st)
}

/// Marshals pointer-bearing `NV402C_CTRL_CMD_I2C_TRANSACTION` (`0x402c_0105`, `I2C_BUFFER_RW`)
/// at `PASSIVE_LEVEL` for both `\\.\NvAdminDevice` and `DxgkDdiEscape` callers (`#268`).
///
/// Validates `(h_client, h_object)` first, copies any outbound write bytes from user space
/// outside all spinlocks, forwards the FINN-serialized payload to GSP-RM under
/// `gsp_lock -> state_lock`, and copies read bytes back to user space only when GSP-RM
/// returns `NV_OK` (leaving the user buffer untouched on error such as `0x14`).
#[inline(never)]
pub(crate) unsafe fn admin_i2c_transaction_buffer_rw(
    ctx_ptr: *mut WddmAdapterContext,
    h_client: u32,
    h_object: u32,
    params: Option<&[u8]>,
    copy_in: impl FnOnce(u64, &mut [u8]) -> bool,
    copy_out: impl FnOnce(u64, &[u8]) -> bool,
) -> NvStatus {
    let handle_check = if !ctx_ptr.is_null() {
        let _state_guard = unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
        let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
        rm_server.check_control_handles(h_client, h_object)
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            Err(NvStatus::INVALID_CLIENT)
        } else {
            let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
            let srv = unsafe { &*srv_ptr };
            srv.check_control_handles(h_client, h_object)
        }
    };
    if let Err(st) = handle_check {
        return st;
    }
    let Some(raw_params) = params else {
        return NvStatus::INVALID_ARGUMENT;
    };
    let req = match nv_win_core::gpu::hwmon_12vhpwr::parse_i2c_buffer_rw_params(raw_params) {
        Ok(r) => r,
        Err(st) => return st,
    };
    if ctx_ptr.is_null() {
        return NvStatus::NOT_SUPPORTED;
    }
    let len = req.message_length as usize;
    let msg_raw = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, len, NVWIN_POOL_TAG) };
    if msg_raw.is_null() {
        return NvStatus::INSUFFICIENT_RESOURCES;
    }
    let msg_slice = unsafe { core::slice::from_raw_parts_mut(msg_raw.cast::<u8>(), len) };
    let mut status = if req.write {
        if !copy_in(req.message_ptr, msg_slice) {
            unsafe { ExFreePoolWithTag(msg_raw, NVWIN_POOL_TAG) };
            return NvStatus::INVALID_ARGUMENT;
        }
        NvStatus::OK
    } else {
        nv_win_core::le::idx::zero(msg_slice);
        NvStatus::OK
    };
    if status == NvStatus::OK {
        let _gsp_guard =
            crate::dxgk::GspLockGuard::acquire(unsafe { &*(&raw const (*ctx_ptr).gsp_lock) });
        let _state_guard = unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
        let gsp_ptr = unsafe { (&raw const (*ctx_ptr).gsp_session).read() };
        if gsp_ptr.is_null() {
            status = NvStatus::NOT_SUPPORTED;
        } else {
            let mut bar0 =
                unsafe { crate::pci::MappedBar0::registers(&raw const (*ctx_ptr).bar0_map) };
            let gsp = unsafe { &mut *gsp_ptr };
            status = match gsp.forward_i2c_buffer_rw_live(&mut bar0, &req, msg_slice) {
                Ok(st) | Err(st) => st,
            };
        }
    }
    if status == NvStatus::OK && !req.write && !copy_out(req.message_ptr, msg_slice) {
        status = NvStatus::INVALID_ARGUMENT;
    }
    unsafe { ExFreePoolWithTag(msg_raw, NVWIN_POOL_TAG) };
    status
}

/// Result of the GSP-RM stage of an administrator RM control, finished under `state_lock`.
enum AdminOutcome {
    /// Final status.
    Done(NvStatus),
    /// `0x2080_1823` forwarded: finish the bus info in the request's parameters.
    BusInfo(NvStatus),
    /// `0x2080_1823` forwarded through the V2 bounce buffer: finish the bus info there.
    BusInfoV2(NvStatus),
    /// `PERF_CUDA_LIMIT_SET_CONTROL`: needs `rm_server`, run under `state_lock`.
    CudaLimit,
    /// Not forwarded, or the firmware did not take it: the host RM server answers, after
    /// recording this recovery action.
    Local(u32),
}

/// The GSP-RM stage of `handle_admin_rm_control_nvos54`: runs under `gsp_lock` only, at
/// PASSIVE_LEVEL, and touches no `rm_server` state.
#[allow(clippy::too_many_arguments)]
fn admin_control_gsp_stage(
    gsp_ptr: *mut crate::gsp_session::GspRuntimeSession,
    bar0: &mut crate::pci::MappedBar0,
    identity: Option<nv_win_core::gpu::ProbedIdentity>,
    req: &RmControl,
    bus_v2_raw: *mut core::ffi::c_void,
    bus_v2_len: usize,
    clk_v2_raw: *mut core::ffi::c_void,
    clk_v2_len: usize,
    params_slice: &mut [u8],
    uptime_s: u32,
) -> AdminOutcome {
    if !bus_v2_raw.is_null() && !gsp_ptr.is_null() {
        let vslice =
            unsafe { core::slice::from_raw_parts_mut(bus_v2_raw.cast::<u8>(), bus_v2_len) };
        let gsp = unsafe { &mut *gsp_ptr };
        let st = gsp
            .forward_rm_control_live(bar0, 0x2080_1823, vslice)
            .unwrap_or_else(|status| status);
        return AdminOutcome::BusInfoV2(st);
    }
    if !clk_v2_raw.is_null() && !gsp_ptr.is_null() {
        let vslice =
            unsafe { core::slice::from_raw_parts_mut(clk_v2_raw.cast::<u8>(), clk_v2_len) };
        let gsp = unsafe { &mut *gsp_ptr };
        return AdminOutcome::Done(
            gsp.forward_rm_control_live(bar0, 0x2080_1037, vslice)
                .unwrap_or_else(|status| status),
        );
    }
    // The shared forwarding predicate below also keeps the R620
    // identity provider (2080014ah) on the same path as KMT escapes.
    let keep_local_first = matches!(req.cmd, 0x2080_0406 | 0x0080_0289 | 0x2080_0142);
    let can_gsp = !keep_local_first
        && !gsp_ptr.is_null()
        && matches!(req.cmd >> 16, 0x0073 | 0x0080 | 0x2080 | 0x402c | 0x9096)
        && nv_win_core::gpu::gsp_pointer_controls::forwards_flat(
            nv_win_core::gpu::gsp_rpc::GspAbiVersion::R620,
            req.cmd,
        )
        && !nv_win_core::rmapi::stock_local::keeps_local_for(identity, req.cmd);
    if !can_gsp {
        let action = if gsp_ptr.is_null() {
            0
        } else {
            unsafe { (*gsp_ptr).recovery.action() }
        };
        return AdminOutcome::Local(action);
    }
    let gsp = unsafe { &mut *gsp_ptr };
    if !gsp.ready {
        return AdminOutcome::Local(gsp.recovery.action());
    }
    // The list walk of host RM comes first, as on the KMT escape path.
    if req.cmd == nv_win_core::rmapi::gpu_info::CMD
        && let Some(st) = gsp.gpu_info_host_pass(bar0, params_slice, uptime_s)
    {
        return AdminOutcome::Done(st);
    }
    if req.cmd == nv_win_core::gpu::cuda_limit::CMD_PERF_CUDA_LIMIT_SET_CONTROL {
        return AdminOutcome::CudaLimit;
    }
    nv_win_core::rmapi::stock_local::prepare_forward(req.cmd, params_slice);
    // The host range check applies to administrators as well (#204).
    let vetted = gsp.vet_set_control(bar0, req.cmd, params_slice);
    let sent = vetted.and_then(|()| gsp.forward_rm_control_live(bar0, req.cmd, params_slice));
    gsp.note_set_result(req.cmd, &sent);
    match sent {
        Err(st) if vetted.is_err() => AdminOutcome::Done(st),
        Ok(st) if req.cmd == 0x2080_1823 => AdminOutcome::BusInfo(st),
        Ok(st) => AdminOutcome::Done(st),
        Err(st)
            if matches!(req.cmd, 0x2080_1823 | 0x2080_1303) && st != NvStatus::NOT_SUPPORTED =>
        {
            AdminOutcome::Done(st)
        }
        Err(_) => AdminOutcome::Local(gsp.recovery.action()),
    }
}

/// Marshals `NVOS54_PARAMETERS` (`RM_CONTROL = 0x05000024`) over `\\.\NvAdminDevice` at
/// `PASSIVE_LEVEL`, safely copying user-mode `params` in/out via `MmCopyVirtualMemory` outside
/// any spinlock so `nvml.dll` / `nvidia-smi` controls execute without IRQL or SEH hazards.
#[inline(never)]
pub(crate) unsafe fn handle_admin_rm_control_nvos54(
    ctx_ptr: *mut WddmAdapterContext,
    buf: &mut [u8],
) -> Result<usize, NvStatus> {
    let prefix = NvAdminIoctlHeader::decode(&buf[..NvAdminIoctlHeader::SIZE])
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    let esc_len = prefix.escape_size as usize;
    let total = NvAdminIoctlHeader::SIZE
        .checked_add(esc_len)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if esc_len < NVL_ESC_HEADER_BYTES + RmControl::SIZE || total > buf.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let hdr = NvlEscapeHeader::decode(
        &buf[NvAdminIoctlHeader::SIZE..NvAdminIoctlHeader::SIZE + NVL_ESC_HEADER_BYTES],
    )
    .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    if !hdr.is_valid_signature() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let payload_off = NvAdminIoctlHeader::SIZE + NVL_ESC_HEADER_BYTES;
    let mut req = RmControl::decode(&buf[payload_off..payload_off + RmControl::SIZE])
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;

    let psize = req.params_size as usize;
    if psize > 130_000 {
        klog::record(
            b"AdmBig",
            u64::from(req.cmd),
            psize as u64,
            u64::from(req.h_object),
            0,
        );
        req.status = NvStatus::INVALID_ARGUMENT.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }

    let bounce_raw = if psize > 0 && req.params != 0 {
        let p = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, psize, NVWIN_POOL_TAG) };
        if p.is_null() {
            req.status = NvStatus::INSUFFICIENT_RESOURCES.0;
            let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
            buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
                .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
            return Ok(total);
        }
        let slice = unsafe { core::slice::from_raw_parts_mut(p.cast::<u8>(), psize) };
        if !unsafe { copy_from_user(req.params, slice) } {
            unsafe { ExFreePoolWithTag(p, NVWIN_POOL_TAG) };
            req.status = NvStatus::INVALID_ARGUMENT.0;
            let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
            buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
                .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
            return Ok(total);
        }
        p
    } else {
        core::ptr::null_mut()
    };

    // Sample caller administrator privilege at PASSIVE_LEVEL for `0x0000_0135`
    // (`NV0000_CTRL_CMD_SYSTEM_GET_PRIVILEGED_STATUS`) before raising to DISPATCH_LEVEL.
    let caller_admin = req.cmd == 0x0000_0135 && crate::nt::caller_is_administrator();
    // Marshal pointer-bearing `NV2080_CTRL_CMD_BUS_GET_INFO` (`0x2080_1802`, 16B:
    // `+0x00 busInfoListSize`, `+0x08 NvP64 busInfoList`) into fixed 420-byte (`0x1a4` B)
    // `NV2080_CTRL_BUS_GET_INFO_V2_PARAMS` (`0x2080_1823`, max 52 entries) at PASSIVE_LEVEL.
    let mut bus_info_user_ptr: u64 = 0;
    let mut bus_info_count: usize = 0;
    let mut bus_v2_raw: *mut core::ffi::c_void = core::ptr::null_mut();
    let mut bus_v2_len: usize = 0;
    // Handle pointer-bearing `NV2080_CTRL_CMD_GR_GET_INFO` (`0x2080_1201`, 32B:
    // `+0x00 grInfoListSize`, `+0x08 NvP64 grInfoList`) at PASSIVE_LEVEL.
    if req.cmd == 0x2080_1201 && !bounce_raw.is_null() && psize >= 16 {
        let bslice = unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) };
        let cnt = nv_win_core::le::idx::u32(bslice, 0x00) as usize;
        let ptr = nv_win_core::le::idx::u64(bslice, 0x08);
        let st_gr = unsafe {
            admin_gr_get_info(
                ctx_ptr,
                req.h_client,
                req.h_object,
                cnt,
                ptr,
                |va, dst| copy_from_user(va, dst),
                |va, src| copy_to_user(va, src),
            )
        };
        unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
        req.status = st_gr.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }
    // Handle pointer-bearing `NV2080_CTRL_CMD_GPU_GET_ENGINES` (`0x2080_0123`, 16 B) at
    // PASSIVE_LEVEL (#297).
    if req.cmd == 0x2080_0123 && !bounce_raw.is_null() && psize == 16 {
        let bslice = unsafe { core::slice::from_raw_parts_mut(bounce_raw.cast::<u8>(), psize) };
        let mut st_eng = unsafe {
            admin_gpu_get_engines_v1(ctx_ptr, req.h_client, req.h_object, bslice, |va, src| {
                copy_to_user(va, src)
            })
        };
        if st_eng == NvStatus::OK && !unsafe { copy_to_user(req.params, bslice) } {
            st_eng = NvStatus::INVALID_ARGUMENT;
        }
        unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
        req.status = st_eng.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }
    // Handle the 7 pointer-bearing v1 `*_GET_CAPS` controls (including `0x0080_1b01` NVENC,
    // `0x0080_1c01` NVDEC, and `0x2080_2a01` CE) at PASSIVE_LEVEL (#280).
    if let Some(spec) = nv_win_core::rmapi::caps_v1::lookup_caps_v1(req.cmd) {
        let st_caps = if psize != spec.v1_size {
            nv_win_core::rmapi::caps_v1::INVALID_PARAM_STRUCT
        } else if bounce_raw.is_null() {
            NvStatus::INVALID_ARGUMENT
        } else {
            let bslice = unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) };
            unsafe {
                admin_caps_v1(
                    ctx_ptr,
                    req.h_client,
                    req.h_object,
                    req.cmd,
                    bslice,
                    |va, src| copy_to_user(va, src),
                )
            }
            .unwrap_or(NvStatus::NOT_SUPPORTED)
        };
        if !bounce_raw.is_null() {
            unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
        }
        req.status = st_caps.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }
    // Handle pointer-bearing `NV402C_CTRL_CMD_I2C_TRANSACTION` (`0x402c_0105`, 0x60 B)
    // via FINN serialization at PASSIVE_LEVEL (#268).
    if req.cmd == nv_win_core::gpu::hwmon_12vhpwr::CMD_I2C_TRANSACTION {
        let params_opt =
            if psize != nv_win_core::gpu::hwmon_12vhpwr::NV402C_CTRL_I2C_TRANSACTION_PARAMS_BYTES {
                Some(&[][..])
            } else if bounce_raw.is_null() {
                None
            } else {
                Some(unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) })
            };
        let st_i2c = unsafe {
            admin_i2c_transaction_buffer_rw(
                ctx_ptr,
                req.h_client,
                req.h_object,
                params_opt,
                |va, dst| copy_from_user(va, dst),
                |va, src| copy_to_user(va, src),
            )
        };
        if !bounce_raw.is_null() {
            unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
        }
        req.status = st_i2c.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }
    // Handle pointer-bearing `NV0073_CTRL_CMD_DP_SET_MSA_PROPERTIES` (`0x0073_136a`, 64 B)
    // by translating to inline V2 (`0x0073_1381`, 80 B) at PASSIVE_LEVEL.
    if req.cmd == nv_win_core::gpu::gsp_pointer_controls::SET_MSA_PROPERTIES && req.flags == 0 {
        let params_opt = if psize != nv_win_core::gpu::gsp_pointer_controls::MSA_V1_PARAMS_BYTES {
            Some(&[][..])
        } else if bounce_raw.is_null() {
            None
        } else {
            Some(unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) })
        };
        let st_msa = unsafe {
            admin_set_msa_properties(
                ctx_ptr,
                req.h_client,
                req.h_object,
                params_opt,
                |va, dst| copy_from_user(va, dst),
                |va, src| copy_to_user(va, src),
            )
        };
        if !bounce_raw.is_null() {
            unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
        }
        req.status = st_msa.0;
        let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
        buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
            .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
        return Ok(total);
    }
    let mut clk_v2_raw: *mut core::ffi::c_void = core::ptr::null_mut();
    let mut clk_v2_len: usize = 0;
    let mut clk_info_user_ptr: u64 = 0;
    let mut clk_info_count: usize = 0;
    if req.cmd == 0x2080_1002 && !bounce_raw.is_null() && psize >= 16 {
        let bslice = unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) };
        let cnt = nv_win_core::le::idx::u32(bslice, 0x04) as usize;
        let ptr = nv_win_core::le::idx::u64(bslice, 0x08);
        if cnt > 0 && cnt <= 32 && ptr != 0 {
            const CLK_1037_SIZE: usize = 0x1788;
            let vp = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, CLK_1037_SIZE, NVWIN_POOL_TAG) };
            if !vp.is_null() {
                let vslice =
                    unsafe { core::slice::from_raw_parts_mut(vp.cast::<u8>(), CLK_1037_SIZE) };
                nv_win_core::le::idx::zero(vslice);
                vslice[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
                clk_info_user_ptr = ptr;
                clk_info_count = cnt;
                clk_v2_raw = vp;
                clk_v2_len = CLK_1037_SIZE;
            }
        }
    }
    if req.cmd == 0x2080_1802 && !bounce_raw.is_null() && psize >= 16 {
        let bslice = unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) };
        let cnt = nv_win_core::le::idx::u32(bslice, 0x00) as usize;
        let ptr = nv_win_core::le::idx::u64(bslice, 0x08);
        if cnt > 0 && cnt <= 52 && ptr != 0 {
            // Verified in `621.01` `nvlddmkm.sys` (`0x14015eaf7`): `NV2080_CTRL_BUS_GET_INFO_V2_PARAMS`
            // is 0x1a4 = 420 bytes (4B listSize + 52 * 8B entries).
            const BUS_GET_INFO_V2_SIZE: usize = 4 + 52 * 8; // 420 bytes (0x1a4)
            let vp = unsafe {
                ExAllocatePool2(POOL_FLAG_NON_PAGED, BUS_GET_INFO_V2_SIZE, NVWIN_POOL_TAG)
            };
            if !vp.is_null() {
                let vslice = unsafe {
                    core::slice::from_raw_parts_mut(vp.cast::<u8>(), BUS_GET_INFO_V2_SIZE)
                };
                nv_win_core::le::idx::zero(vslice);
                vslice[0..4].copy_from_slice(&(cnt as u32).to_le_bytes());
                if unsafe { copy_from_user(ptr, &mut vslice[4..4 + cnt * 8]) } {
                    bus_info_user_ptr = ptr;
                    bus_info_count = cnt;
                    bus_v2_raw = vp;
                    bus_v2_len = BUS_GET_INFO_V2_SIZE;
                } else {
                    unsafe { ExFreePoolWithTag(vp, NVWIN_POOL_TAG) };
                }
            }
        }
    }

    let mut dummy = [0u8; 0];
    let params_slice: &mut [u8] = if !bounce_raw.is_null() {
        unsafe { core::slice::from_raw_parts_mut(bounce_raw.cast::<u8>(), psize) }
    } else {
        &mut dummy
    };

    let rm_st = if !ctx_ptr.is_null() {
        // Field-scoped raw-pointer access avoids aliasing UB with concurrent
        // WDDM DDIs or other `\Device\NvAdmin` IOCTLs (issue #181).
        let identity = unsafe { (&raw const (*ctx_ptr).adapter.identity).read() };
        let _gsp_guard =
            crate::dxgk::GspLockGuard::acquire(unsafe { &*(&raw const (*ctx_ptr).gsp_lock) });
        // The GSP-RM round trip runs under `gsp_lock` only, at PASSIVE_LEVEL, as the
        // `0x2080_1037` escape does: at DISPATCH_LEVEL the reply wait cannot sleep and
        // spins up to its 500 ms deadline while `state_lock` would block the DPC routine.
        // `state_lock` is held briefly before (handles, GPU id, uptime) and after (the
        // `rm_server` part of the answer).
        let pre = {
            let _state_guard =
                unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
            let rm_server = unsafe { &*(&raw const (*ctx_ptr).rm_server) };
            rm_server
                .check_control_handles(req.h_client, req.h_object)
                .map(|()| (rm_server.gpu_id(), rm_server.uptime_seconds()))
        };
        match pre {
            Err(st) => st,
            Ok((gpu_id, uptime_s)) => {
                let gsp_ptr = unsafe { (&raw const (*ctx_ptr).gsp_session).read() };
                let mut bar0 =
                    unsafe { crate::pci::MappedBar0::registers(&raw const (*ctx_ptr).bar0_map) };
                let outcome = admin_control_gsp_stage(
                    gsp_ptr,
                    &mut bar0,
                    identity,
                    &req,
                    bus_v2_raw,
                    bus_v2_len,
                    clk_v2_raw,
                    clk_v2_len,
                    params_slice,
                    uptime_s,
                );
                let _state_guard =
                    unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
                let rm_server = unsafe { &mut *(&raw mut (*ctx_ptr).rm_server) };
                match outcome {
                    AdminOutcome::Done(st) => st,
                    AdminOutcome::BusInfoV2(st) => {
                        let vslice = unsafe {
                            core::slice::from_raw_parts_mut(bus_v2_raw.cast::<u8>(), bus_v2_len)
                        };
                        nv_win_core::rmapi::controls::finish_bus_info(st, gpu_id, vslice)
                    }
                    AdminOutcome::BusInfo(st) => {
                        nv_win_core::rmapi::controls::finish_bus_info(st, gpu_id, params_slice)
                    }
                    AdminOutcome::CudaLimit => {
                        // Needs `rm_server` during its round trip: stays under `state_lock`,
                        // as before.
                        // The count on the kernel-issued device belongs to the
                        // requesting process (#385), as on the escape path.
                        let gsp = unsafe { &mut *gsp_ptr };
                        let caller = crate::process_exit::current_process();
                        let sent = rm_server.with_caller(caller, |server| {
                            gsp.set_cuda_limit_for_caller(
                                &mut bar0,
                                server,
                                req.h_client,
                                req.h_object,
                                params_slice,
                            )
                        });
                        match sent {
                            Ok(st) | Err(st) => st,
                        }
                    }
                    AdminOutcome::Local(action) => {
                        rm_server.set_recovery_action(action);
                        let caller = if req.cmd == nv_win_core::rmapi::rusd::CMD_REQUEST_DATA_POLL {
                            process_exit::current_process()
                        } else {
                            0
                        };
                        rm_server.with_caller_priv(caller, caller_admin, |server| {
                            server.dispatch_control_params(
                                identity,
                                req.h_client,
                                req.h_object,
                                req.cmd,
                                params_slice,
                            )
                        })
                    }
                }
            }
        }
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            NvStatus::INVALID_CLIENT
        } else {
            let srv = unsafe { &mut *srv_ptr };
            let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
            srv.with_caller_priv(0, caller_admin, |server| {
                server.dispatch_control_params(
                    None,
                    req.h_client,
                    req.h_object,
                    req.cmd,
                    params_slice,
                )
            })
        }
    };

    if !bus_v2_raw.is_null() {
        if rm_st == NvStatus::OK && bus_info_user_ptr != 0 && bus_info_count > 0 {
            let vslice =
                unsafe { core::slice::from_raw_parts(bus_v2_raw.cast::<u8>(), bus_v2_len) };
            let copy_bytes = bus_info_count * 8;
            let _ = unsafe { copy_to_user(bus_info_user_ptr, &vslice[4..4 + copy_bytes]) };
        }
        unsafe { ExFreePoolWithTag(bus_v2_raw, NVWIN_POOL_TAG) };
    }

    if !clk_v2_raw.is_null() {
        if rm_st == NvStatus::OK && clk_info_user_ptr != 0 && clk_info_count > 0 {
            let vslice =
                unsafe { core::slice::from_raw_parts(clk_v2_raw.cast::<u8>(), clk_v2_len) };
            let gpc_khz = nv_win_core::le::idx::u32(vslice, 0x20);
            let mclk_khz = nv_win_core::le::idx::u32(vslice, 0x24);
            let vid_khz = nv_win_core::le::idx::u32(vslice, 0x28);
            let mut entry = [0u8; 28];
            for i in 0..clk_info_count {
                let ea = clk_info_user_ptr.wrapping_add((i * 28) as u64);
                if unsafe { copy_from_user(ea, &mut entry) } {
                    let dom = nv_win_core::le::idx::u32(&entry, 4);
                    let freq_khz = match dom {
                        0x0000_0020 | 0x0000_0040 => mclk_khz,
                        0x0000_0001 | 0x0000_0080 | 0x0001_0000 => gpc_khz,
                        _ => vid_khz,
                    };
                    entry[8..12].copy_from_slice(&freq_khz.to_le_bytes());
                    entry[12..16].copy_from_slice(&freq_khz.to_le_bytes());
                    let _ = unsafe { copy_to_user(ea, &entry) };
                }
            }
        }
        unsafe { ExFreePoolWithTag(clk_v2_raw, NVWIN_POOL_TAG) };
    }

    if !bounce_raw.is_null() {
        if rm_st == NvStatus::OK {
            let slice = unsafe { core::slice::from_raw_parts(bounce_raw.cast::<u8>(), psize) };
            // Populate nested user-mode output string buffers for pointer-bearing NV0000 controls
            // at PASSIVE_LEVEL (safely via `MmCopyVirtualMemory`).
            if req.cmd == 0x0000_0101 && psize >= 0x20 {
                let p_drv = nv_win_core::le::idx::u64(slice, 0x08);
                let p_ver = nv_win_core::le::idx::u64(slice, 0x10);
                let p_tit = nv_win_core::le::idx::u64(slice, 0x18);
                if p_drv != 0 {
                    let _ = unsafe { copy_to_user(p_drv, b"621.47\0") };
                }
                if p_ver != 0 {
                    let _ = unsafe { copy_to_user(p_ver, b"r620_97-3\0") };
                }
                if p_tit != 0 {
                    let _ = unsafe { copy_to_user(p_tit, b"nvdriver-windows\0") };
                }
            } else if req.cmd == 0x0000_0202 && psize >= 0x28 {
                let p_name = nv_win_core::le::idx::u64(slice, 0x10);
                if p_name != 0 {
                    let name = if !ctx_ptr.is_null() {
                        unsafe { (*ctx_ptr).adapter.identity }
                            .map_or("NVIDIA GeForce RTX 5090", |id| id.display_name())
                    } else {
                        "NVIDIA GeForce RTX 5090"
                    };
                    let mut name_buf = [0u8; 64];
                    let bytes = name.as_bytes();
                    let n = bytes.len().min(name_buf.len() - 1);
                    name_buf[..n].copy_from_slice(&bytes[..n]);
                    let _ = unsafe { copy_to_user(p_name, &name_buf[..n + 1]) };
                }
            }
            let _ = unsafe { copy_to_user(req.params, slice) };
        }
        unsafe { ExFreePoolWithTag(bounce_raw, NVWIN_POOL_TAG) };
    }

    req.status = rm_st.0;
    let _ = req.encode(&mut buf[payload_off..payload_off + RmControl::SIZE]);
    buf[NvAdminIoctlHeader::SIZE + 0x2c..NvAdminIoctlHeader::SIZE + 0x30]
        .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
    Ok(total)
}

/// Set controls of the tuning families are for administrators only on this device too
/// (issue #204): the device has no security descriptor of its own, and `nvidia-smi` and NVML
/// send their queries through it without elevation, so the decision is made per request.
///
/// `buf` is the whole `IOCTL_NV_ADMIN_ESCAPE` buffer (12-byte prefix, then the escape packet).
/// For an RM control (`0x0500_0024`) or inline RM control (`0x0500_002b`) that names a set
/// control and comes from a caller without administrator rights, writes RM status `0x1B`
/// into the packet and returns `true`; the request must then not be dispatched.
///
/// Runs at `PASSIVE_LEVEL` in the requesting thread: this is the top-level dispatch routine of
/// a control device with no filter above it, the IOCTLs are `METHOD_BUFFERED`, and no lock is
/// held yet, so the subject context captured here is the caller's.
#[inline(never)]
pub(crate) fn refuse_unelevated_set(buf: &mut [u8]) -> bool {
    const ESC: usize = NvAdminIoctlHeader::SIZE;
    if buf.len() < ESC + 0x3c {
        return false;
    }
    let eid = nv_win_core::le::idx::u32(buf, ESC + 0x10);
    let status_off = match eid {
        0x0500_002b => ESC + 0x40,
        0x0500_0024 => ESC + 0x4c,
        _ => return false,
    };
    let cmd = nv_win_core::le::idx::u32(buf, ESC + 0x38);
    if !nv_win_core::rmapi::set_gate::is_set_control(cmd) {
        return false;
    }
    let admin = crate::nt::caller_is_administrator();
    let Err(st) = nv_win_core::rmapi::set_gate::caller_may_send(cmd, admin) else {
        return false;
    };
    klog::record(b"SetDeny", u64::from(cmd), u64::from(eid), 1, 0);
    if buf.len() >= status_off + 4 {
        buf[status_off..status_off + 4].copy_from_slice(&st.0.to_le_bytes());
    }
    buf[ESC + 0x2c..ESC + 0x30].copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
    true
}

unsafe fn handle_admin_device_control(irp: *mut Irp) -> NtStatusRaw {
    let stack = unsafe { (*irp).current_stack_location };
    if stack.is_null() {
        return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
    }
    let ioctl = unsafe { (*stack).io_control_code };
    let in_len = unsafe { (*stack).input_buffer_length } as usize;
    let out_len = unsafe { (*stack).output_buffer_length } as usize;
    // Enforce METHOD_BUFFERED (low 2 bits == 0) matching nvlddmkm.sys 0x141997f28.
    let supported_ioctl = ioctl == IOCTL_NV_ADMIN_ESCAPE
        || ioctl == IOCTL_NV_ADMIN_ENUM_ADAPTERS
        || ioctl == IOCTL_NV_ADMIN_READ_KLOG
        || ioctl == IOCTL_NV_ADMIN_CLEAR_KLOG
        || ioctl == IOCTL_NV_ADMIN_PEEK
        || ioctl == IOCTL_NV_ADMIN_CHANNELS
        || ioctl == IOCTL_NV_ADMIN_TRIAL
        || ioctl == IOCTL_NV_ADMIN_FORCE_HANG
        || ioctl == IOCTL_NV_ADMIN_FORCE_NO_ROOT
        || ioctl == IOCTL_NV_ADMIN_OC_STATE;
    if (ioctl & 0x3) != 0 || !supported_ioctl {
        klog::record(b"AdmUn", u64::from(ioctl), in_len as u64, out_len as u64, 0);
        return unsafe { complete_irp(irp, NtStatus::INVALID_DEVICE_REQUEST, 0) };
    }

    let sys_buf = unsafe { (*irp).system_buffer };
    if ioctl == IOCTL_NV_ADMIN_CLEAR_KLOG {
        klog::clear();
        return unsafe { complete_irp(irp, NtStatus::SUCCESS, 0) };
    }
    if ioctl == IOCTL_NV_ADMIN_READ_KLOG {
        if sys_buf.is_null() || out_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        let out = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), out_len) };
        let written = klog::read_into(out);
        return unsafe { complete_irp(irp, NtStatus::SUCCESS, written) };
    }
    if ioctl == IOCTL_NV_ADMIN_CHANNELS {
        if sys_buf.is_null() || out_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        let out = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), out_len) };
        return match unsafe { handle_channels(out) } {
            Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
            Err(status) => unsafe { complete_irp(irp, status, 0) },
        };
    }
    if ioctl == IOCTL_NV_ADMIN_OC_STATE {
        if sys_buf.is_null() || out_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        let out = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), out_len) };
        return match handle_oc_state(out) {
            Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
            Err(status) => unsafe { complete_irp(irp, status, 0) },
        };
    }
    if ioctl == IOCTL_NV_ADMIN_TRIAL {
        if sys_buf.is_null() || out_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        // The system buffer holds max(in_len, out_len) bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), out_len) };
        return match handle_trial(buf, in_len.min(out_len)) {
            Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
            Err(status) => unsafe { complete_irp(irp, status, 0) },
        };
    }
    if ioctl == IOCTL_NV_ADMIN_FORCE_HANG || ioctl == IOCTL_NV_ADMIN_FORCE_NO_ROOT {
        if sys_buf.is_null() || in_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        let buf = unsafe { core::slice::from_raw_parts(sys_buf.cast::<u8>(), in_len) };
        let handled = if ioctl == IOCTL_NV_ADMIN_FORCE_HANG {
            handle_force_hang(buf, in_len)
        } else {
            handle_force_no_root(buf, in_len)
        };
        return match handled {
            Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
            Err(status) => unsafe { complete_irp(irp, status, 0) },
        };
    }
    if ioctl == IOCTL_NV_ADMIN_PEEK {
        if sys_buf.is_null() || out_len == 0 || in_len == 0 {
            return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
        }
        // The system buffer holds max(in_len, out_len) bytes; the reply
        // may use only out_len of them.
        let buf = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), out_len) };
        return match unsafe { handle_peek(buf, in_len.min(out_len)) } {
            Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
            Err(status) => unsafe { complete_irp(irp, status, 0) },
        };
    }
    // METHOD_BUFFERED, 14198aef0. Screen lengths before constructing a
    // slice. The output may be larger than the initialized input.
    if ioctl == IOCTL_NV_ADMIN_ESCAPE && (in_len < 0x3c || out_len < in_len) {
        return unsafe { complete_irp(irp, NtStatus::BUFFER_TOO_SMALL, 0) };
    }
    let buf_len = in_len.min(out_len);
    if sys_buf.is_null() || buf_len == 0 {
        klog::record(
            b"AdmBad",
            u64::from(ioctl),
            in_len as u64,
            out_len as u64,
            0,
        );
        return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
    }

    let buf = unsafe { core::slice::from_raw_parts_mut(sys_buf.cast::<u8>(), buf_len) };
    let mode = unsafe { (*irp).requestor_mode };
    if ioctl == IOCTL_NV_ADMIN_ESCAPE {
        // Pointer controls take a fast path below. They must pass the
        // same preflight before decoding or marshaling any parameters.
        let proceed = match nv_win_core::rmapi::check_admin_escape(buf, out_len, mode) {
            Ok(v) => v,
            Err(st) => return unsafe { complete_irp(irp, st, 0) },
        };
        // A successful 08de0008 reports OutputBufferLength. Initialize
        // any suffix that did not come from the I/O manager's input.
        if out_len > in_len {
            unsafe {
                core::ptr::write_bytes(sys_buf.cast::<u8>().add(in_len), 0, out_len - in_len);
            }
        }
        if !proceed {
            return unsafe { complete_irp(irp, NtStatus::SUCCESS, out_len) };
        }
    }
    // Counted until this request completes; StopDevice waits for it
    // before it releases anything the context owns.
    let adapter_use = AdapterUse::enter();
    let ctx_ptr = adapter_use
        .as_ref()
        .map_or(core::ptr::null_mut(), |adapter| adapter.0);
    let (esc_id, esc_sub) = if ioctl == IOCTL_NV_ADMIN_ESCAPE && buf.len() >= 0x3c {
        // NvAdminIoctlHeader is 12 bytes (0x00..0x0c); NvlEscapeHeader starts at +0x0c:
        // +0x0c: sig, +0x10: ver, +0x14: size, +0x18: client_sig, +0x1c: escape_id, +0x3c: payload
        let eid = nv_win_core::le::idx::u32(buf, 0x1c);
        let sub = match eid {
            0x0500_002b | 0x0500_0024 if buf.len() >= 0x48 => nv_win_core::le::idx::u32(buf, 0x44),
            0x0500_0003 | 0x0500_000a | 0x0500_001d | 0x0500_0022 | 0x0500_002a
                if buf.len() >= 0x4c =>
            {
                nv_win_core::le::idx::u32(buf, 0x48)
            }
            _ => nv_win_core::le::idx::u32(buf, 0x0c),
        };
        (eid, sub)
    } else {
        (0, 0)
    };
    let caller_admin = ioctl == IOCTL_NV_ADMIN_ESCAPE
        && matches!(esc_id, 0x0500_002b | 0x0500_0024)
        && esc_sub == 0x0000_0135
        && crate::nt::caller_is_administrator();
    let res = if ioctl == IOCTL_NV_ADMIN_ESCAPE && refuse_unelevated_set(buf) {
        let total = NvAdminIoctlHeader::SIZE + nv_win_core::le::idx::u32(buf, 8) as usize;
        Ok(total.min(buf.len()))
    } else if ioctl == IOCTL_NV_ADMIN_ESCAPE && esc_id == esc_id::RM_CONTROL {
        unsafe { handle_admin_rm_control_nvos54(ctx_ptr, buf) }
    } else if !ctx_ptr.is_null() {
        // Field-scoped raw-pointer access avoids aliasing UB with concurrent
        // WDDM DDIs or other `\Device\NvAdmin` IOCTLs (issue #181).
        let identity = unsafe { (&raw const (*ctx_ptr).adapter.identity).read() };
        let (r, needs_cuda_drain) = {
            let _gsp_guard =
                crate::dxgk::GspLockGuard::acquire(unsafe { &*(&raw const (*ctx_ptr).gsp_lock) });
            let _state_guard =
                unsafe { (&*(&raw const (*ctx_ptr).state_lock)).lock_raise_to_dpc() };
            let gsp_ptr = unsafe { (&raw const (*ctx_ptr).gsp_session).read() };
            let rm_server = unsafe { &mut *(&raw mut (*ctx_ptr).rm_server) };
            rm_server.set_recovery_action(if gsp_ptr.is_null() {
                0
            } else {
                unsafe { (*gsp_ptr).recovery.action() }
            });
            if ioctl == IOCTL_NV_ADMIN_ENUM_ADAPTERS {
                (rm_server.dispatch_admin_enum_adapters(buf), false)
            } else {
                let r = rm_server.with_caller_priv(
                    process_exit::current_process(),
                    caller_admin,
                    |server| server.dispatch_admin_mode(identity, buf, mode),
                );
                let pending = rm_server.has_pending_cuda_limit_disables();
                if pending {
                    unsafe {
                        (*ctx_ptr)
                            .cuda_limit_disable_pending
                            .store(true, Ordering::Release);
                    }
                }
                (r, pending)
            }
        };
        if needs_cuda_drain {
            unsafe { crate::dxgk::drain_pending_cuda_limit_disables_with_retry(ctx_ptr) };
        }
        r
    } else {
        let srv_ptr = ADMIN_RM_SERVER.load(Ordering::Acquire);
        if srv_ptr.is_null() {
            return unsafe { complete_irp(irp, NtStatus::NO_SUCH_DEVICE, 0) };
        }
        let srv = unsafe { &mut *srv_ptr };
        let _guard = unsafe { ADMIN_LOCK.lock_raise_to_dpc() };
        if ioctl == IOCTL_NV_ADMIN_ENUM_ADAPTERS {
            srv.dispatch_admin_enum_adapters(buf)
        } else {
            srv.with_caller_priv(process_exit::current_process(), caller_admin, |server| {
                server.dispatch_admin_mode(None, buf, mode)
            })
        }
    };

    // NVML maps over NvAdminDevice even when it allocated the object via KMT.
    if res.is_ok()
        && ioctl == IOCTL_NV_ADMIN_ESCAPE
        && mode == 1
        && !ctx_ptr.is_null()
        && crate::dxgk::readings::is_view_escape(esc_id)
        && unsafe { crate::nt::IoGetRequestorProcess(irp) == crate::nt::IoGetCurrentProcess() }
    {
        let n = nv_win_core::le::idx::u32(buf, 8) as usize;
        if let Some(escape) = buf[NvAdminIoctlHeader::SIZE..].get_mut(..n) {
            unsafe { crate::dxgk::readings::complete(ctx_ptr, escape) };
        }
    }

    // For pointer-based root client allocation (`0x05000003`), write the allocated
    // `h_client` into `*pAllocParms` back at PASSIVE_LEVEL so `nvml.dll` / `nvcuda64.dll` receive it.
    if res.is_ok()
        && ioctl == IOCTL_NV_ADMIN_ESCAPE
        && esc_id == esc_id::RM_ALLOC_NVOS21
        && buf.len() >= 0x5c
    {
        let class_id = nv_win_core::le::idx::u32(buf, 0x48);
        let h_new = nv_win_core::le::idx::u32(buf, 0x44);
        let p_alloc = nv_win_core::le::idx::u64(buf, 0x4c);
        if matches!(
            class_id,
            rm_class::NV01_ROOT | rm_class::NV01_ROOT_NON_PRIV | rm_class::NV01_ROOT_CLIENT
        ) && h_new != 0
            && p_alloc != 0
        {
            let _ = unsafe { copy_to_user(p_alloc, &h_new.to_le_bytes()) };
        }
    }

    if let Err(nv_err) = res {
        klog::record(
            b"AdmErr",
            u64::from(ioctl),
            u64::from(esc_id),
            u64::from(esc_sub),
            u64::from(nv_err.0),
        );
    }

    match res {
        Ok(_) if ioctl == IOCTL_NV_ADMIN_ESCAPE => unsafe {
            complete_irp(irp, NtStatus::SUCCESS, out_len)
        },
        Ok(written) => unsafe { complete_irp(irp, NtStatus::SUCCESS, written) },
        Err(nv_err) => unsafe { complete_irp(irp, NtStatus::from_nv_status(nv_err), 0) },
    }
}

/// Multiplexer matching `nvlddmkm.sys` `0x141996c70`: intercepts `0x90DE` (`NvAdminDevice`)
/// IRPs and forwards all WDDM device IRPs directly to `dxgkrnl`'s saved `MajorFunction[mj]`.
unsafe extern "system" fn nvwin_major_dispatch(
    device_object: *mut DeviceObject,
    irp: *mut Irp,
) -> NtStatusRaw {
    if device_object.is_null() || irp.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let stack = unsafe { (*irp).current_stack_location };
    if stack.is_null() {
        return unsafe { complete_irp(irp, NtStatus::INVALID_PARAMETER, 0) };
    }
    let mj = unsafe { (*stack).major_function } as usize;
    let dev_type = unsafe { (*device_object).device_type };

    if dev_type == NV_ADMIN_DEVICE_TYPE {
        return match mj as u8 {
            IRP_MJ_CREATE | IRP_MJ_CLOSE => unsafe { complete_irp(irp, NtStatus::SUCCESS, 0) },
            IRP_MJ_DEVICE_CONTROL => unsafe { handle_admin_device_control(irp) },
            _ => unsafe { complete_irp(irp, NtStatus::INVALID_DEVICE_REQUEST, 0) },
        };
    }

    if mj < IRP_MJ_COUNT {
        let saved = SAVED_DXGK_MAJOR[mj].load(Ordering::Acquire);
        if saved != 0 {
            let orig: DriverDispatchFn = unsafe { core::mem::transmute(saved) };
            return unsafe { orig(device_object, irp) };
        }
    }
    unsafe { complete_irp(irp, NtStatus::INVALID_DEVICE_REQUEST, 0) }
}

/// Hooks `DriverObject->MajorFunction` after `DxgkInitialize` (matching `0x1461f05bd..0x1461f0a15`)
/// and saves `driver_object` so `\Device\NvAdminDevice` can be created in `DxgkDdiAddDevice` and
/// deleted in `DxgkDdiRemoveDevice` for clean zero-reboot driver unloads.
///
/// # Safety
///
/// Must be called once from `DriverEntry` at `PASSIVE_LEVEL` after `DxgkInitialize`
/// with a valid `driver_object` pointer owned by the OS for the lifetime of the driver.
pub unsafe fn hook_major_functions(driver_object: *mut DriverObject) -> NtStatus {
    if driver_object.is_null() {
        return NtStatus::INVALID_PARAMETER;
    }
    unsafe { ADMIN_LOCK.init() };
    unsafe { process_exit::init() };
    ADMIN_DRIVER_OBJ.store(driver_object, Ordering::Release);

    // Save dxgkrnl's MajorFunction pointers and install our DeviceType multiplexer.
    let major_table = unsafe { &mut (*driver_object).major_function };
    for (i, slot) in major_table.iter_mut().enumerate() {
        let orig = slot.map_or(0usize, |f| f as usize);
        SAVED_DXGK_MAJOR[i].store(orig, Ordering::Release);
        *slot = Some(nvwin_major_dispatch);
    }
    NtStatus::SUCCESS
}

/// Ensures `\Device\NvAdminDevice` (or fallback `\Device\NvAdminDeviceDiag` on name collision)
/// and its NonPagedPool `RmServer` exist for active adapters.
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` after [`hook_major_functions`] has initialized
/// the global admin state and saved the driver object.
pub unsafe fn ensure_admin_device_created() -> NtStatus {
    let notify_st = unsafe { process_exit::register() };
    if !notify_st.is_success() {
        klog::record(b"ProcExit", u64::from(notify_st.raw() as u32), 0, 0, 0);
    }
    if !ADMIN_DEVICE_OBJ.load(Ordering::Acquire).is_null() {
        return NtStatus::SUCCESS;
    }
    let driver_object = ADMIN_DRIVER_OBJ.load(Ordering::Acquire);
    if driver_object.is_null() {
        return NtStatus::INVALID_PARAMETER;
    }

    let srv_raw =
        unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size_of::<RmServer>(), NVWIN_POOL_TAG) };
    if srv_raw.is_null() {
        return NtStatus::INSUFFICIENT_RESOURCES;
    }
    let srv_ptr = srv_raw.cast::<RmServer>();
    unsafe {
        core::ptr::write_bytes(srv_ptr, 0, 1);
        crate::dxgk::rm_pool::initialize(&mut *srv_ptr);
    }

    let mut dev_name = UnicodeString::empty();
    let mut link_name = UnicodeString::empty();
    unsafe {
        RtlInitUnicodeString(&mut dev_name, DEV_NAME_UTF16.as_ptr());
        RtlInitUnicodeString(&mut link_name, LINK_NAME_UTF16.as_ptr());
    }

    let mut dev_obj: *mut DeviceObject = core::ptr::null_mut();
    let mut use_fallback = false;
    let mut st = unsafe {
        IoCreateDevice(
            driver_object,
            0,
            &dev_name,
            NV_ADMIN_DEVICE_TYPE,
            FILE_DEVICE_SECURE_OPEN,
            0,
            &mut dev_obj,
        )
    };
    if st < 0 || dev_obj.is_null() {
        // Retry with diagnostic fallback name if another driver still holds \Device\NvAdminDevice.
        unsafe {
            RtlInitUnicodeString(&mut dev_name, FALLBACK_DEV_NAME_UTF16.as_ptr());
            RtlInitUnicodeString(&mut link_name, FALLBACK_LINK_NAME_UTF16.as_ptr());
        }
        dev_obj = core::ptr::null_mut();
        st = unsafe {
            IoCreateDevice(
                driver_object,
                0,
                &dev_name,
                NV_ADMIN_DEVICE_TYPE,
                FILE_DEVICE_SECURE_OPEN,
                0,
                &mut dev_obj,
            )
        };
        if st < 0 || dev_obj.is_null() {
            unsafe { ExFreePoolWithTag(srv_raw, NVWIN_POOL_TAG) };
            return NtStatus(st);
        }
        use_fallback = true;
    }

    let link_st = unsafe { IoCreateSymbolicLink(&link_name, &dev_name) };
    if link_st < 0 {
        unsafe {
            IoDeleteDevice(dev_obj);
            ExFreePoolWithTag(srv_raw, NVWIN_POOL_TAG);
        }
        return NtStatus(link_st);
    }

    ADMIN_USE_FALLBACK_NAME.store(use_fallback, Ordering::Release);
    ADMIN_RM_SERVER.store(srv_ptr, Ordering::Release);
    ADMIN_DEVICE_OBJ.store(dev_obj, Ordering::Release);
    // Devices created outside `DriverEntry` (inside `DxgkDdiAddDevice`) MUST clear
    // `DO_DEVICE_INITIALIZING` (`0x80`) or `CreateFileW(\\.\NvAdminDevice)` fails with
    // `STATUS_NO_SUCH_DEVICE` (`ERROR_NO_SUCH_DEVICE = 433`).
    unsafe {
        (*dev_obj).flags &= !DO_DEVICE_INITIALIZING;
    }
    NtStatus::SUCCESS
}

/// Frees one client that exited process `pid` left in the server used while no adapter is active.
pub(crate) fn release_process_client(pid: u64) -> bool {
    // SAFETY: the server is freed only after the process callback, the sole
    // caller, has been removed. ADMIN_LOCK serializes it with the IOCTL path.
    unsafe {
        let _guard = ADMIN_LOCK.lock_raise_to_dpc();
        let server = ADMIN_RM_SERVER.load(Ordering::Acquire);
        !server.is_null() && (*server).release_process_client(pid)
    }
}

/// Tears down `\DosDevices\NvAdminDevice`, `\Device\NvAdminDevice`, and the global `RmServer`.
/// Calling this when the last adapter is removed allows Windows to unload the `.sys` cleanly without reboot.
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` during last-adapter removal or driver unload,
/// with no concurrent admin IOCTLs or active adapters still referencing `ADMIN_RM_SERVER`.
pub unsafe fn destroy_admin_device() {
    // Waits for a running callback, which may be using the server freed below.
    unsafe { process_exit::unregister() };
    let dev_obj = ADMIN_DEVICE_OBJ.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !dev_obj.is_null() {
        let mut link_name = UnicodeString::empty();
        let ptr = if ADMIN_USE_FALLBACK_NAME.load(Ordering::Acquire) {
            FALLBACK_LINK_NAME_UTF16.as_ptr()
        } else {
            LINK_NAME_UTF16.as_ptr()
        };
        unsafe {
            RtlInitUnicodeString(&mut link_name, ptr);
            IoDeleteSymbolicLink(&link_name);
            IoDeleteDevice(dev_obj);
        }
    }
    let srv_ptr = ADMIN_RM_SERVER.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !srv_ptr.is_null() {
        // The last adapter is quiescent and the server is unpublished.
        unsafe { (*srv_ptr).unregister_gpu() };
        unsafe { ExFreePoolWithTag(srv_ptr.cast(), NVWIN_POOL_TAG) };
    }
}

#[cfg(test)]
mod trial_tests {
    use super::*;

    const MODE_WORD: usize =
        4 * (2 + crate::hw_exec::TRIAL_COUNTERS + 2 * crate::hw_exec::FLUSH_SITES);

    fn word(buf: &[u8], at: usize) -> u32 {
        nv_win_core::le::idx::u32(buf, at)
    }

    /// A request with a mask and a completion mode whose reply buffer is
    /// one byte short, and every shorter length down to the request itself.
    #[test]
    fn a_reply_that_does_not_fit_leaves_the_mask_and_the_mode_as_they_were() {
        let (admitted, mask, mode) = (AtomicU32::new(1), AtomicU32::new(0x21), AtomicU32::new(3));
        let live = TrialWords {
            admitted: &admitted,
            mask: &mask,
            mode: &mode,
            administrator: true,
        };
        for len in [4, 8, 9, TRIAL_REPLY_BYTES / 2, TRIAL_REPLY_BYTES - 1] {
            let mut buf = std::vec![0u8; len];
            buf[..4].copy_from_slice(&0x0cu32.to_le_bytes());
            let in_len = if len >= 8 {
                buf[4..8].copy_from_slice(&0x1409u32.to_le_bytes());
                8
            } else {
                4
            };
            let request = buf.clone();
            assert_eq!(
                trial_exchange(&mut buf, in_len, &live),
                Err(NtStatus::BUFFER_TOO_SMALL),
                "length {len}"
            );
            assert_eq!(mask.load(Ordering::Relaxed), 0x21, "length {len}");
            assert_eq!(mode.load(Ordering::Relaxed), 3, "length {len}");
            assert_eq!(buf, request, "length {len}");
        }
    }

    #[test]
    fn a_reply_that_fits_stores_the_request_and_reports_it() {
        let (admitted, mask, mode) = (AtomicU32::new(1), AtomicU32::new(0x21), AtomicU32::new(3));
        let live = TrialWords {
            admitted: &admitted,
            mask: &mask,
            mode: &mode,
            administrator: true,
        };
        // No request: a report only.
        let mut buf = std::vec![0u8; TRIAL_REPLY_BYTES];
        assert_eq!(trial_exchange(&mut buf, 0, &live), Ok(TRIAL_REPLY_BYTES));
        assert_eq!(
            (word(&buf, 0), word(&buf, 4), word(&buf, MODE_WORD)),
            (0x21, 1, 3)
        );
        // The mask alone keeps the mode.
        buf[..4].copy_from_slice(&0x0cu32.to_le_bytes());
        assert_eq!(trial_exchange(&mut buf, 4, &live), Ok(TRIAL_REPLY_BYTES));
        assert_eq!((word(&buf, 0), word(&buf, MODE_WORD)), (0x0c, 3));
        // Mask and mode.
        buf[..4].copy_from_slice(&4u32.to_le_bytes());
        buf[4..8].copy_from_slice(&0x1409u32.to_le_bytes());
        assert_eq!(trial_exchange(&mut buf, 8, &live), Ok(TRIAL_REPLY_BYTES));
        assert_eq!((word(&buf, 0), word(&buf, MODE_WORD)), (4, 0x1409));
        assert_eq!(mask.load(Ordering::Relaxed), 4);
        assert_eq!(mode.load(Ordering::Relaxed), 0x1409);
        // Not admitted at device start: refused, nothing stored.
        admitted.store(0, Ordering::Relaxed);
        buf[..4].copy_from_slice(&0xffu32.to_le_bytes());
        assert_eq!(
            trial_exchange(&mut buf, 8, &live),
            Err(NtStatus::INVALID_DEVICE_REQUEST)
        );
        assert_eq!(mask.load(Ordering::Relaxed), 4);
        assert_eq!(mode.load(Ordering::Relaxed), 0x1409);
    }

    /// Measured on the RTX 5090 before this check: an unelevated process cleared the bit
    /// that arms the safety watchdog (state 1 -> 0).
    #[test]
    fn a_caller_without_administrator_rights_reads_but_cannot_replace_the_mask() {
        let armed = crate::hw_exec::EXP_OC_WATCHDOG_TEST;
        let (admitted, mask, mode) = (AtomicU32::new(1), AtomicU32::new(armed), AtomicU32::new(3));
        let live = TrialWords {
            admitted: &admitted,
            mask: &mask,
            mode: &mode,
            administrator: false,
        };
        let mut buf = std::vec![0u8; TRIAL_REPLY_BYTES];
        for in_len in [4, 8] {
            buf[..8].fill(0);
            assert_eq!(
                trial_exchange(&mut buf, in_len, &live),
                Err(NtStatus::ACCESS_DENIED)
            );
            assert_eq!(mask.load(Ordering::Relaxed), armed);
            assert_eq!(mode.load(Ordering::Relaxed), 3);
        }
        // A report needs no rights.
        assert_eq!(trial_exchange(&mut buf, 0, &live), Ok(TRIAL_REPLY_BYTES));
        assert_eq!((word(&buf, 0), word(&buf, MODE_WORD)), (armed, 3));
    }

    /// The control device dispatches by number, first match wins: two requests with one
    /// number means the second can never be reached (`OC_STATE` had `READ_KLOG`'s).
    #[test]
    fn every_request_of_the_control_device_has_its_own_number() {
        let numbers = [
            ("ENUM_ADAPTERS", IOCTL_NV_ADMIN_ENUM_ADAPTERS),
            ("ESCAPE", IOCTL_NV_ADMIN_ESCAPE),
            ("TRIAL", IOCTL_NV_ADMIN_TRIAL),
            ("PEEK", IOCTL_NV_ADMIN_PEEK),
            ("FORCE_HANG", IOCTL_NV_ADMIN_FORCE_HANG),
            ("CHANNELS", IOCTL_NV_ADMIN_CHANNELS),
            ("FORCE_NO_ROOT", IOCTL_NV_ADMIN_FORCE_NO_ROOT),
            ("READ_KLOG", IOCTL_NV_ADMIN_READ_KLOG),
            ("CLEAR_KLOG", IOCTL_NV_ADMIN_CLEAR_KLOG),
            ("OC_STATE", IOCTL_NV_ADMIN_OC_STATE),
        ];
        for (i, (name, number)) in numbers.iter().enumerate() {
            // METHOD_BUFFERED, as the dispatch routine requires.
            assert_eq!(number & 3, 0, "{name}");
            for (other, other_number) in &numbers[i + 1..] {
                assert_ne!(number, other_number, "{name} and {other}");
            }
        }
        assert_eq!(IOCTL_NV_ADMIN_OC_STATE, 0x08DE_00F8);
    }
}
