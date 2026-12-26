//! Releases the RM clients of a process when it exits (issue #133).
//!
//! REA `[A]`: `621.47` `nvlddmkm.sys`
//! - `DriverEntry` (`1461f0abc`) calls `1419540d0`, which passes `141954170` to
//!   `PsSetCreateProcessNotifyRoutineEx`. `1419543e0` removes it.
//! - A root allocation registers the new client for the calling process (`1418d1c13`, `1400d651e`).
//! - With null creation info, `141954170` runs the registered callbacks of that process ID one at a
//!   time, outside the list lock. For an RM client the callback is `14193a3b0`, a free of the root.
//! - `IRP_MJ_CREATE` and `IRP_MJ_CLOSE` of `NvAdminDevice` share `141997df0`, which only takes and
//!   drops the remove lock. Closing the handle does not release any client.
//!
//! Stock keeps clients created through a WDDM process object on that object and frees them with it.
//! Here both kinds are tagged with the process ID and released at process exit.

use crate::dxgk::WddmAdapterContext;
use crate::nt::{Handle, PsGetCurrentProcessId, PsSetCreateProcessNotifyRoutineEx, Pvoid};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use nv_win_abi::NtStatus;

/// Adapters beyond this count work as usual, but their clients outlive the process.
const MAX_ADAPTERS: usize = 32;

static REGISTERED: AtomicBool = AtomicBool::new(false);
/// Held while an adapter from `ADAPTERS` is in use, and taken before its `state_lock`.
static ADAPTERS_LOCK: SpinLock = SpinLock::uninit();
static ADAPTERS: [AtomicPtr<WddmAdapterContext>; MAX_ADAPTERS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_ADAPTERS];

/// Process ID of the calling thread, the owner of the clients it creates.
pub fn current_process() -> u64 {
    // SAFETY: no preconditions, callable at any IRQL.
    unsafe { PsGetCurrentProcessId() as usize as u64 }
}

/// Call once from `DriverEntry`, before any other function of this module.
pub unsafe fn init() {
    // SAFETY: nothing else can hold the lock yet.
    unsafe { ADAPTERS_LOCK.init() };
}

/// Starts listening for process exits. `PASSIVE_LEVEL`. Does nothing if already registered.
pub unsafe fn register() -> NtStatus {
    if REGISTERED.swap(true, Ordering::AcqRel) {
        return NtStatus::SUCCESS;
    }
    // SAFETY: the callback stays valid until `unregister`, which runs before the image unloads.
    let status = NtStatus(unsafe { PsSetCreateProcessNotifyRoutineEx(on_process_notify, 0) });
    if !status.is_success() {
        REGISTERED.store(false, Ordering::Release);
    }
    status
}

/// Stops listening and waits for a running callback. `PASSIVE_LEVEL`, no lock held.
pub unsafe fn unregister() {
    if REGISTERED.swap(false, Ordering::AcqRel) {
        // SAFETY: `register` installed this exact callback.
        unsafe { PsSetCreateProcessNotifyRoutineEx(on_process_notify, 1) };
    }
}

/// Makes a started adapter visible to the callback.
pub fn add_adapter(ctx: *mut WddmAdapterContext) {
    // SAFETY: called at PASSIVE_LEVEL without any other lock.
    let _guard = unsafe { ADAPTERS_LOCK.lock_raise_to_dpc() };
    let holds = |p| ADAPTERS.iter().find(|s| s.load(Ordering::Relaxed) == p);
    if holds(ctx).is_none() {
        if let Some(slot) = holds(core::ptr::null_mut()) {
            slot.store(ctx, Ordering::Relaxed);
        }
    }
}

/// Hides an adapter from the callback. On return the callback no longer uses it.
pub fn remove_adapter(ctx: *mut WddmAdapterContext) {
    // SAFETY: called at PASSIVE_LEVEL without any other lock.
    let _guard = unsafe { ADAPTERS_LOCK.lock_raise_to_dpc() };
    for slot in &ADAPTERS {
        if slot.load(Ordering::Relaxed) == ctx {
            slot.store(core::ptr::null_mut(), Ordering::Relaxed);
        }
    }
}

/// Frees one client of `pid` on the adapter in `slot`. The locks are dropped between clients so
/// that a process with many of them does not keep the processor at `DISPATCH_LEVEL`.
fn release_adapter_client(slot: &AtomicPtr<WddmAdapterContext>, pid: u64) -> bool {
    // SAFETY: an adapter leaves its slot under ADAPTERS_LOCK before it is stopped or freed, so it
    // stays valid here. Its state_lock serializes the server with the escape paths.
    unsafe {
        let _adapters = ADAPTERS_LOCK.lock_raise_to_dpc();
        let ctx = slot.load(Ordering::Relaxed);
        if ctx.is_null() {
            return false;
        }
        let _state = (*ctx).state_lock.lock_at_dpc();
        let released = (*ctx).rm_server.release_process_client(pid);
        if (*ctx).rm_server.has_pending_cuda_limit_disables() {
            (*ctx)
                .cuda_limit_disable_pending
                .store(true, Ordering::Release);
        }
        released
    }
}

/// `141954170`. Runs at `PASSIVE_LEVEL` in the last thread of the exiting process, which can no
/// longer send requests.
pub(crate) unsafe extern "system" fn on_process_notify(
    _process: Pvoid,
    pid: Handle,
    create_info: Pvoid,
) {
    if !create_info.is_null() {
        return;
    }
    let pid = pid as usize as u64;
    for slot in &ADAPTERS {
        while release_adapter_client(slot, pid) {}
    }
    while crate::admin::release_process_client(pid) {}
}

#[cfg(test)]
#[path = "../../tests/miniport/process_exit.rs"]
pub(crate) mod tests;
