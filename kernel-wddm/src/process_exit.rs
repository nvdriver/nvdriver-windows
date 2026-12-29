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

struct DrainGuard(*mut WddmAdapterContext);

impl Drop for DrainGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was pinned via `cuda_limit_drain_users` under `ADAPTERS_LOCK` so
        // `remove_adapter(self.0)` / `stop_runtime_for(self.0)` cannot tear down or free `self.0`
        // until this decrement completes.
        unsafe { unpin_drain_user(self.0) };
    }
}

/// Process ID of the calling thread, the owner of the clients it creates.
pub fn current_process() -> u64 {
    // SAFETY: no preconditions, callable at any IRQL.
    unsafe { PsGetCurrentProcessId() as usize as u64 }
}

/// Call once from `DriverEntry`, before any other function of this module.
///
/// # Safety
///
/// Must be called once during single-threaded driver initialization (`DriverEntry`)
/// before any concurrent access to the process-exit adapter table.
pub unsafe fn init() {
    // SAFETY: nothing else can hold the lock yet.
    unsafe { ADAPTERS_LOCK.init() };
}

/// Starts listening for process exits. `PASSIVE_LEVEL`. Does nothing if already registered.
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` after [`init`] and paired with [`unregister`]
/// before the driver image unloads.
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
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` with no spinlocks or adapter locks held that
/// could deadlock against an in-flight process-exit notification callback.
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
    if holds(ctx).is_none()
        && let Some(slot) = holds(core::ptr::null_mut())
    {
        slot.store(ctx, Ordering::Relaxed);
    }
}

/// Pins `(*ctx).cuda_limit_drain_users` so `remove_adapter(ctx)` and `stop_runtime_for(ctx)` wait
/// before `StopDevice` tears down `ctx`'s `gsp_session` or BAR0 (without blocking other adapters).
/// Callers must only invoke this while `ctx` is already pinned (e.g., holding `ADAPTERS_LOCK`, a
/// [`DrainGuard`], or `admin::AdapterUse`), and must pair every call with [`unpin_drain_user`].
#[inline]
pub(crate) unsafe fn pin_drain_user(ctx: *mut WddmAdapterContext) {
    if !ctx.is_null() {
        unsafe {
            (*ctx).cuda_limit_drain_users.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Releases a per-adapter pin acquired via [`pin_drain_user`].
#[inline]
pub(crate) unsafe fn unpin_drain_user(ctx: *mut WddmAdapterContext) {
    if !ctx.is_null() {
        unsafe {
            (*ctx).cuda_limit_drain_users.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Waits at `PASSIVE_LEVEL` until all in-flight `on_process_notify` drains and
/// `schedule_cuda_limit_retry` callers for `ctx` have released their per-adapter pins.
pub(crate) fn wait_for_drain_users(ctx: *mut WddmAdapterContext) {
    if ctx.is_null() {
        return;
    }
    let interval: i64 = -10_000;
    while unsafe { (*ctx).cuda_limit_drain_users.load(Ordering::SeqCst) } != 0 {
        if crate::sync::SpinLock::current_irql() != crate::nt::PASSIVE_LEVEL {
            core::hint::spin_loop();
            continue;
        }
        unsafe { crate::nt::KeDelayExecutionThread(0, 0, &interval) };
    }
}

/// Hides `ctx` from the callback and waits for any in-flight `PASSIVE_LEVEL` CUDA-limit teardown
/// drain on `ctx` to finish. On return the callback no longer uses `ctx`.
///
/// # Safety
/// If `ctx` is non-null, it must point to a valid, live [`WddmAdapterContext`] that remains
/// allocated until this function returns.
pub unsafe fn remove_adapter(ctx: *mut WddmAdapterContext) {
    // Signal any sleeping fallback CUDA-limit retry worker on this adapter to exit immediately.
    if !ctx.is_null() {
        unsafe {
            (*ctx).cuda_limit_retry_stop.store(true, Ordering::SeqCst);
        }
    }
    // SAFETY: called at PASSIVE_LEVEL without any other lock.
    {
        let _guard = unsafe { ADAPTERS_LOCK.lock_raise_to_dpc() };
        for slot in &ADAPTERS {
            if slot.load(Ordering::Relaxed) == ctx {
                slot.store(core::ptr::null_mut(), Ordering::Relaxed);
            }
        }
    }
    // Wait until any `on_process_notify` thread that pinned THIS adapter has finished its
    // `0x0080_2004` drain before `StopDevice` stops GSP or unmaps BAR0.
    wait_for_drain_users(ctx);
}

/// Frees one client of `pid` on the adapter in `slot`. The locks are dropped between clients so
/// that a process with many of them does not keep the processor at `DISPATCH_LEVEL`.
///
/// When `pin_for_drain` is `true` and freeing this client queued a pending `0x0080_2004` CUDA
/// Force-P2 disable, increments `(*ctx).cuda_limit_drain_users` while still holding `ADAPTERS_LOCK`
/// and returns a [`DrainGuard`] so the caller can run the GSP-RM RPC at `PASSIVE_LEVEL` after
/// releasing both spinlocks.
fn release_adapter_client(
    slot: &AtomicPtr<WddmAdapterContext>,
    pid: u64,
    pin_for_drain: bool,
) -> (bool, Option<DrainGuard>) {
    // SAFETY: an adapter leaves its slot under ADAPTERS_LOCK before it is stopped or freed, so it
    // stays valid here. Its state_lock serializes the server with the escape paths.
    unsafe {
        let _adapters = ADAPTERS_LOCK.lock_raise_to_dpc();
        let ctx = slot.load(Ordering::Relaxed);
        if ctx.is_null() {
            return (false, None);
        }
        let _state = (*ctx).state_lock.lock_at_dpc();
        let pending_before = (*ctx).rm_server.pending_cuda_limit_disable_count();
        let released = (*ctx).rm_server.release_process_client(pid);
        let pending_after = (*ctx).rm_server.pending_cuda_limit_disable_count();
        // A process that only used the kernel-issued CUDA handles (#385) has no client to release,
        // yet its exit can queue a disable; an unrelated exit never raises the count (#392).
        let guard = if pending_after > pending_before {
            (*ctx)
                .cuda_limit_disable_pending
                .store(true, Ordering::Release);
            if pin_for_drain {
                pin_drain_user(ctx);
                Some(DrainGuard(ctx))
            } else {
                None
            }
        } else {
            None
        };
        (released, guard)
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
        let mut drain_guard: Option<DrainGuard> = None;
        loop {
            let (released, guard) = release_adapter_client(slot, pid, drain_guard.is_none());
            if drain_guard.is_none() {
                drain_guard = guard;
            }
            if !released {
                break;
            }
        }
        if let Some(guard) = drain_guard {
            // SAFETY: Both `ADAPTERS_LOCK` and `state_lock` are dropped (PASSIVE_LEVEL), and
            // `guard` keeps `DRAIN_USERS > 0` so `remove_adapter` waits before `StopDevice` tears
            // down `gsp_session` or BAR0. Running bounded retries on the exiting process's thread
            // avoids touching the GPU completion poller or starving cleanup under busy graphics.
            unsafe {
                crate::dxgk::drain_pending_cuda_limit_disables_with_retry(guard.0);
            }
        }
    }
    while crate::admin::release_process_client(pid) {}
}

#[cfg(test)]
#[path = "../../tests/miniport/process_exit.rs"]
pub(crate) mod tests;
