//! Hardware queues behind `Trial\HwQueues` (issue #153). Off by default:
//! with the value absent or zero nothing here is reached and the driver
//! reports what it reported before (no node takes hardware queues).
//!
//! Bit 0: `DxgkDdiCreateHwQueue`, `DxgkDdiDestroyHwQueue` and
//! `DxgkDdiSubmitCommandToHwQueue` keep their queues in
//! `nv_win_core::scheduler::hw_queue::Table` and log what Dxgkrnl passes.
//! Bit 1: node 0 reports `ContextSchedulingSupported` in its metadata, which
//! is what makes Dxgkrnl create hardware queues.
//!
//! Each queue has a channel of its own and its submissions go through
//! [`run::Run`].
#[path = "hwq/run.rs"]
pub(crate) mod run;

use super::intr;
use core::sync::atomic::{AtomicBool, Ordering};
use nv_win_core::scheduler::hw_queue::{Progress, Table};

/// `Trial\HwQueues`, read at device start.
#[cfg(not(test))]
static MODE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cfg(test)]
std::thread_local! {
    // Independent adapters in parallel callback tests must not inherit another test's trial bits.
    static MODE: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

pub(crate) const TRACK: u32 = 1;
pub(crate) const ADVERTISE: u32 = 2;

/// Do not advertise until presentation and the scheduler contracts are implemented.
pub(crate) const SUBMIT_READY: bool = false;
// This is not a registry switch: failed release, quarantine and invalidation
// must be resolved before a GPU can safely retain references to queue memory.
const RESET_AND_INVALIDATION_READY: bool = false;
static CALLBACKS_READY: AtomicBool = AtomicBool::new(false);

/// Called once after DriverEntry constructs the table, before registration.
pub(crate) fn set_callbacks(table: &super::DriverInitializationData) {
    let queues = table.dxgk_ddi_create_hw_queue.is_some()
        && table.dxgk_ddi_destroy_hw_queue.is_some()
        && table.dxgk_ddi_submit_command_to_hw_queue.is_some()
        && table.dxgk_ddi_reset_hw_engine.is_some();
    let ready = callbacks_present(table.version, queues, &table._reserved_408_480);
    CALLBACKS_READY.store(ready, Ordering::Release);
}

fn callbacks_present(version: u32, queues: bool, scheduler: &[super::Pvoid; 15]) -> bool {
    version >= nv_win_abi::wddm::DXGKDDI_INTERFACE_VERSION_WDDM2_7
        && queues
        && [3, 4, 5, 6, 7, 8, 14]
            .into_iter()
            .all(|i| !scheduler[i].is_null())
}

/// The node whose queues become hardware queues: the 3D engine's first
/// node. READ in 621.47 (`HANDOFF.md`, 2026-12-24): with hardware
/// scheduling "every queue of the graphics engine is a hardware queue on
/// node 0".
pub(crate) const NODE: u32 = 0;

/// Channel owner key of the queue `handle`: what
/// `HwExecManager::ensure_channel_live` and `destroy_channel` take in place
/// of a context handle. Context handles count up from `0xC000_0001`, so the
/// two ranges do not meet.
pub(crate) const fn channel_key(handle: u32) -> u32 {
    0x4000_0000 | (handle & 0x3fff_ffff)
}

pub(crate) fn configure(value: Option<u32>) -> u32 {
    let mode = value.unwrap_or(0) & (TRACK | ADVERTISE);
    #[cfg(test)]
    MODE.set(mode);
    #[cfg(not(test))]
    MODE.store(mode, Ordering::Relaxed);
    mode
}

fn mode() -> u32 {
    #[cfg(test)]
    return MODE.get();
    #[cfg(not(test))]
    MODE.load(Ordering::Relaxed)
}

/// The queue DDIs use the table.
pub(crate) fn tracking() -> bool {
    mode() & TRACK != 0
}

/// `node` reports that it takes hardware queues.
pub(crate) fn advertised(node: u32) -> bool {
    advertised_in(
        mode(),
        SUBMIT_READY && CALLBACKS_READY.load(Ordering::Acquire) && RESET_AND_INVALIDATION_READY,
        node,
    )
}

/// Advertising without tracking would send Dxgkrnl to the old model of the
/// queue DDIs, so it needs both bits.
pub(crate) const fn advertised_in(mode: u32, ready: bool, node: u32) -> bool {
    ready && node == NODE && mode & (TRACK | ADVERTISE) == TRACK | ADVERTISE
}

/// Device start, after the vector table was read: marks the node for the
/// type `0Bh` notification. False leaves it unmarked, which is the case when
/// the node has no vector in the table (the table is only read with
/// `Trial\IntrCompletion` bit 0).
pub(crate) fn opt_in(advertised: bool, state: &intr::State) -> bool {
    advertised && state.set_hw_nodes(1 << NODE)
}

/// What the metadata of `node` says: hardware queues only where their
/// completion is announced. Otherwise Dxgkrnl would wait for a notification
/// that never comes.
pub(crate) fn reported(advertised: bool, state: &intr::State, node: u32) -> bool {
    advertised && state.has_hw_node(node)
}

/// The engine of `node` was reset: the work in flight on its queues is gone.
/// Returns how many queues lost work.
///
/// BOUNDARY: nothing is written to their progress fences and Dxgkrnl is not
/// told which values were lost; what stock does here is not read.
pub(crate) fn engine_lost(table: &mut Table, node: u32) -> usize {
    let mut out = [Progress {
        handle: 0,
        node: 0,
        value: 0,
    }; 8];
    let mut lost = 0;
    loop {
        let n = table.engine_reset(node, &mut out);
        lost += n;
        if n < out.len() {
            return lost;
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/miniport/hwq.rs"]
mod tests;
