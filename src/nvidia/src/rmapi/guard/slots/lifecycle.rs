//! Global and per-adapter lock lifetime. Windows objects stay in their
//! owning platform. Only initialized handles may be disposed or signaled.
use super::{acquire, release, Record, Registry, Runtime, Slot, EMPTY};
use crate::rmapi::guard::registered;
use core::sync::atomic::Ordering::SeqCst;
use nv_win_abi::NvStatus;

/// The platform serializes manager construction and adapter lifecycle.
/// None selects the global object. Some(i) selects physical instance i.
/// Unpublished slot initialization must not overlap a live registration.
pub trait Lifecycle: Runtime {
    /// Exclusive access before global lock construction. Reset the
    /// platform's global handles as well. Per-device locks are separate.
    fn initializing(&mut self) -> &mut Registry;
    fn active(&self) -> u32;
    fn context_present(&self) -> bool;
    fn attached(&self) -> u32;
    fn present(&self, index: u32) -> bool;
    fn create_lock(&self, index: Option<u32>) -> bool;
    fn create_semaphore(&self, index: Option<u32>, initial: i32, limit: i32) -> bool;
    /// Consume the corresponding live handle, if any.
    fn destroy_lock(&self, index: Option<u32>);
    fn destroy_semaphore(&self, index: Option<u32>);
    fn has_semaphore(&self, index: Option<u32>) -> bool;
    fn set_unpublished(&self, index: Option<u32>, slot: Slot);
    fn count(&self, index: Option<u32>) -> i32;
    fn prepare_unlock(&self, acquired: u32);
}

fn construct(rt: &impl Lifecycle, index: Option<u32>) -> NvStatus {
    if !rt.create_lock(index) {
        return NvStatus(0x1a);
    }
    rt.set_unpublished(index, Slot::default());
    if !rt.create_semaphore(index, 0, i32::MAX) {
        rt.destroy_lock(index);
        return NvStatus(0x51);
    }
    rt.set_unpublished(index, Slot::available());
    NvStatus::OK
}

/// 140106C60. Clear in place to avoid creating a registry on the stack.
/// Pending notifications and instance locks lie beyond the cleared range.
pub fn initialize(rt: &mut impl Lifecycle) -> NvStatus {
    let r = rt.initializing();
    r.active = 0;
    r.secondary = 0;
    r.held = 0;
    r.conflict = 0;
    r.manager = Slot::default();
    r.entries.fill(Slot::default());
    r.history.fill(Record::default());
    r.cursor = 0;
    rt.shared().acquisition_time.store(0, SeqCst);
    rt.shared().held_time.store(0, SeqCst);
    construct(rt, None)
}

fn change(rt: &impl Lifecycle, index: u32, add: bool, mask: u32, caller: u64) {
    {
        let mut r = rt.enter();
        if add {
            r.active |= 1 << index
        } else {
            r.active &= !(1 << index)
        }
        r.record(Record {
            operation: if add { 3 } else { 4 },
            index: index as u16,
            caller,
            thread: rt.thread(),
            time: rt.now(),
            ..Record::default()
        });
    }
    // Even an empty acquisition visits the prerequisite service.
    rt.prepare_unlock(mask);
    release(rt, mask, None, caller);
}

/// 1401065D0. Acquire the old membership before publishing the new bit.
pub fn register(rt: &impl Lifecycle, index: u32, caller: u64) -> NvStatus {
    if index >= 32 {
        rt.diagnostic(0x19e);
        return NvStatus(0x1f);
    }
    if rt.active() & (1 << index) != 0 {
        rt.diagnostic(0x1a4);
        return NvStatus(0x40);
    }
    if !rt.context_present() {
        rt.diagnostic(0x1a8)
    }
    let slot = Some(index);
    let status = construct(rt, slot);
    if status != NvStatus::OK {
        return status;
    }
    let previous = rt.active();
    let taken = match acquire(rt, previous, caller) {
        Ok(bits) => bits,
        Err(EMPTY) => {
            if previous != 0 {
                rt.diagnostic(0x1d7)
            }
            0
        }
        Err(status) => {
            rt.destroy_semaphore(slot);
            rt.destroy_lock(slot);
            return status;
        }
    };
    change(rt, index, true, taken, caller);
    NvStatus::OK
}

fn drain(rt: &impl Lifecycle, index: Option<u32>) {
    if rt.has_semaphore(index) {
        while rt.count(index) <= 0 {
            rt.signal(index);
            // Intervening 140096590 has no side effects. Its result is unused.
            rt.wait(index);
        }
        rt.destroy_semaphore(index);
    }
    rt.set_unpublished(index, Slot::default());
}

/// 140106890. On acquisition failure leave the slot and both objects alone.
pub fn remove(rt: &impl Lifecycle, index: u32, caller: u64) {
    if index >= 32 {
        rt.diagnostic(0x21a);
        return;
    }
    if !rt.context_present() {
        rt.diagnostic(0x21d)
    }
    let mask = registered(rt.attached(), |i| rt.present(i));
    let taken = match acquire(rt, rt.active() & mask, caller) {
        Ok(bits) => bits,
        Err(EMPTY) => 0,
        Err(_) => return,
    };
    change(rt, index, false, taken, caller);
    drain(rt, Some(index));
    rt.destroy_lock(Some(index));
}

/// 140106BB0. Tear down the global lock before draining the extra slot.
pub fn teardown(rt: &mut impl Lifecycle) {
    if rt.active() != 0 {
        rt.diagnostic(0x12a);
        return;
    }
    rt.destroy_lock(None);
    drain(rt, None);
}
