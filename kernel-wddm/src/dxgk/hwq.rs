//! Hardware queues behind `Trial\HwQueues` (issue #153). Off by default:
//! with the value absent or zero nothing here is reached and the driver
//! reports what it reported before (no node takes hardware queues).
//!
//! Bit 0: `DxgkDdiCreateHwQueue`, `DxgkDdiDestroyHwQueue` and
//! `DxgkDdiSubmitCommandToHwQueue` keep their queues in
//! `nv_win_core::scheduler::hw_queue::Table` and log what Dxgkrnl passes.
//! Bit 1: node 0 reports `ContextSchedulingSupported` in its metadata, which
//! is what makes Dxgkrnl create hardware queues. It is IGNORED while
//! [`SUBMIT_READY`] is false.
//!
//! BOUNDARY (not derived from stock yet, so not written): which channel a
//! queue submits on, how the queue's progress fence gets its value, and the
//! node list without the two software roles. Until then no queue is bound
//! and a submission to a tracked queue is refused before any register is
//! written.
use core::sync::atomic::{AtomicU32, Ordering};

/// `Trial\HwQueues`, read at device start.
static MODE: AtomicU32 = AtomicU32::new(0);

pub(crate) const TRACK: u32 = 1;
pub(crate) const ADVERTISE: u32 = 2;

/// False until a queue can be bound to a channel and its progress fence
/// written as stock does. While false the driver never tells Dxgkrnl that
/// a node takes hardware queues, whatever the registry says.
pub(crate) const SUBMIT_READY: bool = false;

/// The node whose queues become hardware queues: the 3D engine's first
/// node. READ in 621.47 (`HANDOFF.md`, 2026-12-24): with hardware
/// scheduling "every queue of the graphics engine is a hardware queue on
/// node 0".
pub(crate) const NODE: u32 = 0;

pub(crate) fn configure(value: Option<u32>) -> u32 {
    let mode = value.unwrap_or(0) & (TRACK | ADVERTISE);
    MODE.store(mode, Ordering::Relaxed);
    mode
}

/// The queue DDIs use the table.
pub(crate) fn tracking() -> bool {
    MODE.load(Ordering::Relaxed) & TRACK != 0
}

/// `node` reports that it takes hardware queues.
pub(crate) fn advertised(node: u32) -> bool {
    advertised_in(MODE.load(Ordering::Relaxed), SUBMIT_READY, node)
}

/// Advertising without tracking would send Dxgkrnl to the old model of the
/// queue DDIs, so it needs both bits.
pub(crate) const fn advertised_in(mode: u32, ready: bool, node: u32) -> bool {
    ready && node == NODE && mode & (TRACK | ADVERTISE) == TRACK | ADVERTISE
}

#[cfg(test)]
#[path = "../../../tests/miniport/hwq.rs"]
mod tests;
