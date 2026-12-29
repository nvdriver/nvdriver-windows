//! Hardware queues behind `Trial\HwQueues` (issue #153). Off by default:
//! with the value absent or zero nothing here is reached and the driver
//! reports what it reported before (no node takes hardware queues).
//!
//! Bit 0: `DxgkDdiCreateHwQueue`, `DxgkDdiDestroyHwQueue` and
//! `DxgkDdiSubmitCommandToHwQueue` keep their queues in
//! `nv_win_core::scheduler::hw_queue::Table` and log what Dxgkrnl passes.
//! Bits 1 and 2 request node advertisement and ring binding. Neither can
//! take effect until the driver can safely run and retire a queue.
//!
//! What stock does is known now (621.47 on GB202, 2026-12-26; the records
//! and rules are in `nv_win_core::scheduler::hw_queue_wire`): one channel
//! group per context, one channel per queue, the GPFIFO ring owned by user
//! mode, and a submit that writes only the channel's put index and the
//! doorbell. The queue DDIs validate and log those records here.
//!
//! BOUNDARY (not written; each keeps bit 1 unsafe on a card):
//! - the node list of the mode (no compute or clone nodes; compute work
//!   goes to node 0) and the context record user mode then sends;
//! - USERD from the per-GPU pool as stock does it (here: the driver's own
//!   page), the hardware channel id from the firmware (here: the token's
//!   low word), the group id and proof of the bound ring's actual size,
//!   the per-address-space mapping at `+5Ch` and the remaining reply
//!   fields (`+78h`, `+7Ch`, `+84h`); see wddm-hw-create.md;
//! - proof that the mapped vector fires for the queue on this GPU, the
//!   release of a queue's channel at destroy, `DxgkDdiResetHwEngine` /
//!   `DxgkDdiResumeHwEngine` and the type 0Ch fault report;
//! - the kick takes the firmware lock; stock kicks under a per-node
//!   spin lock.
use super::{DxgkInterface, Handle, NtStatusRaw, Pvoid, REGISTERED_INTERFACE};
use core::mem::{offset_of, size_of};
use nv_win_abi::wddm::DXGKDDI_INTERFACE_VERSION_WDDM2_6;
use nv_win_core::scheduler::hw_queue_wire::{may_advertise, Enablement};

pub(crate) const TRACK: u32 = 1;
pub(crate) const ADVERTISE: u32 = 2;
/// Bit 2: a tracked queue with a user-mode ring gets a channel in its
/// context's group, and its submissions write put and the doorbell.
pub(crate) const BIND: u32 = 4;
pub(super) const MASK: u32 = TRACK | ADVERTISE | BIND;

/// What a bound queue's table binding says: the executor's channel slot
/// of the context and the member slot of the queue in it.
pub(crate) const fn binding(channel: usize, member: usize) -> u32 {
    0x8000_0000 | (channel as u32 & 0xffff) << 8 | member as u32 & 0xff
}
pub(crate) const fn binding_parts(binding: u32) -> (usize, usize) {
    ((binding >> 8 & 0xffff) as usize, (binding & 0xff) as usize)
}

/// The hardware context, suspend/reset and ring teardown contracts remain open.
pub(super) const SUBMIT_READY: bool = false;

/// The node whose queues become hardware queues: the 3D engine's first
/// node. READ in 621.47 (`HANDOFF.md`, 2026-12-24): with hardware
/// scheduling "every queue of the graphics engine is a hardware queue on
/// node 0".
pub(crate) const NODE: u32 = 0;

#[repr(C)]
struct Feature {
    device: Handle,
    id: u32,
    enabled: u8,
    reserved: [u8; 3],
}

#[repr(C)]
struct Interface26 {
    prefix: DxgkInterface,
    intervening: [Pvoid; 38],
    is_feature_enabled: Option<unsafe extern "system" fn(*mut Feature) -> NtStatusRaw>,
}

const _: () = {
    assert!(offset_of!(Feature, id) == 8);
    assert!(offset_of!(Feature, enabled) == 12);
    assert!(size_of::<Feature>() == 16);
    assert!(offset_of!(Interface26, is_feature_enabled) == 0x1d0);
    assert!(size_of::<Interface26>() == 0x1d8);
};

/// Selected once per adapter start. Another adapter cannot grant permission.
#[derive(Clone, Copy, Default)]
pub(super) struct Mode {
    pub tracking: bool,
    pub enabled: bool,
}

impl Mode {
    /// # Safety
    /// PASSIVE_LEVEL, under StartDevice serialization, before publication.
    /// The interface covers its reported size and its callback is live.
    pub(super) unsafe fn start(
        interface: *const DxgkInterface,
        mask: u32,
        ready: bool,
        interrupts: &super::intr::State,
    ) -> Self {
        let prefix = unsafe { &*interface };
        let version = prefix.version.min(REGISTERED_INTERFACE);
        let requested = mask & MASK == MASK;
        // Calling back declares support to Windows. Do not query just to probe.
        let mut allowed = false;
        if ready
            && requested
            && version == DXGKDDI_INTERFACE_VERSION_WDDM2_6
            && prefix.size as usize >= size_of::<Interface26>()
            && !prefix.device_handle.is_null()
            && prefix.dxgk_cb_synchronize_execution.is_some()
            && prefix.dxgk_cb_notify_interrupt.is_some()
            && prefix.dxgk_cb_queue_dpc.is_some()
            && prefix.dxgk_cb_notify_dpc.is_some()
            && interrupts.covers(1 << NODE)
            && let Some(query) = unsafe { (*interface.cast::<Interface26>()).is_feature_enabled }
        {
            // 621.47 1418bc300..1418bc4b6, legacy +1d0h path (no +1e8h in 2.6).
            let mut feature = Feature {
                device: prefix.device_handle,
                id: 0, // DXGK_FEATURE_HWSCH
                enabled: 0,
                reserved: [0; 3],
            };
            let status = unsafe { query(&mut feature) };
            allowed = status >= 0 && feature.enabled == 1;
        }
        Self {
            tracking: mask & TRACK != 0,
            enabled: may_advertise(&Enablement {
                trial_advertise: requested,
                submit_ready: ready,
                feature_enabled: allowed,
                interface_version: version,
                gpu_mmu: true, // fill_node_metadata sets GpuMmuSupported on every node.
            }) && interrupts.set_hw_nodes(1 << NODE),
        }
    }

    pub(super) fn advertised(self, node: u32) -> bool {
        self.enabled && node == NODE
    }
}

/// The user-mode record of `DxgkDdiCreateHwQueue`. Only a null pointer
/// skips the record checks in 14191A220, even for zero length.
///
/// # Safety
/// `arg.p_private_driver_data` must be readable for
/// `arg.private_driver_data_size` bytes when it is not null (Dxgkrnl passes
/// a kernel copy).
pub(crate) unsafe fn queue_request(
    arg: &super::DxgkArgCreateHwQueue,
) -> Result<Option<nv_win_core::scheduler::hw_queue_wire::QueueRequest>, nv_win_abi::NvStatus> {
    let data = if arg.p_private_driver_data.is_null() {
        None
    } else {
        Some(unsafe {
            core::slice::from_raw_parts(
                arg.p_private_driver_data.cast::<u8>(),
                arg.private_driver_data_size as usize,
            )
        })
    };
    let request = nv_win_core::scheduler::hw_queue_wire::parse_queue_request(data)?;
    // 140e33d80 checks the base. Keep the whole ring below both private
    // PD1 slots, including the one a later preemption bind can populate.
    if request.is_some_and(|r| {
        r.user_ring() && r.ring_va + u64::from(r.ring_bytes) > crate::hw_exec::KMD_GFXP_VA_BASE
    }) {
        return Err(nv_win_abi::NvStatus::INVALID_ARGUMENT);
    }
    Ok(request)
}

/// The user-mode record of `DxgkDdiSubmitCommandToHwQueue`.
///
/// # Safety
/// As [`queue_request`], for `arg.dma_buffer_private_data`.
pub(crate) unsafe fn submission(
    arg: &super::DxgkArgSubmitCommandToHwQueue,
) -> Result<nv_win_core::scheduler::hw_queue_wire::Submission, nv_win_abi::NvStatus> {
    if arg.dma_buffer_private_data.is_null() {
        return Err(nv_win_abi::NvStatus::INVALID_ARGUMENT);
    }
    let data = unsafe {
        core::slice::from_raw_parts(
            arg.dma_buffer_private_data.cast::<u8>(),
            arg.dma_buffer_private_data_size as usize,
        )
    };
    nv_win_core::scheduler::hw_queue_wire::parse_submission(data)
}

#[cfg(test)]
#[path = "../../../tests/miniport/hwq.rs"]
mod tests;
