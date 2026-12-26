//! Per-start system thread. 621.01 141934510, 141932500 and 140E21B90.
//! The Windows thread handle pins the executive thread object from creation
//! until the nonalertable join has completed. All creator calls are serialized
//! by the adapter lifecycle at PASSIVE_LEVEL. Only the worker calls arrive.
use crate::nt::{
    KEvent, KeInitializeEvent, KeReadStateEvent, KeSetEvent, KeWaitForMultipleObjects,
    KeWaitForSingleObject, NtStatusRaw, PsCreateSystemThread, PsGetCurrentThread, Pvoid, ZwClose,
};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use nv_win_abi::NtStatus;

// Zero-valid in the nonpaged adapter allocation. Neither event may move
// after initialization. The handle and object refer to the same generation.
pub(super) struct Worker {
    handle: AtomicPtr<c_void>,
    thread: AtomicPtr<c_void>,
    ready: UnsafeCell<KEvent>,
    stop: UnsafeCell<KEvent>,
    cancelled: AtomicBool,
}

impl Worker {
    pub(super) fn owned(&self) -> bool {
        !self.handle.load(Ordering::Acquire).is_null()
    }

    pub(super) fn stopping(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) unsafe fn arrive(&self, initialized: bool) {
        // Publish even on failed initialization so cleanup can join the
        // exiting thread. Only the creator clears this borrowed object.
        let thread = unsafe { PsGetCurrentThread() };
        self.thread.store(thread, Ordering::Release);
        let event = if initialized { &self.ready } else { &self.stop };
        unsafe { KeSetEvent(event.get(), 0, 0) };
    }

    unsafe fn wait_for_start(&self) -> NtStatusRaw {
        // Two resident NotificationEvents fit in THREAD_WAIT_OBJECTS.
        // WaitAny, Executive, KernelMode, nonalertable and no timeout.
        let mut events = [self.ready.get().cast(), self.stop.get().cast()];
        unsafe { KeWaitForMultipleObjects(2, events.as_mut_ptr(), 1, 0, 0, 0, null(), null_mut()) }
    }

    /// On failure after creation the caller must still invoke stop before
    /// releasing any state. The worker can start before creation returns.
    pub(super) unsafe fn start(
        &self,
        context: Pvoid,
        entry: unsafe extern "system" fn(Pvoid),
    ) -> NtStatusRaw {
        if self.owned() {
            return NtStatus::INSUFFICIENT_RESOURCES.raw();
        }
        self.cancelled.store(false, Ordering::Release);
        unsafe {
            KeInitializeEvent(self.ready.get(), 0, 0);
            KeInitializeEvent(self.stop.get(), 0, 0);
        }
        let mut handle = null_mut();
        let status = unsafe {
            PsCreateSystemThread(
                &mut handle,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                entry,
                context,
            )
        };
        if status < 0 {
            return status;
        }
        self.handle.store(handle, Ordering::Release);
        let status = unsafe { self.wait_for_start() };
        if status < 0 {
            return status;
        }
        if status != 0
            || unsafe { KeReadStateEvent(self.stop.get()) } != 0
            || self.thread.load(Ordering::Acquire).is_null()
        {
            return NtStatus::INSUFFICIENT_RESOURCES.raw();
        }
        status
    }

    pub(super) unsafe fn stop(&self) -> NtStatusRaw {
        let handle = self.handle.load(Ordering::Acquire);
        if handle.is_null() {
            return NtStatus::SUCCESS.raw();
        }
        self.cancelled.store(true, Ordering::Release);
        let mut thread = self.thread.load(Ordering::Acquire);
        if thread.is_null() {
            // Creator's first wait failed before entry. Do not signal our
            // own stop event until the worker has published its object.
            let status = unsafe { self.wait_for_start() };
            if status < 0 {
                return status;
            }
            thread = self.thread.load(Ordering::Acquire);
            if thread.is_null() {
                return NtStatus::INSUFFICIENT_RESOURCES.raw();
            }
        }
        // Keep the handle open across the join. The notification is sticky,
        // so no IRQL handoff between Set and Wait is needed here.
        unsafe { KeSetEvent(self.stop.get(), 0, 0) };
        let status = unsafe { KeWaitForSingleObject(thread, 0, 0, 0, null()) };
        if status != 0 {
            return if status < 0 {
                status
            } else {
                NtStatus::UNSUCCESSFUL.raw()
            };
        }
        let status = unsafe { ZwClose(handle) };
        if status < 0 {
            return status;
        }
        self.thread.store(null_mut(), Ordering::Release);
        self.handle.store(null_mut(), Ordering::Release);
        NtStatus::SUCCESS.raw()
    }

    /// Parks the worker thread at `PASSIVE_LEVEL` until either `self.stop` or `wake` is signaled.
    /// Returns `true` when `self.stop` is signaled (or `self.stopping()` is set).
    pub(super) unsafe fn wait_stop_or_wake(&self, wake: *mut KEvent) -> bool {
        if self.stopping() {
            return true;
        }
        let mut events = [self.stop.get().cast(), wake.cast()];
        let status = unsafe {
            KeWaitForMultipleObjects(2, events.as_mut_ptr(), 1, 0, 0, 0, null(), null_mut())
        };
        status == 0
            || status < 0
            || self.stopping()
            || unsafe { KeReadStateEvent(self.stop.get()) } != 0
    }
}
