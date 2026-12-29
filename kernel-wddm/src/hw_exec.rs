//! Live RTX 5090 (`GB202` / R620) hardware execution engine:
//! - Per-process Blackwell `GMMU_FMT_VERSION_3` 6-level wrapper (`PD4 -> PD3 -> WDDM PD2`)
//!   with a private 512 MiB window at `0x0000_00ff_e000_0000` (`PD2[3] -> PD1[511] -> PD0[0..256]`).
//! - Live GSP-RM `FERMI_VASPACE_A` (`0x90f1`, externally owned) + `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY` (`0x0080_1813`).
//! - Per-context live GSP-RM `KEPLER_CHANNEL_GROUP_A` (`0xa06c`) + `BLACKWELL_CHANNEL_GPFIFO_B` (`0xca6f`)
//!   + `BLACKWELL_COMPUTE_B` (`0xcec0`) / `BLACKWELL_B` (`0xce97`) / `BLACKWELL_DMA_COPY_B` (`0xcab5`).
//! - Hardware GPFIFO ring submission + 64-bit WFI semaphore release + BAR0 `0x00BB_0090` doorbell.
//!
//! Allocated exclusively in NonPagedPool to maintain `largest_stack <= 1024` and `simd_instructions == 0`.

pub mod indices;
pub mod primary;
mod private;
#[cfg(test)]
#[path = "../../tests/miniport/progress.rs"]
mod progress_tests;
mod release;

use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
use crate::gsp_session::{AllocReceipt, GspRuntimeSession};
use crate::klog;
use crate::nt::{
    ExAllocatePool2, ExFreePoolWithTag, KeDelayExecutionThread, KeQueryUnbiasedInterruptTime,
    NVWIN_POOL_TAG, POOL_FLAG_NON_PAGED,
};
use crate::pci::MappedBar0;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering};
use nv_win_abi::NvStatus;
use nv_win_core::channels::{GpEntry, HostFormat};
use nv_win_core::fifo::{NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, USERD_GP_GET, USERD_GP_PUT};
use nv_win_core::gpu::MmioAccess;
use nv_win_core::mmu::{encode_dual_pde0_v3, encode_pde_v3, Aperture, K4, V3_PDE_INVALID};
use nv_win_core::scheduler::publication::{Cache, Source};
use nv_win_core::wddm_state::{
    descriptor_route, gp_completion_offset, gp_fits, gp_progress, gp_slot_retired, gp_sync_offset,
    gr_page_entry, gr_vram_page_entry, kernel_channel_flags, split_gp_prefix, user_channel_flags,
    GpRoute, GpSync, GrBacking, GrBufferSpec, GrObjects, GrPartners, GrPromotion, GrRole,
    CTRL_INTERNAL_GR_CTXSW_PREEMPTION_BIND, CTRL_INTERNAL_GR_CTXSW_ZCULL_BIND, GFXP_BUFFERS,
    GP_CHANNELS, GP_LANES, GP_PRODUCER, GR_GLOBAL_COUNT, INLINE_ROUTES,
};
use private::Span;

pub const MAX_HW_VASPACES: usize = 64;
const _: () = assert!(MAX_HW_VASPACES <= u64::BITS as usize);
/// Channel slots of the adapter. Each WDDM context with a root page
/// table holds one. The slot index names the channel in the table only:
/// the addresses of a channel follow its two other slots below.
pub const MAX_HW_CHANNELS: usize = 256;
const _: () = assert!(MAX_HW_CHANNELS == u8::MAX as usize + 1);
const CHANNEL_MASK_WORDS: usize = MAX_HW_CHANNELS / 64;
const _: () = assert!(MAX_HW_CHANNELS.is_multiple_of(64));
/// Channels of one address space: the private window below has this many
/// fixed per-channel ranges (`MAIN` + `PATCH`, primary GP, fence).
pub const MAX_VA_CHANNELS: usize = 64;
pub const SLOT_RECORD_BYTES: usize = 24;
pub const VA_RECORD_BYTES: usize = 8;
/// Largest reply of `HwExecManager::slot_report`.
pub const SLOT_REPORT_MAX: usize =
    16 + MAX_HW_CHANNELS * SLOT_RECORD_BYTES + MAX_HW_VASPACES * VA_RECORD_BYTES;
/// Graphics channels whose `MAIN` (and ZCull) image has a video-memory
/// slot. A graphics channel beyond them keeps `MAIN` in system pages and
/// ZCull unbound, as a channel whose slot the firmware refuses does.
pub const MAX_FB_SLOTS: usize = 64;
const _: () = assert!(
    KMD_CH_GR_VA_BASE + MAX_VA_CHANNELS as u64 * KMD_CH_GR_STRIDE <= KMD_SIB_VA_BASE
        && KMD_PRIM_GP_VA_BASE + (MAX_VA_CHANNELS * GPFIFO_RING_BYTES) as u64
            <= KMD_UMD_PROVIDER_VA_BASE
        && KMD_VA_BASE + MAX_VA_CHANNELS as u64 * 0x2_0000 <= KMD_WINDOW_END
);

/// Private 512 MiB KMD GPU VA window inside 40-bit GPFIFO segment (`PD2[3] -> PD1[511] -> PD0[0..256]`):
/// - `0x0000_00ff_e000_0000..0x0000_00ff_e400_0000` (64 MiB): GPU-global GR context buffers
/// - `0x0000_00ff_e400_0000..0x0000_00ff_f400_0000` (256 MiB): 64 x 4 MiB fixed per-channel `MAIN` + `PATCH`
/// - `0x0000_00ff_f400_0000..0x0000_00ff_f800_0000` (64 MiB): 512 pooled 128 KiB auxiliary channel ranges
/// - `0x0000_00ff_f800_0000..0x0000_00ff_f900_0000` (16 MiB): 64 x 256 KiB primary GP slots
/// - `0x0000_00ff_f900_0000..0x0000_00ff_f901_0000` (64 KiB): dedicated per-VASpace UMD provider scratch (`+0xD90`)
/// - `0x0000_00ff_f920_0000..0x0000_00ff_ff80_0000` (102 MiB): per-channel GR ZCull context-switch images
/// - `0x0000_00ff_ff80_0000..0x0000_0100_0000_0000` (8 MiB): 64 x 128 KiB private fence and semaphore slots
pub const KMD_VA_BASE: u64 = 0x0000_00ff_ff80_0000;
const KMD_WINDOW_END: u64 = 0x0000_0100_0000_0000;
pub const KMD_GR_VA_BASE: u64 = 0x0000_00ff_e000_0000;
const KMD_CH_GR_VA_BASE: u64 = 0x0000_00ff_e400_0000;
const KMD_CH_GR_STRIDE: u64 = 0x0040_0000; // 4 MiB per channel (>= 0x377000 + 0x9000)
const KMD_SIB_VA_BASE: u64 = 0x0000_00ff_f400_0000;
const KMD_SIB_SLOT_STRIDE: u64 = 0x0002_0000;
const KMD_PRIM_GP_VA_BASE: u64 = 0x0000_00ff_f800_0000;
pub const KMD_UMD_PROVIDER_VA_BASE: u64 = 0x0000_00ff_f900_0000;
const KMD_UMD_PROVIDER_BYTES: usize = 0x1_0000;
/// Per-channel ZCull context-switch images. The stride follows the image
/// size reported by the firmware (`zcull_slot`). These are context pages
/// like `MAIN` and `PATCH`, so `Span` gives them the context encoding.
const KMD_ZCULL_VA_BASE: u64 = 0x0000_00ff_f920_0000;
const KMD_ZCULL_VA_END: u64 = KMD_VA_BASE;
/// The `KMD_*_FB_*` addresses are those of a 32 GiB board. `own_window` moves
/// them to where the driver's part starts on this board.
///
/// GR global buffers in local video memory (IDs 3..7).
const KMD_GR_FB_BASE: u64 = 0x0000_0007_8000_0000;
type PromotedGrCtx = (Option<DmaAllocation>, Option<DmaAllocation>, u64, u64, bool);
const KMD_GR_FB_END: u64 = 0x0000_0007_8400_0000;
/// Local video memory behind the ZCull images, directly above the GR
/// global reserve and outside the 30 GiB VidMm local segment. 621.47
/// builds the image's allocation record with segment selectors 1/1/1
/// (141923f39 record `+24h`, copied to private `+72h/+76h/+7Ah` at
/// 419249b5), which is the local segment. The window is used only while
/// it lies below the framebuffer length the firmware reports.
const KMD_ZCULL_FB_BASE: u64 = 0x0000_0007_8400_0000;
const KMD_ZCULL_FB_END: u64 = 0x0000_0007_8c00_0000;
const _: () = assert!(
    KMD_ZCULL_FB_BASE >= KMD_GR_FB_END
        && KMD_ZCULL_FB_BASE >= nv_win_core::segments::local_bytes(u64::MAX)
);
const _: () = assert!(
    KMD_ZCULL_VA_BASE >= KMD_UMD_PROVIDER_VA_BASE + KMD_UMD_PROVIDER_BYTES as u64
        && KMD_ZCULL_VA_BASE & 0x1f_ffff == 0
        && KMD_ZCULL_VA_END > KMD_ZCULL_VA_BASE
);
/// Local video memory behind the per-context `MAIN` images, directly above
/// the ZCull window: one slot of the per-channel address stride for each
/// channel index. 621.47 141923bb0 builds the `MAIN` record as it builds
/// the ZCull record, with segment selectors 1/1/1 (record `+24h = 1`), so
/// stock keeps this image in the local video-memory segment. The window is
/// used only while it lies below the framebuffer length the firmware
/// reports and inside BAR1.
const KMD_MAIN_FB_BASE: u64 = 0x0000_0007_8c00_0000;
/// Two 64 KiB pages the BAR1 self-test may overwrite at start, before
/// any channel exists: the first `MAIN` slot, which is zeroed again when
/// a channel takes it.
pub const BAR1_PROBE_FB: u64 = KMD_MAIN_FB_BASE;
const KMD_MAIN_FB_END: u64 = KMD_MAIN_FB_BASE + MAX_FB_SLOTS as u64 * KMD_CH_GR_STRIDE;
const _: () = assert!(
    KMD_MAIN_FB_BASE >= KMD_ZCULL_FB_END
        && KMD_MAIN_FB_BASE & (KMD_CH_GR_STRIDE - 1) == 0
        && KMD_MAIN_FB_END == 0x0000_0007_9c00_0000
);
/// Local video memory behind the BAR1 directories and tables, directly
/// above the `MAIN` window (`bar1::Bar1`): 4.4 MiB for a 32 GiB BAR1.
pub const KMD_BAR1_FB_BASE: u64 = KMD_MAIN_FB_END;
pub const KMD_BAR1_FB_END: u64 = KMD_BAR1_FB_BASE + 0x0080_0000;
/// Second private window, `PD2[3] -> PD1[510]`: the five graphics
/// preemption buffers of a graphics context (`EXP_GFXP_BIND`), one 64 MiB
/// range per context that has them. 621.47 keeps them behind `MAIN` in the
/// same allocation and mapping (1418df182, 141924d60); the bind takes
/// absolute addresses (140e725c0), so here they have a range of their own.
pub(crate) const KMD_GFXP_VA_BASE: u64 = 0x0000_00ff_c000_0000;
const KMD_GFXP_PD1_INDEX: usize = 510;
pub(crate) const GFXP_SLOT_STRIDE: u64 = 0x0400_0000;
pub(crate) const GFXP_VA_SLOTS: usize = 8;
/// Leaf tables of one range: 32 x 2 MiB.
pub(crate) const GFXP_SLOT_TABLES: usize = (GFXP_SLOT_STRIDE >> 21) as usize;
/// Local video memory behind those ranges, above the BAR1 tables and, like
/// the windows before it, used only below the framebuffer length the
/// firmware reports.
const KMD_GFXP_FB_BASE: u64 = 0x0000_0007_a000_0000;
const MAX_GFXP_FB_SLOTS: usize = 12;
const KMD_GFXP_FB_END: u64 = KMD_GFXP_FB_BASE + MAX_GFXP_FB_SLOTS as u64 * GFXP_SLOT_STRIDE;
const _: () = assert!(
    KMD_GFXP_FB_BASE >= KMD_BAR1_FB_END
        && KMD_GFXP_VA_BASE + GFXP_VA_SLOTS as u64 * GFXP_SLOT_STRIDE == KMD_GR_VA_BASE
        && (KMD_GFXP_VA_BASE >> 29) & 0x1ff == KMD_GFXP_PD1_INDEX as u64
        && KMD_GFXP_VA_BASE >> 38 == KMD_GR_VA_BASE >> 38
        && GFXP_VA_SLOTS <= 8
        && GFXP_VA_SLOTS * GFXP_SLOT_TABLES == 256
);
const _: () = assert!(
    nv_win_core::segments::division(0).own == KMD_GR_FB_BASE
        && KMD_BAR1_FB_END - KMD_GR_FB_BASE == nv_win_core::segments::OWN_BYTES
);

/// `base..end` of the 32 GiB layout on a board with `fb_bytes`, cut where the
/// driver's part ends. Empty or short when the window does not fit.
pub(crate) const fn own_window(base: u64, end: u64, fb_bytes: u64) -> (u64, u64) {
    let part = nv_win_core::segments::division(fb_bytes);
    let end = end - KMD_GR_FB_BASE + part.own;
    (
        base - KMD_GR_FB_BASE + part.own,
        if end < part.end { end } else { part.end },
    )
}
// These helpers take a checked channel index. Use the allocation
// geometry again when publishing the channel's tracking address.
fn primary_gp_base(slot: usize) -> u64 {
    KMD_PRIM_GP_VA_BASE + (slot * GPFIFO_RING_BYTES) as u64
}
fn private_pb_base(slot: usize) -> u64 {
    KMD_VA_BASE + (slot as u64) * 0x2_0000
}

const GR0_SIBLING_COUNT: usize = GP_PRODUCER + 1;
const _: () = assert!(GP_CHANNELS <= GP_PRODUCER + 1 && INLINE_ROUTES <= GP_PRODUCER + 1);
const AUX_VA_COUNT: usize =
    ((KMD_PRIM_GP_VA_BASE - KMD_SIB_VA_BASE) / KMD_SIB_SLOT_STRIDE) as usize;
const _: () = assert!(AUX_VA_COUNT == 512 && KMD_SIB_SLOT_STRIDE >= 0x19000);
const SIB_GPFIFO_RING_BYTES: usize = 0x8000; // 32 KiB = 4,096 GPFIFO entries per sibling
const SIB_GPFIFO_ENTRIES: u32 = (SIB_GPFIFO_RING_BYTES / 8) as u32;
const fn sibling_capacity(index: usize) -> u32 {
    if index == GP_PRODUCER {
        0x400
    } else {
        SIB_GPFIFO_ENTRIES
    }
}
const KMD_GR_PD0_START: usize = 0;
const KMD_GR_PT_SLOTS: usize = 256;
pub(crate) const KMD_PD2_INDEX: usize = (KMD_GR_VA_BASE >> 38) as usize;
const _: () = assert!(KMD_PD2_INDEX as u64 == nv_win_core::mmu::DRIVER_WINDOW.start >> 38);
const KMD_PD1_INDEX: usize = 511;

/// `NV_LITTER_NUM_SUBCTX` on Blackwell `GB202`: 64 x 4 KiB per-VEID subcontext headers appended to `MAIN`.
const GB202_SUBCTX_HEADER_BYTES: usize = 64 * 0x1000;

/// Per-channel GPFIFO ring size: `256 KiB` (`32,768` x `8 B` entries = `64` x `4 KiB` pages).
const GPFIFO_RING_BYTES: usize = 0x4_0000;
pub(crate) const GPFIFO_ENTRIES: u32 = (GPFIFO_RING_BYTES / 8) as u32;
const GPFIFO_MASK: u32 = GPFIFO_ENTRIES - 1;

/// RM class IDs verified against `NVIDIA/open-gpu-kernel-modules` `621.73.03` for `GB202` (RTX 5090).
const CLASS_FERMI_VASPACE_A: u32 = 0x90f1;
const CLASS_KEPLER_CHANNEL_GROUP_A: u32 = 0xa06c;
/// Context share (subcontext) of a channel group.
const CLASS_CONTEXT_SHARE: u32 = 0x9067;

/// `Trial\Timeslice` at device start; 0 when absent.
pub static TIMESLICE_TRIAL: AtomicU32 = AtomicU32::new(0);
/// `Trial\Hang` at device start; 1 admits `IOCTL_NV_ADMIN_FORCE_HANG`.
pub static HANG_TRIAL: AtomicU32 = AtomicU32::new(0);
/// Fault injection: scheduler node + 1 whose next submission is withheld
/// from the GPU; 0 when not armed. Set by `IOCTL_NV_ADMIN_FORCE_HANG`.
pub static HANG_ARMED: AtomicU32 = AtomicU32::new(0);

/// Fault injection: process id whose next `DxgkDdiSetRootPageTable` is
/// dropped; 0 when not armed. Set by `IOCTL_NV_ADMIN_FORCE_NO_ROOT`.
pub static ROOT_DROP_ARMED: AtomicU32 = AtomicU32::new(0);

/// Fault injection for work that is accepted and cannot be dispatched.
/// True when this root bind of process `pid` must be dropped: the context
/// gets no channel and is not marked, so its first submission is accepted
/// and the deferred dispatch finds no channel for it.
#[inline(never)]
pub fn trial_drop_root(pid: u32) -> bool {
    pid != 0
        && ROOT_DROP_ARMED
            .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
}

/// Fault injection for the timeout reset. True when the doorbell of this
/// channel must not be rung: the channel was muted before, or a forced
/// hang is armed for its node and this submission consumes it. The work
/// stays in the GPFIFO with GP_PUT ahead of GP_GET, as a channel that the
/// GPU never fetches. klog `TrialHang` (node, channel, GP_PUT).
#[inline(never)]
fn trial_mute(muted: &AtomicU32, node: u32, channel: u32, put: u32) -> bool {
    if muted.load(Ordering::Relaxed) != 0 {
        return true;
    }
    if HANG_ARMED
        .compare_exchange(node + 1, 0, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return false;
    }
    muted.store(1, Ordering::Relaxed);
    klog::record(
        b"TrialHang",
        u64::from(node),
        u64::from(channel),
        u64::from(put),
        0,
    );
    true
}
const CLASS_BLACKWELL_CHANNEL_GPFIFO_B: u32 = 0xca6f;
const CLASS_BLACKWELL_COMPUTE_B: u32 = 0xcec0;
const CLASS_BLACKWELL_B: u32 = 0xce97;
const CLASS_BLACKWELL_DMA_COPY_B: u32 = 0xcab5;
const CLASS_BLACKWELL_INLINE_TO_MEMORY: u32 = 0xcd40;
const CLASS_FERMI_TWOD_A: u32 = 0x902d;

/// RM control commands verified against `621.73.03` / `620.85.02`.
const CTRL_DMA_SET_PAGE_DIRECTORY: u32 = 0x0080_1813;
const CTRL_STATIC_KGR_GET_CTX_BUFS: u32 = 0x2080_0a32;
const CTRL_GPU_PROMOTE_CTX: u32 = 0x2080_012b;
const CTRL_GPU_EVICT_CTX: u32 = 0x2080_012c;
const CTRL_CHAN_STOP_CHANNEL: u32 = 0xa06f_0112;
const CTRL_CHAN_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0108;

/// Blackwell `GB202` PF VREG MMU TLB invalidate & L2 sysmem invalidate BAR0 offsets (`gb100/dev_vm.h`).
const BAR0_UFLUSH_FB_FLUSH: u32 = 0x0007_0000;
const BAR0_MMU_INVALIDATE: u32 = 0x00b8_30b0;
const BAR0_L2_SYSMEM_INVALIDATE: u32 = 0x00b8_0f10;
const BAR0_L2_SYSMEM_INVALIDATE_COMPLETED: u32 = 0x00b8_0f14;

/// Delegated GB202 flush sequence. The poll bounds limit CPU work.
/// Returning from this function does not certify hardware retirement.
/// Set whenever any CPU-virtual page table, private KMD mapping, or VASpace
/// root changes; cleared when `flush_tlb_gb202` performs a full `ALL_PDB | ALL_VA`
/// MMU TLB invalidation.
static PT_DIRTY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

#[inline]
pub fn mark_pt_dirty() {
    PT_DIRTY.store(true, Ordering::Release);
}

/// `Trial\Exp` at device start: the experiment mask, and whether
/// `IOCTL_NV_ADMIN_TRIAL` may change it while the device runs (only when
/// the experimenter created the value). Absent on an installed system.
/// `EXP` holds the mask as given; the driver acts on `exp_mask()`, in
/// which the layout bits of `EXP_DEFAULT_LAYOUT` are on unless the mask
/// has `EXP_OLD_LAYOUT`.
pub static EXP_ADMITTED: AtomicU32 = AtomicU32::new(0);
pub static EXP: AtomicU32 = AtomicU32::new(0);
pub use nv_win_core::wddm_state::{EXP_DEFAULT_LAYOUT, EXP_OLD_LAYOUT};
/// Submission without the cache-invalidate token wait.
pub const EXP_NO_SUBMIT_CACHE: u32 = 1;
/// Submission without the translation invalidate after a table change.
pub const EXP_NO_SUBMIT_TLB: u32 = 2;
/// The acquire entry of the main channel is published by the kick of the
/// main range that follows it, not by one of its own.
pub const EXP_ONE_MAIN_KICK: u32 = 4;

/// Group timeslices of 140e33f20 for channels created while the bit is set:
/// 4000 on a compute group (this bit), 125 on a graphics group (the next).
/// Same effect as `Trial\Timeslice` bits 0 and 1.
pub const EXP_TIMESLICE_COMPUTE: u32 = 0x10;
pub const EXP_TIMESLICE_GRAPHICS: u32 = 0x20;
/// The producer channel of an indexed submission is rung once: its
/// transition record is published by the doorbell of its list, which the
/// same call writes after the main range, not by one of its own.
pub const EXP_ONE_PRODUCER_KICK: u32 = 0x40;

/// Graphics preemption bind of 621.47 14198fcb2 (`2080_1211h`, flags 2,
/// mode 1 with the five per-context buffers) for graphics channels created
/// while the bit is set and while a buffer range is free.
pub const EXP_GFXP_BIND: u32 = 0x80;
/// Compute preemption form of 621.47 140e74250 (`2080_1211h`, flags 1) for
/// graphics channels created while the bit is set.
pub const EXP_COMPUTE_PREEMPT: u32 = 0x100;
/// With `EXP_COMPUTE_PREEMPT`: b = 1 of 140e74250 (`+5Ch` = 2).
pub const EXP_COMPUTE_PREEMPT_B: u32 = 0x200;
/// One channel group for the direct and the compute queue of a device.
/// A node-3 channel created while the bit is set gets an explicit context
/// share (class 9067h, flags 0, as 621.47 140e724a0 gives every graphics
/// context channel). A node-4 channel created while the bit is set, in an
/// address space that has such a node-3 channel, is allocated under that
/// channel's group on a context share of its own with flags 1 (the flags
/// 621.47 141916340 gives a queue with a non-zero index), instead of in a
/// group of its own. Stock does this only with hardware queues, where the
/// queues of one context are channels of one group; joining two software
/// scheduled contexts is this tree's layout, not stock's. The joined
/// channel gets the compute-queue objects and channel flags 10h (build
/// 2558: the firmware refuses the first graphics-engine object, 31h, of a
/// channel on a flags-1 share that has flags 0). On by default since 2562
/// (`EXP_DEFAULT_LAYOUT`).
pub const EXP_SHARED_GROUP: u32 = 0x400;
/// With `EXP_SHARED_GROUP`: the sibling channels name their context's
/// share too. Without it they name none, as on stock's software path,
/// where only the context channel passes one (621.47 140e70d00). On 2555
/// the firmware refused the compute object of a sibling that named the
/// share of its context channel (status 31h).
pub const EXP_SHARED_SIBLINGS: u32 = 0x1000;
/// With `EXP_SHARED_GROUP` and `EXP_SHARED_SIBLINGS`: the sibling channels
/// of a context name one share of their own with flags 1 instead of their
/// context channel's. On 2557 the firmware refused the compute object of a
/// sibling on the flags-0 share (status 31h); the sibling channels of an
/// indexed context are allocated with channel flag 10h, which 621.47
/// 140e7051a sets only for a type-2 queue with private flag bit 10, a
/// queue that 14191a3b0 puts on a flags-1 share.
pub const EXP_SIBLING_ASYNC_SHARE: u32 = 0x4000;
// 800h, 2000h, 8000h, 1_0000h and 2_0000h were diagnostic variants of the
// shared group in builds 2554 to 2561 (full object set on the joined
// channel, group without an address space, sibling bound first, sibling
// with plain flags, joined channel with sibling flags). They are removed:
// the bits do nothing.
/// Test of the release path: the first sibling channel of a context built
/// while the bit is set is requested with a class the firmware does not
/// have, so the context's channel stays half built (promoted, bound, never
/// enabled) until its context is destroyed.
pub const EXP_REFUSE_SIBLING: u32 = 0x4_0000;
/// Test of the release path: the compute object of a node-4 channel built
/// while the bit is set is requested with a class the firmware does not
/// have, so the channel stays allocated without its objects.
pub const EXP_REFUSE_OBJECT: u32 = 0x8_0000;
/// The class both tests ask for.
const CLASS_REFUSED: u32 = 0xdead;
/// The sibling channels of a context are all built with its channel, as
/// builds up to 2613 did. Clear (the default): a context without the
/// indexed producer gets its channel only, and a sibling channel is built
/// by the first submission that writes to it (`materialize_members`).
/// Issue #279: the two sibling channels of a D3D12 queue cost about 11 ms
/// of its creation, also for a queue that never writes to them.
pub const EXP_EAGER_SIBLINGS: u32 = 0x1000_0000;

/// The members of `members` that are left for their first use: all of
/// them for a context without the indexed producer (bit 0), none with it
/// (the producer is written by every submission and is built before the
/// attached channels, 0x141983625), none under `EXP_EAGER_SIBLINGS`, and
/// none while the release test refuses the first sibling at creation.
pub fn lazy_members(members: u32, mask: u32) -> u32 {
    if members & 1 != 0 || mask & (EXP_EAGER_SIBLINGS | EXP_REFUSE_SIBLING) != 0 {
        0
    } else {
        members
    }
}

/// Outcome of `materialize_members`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Materialized {
    /// Every member asked for is built (or none was left to build).
    Ready,
    /// A member could not be built. It is not asked for again: a
    /// submission that writes to it is rejected.
    Failed,
}

#[cfg(test)]
std::thread_local! {
    /// The mask as given for the tests of one thread, instead of `EXP`.
    pub(crate) static EXP_GIVEN: core::cell::Cell<Option<u32>> =
        const { core::cell::Cell::new(None) };
}

/// The mask the driver acts on (`wddm_state::effective_exp`).
#[inline]
pub fn exp_mask() -> u32 {
    #[cfg(test)]
    if let Some(given) = EXP_GIVEN.get() {
        return nv_win_core::wddm_state::effective_exp(given);
    }
    nv_win_core::wddm_state::effective_exp(EXP.load(Ordering::Relaxed))
}
/// Test of the safety watchdog (`dxgk::oc`): the watchdog runs as if a setting were away
/// from its default, with the thresholds of `Trial\OcBackOffC` and `Trial\OcStopC`.
pub const EXP_OC_WATCHDOG_TEST: u32 = 0x400_0000;

/// `DxgkDdiSetPowerState` to D3 for a shutdown or restart only records the
/// state, as before, and leaves GSP-RM running. Without the bit GSP-RM is
/// unloaded there, as stock does. For a paired restart series.
pub const EXP_NO_SHUTDOWN_UNLOAD: u32 = 0x100_0000;

/// The original #285 control mask still disables both experiments.
pub const EXP_NO_REPLY_SPIN: u32 = 0x800_0000;
pub const EXP_REPLY_SPIN: u32 = 0x2000_0000;
pub const EXP_IDLE_WAKE: u32 = 0x4000_0000;

/// Read the live opt-in and the old veto from the same mask snapshot.
#[inline]
pub fn wait_trial(bit: u32) -> bool {
    exp_mask() & (EXP_NO_REPLY_SPIN | bit) == bit
}

#[inline]
pub fn exp(bit: u32) -> bool {
    exp_mask() & bit != 0
}

/// What is known of a graphics preemption bind after its control call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GfxpBind {
    /// The firmware confirmed it: the group names the buffers.
    Bound,
    /// The firmware answered with a refusal: the group does not name them.
    Refused,
    /// No confirmed reply. The firmware may have taken the request, so the buffers
    /// are treated as named until the channel's release is confirmed.
    Unknown,
}

#[inline]
pub(crate) fn gfxp_bind_outcome(reply: Result<NvStatus, NvStatus>) -> GfxpBind {
    match reply {
        Ok(NvStatus::OK) => GfxpBind::Bound,
        Ok(_) => GfxpBind::Refused,
        Err(_) => GfxpBind::Unknown,
    }
}

/// Diagnostic counters read by `IOCTL_NV_ADMIN_TRIAL`.
pub const TRIAL_COUNTERS: usize = 24;
pub static TRIAL_COUNT: [AtomicU32; TRIAL_COUNTERS] = [const { AtomicU32::new(0) }; TRIAL_COUNTERS];
pub const TC_SUBMIT_CACHE: usize = 0;
pub const TC_SUBMIT_TLB: usize = 1;
pub const TC_RETIRE: usize = 2;
pub const TC_KICK: usize = 3;
pub const TC_SUBMIT_SKIPPED: usize = 4;
/// Allocations by requested cache mode (4 counters), then by kept mode.
pub const TC_ATTR: usize = 5;
pub const TC_KEPT: usize = 9;
/// Submissions whose acquire entry on the main channel got a doorbell of
/// its own, and those where `EXP_ONE_MAIN_KICK` left it to the main range.
pub const TC_ACQUIRE_KICK: usize = 13;
pub const TC_ACQUIRE_FOLDED: usize = 14;
/// Indexed submissions published, and doorbells by site: the producer's
/// transition record, a sibling's range, the main range, the producer's
/// list, the main range of a submission without a resident list; then the
/// transition records `EXP_ONE_PRODUCER_KICK` left to the list's doorbell.
/// `TC_KICK` stays the sum of the first four and the acquire doorbells.
pub const TC_SUB_INDEXED: usize = 15;
pub const TC_KICK_PRODUCER_SYNC: usize = 16;
pub const TC_KICK_SIBLING: usize = 17;
pub const TC_KICK_MAIN: usize = 18;
pub const TC_KICK_PRODUCER_LIST: usize = 19;
pub const TC_KICK_INLINE: usize = 20;
pub const TC_SYNC_FOLDED: usize = 21;

#[inline]
pub fn trial_count(i: usize) {
    TRIAL_COUNT[i].fetch_add(1, Ordering::Relaxed);
}

/// Full invalidates by call site: key = source line | file tag << 16.
pub const FLUSH_SITES: usize = 32;
pub static FLUSH_SITE_KEY: [AtomicU32; FLUSH_SITES] = [const { AtomicU32::new(0) }; FLUSH_SITES];
pub static FLUSH_SITE_COUNT: [AtomicU32; FLUSH_SITES] = [const { AtomicU32::new(0) }; FLUSH_SITES];

fn count_flush_site(at: &core::panic::Location<'_>) {
    let file = at.file().as_bytes();
    let tag = file.len().checked_sub(7).map_or(0, |i| u32::from(file[i]));
    let key = (tag << 16) | (at.line() & 0xffff);
    for (k, n) in FLUSH_SITE_KEY.iter().zip(FLUSH_SITE_COUNT.iter()) {
        let seen = k.load(Ordering::Relaxed);
        if seen == key
            || (seen == 0
                && k.compare_exchange(0, key, Ordering::AcqRel, Ordering::Relaxed)
                    .map_or_else(|other| other == key, |_| true))
        {
            n.fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
}

/// Invalidates SysMem lines in the GB202 L2 cache without nuking the MMU TLB
/// when no page tables have changed since the last full `flush_tlb_gb202`.
#[inline(never)]
pub fn flush_l2_sysmem_gb202(bar0: &mut impl MmioAccess) {
    fence(Ordering::SeqCst);
    let wait = nv_win_core::mmu::progress::Progress::new(bar0.read32(BAR0_L2_SYSMEM_INVALIDATE));
    for _ in 0..50_000 {
        if !wait.pending(bar0.read32(BAR0_L2_SYSMEM_INVALIDATE_COMPLETED)) {
            break;
        }
        core::hint::spin_loop();
    }
    fence(Ordering::SeqCst);
}

/// Flushes full MMU TLB + L2 SysMem when page tables changed (`PT_DIRTY`),
/// otherwise only invalidates L2 SysMem lines for CPU-written SysMem pushbuffers.
#[inline(never)]
#[track_caller]
pub fn flush_for_submit_gb202(bar0: &mut impl MmioAccess) {
    let mask = exp_mask();
    if PT_DIRTY.load(Ordering::Acquire) && mask & EXP_NO_SUBMIT_TLB == 0 {
        PT_DIRTY.store(false, Ordering::Release);
        trial_count(TC_SUBMIT_TLB);
        flush_tlb_gb202(bar0);
    } else if mask & EXP_NO_SUBMIT_CACHE == 0 {
        trial_count(TC_SUBMIT_CACHE);
        flush_l2_sysmem_gb202(bar0);
    } else {
        trial_count(TC_SUBMIT_SKIPPED);
        fence(Ordering::SeqCst);
    }
}

/// One invalidate at a time: the trigger write and its busy poll are one
/// handshake on a single register. The host aperture DDIs run it under
/// `bar1_mutex` only, the submit and channel paths under the GSP owner, so
/// without this lock a second trigger can land while the first is pending
/// and its caller then reads the first one's completion as its own.
static TLB_LOCK: crate::sync::SpinLock = crate::sync::SpinLock::uninit();
/// Diagnostic: a caller that found another invalidate in flight.
static TLB_BUSY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static TLB_OVERLAPS: AtomicU32 = AtomicU32::new(0);

/// IRQL <= DISPATCH_LEVEL.
#[inline(never)]
#[track_caller]
pub fn flush_tlb_gb202(bar0: &mut impl MmioAccess) {
    count_flush_site(core::panic::Location::caller());
    if TLB_BUSY.load(Ordering::Acquire) {
        let n = TLB_OVERLAPS.fetch_add(1, Ordering::Relaxed);
        if n < 8 {
            crate::klog::record(b"TlbOverlap", u64::from(n), 0, 0, 0);
        }
    }
    // SAFETY: a zeroed KSPIN_LOCK is an initialized one; IRQL <= DISPATCH_LEVEL.
    let _serial = unsafe { TLB_LOCK.lock_raise_to_dpc() };
    TLB_BUSY.store(true, Ordering::Release);
    flush_tlb_gb202_locked(bar0);
    TLB_BUSY.store(false, Ordering::Release);
}

/// The invalidate that precedes the release of pages whose entries were
/// just written invalid. `true` only when the hardware reported it done:
/// the first pass lets the cache lines of the changed tables go, the
/// second must end with the trigger clear, not skipped, and the cache
/// invalidate complete. IRQL <= DISPATCH_LEVEL.
#[inline(never)]
pub fn retire_translations_gb202(bar0: &mut impl MmioAccess) -> bool {
    // SAFETY: a zeroed KSPIN_LOCK is an initialized one; IRQL <= DISPATCH_LEVEL.
    let _serial = unsafe { TLB_LOCK.lock_raise_to_dpc() };
    TLB_BUSY.store(true, Ordering::Release);
    trial_count(TC_RETIRE);
    flush_tlb_gb202_locked(bar0);
    let done = flush_tlb_gb202_locked(bar0);
    TLB_BUSY.store(false, Ordering::Release);
    done
}

/// Returns whether both the translation invalidate and the cache
/// invalidate were seen complete within the local bounds.
///
/// Stops immediately and returns `false` on `u32::MAX` reads of `BAR0_UFLUSH_FB_FLUSH`
/// or `BAR0_MMU_INVALIDATE` (GPU lost / PCIe master-abort) so `DISPATCH_LEVEL` spinlocks
/// never burn hundreds of thousands of master-abort reads during surprise removal.
#[inline(never)]
fn flush_tlb_gb202_locked(bar0: &mut impl MmioAccess) -> bool {
    PT_DIRTY.store(false, Ordering::Release);
    fence(Ordering::SeqCst);
    // Drain posted BAR1 PCIe writes into FB/L2 (NV_UFLUSH_FB_FLUSH = 0x0007_0000).
    bar0.write32(BAR0_UFLUSH_FB_FLUSH, 1);
    let mut fb_spins = 0u32;
    loop {
        let v = bar0.read32(BAR0_UFLUSH_FB_FLUSH);
        if v == u32::MAX {
            fence(Ordering::SeqCst);
            return false;
        }
        if (v & 0x3) == 0 || fb_spins >= 50_000 {
            break;
        }
        core::hint::spin_loop();
        fb_spins += 1;
    }
    let mut attempt = 0u32;
    let mut translated = false;
    while attempt < 2 {
        let mut spins = 0u32;
        loop {
            let v = bar0.read32(BAR0_MMU_INVALIDATE);
            if v == u32::MAX {
                fence(Ordering::SeqCst);
                return false;
            }
            if (v & 0x8000_0000) == 0 || spins >= 100_000 {
                break;
            }
            core::hint::spin_loop();
            spins += 1;
        }
        // TRIGGER(31) | ACK_GLOBALLY(7) | SYS_MEMBAR(6) | ALL_PDB(1) | ALL_VA(0) = 0x8000_00c3
        bar0.write32(BAR0_MMU_INVALIDATE, 0x8000_00c3);
        let mut status = bar0.read32(BAR0_MMU_INVALIDATE);
        spins = 0;
        while (status & 0x8000_0000) != 0 && spins < 100_000 {
            if status == u32::MAX {
                fence(Ordering::SeqCst);
                return false;
            }
            core::hint::spin_loop();
            status = bar0.read32(BAR0_MMU_INVALIDATE);
            spins += 1;
        }
        if status == u32::MAX {
            fence(Ordering::SeqCst);
            return false;
        }
        // Retry once if HW reported SKIPPED (bit 30).
        if (status & 0x4000_0000) == 0 {
            translated = (status & 0x8000_0000) == 0;
            break;
        }
        attempt += 1;
    }
    // This path still has a local spin bound. It has no RM deadline
    // or device-state provider. Share only the verified read predicate.
    let wait = nv_win_core::mmu::progress::Progress::new(bar0.read32(BAR0_L2_SYSMEM_INVALIDATE));
    let mut cached = false;
    for _ in 0..50_000 {
        if !wait.pending(bar0.read32(BAR0_L2_SYSMEM_INVALIDATE_COMPLETED)) {
            cached = true;
            break;
        }
        core::hint::spin_loop();
    }
    fence(Ordering::SeqCst);
    translated && cached
}

/// Engine types (`NV2080_ENGINE_TYPE_*`, `621.73.03`).
const ENGINE_GR0: u32 = 1;

/// `NV_ADDRESS_SPACE` / `NV_MEMORY_*` (`621.73.03`).
const ADDR_SYSMEM: u32 = 1;
const NV_MEMORY_CACHED: u32 = 0;

/// Per-WDDM-process hardware VASpace wrapping WDDM's 47-bit `PD2` under `PD4[0] -> PD3[0]`.
pub struct HwVaSpace {
    paging: primary::Source,
    paging_backing: primary::Backing,
    paging_aliases_mapped: bool,
    pub in_use: bool,
    pub root_pd2_pa: u64,
    pub root_ap: Aperture,
    pub gsp_vaspace_handle: u32,
    rm_client: u32,
    rm_device: u32,
    uncertain_owner: bool,
    pub pd_bound: bool,
    pub pd4_dma: Option<DmaAllocation>,
    pub pd3_dma: Option<DmaAllocation>,
    pub kmd_pd1_dma: Option<DmaAllocation>,
    pub kmd_pd0_dma: Option<DmaAllocation>,
    pub kmd_pt_dma: Option<DmaAllocation>,
    /// Dedicated 64 KiB UMD provider scratch backing mapped at `KMD_UMD_PROVIDER_VA_BASE`.
    pub umd_provider_dma: Option<DmaAllocation>,
    // Fixed private aliases: reserved while a channel has the slot and
    // until its mappings are withdrawn (`settle_private`).
    private: [Option<private::Reservation>; MAX_VA_CHANNELS],
    auxiliary: [u64; AUX_VA_COUNT / 64],
    /// Lazy 4 KiB leaf tables covering the private 512 MiB window.
    pub kmd_gr_pts: [Option<DmaAllocation>; KMD_GR_PT_SLOTS],
    /// Mapped GPU VAs for the 8 GPU-global GR context buffers inside this VASpace.
    pub global_gr_vas: [u64; GR_GLOBAL_COUNT],
    /// Next free 64 KiB-aligned GPU VA inside `KMD_GR_VA_BASE..KMD_VA_BASE`.
    pub next_gr_va: u64,
    /// Directory of the graphics preemption window (`KMD_GFXP_VA_BASE`),
    /// the leaf tables of each of its ranges, and the ranges in use.
    gfxp_pd0: Option<DmaAllocation>,
    gfxp_pts: [Option<DmaAllocation>; GFXP_VA_SLOTS],
    gfxp_used: u8,
}

impl HwVaSpace {
    // An RM allocation can outlive its Windows root. Retain the original
    // owner for FREE, but never use a detached or unbound slot for work.
    fn attached(&self) -> bool {
        self.owned_by(self.rm_client, self.rm_device)
            && self.pd_bound
            && self.root_pd2_pa != 0
            && self.root_pd2_pa & 4095 == 0
            && self.root_ap == Aperture::SystemCoherent
    }
}

/// GPU-wide global GR context buffer descriptors & DMA allocations (`GB202` `bClientRmAllocatedCtxBuffer`).
pub struct GrGlobalCtx {
    pub queried: bool,
    pub initialized: u16,
    pub main_size: usize,
    pub patch_size: usize,
    /// The firmware refused a `MAIN` image described as video memory.
    /// Later channels keep `MAIN` in system pages.
    pub main_fb_refused: bool,
    /// Per-context ZCull context-switch image. Size zero means the
    /// firmware reports none and no channel binds one.
    pub zcull: GrBufferSpec,
    /// Raw size and alignment of the five graphics preemption buffers.
    pub gfxp: [(u64, u64); GFXP_BUFFERS],
    pub specs: [GrBufferSpec; GR_GLOBAL_COUNT],
    pub bufs: [Option<DmaAllocation>; GR_GLOBAL_COUNT],
    pub vram_pa: [u64; GR_GLOBAL_COUNT],
}

impl GrGlobalCtx {
    fn backing(&self, index: usize) -> Option<(u64, u64)> {
        let spec = self.specs[index];
        if self.vram_pa[index] != 0 {
            return Some((self.vram_pa[index], spec.size as u64));
        }
        let d = self.bufs[index].as_ref()?;
        Some((
            spec.aligned_base(d.phys_addr(), d.size())?,
            spec.size as u64,
        ))
    }

    fn is_vram(&self, index: usize) -> bool {
        self.vram_pa[index] != 0
    }

    fn ready(&self) -> bool {
        self.main_size > 0
            && self
                .specs
                .iter()
                .enumerate()
                .all(|(i, s)| s.size == 0 || self.backing(i).is_some())
    }
}

/// Atomic 32-bit fence slot with an explicit validity bit (bit 32).
/// Neither `0` nor any other 32-bit fence ID is reserved for the idle or
/// unobserved state. When `FENCE_VALID == 0`, the low 32 bits may hold a
/// seeded baseline (`first_fence - 1`) for wrap-safe modular deltas before
/// the first GPU observation arrives.
pub const FENCE_VALID: u64 = 1 << 32;

#[repr(transparent)]
pub struct FenceSlot(AtomicU64);

impl FenceSlot {
    #[inline]
    pub fn clear(&self) {
        self.0.store(0, Ordering::Release);
    }

    #[inline]
    pub fn store(&self, fence: u32, order: Ordering) {
        self.0.store(FENCE_VALID | u64::from(fence), order);
    }

    #[inline]
    pub fn seed_unobserved(&self, baseline: u32) {
        self.0.store(u64::from(baseline), Ordering::Release);
    }

    #[inline]
    pub fn load(&self, order: Ordering) -> Option<u32> {
        let raw = self.0.load(order);
        (raw & FENCE_VALID != 0).then_some(raw as u32)
    }

    #[inline]
    pub fn load_raw(&self, order: Ordering) -> u64 {
        self.0.load(order)
    }

    #[inline]
    pub fn store_raw(&self, raw: u64, order: Ordering) {
        self.0.store(raw, order);
    }

    #[inline]
    pub fn compare_exchange_raw(
        &self,
        current: u64,
        new: u64,
        success: Ordering,
        failure: Ordering,
    ) -> Result<u64, u64> {
        self.0.compare_exchange(current, new, success, failure)
    }

    #[inline]
    pub fn clear_if(&self, fence: u32) {
        let _ = self.0.compare_exchange(
            FENCE_VALID | u64::from(fence),
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Sibling hardware channel (`subctx 1..7`) inside a `GR0` TSG for concurrent multi-PB execution.
pub struct SiblingChannel {
    pub ready: bool,
    pub chan_handle: u32,
    pub compute_handle: u32,
    pub gr3d_handle: u32,
    pub twod_handle: u32,
    pub i2m_handle: u32,
    pub i2m_class: u32,
    pub grce_handle: u32,
    pub work_submit_token: u32,
    pub gp_put: u32,
    /// Entries of a GPFIFO ring that user mode owns (a hardware queue,
    /// `Trial\HwQueues`); 0 for the driver's own ring. For such a member
    /// `gpfifo_va` is the user-mode ring and the driver writes only the
    /// put index and the doorbell: no entry, no fence, no object binding.
    pub user_ring: u32,
    pub gpfifo_va: u64,
    pub fence_pb_va: u64,
    pub sem_va: u64,
    pub submitted_fence: FenceSlot,
    pub sem_cpu_va: AtomicU64,
    pub instance_dma: Option<DmaAllocation>,
    pub userd_dma: Option<DmaAllocation>,
    pub mthdbuf_dma: Option<DmaAllocation>,
    pub gpfifo_dma: Option<DmaAllocation>,
    pub fence_pb_dma: Option<DmaAllocation>,
    pub sem_dma: Option<DmaAllocation>,
}

impl SiblingChannel {
    /// Arm a sibling target fence before ringing its doorbell. When the
    /// sibling has no pending target, seed its semaphore to `fence_id - 1`
    /// so a stale zero can never falsely satisfy a wrapped or high-half fence.
    pub fn arm_fence(&self, fence_id: u32) {
        if self.submitted_fence.load(Ordering::Acquire).is_none() {
            let va = self.sem_cpu_va.load(Ordering::Acquire);
            if va != 0 {
                unsafe { ptr::write_volatile(va as *mut u64, u64::from(fence_id.wrapping_sub(1))) };
                fence(Ordering::SeqCst);
            }
        }
        self.submitted_fence.store(fence_id, Ordering::Release);
    }
}

/// Per-WDDM-context live GSP-RM Blackwell hardware channel.
pub struct HwChannel {
    primary: primary::Queue,
    owner: release::Owner,
    software_handle: u32,
    pub in_use: bool,
    pub ready: bool,
    pub context_handle: u32,
    pub node_ordinal: u32,
    pub vaspace_idx: usize,
    /// Slot of the channel in its address space: it fixes the channel's
    /// private addresses and indexes `HwVaSpace::private`.
    pub va_slot: usize,
    /// Video-memory slot of a graphics channel's `MAIN` and ZCull images,
    /// plus one. Zero: the channel has none.
    fb_slot_tag: u8,
    /// Process that created the context (`IOCTL_NV_ADMIN_CHANNELS`).
    pub owner_pid: u32,
    /// Submissions the channel has taken (same report).
    pub submissions: AtomicU32,
    pub tsg_handle: u32,
    /// The channel's context share (class 9067h) under `tsg_handle`.
    /// Zero: the channel was allocated without one.
    pub share_handle: u32,
    /// The share of this channel's sibling channels under `tsg_handle`
    /// (`EXP_SIBLING_ASYNC_SHARE`). Zero: none.
    pub sib_share_handle: u32,
    /// Slot, plus one, of the channel that owns `tsg_handle` when this
    /// channel joined another context's group. Zero: the group is its own.
    pub guest_of: u16,
    /// The context of this channel is destroyed, but channels of other
    /// contexts are still in its group. The slot holds the group and what
    /// belongs to it (the context images, the preemption buffers, the
    /// video-memory slot) until the last of them is released; nothing of
    /// it has been stopped or freed in RM. `context_handle` is zero.
    pub orphan: bool,
    /// A holder (`orphan`) whose own work was unfinished when its context
    /// was destroyed and whose STOP did not succeed. Its fences are
    /// cleared, so this is what keeps it visible to the timeout path: the
    /// adapter counts as busy and the reset releases the whole group.
    pub holder_stuck: bool,
    /// A holder whose channels were stopped when its context was destroyed
    /// (`HwOrphStop`). The release does not stop them a second time.
    holder_stopped: bool,
    /// An enable was sent for this channel, whatever the reply. Until then
    /// the channel has never been on a runlist (`release_plan`).
    enable_sent: bool,
    rm_client: u32,
    pub chan_handle: u32,
    pub compute_handle: u32,
    pub gr3d_handle: u32,
    pub i2m_handle: u32,
    pub twod_handle: u32,
    pub copy_handle: u32,
    pub work_submit_token: u32,
    /// CA6F reply +8C. This value is separate from the host Device
    /// channel list and must never be used as a completion signal.
    pub class_output: u32,
    pub gp_put: u32,
    pub gpfifo_va: u64,
    pub fence_pb_va: u64,
    pub sem_va: u64,
    pub main_ctx_va: u64,
    pub patch_ctx_va: u64,
    /// Mapped ZCull image. Zero while no image is mapped.
    pub zcull_ctx_va: u64,
    /// The firmware accepted the separate-buffer bind for `zcull_ctx_va`.
    pub zcull_bound: bool,
    /// Range of the graphics preemption buffers in the address space and
    /// in video memory, each plus one. Zero: none.
    gfxp_va_tag: u8,
    gfxp_fb_tag: u8,
    /// The firmware accepted the graphics preemption bind.
    pub gfxp_bound: bool,
    pub pb0_ring_base: u64,
    pub last_gp_count: AtomicU32,
    pub last_gp0: AtomicU64,
    pub last_gp1: AtomicU64,
    pub last_gp2: AtomicU64,
    pub stall_fence: AtomicU32,
    pub stall_gp_count: AtomicU32,
    pub stall_gp0: AtomicU64,
    pub stall_gp1: AtomicU64,
    pub submitted_fence: FenceSlot,
    pub notified_fence: FenceSlot,
    pub pending_sib_mask: AtomicU32,
    pub engine_ordinal: AtomicU32,
    pub sem_cpu_va: AtomicU64,
    pub pending_since_us: AtomicU64,
    pub hung_logged: AtomicU32,
    /// The firmware was asked to release this channel and the release did
    /// not finish (no reply, or a refused free). The slot is quarantined:
    /// never reused, its memory kept, no context attached. Timeout recovery
    /// and teardown try the release again (`recover_stuck`).
    pub stuck: bool,
    /// A release reached the firmware; the handles still set are owned.
    release_begun: bool,
    /// The last release pass ended on a request without a reply.
    release_silent: bool,
    /// What the firmware has answered for this quarantined channel: its
    /// stops (one bit per member channel) and the eviction (bit 63).
    forced_done: u64,
    /// The last release pass ended because its time was used up.
    release_expired: bool,
    /// While a pass over the quarantined channels runs: when it ends
    /// (microseconds of interrupt time). 0 otherwise.
    pass_deadline_us: u64,
    stuck_subdevice: u32,
    /// The object whose free got no reply. The firmware may have freed
    /// it since; its late reply is dropped by sequence, so the answer to
    /// the repeated free is what tells.
    free_unanswered: u32,
    /// The context the quarantined channel belonged to (diagnostic).
    pub stuck_context: u32,
    /// Forced hang (`Trial\Hang`): the doorbell of this channel is withheld.
    pub trial_muted: AtomicU32,
    pub instance_dma: Option<DmaAllocation>,
    pub userd_dma: Option<DmaAllocation>,
    pub mthdbuf_dma: Option<DmaAllocation>,
    pub err_notif_dma: Option<DmaAllocation>,
    pub gpfifo_dma: Option<DmaAllocation>,
    pub fence_pb_dma: Option<DmaAllocation>,
    pub sem_dma: Option<DmaAllocation>,
    pub main_ctx_dma: Option<DmaAllocation>,
    pub patch_ctx_dma: Option<DmaAllocation>,
    pub num_siblings: u8,
    /// Member bits (as `gp_members` gives them) of the sibling channels
    /// that are counted in `num_siblings` and not built yet.
    pub lazy_pending: u32,
    /// Member bits whose first use failed to build the channel.
    pub lazy_failed: u32,
    /// What `alloc_gr0_siblings` needs for the members left: the images
    /// of the group and the role of the channel.
    lazy_main_va: u64,
    lazy_patch_va: u64,
    lazy_compute_queue: bool,
    pub siblings: [SiblingChannel; GR0_SIBLING_COUNT],
}

impl HwChannel {
    /// Work of this channel or of a sibling that the GPU has not finished.
    /// False for a slot not in use. A holder that could not be stopped
    /// counts: its fences are gone, its work is not.
    pub fn unfinished(&self) -> bool {
        if !self.in_use {
            return false;
        }
        // A quarantined channel is not live work: see `quarantine`.
        if self.stuck {
            return false;
        }
        if self.holder_stuck
            || self.primary_busy()
            || self.submitted_fence.load(Ordering::Acquire)
                != self.notified_fence.load(Ordering::Acquire)
        {
            return true;
        }
        self.siblings.iter().any(|s| {
            let Some(target) = s.submitted_fence.load(Ordering::Acquire) else {
                return false;
            };
            let va = s.sem_cpu_va.load(Ordering::Acquire);
            // SAFETY: hardware publishes the CPU mapping before
            // submitted_fence. Teardown requires the same lifetime guard.
            va == 0
                || ((unsafe { core::ptr::read_volatile(va as *const u64) } as u32)
                    .wrapping_sub(target) as i32)
                    < 0
        })
    }

    /// A compute queue's channel in address space `va_idx` may join this
    /// channel's group: a ready direct-queue channel that owns its group
    /// and has a context share. A channel whose context is gone (`orphan`)
    /// takes no new member: its group ends with the members it has.
    pub fn may_host(&self, va_idx: usize) -> bool {
        self.in_use
            && self.ready
            && !self.orphan
            && self.node_ordinal == 3
            && self.vaspace_idx == va_idx
            && self.guest_of == 0
            && self.share_handle != 0
    }

    /// Video-memory slot of the channel's `MAIN` and ZCull images.
    pub fn fb_slot(&self) -> Option<usize> {
        usize::from(self.fb_slot_tag).checked_sub(1)
    }

    /// The channel has per-subcontext sibling channels, so the entries of
    /// a subcontext table go to them.
    pub fn has_subcontexts(&self) -> bool {
        self.node_ordinal == 0 && self.num_siblings > 0
    }

    /// Sibling `index` belongs to the channel's layout and is not built:
    /// it waits for its first use, or that first use failed.
    pub fn sibling_unbuilt(&self, index: usize) -> bool {
        index < GP_PRODUCER && (self.lazy_pending | self.lazy_failed) & (2 << index) != 0
    }

    /// The member bits a submission writes to that are still waiting to
    /// be built. `counts`, `routes`, `pre` and `indexed` as for
    /// `group_readiness`. Zero for a channel that is not ready.
    pub fn lazy_need(
        &self,
        pre: usize,
        indexed: bool,
        counts: &[u32],
        routes: Option<&[u16; INLINE_ROUTES]>,
    ) -> u32 {
        if !self.in_use || !self.ready {
            return 0;
        }
        self.members_written(self.lazy_pending, pre, indexed, counts, routes)
    }

    /// The submission writes to a sibling whose first use failed to build
    /// it: the work can never run.
    pub fn lazy_dead(
        &self,
        pre: usize,
        indexed: bool,
        counts: &[u32],
        routes: Option<&[u16; INLINE_ROUTES]>,
    ) -> bool {
        self.members_written(self.lazy_failed, pre, indexed, counts, routes) != 0
    }

    /// The member bits of `set` (never the producer, bit 0) that a
    /// submission writes entries to.
    fn members_written(
        &self,
        set: u32,
        pre: usize,
        indexed: bool,
        counts: &[u32],
        routes: Option<&[u16; INLINE_ROUTES]>,
    ) -> u32 {
        let mut left = set & !1;
        let mut written = 0;
        while left != 0 {
            let bit = left.trailing_zeros();
            left &= left - 1;
            if sibling_work(bit as usize - 1, pre, indexed, counts, routes) != 0 {
                written |= 1 << bit;
            }
        }
        written
    }
}

/// Adapter-wide NonPagedPool manager for live Blackwell VASpaces and hardware channels.
pub struct HwExecManager {
    pub indices: indices::Indices,
    pub(crate) physical: crate::dma::physical::Callbacks,
    paging_provider: primary::Provider,
    gr_partners: GrPartners,
    pub next_rm_handle: u32,
    last_producer: [Cache; GP_LANES],
    pub gr_global: GrGlobalCtx,
    pub vaspaces: [HwVaSpace; MAX_HW_VASPACES],
    /// Low context byte to candidate slot. The channel lifetime guard pins the channel.
    channel_hint: [AtomicU8; MAX_HW_CHANNELS],
    pub channels: [HwChannel; MAX_HW_CHANNELS],
    /// Off-stack scratch buffer for GSP-RM alloc/control payloads (`0x700` B >= `0x680` KGR_GET_CTX_BUFS).
    pub rpc_buf: [u8; 0x700],
    last_copy_failure: u64,
    /// The adapter's BAR1 address space and the mutex that serializes
    /// it. Null until `DxgkDdiStartDevice` has bound it; video memory is
    /// then reached through its driver window.
    pub bar1: *mut crate::bar1::Bar1,
    pub bar1_mutex: *const crate::sync::DispatchMutex,
    /// CPU physical base and length of BAR1. While the address space is
    /// not bound, video memory is reached at its own offset, as builds
    /// up to 20.0.16.2520 did.
    pub fb_cpu: (u64, u64),
    /// Bitmask of channels with a live `sem_cpu_va` so `scan_channel_fences`
    /// only touches active channel cache lines instead of streaming every slot.
    pub active_channel_mask: [AtomicU64; CHANNEL_MASK_WORDS],
    /// When the completion thread next tries to release the quarantined
    /// channels (microseconds of interrupt time; 0 = nothing scheduled).
    pub stuck_retry_at_us: AtomicU64,
    /// Scheduled tries left. `DxgkDdiResetFromTimeout` and teardown try
    /// regardless of it.
    pub stuck_retry_left: AtomicU32,
    /// The session's count of recovery events at the last quarantine or try.
    pub stuck_rc_mark: AtomicU32,
    /// When the completion thread next looks for a recovery event.
    pub stuck_peek_at_us: AtomicU64,
    /// Nonzero when the scheduled try follows a recovery event.
    pub stuck_event_seen: AtomicU32,
    /// The slot the next pass over the quarantined channels starts at: the
    /// one after the first that got no reply in the last pass, so channels
    /// that stay silent cannot keep the later ones from their turn.
    stuck_scan: usize,
}

/// A quarantined channel is tried again this long after its quarantine when
/// no recovery event was seen: the stop of a hung channel was answered 1.2 to
/// 1.7 s after it was sent (RTX 5090, 20.0.16.2610).
pub const STUCK_RETRY_FALLBACK_US: u64 = 2_000_000;
/// ... and this long after the firmware's recovery event (`GspRc`), which
/// preceded the late replies by about 0.75 s at most.
pub const STUCK_RETRY_AFTER_EVENT_US: u64 = 100_000;
/// Scheduled tries per quarantine; the next reset or stop tries after them.
pub const STUCK_RETRIES: u32 = 5;
/// How often the completion thread looks for the recovery event.
pub const STUCK_PEEK_US: u64 = 100_000;
/// One pass over the quarantined channels ends after this many requests
/// without a reply (each costs one 500 ms wait) or after this long.
pub const STUCK_PASS_SILENT_MAX: u32 = 2;
pub const STUCK_PASS_BOUND_US: u64 = 1_500_000;
/// The bound of a pass from the completion thread, which runs beside healthy
/// work: one 500 ms wait for a reply, and nothing is sent after it.
pub const STUCK_TICK_BOUND_US: u64 = 600_000;

#[inline(never)]
fn fill_invalid_pdes_4k(dma: &mut DmaAllocation, dual: bool) {
    let ptr = dma.as_mut_ptr().cast::<u64>();
    let count = dma.size() / 8;
    let mut i = 0usize;
    while i < count {
        unsafe { ptr::write_volatile(ptr.add(i), V3_PDE_INVALID) };
        i += 1;
    }
    let _ = dual;
}

/// Entries a submission writes to sibling `index`, before its fence.
/// A routed inline list names its own count per sibling; otherwise the
/// indexed producer takes the prefix and the others their table count.
fn sibling_work(
    index: usize,
    pre: usize,
    indexed: bool,
    counts: &[u32],
    routes: Option<&[u16; INLINE_ROUTES]>,
) -> u32 {
    if let Some(routes) = routes {
        routes.get(index + 1).copied().map_or(0, u32::from)
    } else if indexed && index == GP_PRODUCER {
        pre as u32
    } else {
        counts.get(index + 1).copied().unwrap_or_default()
    }
}

/// Split a routed inline list into the channel's own entries and the
/// siblings' entries. Without routes the whole list is the channel's.
fn inline_split<'a>(
    entries: &'a [u64],
    routes: Option<&[u16; INLINE_ROUTES]>,
) -> (&'a [u64], &'a [u64]) {
    let own = routes.map_or(entries.len(), |r| usize::from(r[0]).min(entries.len()));
    entries.split_at(own)
}

/// Outcome of checking an ordinary channel group before staging/issuing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readiness {
    Ready,
    /// Transient ring-space, in-flight slot, or channel-setup backpressure.
    Busy,
    /// Permanent per-submission defect that cannot clear by retrying.
    Rejected,
}

/// GB202 has no legacy USERD GET. Queue slot two is a GPU-written
/// progress marker (621.01 0x140e30097, 0x140e59525, 0x140e38b91).
/// In addition to ring space, require retirement of the command storage.
#[inline(never)]
unsafe fn ring_readiness(
    pb: &Option<DmaAllocation>,
    base: u64,
    sem: &Option<DmaAllocation>,
    id: u32,
    cap: u32,
    put: u32,
    required: u32,
) -> Readiness {
    if required >= cap {
        return Readiness::Rejected;
    }
    let (Some(pb), Some(sem)) = (pb, sem) else {
        return Readiness::Busy;
    };
    let off = gp_completion_offset(id);
    if base == 0
        || pb.size() < off + 96
        || sem.size() < 4
        || GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            base + off as u64,
            56,
            false,
        )
        .is_err()
        || GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            base + gp_sync_offset(id) as u64,
            24,
            false,
        )
        .is_err()
    {
        return Readiness::Busy;
    }
    let get = unsafe { ptr::read_volatile(pb.as_ptr().add(0x40).cast::<u32>()) };
    let assigned = unsafe { ptr::read_volatile(pb.as_ptr().add(off + 36).cast::<u32>()) };
    let completed = unsafe { ptr::read_volatile(sem.as_ptr().cast::<u32>()) };
    let ok = gp_fits(cap, put, get, required) && gp_slot_retired(assigned, completed);
    if !ok {
        static LAST: AtomicU32 = AtomicU32::new(0);
        if LAST.swap(id, Ordering::Relaxed) != id {
            klog::record(
                b"GpSpace",
                u64::from(required),
                u64::from(cap),
                u64::from(put),
                u64::from(get),
            );
            klog::record(
                b"GpBusy",
                u64::from(id),
                u64::from(assigned),
                u64::from(completed),
                base,
            );
        }
        return Readiness::Busy;
    }
    Readiness::Ready
}

#[inline(never)]
unsafe fn progress_before_completion(
    pb: &mut DmaAllocation,
    offset: usize,
    base: u64,
    put: u32,
) -> *mut u32 {
    let dst = unsafe { pb.as_mut_ptr().add(offset).cast::<u32>() };
    for (i, v) in gp_progress(base, put).into_iter().enumerate() {
        unsafe { ptr::write_volatile(dst.add(i), v) };
    }
    unsafe { dst.add(6) }
}

#[inline(never)]
fn write_mem_desc(buf: &mut [u8], off: usize, base: u64, size: u64) {
    buf[off..off + 8].copy_from_slice(&base.to_le_bytes());
    buf[off + 8..off + 16].copy_from_slice(&size.to_le_bytes());
    buf[off + 16..off + 20].copy_from_slice(&ADDR_SYSMEM.to_le_bytes());
    buf[off + 20..off + 24].copy_from_slice(&NV_MEMORY_CACHED.to_le_bytes());
}

#[inline(never)]
fn zero_slice(buf: &mut [u8]) {
    let mut i = 0usize;
    while i < buf.len() {
        buf[i] = 0;
        i += 1;
    }
}

#[inline]
pub(crate) fn now_us() -> u64 {
    unsafe { KeQueryUnbiasedInterruptTime() / 10 }
}

#[inline(never)]
fn sleep_100us() {
    if crate::sync::SpinLock::at_or_above_dpc() {
        let dl = now_us().saturating_add(50);
        while now_us() < dl {
            core::hint::spin_loop();
        }
        return;
    }
    let ticks: i64 = -1_000; // 100 us
    unsafe {
        let _ = KeDelayExecutionThread(0, 0, &ticks);
    }
}

impl HwChannel {
    /// Seed the channel semaphore and unobserved baseline when transitioning
    /// from idle (first submission or after a >= 2^31 fence jump) so a stale
    /// zero in `sem_dma` can never falsely satisfy a wrapped or high-half fence.
    pub fn prepare_fence(&self, fence_id: u32) {
        let sub = self.submitted_fence.load(Ordering::Acquire);
        let not = self.notified_fence.load(Ordering::Acquire);
        let needs_seed = match (sub, not) {
            (None, None) => true,
            (Some(s), Some(n)) if s == n => fence_id.wrapping_sub(n) >= 0x8000_0000,
            _ => false,
        };
        if needs_seed {
            let baseline = fence_id.wrapping_sub(1);
            let va = self.sem_cpu_va.load(Ordering::Acquire);
            if va != 0 {
                unsafe { ptr::write_volatile(va as *mut u64, u64::from(baseline)) };
                fence(Ordering::SeqCst);
            }
            self.notified_fence.seed_unobserved(baseline);
        }
    }
    fn producer(&self, indexed: bool) -> Source {
        Source {
            has_clients: self.rm_client != 0,
            client: self.rm_client,
            channel: if indexed {
                self.siblings[GP_PRODUCER].chan_handle
            } else {
                self.chan_handle
            },
        }
    }
}

impl HwExecManager {
    /// Called once under the channel lifetime guard and submission lock.
    /// Only the historical IDs survive. The owner is never dereferenced.
    pub(crate) fn publish_channel(
        &mut self,
        lane: usize,
        index: usize,
        indexed: bool,
        owner: usize,
        context: u32,
    ) {
        let source = self.channels[index].producer(indexed);
        self.last_producer[lane].publish(owner, context, source, |_| {
            klog::record(
                b"PubClient",
                lane as u64,
                u64::from(context),
                u64::from(source.channel),
                0,
            );
        });
    }

    #[cfg(test)]
    pub(crate) fn cached_pair(&self, lane: usize) -> Cache {
        self.last_producer[lane]
    }

    /// Allocates and zero-initializes `HwExecManager` in NonPagedPool.
    ///
    /// # Safety
    ///
    /// Must be called at `IRQL <= DISPATCH_LEVEL`. Any non-null pointer returned
    /// is owned by the caller and must be torn down via [`Self::teardown_and_free`].
    #[inline(never)]
    pub unsafe fn alloc_uninit() -> *mut Self {
        let raw =
            unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size_of::<Self>(), NVWIN_POOL_TAG) };
        if raw.is_null() {
            return ptr::null_mut();
        }
        let p = raw.cast::<Self>();
        unsafe {
            ptr::write_bytes(p, 0, 1);
            (*p).next_rm_handle = 0x7700_0001;
            (*p).indices.initialize();
        }
        p
    }

    #[inline]
    fn alloc_rm_handle(&mut self) -> u32 {
        let h = self.next_rm_handle;
        self.next_rm_handle = self.next_rm_handle.wrapping_add(1);
        if self.next_rm_handle < 0x7700_0001 {
            self.next_rm_handle = 0x7700_0001;
        }
        h
    }

    /// Finds or allocates a `HwVaSpace` keyed by WDDM's root `PD2` physical address.
    #[inline(never)]
    unsafe fn get_or_create_vaspace(&mut self, root_pd2_pa: u64) -> Option<usize> {
        if root_pd2_pa == 0 || root_pd2_pa & 0xfff != 0 {
            return None;
        }
        for (i, vs) in self.vaspaces.iter().enumerate() {
            if vs.in_use && vs.root_pd2_pa == root_pd2_pa {
                return Some(i);
            }
        }
        let mut slot = None;
        for (i, vs) in self.vaspaces.iter().enumerate() {
            if !vs.in_use && matches!(vs.paging_backing, primary::Backing::Empty) {
                slot = Some(i);
                break;
            }
        }
        let idx = slot?;
        let mut pd4 = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let mut pd3 = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let mut kmd_pd1 = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let mut kmd_pd0 = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let kmd_pt = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let umd_provider =
            unsafe { DmaAllocation::alloc_coherent(KMD_UMD_PROVIDER_BYTES, DEFAULT_DMA_MAX_PHYS)? };
        let umd_span = Span::dma(KMD_UMD_PROVIDER_VA_BASE, &umd_provider)?;

        fill_invalid_pdes_4k(&mut pd4, false);
        fill_invalid_pdes_4k(&mut pd3, false);
        fill_invalid_pdes_4k(&mut kmd_pd1, false);
        fill_invalid_pdes_4k(&mut kmd_pd0, true);

        let pde4 = encode_pde_v3(pd3.phys_addr(), Aperture::SystemCoherent, true).ok()?;
        let pde1 = encode_pde_v3(kmd_pd0.phys_addr(), Aperture::SystemCoherent, true).ok()?;
        unsafe {
            ptr::write_volatile(pd4.as_mut_ptr().cast::<u64>(), pde4);
            ptr::write_volatile(kmd_pd1.as_mut_ptr().cast::<u64>().add(KMD_PD1_INDEX), pde1);
        }
        // PD0[0..256] page tables are lazily wired by the mapping helpers.
        fence(Ordering::SeqCst);

        let va = &mut self.vaspaces[idx];
        va.root_pd2_pa = root_pd2_pa;
        va.root_ap = Aperture::SystemCoherent;
        va.record_directory(0, 0, 0);
        va.pd_bound = false;
        va.pd4_dma = Some(pd4);
        va.pd3_dma = Some(pd3);
        va.kmd_pd1_dma = Some(kmd_pd1);
        va.kmd_pd0_dma = Some(kmd_pd0);
        va.kmd_pt_dma = Some(kmd_pt);
        va.umd_provider_dma = Some(umd_provider);
        va.next_gr_va = KMD_GR_VA_BASE;
        if unsafe { va.map_private(&[umd_span]) }.is_none() {
            va.pd4_dma.take();
            va.pd3_dma.take();
            va.kmd_pd1_dma.take();
            va.kmd_pd0_dma.take();
            va.kmd_pt_dma.take();
            va.umd_provider_dma.take();
            for pt in &mut va.kmd_gr_pts {
                pt.take();
            }
            va.root_pd2_pa = 0;
            return None;
        }
        va.in_use = true;
        Some(idx)
    }

    /// The live allocator has a single owner (SetRoot under gsp_lock).
    /// The paging callback receives only this encoded value, never DMA.
    pub fn private_pde(&self, idx: usize) -> Option<u64> {
        let va = self.vaspaces.get(idx)?;
        if !va.attached() {
            return None;
        }
        encode_pde_v3(
            va.kmd_pd1_dma.as_ref()?.phys_addr(),
            Aperture::SystemCoherent,
            true,
        )
        .ok()
    }

    /// Validate the entire ADL before exposing any mapping. A primary
    /// slot is 256 KiB aligned within one 2 MiB leaf table. The
    /// registered physical owner determines the queue leaf attributes.
    #[inline(never)]
    unsafe fn map_paging_queue(
        &mut self,
        va_idx: usize,
        channel: usize,
        start: u64,
        size: usize,
    ) -> Option<()> {
        if channel >= MAX_VA_CHANNELS
            || start != primary_gp_base(channel)
            || size == 0
            || !size.is_multiple_of(4096)
            || size > GPFIFO_RING_BYTES
            || start.checked_add(size as u64)? > KMD_WINDOW_END
        {
            return None;
        }
        let va = self.vaspaces.get_mut(va_idx)?;
        let primary::Backing::Owned {
            slot,
            dma,
            page_kind,
        } = &mut va.paging_backing
        else {
            return None;
        };
        if slot.is_some() || dma.size() != size {
            return None;
        }
        let pd_index = ((start >> 21) & 0xff) as usize;
        let table = va
            .kmd_gr_pts
            .get_mut(pd_index.checked_sub(KMD_GR_PD0_START)?)?;
        let first = ((start >> 12) & 0x1ff) as usize;
        let count = size / 4096;
        if first + count > 512 {
            return None;
        }
        let mut entries = [0u64; GPFIFO_RING_BYTES / 4096];
        for (p, entry) in entries[..count].iter_mut().enumerate() {
            *entry = page_kind.page_entry(dma.page(p)?)?;
        }
        let pd0 = va.kmd_pd0_dma.as_mut()?;
        private::check_parent(pd0, pd_index, table.as_ref())?;
        let mut fresh = None;
        let mut publish = None;
        if table.is_none() {
            let page = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS)? };
            let words = encode_dual_pde0_v3(
                None,
                Some((page.phys_addr(), Aperture::SystemCoherent, true)),
            )
            .ok()?;
            publish = Some((
                unsafe { pd0.as_mut_ptr().cast::<u64>().add(pd_index * 2) },
                words,
            ));
            fresh = Some(page);
        }
        let page = table.as_mut().or(fresh.as_mut())?;
        if page.size() < 4096 {
            return None;
        }
        let dest = unsafe { page.as_mut_ptr().cast::<u64>().add(first) };
        for p in 0..count {
            if unsafe { dest.add(p).read_volatile() } != 0 {
                return None;
            }
        }
        // No further fallible operation. Keep the VA and backing
        // reserved through any later channel creation failure.
        *slot = Some(channel);
        for (i, &pte) in entries[..count].iter().enumerate() {
            unsafe { dest.add(i).write_volatile(pte) };
        }
        fence(Ordering::SeqCst);
        if let Some((dst, [lo, hi])) = publish {
            *table = fresh;
            unsafe {
                dst.write_volatile(lo);
                dst.add(1).write_volatile(hi);
            }
            fence(Ordering::SeqCst);
        }
        Some(())
    }

    #[inline(never)]
    unsafe fn alloc_and_map_gr_va(
        &mut self,
        va_idx: usize,
        phys_base: u64,
        size: usize,
        alignment: usize,
        is_vram: bool,
    ) -> Option<u64> {
        let aligned = size.checked_add(0xfff)? & !0xfff;
        let mask = alignment.max(65536) as u64 - 1;
        let va_start = self.vaspaces[va_idx].next_gr_va.checked_add(mask)? & !mask;
        if va_start.checked_add(aligned as u64)? > KMD_CH_GR_VA_BASE {
            return None;
        }
        let span = if is_vram {
            Span::vram(va_start, phys_base, aligned)?
        } else {
            Span::new(va_start, phys_base, aligned)?
        };
        unsafe { self.vaspaces[va_idx].map_private(&[span])? };
        self.vaspaces[va_idx].next_gr_va = va_start + aligned as u64;
        Some(va_start)
    }

    /// Queries `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO` (`0x2080_0a32`) once
    /// and allocates GPU-wide global GR context buffers for `GB202` (`bClientRmAllocatedCtxBuffer`).
    #[inline(never)]
    unsafe fn ensure_gr_global_ctx(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
    ) -> bool {
        if self.gr_global.queried {
            return self.gr_global.ready();
        }
        // A failed allocation can leave unpublished backing for a different size table.
        self.gr_global.bufs.fill_with(|| None);
        self.gr_global.vram_pa = [0; GR_GLOBAL_COUNT];
        let client = gsp.static_info.internal_client;
        let subdev = gsp.static_info.internal_subdevice;
        zero_slice(&mut self.rpc_buf[..0x680]);
        let res = gsp.forward_rm_control_obj_live(
            bar0,
            client,
            subdev,
            CTRL_STATIC_KGR_GET_CTX_BUFS,
            &mut self.rpc_buf[..0x680],
        );
        let st = match res {
            Ok(s) => s.0,
            Err(e) => e.0,
        };
        if !matches!(res, Ok(NvStatus::OK)) {
            klog::record(b"GrBufErr", u64::from(st), u64::from(subdev), 0, 0);
            return false;
        }
        let rd_sz = |buf: &[u8], idx: usize| -> usize {
            let off = idx * 8;
            nv_win_core::le::idx::u32(buf, off) as usize
        };
        let main_raw = rd_sz(&self.rpc_buf, 0x00);
        let patch_raw = rd_sz(&self.rpc_buf, 0x10);
        // 0x1403dfdca..0x1403dfe4f supplies one 0xd0-byte record
        // per engine. 0x1407738f2 reads both words of property 0x17.
        for (i, spec) in self.gr_global.specs.iter_mut().enumerate() {
            let Some(value) = GrBufferSpec::global(&self.rpc_buf[..0xd0], i) else {
                return false;
            };
            *spec = value;
        }
        // 621.47 141923d20 sizes each context's ZCull image from the same
        // engine-context table (adapter +3B40h). A malformed pair leaves
        // ZCull unbound and does not fail graphics bring-up.
        // Sizes of the five graphics preemption buffers, engine-context ids
        // 0Bh..0Fh of the same table (621.47 141976020 keeps them at
        // adapter +39DCh..+3A00h). Used by `bind_preemption`.
        self.gr_global.gfxp = nv_win_core::wddm_state::gfxp_specs(&self.rpc_buf[..0xd0])
            .unwrap_or([(0, 0); GFXP_BUFFERS]);
        for id in 0x0b..=0x0f_usize {
            let word = |o: usize| {
                let at = id * 8 + o;
                self.rpc_buf
                    .get(at..)
                    .and_then(|tail| tail.first_chunk::<4>())
                    .map_or(0, |w| u64::from(u32::from_le_bytes(*w)))
            };
            klog::record(b"GfxpBuf", id as u64, word(0), word(4), 0);
        }
        self.gr_global.zcull = GrBufferSpec::zcull(&self.rpc_buf[..0xd0]).unwrap_or(GrBufferSpec {
            size: 0,
            alignment: 0,
        });
        klog::record(
            b"GrZcBuf",
            self.gr_global.zcull.size as u64,
            self.gr_global.zcull.alignment as u64,
            u64::from(nv_win_core::le::idx::u32(&self.rpc_buf, 0x40)),
            u64::from(nv_win_core::le::idx::u32(&self.rpc_buf, 0x44)),
        );
        let specs = &mut self.gr_global.specs;
        // GFXP control storage accompanies the preemption pool.
        if specs[4].size == 0 {
            specs[5].size = 0;
        }
        self.gr_global.main_size = if main_raw > 0 {
            ((main_raw + 0xfff) & !0xfff) + GB202_SUBCTX_HEADER_BYTES
        } else {
            0
        };
        self.gr_global.patch_size = if patch_raw > 0 {
            (patch_raw + 0xfff) & !0xfff
        } else {
            0
        };
        klog::record(
            b"GrBuf",
            self.gr_global.main_size as u64,
            self.gr_global.patch_size as u64,
            specs[6].size as u64,
            specs[6].alignment as u64,
        );
        // Place hot GPU-only global GR rendering buffers (indices 0..5 = IDs 3..7:
        // BUNDLE_CB, PAGEPOOL, ATTRIBUTE_CB, RTV_CB, GFXP_POOL) in dedicated local
        // VRAM above the VidMm local segment.
        let (mut vram_cursor, vram_end) =
            own_window(KMD_GR_FB_BASE, KMD_GR_FB_END, gsp.static_info.fb_length);
        let specs = self.gr_global.specs;
        for (i, spec) in specs.iter().enumerate() {
            if spec.size == 0 {
                continue;
            }
            if i < 5 {
                let align = (spec.alignment.max(65536) as u64) - 1;
                let base = (vram_cursor + align) & !align;
                let sz = (spec.size as u64 + 0xfff) & !0xfff;
                if base.checked_add(sz).is_some_and(|e| e <= vram_end) {
                    self.gr_global.vram_pa[i] = base;
                    vram_cursor = base + sz;
                    continue;
                }
            }
            let Some(len) = spec.allocation_size() else {
                return false;
            };
            let Some(dma) = (unsafe { DmaAllocation::alloc_coherent(len, DEFAULT_DMA_MAX_PHYS) })
            else {
                klog::record(b"GrOom", i as u64, len as u64, 0, 0);
                return false;
            };
            self.gr_global.bufs[i] = Some(dma);
        }
        self.gr_global.queried = true;
        self.gr_global.ready()
    }

    /// Allocates per-channel `MAIN` & `PATCH` GR context buffers, maps all GR context buffers into
    /// `va_idx`, and promotes the channel via `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (`0x2080_012b`).
    ///
    /// `MAIN` is described to the firmware as a physical range with its
    /// memory type (`GrBacking`). 621.47 itself passes the mapped address
    /// and size of its video-memory allocation (1419a5837..1419a5857, no
    /// entries), for which the firmware builds a virtual-address descriptor
    /// (13691b2..13691c4). That form is not used here: what else the
    /// firmware needs before it (context field `+660h` in 19a3b40) is not
    /// derived.
    #[inline(never)]
    unsafe fn promote_gr_channel_ctx(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        va_idx: usize,
        ch_idx: usize,
        chan_h: u32,
    ) -> Option<PromotedGrCtx> {
        if !unsafe { self.ensure_gr_global_ctx(gsp, bar0) } {
            return None;
        }
        // 621.47 keeps `MAIN` in local video memory (141923bb0). A channel
        // without a usable slot keeps the system pages of earlier builds.
        let main_len = self.gr_global.main_size;
        let main_fb = match self.channels[ch_idx].fb_slot() {
            Some(slot) => unsafe { self.main_fb_slot(gsp, bar0, slot) },
            None => None,
        };
        let main_dma = match main_fb {
            Some(_) => None,
            None => Some(unsafe { DmaAllocation::alloc_coherent(main_len, DEFAULT_DMA_MAX_PHYS)? }),
        };
        let main_span_len = main_dma.as_ref().map_or(main_len, DmaAllocation::size);
        let patch_dma = if self.gr_global.patch_size > 0 {
            Some(unsafe {
                DmaAllocation::alloc_coherent(self.gr_global.patch_size, DEFAULT_DMA_MAX_PHYS)?
            })
        } else {
            None
        };
        let patch_off = ((main_span_len as u64) + 0xffff) & !0xffff;
        if patch_off.checked_add(self.gr_global.patch_size as u64)? > KMD_CH_GR_STRIDE {
            return None;
        }

        // Ensure GPU-global GR buffers are mapped into `va_idx` (once per VASpace).
        let mut g = 0usize;
        while g < GR_GLOBAL_COUNT {
            if self.vaspaces[va_idx].global_gr_vas[g] == 0
                && let Some((pa, sz)) = self.gr_global.backing(g)
            {
                let alignment = self.gr_global.specs[g].alignment;
                let is_vram = self.gr_global.is_vram(g);
                self.vaspaces[va_idx].global_gr_vas[g] = unsafe {
                    self.alloc_and_map_gr_va(va_idx, pa, sz as usize, alignment, is_vram)?
                };
            }
            g += 1;
        }
        // No explicit context share. Legacy groups select the full
        // candidate set even when compute is created first (621.01
        // 0x1405b39e5). PM is absent. Initialize shared pages once.
        let init = |d: &DmaAllocation| (d.phys_addr(), d.size() as u64);
        let mut packet = GrPromotion::new(
            &mut self.rpc_buf,
            0,
            gsp.static_info.internal_client,
            chan_h,
        )?;
        match (main_fb, &main_dma) {
            (Some(pa), _) => {
                packet.add_backed(0, Some((pa, main_len as u64)), None, GrBacking::Video)?
            }
            (None, dma) => packet.add(0, dma.as_ref().map(init), None)?,
        }
        packet.add(2, patch_dma.as_ref().map(init), None)?;
        let globals = &self.gr_global;
        let pending = packet.initialize_globals(globals.initialized, |i| globals.backing(i))?;
        let main_va = KMD_CH_GR_VA_BASE + self.channels[ch_idx].va_slot as u64 * KMD_CH_GR_STRIDE;
        let main = match (main_fb, &main_dma) {
            (Some(pa), _) => Span::vram(main_va, pa, main_len)?,
            (None, dma) => Span::dma(main_va, dma.as_ref()?)?,
        };
        let va = &mut self.vaspaces[va_idx];
        let patch_va = if let Some(dma) = &patch_dma {
            let start = main_va + patch_off;
            unsafe { va.map_private(&[main, Span::dma(start, dma)?])? };
            start
        } else {
            unsafe { va.map_private(&[main])? };
            0
        };
        // No fallible return after publishing MAIN or PATCH. The caller
        // retains both even when the promotion control fails.
        flush_tlb_gb202(bar0);
        let ok = Self::send_promotion(gsp, bar0, packet, chan_h, 0).is_some();
        if ok {
            self.gr_global.initialized = pending;
        } else if main_fb.is_some() {
            // This channel fails as before. The next one does not ask for
            // video memory again.
            self.gr_global.main_fb_refused = true;
        }
        klog::record(
            if main_fb.is_some() {
                b"GrMainFb"
            } else {
                b"GrMainSys"
            },
            u64::from(chan_h),
            main_va,
            main_fb.unwrap_or(0),
            main_len as u64,
        );
        Some((main_dma, patch_dma, main_va, patch_va, ok))
    }

    /// Video-memory range for the `MAIN` image of video-memory slot
    /// `ch_idx` (`HwChannel::fb_slot`), zeroed through BAR1. `None` leaves the image in system pages: no
    /// BAR1, a slot beyond the firmware's framebuffer length, an image
    /// larger than the stride, or an earlier refusal by the firmware.
    #[inline(never)]
    unsafe fn main_fb_slot(
        &self,
        gsp: &GspRuntimeSession,
        bar0: &mut MappedBar0,
        ch_idx: usize,
    ) -> Option<u64> {
        let len = self.gr_global.main_size;
        if self.gr_global.main_fb_refused
            || len == 0
            || len & 0xfff != 0
            || len as u64 > KMD_CH_GR_STRIDE
            || ch_idx >= MAX_FB_SLOTS
        {
            return None;
        }
        let (base, limit) =
            own_window(KMD_MAIN_FB_BASE, KMD_MAIN_FB_END, gsp.static_info.fb_length);
        let pa = base + ch_idx as u64 * KMD_CH_GR_STRIDE;
        let end = pa.checked_add(len as u64)?;
        if end > limit {
            return None;
        }
        unsafe { self.zero_fb(bar0, pa, len) }.then_some(pa)
    }

    /// Whether BAR1 still is the flat image of video memory the firmware
    /// left, read under `bar1_mutex`. `bound` changes only under that
    /// mutex (StartDevice sets it, StopDevice clears it). A caller above
    /// PASSIVE_LEVEL cannot take the mutex and gets `false`: it then does
    /// not touch video memory through BAR1 at all.
    unsafe fn bar1_flat(&self) -> bool {
        if self.bar1.is_null() || self.bar1_mutex.is_null() {
            return false;
        }
        let Some(_guard) =
            (unsafe { crate::sync::DispatchMutex::acquire_resident(self.bar1_mutex) })
        else {
            return false;
        };
        // SAFETY: resident while this manager exists; read under the mutex.
        !unsafe { (*self.bar1).bound() }
    }

    /// Run `f` on a CPU mapping of video memory `[fb, fb + len)` made
    /// through the BAR1 driver window. `None` when BAR1 is not bound, the
    /// caller is above PASSIVE_LEVEL or the range does not fit. The flag
    /// beside the result says that BAR1 was not bound to this driver's
    /// tables (read under `bar1_mutex`) and the flat image was used.
    #[inline(never)]
    unsafe fn with_fb_flat<R>(
        &self,
        bar0: &mut impl MmioAccess,
        fb: u64,
        len: usize,
        f: impl FnOnce(*mut u8) -> R,
    ) -> Option<(R, bool)> {
        if self.bar1.is_null() || self.bar1_mutex.is_null() {
            return None;
        }
        static MISSES: AtomicU32 = AtomicU32::new(0);
        let miss = |why: u64| {
            if MISSES.fetch_add(1, Ordering::Relaxed) < 16 {
                klog::record(b"FbWinErr", why, fb, len as u64, 0);
            }
        };
        let Some(_guard) =
            (unsafe { crate::sync::DispatchMutex::acquire_resident(self.bar1_mutex) })
        else {
            miss(1);
            return None;
        };
        // SAFETY: the adapter keeps both objects resident while this
        // manager exists, and the mutex is the only way to the window.
        let bar1 = unsafe { &mut *self.bar1 };
        let flat = !bar1.bound();
        let cpu = if flat {
            let (base, size) = self.fb_cpu;
            if base == 0 || fb.checked_add(len as u64).is_none_or(|end| end > size) {
                miss(3);
                return None;
            }
            base + fb
        } else {
            let Some(cpu) = bar1.open_window(bar0, fb, len) else {
                miss(2 | (u64::from(bar1.usable()) << 8));
                return None;
            };
            flush_tlb_gb202(bar0);
            cpu
        };
        let map = unsafe { crate::nt::MmMapIoSpaceEx(cpu, len, crate::nt::PAGE_READWRITE) };
        let result = if map.is_null() {
            None
        } else {
            let r = f(map.cast());
            fence(Ordering::SeqCst);
            unsafe { crate::nt::MmUnmapIoSpace(map, len) };
            Some(r)
        };
        if !flat {
            bar1.close_window(bar0);
        }
        result.map(|r| (r, flat))
    }

    /// [`Self::with_fb_flat`] without the flag.
    unsafe fn with_fb<R>(
        &self,
        bar0: &mut impl MmioAccess,
        fb: u64,
        len: usize,
        f: impl FnOnce(*mut u8) -> R,
    ) -> Option<R> {
        unsafe { self.with_fb_flat(bar0, fb, len, f) }.map(|(r, _)| r)
    }

    /// Zero `len` bytes of video memory at framebuffer offset `pa` through
    /// BAR1. False when BAR1 is not bound or does not reach the range.
    #[inline(never)]
    unsafe fn zero_fb(&self, bar0: &mut impl MmioAccess, pa: u64, len: usize) -> bool {
        if len == 0 || len & 7 != 0 {
            return false;
        }
        let back = unsafe {
            self.with_fb_flat(bar0, pa, len, |map| {
                let words = map.cast::<u64>();
                let mut i = 0usize;
                while i < len / 8 {
                    ptr::write_volatile(words.add(i), 0);
                    i += 1;
                }
                fence(Ordering::SeqCst);
                ptr::read_volatile(words)
            })
        };
        // An unbacked BAR1 page reads back a bus pattern, not zero.
        let value = back.map(|(v, _)| v);
        if value != Some(0) {
            klog::record(b"FbZeroBad", pa, len as u64, value.unwrap_or(u64::MAX), 0);
        }
        // Builds up to 20.0.16.2520 did not read back; an unbound BAR1
        // keeps their result.
        matches!(back, Some((v, flat)) if v == 0 || flat)
    }

    // 621.01 0x1405b3d83..0x1405b3db3 tests the control result before
    // committing any initialization state. Suppress empty requests.
    #[inline(never)]
    fn send_promotion(
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        packet: GrPromotion<'_>,
        channel: u32,
        phase: u32,
    ) -> Option<()> {
        let Some(buf) = packet.finish() else {
            return Some(());
        };
        let count = buf[0x28];
        let result = gsp.forward_rm_control_obj_live(
            bar0,
            gsp.static_info.internal_client,
            gsp.static_info.internal_subdevice,
            CTRL_GPU_PROMOTE_CTX,
            buf,
        );
        let ok = matches!(result, Ok(NvStatus::OK));
        let status = match result {
            Ok(v) | Err(v) => v.0,
        };
        klog::record(
            if ok { b"GrCtxOk" } else { b"GrCtxErr" },
            u64::from(channel),
            u64::from(phase),
            u64::from(count),
            u64::from(status),
        );
        ok.then_some(())
    }

    /// 621.47 141923d20 gives each virtual graphics context a ZCull
    /// context-switch image of the size the firmware reports (adapter
    /// `+3B40h`), maps it into that context's address space and has
    /// 14198d2d0 -> 14198d0e0 bind it with
    /// `NV2080_CTRL_CMD_GR_CTXSW_ZCULL_BIND` in separate-buffer mode. Host RM
    /// forwards those 18h bytes to the firmware as `0x2080_0a04` (1403cff40).
    /// Without the bind the firmware keeps its default ZCull mode.
    ///
    /// The image is zeroed local video memory at a fixed per-channel
    /// address, as the stock record's segment selectors ask
    /// (`KMD_ZCULL_FB_BASE`). A system-memory image measured 8% slower in
    /// Steel Nomad than no bind at all. Every failure leaves the channel
    /// usable with ZCull unbound.
    #[inline(never)]
    unsafe fn bind_gr_zcull(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        va_idx: usize,
        ch_idx: usize,
        chan_h: u32,
    ) {
        let spec = self.gr_global.zcull;
        if spec.size == 0 || self.channels[ch_idx].zcull_ctx_va != 0 {
            return;
        }
        let fail = |step: u64| {
            klog::record(
                b"GrZcSkip",
                u64::from(chan_h),
                step,
                spec.size as u64,
                ch_idx as u64,
            );
        };
        let (va, pa) = {
            use nv_win_core::wddm_state::zcull_slot;
            let (fb_base, fb_end) = own_window(
                KMD_ZCULL_FB_BASE,
                KMD_ZCULL_FB_END,
                gsp.static_info.fb_length,
            );
            // The address follows the channel's slot in its address space,
            // the video memory its video-memory slot.
            let ch = &self.channels[ch_idx];
            let Some(fb) = ch.fb_slot() else {
                return fail(1);
            };
            match (
                zcull_slot(KMD_ZCULL_VA_BASE, KMD_ZCULL_VA_END, spec, ch.va_slot),
                zcull_slot(fb_base, fb_end, spec, fb),
            ) {
                (Some(va), Some(pa)) => (va, pa),
                _ => return fail(1),
            }
        };
        // The image starts zeroed, as the system pages of the first
        // implementation did. What 621.47 leaves in a fresh image is not
        // derived.
        if !unsafe { self.zero_fb(bar0, pa, spec.size) } {
            return fail(2);
        }
        let Some(span) = Span::vram(va, pa, spec.size) else {
            return fail(4);
        };
        if unsafe { self.vaspaces[va_idx].map_private(&[span]) }.is_none() {
            return fail(5);
        }
        self.channels[ch_idx].zcull_ctx_va = va;
        flush_tlb_gb202(bar0);
        let client = gsp.static_info.internal_client;
        let mut params = nv_win_core::wddm_state::zcull_bind_params(client, chan_h, va);
        let result = gsp.forward_rm_control_obj_live(
            bar0,
            client,
            gsp.static_info.internal_subdevice,
            CTRL_INTERNAL_GR_CTXSW_ZCULL_BIND,
            &mut params,
        );
        let ok = matches!(result, Ok(NvStatus::OK));
        self.channels[ch_idx].zcull_bound = ok;
        klog::record(
            if ok { b"GrZcOk" } else { b"GrZcErr" },
            u64::from(chan_h),
            va,
            pa,
            u64::from(result.unwrap_or_else(|e| e).0),
        );
    }

    /// Trial (`EXP_GFXP_BIND`, `EXP_COMPUTE_PREEMPT`): the two forms of
    /// `2080_1211h` that 621.47 issues for every software-scheduled graphics
    /// context (1419900c0 steps 3 and 4): the graphics form at 14198fcb2
    /// (140e725c0, selector 1: five buffers) and the compute form at
    /// 141990163 (140e74250). Both name the channel group and go to the
    /// adapter's client and subdevice. A refusal leaves the channel as it
    /// is without the switch (stock fails the context, 14198fcb2 ->
    /// C000000Dh).
    ///
    /// `None`: the graphics bind was sent and no reply came. Firmware may
    /// have taken it, so the buffers stay mapped and reserved until the
    /// channel's release is confirmed, and the caller must not go on to
    /// schedule the channel.
    #[inline(never)]
    unsafe fn bind_preemption(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        va_idx: usize,
        ch_idx: usize,
        group: u32,
    ) -> Option<()> {
        let mask = exp_mask();
        if mask & (EXP_GFXP_BIND | EXP_COMPUTE_PREEMPT) == 0 {
            return Some(());
        }
        let client = gsp.static_info.internal_client;
        let subdevice = gsp.static_info.internal_subdevice;
        if mask & EXP_GFXP_BIND != 0 {
            let specs = self.gr_global.gfxp;
            let fb = (0..MAX_GFXP_FB_SLOTS).find(|&i| {
                !self
                    .channels
                    .iter()
                    .any(|c| c.in_use && usize::from(c.gfxp_fb_tag) == i + 1)
            });
            let slot = self.vaspaces[va_idx].gfxp_free();
            let placed = match (fb, slot) {
                (Some(fb), Some(slot)) if specs.iter().any(|s| s.0 != 0) => {
                    let base = KMD_GFXP_VA_BASE + slot as u64 * GFXP_SLOT_STRIDE;
                    let (fb_base, fb_end) =
                        own_window(KMD_GFXP_FB_BASE, KMD_GFXP_FB_END, gsp.static_info.fb_length);
                    let pa = fb_base + fb as u64 * GFXP_SLOT_STRIDE;
                    nv_win_core::wddm_state::gfxp_layout(base, &specs)
                        .map(|(addresses, end)| (addresses, (end - base + 0xfff) & !0xfff))
                        .filter(|&(_, len)| len <= GFXP_SLOT_STRIDE && pa + len <= fb_end)
                        .map(|(addresses, len)| (fb, slot, pa, addresses, len))
                }
                _ => None,
            };
            let mapped = placed.filter(|&(_, slot, pa, _, len)| {
                unsafe { self.vaspaces[va_idx].map_gfxp(slot, pa, len) }.is_some()
            });
            if let Some((fb, slot, pa, addresses, len)) = mapped {
                mark_pt_dirty();
                flush_tlb_gb202(bar0);
                let ch = &mut self.channels[ch_idx];
                ch.gfxp_va_tag = slot as u8 + 1;
                ch.gfxp_fb_tag = fb as u8 + 1;
                let mut params =
                    nv_win_core::wddm_state::gfxp_bind_params(client, group, Some(&addresses));
                let result = gsp.forward_rm_control_obj_live(
                    bar0,
                    client,
                    subdevice,
                    CTRL_INTERNAL_GR_CTXSW_PREEMPTION_BIND,
                    &mut params,
                );
                let ok = matches!(result, Ok(NvStatus::OK));
                self.channels[ch_idx].gfxp_bound = ok;
                klog::record(
                    if ok { b"GfxpOk" } else { b"GfxpErr" },
                    u64::from(group),
                    addresses[0],
                    pa | (len >> 12),
                    u64::from(result.unwrap_or_else(|e| e).0),
                );
                match gfxp_bind_outcome(result) {
                    GfxpBind::Bound => {}
                    GfxpBind::Refused => self.unmap_gfxp(ch_idx, bar0),
                    GfxpBind::Unknown => return None,
                }
            } else {
                klog::record(
                    b"GfxpSkip",
                    u64::from(group),
                    fb.map_or(u64::MAX, |v| v as u64),
                    slot.map_or(u64::MAX, |v| v as u64),
                    u64::from(placed.is_some()),
                );
            }
        }
        if mask & EXP_COMPUTE_PREEMPT != 0 {
            let mut params = nv_win_core::wddm_state::compute_preemption_params(
                client,
                group,
                mask & EXP_COMPUTE_PREEMPT_B != 0,
            );
            let result = gsp.forward_rm_control_obj_live(
                bar0,
                client,
                subdevice,
                CTRL_INTERNAL_GR_CTXSW_PREEMPTION_BIND,
                &mut params,
            );
            klog::record(
                if matches!(result, Ok(NvStatus::OK)) {
                    b"CprOk"
                } else {
                    b"CprErr"
                },
                u64::from(group),
                u64::from(mask & EXP_COMPUTE_PREEMPT_B != 0),
                0,
                u64::from(result.unwrap_or_else(|e| e).0),
            );
        }
        Some(())
    }

    /// Write the entries of the channel's graphics preemption range
    /// invalid and give the range back. Caller: the bind was refused, or
    /// the release of the channel is confirmed.
    #[inline(never)]
    fn unmap_gfxp(&mut self, ch_idx: usize, bar0: &mut impl MmioAccess) {
        let ch = &mut self.channels[ch_idx];
        let slot = usize::from(ch.gfxp_va_tag).checked_sub(1);
        ch.gfxp_va_tag = 0;
        ch.gfxp_fb_tag = 0;
        ch.gfxp_bound = false;
        let vi = ch.vaspace_idx;
        if let (Some(slot), Some(va)) = (slot, self.vaspaces.get_mut(vi)) {
            va.unmap_gfxp(slot);
            mark_pt_dirty();
            flush_tlb_gb202(bar0);
        }
    }

    /// The KMD owns these mappings. Bind the channel after creating
    /// its objects, before scheduling. No physical page is reinitialized.
    #[inline(never)]
    fn bind_gr_channel(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        va_idx: usize,
        channel: u32,
        main_va: u64,
        patch_va: u64,
    ) -> Option<()> {
        let mut packet = GrPromotion::new(
            &mut self.rpc_buf,
            0,
            gsp.static_info.internal_client,
            channel,
        )?;
        packet.add(0, None, Some(main_va))?;
        packet.add(
            2,
            None,
            (self.gr_global.patch_size != 0).then_some(patch_va),
        )?;
        let mappings = &self.vaspaces[va_idx].global_gr_vas;
        if self
            .gr_global
            .specs
            .iter()
            .zip(mappings)
            .any(|(s, va)| (s.size != 0) != (*va != 0))
        {
            return None;
        }
        packet.bind_globals(self.gr_global.initialized, mappings)?;
        Self::send_promotion(gsp, bar0, packet, channel, 2)
    }

    /// Resolve both runqueues once per live adapter under the GSP lock.
    #[inline(never)]
    fn gr_objects(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        chan_h: u32,
        role: GrRole,
        ch_idx: usize,
        objects: &mut GrObjects,
    ) -> Option<()> {
        let client = gsp.static_info.internal_client;
        if self.gr_partners.primary == 0 {
            if let Some(inventory) = gsp
                .r620_engines
                .as_ref()
                .filter(|inv| inv.associations_queried())
            {
                self.gr_partners = inventory.gr_partners()?;
            } else {
                let subdev = gsp.static_info.internal_subdevice;
                self.gr_partners = GrPartners::discover(&mut self.rpc_buf, |cmd, p| {
                    // Reuse the same ordered class inventory as KMT and RM.
                    if cmd == nv_win_core::rmapi::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2
                        && let Some(inv) = &gsp.r620_engines
                    {
                        return inv.write(p) == NvStatus::OK;
                    }
                    let result = gsp.forward_rm_control_obj_live(bar0, client, subdev, cmd, p);
                    if !matches!(result, Ok(NvStatus::OK)) {
                        klog::record(
                            b"GrQuery",
                            u64::from(cmd),
                            p.len() as u64,
                            u64::from(result.unwrap_or_else(|e| e).0),
                            0,
                        );
                        return false;
                    }
                    true
                })?;
            }
        }
        objects.allocate(role, self.gr_partners, |class, engine, slot| {
            let h = self.alloc_rm_handle();
            // Flat R620 class parameters used by this GSP interface, as
            // verified by successful GB202 RM allocations before binding.
            zero_slice(&mut self.rpc_buf[..16]);
            let len = match class {
                CLASS_BLACKWELL_DMA_COPY_B => {
                    self.rpc_buf[..4].copy_from_slice(&1u32.to_le_bytes());
                    self.rpc_buf[4..8].copy_from_slice(&engine.to_le_bytes());
                    8
                }
                CLASS_FERMI_TWOD_A => 0,
                CLASS_BLACKWELL_COMPUTE_B
                | CLASS_BLACKWELL_B
                | CLASS_BLACKWELL_INLINE_TO_MEMORY => {
                    self.rpc_buf[..4].copy_from_slice(&2u32.to_le_bytes());
                    self.rpc_buf[8..12].copy_from_slice(&16u32.to_le_bytes());
                    16
                }
                _ => return None,
            };
            let ch = &self.channels[ch_idx];
            let asked = if class == CLASS_BLACKWELL_COMPUTE_B
                && ch.node_ordinal == 4
                && ch.chan_handle == chan_h
                && exp(EXP_REFUSE_OBJECT)
            {
                CLASS_REFUSED
            } else {
                class
            };
            let result =
                gsp.forward_rm_alloc_live(bar0, client, chan_h, h, asked, &mut self.rpc_buf[..len]);
            if !matches!(result, AllocReceipt::Absent(_)) {
                *slot = h;
            }
            if result == AllocReceipt::Accepted {
                Some(())
            } else {
                if matches!(result, AllocReceipt::Unresolved(_)) {
                    self.channels[ch_idx].owner = release::Owner::Unresolved;
                }
                klog::record(
                    b"GrObjErr",
                    u64::from(chan_h),
                    u64::from(class),
                    u64::from(engine),
                    u64::from(result.status().0),
                );
                None
            }
        })
    }

    /// Allocates the auxiliary `GR0` channels inside `tsg_h` before scheduling the group.
    #[inline(never)]
    unsafe fn alloc_gr0_siblings(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        va_idx: usize,
        ch_idx: usize,
        tsg_h: u32,
        main_va: u64,
        patch_va: u64,
        mut members: u32,
        compute_queue: bool,
        user_ring: Option<(u64, u32)>,
    ) -> u8 {
        let client = gsp.static_info.internal_client;
        let mut share = if exp(EXP_SHARED_SIBLINGS) {
            self.channels[ch_idx].share_handle
        } else {
            0
        };
        if share != 0 && exp(EXP_SIBLING_ASYNC_SHARE) && self.channels[ch_idx].sib_share_handle != 0
        {
            // A later call for members left for their first use: the
            // share of the earlier ones (only an accepted share is kept
            // while members are pending).
            share = self.channels[ch_idx].sib_share_handle;
        } else if share != 0 && exp(EXP_SIBLING_ASYNC_SHARE) {
            // Class 9067h, 10h bytes: address space, flags 1, id 0.
            let h = self.alloc_rm_handle();
            let va_h = self.vaspaces[va_idx].gsp_vaspace_handle;
            zero_slice(&mut self.rpc_buf[..0x10]);
            self.rpc_buf[0x00..0x04].copy_from_slice(&va_h.to_le_bytes());
            self.rpc_buf[0x04..0x08].copy_from_slice(&1u32.to_le_bytes());
            let res = gsp.forward_rm_alloc_live(
                bar0,
                client,
                tsg_h,
                h,
                CLASS_CONTEXT_SHARE,
                &mut self.rpc_buf[..0x10],
            );
            klog::record(
                b"HwShare",
                u64::from(self.channels[ch_idx].context_handle),
                u64::from(h),
                2,
                u64::from(res.status().0),
            );
            if !matches!(res, AllocReceipt::Absent(_)) {
                self.channels[ch_idx].sib_share_handle = h;
            }
            if res != AllocReceipt::Accepted {
                if matches!(res, AllocReceipt::Unresolved(_)) {
                    self.channels[ch_idx].owner = release::Owner::Unresolved;
                }
                return 0;
            }
            share = h;
        }
        let mut created = 0u8;
        let indexed = members & 1 != 0;
        // 0x141983625 allocates the producer before attached child
        // channels. Bits 1..31 retain sparse logical descriptor numbers.
        while members != 0 {
            let bit = members.trailing_zeros() as usize;
            members &= members - 1;
            let s = if bit == 0 { GP_PRODUCER } else { bit - 1 };
            let (Some(inst), Some(userd), Some(mthd), Some(gp), Some(fpb), Some(sem)) = (
                unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS) },
                unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS) },
                unsafe { DmaAllocation::alloc_coherent(0x1_0000, DEFAULT_DMA_MAX_PHYS) },
                unsafe {
                    DmaAllocation::alloc_coherent(SIB_GPFIFO_RING_BYTES, DEFAULT_DMA_MAX_PHYS)
                },
                unsafe { DmaAllocation::alloc_coherent(0x1_0000, DEFAULT_DMA_MAX_PHYS) },
                unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS) },
            ) else {
                break;
            };
            let Some((slot, base_va)) = self.vaspaces[va_idx].next_auxiliary() else {
                break;
            };
            // A hardware queue's ring is at the address user mode named
            // (stock: block +08h = the record's ring address, +10h = its
            // bytes / 8). The driver's own ring stays allocated and mapped
            // beside it, unused, so that release is the same for both.
            let (gp_va, gp_entries) = match user_ring {
                Some((va, entries)) => (va, entries),
                None => (base_va, sibling_capacity(s)),
            };
            let fpb_va = base_va + 0x8000;
            let sem_va = base_va + 0x1_8000;
            let (Some(a), Some(b), Some(c)) = (
                Span::dma(base_va, &gp),
                Span::dma(fpb_va, &fpb),
                Span::dma(sem_va, &sem),
            ) else {
                break;
            };
            let va = &mut self.vaspaces[va_idx];
            if unsafe { va.map_private(&[a, b, c]) }.is_none() {
                break;
            }
            va.auxiliary[slot / 64] |= 1u64 << (slot % 64);
            if let Some(Some(r)) = va.private.get_mut(self.channels[ch_idx].va_slot) {
                r.note_auxiliary(s, slot);
            }
            let chan_h = self.alloc_rm_handle();
            zero_slice(&mut self.rpc_buf[..0x178]);
            self.rpc_buf[0x08..0x10].copy_from_slice(&gp_va.to_le_bytes());
            self.rpc_buf[0x10..0x14].copy_from_slice(&gp_entries.to_le_bytes());
            // Standalone descriptors enter 0x141981ad0 directly at
            // 0x141983c06. Only the 0x141983820 constructor supplies
            // the role bits tested by 0x1419820bf.
            let role = if bit == 0 {
                GrRole::Producer
            } else if indexed {
                GrRole::Child
            } else if compute_queue {
                GrRole::ComputeQueue
            } else {
                GrRole::Graphics
            };
            self.rpc_buf[0x18..0x1c].copy_from_slice(&share.to_le_bytes());
            self.rpc_buf[0x88..0x8c].copy_from_slice(&ENGINE_GR0.to_le_bytes());
            write_mem_desc(&mut self.rpc_buf, 0x98, inst.phys_addr(), 0x1000);
            write_mem_desc(&mut self.rpc_buf, 0xb0, userd.phys_addr(), 0x200);
            write_mem_desc(&mut self.rpc_buf, 0xc8, inst.phys_addr(), 0x200);
            write_mem_desc(&mut self.rpc_buf, 0xe0, mthd.phys_addr(), 0x1_0000);
            let (flags, internal) = user_channel_flags(if indexed { 0x1000_0010 } else { 0 });
            self.rpc_buf[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
            self.rpc_buf[0xfc..0x100].copy_from_slice(&internal.to_le_bytes());
            let class = if created == 0 && exp(EXP_REFUSE_SIBLING) {
                CLASS_REFUSED
            } else {
                CLASS_BLACKWELL_CHANNEL_GPFIFO_B
            };
            let r_ch = gsp.forward_rm_alloc_live(
                bar0,
                client,
                tsg_h,
                chan_h,
                class,
                &mut self.rpc_buf[..0x178],
            );
            // Rejection still leaves the private aliases published.
            let sib = &mut self.channels[ch_idx].siblings[s];
            sib.gpfifo_dma = Some(gp);
            sib.fence_pb_dma = Some(fpb);
            sib.sem_dma = Some(sem);
            if r_ch != AllocReceipt::Accepted {
                klog::record(
                    b"SibFail",
                    u64::from(chan_h),
                    s as u64,
                    1,
                    u64::from(r_ch.status().0),
                );
            }
            if matches!(r_ch, AllocReceipt::Absent(_)) {
                break;
            }
            if matches!(r_ch, AllocReceipt::Unresolved(_)) {
                self.channels[ch_idx].owner = release::Owner::Unresolved;
            }
            let sib = &mut self.channels[ch_idx].siblings[s];
            sib.ready = false;
            sib.chan_handle = chan_h;
            sib.work_submit_token = 0;
            sib.gp_put = 0;
            sib.user_ring = user_ring.map_or(0, |(_, entries)| entries);
            sib.gpfifo_va = gp_va;
            sib.fence_pb_va = fpb_va;
            sib.sem_va = sem_va;
            sib.submitted_fence.clear();
            sib.sem_cpu_va.store(0, Ordering::Release);
            sib.instance_dma = Some(inst);
            sib.userd_dma = Some(userd);
            sib.mthdbuf_dma = Some(mthd);
            if let Some(fpb) = &mut sib.fence_pb_dma {
                unsafe { ptr::write_volatile(fpb.as_mut_ptr().add(0x40).cast::<u32>(), u32::MAX) };
            }
            if r_ch != AllocReceipt::Accepted {
                break;
            }
            // Shared backing is already initialized by the TSG owner.
            flush_tlb_gb202(bar0);
            let mut objects = GrObjects::default();
            let built = self.gr_objects(gsp, bar0, chan_h, role, ch_idx, &mut objects);
            let sib = &mut self.channels[ch_idx].siblings[s];
            sib.compute_handle = objects.compute;
            sib.gr3d_handle = objects.threed;
            sib.twod_handle = objects.twod;
            sib.i2m_handle = objects.inline;
            sib.i2m_class = if objects.inline != 0 {
                CLASS_BLACKWELL_INLINE_TO_MEMORY
            } else {
                0
            };
            sib.grce_handle = objects.copy;
            let bound = built.is_some()
                && self
                    .bind_gr_channel(gsp, bar0, va_idx, chan_h, main_va, patch_va)
                    .is_some();
            if !bound {
                klog::record(
                    b"SibFail",
                    u64::from(chan_h),
                    s as u64,
                    2 + u64::from(built.is_some()),
                    0,
                );
                break;
            }
            // 14198220a invokes 14197fa50 inside the constructor. Do
            // not visit the next member on failure. Storage order is
            // independent of construction order (producer lives last).
            let Some(token) = Self::submit_token(gsp, bar0, chan_h) else {
                klog::record(b"SibFail", u64::from(chan_h), s as u64, 4, 0);
                break;
            };
            self.channels[ch_idx].siblings[s].work_submit_token = token;
            created += 1;
        }
        flush_tlb_gb202(bar0);
        created
    }

    /// C36F0108 is mandatory for this capability-43 path (14197fc49).
    /// Keep transport failure distinct from a status returned by RM.
    #[inline(never)]
    fn submit_token(
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        channel: u32,
    ) -> Option<u32> {
        let mut bytes = [0u8; 4];
        let result = gsp.forward_rm_control_obj_live(
            bar0,
            gsp.static_info.internal_client,
            channel,
            CTRL_CHAN_GET_WORK_SUBMIT_TOKEN,
            &mut bytes,
        );
        let token = u32::from_le_bytes(bytes);
        (matches!(result, Ok(NvStatus::OK)) && token != 0).then_some(token)
    }

    /// One enable for the current shared group. For the compact copy
    /// path 1418a7629..7687 sets F12 and 141982310 selects the command.
    /// Ordinary graphics also has a late enable at 141983c62, including
    /// when the additional channel list is empty.
    #[inline(never)]
    fn enable_group(
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        channel: u32,
        group: u32,
        node: u32,
    ) -> bool {
        let Some((descriptor, options)) = nv_win_core::rmapi::schedule_descriptor(node) else {
            return false;
        };
        let schedule = nv_win_core::scheduler::schedule::Schedule {
            channel,
            group,
            flags: 1 << 12,
            descriptor,
            options,
        };
        let client = gsp.static_info.internal_client;
        let status = schedule
            .issue(|obj, cmd, p| gsp.forward_rm_control_obj_live(bar0, client, obj, cmd, p));
        // This provider submits to firmware directly. A failed or absent
        // enable is no evidence of runnable hardware. Retain ownership.
        matches!(status, Some(Ok(NvStatus::OK)))
    }

    /// Initialize members only after the parent group is enabled.
    #[inline(never)]
    /// `only`: the member bits to initialize (a sibling is initialized
    /// once: its first entry binds its objects and its semaphore starts
    /// at zero). `expected`: how many of them must come up.
    unsafe fn init_gr0_siblings(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        only: u32,
        expected: u32,
    ) -> bool {
        let mut ok_cnt = 0u32;
        let mut s = 0usize;
        while s < GR0_SIBLING_COUNT {
            let sib = &mut self.channels[ch_idx].siblings[s];
            let bit = if s == GP_PRODUCER { 1 } else { 2u32 << s };
            if sib.chan_handle == 0 || only & bit == 0 {
                s += 1;
                continue;
            }
            sib.ready = sib.work_submit_token != 0;
            if sib.user_ring != 0 {
                // The ring belongs to user mode: nothing of the driver's
                // may be queued on it, so no object binding from here.
                ok_cnt += u32::from(sib.ready);
                s += 1;
                continue;
            }
            if sib.ready {
                let mut init_gp = 0u64;
                if let Some(ref mut fpb) = sib.fence_pb_dma {
                    const INIT_OFF: usize = 0xFF00;
                    let p = unsafe { fpb.as_mut_ptr().add(INIT_OFF).cast::<u32>() };
                    let mut nw = 0usize;
                    let mut push_set_obj = |subch: u32, class_id: u32| {
                        let hdr = 0x2001_0000u32 | ((subch & 7) << 13);
                        unsafe {
                            ptr::write_volatile(p.add(nw), hdr);
                            ptr::write_volatile(p.add(nw + 1), class_id);
                        }
                        nw += 2;
                    };
                    if sib.gr3d_handle != 0 {
                        push_set_obj(0, CLASS_BLACKWELL_B);
                    }
                    if sib.compute_handle != 0 {
                        push_set_obj(1, CLASS_BLACKWELL_COMPUTE_B);
                    }
                    if sib.i2m_handle != 0 && sib.i2m_class != 0 {
                        push_set_obj(2, sib.i2m_class);
                    }
                    if sib.twod_handle != 0 {
                        push_set_obj(3, CLASS_FERMI_TWOD_A);
                    }
                    if sib.grce_handle != 0 {
                        push_set_obj(4, CLASS_BLACKWELL_DMA_COPY_B);
                    }
                    if sib.compute_handle != 0 {
                        // Exact stock nvlddmkm.sys 0x140e59341: NVCDC0_SET_NOTIFY_A (subch 1, method 0x0104, count=2)
                        let notify_va = sib.sem_va.wrapping_add(0x200);
                        unsafe {
                            ptr::write_volatile(p.add(nw), 0x2002_2041);
                            ptr::write_volatile(p.add(nw + 1), (notify_va >> 32) as u32);
                            ptr::write_volatile(p.add(nw + 2), notify_va as u32);
                        }
                        nw += 3;
                    }
                    if nw > 0 {
                        fence(Ordering::SeqCst);
                        let init_va = sib.fence_pb_va + (INIT_OFF as u64);
                        if let Ok(gp) = GpEntry::encode(
                            HostFormat::Hopper { segment_base: 0 },
                            init_va,
                            (nw * 4) as u32,
                            false,
                        ) {
                            init_gp = gp.0;
                        }
                    }
                }
                if let Some(ref mut sem) = self.channels[ch_idx].siblings[s].sem_dma {
                    let p = sem.as_mut_ptr().cast::<u64>();
                    unsafe { ptr::write_volatile(p, 0) };
                    fence(Ordering::SeqCst);
                    self.channels[ch_idx].siblings[s]
                        .sem_cpu_va
                        .store(p as u64, Ordering::Release);
                }
                if init_gp != 0 {
                    let sib = &mut self.channels[ch_idx].siblings[s];
                    if let (Some(ref mut gpfifo), Some(ref mut userd)) =
                        (sib.gpfifo_dma.as_mut(), sib.userd_dma.as_mut())
                    {
                        let gp_ptr = gpfifo.as_mut_ptr().cast::<u64>();
                        let put = sib.gp_put;
                        unsafe {
                            ptr::write_volatile(
                                gp_ptr.add((put & (sibling_capacity(s) - 1)) as usize),
                                init_gp,
                            );
                        }
                        let new_put = (put + 1) & (sibling_capacity(s) - 1);
                        sib.gp_put = new_put;
                        fence(Ordering::SeqCst);
                        unsafe {
                            ptr::write_volatile(
                                userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                                new_put,
                            );
                        }
                        fence(Ordering::SeqCst);
                        bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, sib.work_submit_token);
                        ok_cnt += 1;
                    }
                }
            }
            s += 1;
        }
        ok_cnt == expected
    }

    /// Build the sibling channels `need` (member bits) of channel
    /// `ch_idx` that were left for their first use, on behalf of the
    /// submission that is about to write to them. The channel's group is
    /// scheduled already, so the schedule control is issued again for the
    /// new members, as it is for a compute queue's channel that joins a
    /// running group. The caller holds the GSP owner guard and runs at
    /// passive level (the dispatcher of the completion thread).
    ///
    /// A failed batch stays owned for release. No later request may
    /// schedule a group containing an incompletely constructed member.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding the GSP owner lock and
    /// exclusive access to `self`, with a valid mapped `bar0`.
    #[inline(never)]
    pub unsafe fn materialize_members(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        need: u32,
    ) -> Materialized {
        let Some(ch) = self.channels.get(ch_idx) else {
            return Materialized::Failed;
        };
        let build = need & ch.lazy_pending;
        if build == 0 {
            return if need & ch.lazy_failed != 0 {
                Materialized::Failed
            } else {
                Materialized::Ready
            };
        }
        let (va_idx, tsg_h, chan_h, node) = (
            ch.vaspace_idx,
            ch.tsg_handle,
            ch.chan_handle,
            ch.node_ordinal,
        );
        let (main_va, patch_va, compute_queue) =
            (ch.lazy_main_va, ch.lazy_patch_va, ch.lazy_compute_queue);
        let usable = ch.in_use
            && ch.ready
            && !ch.orphan
            && va_idx < MAX_HW_VASPACES
            && self.vaspaces[va_idx].attached()
            && !self.group_has_failed_member(ch);
        // Asked for once, whatever the outcome.
        let ch = &mut self.channels[ch_idx];
        ch.lazy_pending &= !build;
        ch.lazy_failed |= build;
        let Some(gsp) =
            gsp.filter(|g| usable && g.ready && ch.matches_session(&self.vaspaces[va_idx], g))
        else {
            klog::record(b"LazyFail", u64::from(chan_h), u64::from(build), 0, 0);
            return Materialized::Failed;
        };
        let t0 = unsafe { KeQueryUnbiasedInterruptTime() };
        let created = unsafe {
            self.alloc_gr0_siblings(
                gsp,
                bar0,
                va_idx,
                ch_idx,
                tsg_h,
                main_va,
                patch_va,
                build,
                compute_queue,
                None,
            )
        };
        // Keep the partial token mask for the failure record.
        let mut built = 0u32;
        let mut left = build;
        while left != 0 {
            let bit = left.trailing_zeros();
            left &= left - 1;
            if self.channels[ch_idx].siblings[bit as usize - 1].work_submit_token != 0 {
                built |= 1 << bit;
            }
        }
        debug_assert_eq!(built.count_ones(), u32::from(created));
        // 621.47 141990b90 returns before A06C0101 on any child failure.
        let started = built == build
            && Self::enable_group(gsp, bar0, chan_h, tsg_h, node)
            && unsafe { self.init_gr0_siblings(bar0, ch_idx, built, built.count_ones()) };
        gsp.drain_events_to_klog(bar0);
        let us = unsafe { KeQueryUnbiasedInterruptTime() }.wrapping_sub(t0) / 10;
        if started {
            self.channels[ch_idx].lazy_failed &= !built;
        }
        klog::record(
            if started { b"LazySib" } else { b"LazyFail" },
            u64::from(chan_h),
            (u64::from(build) << 32) | u64::from(built),
            1,
            us,
        );
        if started {
            Materialized::Ready
        } else {
            Materialized::Failed
        }
    }

    /// A channel for a hardware queue whose GPFIFO ring user mode owns
    /// (`Trial\HwQueues`, issue #153): one more member of the context's
    /// channel group, allocated as the group's other members are, with the
    /// ring at the address and size user mode named.
    ///
    /// READ in 621.47: stock allocates one channel per hardware queue
    /// under the context's group with block `+08h` = the ring's GPU
    /// address and `+10h` = its entry count, then asks for the work-submit
    /// token (`C36F0108h`). Where this differs from the driver's own
    /// members: no entry of the driver's is ever queued on the ring, so
    /// the objects are not bound from here and the member has no fence of
    /// the driver's.
    ///
    /// BOUNDARY: USERD is the driver's own page, as for every other
    /// member. Stock takes it from a per-GPU pool instead (READ: slot
    /// reserved with the ring's allocation, handle FF00A000h + slot in
    /// block `+24h`, offset (slot & 7) * 200h in `+48h`); whether user
    /// mode reads that page itself is not known, and if it does this form
    /// is not enough. The hardware channel id user mode is told is not
    /// obtained from the firmware here; the caller reports the token's low
    /// word (INFERRED to be the id) and says so.
    ///
    /// The caller holds the GSP owner guard at passive level. Returns the
    /// member's slot and its token.
    #[inline(never)]
    pub unsafe fn open_queue_ring(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        ring_va: u64,
        entries: u32,
    ) -> Option<(usize, u32)> {
        let ch = self.channels.get(ch_idx)?;
        let (va_idx, tsg_h, chan_h, node) = (
            ch.vaspace_idx,
            ch.tsg_handle,
            ch.chan_handle,
            ch.node_ordinal,
        );
        let (main_va, patch_va) = (ch.main_ctx_va, ch.patch_ctx_va);
        let usable = ch.in_use
            && ch.ready
            && !ch.orphan
            && !ch.stuck
            && va_idx < MAX_HW_VASPACES
            && self.vaspaces[va_idx].attached()
            && !self.group_has_failed_member(ch);
        // A member slot nothing else of the context is waiting for. The
        // producer's slot is never taken.
        let slot = (0..GP_PRODUCER).rev().find(|&s| {
            ch.siblings[s].chan_handle == 0 && (ch.lazy_pending | ch.lazy_failed) & (2 << s) == 0
        })?;
        if !usable || !entries.is_power_of_two() || ring_va == 0 || ring_va & 0xfff != 0 {
            return None;
        }
        let gsp = gsp.filter(|g| g.ready && ch.matches_session(&self.vaspaces[va_idx], g))?;
        let bit = 2u32 << slot;
        let created = unsafe {
            self.alloc_gr0_siblings(
                gsp,
                bar0,
                va_idx,
                ch_idx,
                tsg_h,
                main_va,
                patch_va,
                bit,
                false,
                Some((ring_va, entries)),
            )
        };
        let token = self.channels[ch_idx].siblings[slot].work_submit_token;
        // As for members built on first use: the group is scheduled
        // already, so the schedule control is issued again.
        let started = created == 1
            && token != 0
            && Self::enable_group(gsp, bar0, chan_h, tsg_h, node)
            && unsafe { self.init_gr0_siblings(bar0, ch_idx, bit, 1) };
        gsp.drain_events_to_klog(bar0);
        klog::record(
            if started { b"HwQChan" } else { b"HwQChFail" },
            u64::from(chan_h) | (slot as u64) << 32,
            u64::from(self.channels[ch_idx].siblings[slot].chan_handle),
            ring_va,
            u64::from(entries) | u64::from(token) << 32,
        );
        if !started {
            // The member stays owned for release with its group; it is
            // never kicked.
            self.channels[ch_idx].siblings[slot].ready = false;
            self.channels[ch_idx].lazy_failed |= bit;
            return None;
        }
        Some((slot, token))
    }

    /// The member of channel `ch_idx` that is the hardware queue user mode
    /// names by `channel_id` (the id it was told at creation: the low word
    /// of the member's token), with this ring and room for `count` entries.
    pub fn find_queue_ring(
        &self,
        ch_idx: usize,
        channel_id: u32,
        ring_va: u64,
        count: u32,
    ) -> Option<usize> {
        let ch = self.channels.get(ch_idx)?;
        (0..GP_PRODUCER).find(|&s| {
            let sib = &ch.siblings[s];
            sib.ready
                && count != 0
                && count < sib.user_ring
                && sib.gpfifo_va == ring_va
                && sib.work_submit_token & 0xffff == channel_id
        })
    }

    /// `DxgkDdiDestroyHwQueue`: the member is never kicked again. Its
    /// channel is released with the context's group (stock frees it
    /// here; that release is not written yet).
    pub fn close_queue_ring(&mut self, ch_idx: usize, slot: usize) {
        if let Some(sib) = self
            .channels
            .get_mut(ch_idx)
            .and_then(|ch| ch.siblings.get_mut(slot))
            && sib.user_ring != 0
        {
            sib.ready = false;
        }
    }

    /// Whether [`Self::kick_queue_ring`] would write. A submission that
    /// names several channels is checked whole before its first write.
    pub fn can_kick_queue_ring(&self, ch_idx: usize, slot: usize, put: u32) -> bool {
        let Some(ch) = self.channels.get(ch_idx) else {
            return false;
        };
        if !ch.in_use || !ch.ready || ch.orphan || ch.stuck || slot >= GP_PRODUCER {
            return false;
        }
        let sib = &ch.siblings[slot];
        sib.ready
            && sib.user_ring != 0
            && put < sib.user_ring
            && sib.work_submit_token != 0
            && sib.userd_dma.is_some()
    }

    /// The whole of a hardware-queue submission on the driver's side
    /// (READ in 621.47): the new put index to USERD `+8Ch`, then the
    /// channel's token to the doorbell. User mode has written the ring.
    /// Nothing is written unless the member is a live user-ring member
    /// and `put` lies inside its ring.
    #[inline(never)]
    pub unsafe fn kick_queue_ring(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        slot: usize,
        put: u32,
    ) -> bool {
        if !self.can_kick_queue_ring(ch_idx, slot, put) {
            return false;
        }
        let sib = &mut self.channels[ch_idx].siblings[slot];
        let Some(userd) = sib.userd_dma.as_mut() else {
            return false;
        };
        sib.gp_put = put;
        fence(Ordering::SeqCst);
        unsafe {
            ptr::write_volatile(
                userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                put,
            );
        }
        fence(Ordering::SeqCst);
        trial_count(TC_KICK);
        bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, sib.work_submit_token);
        true
    }

    /// Enqueues a slice of GPFIFO entries + WFI `SEM_RELEASE(fence_id)` on `siblings[s]` and rings doorbell.
    #[inline(never)]
    unsafe fn ring_sibling_slice(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        s: usize,
        entries: &[u64],
        fence_id: u32,
        tsg_sync: Option<GpSync>,
        staged: u32,
        announce: bool,
    ) {
        let sib = &mut self.channels[ch_idx].siblings[s];
        if sib.user_ring != 0 {
            // Never write an entry to a ring user mode owns.
            return;
        }
        let (Some(ref mut gpfifo), Some(ref mut fence_pb), Some(ref mut userd)) = (
            sib.gpfifo_dma.as_mut(),
            sib.fence_pb_dma.as_mut(),
            sib.userd_dma.as_mut(),
        ) else {
            return;
        };
        let gp_ptr = gpfifo.as_mut_ptr().cast::<u64>();
        let mut put = sib.gp_put;
        if let Some(gate) = tsg_sync {
            let acq_off = gp_sync_offset(fence_id);
            let acq_ptr = unsafe { fence_pb.as_mut_ptr().add(acq_off).cast::<u32>() };
            for (i, v) in gate.words(true).into_iter().enumerate() {
                unsafe { ptr::write_volatile(acq_ptr.add(i), v) };
            }
            let acq_va = sib.fence_pb_va + (acq_off as u64);
            if let Ok(gp_acq) =
                GpEntry::encode(HostFormat::Hopper { segment_base: 0 }, acq_va, 24, false)
            {
                unsafe {
                    ptr::write_volatile(
                        gp_ptr.add((put & (sibling_capacity(s) - 1)) as usize),
                        gp_acq.0,
                    )
                };
                put = (put + 1) & (sibling_capacity(s) - 1);
            }
        }
        put = (put + staged) & (sibling_capacity(s) - 1);
        for &entry in entries {
            if entry != 0 {
                unsafe {
                    ptr::write_volatile(
                        gp_ptr.add((put & (sibling_capacity(s) - 1)) as usize),
                        entry,
                    )
                };
                put = (put + 1) & (sibling_capacity(s) - 1);
            }
        }
        let slot_off = gp_completion_offset(fence_id);
        let pb_ptr =
            unsafe { progress_before_completion(fence_pb, slot_off, sib.fence_pb_va, put) };
        unsafe {
            ptr::write_volatile(pb_ptr.add(0), 0x2005_0017);
            ptr::write_volatile(pb_ptr.add(1), sib.sem_va as u32);
            ptr::write_volatile(pb_ptr.add(2), (sib.sem_va >> 32) as u32);
            ptr::write_volatile(pb_ptr.add(3), fence_id);
            ptr::write_volatile(pb_ptr.add(4), 0);
            // 32-bit RELEASE | WFI so sibling work completes before fence signals
            ptr::write_volatile(pb_ptr.add(5), 0x0010_0001);
        }
        // With completion by interrupt, this channel announces its own
        // release as the context's channel does (`NON_STALL_INTERRUPT`):
        // the fence waits for every armed sibling, and a sibling that
        // finishes last would otherwise be seen only at the wait's timeout.
        if announce {
            unsafe {
                ptr::write_volatile(pb_ptr.add(6), 0x2001_0008);
                ptr::write_volatile(pb_ptr.add(7), 0);
            }
        }
        let pb_va = sib.fence_pb_va + (slot_off as u64);
        if let Ok(gp_fence) = GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            pb_va,
            if announce { 56 } else { 48 },
            false,
        ) {
            unsafe {
                ptr::write_volatile(
                    gp_ptr.add((put & (sibling_capacity(s) - 1)) as usize),
                    gp_fence.0,
                )
            };
            put = (put + 1) & (sibling_capacity(s) - 1);
        }
        sib.gp_put = put;
        fence(Ordering::SeqCst);
        unsafe {
            ptr::write_volatile(
                userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                put,
            );
        }
        fence(Ordering::SeqCst);
        trial_count(TC_KICK);
        trial_count(if s == GP_PRODUCER {
            TC_KICK_PRODUCER_LIST
        } else {
            TC_KICK_SIBLING
        });
        bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, sib.work_submit_token);
    }

    /// Read the scheduled channel under gsp_lock. Slot identity and
    /// backing must both match. An 1813 response alone is insufficient.
    #[inline(never)]
    pub fn installed_directory(
        &self,
        index: usize,
    ) -> Option<nv_win_core::wddm_state::directory::Installed> {
        let ch = self.channels.get(index)?;
        let va = self.vaspaces.get(ch.vaspace_idx)?;
        if !ch.in_use
            || !ch.ready
            || ch.work_submit_token == 0
            || !va.attached()
            || !ch.tracking_backed(va, ch.va_slot)
        {
            return None;
        }
        let instance = ch.instance_dma.as_ref()?;
        if instance.size() < 0x208 {
            return None;
        }
        // The live, coherent instance is page aligned. Sample both
        // halves of RAMIN.PAGE_DIR_BASE as a single aligned field.
        let pdb = unsafe { ptr::read_volatile(instance.as_ptr().add(0x200).cast::<u64>()) };
        nv_win_core::wddm_state::directory::Installed::coherent(
            va.root_pd2_pa,
            ch.vaspace_idx,
            va.pd4_dma.as_ref()?.phys_addr(),
            pdb,
            ch.fence_pb_va,
        )
    }

    /// Give back the private slots of address space `va_idx` whose
    /// channel is gone, as 621.47 gives the image of a context back with
    /// the context (141924760, see `private`). A slot is reserved and no
    /// channel in use has it only after `retire_storage`, which follows a
    /// confirmed release or a creation the firmware never saw. Its
    /// entries are written invalid; its pages and the slot are freed once
    /// the invalidate is reported complete, otherwise at a later call.
    #[inline(never)]
    pub(crate) fn settle_private(&mut self, va_idx: usize, bar0: &mut impl MmioAccess) {
        let zcull = self.gr_global.zcull;
        let Some(va) = self.vaspaces.get_mut(va_idx) else {
            return;
        };
        if !va.in_use {
            return;
        }
        let mut withdrawn = 0u64;
        for slot in 0..MAX_VA_CHANNELS {
            if va.private[slot].is_none()
                || self
                    .channels
                    .iter()
                    .any(|c| c.in_use && c.vaspace_idx == va_idx && c.va_slot == slot)
            {
                continue;
            }
            let image = nv_win_core::wddm_state::zcull_slot(
                KMD_ZCULL_VA_BASE,
                KMD_ZCULL_VA_END,
                zcull,
                slot,
            )
            .map(|start| (start, zcull.size as u64));
            withdrawn += u64::from(va.withdraw_private(slot, image));
        }
        if !va.withdrawn_pending() {
            return;
        }
        mark_pt_dirty();
        let done = retire_translations_gb202(bar0);
        let freed = if done { va.free_withdrawn() } else { 0 };
        klog::record(
            if done { b"PrivFree" } else { b"PrivHeld" },
            va_idx as u64,
            withdrawn,
            freed as u64,
            va.private.iter().filter(|p| p.is_some()).count() as u64,
        );
    }

    /// Called under gsp_lock after withdrawing the channel from the
    /// producer. No new references can appear on a detached VA space.
    /// The next bind reaps slots that finish asynchronously.
    #[inline(never)]
    pub(crate) fn reclaim_directory(
        &mut self,
        slot: usize,
        retained: u64,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
    ) {
        let Some(va) = self.vaspaces.get_mut(slot) else {
            return;
        };
        if !va.in_use
            || self
                .channels
                .iter()
                .any(|ch| ch.in_use && ch.vaspace_idx == slot)
        {
            return;
        }
        // A pending ALLOC still owns the key. It cannot be replaced or
        // released until the original registration has a known outcome.
        if va.uncertain_owner {
            return;
        }
        // PD2 can be recycled by Windows before an older CE invalidate
        // retires. Detach this key even if RM is temporarily unavailable.
        va.root_pd2_pa = 0;
        if retained & (1u64 << slot) != 0 {
            return;
        }
        if !va.release_directory(gsp, bar0) {
            return;
        }
        va.pd_bound = false;
        va.pd4_dma.take();
        va.pd3_dma.take();
        va.kmd_pd1_dma.take();
        va.kmd_pd0_dma.take();
        va.kmd_pt_dma.take();
        va.umd_provider_dma.take();
        for pt in &mut va.kmd_gr_pts {
            pt.take();
        }
        va.gfxp_pd0.take();
        for pt in &mut va.gfxp_pts {
            pt.take();
        }
        va.gfxp_used = 0;
        // The released directory no longer contains any private leaves.
        for slot in &mut va.private {
            slot.take();
        }
        for word in &mut va.auxiliary {
            *word = core::hint::black_box(0);
        }
        va.paging_backing.retire();
        va.paging = primary::Source::Absent;
        va.paging_aliases_mapped = false;
        va.global_gr_vas = [0; GR_GLOBAL_COUNT];
        va.next_gr_va = KMD_GR_VA_BASE;
        va.in_use = false;
    }

    /// Ensures the `HwVaSpace` has a live GSP-RM `FERMI_VASPACE_A` bound to `PD4 -> PD3 -> root_pd2_pa`.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding the GSP owner lock and
    /// exclusive access to `self`, with `root_pd2_pa` naming a valid 4 KiB-aligned
    /// root page directory in `root_ap`. `retained` must have bit `1u64 << slot`
    /// set for every VA-space slot whose page tables may still be referenced by
    /// queued or in-flight GPU work until that work completes; any unretained
    /// channel-less slot may have its page tables reclaimed and freed by
    /// `reclaim_directory` during this call.
    #[inline(never)]
    pub unsafe fn bind_vaspace_live(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        root_pd2_pa: u64,
        retained: u64,
        root_ap: Aperture,
    ) -> Option<usize> {
        // A new 90F1 must have the same client and Device required by
        // owned_by on reuse and FREE. Check before reclaiming any slot.
        let client = gsp.static_info.internal_client;
        let device = gsp.static_info.internal_device;
        if !gsp.ready || client == 0 || device == 0 || root_ap != Aperture::SystemCoherent {
            return None;
        }
        for v in 0..MAX_HW_VASPACES {
            self.reclaim_directory(v, retained, Some(gsp), bar0);
        }
        let idx = unsafe { self.get_or_create_vaspace(root_pd2_pa)? };
        let va = &self.vaspaces[idx];
        if va.gsp_vaspace_handle != 0 && !va.owned_by(client, device) {
            return None;
        }
        let pde3 = encode_pde_v3(root_pd2_pa, root_ap, true).ok()?;
        let pd3 = self.vaspaces[idx].pd3_dma.as_mut()?;
        unsafe { ptr::write_volatile(pd3.as_mut_ptr().cast::<u64>(), pde3) };
        fence(Ordering::SeqCst);

        // 1. Allocate externally owned FERMI_VASPACE_A (0x90f1) if not yet allocated.
        if self.vaspaces[idx].gsp_vaspace_handle == 0 {
            let va_h = self.alloc_rm_handle();
            zero_slice(&mut self.rpc_buf[..0x38]);
            // +0x00 index = 0 (GPU_NEW), +0x04 flags = 0x08 (IS_EXTERNALLY_OWNED)
            self.rpc_buf[0x04..0x08].copy_from_slice(&0x08u32.to_le_bytes());
            // +0x20 bigPageSize = 0x10000 (64 KiB)
            self.rpc_buf[0x20..0x24].copy_from_slice(&0x1_0000u32.to_le_bytes());
            let res = gsp.forward_rm_alloc_live(
                bar0,
                client,
                device,
                va_h,
                CLASS_FERMI_VASPACE_A,
                &mut self.rpc_buf[..0x38],
            );
            let st_raw = res.status().0;
            klog::record(
                b"HwVaAl",
                u64::from(va_h),
                u64::from(st_raw),
                root_pd2_pa,
                root_pd2_pa >> 32,
            );
            if matches!(res, AllocReceipt::Absent(_)) {
                return None;
            }
            let va = &mut self.vaspaces[idx];
            va.record_directory(client, device, va_h);
            if matches!(res, AllocReceipt::Unresolved(_)) {
                va.uncertain_owner = true;
                return None;
            }
        }

        // 2. Bind PD4 PA via NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY (0x0080_1813).
        if !self.vaspaces[idx].pd_bound {
            let pd4_pa = self.vaspaces[idx].pd4_dma.as_ref()?.phys_addr();
            let va_h = self.vaspaces[idx].gsp_vaspace_handle;
            zero_slice(&mut self.rpc_buf[..0x20]);
            // +0x00 physAddress = pd4_pa
            self.rpc_buf[0x00..0x08].copy_from_slice(&pd4_pa.to_le_bytes());
            // +0x08 numEntries = 2 (Ver3 PD4)
            self.rpc_buf[0x08..0x0c].copy_from_slice(&2u32.to_le_bytes());
            // +0x0c flags = SYSMEM_COH(1) | ALL_CHANNELS(8) | IGNORE_CHANNEL_BUSY(0x10)
            self.rpc_buf[0x0c..0x10].copy_from_slice(&0x19u32.to_le_bytes());
            // +0x10 hVASpace = va_h
            self.rpc_buf[0x10..0x14].copy_from_slice(&va_h.to_le_bytes());
            let res = gsp.forward_rm_control_obj_live(
                bar0,
                client,
                device,
                CTRL_DMA_SET_PAGE_DIRECTORY,
                &mut self.rpc_buf[..0x20],
            );
            let st_raw = match res {
                Ok(s) => s.0,
                Err(e) => e.0,
            };
            klog::record(b"HwVaPd", u64::from(va_h), u64::from(st_raw), pd4_pa, 0);
            if matches!(res, Ok(NvStatus::OK)) {
                self.vaspaces[idx].pd_bound = true;
            } else {
                return None;
            }
        }
        Some(idx)
    }

    /// Ensures WDDM context `context_handle` (`node_ordinal`) has a live scheduled Blackwell hardware channel.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding the GSP owner lock and
    /// exclusive access to `self`, with a valid mapped `bar0`.
    #[inline(never)]
    pub unsafe fn ensure_channel_live(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar0: &mut MappedBar0,
        context_handle: u32,
        node_ordinal: u32,
        va_idx: usize,
        members: u32,
    ) -> Option<usize> {
        if !gsp.ready || context_handle == 0 || va_idx >= MAX_HW_VASPACES {
            return None;
        }
        // 14197f14b, 140e4a44b and 14197fbc3 consume the same
        // descriptor engine. Resolve it before allocating or mapping DMA.
        let route = nv_win_core::rmapi::channel_engine(node_ordinal, gsp.r620_engines.as_ref())?;
        let engine_type = route.id();
        let va = &self.vaspaces[va_idx];
        if !va.attached() {
            return None;
        }
        for (i, ch) in self.channels.iter().enumerate() {
            if ch.in_use && ch.context_handle == context_handle {
                let registered = matches!(ch.owner, release::Owner::Registered { .. });
                return (ch.ready
                    && ch.vaspace_idx == va_idx
                    && ch.node_ordinal == node_ordinal
                    && ch.matches_session(va, gsp)
                    && (!registered || members == 0))
                    .then_some(i);
            }
        }
        let va_h = va.gsp_vaspace_handle;
        if !va.owned_by(
            gsp.static_info.internal_client,
            gsp.static_info.internal_device,
        ) {
            return None;
        }
        let client = gsp.static_info.internal_client;
        let device = gsp.static_info.internal_device;
        let service = if node_ordinal == nv_win_core::wddm_state::PAGING_NODE
            && !matches!(va.paging, primary::Source::Absent)
        {
            // Dedicated service, single physical member. Never let another
            // producer race the same semaphore or reuse an old creation.
            if members != 0
                || va.paging_backing.slot().is_some()
                || self
                    .channels
                    .iter()
                    .any(|c| c.in_use && c.node_ordinal == node_ordinal)
                || !matches!(route, nv_win_core::rmapi::ChannelEngine::Copy(_))
            {
                return None;
            }
            Some(va.paging.get(client, va_h)?.geometry()?)
        } else {
            None
        };
        // Three slots: one in the adapter's table, one in the address
        // space (it fixes the private addresses and stays reserved until
        // the channel is released and its mappings are withdrawn), and for
        // a graphics channel one in video memory. Without the first two
        // the context gets no channel.
        // A slot whose channel is released comes back first (`settle_private`).
        self.settle_private(va_idx, bar0);
        let va = &self.vaspaces[va_idx];
        let ch_slot = (0..MAX_HW_CHANNELS).find(|&i| !self.channels[i].in_use);
        let va_slot = (0..MAX_VA_CHANNELS).find(|&i| {
            va.private[i].is_none()
                && va.paging_backing.slot() != Some(i)
                && !self
                    .channels
                    .iter()
                    .any(|c| c.in_use && c.vaspace_idx == va_idx && c.va_slot == i)
        });
        let (Some(ch_idx), Some(va_slot)) = (ch_slot, va_slot) else {
            klog::record(
                b"HwChFull",
                u64::from(context_handle),
                u64::from(node_ordinal),
                self.channels.iter().filter(|c| c.in_use).count() as u64,
                (u64::from(va_slot.is_none()) << 32)
                    | va.private.iter().filter(|p| p.is_some()).count() as u64,
            );
            return None;
        };
        // `EXP_SHARED_GROUP`: the group, `MAIN` and patch addresses of the
        // node-3 channel this node-4 channel joins.
        let shared = route == nv_win_core::rmapi::ChannelEngine::Graphics
            && service.is_none()
            && exp(EXP_SHARED_GROUP);
        let host = if shared && node_ordinal == 4 {
            self.channels.iter().enumerate().find_map(|(i, c)| {
                (c.may_host(va_idx)
                    && c.matches_session(va, gsp)
                    && !self.group_has_failed_member(c))
                .then_some((i, c.tsg_handle, c.main_ctx_va, c.patch_ctx_va))
            })
        } else {
            None
        };
        let fb_slot_tag = if host.is_some() {
            0
        } else if route == nv_win_core::rmapi::ChannelEngine::Graphics {
            (0..MAX_FB_SLOTS)
                .find(|&i| {
                    !self
                        .channels
                        .iter()
                        .any(|c| c.in_use && c.fb_slot() == Some(i))
                })
                .map_or(0, |i| i as u8 + 1)
        } else {
            0
        };

        let instance_dma = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let userd_dma = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let mthdbuf_dma = unsafe { DmaAllocation::alloc_coherent(0x1_0000, DEFAULT_DMA_MAX_PHYS)? };
        let err_notif_dma = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
        let ch_va_base = private_pb_base(va_slot);
        // Fixed VA slot stride. The GP capacity and the mapped extent
        // are separate properties, determined before the allocation RPC.
        let gpfifo_va = primary_gp_base(va_slot);
        let (gpfifo_dma, fence_pb_dma, sem_dma, fence_pb_va, sem_va, entries) = if let Some(g) =
            service
        {
            unsafe { self.map_paging_queue(va_idx, va_slot, gpfifo_va, g.allocation as usize)? };
            (
                None,
                None,
                None,
                gpfifo_va + u64::from(g.tracking),
                0,
                g.entries,
            )
        } else {
            let gp =
                unsafe { DmaAllocation::alloc_coherent(GPFIFO_RING_BYTES, DEFAULT_DMA_MAX_PHYS)? };
            let pb = unsafe { DmaAllocation::alloc_coherent(0x1_f000, DEFAULT_DMA_MAX_PHYS)? };
            let sem = unsafe { DmaAllocation::alloc_coherent(0x1000, DEFAULT_DMA_MAX_PHYS)? };
            let sem_va = ch_va_base + 0x1_f000;
            let reservation = private::Reservation::new()?;
            let va = &mut self.vaspaces[va_idx];
            unsafe {
                va.map_private(&[
                    Span::dma(gpfifo_va, &gp)?,
                    Span::dma(ch_va_base, &pb)?,
                    Span::dma(sem_va, &sem)?,
                ])?;
            }
            va.private[va_slot] = Some(reservation);
            (
                Some(gp),
                Some(pb),
                Some(sem),
                ch_va_base,
                sem_va,
                GPFIFO_ENTRIES,
            )
        };
        // Install ownership before the first ALLOC. Until there is a
        // confirmed reply, neither scheduling nor destruction is allowed.
        let ch = &mut self.channels[ch_idx];
        ch.in_use = true;
        ch.trial_muted.store(0, Ordering::Relaxed);
        ch.owner = release::Owner::Unresolved;
        ch.ready = false;
        ch.context_handle = context_handle;
        ch.node_ordinal = node_ordinal;
        ch.vaspace_idx = va_idx;
        ch.va_slot = va_slot;
        ch.fb_slot_tag = fb_slot_tag;
        ch.share_handle = 0;
        ch.sib_share_handle = 0;
        ch.lazy_pending = 0;
        ch.lazy_failed = 0;
        ch.guest_of = host.map_or(0, |(i, ..)| i as u16 + 1);
        ch.enable_sent = false;
        ch.owner_pid = 0;
        ch.submissions.store(0, Ordering::Relaxed);
        ch.rm_client = client;
        ch.gp_put = 0;
        ch.gpfifo_va = gpfifo_va;
        ch.fence_pb_va = fence_pb_va;
        ch.sem_va = sem_va;
        ch.pb0_ring_base = 0;
        ch.pending_sib_mask.store(0, Ordering::Release);
        ch.instance_dma = Some(instance_dma);
        ch.userd_dma = Some(userd_dma);
        ch.mthdbuf_dma = Some(mthdbuf_dma);
        ch.err_notif_dma = Some(err_notif_dma);
        ch.gpfifo_dma = gpfifo_dma;
        ch.fence_pb_dma = fence_pb_dma;
        ch.sem_dma = sem_dma;
        if let Some(ref mut pb) = ch.fence_pb_dma {
            unsafe { ptr::write_volatile(pb.as_mut_ptr().add(0x40).cast::<u32>(), u32::MAX) };
        }

        // 1. Allocate TSG (KEPLER_CHANNEL_GROUP_A 0xa06c, 0x20 B), or
        // join the host's.
        let (tsg_h, res_tsg) = if let Some((_, group, ..)) = host {
            (group, AllocReceipt::Accepted)
        } else {
            let tsg_h = self.alloc_rm_handle();
            zero_slice(&mut self.rpc_buf[..0x20]);
            self.rpc_buf[0x08..0x0c].copy_from_slice(&va_h.to_le_bytes());
            self.rpc_buf[0x0c..0x10].copy_from_slice(&engine_type.to_le_bytes());
            let res = gsp.forward_rm_alloc_live(
                bar0,
                client,
                device,
                tsg_h,
                CLASS_KEPLER_CHANNEL_GROUP_A,
                &mut self.rpc_buf[..0x20],
            );
            (tsg_h, res)
        };
        let st_tsg = res_tsg.status().0;
        klog::record(
            b"HwTsg",
            u64::from(context_handle),
            u64::from(engine_type),
            u64::from(tsg_h),
            u64::from(st_tsg),
        );
        let ch = &mut self.channels[ch_idx];
        if matches!(res_tsg, AllocReceipt::Absent(_)) {
            ch.retire_storage(self.vaspaces[va_idx].private[va_slot].as_mut());
            return None;
        }
        ch.tsg_handle = tsg_h;
        if res_tsg != AllocReceipt::Accepted {
            return None;
        }

        // 1b. `EXP_SHARED_GROUP`: the context share (class 9067h, 10h
        // bytes: address space, flags, subcontext id 0) under the group.
        // 621.47 140e724a0 (flags 0) and 141916340 (flags 1 for a queue on
        // a non-zero index); RM chooses the subcontext from the flags.
        let mut share_h = 0;
        if shared && (node_ordinal == 3 || host.is_some()) {
            share_h = self.alloc_rm_handle();
            zero_slice(&mut self.rpc_buf[..0x10]);
            self.rpc_buf[0x00..0x04].copy_from_slice(&va_h.to_le_bytes());
            self.rpc_buf[0x04..0x08].copy_from_slice(&u32::from(host.is_some()).to_le_bytes());
            let res = gsp.forward_rm_alloc_live(
                bar0,
                client,
                tsg_h,
                share_h,
                CLASS_CONTEXT_SHARE,
                &mut self.rpc_buf[..0x10],
            );
            klog::record(
                b"HwShare",
                u64::from(context_handle),
                u64::from(share_h),
                u64::from(host.is_some()),
                u64::from(res.status().0),
            );
            let ch = &mut self.channels[ch_idx];
            if matches!(res, AllocReceipt::Absent(_)) {
                // Nothing of this channel exists in RM yet.
                if host.is_some() {
                    ch.tsg_handle = 0;
                    ch.guest_of = 0;
                    ch.retire_storage(self.vaspaces[va_idx].private[va_slot].as_mut());
                } else {
                    ch.rollback_start(gsp, bar0, self.vaspaces[va_idx].private[va_slot].as_mut());
                }
                return None;
            }
            ch.share_handle = share_h;
            if res != AllocReceipt::Accepted {
                return None;
            }
        }

        // 2. Allocate Channel (BLACKWELL_CHANNEL_GPFIFO_B 0xca6f, 0x178 B) under TSG.
        let chan_h = self.alloc_rm_handle();
        zero_slice(&mut self.rpc_buf[..0x178]);
        self.rpc_buf[0x08..0x10].copy_from_slice(&gpfifo_va.to_le_bytes());
        self.rpc_buf[0x10..0x14].copy_from_slice(&entries.to_le_bytes());
        self.rpc_buf[0x18..0x1c].copy_from_slice(&share_h.to_le_bytes());
        self.rpc_buf[0x88..0x8c].copy_from_slice(&engine_type.to_le_bytes());
        let ch = &self.channels[ch_idx];
        let instance_dma = ch.instance_dma.as_ref()?;
        let userd_dma = ch.userd_dma.as_ref()?;
        let mthdbuf_dma = ch.mthdbuf_dma.as_ref()?;
        // Physical memory descriptors for GSP-RM client mode
        write_mem_desc(&mut self.rpc_buf, 0x98, instance_dma.phys_addr(), 0x1000);
        write_mem_desc(&mut self.rpc_buf, 0xb0, userd_dma.phys_addr(), 0x200);
        write_mem_desc(&mut self.rpc_buf, 0xc8, instance_dma.phys_addr(), 0x200);
        write_mem_desc(&mut self.rpc_buf, 0xe0, mthdbuf_dma.phys_addr(), 0x1_0000);
        let (flags, internal) = if node_ordinal == nv_win_core::wddm_state::PAGING_NODE {
            kernel_channel_flags(0)
        } else if host.is_some() {
            // A channel on a flags-1 share: 621.47 140e7051a..140e70821
            // sets 10h for a compute-only queue channel. Build 2558: the
            // firmware refuses the first graphics-engine object (31h) of
            // a channel on such a share that has flags 0.
            user_channel_flags(0x10)
        } else {
            user_channel_flags(0)
        };
        self.rpc_buf[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        self.rpc_buf[0xfc..0x100].copy_from_slice(&internal.to_le_bytes());

        let res_ch = gsp.forward_rm_alloc_live(
            bar0,
            client,
            tsg_h,
            chan_h,
            CLASS_BLACKWELL_CHANNEL_GPFIFO_B,
            &mut self.rpc_buf[..0x178],
        );
        let st_ch = res_ch.status().0;
        let class_output = nv_win_core::le::idx::u32(&self.rpc_buf, 0x8c);
        // The top byte of `c` is the number of channel slots in use.
        let in_use = self.channels.iter().filter(|c| c.in_use).count() as u64;
        klog::record(
            b"HwCh",
            u64::from(context_handle),
            u64::from(chan_h),
            (in_use << 24) | u64::from(class_output & 0x00ff_ffff),
            u64::from(st_ch),
        );
        let ch = &mut self.channels[ch_idx];
        if matches!(res_ch, AllocReceipt::Absent(_)) {
            ch.rollback_start(gsp, bar0, self.vaspaces[va_idx].private[va_slot].as_mut());
            return None;
        }
        ch.chan_handle = chan_h;
        if res_ch != AllocReceipt::Accepted {
            return None;
        }
        ch.class_output = class_output;
        ch.owner = if service.is_some() {
            release::Owner::Registered { device }
        } else {
            release::Owner::Ordinary {
                device,
                subdevice: gsp.static_info.internal_subdevice,
            }
        };

        // 3. Allocate engine class objects on the channel.
        let primary_token;
        let mut objects = primary::StartObjects::NEW;
        let mut num_siblings: u8 = 0;
        let mut lazy = 0u32;
        if route == nv_win_core::rmapi::ChannelEngine::Graphics {
            // The parent of each graphics object is the channel, one
            // level below its TSG (621.01 0x1405b3d26..0x1405b3d36).
            // A joined channel uses the images of its group, as the
            // sibling channels of the group's owner do.
            let (main_ctx_va, patch_ctx_va) = if let Some((_, _, main, patch)) = host {
                (main, patch)
            } else {
                let (main, patch, main_ctx_va, patch_ctx_va, promoted) =
                    unsafe { self.promote_gr_channel_ctx(gsp, bar0, va_idx, ch_idx, chan_h)? };
                let ch = &mut self.channels[ch_idx];
                ch.main_ctx_dma = main;
                ch.patch_ctx_dma = patch;
                ch.main_ctx_va = main_ctx_va;
                ch.patch_ctx_va = patch_ctx_va;
                if !promoted {
                    return None;
                }
                (main_ctx_va, patch_ctx_va)
            };
            let compute_queue = host.is_some();
            let role = if compute_queue {
                GrRole::ComputeQueue
            } else {
                GrRole::Graphics
            };
            let mut gr = GrObjects::default();
            let built = self.gr_objects(gsp, bar0, chan_h, role, ch_idx, &mut gr);
            let ch = &mut self.channels[ch_idx];
            ch.compute_handle = gr.compute;
            ch.gr3d_handle = gr.threed;
            ch.i2m_handle = gr.inline;
            ch.twod_handle = gr.twod;
            ch.copy_handle = gr.copy;
            built?;
            self.bind_gr_channel(gsp, bar0, va_idx, chan_h, main_ctx_va, patch_ctx_va)?;
            if host.is_none() {
                // Both are per group; the group's owner has issued them.
                unsafe { self.bind_gr_zcull(gsp, bar0, va_idx, ch_idx, chan_h) };
                unsafe { self.bind_preemption(gsp, bar0, va_idx, ch_idx, tsg_h) }?;
            }
            // 140e0f091..af: complete primary setup before v168.
            primary_token = Self::submit_token(gsp, bar0, chan_h);
            lazy = lazy_members(members, exp_mask());
            if primary_token.is_some() && lazy != 0 {
                // Counted, not built: `materialize_members` builds each
                // on the first submission that writes to it.
                num_siblings = lazy.count_ones() as u8;
                let ch = &mut self.channels[ch_idx];
                ch.lazy_main_va = main_ctx_va;
                ch.lazy_patch_va = patch_ctx_va;
                ch.lazy_compute_queue = compute_queue;
            } else if primary_token.is_some() && members != 0 {
                lazy = 0;
                num_siblings = unsafe {
                    self.alloc_gr0_siblings(
                        gsp,
                        bar0,
                        va_idx,
                        ch_idx,
                        tsg_h,
                        main_ctx_va,
                        patch_ctx_va,
                        members,
                        compute_queue,
                        None,
                    )
                };
            }
        } else if service.is_some() && !self.vaspaces[va_idx].paging.software(chan_h, &mut objects)
        {
            // Preserve the channel and any created child for reverse teardown.
            self.channels[ch_idx].software_handle = objects.software;
            return None;
        } else {
            let h_ce = self.alloc_rm_handle();
            zero_slice(&mut self.rpc_buf[..0x08]);
            // NVB0B5_ALLOCATION_PARAMETERS: version 1 and the descriptor engine
            self.rpc_buf[0x00..0x04].copy_from_slice(&1u32.to_le_bytes());
            self.rpc_buf[0x04..0x08].copy_from_slice(&engine_type.to_le_bytes());
            let r_ce = gsp.forward_rm_alloc_live(
                bar0,
                client,
                chan_h,
                h_ce,
                CLASS_BLACKWELL_DMA_COPY_B,
                &mut self.rpc_buf[..0x08],
            );
            let ch = &mut self.channels[ch_idx];
            ch.software_handle = objects.software;
            if r_ce != AllocReceipt::Accepted {
                klog::record(
                    b"GrObjErr",
                    u64::from(chan_h),
                    u64::from(CLASS_BLACKWELL_DMA_COPY_B),
                    u64::from(engine_type),
                    u64::from(r_ce.status().0),
                );
                if matches!(r_ce, AllocReceipt::Unresolved(_)) {
                    ch.copy_handle = h_ce;
                    ch.owner = release::Owner::Unresolved;
                } else if self.vaspaces[va_idx].paging.rollback(chan_h, &mut objects) {
                    ch.software_handle = 0;
                    ch.rollback_start(gsp, bar0, self.vaspaces[va_idx].private[va_slot].as_mut());
                }
                return None;
            }
            ch.copy_handle = h_ce;
            primary_token = if service.is_none()
                || self.vaspaces[va_idx]
                    .paging
                    .copy(chan_h, h_ce, &mut objects)
            {
                Self::submit_token(gsp, bar0, chan_h)
            } else {
                None
            };
        }

        // A partial construction must never schedule. Keep the owner
        // reachable for teardown while RM could still hold references.
        let complete = route != nv_win_core::rmapi::ChannelEngine::Graphics
            || u32::from(num_siblings) == members.count_ones();
        let ch = &mut self.channels[ch_idx];
        ch.ready = false;
        ch.work_submit_token = primary_token.unwrap_or(0);
        ch.num_siblings = num_siblings;
        ch.lazy_pending = if primary_token.is_some() { lazy } else { 0 };
        ch.lazy_failed = 0;

        // 14197F960 calls E30480 before 1982310. Resolve the registered
        // views and seed tracking before the group can start. The cold
        // producer stays owned but unavailable if direct enable fails.
        let provisioned = primary_token.is_some() && complete;
        if provisioned && service.is_some() {
            let va = &self.vaspaces[va_idx];
            let view = va.paging.get(client, va_h)?;
            unsafe { view.attach(ch, va.paging_backing.get()?).ok()? };
        }
        // Set before the request: a lost reply may still have scheduled it.
        ch.enable_sent = provisioned;
        let enabled = provisioned && Self::enable_group(gsp, bar0, chan_h, tsg_h, node_ordinal);
        // Measurement switch of build 2531, see `rmapi::trial_timeslice`.
        if enabled && host.is_none() {
            let switch = TIMESLICE_TRIAL.load(Ordering::Relaxed)
                | u32::from(exp(EXP_TIMESLICE_COMPUTE))
                | (u32::from(exp(EXP_TIMESLICE_GRAPHICS)) << 1);
            if let Some(us) = nv_win_core::rmapi::trial_timeslice(node_ordinal, switch) {
                let mut value = us.to_le_bytes();
                let client = gsp.static_info.internal_client;
                let status =
                    gsp.forward_rm_control_obj_live(bar0, client, tsg_h, 0xa06c_0103, &mut value);
                let code = match status {
                    Ok(s) => u64::from(s.0),
                    Err(e) => (1 << 63) | u64::from(e.0),
                };
                crate::klog::record(b"TsSet", u64::from(node_ordinal), us, code, 0);
            }
        }
        if service.is_some() {
            if !enabled {
                return None;
            }
            flush_tlb_gb202(bar0);
            ch.start_service(bar0, engine_type, objects).ok()?;
            ch.ready = true;
            gsp.drain_events_to_klog(bar0);
            return Some(ch_idx);
        }
        ch.ready = enabled;
        if ch.ready {
            // Pre-bind standard NVIDIA WDDM subchannels via SET_OBJECT (method 0x0000) in the
            // reserved init slot of fence_pb_dma (+0xF80, 128 B), then run the 0x55aa WFI self-test.
            // Windows nvcuda64.dll assumes subchannels are pre-bound by KMD:
            //   subch 0 = 3D (0xce97), subch 1 = COMPUTE (0xcec0), subch 2 = I2M (0xa140),
            //   subch 3 = 2D (0x902d), subch 4 = COPY (0xcab5).
            let mut init_gp = [0u64; 1];
            let mut init_cnt = 0usize;
            if let Some(ref mut fpb) = self.channels[ch_idx].fence_pb_dma {
                const INIT_OFF: usize = 0x1_E800;
                let p = unsafe { fpb.as_mut_ptr().add(INIT_OFF).cast::<u32>() };
                let mut nw = 0usize;
                let mut push_set_obj = |subch: u32, class_id: u32| {
                    let hdr = 0x2001_0000u32 | ((subch & 7) << 13);
                    unsafe {
                        ptr::write_volatile(p.add(nw), hdr);
                        ptr::write_volatile(p.add(nw + 1), class_id);
                    }
                    nw += 2;
                };
                if self.channels[ch_idx].gr3d_handle != 0 {
                    push_set_obj(0, CLASS_BLACKWELL_B);
                }
                if self.channels[ch_idx].compute_handle != 0 {
                    push_set_obj(1, CLASS_BLACKWELL_COMPUTE_B);
                }
                if self.channels[ch_idx].i2m_handle != 0 {
                    push_set_obj(2, CLASS_BLACKWELL_INLINE_TO_MEMORY);
                }
                if self.channels[ch_idx].twod_handle != 0 {
                    push_set_obj(3, CLASS_FERMI_TWOD_A);
                }
                if self.channels[ch_idx].copy_handle != 0 {
                    push_set_obj(4, CLASS_BLACKWELL_DMA_COPY_B);
                }
                if nw > 0 {
                    fence(Ordering::SeqCst);
                    let init_va = self.channels[ch_idx].fence_pb_va + (INIT_OFF as u64);
                    if let Ok(gp) = GpEntry::encode(
                        HostFormat::Hopper { segment_base: 0 },
                        init_va,
                        (nw * 4) as u32,
                        false,
                    ) {
                        init_gp[0] = gp.0;
                        init_cnt = 1;
                    }
                }
            }
            flush_tlb_gb202(bar0);
            // Initialize sem_dma = 0 BEFORE ringing init_gp (SET_OBJECT) so hardware FIFO order
            // binds all subchannels before user fence_id=1 without any 0x55aa sentinel race or
            // 100ms blocking spin inside SubmitCommandVirtual.
            if let Some(ref mut sem) = self.channels[ch_idx].sem_dma {
                let p = sem.as_mut_ptr();
                unsafe { ptr::write_volatile(p.cast::<u64>(), 0) };
                fence(Ordering::SeqCst);
                self.channels[ch_idx].submitted_fence.clear();
                self.channels[ch_idx].notified_fence.clear();
                self.channels[ch_idx]
                    .pending_sib_mask
                    .store(0, Ordering::Release);
                self.channels[ch_idx]
                    .hung_logged
                    .store(0, Ordering::Release);
                self.channels[ch_idx]
                    .sem_cpu_va
                    .store(p as u64, Ordering::Release);
                self.active_channel_mask[ch_idx / 64]
                    .fetch_or(1u64 << (ch_idx % 64), Ordering::Release);
            }
            if init_cnt > 0 {
                let ch = &mut self.channels[ch_idx];
                if let (Some(ref mut gpfifo), Some(ref mut userd)) =
                    (ch.gpfifo_dma.as_mut(), ch.userd_dma.as_mut())
                {
                    let gp_ptr = gpfifo.as_mut_ptr().cast::<u64>();
                    let mut put = ch.gp_put;
                    for &e in &init_gp[..init_cnt] {
                        unsafe { ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), e) };
                        put = (put + 1) & GPFIFO_MASK;
                    }
                    ch.gp_put = put;
                    fence(Ordering::SeqCst);
                    unsafe {
                        ptr::write_volatile(
                            userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                            put,
                        );
                    }
                    fence(Ordering::SeqCst);
                    bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, ch.work_submit_token);
                }
            }
            gsp.drain_events_to_klog(bar0);
            // Members left for their first use start then.
            let built = u32::from(num_siblings) - self.channels[ch_idx].lazy_pending.count_ones();
            if built > 0 && !unsafe { self.init_gr0_siblings(bar0, ch_idx, u32::MAX, built) } {
                // Keep channel backing pinned until the context teardown.
                self.channels[ch_idx].ready = false;
                return None;
            }
            Some(ch_idx)
        } else {
            None
        }
    }

    /// Channel slots in use, for `IOCTL_NV_ADMIN_CHANNELS`. Little endian:
    /// - `u32` version (1), `u32` slots of the adapter, `u32` slots in
    ///   use, `u32` address spaces in use;
    /// - per slot in use, `SLOT_RECORD_BYTES`: `u32` slot, `u32` context,
    ///   `u32` creating process, `u32` submissions taken, `u8` node,
    ///   `u8` address space, `u8` slot in it, `u8` video-memory slot plus
    ///   one, `u8` ready, `u8` sibling channels, `u16` zero;
    /// - per address space in use, `VA_RECORD_BYTES`: `u8` index, `u8`
    ///   live channels, `u8` reserved private slots, `u8` zero, `u32`
    ///   RM handle.
    ///
    /// `None` when `out` cannot hold the report. The caller holds the GSP
    /// owner guard, as every writer of the table does.
    pub fn slot_report(&self, out: &mut [u8]) -> Option<usize> {
        let live = self.channels.iter().filter(|c| c.in_use).count();
        let spaces = self.vaspaces.iter().filter(|v| v.in_use).count();
        let total = 16 + live * SLOT_RECORD_BYTES + spaces * VA_RECORD_BYTES;
        let out = out.get_mut(..total)?;
        let (head, body) = out.split_at_mut(16);
        for (dst, value) in head.as_chunks_mut::<4>().0.iter_mut().zip([
            1u32,
            MAX_HW_CHANNELS as u32,
            live as u32,
            spaces as u32,
        ]) {
            *dst = value.to_le_bytes();
        }
        let (slots, vas) = body.split_at_mut(live * SLOT_RECORD_BYTES);
        let in_use = self.channels.iter().enumerate().filter(|(_, c)| c.in_use);
        for (dst, (i, c)) in slots
            .as_chunks_mut::<SLOT_RECORD_BYTES>()
            .0
            .iter_mut()
            .zip(in_use)
        {
            let words = [
                i as u32,
                c.context_handle,
                c.owner_pid,
                c.submissions.load(Ordering::Relaxed),
            ];
            for (d, w) in dst.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                *d = w.to_le_bytes();
            }
            dst[16..].copy_from_slice(&[
                c.node_ordinal as u8,
                c.vaspace_idx as u8,
                c.va_slot as u8,
                c.fb_slot_tag,
                u8::from(c.ready),
                c.num_siblings,
                0,
                0,
            ]);
        }
        let in_use = self.vaspaces.iter().enumerate().filter(|(_, v)| v.in_use);
        for (dst, (i, v)) in vas
            .as_chunks_mut::<VA_RECORD_BYTES>()
            .0
            .iter_mut()
            .zip(in_use)
        {
            let channels = self
                .channels
                .iter()
                .filter(|c| c.in_use && c.vaspace_idx == i)
                .count();
            let reserved = v.private.iter().filter(|p| p.is_some()).count();
            dst[..4].copy_from_slice(&[i as u8, channels.min(255) as u8, reserved as u8, 0]);
            dst[4..].copy_from_slice(&v.gsp_vaspace_handle.to_le_bytes());
        }
        Some(total)
    }

    /// Indices of the channels with a live semaphore, for the fence scan.
    /// Without any active bit every slot is visited.
    pub fn active_channels(&self) -> impl Iterator<Item = usize> + '_ {
        let any = self
            .active_channel_mask
            .iter()
            .any(|w| w.load(Ordering::Acquire) != 0);
        self.active_channel_mask
            .iter()
            .enumerate()
            .flat_map(move |(word, bits)| {
                let mut rem = if any {
                    bits.load(Ordering::Acquire)
                } else {
                    u64::MAX
                };
                core::iter::from_fn(move || {
                    if rem == 0 {
                        return None;
                    }
                    let bit = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    Some(word * 64 + bit)
                })
            })
    }

    /// Scheduling acts on the whole group, including other contexts'
    /// members retained for release after an incomplete construction.
    fn group_has_failed_member(&self, ch: &HwChannel) -> bool {
        self.channels.iter().any(|c| {
            c.in_use
                && c.lazy_failed != 0
                && c.rm_client == ch.rm_client
                && c.tsg_handle == ch.tsg_handle
        })
    }

    /// A channel of another context is still in the group of slot `i`.
    pub fn has_guests(&self, i: usize) -> bool {
        self.channels
            .iter()
            .any(|c| c.in_use && usize::from(c.guest_of) == i + 1)
    }

    /// Finds the active `HwChannel` index for `context_handle`.
    #[inline]
    pub fn find_channel(&self, context_handle: u32) -> Option<usize> {
        let matches = |ch: &HwChannel| ch.context_handle == context_handle && ch.in_use && ch.ready;
        // Channels fill from the front. Avoid an indirect load for the first pair.
        if matches(&self.channels[0]) {
            return Some(0);
        }
        if matches(&self.channels[1]) {
            return Some(1);
        }
        // ensure_channel_live enforces uniqueness. Quarantined channels can share zero.
        let hint = &self.channel_hint[context_handle as u8 as usize];
        let index = usize::from(hint.load(Ordering::Relaxed));
        if context_handle != 0 && matches(&self.channels[index]) {
            return Some(index);
        }
        let index = 2 + self.channels[2..].iter().position(matches)?;
        hint.store(index as u8, Ordering::Relaxed);
        Some(index)
    }

    /// Enqueues pre-encoded 64-bit Blackwell GPFIFO entries onto channel `ch_idx`, appends a
    /// 64-bit WFI semaphore release + `NON_STALL_INTERRUPT`, rings BAR0 `0x00BB_0090`, and
    /// waits (up to `timeout_us`) for the RTX 5090 to write `fence_id` to `sem_dma`.
    ///
    /// # Safety
    ///
    /// `ch_idx` must be in bounds (`< MAX_HW_CHANNELS`) for an initialized channel
    /// whose DMA rings are resident, and `bar0` must be validly mapped. Caller holds
    /// exclusive access to `self` at `IRQL <= DISPATCH_LEVEL`.
    #[inline(never)]
    pub unsafe fn submit_and_wait(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        entries: &[u64],
        fence_id: u32,
        timeout_us: u64,
    ) -> (u64, u32, u64) {
        if self.channels[ch_idx].primary_bound() {
            return (0, 0, 0);
        }
        let ch = &mut self.channels[ch_idx];
        let (Some(gpfifo), Some(fence_pb), Some(userd), Some(sem)) = (
            ch.gpfifo_dma.as_mut(),
            ch.fence_pb_dma.as_mut(),
            ch.userd_dma.as_mut(),
            ch.sem_dma.as_ref(),
        ) else {
            return (0, 0, 0);
        };

        let gp_ptr = gpfifo.as_mut_ptr().cast::<u64>();
        let mut put = ch.gp_put;
        for &e in entries {
            if e != 0 {
                unsafe { ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), e) };
                put = (put + 1) & GPFIFO_MASK;
            }
        }

        // GP progress release, OS fence release and non-stall interrupt.
        let slot_off = gp_completion_offset(fence_id);
        let pb_ptr = unsafe { progress_before_completion(fence_pb, slot_off, ch.fence_pb_va, put) };
        unsafe {
            ptr::write_volatile(pb_ptr.add(0), 0x2005_0017);
            ptr::write_volatile(pb_ptr.add(1), ch.sem_va as u32);
            ptr::write_volatile(pb_ptr.add(2), (ch.sem_va >> 32) as u32);
            ptr::write_volatile(pb_ptr.add(3), fence_id);
            ptr::write_volatile(pb_ptr.add(4), 0);
            // Exact stock 32-bit RELEASE | WFI so sibling work completes before fence signals
            ptr::write_volatile(pb_ptr.add(5), 0x0010_0001);
            ptr::write_volatile(pb_ptr.add(6), 0x2001_0008);
            ptr::write_volatile(pb_ptr.add(7), 0);
        }

        let pb_va = ch.fence_pb_va + (slot_off as u64);
        if let Ok(gp_fence) =
            GpEntry::encode(HostFormat::Hopper { segment_base: 0 }, pb_va, 56, false)
        {
            unsafe { ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), gp_fence.0) };
            put = (put + 1) & GPFIFO_MASK;
        }
        ch.gp_put = put;
        fence(Ordering::SeqCst);

        // Publish USERD.GPPut (+0x8c) and ring GB202 BAR0 doorbell (0x00BB_0090).
        unsafe {
            ptr::write_volatile(
                userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                put,
            );
        }
        fence(Ordering::SeqCst);
        bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, ch.work_submit_token);

        let start = now_us();
        let spin_dl = start.saturating_add(2_000);
        let dl = start.saturating_add(timeout_us);
        let sem_ptr = sem.as_ptr().cast::<u64>();
        let target = u64::from(fence_id);
        let mut cur_sem = unsafe { ptr::read_volatile(sem_ptr) };
        while cur_sem < target && now_us() < spin_dl {
            core::hint::spin_loop();
            cur_sem = unsafe { ptr::read_volatile(sem_ptr) };
        }
        while cur_sem < target && now_us() < dl {
            sleep_100us();
            cur_sem = unsafe { ptr::read_volatile(sem_ptr) };
        }
        let gp_get =
            unsafe { ptr::read_volatile(userd.as_ptr().add(USERD_GP_GET as usize).cast::<u32>()) };
        let gp_put_rd =
            unsafe { ptr::read_volatile(userd.as_ptr().add(USERD_GP_PUT as usize).cast::<u32>()) };
        let pb_get = unsafe { ptr::read_volatile(userd.as_ptr().add(0x44).cast::<u32>()) };
        let elapsed = now_us().saturating_sub(start);
        if cur_sem < target {
            klog::record(
                b"HwTout",
                u64::from(gp_get),
                u64::from(gp_put_rd),
                u64::from(pb_get),
                u64::from(ch.node_ordinal),
            );
        }
        (cur_sem, gp_get, elapsed)
    }

    /// Non-blocking submission with short fast-path spin (`fast_spin_us`).
    /// Returns `true` if hardware already completed `fence_id` (caller notifies immediately),
    /// or `false` if left pending for the background completion poller thread (preventing
    /// `GR0` <-> `COPY0` cross-channel scheduler deadlocks on `dxgmms2`).
    ///
    /// # Safety
    ///
    /// `ch_idx` must be in bounds (`< MAX_HW_CHANNELS`) for an initialized channel,
    /// `bar0` must be validly mapped, and caller holds exclusive access to `self`
    /// at `IRQL <= DISPATCH_LEVEL`.
    #[inline(never)]
    pub unsafe fn submit_async(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        entries: &[u64],
        fence_id: u32,
        engine_ordinal: u32,
        fast_spin_us: u64,
        announce: bool,
    ) -> bool {
        // The legacy path carries at most one entry and no subcontext
        // table: its channel follows from the pushbuffer ring it lies in.
        // The first entry of a channel fixes the ring of subcontext 0.
        if let &[entry] = entries {
            let ch = &mut self.channels[ch_idx];
            if entry != 0 && ch.has_subcontexts() && ch.pb0_ring_base == 0 {
                ch.pb0_ring_base = entry & 0x0000_00ff_ffe0_0000;
            }
        }
        let routes = self.ring_routes(ch_idx, entries);
        unsafe {
            self.submit_async_ex(
                bar0,
                ch_idx,
                entries,
                fence_id,
                engine_ordinal,
                fast_spin_us,
                routes.as_ref(),
                announce,
            )
        }
    }

    /// Route of a single GR0 entry by its 4 MiB subcontext pushbuffer ring
    /// (subcontext 0 ring is 2 MiB-aligned, e.g. 0x2_0060_0000, followed by
    /// 4 MiB-strided rings). `None` keeps the list on the channel itself:
    /// more than one entry, no sibling channels, no ring base yet, the ring
    /// of subcontext 0, or a sibling that was never constructed. Callers
    /// pass the result to `group_readiness` before submitting.
    pub fn ring_routes(&self, ch_idx: usize, entries: &[u64]) -> Option<[u16; INLINE_ROUTES]> {
        let ch = &self.channels[ch_idx];
        let &[entry] = entries else {
            return None;
        };
        if entry == 0 || !ch.has_subcontexts() || ch.pb0_ring_base == 0 {
            return None;
        }
        let va = entry & 0x0000_00ff_ffff_fffc;
        let slot = (va.wrapping_sub(ch.pb0_ring_base) >> 22) as usize;
        let num_sibs = (ch.num_siblings as usize).min(GP_PRODUCER);
        // A sibling that is not built yet is still the entry's channel:
        // the dispatcher builds it before the readiness check, and a
        // sibling whose build failed rejects the entry there.
        if slot == 0
            || slot > num_sibs
            || !(ch.siblings[slot - 1].ready || ch.sibling_unbuilt(slot - 1))
        {
            return None;
        }
        let mut routes = [0u16; INLINE_ROUTES];
        routes[slot] = 1;
        Some(routes)
    }

    /// Submits `entries` and the completion fence. With `routes`, the list
    /// is grouped by destination (`wddm_state::decode_inline_routes`): the
    /// first `routes[0]` entries go to the channel itself and the next
    /// `routes[s + 1]` to sibling `s`, every one of them. The caller has
    /// checked each written sibling with `group_readiness`.
    ///
    /// # Safety
    ///
    /// `ch_idx` must be in bounds (`< MAX_HW_CHANNELS`) for an initialized channel,
    /// `bar0` must be validly mapped, caller holds exclusive access to `self` at
    /// `IRQL <= DISPATCH_LEVEL`, and every sibling written via `routes` must have
    /// been verified ready with [`Self::group_readiness`].
    #[inline(never)]
    pub unsafe fn submit_async_ex(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        entries: &[u64],
        fence_id: u32,
        engine_ordinal: u32,
        fast_spin_us: u64,
        routes: Option<&[u16; INLINE_ROUTES]>,
        announce: bool,
    ) -> bool {
        if self.channels[ch_idx].primary_bound() {
            return false;
        }
        let (own, routed) = inline_split(entries, routes);
        self.channels[ch_idx]
            .last_gp_count
            .store(entries.len() as u32, Ordering::Release);
        self.channels[ch_idx].last_gp0.store(
            if !entries.is_empty() { entries[0] } else { 0 },
            Ordering::Release,
        );
        self.channels[ch_idx].last_gp1.store(
            if entries.len() > 1 { entries[1] } else { 0 },
            Ordering::Release,
        );
        self.channels[ch_idx].last_gp2.store(
            if entries.len() > 2 { entries[2] } else { 0 },
            Ordering::Release,
        );

        // 1. Enqueue all slot-0 (primary) entries + WFI semaphore release and ring primary doorbell.
        self.channels[ch_idx].prepare_fence(fence_id);
        {
            let ch = &mut self.channels[ch_idx];
            let (Some(ref mut gpfifo), Some(ref mut fence_pb), Some(ref mut userd)) = (
                ch.gpfifo_dma.as_mut(),
                ch.fence_pb_dma.as_mut(),
                ch.userd_dma.as_mut(),
            ) else {
                return false;
            };
            let gp_ptr = gpfifo.as_mut_ptr().cast::<u64>();
            let mut put = ch.gp_put;
            for &e in own {
                if e != 0 {
                    unsafe { ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), e) };
                    put = (put + 1) & GPFIFO_MASK;
                }
            }
            let slot_off = gp_completion_offset(fence_id);
            let pb_ptr =
                unsafe { progress_before_completion(fence_pb, slot_off, ch.fence_pb_va, put) };
            unsafe {
                ptr::write_volatile(pb_ptr.add(0), 0x2005_0017);
                ptr::write_volatile(pb_ptr.add(1), ch.sem_va as u32);
                ptr::write_volatile(pb_ptr.add(2), (ch.sem_va >> 32) as u32);
                ptr::write_volatile(pb_ptr.add(3), fence_id);
                ptr::write_volatile(pb_ptr.add(4), 0);
                ptr::write_volatile(pb_ptr.add(5), 0x0110_0001);
                ptr::write_volatile(pb_ptr.add(6), 0x2001_0008);
                ptr::write_volatile(pb_ptr.add(7), 0);
            }
            let pb_va = ch.fence_pb_va + (slot_off as u64);
            if let Ok(gp_fence) =
                GpEntry::encode(HostFormat::Hopper { segment_base: 0 }, pb_va, 56, false)
            {
                unsafe {
                    ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), gp_fence.0)
                };
                put = (put + 1) & GPFIFO_MASK;
            }
            ch.gp_put = put;
            fence(Ordering::SeqCst);
            unsafe {
                ptr::write_volatile(
                    userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                    put,
                );
            }
            fence(Ordering::SeqCst);
            if !trial_mute(&ch.trial_muted, ch.node_ordinal, ch.chan_handle, put) {
                trial_count(TC_KICK_INLINE);
                bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, ch.work_submit_token);
            }
        }

        // 2. Enqueue every sibling's entries on its own TSG channel.
        if let Some(routes) = routes {
            let mut rest = routed;
            for (s, &n) in routes[1..].iter().enumerate() {
                let (part, tail) = rest.split_at(usize::from(n).min(rest.len()));
                rest = tail;
                if part.is_empty() {
                    continue;
                }
                if !self.channels[ch_idx].siblings[s].ready {
                    // group_readiness rejects this before any entry is
                    // published; leave a trace if a caller skipped it.
                    klog::record(
                        b"SubLost",
                        u64::from(self.channels[ch_idx].chan_handle),
                        u64::from(fence_id),
                        s as u64,
                        part.len() as u64,
                    );
                    continue;
                }
                self.channels[ch_idx].siblings[s].arm_fence(fence_id);
                unsafe {
                    self.ring_sibling_slice(bar0, ch_idx, s, part, fence_id, None, 0, announce)
                };
            }
        }

        let start = now_us();
        let spin_dl = start.saturating_add(fast_spin_us);
        let ch = &self.channels[ch_idx];
        let sem_va = ch.sem_cpu_va.load(Ordering::Acquire);
        if sem_va == 0 {
            return false;
        }
        let all_done = || -> bool {
            let cur0 = unsafe { ptr::read_volatile(sem_va as *const u64) } as u32;
            if cur0.wrapping_sub(fence_id) >= 0x8000_0000 {
                return false;
            }
            let mut s = 0usize;
            while s < ch.siblings.len() {
                if let Some(target_s) = ch.siblings[s].submitted_fence.load(Ordering::Acquire) {
                    let sv = ch.siblings[s].sem_cpu_va.load(Ordering::Acquire);
                    if sv == 0 {
                        return false;
                    } else {
                        let cs = unsafe { ptr::read_volatile(sv as *const u64) } as u32;
                        if cs.wrapping_sub(target_s) >= 0x8000_0000 {
                            return false;
                        }
                    }
                }
                s += 1;
            }
            true
        };
        let mut done = all_done();
        while !done && now_us() < spin_dl {
            core::hint::spin_loop();
            done = all_done();
        }
        if done {
            for sib in &ch.siblings {
                if let Some(target_s) = sib.submitted_fence.load(Ordering::Acquire) {
                    let sv = sib.sem_cpu_va.load(Ordering::Acquire);
                    if sv != 0 {
                        let cs = unsafe { ptr::read_volatile(sv as *const u64) } as u32;
                        if cs.wrapping_sub(target_s) < 0x8000_0000 {
                            sib.submitted_fence.clear_if(target_s);
                        }
                    }
                }
            }
            ch.submitted_fence.store(fence_id, Ordering::Release);
            ch.notified_fence.store(fence_id, Ordering::Release);
            ch.stall_fence.store(0, Ordering::Release);
            ch.hung_logged.store(0, Ordering::Release);
            true
        } else {
            if ch
                .stall_fence
                .compare_exchange(0, fence_id, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                ch.stall_gp_count
                    .store(entries.len() as u32, Ordering::Release);
                ch.stall_gp0.store(
                    if !entries.is_empty() { entries[0] } else { 0 },
                    Ordering::Release,
                );
                ch.stall_gp1.store(
                    if entries.len() > 1 { entries[1] } else { 0 },
                    Ordering::Release,
                );
                ch.pending_since_us.store(start, Ordering::Release);
                ch.hung_logged.store(0, Ordering::Release);
            }
            ch.engine_ordinal.store(engine_ordinal, Ordering::Release);
            ch.submitted_fence.store(fence_id, Ordering::Release);
            false
        }
    }

    /// Withdraw the channel of `context_handle`, then release children
    /// before their dependent DMA (`destroy_slot`, guests left alone).
    ///
    /// # Safety
    /// Hold the same owner guard as the completion scan, or have exclusive
    /// access after joining the worker. No CPU reader may retain an address.
    #[inline(never)]
    pub unsafe fn destroy_channel(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
        context_handle: u32,
    ) {
        if let Some(i) = (0..MAX_HW_CHANNELS).find(|&i| {
            let c = &self.channels[i];
            c.in_use && !c.orphan && !c.stuck && c.context_handle == context_handle
        }) {
            unsafe { self.destroy_slot(gsp, bar0, retained, i, false) };
        }
    }

    /// Withdraw the channel in slot `i` and release it.
    ///
    /// A group lives as long as any channel in it. While channels of other
    /// contexts are in the group of this channel, nothing of it is stopped
    /// or freed: the slot stays as the group's holder (`orphan`,
    /// `HwOrphan`) with no context, and the other contexts keep running
    /// and completing. The holder is released, by the ordinary sequence,
    /// when the last of them is (`HwOrphanEnd`). 621.47 destroys the
    /// contexts of a device in any order.
    ///
    /// `with_guests`: the channels in this channel's group are released
    /// first (timeout recovery and teardown, where the caller has dropped
    /// every outstanding record).
    ///
    /// A release the firmware does not finish quarantines the slot
    /// (`quarantine`, `HwStuck`). A quarantined channel is still a member
    /// of its group in RM, so the group's owner stays as its holder and is
    /// never reused while the member is there; with `with_guests` such a
    /// holder is quarantined with it. `recover_stuck` releases the member
    /// first and the holder after it.
    ///
    /// # Safety
    /// As `destroy_channel`.
    #[inline(never)]
    pub unsafe fn destroy_slot(
        &mut self,
        mut gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
        i: usize,
        with_guests: bool,
    ) {
        if i >= MAX_HW_CHANNELS || !self.channels[i].in_use || self.channels[i].stuck {
            return;
        }
        let context_handle = self.channels[i].context_handle;
        let host = usize::from(self.channels[i].guest_of).checked_sub(1);
        // `HwHung` was logged, timeout recovery chose this channel, or it
        // is a holder whose stop already failed: it cannot go idle, so the
        // stop must not wait for it. Read before the flags are cleared.
        let hung = self.channels[i].hung_logged.load(Ordering::Acquire) != 0
            || self.channels[i].holder_stuck;
        if with_guests {
            for j in 0..MAX_HW_CHANNELS {
                if self.channels[j].in_use
                    && !self.channels[j].stuck
                    && usize::from(self.channels[j].guest_of) == i + 1
                {
                    if hung {
                        // The group is being torn down over a hung member:
                        // none of its channels is waited for.
                        self.channels[j].hung_logged.store(1, Ordering::Release);
                    }
                    klog::record(
                        b"HwGuestOff",
                        u64::from(context_handle),
                        u64::from(self.channels[j].context_handle),
                        0,
                        0,
                    );
                    unsafe { self.destroy_slot(gsp.as_deref_mut(), bar0, retained, j, false) };
                }
            }
        }
        // Read before the fences are cleared below.
        let unfinished = self.channels[i].unfinished();
        // The caller has already withdrawn this context's outstanding
        // records. Close lookup before any destructive operation.
        self.channels[i].ready = false;
        self.channels[i].primary = primary::Queue::Empty;
        // Disarm poller thread cleanly before freeing sem_dma / GSP channel state.
        self.active_channel_mask[i / 64].fetch_and(!(1u64 << (i % 64)), Ordering::Release);
        self.channels[i].sem_cpu_va.store(0, Ordering::Release);
        self.channels[i].submitted_fence.clear();
        self.channels[i].notified_fence.clear();
        self.channels[i].stall_fence.store(0, Ordering::Release);
        self.channels[i].hung_logged.store(0, Ordering::Release);
        self.channels[i]
            .pending_sib_mask
            .store(0, Ordering::Release);
        for sib in &mut self.channels[i].siblings {
            sib.sem_cpu_va.store(0, Ordering::Release);
            sib.submitted_fence.clear();
        }
        if self.has_guests(i) {
            // Also a guest whose release failed: every parent stays until
            // its child's FREE succeeded.
            let first = !self.channels[i].orphan;
            if first {
                klog::record(
                    b"HwOrphan",
                    u64::from(context_handle),
                    i as u64,
                    u64::from(self.channels[i].tsg_handle),
                    u64::from(with_guests),
                );
            }
            // A holder that was idle is left exactly as it was: nothing
            // of it is stopped or freed. One with unfinished work would
            // keep the engine while nothing tracks it (its records are
            // withdrawn, its fences cleared). Stop its channels, the
            // first step of every release, and free nothing: the group,
            // its images and the other contexts' channels stay. If the
            // stop does not succeed (a hung channel, no session) the
            // holder stays counted as unfinished work, so the timeout
            // path sees it and releases the group. That path comes here
            // again with `with_guests` and asks for an immediate stop.
            if unfinished && (first || with_guests) {
                let stopped = self.channels[i].stop_members(gsp.as_deref_mut(), bar0, hung);
                self.channels[i].holder_stuck = !stopped;
                klog::record(
                    b"HwOrphStop",
                    u64::from(context_handle),
                    i as u64,
                    u64::from(stopped),
                    u64::from(hung),
                );
            }
            self.channels[i].orphan = true;
            if with_guests {
                // Every channel of the group that could be released was,
                // above: what keeps the group is quarantined. The holder
                // goes with it, so neither is live work for the timeout
                // path and neither slot is handed out again.
                self.quarantine(i);
            }
            self.channels[i].context_handle = 0;
            return;
        }
        // 140E007D5 withdraws the owner under synchronization.
        // The poller cannot outlive the guard. A failed RM release
        // retains all dependent DMA and the directory association.
        let vi = self.channels[i].vaspace_idx;
        let Some(va) = self.vaspaces.get_mut(vi) else {
            return;
        };
        let mode = if hung {
            release::Release::Forced
        } else {
            release::Release::Orderly
        };
        if !self.channels[i].release_objects(va, gsp.as_deref_mut(), bar0, mode) {
            self.quarantine(i);
            return;
        }
        let slot = self.channels[i].va_slot;
        self.channels[i].retire_storage(va.private.get_mut(slot).and_then(Option::as_mut));
        self.unmap_gfxp(i, bar0);
        self.settle_private(vi, bar0);
        self.reclaim_directory(vi, retained, gsp.as_deref_mut(), bar0);
        unsafe { self.end_group(gsp, bar0, retained, host, context_handle) };
    }

    /// The last channel of a group whose owner's context is gone has been
    /// released: the holder `host` goes now (`HwOrphanEnd`). A quarantined
    /// holder is left to `recover_stuck`.
    ///
    /// # Safety
    /// As `destroy_channel`.
    unsafe fn end_group(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
        host: Option<usize>,
        context_handle: u32,
    ) {
        if let Some(h) = host
            && self.channels[h].in_use
            && self.channels[h].orphan
            && !self.channels[h].stuck
            && !self.has_guests(h)
        {
            klog::record(b"HwOrphanEnd", h as u64, u64::from(context_handle), 0, 0);
            unsafe { self.destroy_slot(gsp, bar0, retained, h, false) };
        }
    }

    /// `end_group` inside a bounded pass: nothing of the holder's release
    /// is sent at or after `deadline_us` (microseconds of `now_us`). A
    /// release cut short quarantines the holder; a later pass resumes it.
    ///
    /// # Safety
    /// As `destroy_channel`.
    pub(crate) unsafe fn end_group_until(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
        host: Option<usize>,
        context_handle: u32,
        deadline_us: u64,
    ) {
        if let Some(h) = host {
            self.channels[h].pass_deadline_us = deadline_us;
        }
        unsafe { self.end_group(gsp, bar0, retained, host, context_handle) };
        if let Some(h) = host {
            self.channels[h].pass_deadline_us = 0;
        }
    }

    /// A release that did not finish (no reply, a refused free, or no
    /// firmware session to ask). The engine
    /// may still be running the channel, so nothing it can reach is freed
    /// and the slot is never handed out again; but the context is gone as
    /// far as Windows is concerned, and its withdrawn records must not keep
    /// `DxgkDdiResetFromTimeout` from succeeding (a refusal there is
    /// bugcheck 0x116). klog `HwStuck` (slot, context, channel, node).
    fn quarantine(&mut self, i: usize) {
        let ch = &mut self.channels[i];
        // The paging channel belongs to the adapter, not to a context.
        if !ch.in_use || ch.stuck || ch.node_ordinal == nv_win_core::wddm_state::PAGING_NODE {
            return;
        }
        ch.stuck = true;
        ch.forced_done = 0;
        // A quarantined holder is not hung work the reset must release.
        ch.holder_stuck = false;
        ch.stuck_context = ch.context_handle;
        ch.context_handle = 0;
        klog::record(
            b"HwStuck",
            i as u64,
            u64::from(ch.stuck_context),
            u64::from(ch.chan_handle),
            u64::from(ch.node_ordinal),
        );
        self.schedule_stuck_retry(now_us().saturating_add(STUCK_RETRY_FALLBACK_US), true);
    }

    /// Schedules the completion thread's next try. `fresh` gives a new
    /// quarantine its full number of tries; an earlier time already
    /// scheduled is kept.
    pub fn schedule_stuck_retry(&self, at_us: u64, fresh: bool) {
        if fresh {
            self.stuck_retry_left
                .store(STUCK_RETRIES, Ordering::Release);
        }
        let at = at_us.max(1);
        let cur = self.stuck_retry_at_us.load(Ordering::Acquire);
        if cur == 0 || at < cur {
            self.stuck_retry_at_us.store(at, Ordering::Release);
        }
    }

    /// After a scheduled try: another one if channels are still quarantined
    /// and tries are left. Returns whether one is scheduled.
    pub fn settle_stuck_retry(&self, now: u64) -> bool {
        self.stuck_retry_at_us.store(0, Ordering::Release);
        if self.stuck_channels() == 0 {
            self.stuck_retry_left.store(0, Ordering::Release);
            return false;
        }
        let left = self.stuck_retry_left.load(Ordering::Acquire);
        if left == 0 {
            return false;
        }
        self.stuck_retry_left.store(left - 1, Ordering::Release);
        if left == 1 {
            return false;
        }
        self.stuck_retry_at_us.store(
            now.saturating_add(STUCK_RETRY_FALLBACK_US).max(1),
            Ordering::Release,
        );
        true
    }

    /// Test fixture: slot `slot` is a channel of another context in the
    /// group of slot `host`, quarantined after the firmware freed its
    /// objects and before the host learned it (nothing is left to ask for).
    #[cfg(test)]
    pub(crate) fn quarantined_member_for_test(&mut self, slot: usize, host: usize) {
        let (client, group, va) = {
            let h = &self.channels[host];
            (h.rm_client, h.tsg_handle, h.vaspace_idx)
        };
        let g = &mut self.channels[slot];
        g.in_use = true;
        g.stuck = true;
        g.release_begun = true;
        g.node_ordinal = 4;
        g.rm_client = client;
        g.vaspace_idx = va;
        g.tsg_handle = group;
        g.guest_of = (host + 1) as u16;
    }

    /// Quarantined channels (diagnostic and tests).
    pub fn stuck_channels(&self) -> usize {
        self.channels.iter().filter(|c| c.in_use && c.stuck).count()
    }

    /// Tries again to release every quarantined channel, with an immediate
    /// stop. A channel whose request gets no reply is skipped and the others
    /// are still asked: the firmware answers for a channel once its own
    /// recovery of that channel is done, so an old one may answer while the
    /// newest does not (and the reverse). The pass ends after
    /// `STUCK_PASS_SILENT_MAX` requests without a reply or
    /// `STUCK_PASS_BOUND_US`, whichever comes first. Returns
    /// (quarantined before, released now). klog `HwUnstuck` (slot, result:
    /// 0 released, 1 kept, 2 no reply, 3 out of time). The next pass starts
    /// after the first channel that got no reply in this one.
    ///
    /// # Safety
    /// As `destroy_channel`.
    #[inline(never)]
    pub unsafe fn recover_stuck(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
    ) -> (u32, u32) {
        unsafe { self.recover_stuck_within(gsp, bar0, retained, STUCK_PASS_BOUND_US) }
    }

    /// `recover_stuck` with the pass's time bound given. No request is sent
    /// once the bound is used up, also in the middle of one channel's
    /// release (which is resumable): the pass runs beside healthy work,
    /// under the dispatch mutex and the device guard.
    ///
    /// # Safety
    /// As `destroy_channel`.
    #[inline(never)]
    pub(crate) unsafe fn recover_stuck_within(
        &mut self,
        mut gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
        retained: u64,
        bound_us: u64,
    ) -> (u32, u32) {
        let (mut found, mut released) = (0u32, 0u32);
        let mut silent = 0u32;
        let deadline = now_us().saturating_add(bound_us).max(1);
        let start = self.stuck_scan % MAX_HW_CHANNELS;
        let mut first_silent = None;
        let mut asked = [0u64; MAX_HW_CHANNELS / 64];
        // The channels that joined a group before the group's owner: a
        // group is freed after its last member.
        for (pass, i) in (0..2).flat_map(|pass| {
            (0..MAX_HW_CHANNELS).map(move |k| (pass, (start + k) % MAX_HW_CHANNELS))
        }) {
            if !self.channels[i].in_use
                || !self.channels[i].stuck
                || (self.channels[i].guest_of != 0) != (pass == 0)
            {
                continue;
            }
            // A holder this call has just asked about and quarantined
            // (below) is not asked a second time.
            if asked[i / 64] >> (i % 64) & 1 != 0 {
                continue;
            }
            found += 1;
            // A holder whose group still has a member is not asked about.
            if silent >= STUCK_PASS_SILENT_MAX || now_us() >= deadline || self.has_guests(i) {
                continue;
            }
            let vi = self.channels[i].vaspace_idx;
            let Some(va) = self.vaspaces.get_mut(vi) else {
                continue;
            };
            let host = usize::from(self.channels[i].guest_of).checked_sub(1);
            let context = self.channels[i].stuck_context;
            self.channels[i].pass_deadline_us = deadline;
            let result = self.channels[i].release_stuck(va, gsp.as_deref_mut(), bar0);
            self.channels[i].pass_deadline_us = 0;
            klog::record(b"HwUnstuck", i as u64, result as u64, 0, 0);
            match result {
                release::Retry::Released => {
                    let slot = self.channels[i].va_slot;
                    self.channels[i]
                        .retire_storage(va.private.get_mut(slot).and_then(Option::as_mut));
                    self.unmap_gfxp(i, bar0);
                    self.settle_private(vi, bar0);
                    self.reclaim_directory(vi, retained, gsp.as_deref_mut(), bar0);
                    released += 1;
                    // A holder that is not quarantined ends here; one that
                    // is has its turn in the second pass. If its release
                    // does not finish it is quarantined now: that was its
                    // one request of this call, and a missing reply ends
                    // the asking as any other does.
                    let before = host.is_some_and(|h| self.channels[h].stuck);
                    // The holder's release runs under the same bound as the
                    // member's: a release it cuts short quarantines the
                    // holder, and a later pass resumes it.
                    unsafe {
                        self.end_group_until(
                            gsp.as_deref_mut(),
                            bar0,
                            retained,
                            host,
                            context,
                            deadline,
                        )
                    };
                    if let Some(h) = host
                        && !before
                        && self.channels[h].in_use
                        && self.channels[h].stuck
                    {
                        asked[h / 64] |= 1u64 << (h % 64);
                        silent += u32::from(self.channels[h].release_silent);
                    }
                }
                release::Retry::Kept | release::Retry::Expired => {}
                release::Retry::Silent => {
                    silent += 1;
                    first_silent.get_or_insert(i);
                }
            }
        }
        if let Some(i) = first_silent {
            self.stuck_scan = (i + 1) % MAX_HW_CHANNELS;
        }
        (found, released)
    }

    /// Maps a 4 KiB physical page at `pa` and reads the `qidx`-th `u64` entry.
    ///
    /// # Safety
    ///
    /// `pa` must be a valid 4 KiB-aligned host physical RAM page safe to map with
    /// `MmMapIoSpaceEx`, `qidx` must be `< 512` (within the single mapped 4 KiB page),
    /// and caller must execute at `IRQL <= DISPATCH_LEVEL`.
    #[inline(never)]
    pub unsafe fn read_phys_u64(pa: u64, qidx: usize) -> u64 {
        if pa == 0 || (pa & 0xfff) != 0 {
            return 0;
        }
        let p = unsafe { crate::nt::MmMapIoSpaceEx(pa, 0x1000, crate::nt::PAGE_READWRITE) };
        if p.is_null() {
            return 0;
        }
        let v = unsafe { ptr::read_volatile(p.cast::<u64>().add(qidx)) };
        unsafe { crate::nt::MmUnmapIoSpace(p, 0x1000) };
        v
    }

    /// Walks the 5-level Blackwell GPU page tables for channel `ch_idx` to translate `va`
    /// into `(physical_address, page_size)`.
    ///
    /// # Safety
    ///
    /// `ch_idx` must be in bounds (`< MAX_HW_CHANNELS`), the channel's sysmem page-table
    /// hierarchy must remain valid and resident for the duration of the walk, and caller
    /// must execute at `IRQL <= DISPATCH_LEVEL`.
    #[inline(never)]
    pub unsafe fn walk_va_to_pa(&self, ch_idx: usize, va: u64) -> Result<(u64, u64), u32> {
        let va_i = self.channels[ch_idx].vaspace_idx;
        if va_i >= self.vaspaces.len() || !self.vaspaces[va_i].in_use {
            return Err(2);
        }
        // Page tables in video memory are not walked: BAR1 is no flat
        // image of it.
        // Read once, under `bar1_mutex`.
        let unbound = unsafe { self.bar1_flat() };
        let host_pa = |pa: u64, ap: u64| -> Option<u64> {
            static VIDEO: AtomicU32 = AtomicU32::new(0);
            if ap == 1 && VIDEO.fetch_add(1, Ordering::Relaxed) < 8 {
                klog::record(b"PtVideo", va, pa, 0, 0);
            }
            let (base, size) = self.fb_cpu;
            match ap {
                2 | 3 => Some(pa),
                1 if unbound && base != 0 && pa < size => Some(base + pa),
                _ => None,
            }
        };
        let pd2_pa = self.vaspaces[va_i].root_pd2_pa;
        if pd2_pa == 0 {
            return Err(2);
        }
        let pd2_idx = ((va >> 38) & 0x1ff) as usize;
        let e2 = unsafe { Self::read_phys_u64(pd2_pa, pd2_idx) };
        let ap2 = (e2 >> 1) & 3;
        let pd1_pa = host_pa(e2 & 0x000f_ffff_ffff_f000, ap2).ok_or(3u32)?;

        let pd1_idx = ((va >> 29) & 0x1ff) as usize;
        let e1 = unsafe { Self::read_phys_u64(pd1_pa, pd1_idx) };
        let ap1 = (e1 >> 1) & 3;
        let pd0_pa = host_pa(e1 & 0x000f_ffff_ffff_f000, ap1).ok_or(4u32)?;

        let pd0_idx = ((va >> 21) & 0xff) as usize;
        let lo = unsafe { Self::read_phys_u64(pd0_pa, pd0_idx * 2) };
        let hi = unsafe { Self::read_phys_u64(pd0_pa, pd0_idx * 2 + 1) };
        if (lo & 1) != 0 {
            let ap = (lo >> 1) & 3;
            let pa = (lo & 0x000f_ffff_ffe0_0000) | (va & 0x1f_ffff);
            return Ok((pa, ap));
        }
        let hi_ap = (hi >> 1) & 3;
        if hi_ap != 0
            && let Some(pt_pa) = host_pa(hi & 0x000f_ffff_ffff_f000, hi_ap)
        {
            let pte_idx = ((va >> 12) & 0x1ff) as usize;
            let pte = unsafe { Self::read_phys_u64(pt_pa, pte_idx) };
            if (pte & 1) != 0 {
                let ap = (pte >> 1) & 3;
                let pa = (pte & 0x000f_ffff_ffff_f000) | (va & 0xfff);
                return Ok((pa, ap));
            }
        }
        let lo_ap = (lo >> 1) & 3;
        if lo_ap != 0
            && let Some(pt_pa) = host_pa(lo & 0x000f_ffff_ffff_f000, lo_ap)
        {
            let pte_idx = ((va >> 16) & 0x1f) as usize;
            let pte = unsafe { Self::read_phys_u64(pt_pa, pte_idx) };
            if (pte & 1) != 0 {
                let ap = (pte >> 1) & 3;
                let pa = (pte & 0x000f_ffff_ffff_0000) | (va & 0xffff);
                return Ok((pa, ap));
            }
        }
        Err(if hi_ap == 0 && lo_ap == 0 { 5 } else { 6 })
    }

    /// Stage GPU-resident lists in the reserved, unpublished region.
    /// There are no fallible GPU reads in the publication phase.
    #[inline(never)]
    unsafe fn stage_group(
        &mut self,
        id: usize,
        base: u64,
        main: u32,
        counts: &[u32],
        offsets: &[u32; GP_CHANNELS],
        setup: u32,
        wait: bool,
        fence_id: u32,
        bar0: &mut impl MmioAccess,
    ) -> Option<u64> {
        let mut first = 0;
        let result = nv_win_core::wddm_state::stage_gp_pages(base, main, counts, offsets, |page| {
            let (pa, ap) = unsafe { self.walk_va_to_pa(id, page.va & !4095) }?;
            if !matches!(ap, 1..=3) || (ap != 1 && pa == 0) {
                return Err(7);
            }
            let ch = &mut self.channels[id];
            let (gp, start, cap) = match page.route {
                GpRoute::Main => (&mut ch.gpfifo_dma, ch.gp_put + setup, GPFIFO_ENTRIES),
                GpRoute::Auxiliary(i) => {
                    let sib = &mut ch.siblings[i];
                    (&mut sib.gpfifo_dma, sib.gp_put, sibling_capacity(i))
                }
            };
            let ring = gp.as_mut().ok_or(8u32)?;
            if ring.size() < cap as usize * 8 {
                return Err(8);
            }
            let ptr = ring.as_mut_ptr().cast::<u64>();
            let pos = start + u32::from(wait) + page.dst;
            let mut copy = |map: *mut u8| {
                let src = unsafe { map.cast::<u64>().add(((page.va & 4095) / 8) as usize) };
                for k in 0..page.count {
                    let word = unsafe { ptr::read_volatile(src.add(k as usize)) };
                    if page.route == GpRoute::Main && page.dst == 0 && k == 0 {
                        first = word;
                    }
                    unsafe { ptr::write_volatile(ptr.add(((pos + k) & (cap - 1)) as usize), word) };
                }
            };
            if ap == 1 {
                // The list is in video memory: read it through the BAR1
                // driver window.
                static SEEN: core::sync::atomic::AtomicBool =
                    core::sync::atomic::AtomicBool::new(false);
                if !SEEN.swap(true, Ordering::Relaxed) {
                    klog::record(b"D3dGpVideo", page.va, pa, 0, 0);
                }
                return unsafe { self.with_fb(bar0, pa & !4095, 4096, copy) }.ok_or(9);
            }
            let map = unsafe { crate::nt::MmMapIoSpaceEx(pa, 4096, crate::nt::PAGE_READWRITE) };
            if map.is_null() {
                return Err(9);
            }
            copy(map.cast());
            unsafe { crate::nt::MmUnmapIoSpace(map, 4096) };
            Ok(())
        });
        if let Err((page, why)) = result {
            let ch = &self.channels[id];
            let key = (u64::from(ch.context_handle) << 32) | u64::from(fence_id);
            if key != self.last_copy_failure {
                self.last_copy_failure = key;
                let slot = match page.route {
                    GpRoute::Main => 0,
                    GpRoute::Auxiliary(i) => i + 1,
                };
                let va = &self.vaspaces[ch.vaspace_idx];
                klog::record(
                    b"D3dMiss",
                    u64::from(ch.context_handle),
                    u64::from(fence_id),
                    (slot as u64) << 16 | u64::from(why),
                    u64::from(page.count),
                );
                klog::record(
                    b"D3dRoot",
                    u64::from(va.gsp_vaspace_handle),
                    ch.vaspace_idx as u64,
                    va.root_pd2_pa,
                    va.root_pd2_pa >> 32,
                );
                klog::record(
                    b"D3dPage",
                    page.va,
                    page.va >> 32,
                    u64::from(page.dst),
                    u64::from(main),
                );
            }
            return None;
        }
        Some(first)
    }

    /// Reserve all participating rings before advancing any PUT. The
    /// single consumer can retry the unchanged head if space is unavailable.
    #[inline(never)]
    /// Distinguishes transient ring/channel backpressure (`Busy`) from
    /// permanent per-submission defects (`Rejected`, such as oversize
    /// counts or an unconstructed sibling stream).
    ///
    /// # Safety
    ///
    /// `id` must be in bounds (`< MAX_HW_CHANNELS`) and the caller must hold
    /// synchronization ensuring the channel and sibling DMA rings remain alive
    /// for the duration of the check (`IRQL <= DISPATCH_LEVEL`).
    pub unsafe fn group_readiness(
        &self,
        id: usize,
        fence_id: u32,
        main: u32,
        pre: usize,
        indexed: bool,
        counts: &[u32],
        routes: Option<&[u16; INLINE_ROUTES]>,
    ) -> Readiness {
        let ch = &self.channels[id];
        if ch.primary_bound() || counts.len() > GP_CHANNELS {
            return Readiness::Rejected;
        }
        if !ch.ready
            || ch.sem_cpu_va.load(Ordering::Acquire) == 0
            || ch.gpfifo_dma.is_none()
            || ch.userd_dma.is_none()
            || ch.work_submit_token == 0
            || ch.rm_client == 0
            || ch.chan_handle == 0
        {
            return Readiness::Busy;
        }
        let base = counts.first().copied().unwrap_or_default();
        let Some(required) = main
            .checked_add(base)
            .and_then(|n| n.checked_add(if indexed { 3 } else { pre as u32 + 1 }))
        else {
            return Readiness::Rejected;
        };
        let main_state = unsafe {
            ring_readiness(
                &ch.fence_pb_dma,
                ch.fence_pb_va,
                &ch.sem_dma,
                fence_id,
                GPFIFO_ENTRIES,
                ch.gp_put,
                required,
            )
        };
        if main_state != Readiness::Ready {
            return main_state;
        }
        // Slot zero is the main channel. Only indexed work uses the separate producer.
        let members = routes.map_or(counts.len(), |r| r.len()).saturating_sub(1);
        for i in (0..members).chain(indexed.then_some(GP_PRODUCER)) {
            let n = sibling_work(i, pre, indexed, counts, routes);
            if n == 0 && i != GP_PRODUCER {
                continue;
            }
            let sib = &ch.siblings[i];
            if ch.sibling_unbuilt(i)
                || !sib.ready
                || sib.sem_cpu_va.load(Ordering::Acquire) == 0
                || sib.chan_handle == 0
                || sib.work_submit_token == 0
                || sib.userd_dma.is_none()
                || sib.gpfifo_dma.is_none()
            {
                return Readiness::Rejected;
            }
            let sib_state = unsafe {
                ring_readiness(
                    &sib.fence_pb_dma,
                    sib.fence_pb_va,
                    &sib.sem_dma,
                    fence_id,
                    sibling_capacity(i),
                    sib.gp_put,
                    n.saturating_add(2),
                )
            };
            if sib_state != Readiness::Ready {
                return sib_state;
            }
        }
        Readiness::Ready
    }

    /// Readiness of a legacy submission, including the sibling channel
    /// that the pushbuffer ring of its entry selects.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`Self::group_readiness`]: `id < MAX_HW_CHANNELS`
    /// with channel and sibling DMA rings kept alive across the call.
    #[inline(never)]
    pub unsafe fn legacy_readiness(&self, id: usize, fence_id: u32, entries: &[u64]) -> Readiness {
        let routes = self.ring_routes(id, entries);
        unsafe { self.group_readiness(id, fence_id, 0, entries.len(), false, &[], routes.as_ref()) }
    }

    /// Returns `true` when [`Self::group_readiness`] reports `Readiness::Ready`.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`Self::group_readiness`].
    pub unsafe fn group_ready(
        &self,
        id: usize,
        fence_id: u32,
        main: u32,
        pre: usize,
        indexed: bool,
        counts: &[u32],
    ) -> bool {
        matches!(
            unsafe { self.group_readiness(id, fence_id, main, pre, indexed, counts, None) },
            Readiness::Ready
        )
    }

    /// Publish a host semaphore method on the selected ring. A consumer
    /// can wait on +0x20 without waiting for the UMD completion list.
    #[inline(never)]
    unsafe fn publish_group_sync(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        sync: GpSync,
        fence_id: u32,
        wait: bool,
        kick: bool,
    ) {
        let ch = &mut self.channels[ch_idx];
        let (pb, va, gp, put, userd, token, mask) = if wait {
            (
                &mut ch.fence_pb_dma,
                ch.fence_pb_va,
                &mut ch.gpfifo_dma,
                &mut ch.gp_put,
                &mut ch.userd_dma,
                ch.work_submit_token,
                GPFIFO_MASK,
            )
        } else {
            let p = &mut ch.siblings[GP_PRODUCER];
            (
                &mut p.fence_pb_dma,
                p.fence_pb_va,
                &mut p.gpfifo_dma,
                &mut p.gp_put,
                &mut p.userd_dma,
                p.work_submit_token,
                sibling_capacity(GP_PRODUCER) - 1,
            )
        };
        let (Some(pb), Some(gp), Some(userd)) = (pb, gp, userd) else {
            return;
        };
        let off = gp_sync_offset(fence_id);
        let Ok(word) = GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            va + off as u64,
            24,
            false,
        ) else {
            return;
        };
        let dst = unsafe { pb.as_mut_ptr().add(off).cast::<u32>() };
        for (i, v) in sync.words(wait).into_iter().enumerate() {
            unsafe { ptr::write_volatile(dst.add(i), v) };
        }
        unsafe {
            ptr::write_volatile(
                gp.as_mut_ptr().cast::<u64>().add((*put & mask) as usize),
                word.0,
            )
        };
        *put = (*put + 1) & mask;
        if !kick {
            // The caller publishes this entry with the range that follows.
            return;
        }
        fence(Ordering::SeqCst);
        unsafe {
            ptr::write_volatile(
                userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                *put,
            )
        };
        fence(Ordering::SeqCst);
        trial_count(TC_KICK);
        if !wait {
            trial_count(TC_KICK_PRODUCER_SYNC);
        }
        bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, token);
    }

    /// Reads D3D12 GPFIFO entries from GPU memory and submits them in-order to the channel.
    /// Must be called at PASSIVE_LEVEL.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding exclusive access to `self`
    /// with `ch_idx < MAX_HW_CHANNELS` and a validly mapped `bar0`; `gp_va` and
    /// channel page tables must remain valid for the duration of the read/submit.
    #[inline(never)]
    pub unsafe fn submit_d3d_async(
        &mut self,
        bar0: &mut MappedBar0,
        ch_idx: usize,
        gp_va: u64,
        gp_count: u32,
        sub_n: usize,
        sub_counts: &[u32; GP_CHANNELS],
        sub_offsets: &[u32; GP_CHANNELS],
        pre_gp: &[u64],
        indexed: bool,
        routes: Option<&[u16; INLINE_ROUTES]>,
        sequence: u32,
        lane: usize,
        fence_id: u32,
        engine_ordinal: u32,
        announce: bool,
        begin_issue: impl FnOnce() -> bool,
    ) -> Option<bool> {
        if self.channels[ch_idx].primary_bound() {
            return None;
        }
        let (prefix, setup) = split_gp_prefix(pre_gp, indexed);
        let lim = sub_n.min(GP_CHANNELS);
        let ch = &self.channels[ch_idx];
        let sync = if indexed {
            GpSync::producer(
                ch.siblings[GP_PRODUCER].fence_pb_va,
                sequence,
                self.last_producer[lane].identity(),
                ch.producer(true).identity(),
            )
        } else {
            None
        };
        let acquire = sync.filter(|s| s.acquire);
        // No descriptor can ever alias the completion producer. The
        // scheduler's prefix is still queued here, independent of main.
        let has_main = gp_count != 0 || (lim > 0 && sub_counts[0] != 0) || !setup.is_empty();
        if has_main || lim > 0 {
            flush_for_submit_gb202(bar0);
        }
        // GPFIFO entries include legitimate all-zero CA6F NOPs. Copy
        // the exact range once, into reserved slots beyond visible PUT.
        let staged_main = unsafe {
            self.stage_group(
                ch_idx,
                gp_va,
                gp_count,
                &sub_counts[..lim],
                sub_offsets,
                setup.len() as u32,
                acquire.is_some(),
                fence_id,
                bar0,
            )?
        };
        // Staging can still fail or request a retry. From this point
        // forward the scheduler must retain issue ownership.
        if !begin_issue() {
            return None;
        }
        if let Some(gate) = sync {
            trial_count(TC_SUB_INDEXED);
            self.channels[ch_idx].siblings[GP_PRODUCER].arm_fence(fence_id);
            // The producer's list is rung at the end of this call for every
            // submission that has a transition record, on the same ring.
            let own = !exp(EXP_ONE_PRODUCER_KICK);
            if !own {
                trial_count(TC_SYNC_FOLDED);
            }
            unsafe { self.publish_group_sync(bar0, ch_idx, gate, fence_id, false, own) };
        }
        let mut any_sib_rang = sync.is_some();
        for (s, &sc) in sub_counts.iter().enumerate().take(lim).skip(1) {
            let Some(GpRoute::Auxiliary(sib_idx)) = descriptor_route(s) else {
                continue;
            };
            if sc > 0 {
                any_sib_rang = true;
                self.channels[ch_idx].siblings[sib_idx].arm_fence(fence_id);
                unsafe {
                    self.ring_sibling_slice(
                        bar0,
                        ch_idx,
                        sib_idx,
                        &[],
                        fence_id,
                        acquire,
                        sc,
                        announce,
                    )
                };
            }
        }
        if let Some(gate) = acquire
            && has_main
        {
            // The main range below writes GP_PUT and rings once more.
            let own = !(gp_va != 0 && exp(EXP_ONE_MAIN_KICK));
            trial_count(if own {
                TC_ACQUIRE_KICK
            } else {
                TC_ACQUIRE_FOLDED
            });
            unsafe { self.publish_group_sync(bar0, ch_idx, gate, fence_id, true, own) };
        }

        if (gp_va != 0 && has_main) || !setup.is_empty() || any_sib_rang {
            self.channels[ch_idx].prepare_fence(fence_id);
        }
        let prev_notified = self.channels[ch_idx]
            .notified_fence
            .load_raw(Ordering::Acquire);
        // In the owner, descriptor zero resolves to the base channel
        // (0x14198345e). Its range precedes the main range. Never fold
        // the producer into either one, regardless of list size.
        let prim_done = if gp_va != 0 && has_main {
            let gp_ptr = match self.channels[ch_idx].gpfifo_dma.as_mut() {
                Some(g) => g.as_mut_ptr().cast::<u64>(),
                None => return Some(false),
            };
            let mut put = self.channels[ch_idx].gp_put;
            let mut first_gp = 0;
            let mut total_n = 0usize;
            for &entry in setup {
                if first_gp == 0 {
                    first_gp = entry;
                }
                unsafe { ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), entry) };
                put = (put + 1) & GPFIFO_MASK;
                total_n += 1;
            }
            let n = gp_count + sub_counts[..lim].first().copied().unwrap_or_default();
            if total_n == 0 {
                first_gp = staged_main;
            }
            total_n += n as usize;
            put = (put + n) & GPFIFO_MASK;
            {
                let ch = &mut self.channels[ch_idx];
                ch.last_gp_count.store(total_n as u32, Ordering::Release);
                ch.last_gp0.store(first_gp, Ordering::Release);
                let (Some(ref mut fence_pb), Some(ref mut userd)) =
                    (ch.fence_pb_dma.as_mut(), ch.userd_dma.as_mut())
                else {
                    return Some(false);
                };
                let slot_off = gp_completion_offset(fence_id);
                let pb_ptr =
                    unsafe { progress_before_completion(fence_pb, slot_off, ch.fence_pb_va, put) };
                unsafe {
                    ptr::write_volatile(pb_ptr.add(0), 0x2005_0017);
                    ptr::write_volatile(pb_ptr.add(1), ch.sem_va as u32);
                    ptr::write_volatile(pb_ptr.add(2), (ch.sem_va >> 32) as u32);
                    ptr::write_volatile(pb_ptr.add(3), fence_id);
                    ptr::write_volatile(pb_ptr.add(4), 0);
                    ptr::write_volatile(pb_ptr.add(5), 0x0110_0001);
                    ptr::write_volatile(pb_ptr.add(6), 0x2001_0008);
                    ptr::write_volatile(pb_ptr.add(7), 0);
                }
                let pb_va = ch.fence_pb_va + (slot_off as u64);
                if let Ok(gp_fence) =
                    GpEntry::encode(HostFormat::Hopper { segment_base: 0 }, pb_va, 56, false)
                {
                    unsafe {
                        ptr::write_volatile(gp_ptr.add((put & GPFIFO_MASK) as usize), gp_fence.0)
                    };
                    put = (put + 1) & GPFIFO_MASK;
                }
                ch.gp_put = put;
                fence(Ordering::SeqCst);
                unsafe {
                    ptr::write_volatile(
                        userd.as_mut_ptr().add(USERD_GP_PUT as usize).cast::<u32>(),
                        put,
                    );
                }
                fence(Ordering::SeqCst);
                if !trial_mute(&ch.trial_muted, ch.node_ordinal, ch.chan_handle, put) {
                    trial_count(TC_KICK);
                    trial_count(TC_KICK_MAIN);
                    bar0.write32(NV_VIRTUAL_FUNCTION_DOORBELL_BAR0, ch.work_submit_token);
                }
                if ch
                    .stall_fence
                    .compare_exchange(0, fence_id, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    ch.stall_gp_count.store(total_n as u32, Ordering::Release);
                    ch.stall_gp0.store(first_gp, Ordering::Release);
                    ch.pending_since_us.store(now_us(), Ordering::Release);
                    ch.hung_logged.store(0, Ordering::Release);
                }
                ch.engine_ordinal.store(engine_ordinal, Ordering::Release);
                ch.submitted_fence.store(fence_id, Ordering::Release);
                false
            }
        } else {
            let ch = &self.channels[ch_idx];
            if setup.is_empty()
                && !any_sib_rang
                && ch.submitted_fence.load(Ordering::Acquire)
                    == ch.notified_fence.load(Ordering::Acquire)
            {
                return Some(true);
            }
            // A compute list with a subcontext table goes to the sibling
            // channels by table position (621.47 140e5ea49..140e5ecd9);
            // every other inline list stays whole.
            unsafe {
                self.submit_async_ex(
                    bar0,
                    ch_idx,
                    setup,
                    fence_id,
                    engine_ordinal,
                    0,
                    routes.filter(|_| !indexed),
                    announce,
                )
            }
        };
        // The producer's waits depend on both preceding streams. Publish
        // its UMD list at final commit, then track its own WFI completion.
        if sync.is_some() {
            unsafe {
                self.ring_sibling_slice(
                    bar0,
                    ch_idx,
                    GP_PRODUCER,
                    prefix,
                    fence_id,
                    None,
                    0,
                    announce,
                )
            };
        }
        if any_sib_rang && prim_done {
            self.channels[ch_idx]
                .notified_fence
                .store_raw(prev_notified, Ordering::Release);
        }
        Some(prim_done && !any_sib_rang)
    }

    /// Tears down live channels and VA spaces, then frees the manager.
    ///
    /// # Safety
    /// PASSIVE_LEVEL only. The manager must be exclusive, with all
    /// asynchronous access stopped and dxgkrnl callbacks still live.
    #[inline(never)]
    #[must_use]
    pub unsafe fn teardown_and_free(
        ptr: *mut Self,
        mut gsp: Option<&mut GspRuntimeSession>,
        bar0: &mut MappedBar0,
    ) -> bool {
        if ptr.is_null() {
            return true;
        }
        let mgr = unsafe { &mut *ptr };
        // Quarantined channels first: they have no context to find them by.
        unsafe { mgr.recover_stuck(gsp.as_deref_mut(), bar0, u64::MAX) };
        for i in 0..MAX_HW_CHANNELS {
            // A group's owner after the channels that joined it.
            unsafe { mgr.destroy_slot(gsp.as_deref_mut(), bar0, u64::MAX, i, true) };
        }
        // Forced software retirement (1418B23D6) does not establish
        // that the last hardware user has gone. Preserve the tree.
        if mgr.channels.iter().any(|ch| ch.in_use) {
            return false;
        }
        for i in 0..MAX_HW_VASPACES {
            mgr.reclaim_directory(i, 0, gsp.as_deref_mut(), bar0);
        }
        if mgr.vaspaces.iter().any(|va| va.in_use) {
            return false;
        }
        // Includes detached ADL/MDL owners and adapter-wide GR storage.
        // Their destructors run at PASSIVE_LEVEL, outside the GSP lock.
        unsafe {
            ptr::drop_in_place(ptr);
            ExFreePoolWithTag(ptr.cast(), NVWIN_POOL_TAG);
        }
        true
    }
}
