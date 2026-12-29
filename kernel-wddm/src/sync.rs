//! Clean-room Windows kernel IRQL-safe spinlock wrappers (`ntoskrnl.exe`).
//!
//! Uses `KeInitializeSpinLock`, `KeAcquireSpinLockRaiseToDpc`, `KeReleaseSpinLock`,
//! `KeAcquireSpinLockAtDpcLevel`, `KeReleaseSpinLockFromDpcLevel`, and `KeGetCurrentIrql`
//! (all verified statically imported by `621.47` `nvlddmkm.sys` `[A]`).

use crate::nt::{
    KSpinLock, KeAcquireSpinLockAtDpcLevel, KeAcquireSpinLockRaiseToDpc, KeGetCurrentIrql,
    KeInitializeSpinLock, KeReleaseSpinLock, KeReleaseSpinLockFromDpcLevel, Kirql, DISPATCH_LEVEL,
};
use core::cell::UnsafeCell;

/// Non-pageable kernel spinlock suitable for synchronizing `WddmAdapterContext` across
/// `PASSIVE_LEVEL` DDIs and `DISPATCH_LEVEL` DPCs.
#[repr(C)]
pub struct SpinLock {
    raw: UnsafeCell<KSpinLock>,
}

unsafe impl Sync for SpinLock {}

impl SpinLock {
    pub const fn uninit() -> Self {
        Self {
            raw: UnsafeCell::new(0),
        }
    }

    /// Initializes the underlying `KSPIN_LOCK` via `KeInitializeSpinLock`.
    ///
    /// # Safety
    ///
    /// Must be called once after the enclosing object reaches its final nonpaged
    /// address, before any concurrent acquisition on `self`.
    pub unsafe fn init(&self) {
        unsafe { KeInitializeSpinLock(self.raw.get()) };
    }

    /// Acquires the spinlock, raising IRQL to `DISPATCH_LEVEL` (`IRQL <= DISPATCH_LEVEL`).
    ///
    /// # Safety
    ///
    /// `self` must reside in nonpaged memory and have been initialized with
    /// [`Self::init`]. Caller must be at `IRQL <= DISPATCH_LEVEL`, must not
    /// recursively re-acquire the same lock or violate lock ordering, and while
    /// the returned guard is held (at `DISPATCH_LEVEL`) all executed code and
    /// accessed data must remain nonpaged with no blocking waits.
    #[inline]
    pub unsafe fn lock_raise_to_dpc(&self) -> SpinLockGuard<'_> {
        let old_irql = unsafe { KeAcquireSpinLockRaiseToDpc(self.raw.get()) };
        SpinLockGuard {
            lock: self,
            old_irql,
        }
    }

    /// Acquires the spinlock when already executing at `DISPATCH_LEVEL` (e.g., inside `DxgkDdiDpcRoutine`).
    ///
    /// # Safety
    ///
    /// `self` must reside in nonpaged memory and have been initialized with
    /// [`Self::init`]. Caller must already be executing at `IRQL == DISPATCH_LEVEL`,
    /// must not recursively re-acquire the same lock, and while the returned guard
    /// is held all executed code and accessed data must remain nonpaged with no
    /// blocking waits.
    #[inline]
    pub unsafe fn lock_at_dpc(&self) -> SpinLockDpcGuard<'_> {
        unsafe { KeAcquireSpinLockAtDpcLevel(self.raw.get()) };
        SpinLockDpcGuard { lock: self }
    }

    /// Returns the current processor IRQL (`KeGetCurrentIrql`).
    #[inline]
    pub fn current_irql() -> Kirql {
        unsafe { KeGetCurrentIrql() }
    }

    /// Returns true if the caller is currently at `DISPATCH_LEVEL` or higher.
    #[inline]
    pub fn at_or_above_dpc() -> bool {
        Self::current_irql() >= DISPATCH_LEVEL
    }
}

pub struct SpinLockGuard<'a> {
    lock: &'a SpinLock,
    old_irql: Kirql,
}

impl Drop for SpinLockGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        unsafe { KeReleaseSpinLock(self.lock.raw.get(), self.old_irql) };
    }
}

pub struct SpinLockDpcGuard<'a> {
    lock: &'a SpinLock,
}

impl Drop for SpinLockDpcGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        unsafe { KeReleaseSpinLockFromDpcLevel(self.lock.raw.get()) };
    }
}

/// A dispatcher mutex in nonpaged, fixed-address adapter storage.
/// Windows x64 KMUTEX aliases KMUTANT (38h, guest nt!_KMUTANT).
/// 1418a4871 initializes it, 140e38cf2 waits, 140e37c65 releases.
#[repr(transparent)]
pub struct DispatchMutex(UnsafeCell<[u64; 7]>);

// SAFETY: acquisition, ownership and serialization are managed by NT.
unsafe impl Sync for DispatchMutex {}

impl DispatchMutex {
    pub const fn uninit() -> Self {
        Self(UnsafeCell::new([0; 7]))
    }

    /// Initialize exactly once after allocating the resident object. The caller
    /// keeps the mutex resident at this address until the last release.
    ///
    /// # Safety
    ///
    /// `self` must reside in nonpaged memory at a fixed address that outlives all
    /// subsequent waits and releases, and must not be concurrently accessed.
    pub unsafe fn init(&self) {
        unsafe { crate::nt::KeInitializeMutex(self.0.get().cast(), 0) };
    }

    /// The caller must be a passive worker or a PASSIVE_LEVEL DDI in
    /// thread context. Never acquire under the node spinlock or at DPC.
    ///
    /// # Safety
    ///
    /// `self` must have been initialized with [`Self::init`] in nonpaged memory
    /// and remain live until the returned [`DispatchGuard`] is dropped on the same
    /// thread. Caller must be at `PASSIVE_LEVEL` without holding any spinlock.
    #[must_use]
    pub unsafe fn acquire(&self) -> Option<DispatchGuard<'_>> {
        unsafe { Self::acquire_resident(self) }
    }

    /// As [`Self::acquire`], but gives up after `timeout_ms` (`None` on a
    /// timeout as well). For callers that run under a deadline.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`Self::acquire`]: `self` must be initialized, resident
    /// in nonpaged memory for the guard's lifetime, and dropped on the acquiring thread.
    #[must_use]
    pub unsafe fn acquire_within(&self, timeout_ms: u32) -> Option<DispatchGuard<'_>> {
        let address: crate::nt::Pvoid = core::ptr::from_ref(self).cast_mut().cast();
        if SpinLock::current_irql() != crate::nt::PASSIVE_LEVEL {
            return None;
        }
        // Relative time in 100 ns units.
        let timeout: i64 = -(i64::from(timeout_ms) * 10_000);
        let status = unsafe { crate::nt::KeWaitForSingleObject(address, 0, 0, 0, &timeout) };
        // STATUS_ABANDONED transfers ownership; STATUS_TIMEOUT (0x102) does not.
        if status == 0x80 {
            unsafe { crate::nt::KeReleaseMutex(address, 0) };
        }
        (status == 0).then(|| DispatchGuard(address, core::marker::PhantomData))
    }

    /// The caller guarantees the same passive execution conditions as
    /// acquire(), and keeps this embedded KMUTEX at a fixed address for
    /// the guard lifetime. Do not retain a Rust borrow of an adapter
    /// field across callbacks that also access the adapter.
    ///
    /// # Safety
    ///
    /// `mutex` must point to a valid, nonpaged, [`Self::init`]-initialized
    /// `DispatchMutex` that remains resident at that address for lifetime `'a`
    /// (until the returned [`DispatchGuard`] is dropped on the same thread).
    #[must_use]
    pub unsafe fn acquire_resident<'a>(mutex: *const Self) -> Option<DispatchGuard<'a>> {
        // DispatchMutex is transparent over the native KMUTEX storage.
        let address = mutex.cast_mut().cast();
        if SpinLock::current_irql() != crate::nt::PASSIVE_LEVEL {
            return None;
        }
        let status =
            unsafe { crate::nt::KeWaitForSingleObject(address, 0, 0, 0, core::ptr::null()) };
        // A non-alertable kernel wait has no timeout. STATUS_ABANDONED
        // transfers ownership but the former owner's work is suspect.
        if status == 0x80 {
            unsafe { crate::nt::KeReleaseMutex(address, 0) };
        }
        (status == 0).then(|| DispatchGuard(address, core::marker::PhantomData))
    }
}

// A KMUTEX can be released only by the acquiring thread.
pub struct DispatchGuard<'a>(
    crate::nt::Pvoid,
    core::marker::PhantomData<&'a DispatchMutex>,
);
impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        unsafe { crate::nt::KeReleaseMutex(self.0, 0) };
    }
}

// D+50 in 140e1bb40 and 140e1bf60. A queued lock cannot be used
// interchangeably with the ordinary adapter spinlock.
pub struct QueuedSpinLock(UnsafeCell<KSpinLock>);

// SAFETY: NT serializes every access to this word as a queued lock.
unsafe impl Sync for QueuedSpinLock {}

impl QueuedSpinLock {
    pub const fn uninit() -> Self {
        Self(UnsafeCell::new(0))
    }
    /// Initialize once, after the device has reached its final address.
    ///
    /// # Safety
    ///
    /// Must be called once in nonpaged memory before any concurrent acquisition
    /// on `self`.
    pub unsafe fn init(&self) {
        unsafe { KeInitializeSpinLock(self.0.get()) };
    }
    /// The caller provides a distinct local for every acquisition.
    /// The borrow pins that slot until release at DISPATCH_LEVEL. The
    /// critical section must be resident, bounded and nonblocking.
    ///
    /// # Safety
    ///
    /// `self` must reside in nonpaged memory and have been initialized with
    /// [`Self::init`]. Caller must execute at `IRQL <= DISPATCH_LEVEL`, must not
    /// recursively acquire `self`, and must keep `handle` pinned until the
    /// returned [`QueuedGuard`] is dropped.
    #[must_use]
    pub unsafe fn acquire<'a>(
        &'a self,
        handle: &'a mut core::mem::MaybeUninit<crate::nt::KLockQueueHandle>,
    ) -> QueuedGuard<'a> {
        let ptr = handle.as_mut_ptr();
        unsafe { crate::nt::KeAcquireInStackQueuedSpinLock(self.0.get(), ptr) };
        QueuedGuard(ptr, core::marker::PhantomData)
    }
}

pub struct QueuedGuard<'a>(
    *mut crate::nt::KLockQueueHandle,
    core::marker::PhantomData<&'a mut crate::nt::KLockQueueHandle>,
);
impl Drop for QueuedGuard<'_> {
    fn drop(&mut self) {
        unsafe { crate::nt::KeReleaseInStackQueuedSpinLock(self.0) };
    }
}
