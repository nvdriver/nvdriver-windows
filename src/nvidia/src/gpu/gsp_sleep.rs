//! GSP-RM suspend/resume metadata (`GspFwSRMeta`), `FBSR_INIT`, and PM-transition codecs
//! (`#223`, `#217`).
//!
//! Ported from `nvdriver/nvdriver` `7d1f4d64` (Linux PR #2646) and verified against
//! `NVIDIA/open-gpu-kernel-modules` (`src/nvidia/arch/nvalloc/common/inc/gsp/gsp_fw_sr_meta.h`,
//! `src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080internal.h`):
//!
//! - `kgspPrepareSuspendResumeData_TU102` sizes the save area from `GspFwWprMeta` and builds
//!   the 256-byte `GspFwSRMeta` (`magic = 0x8a3bb9e6c6c39d93`, `revision = 2`).
//! - `_fbsrInitGsp` registers the save-area sysmem object and SR metadata via
//!   `NV2080_CTRL_CMD_INTERNAL_FBSR_INIT` (`0x2080_0ac2`, 24 B).
//! - `rpc_unloading_guest_driver_v1F_07` sets `bInPMTransition = 1` and `newLevel` (`3` for
//!   suspend, `7` for hibernate).
//! - `kgspPopulateGspRmInitArgs` populates `GSP_SR_INIT_ARGUMENTS` at `+0x20` inside the R580
//!   `GSP_ARGUMENTS_CACHED` block on resume.
//!
//! `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation.

/// `GSP_FW_SR_META_MAGIC` (`gsp_fw_sr_meta.h:29`).
pub const SR_META_MAGIC: u64 = 0x8a3b_b9e6_c6c3_9d93;
/// `GSP_FW_SR_META_REVISION` (`gsp_fw_sr_meta.h:30`).
pub const SR_META_REVISION: u64 = 2;
/// `sizeof(GspFwSRMeta)` — 256 bytes, matching `sizeof(GspFwWprMeta)` (`gsp_fw_sr_meta.h:74`).
pub const SR_META_BYTES: usize = 256;
/// Byte offset of `NvU32 flags` inside `GspFwSRMeta` (after 32 B header + 128 B `internal[32]`).
pub const SR_META_FLAGS_OFFSET: usize = 0xa0;
/// `GSP_FW_SR_META_FLAGS_CLOCK_BOOST` (`gsp_fw_sr_meta.h:34`).
pub const SR_META_FLAGS_CLOCK_BOOST: u32 = 1 << 0;

/// `NV2080_CTRL_CMD_INTERNAL_FBSR_INIT` (`ctrl2080internal.h:2965`).
pub const CMD_FBSR_INIT: u32 = 0x2080_0ac2;
/// `sizeof(NV2080_CTRL_INTERNAL_FBSR_INIT_PARAMS)` (`u32 hClient`, `u32 hSysMem`,
/// `u8 bEnteringGcoffState`, 7 B pad, `u64 sysmemAddrOfSuspendResumeData`).
pub const FBSR_INIT_BYTES: usize = 24;

/// `NV2080_CTRL_CMD_INTERNAL_FIFO_TOGGLE_ACTIVE_CHANNEL_SCHEDULING` (`ctrl2080internal.h:2987`).
pub const CMD_FIFO_TOGGLE_ACTIVE_CHANNEL_SCHEDULING: u32 = 0x2080_0ac3;

/// `NV2080_CTRL_GPU_SET_POWER_STATE_GPU_LEVEL_3` (suspend).
pub const POWER_LEVEL_SUSPEND: u32 = 3;
/// `NV2080_CTRL_GPU_SET_POWER_STATE_GPU_LEVEL_7` (hibernate).
pub const POWER_LEVEL_HIBERNATE: u32 = 7;

/// `GPU_STATE_FLAGS_PM_SUSPEND` (`gpuResumeFromStandby`).
pub const RESUME_FLAG_SUSPEND: u32 = 1 << 3;
/// `GPU_STATE_FLAGS_PM_HIBERNATE` (`gpuResumeFromHibernate`).
pub const RESUME_FLAG_HIBERNATE: u32 = 1 << 4;

/// Byte offset of `GSP_SR_INIT_ARGUMENTS` inside the R580 `GSP_ARGUMENTS_CACHED` block
/// (immediately after the `0x20`-byte queue arguments).
pub const RM_ARGS_SR_OFFSET: usize = 0x20;
/// Minimum `rm_args` buffer length required by [`set_resume_args`].
pub const RM_ARGS_SR_MIN_BYTES: usize = RM_ARGS_SR_OFFSET + 9;

#[inline]
fn rd64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

#[inline]
fn wr32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn wr64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline]
const fn power_level(hibernate: bool) -> u32 {
    if hibernate {
        POWER_LEVEL_HIBERNATE
    } else {
        POWER_LEVEL_SUSPEND
    }
}

#[inline]
const fn resume_flags(hibernate: bool) -> u32 {
    if hibernate {
        RESUME_FLAG_HIBERNATE
    } else {
        RESUME_FLAG_SUSPEND
    }
}

/// Applies firmware-reported WPR layout offsets (`_kgspSetFwWprLayoutOffset`) to a
/// `GspFwWprMeta` buffer (`+0x60 nonWprHeapOffset`, `+0x98 frtsOffset`).
///
/// Returns `false` if `wpr_meta.len() < 0xa0`.
pub fn set_layout_offsets(wpr_meta: &mut [u8], non_wpr_heap: u64, frts: u64) -> bool {
    if wpr_meta.len() < 0xa0 {
        return false;
    }
    wr64(wpr_meta, 0x60, non_wpr_heap);
    wr64(wpr_meta, 0x98, frts);
    true
}

/// Computes the byte size of the GSP-RM WPR2 save area: from the end of the non-WPR heap
/// (`+0x60 + +0x68`) up to the end of FRTS (`+0x98 + +0xa0`).
///
/// Returns `None` if `wpr_meta` is shorter than `SR_META_BYTES`, offsets are unset (`0`),
/// arithmetic overflows/underflows, or the resulting span is zero or not 4 KiB-aligned.
pub fn save_area_bytes(wpr_meta: &[u8]) -> Option<u64> {
    let page = wpr_meta.get(..SR_META_BYTES)?;
    let heap = rd64(page, 0x60);
    let heap_size = rd64(page, 0x68);
    let frts = rd64(page, 0x98);
    let frts_size = rd64(page, 0xa0);
    if heap == 0 || frts == 0 || frts_size == 0 {
        return None;
    }
    let bytes = frts
        .checked_add(frts_size)?
        .checked_sub(heap.checked_add(heap_size)?)?;
    (bytes != 0 && bytes.is_multiple_of(4096)).then_some(bytes)
}

/// Computes the byte size of GSP-RM's own video memory heap to preserve across sleep:
/// from `kernel_end` to the end of the non-WPR heap (`+0x60 + +0x68`), plus the VGA
/// workspace (`+0xc0`, matching `memmgrStateLoad`'s `hGspHeapSysMemHandle`).
///
/// Returns `None` when `wpr_meta` is too short, `kernel_end == 0`, arithmetic fails, or
/// the result is zero, `>= 1 GiB`, or not 4 KiB-aligned.
pub fn heap_bytes(wpr_meta: &[u8], kernel_end: u64) -> Option<u64> {
    let page = wpr_meta.get(..SR_META_BYTES)?;
    let end = rd64(page, 0x60).checked_add(rd64(page, 0x68))?;
    let bytes = end.checked_sub(kernel_end)?.checked_add(rd64(page, 0xc0))?;
    (kernel_end != 0 && bytes != 0 && bytes < (1u64 << 30) && bytes.is_multiple_of(4096))
        .then_some(bytes)
}

/// Populates a 256-byte `GspFwSRMeta` structure in place (`gsp_fw_sr_meta.h`).
///
/// `radix3` is the physical address of the save area's radix-3 page table, `bytes` is
/// `sizeOfSuspendResumeData`, and `flags` mirrors `GspFwWprMeta::flags`.
pub fn write_sr_meta(out: &mut [u8; SR_META_BYTES], radix3: u64, bytes: u64, flags: u8) {
    for byte in out.iter_mut() {
        *byte = core::hint::black_box(0);
    }
    wr64(out, 0x00, SR_META_MAGIC);
    wr64(out, 0x08, SR_META_REVISION);
    wr64(out, 0x10, radix3);
    wr64(out, 0x18, bytes);
    wr32(out, SR_META_FLAGS_OFFSET, u32::from(flags));
}

/// Encodes `NV2080_CTRL_INTERNAL_FBSR_INIT_PARAMS` (24 B) for `0x2080_0ac2`
/// (`ctrl2080internal.h:2969-2974`).
pub fn fbsr_init_params(
    client: u32,
    memory: u32,
    power_off: bool,
    sr_meta: u64,
) -> [u8; FBSR_INIT_BYTES] {
    let mut out = [0u8; FBSR_INIT_BYTES];
    wr32(&mut out, 0, client);
    wr32(&mut out, 4, memory);
    out[8] = u8::from(power_off);
    wr64(&mut out, 16, sr_meta);
    out
}

/// Encodes `rpc_unloading_guest_driver_v1F_07` (8 B) for a suspend/hibernate transition:
/// `bInPMTransition = 1`, `bGc6Entering = 0`, `newLevel = 3` (suspend) or `7` (hibernate).
pub fn unload_for_sleep(hibernate: bool) -> [u8; 8] {
    let mut out = [1, 0, 0, 0, 0, 0, 0, 0];
    wr32(&mut out, 4, power_level(hibernate));
    out
}

/// Populates `GSP_SR_INIT_ARGUMENTS` at `+0x20` inside an R580 `GSP_ARGUMENTS_CACHED`
/// block (`kgspPopulateGspRmInitArgs`).
///
/// Returns `false` without mutating `rm_args` if `rm_args.len() < RM_ARGS_SR_MIN_BYTES`.
pub fn set_resume_args(rm_args: &mut [u8], hibernate: bool) -> bool {
    if rm_args.len() < RM_ARGS_SR_MIN_BYTES {
        return false;
    }
    wr32(rm_args, RM_ARGS_SR_OFFSET, power_level(hibernate));
    wr32(rm_args, RM_ARGS_SR_OFFSET + 4, resume_flags(hibernate));
    rm_args[RM_ARGS_SR_OFFSET + 8] = 1;
    true
}

/// `GmcApiGspSuspendParams.flags` for a sleep (R615+ `kgspUnloadRm_IMPL`).
pub const fn suspend_flags(hibernate: bool) -> u64 {
    use crate::gpu::nvkv::suspend_flags::{HIBERNATE, PM_TRANSITION};
    if hibernate {
        PM_TRANSITION | HIBERNATE
    } else {
        PM_TRANSITION
    }
}

/// [`set_resume_args`] for the R615+ `GSP_ARGUMENTS_CACHED` block.
pub fn set_resume_args_gmc(
    rm_args: &mut [u8],
    hibernate: bool,
) -> crate::gpu::ga10x_gsp::Result<()> {
    crate::gpu::gsp_gmc::set_resume_args(rm_args, power_level(hibernate), resume_flags(hibernate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rd32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn wpr_meta(heap: u64, heap_size: u64, frts: u64, frts_size: u64) -> [u8; SR_META_BYTES] {
        let mut page = [0u8; SR_META_BYTES];
        wr64(&mut page, 0x60, heap);
        wr64(&mut page, 0x68, heap_size);
        wr64(&mut page, 0x98, frts);
        wr64(&mut page, 0xa0, frts_size);
        page
    }

    #[test]
    fn save_area_spans_wpr2_end_of_heap_to_end_of_frts() {
        let page = wpr_meta(0x3_e000_0000, 0x22_0000, 0x3_f000_0000, 0x10_0000);
        assert_eq!(
            save_area_bytes(&page),
            Some(0x1000_0000 + 0x10_0000 - 0x22_0000)
        );
        assert_eq!(
            save_area_bytes(&wpr_meta(0, 0x22_0000, 0, 0x10_0000)),
            None,
            "unset offsets"
        );
        assert_eq!(
            save_area_bytes(&wpr_meta(0x9000, 0x1000, 0x1000, 0x1000)),
            None,
            "FRTS below heap"
        );
        assert_eq!(
            save_area_bytes(&wpr_meta(u64::MAX, 0x1000, 0x1000, 0x1000)),
            None,
            "overflow"
        );
        assert_eq!(
            save_area_bytes(&wpr_meta(0x1000, 0x1000, 0x3000, 0x123)),
            None,
            "non-page-aligned"
        );
        assert_eq!(save_area_bytes(&page[..100]), None);
    }

    #[test]
    fn heap_area_covers_kernel_end_to_non_wpr_heap_plus_vga() {
        let mut page = wpr_meta(0x3_e600_0000, 0x22_0000, 0x3_f000_0000, 0x10_0000);
        wr64(&mut page, 0xc0, 0x2_0000);
        assert_eq!(
            heap_bytes(&page, 0x3_e5f2_0000),
            Some(0xe_0000 + 0x22_0000 + 0x2_0000)
        );
        assert_eq!(heap_bytes(&page, 0x3_f000_0000), None);
        assert_eq!(heap_bytes(&page, 0), None);
        assert_eq!(heap_bytes(&page[..64], 0x3_e5f2_0000), None);
    }

    #[test]
    fn layout_offsets_apply_safely_and_reject_short_buffers() {
        let mut short = [0u8; 0x9f];
        assert!(!set_layout_offsets(&mut short, 0x1000, 0x2000));

        let mut page = wpr_meta(0, 0x22_0000, 0, 0x10_0000);
        assert_eq!(save_area_bytes(&page), None);
        assert!(set_layout_offsets(&mut page, 0x3_e000_0000, 0x3_f000_0000));
        assert_eq!(
            page,
            wpr_meta(0x3_e000_0000, 0x22_0000, 0x3_f000_0000, 0x10_0000)
        );
    }

    #[test]
    fn sr_meta_matches_gsp_fw_sr_meta_h() {
        let mut out = [0xffu8; SR_META_BYTES];
        write_sr_meta(&mut out, 0x1234_5000, 0x20_0000, 0x5);
        assert_eq!(rd64(&out, 0x00), SR_META_MAGIC);
        assert_eq!(rd64(&out, 0x08), SR_META_REVISION);
        assert_eq!(rd64(&out, 0x10), 0x1234_5000);
        assert_eq!(rd64(&out, 0x18), 0x20_0000);
        assert!(out[0x20..0xa0].iter().all(|&b| b == 0));
        assert_eq!(rd32(&out, SR_META_FLAGS_OFFSET), 5);
        assert!(out[0xa4..].iter().all(|&b| b == 0));
    }

    #[test]
    fn fbsr_init_and_unload_messages_match_sdk_layouts() {
        assert_eq!(unload_for_sleep(false), [1, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(unload_for_sleep(true), [1, 0, 0, 0, 7, 0, 0, 0]);

        let p = fbsr_init_params(0xc1d0_0001, 0xcafe_0002, true, 0x00ab_cdef_0000);
        assert_eq!(rd32(&p, 0), 0xc1d0_0001);
        assert_eq!(rd32(&p, 4), 0xcafe_0002);
        assert_eq!(p[8], 1);
        assert!(p[9..16].iter().all(|&b| b == 0));
        assert_eq!(rd64(&p, 16), 0x00ab_cdef_0000);
    }

    #[test]
    fn suspend_flags_and_gmc_resume_args_match_r615() {
        use crate::gpu::gsp_gmc::rm_args;
        assert_eq!((suspend_flags(false), suspend_flags(true)), (0b1, 0b101));

        let mut short = [0u8; 8];
        assert!(set_resume_args_gmc(&mut short, false).is_err());

        let mut page = [0u8; 256];
        set_resume_args_gmc(&mut page, false).unwrap();
        assert_eq!(
            rd64(&page, rm_args::flags()),
            rm_args::flag_in_pm_transition()
        );
        assert_eq!(
            (
                rd32(&page, rm_args::sr_init()),
                rd32(&page, rm_args::sr_init() + 4)
            ),
            (POWER_LEVEL_SUSPEND, RESUME_FLAG_SUSPEND)
        );

        set_resume_args_gmc(&mut page, true).unwrap();
        assert_eq!(
            (
                rd32(&page, rm_args::sr_init()),
                rd32(&page, rm_args::sr_init() + 4)
            ),
            (POWER_LEVEL_HIBERNATE, RESUME_FLAG_HIBERNATE)
        );
    }

    #[test]
    fn resume_args_preserve_surrounding_bytes_and_reject_short_buffers() {
        let mut short = [0x77u8; RM_ARGS_SR_MIN_BYTES - 1];
        assert!(!set_resume_args(&mut short, true));
        assert_eq!(short, [0x77u8; RM_ARGS_SR_MIN_BYTES - 1]);

        let mut args = [0x77u8; 0x60];
        assert!(set_resume_args(&mut args, true));
        assert_eq!(
            (rd32(&args, 0x20), rd32(&args, 0x24), args[0x28]),
            (POWER_LEVEL_HIBERNATE, RESUME_FLAG_HIBERNATE, 1)
        );
        assert!(args[..0x20].iter().all(|&b| b == 0x77));
        assert!(args[0x29..].iter().all(|&b| b == 0x77));

        assert!(set_resume_args(&mut args, false));
        assert_eq!(
            (rd32(&args, 0x20), rd32(&args, 0x24), args[0x28]),
            (POWER_LEVEL_SUSPEND, RESUME_FLAG_SUSPEND, 1)
        );
    }
}
