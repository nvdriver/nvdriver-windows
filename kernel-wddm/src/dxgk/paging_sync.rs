//! Nonpaged notification events owned by the adapter and paging manager.
use crate::nt::{KEvent, KeInitializeEvent, KeSetEvent};
use core::cell::UnsafeCell;
use nv_win_core::paging::completion::Event;

pub(super) struct Events {
    pending: UnsafeCell<KEvent>,
    ready: UnsafeCell<KEvent>,
}

impl Events {
    /// Initialize once at the permanent adapter address before publication.
    pub(super) unsafe fn init(&mut self) {
        // SAFETY: both event objects are resident for the adapter lifetime.
        // 1418a47fd and 14194ab18 use NotificationEvent with distinct states.
        unsafe {
            KeInitializeEvent(self.pending.get(), 0, 0);
            KeInitializeEvent(self.ready.get(), 0, 1);
        }
    }

    /// 14194af83. Every dispatched operation re-arms the ready
    /// notification before releasing the paging manager mutex.
    pub(super) fn rearm(&self) {
        // SAFETY: resident notification event initialized in AddDevice.
        unsafe { crate::nt::KeClearEvent(self.ready.get()) };
    }

    pub(super) fn signal(&self, event: Event) {
        let target = match event {
            Event::Adapter => &self.pending,
            Event::Ready => &self.ready,
        };
        // SAFETY: retirement owns a live initialized adapter. 140e50410
        // sets the event at or below DISPATCH_LEVEL, without waiting.
        unsafe { KeSetEvent(target.get(), 0, 0) };
    }
}
