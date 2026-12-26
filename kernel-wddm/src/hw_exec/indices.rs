//! One per adapter in nonpaged storage. Keep the queue handle on this
//! stack frame until release, including the exhaustion path.
use crate::sync::QueuedSpinLock;
use nv_win_core::scheduler::indices::{Access, Bank, Operation, Table};

pub struct Indices {
    lock: QueuedSpinLock,
    table: Table,
}

impl Indices {
    /// The manager has reached its final address and is still private.
    pub(super) unsafe fn initialize(&mut self) {
        unsafe { self.lock.init() };
        self.table.reset();
    }
}
impl Access for Indices {
    fn change(&mut self, bank: Bank, op: Operation) -> Option<u32> {
        let mut handle = core::mem::MaybeUninit::uninit();
        // The adapter owner serializes manager access at <= DISPATCH_LEVEL.
        // No callback, wait or second lock occurs inside this region.
        let _guard = unsafe { self.lock.acquire(&mut handle) };
        self.table.change(bank, op)
    }
}
