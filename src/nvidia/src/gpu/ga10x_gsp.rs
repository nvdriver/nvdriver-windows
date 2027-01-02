//! GA10x (Ampere GA102..GA107) and Turing (TU102..TU117) GSP-RM 580.178.04 on real hardware: the parts that need no
//! hardware.
//!
//! Turing boots the same way (`kgspBootstrap_TU102` serves both in 580.178.04) with its own HALs: Booter and the
//! FWSEC of a `FALCON_UCODE_DESC_V2` are loaded without the BROM, the GSP-RM heap is the LibOS2 one, and the firmware
//! is `gsp_tu10x.bin`.
//!
//! The live boot (`kernel/ga10x_gsp.rs`) runs FWSEC-FRTS from the VBIOS on the GSP falcon, Booter Load on SEC2, the
//! RISC-V bootloader and GSP-RM, then talks to GSP-RM through the shared-memory message queues. Everything here is
//! pure: locating FWSEC in the VBIOS, the FWSEC / Booter heavy-secure ucode layouts and their signature choice, the
//! FWSEC DMEM-mapper patch, the FB / WPR2 layout, the LibOS arguments, the queue headers and the RPC element framing,
//! the boot RPC payloads and the `GspStaticConfigInfo` fields the kernel side uses. Every read of firmware, VBIOS or
//! GSP-RM data is bounds-checked and fails with an [`Error`] instead of reading past the buffer.
//!
//! Sources, all MIT: nouveau (Linux 7.0 `drivers/gpu/drm/nouveau/nvkm`: `subdev/gsp/{fwsec,tu102,ga102}.c`,
//! `subdev/gsp/rm/r535/{gsp,rpc}.c`, `falcon/{fw,ga102}.c`, `subdev/bios/{base,bit,pmu}.c`), and the structure layouts
//! of NVIDIA's open-gpu-kernel-modules at tag 580.178.04 (`gsp_fw_wpr_meta.h`, `libos_init_args.h`,
//! `gsp_init_args.h`, `msgq_priv.h`, `message_queue_priv.h`, `gsp_static_config.h`, `rmRiscvUcode.h`,
//! `g_rpc-structures.h`, `nvfw/hs.h`). The sequence was checked call by call against NVIDIA's open 580.178.04 kernel
//! modules on an RTX 3090.

use crate::gpu::gr_golden::is_pri_error;
use crate::gpu::gsp_boot::{riscv_reg, GspFirmwareChipFamily};
use crate::gpu::gsp_hs_falcon::{flcn_off, FalconRegs};
use crate::gpu::msix::{GFW_BOOT, GFW_BOOT_PLM};

pub use super::ga10x_gsp_rpc::*;

pub const fn is_turing(family: GspFirmwareChipFamily) -> bool {
    matches!(
        family,
        GspFirmwareChipFamily::Tu10x | GspFirmwareChipFamily::Tu11x
    )
}

/// GA100 boots GSP-RM like Turing: the open-gpu-kernel-modules HAL tables map GA100 to the TU102
/// entries of `kgspExecuteHsFalcon`, `kflcnResetIntoRiscv`, `kflcnIsRiscvActive` and the LibOS2 heap
/// carveout (`gsp_tu10x.bin`), and its VBIOS carries a `FALCON_UCODE_DESC_V2` FWSEC.
pub const fn uses_tu_falcons(family: GspFirmwareChipFamily) -> bool {
    is_turing(family) || matches!(family, GspFirmwareChipFamily::Ga100)
}

/// `kflcnIsRiscvActive_HAL`: the register, from the RISC-V base of a falcon, and its ACTIVE_STAT bit.
/// `NV_PRISCV_RISCV_CORE_SWITCH_RISCV_STATUS` bit 0 (`_TU102`), `NV_PRISCV_RISCV_CPUCTL` bit 7 (`_GA102`).
pub const fn riscv_active_stat(family: GspFirmwareChipFamily) -> (u32, u32) {
    if uses_tu_falcons(family) {
        (0x240, 1)
    } else {
        (flcn_off::RISCV_CPUCTL, flcn_off::RISCV_CPUCTL_ACTIVE_STAT)
    }
}

/// The version 3 4 KiB PTE for the attributes a version 2 range map takes: NVIDIA's kernel-side PTE
/// (`mmu_v3::make_rm_pte`), with the uncached PCF bit controlled explicitly by `volatile`.
pub const fn v3_range_pte(pa: u64, sys: bool, kind: u8, read_only: bool, volatile: bool) -> u64 {
    // NV_MMU_VER3_PTE_PCF bit 0 (PTE bit 3): uncached. `make_rm_pte` defaults sysmem to uncached,
    // so clear bit 3 when a cacheable sysmem mapping (`volatile == false`) is requested.
    let base = crate::uvm::mmu_v3::make_rm_pte(pa, sys, kind, false, read_only);
    if volatile {
        base | (1 << 3)
    } else {
        base & !(1 << 3)
    }
}

/// What a GPU shows about its GSP-RM after a function-level reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspAfterReset {
    /// The GPU's own boot has not completed, or the GSP falcon that ran it has not halted: the other registers mean
    /// nothing yet.
    Booting,
    /// WPR2 is still set, the GSP RISC-V core is active, or one of them cannot be read.
    NotStopped,
    /// WPR2 is clear and the core is not active. Proof of the reset only if WPR2 was set before it.
    Stopped,
}

/// The registers `gsp_after_reset` judges, to be read in this order: `NV_PFALCON_FALCON_CPUCTL` of the GSP, then GFW
/// boot mask and progress (stock waits after an FLR for the falcon to halt, then checks the progress,
/// `gpuWaitForGfwBootComplete_TU102`; the progress alone may still be the one from before the reset), WPR2 end (`kgspIsWpr2Up_TU102`), GSP RISC-V status. `None` for a
/// family without a known rule: before Turing, and Hopper and later, which boot GSP-RM through the FSP.
pub const fn gsp_after_reset_regs(family: GspFirmwareChipFamily) -> Option<[u32; 5]> {
    if !uses_tu_falcons(family)
        && !matches!(
            family,
            GspFirmwareChipFamily::Ga10x | GspFirmwareChipFamily::Ad10x
        )
    {
        return None;
    }
    Some([
        FalconRegs::GA102_GSP.reg_base + flcn_off::CPUCTL,
        GFW_BOOT_PLM,
        GFW_BOOT,
        riscv_reg::NV_PFB_PRI_MMU_WPR2_ADDR_HI,
        FalconRegs::GA102_GSP.reg_base2 + riscv_active_stat(family).0,
    ])
}

/// Judges the values of [`gsp_after_reset_regs`]. An unreadable register never counts as stopped.
pub const fn gsp_after_reset(family: GspFirmwareChipFamily, v: [u32; 5]) -> GspAfterReset {
    let [cpuctl, plm, progress, wpr2_hi, riscv] = v;
    if is_pri_error(cpuctl)
        || cpuctl & flcn_off::CPUCTL_HALTED == 0
        || is_pri_error(plm)
        || plm & 1 == 0
        || is_pri_error(progress)
        || progress & 0xff != 0xff
    {
        GspAfterReset::Booting
    } else if is_pri_error(wpr2_hi)
        || wpr2_hi >> 4 != 0
        || is_pri_error(riscv)
        || riscv & riscv_active_stat(family).1 != 0
    {
        GspAfterReset::NotStopped
    } else {
        GspAfterReset::Stopped
    }
}

/// `NV2080_CTRL_PERF_BOOST_DURATION_*` (seconds).
pub const PERF_BOOST_DURATION_MAX: u32 = 3600;
pub const PERF_BOOST_DURATION_INFINITE: u32 = 0xffff_ffff;

/// `kgspIsDebugModeEnabled_HAL`: `NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS` bit 0 clear means GSP debug mode,
/// which needs debug-signed Booters and FWSEC. The register is 0x2174c on Turing
/// (`kgspIsDebugModeEnabled_TU102`) and 0x82074c on GA100 (`kgspIsDebugModeEnabled_GA100`). Gives the
/// value and whether debug mode is on, or `None` for the families this driver does not check yet. On
/// GA100 a PRI error is not a fuse value; Turing keeps the master rule (bit 0 clear is debug mode).
pub fn gsp_debug_mode(
    family: GspFirmwareChipFamily,
    read: impl FnOnce(u32) -> u32,
) -> Option<(u32, bool)> {
    let (reg, pri_ok) = match family {
        GspFirmwareChipFamily::Tu10x | GspFirmwareChipFamily::Tu11x => (0x2_174c, false),
        GspFirmwareChipFamily::Ga100 => (0x82_074c, true),
        _ => return None,
    };
    let v = read(reg);
    Some((
        v,
        v & 1 == 0 && !(pri_ok && crate::gpu::gr_golden::is_pri_error(v)),
    ))
}

/// Whether the GPU can have a display engine, so the driver may send display controls such as
/// `NV2080_CTRL_CMD_INTERNAL_DISPLAY_WRITE_INST_MEM`. Stock `kdispStatePreInitLocked` returns
/// NOT_SUPPORTED when `gpuFuseSupportsDisplay_HAL` is false, and the HAL entry for GA100, GH100,
/// and GB100/GB102/GB110/GB112 (`Gb10x`) is `gpuFuseSupportsDisplay_d69453`, a constant NV_FALSE
/// (`g_gpu_nvoc.c:2129-2151`, `_nv005980rm` in `nv-kernel.o_binary`). GB20B/GB20C (`Gb20y`) use
/// `gpuFuseSupportsDisplay_e661f0` (constant NV_TRUE); the other families read
/// NV_FUSE_STATUS_OPT_DISPLAY (see `display_fused_off`).
pub const fn has_display(family: GspFirmwareChipFamily) -> bool {
    !matches!(
        family,
        GspFirmwareChipFamily::Ga100 | GspFirmwareChipFamily::Gh100 | GspFirmwareChipFamily::Gb10x
    )
}

/// Whether display is absent, so `kgspPopulateWprMeta_TU102` does not read
/// NV_PDISP_VGA_WORKSPACE_BASE (0x625f04) and the VGA workspace is the last MiB of FB.
/// NV_FUSE_STATUS_OPT_DISPLAY is 0x21c04 on Turing and 0x820c04 on GA10x/AD10x/GB10B/GB20x; bit 0
/// set (and not a PRI error) is fused off. GA100/GH100/GB10x read no fuse (constant fused-off:
/// stock `gpuFuseSupportsDisplay_d69453`); GB20B/GB20C (`Gb20y`) read no fuse (constant present:
/// stock `gpuFuseSupportsDisplay_e661f0`).
pub fn display_fused_off(family: GspFirmwareChipFamily, mut read: impl FnMut(u32) -> u32) -> bool {
    if !has_display(family) {
        return true;
    }
    if matches!(family, GspFirmwareChipFamily::Gb20y) {
        return false;
    }
    let reg = if is_turing(family) {
        crate::gpu::display::REG_FUSE_STATUS_OPT_DISPLAY
    } else {
        crate::gpu::display::REG_FUSE_STATUS_OPT_DISPLAY_GA100
    };
    let v = read(reg);
    !super::bar0_poll::is_pri_error_word(v) && v & 1 != 0
}

/// `NV_PBUS_SW_GLOBAL_EROT_GRANT` (`NV_PBUS_SW_SCRATCH(0)`, 580 `ad102/dev_bus_addendum.h`).
pub const NV_PBUS_SW_GLOBAL_EROT_GRANT: u32 = 0x0000_1400;
/// `NV_PBUS_SW_GLOBAL_EROT_GRANT_VALID` (bit 3): 0 means no eRoT EEPROM arbitrator is present.
pub const EROT_GRANT_VALID: u32 = 1 << 3;
/// `NV_PBUS_SW_GLOBAL_EROT_GRANT_REQUEST` (bit 4): set by the driver to request EEPROM access.
pub const EROT_GRANT_REQUEST: u32 = 1 << 4;
/// `NV_PBUS_SW_GLOBAL_EROT_GRANT_ALLOW` (bit 5): set by preOs/eRoT when EEPROM access is granted.
pub const EROT_GRANT_ALLOW: u32 = 1 << 5;
/// Stock `gpuTimeoutCondWait` default timeout (4 s) used by `kbifPreOsGlobalErotGrantRequest_AD102`.
pub const EROT_GRANT_TIMEOUT_US: u64 = 4_000_000;

/// Whether stock RM wires the eRoT grant request for this `PMC_BOOT_42` chip id (`g_kernel_bif_nvoc.c:996`):
/// AD102 (`0x192`), AD103 (`0x193`), AD104 (`0x194`), AD106 (`0x196`) and AD107 (`0x197`). AD105 and other chips are not.
pub const fn ad10x_erot_grant_wired(chip_id: u32) -> bool {
    matches!(chip_id, 0x192 | 0x193 | 0x194 | 0x196 | 0x197)
}

/// Outcome of `kbifPreOsGlobalErotGrantRequest_AD102` (`NV_PBUS_SW_GLOBAL_EROT_GRANT`, `0x1400`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErotGrantOutcome {
    /// `VALID == 0`: board has no eRoT EEPROM arbitrator; proceed directly.
    NoErot,
    /// `VALID == 1` and `ALLOW == 1` already set before requesting.
    AlreadyAllowed,
    /// `REQUEST` was written and `ALLOW` became set within the timeout.
    Granted,
}

/// Failure of [`request_ad10x_erot_grant`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErotGrantError {
    /// BAR0 read returned PCIe bus-loss (`0xffff_ffff`) or PRI error (`0xbad0_0000..=0xbadf_ffff`).
    PriFault(u32),
    /// `ALLOW` did not become set before the timeout expired (carries the last register value).
    Timeout(u32),
}

/// `kbifPreOsGlobalErotGrantRequest_AD102` (580 `kernel_bif_ad102.c`):
/// asks preOs/eRoT to hand over EEPROM access before reading the PROM VBIOS window (`0x30_0000`).
/// Wired in stock RM (`g_kernel_bif_nvoc.c`) only for AD102/AD103/AD104/AD106/AD107.
pub fn request_ad10x_erot_grant(
    mut rd: impl FnMut(u32) -> u32,
    mut wr: impl FnMut(u32, u32),
    poll: impl FnOnce(&mut dyn FnMut() -> bool) -> bool,
) -> core::result::Result<ErotGrantOutcome, ErotGrantError> {
    let reg = rd(NV_PBUS_SW_GLOBAL_EROT_GRANT);
    if super::bar0_poll::is_pri_fault_word(reg) {
        return Err(ErotGrantError::PriFault(reg));
    }
    if reg & EROT_GRANT_VALID == 0 {
        return Ok(ErotGrantOutcome::NoErot);
    }
    if reg & EROT_GRANT_ALLOW != 0 {
        return Ok(ErotGrantOutcome::AlreadyAllowed);
    }
    wr(NV_PBUS_SW_GLOBAL_EROT_GRANT, reg | EROT_GRANT_REQUEST);
    let mut last = reg | EROT_GRANT_REQUEST;
    let mut fault = None;
    let mut cond = || {
        let v = rd(NV_PBUS_SW_GLOBAL_EROT_GRANT);
        last = v;
        if super::bar0_poll::is_pri_fault_word(v) {
            fault = Some(v);
            return true;
        }
        v & EROT_GRANT_ALLOW != 0
    };
    let ok = poll(&mut cond);
    if let Some(bad) = fault {
        return Err(ErotGrantError::PriFault(bad));
    }
    if ok {
        Ok(ErotGrantOutcome::Granted)
    } else {
        Err(ErotGrantError::Timeout(last))
    }
}

/// Whether `family` is an integrated `ZERO_FB` Blackwell SoC (`GB10B`/`GB20B`/`GB20C`,
/// `open-gpu-kernel-modules` `g_gpu_nvoc.c` `PDB_PROP_GPU_ZERO_FB = NV_TRUE`) that operates
/// with coherent system memory when no dedicated VRAM (`raw_fb_mb == 0`) is present.
pub const fn is_zero_fb_family(family: GspFirmwareChipFamily) -> bool {
    matches!(
        family,
        GspFirmwareChipFamily::Gb10y | GspFirmwareChipFamily::Gb20y
    )
}

/// Whether GR context buffer `buf_id` (`NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ID_*`) lives in
/// coherent system memory: always for `FECS_EVENT` (`9`), and for every buffer on `ZERO_FB`
/// (`GB10B`/`GB20B`) so MMU V3 maps it with `PCF` bit 0 (`uncached` / volatile sysmem).
pub const fn gr_ctx_buf_in_sysmem(zero_fb: bool, buf_id: u16) -> bool {
    zero_fb || buf_id == 9
}

/// `NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ENTRY.physAttr` for a GR context buffer: `5` for
/// coherent system memory (uncached), `4` for local VRAM.
pub const fn gr_ctx_promote_phys_attr(in_sysmem: bool) -> u32 {
    if in_sysmem {
        5
    } else {
        4
    }
}

/// Why a firmware image, the VBIOS or a GSP-RM message was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A record or range reaches past the buffer.
    Truncated,
    /// A signature or magic value is wrong.
    BadMagic,
    /// A version or layout this code does not know.
    Unsupported,
    /// A table entry that must exist is missing.
    NotFound,
    /// Values that do not fit together (sizes, alignments, overlapping regions).
    BadLayout,
}

pub type Result<T> = core::result::Result<T, Error>;

pub const GSP_PAGE: u64 = 0x1000;

// ---- bounds-checked little-endian access ----

pub fn rd8(b: &[u8], off: usize) -> Result<u8> {
    b.get(off).copied().ok_or(Error::Truncated)
}

pub fn rd16(b: &[u8], off: usize) -> Result<u16> {
    crate::le::get::u16(b, off).ok_or(Error::Truncated)
}

pub fn rd32(b: &[u8], off: usize) -> Result<u32> {
    crate::le::get::u32(b, off).ok_or(Error::Truncated)
}

pub fn rd64(b: &[u8], off: usize) -> Result<u64> {
    crate::le::get::u64(b, off).ok_or(Error::Truncated)
}

pub fn wr8(b: &mut [u8], off: usize, v: u8) -> Result<()> {
    *b.get_mut(off).ok_or(Error::Truncated)? = v;
    Ok(())
}

pub fn wr16(b: &mut [u8], off: usize, v: u16) -> Result<()> {
    let end = off.checked_add(2).ok_or(Error::Truncated)?;
    let s = b.get_mut(off..end).ok_or(Error::Truncated)?;
    let v = v.to_le_bytes();
    s[0] = v[0];
    s[1] = v[1];
    Ok(())
}

pub fn wr32(b: &mut [u8], off: usize, v: u32) -> Result<()> {
    let end = off.checked_add(4).ok_or(Error::Truncated)?;
    let s = b.get_mut(off..end).ok_or(Error::Truncated)?;
    let v = v.to_le_bytes();
    s[0] = v[0];
    s[1] = v[1];
    s[2] = v[2];
    s[3] = v[3];
    Ok(())
}

pub fn wr64(b: &mut [u8], off: usize, v: u64) -> Result<()> {
    wr32(b, off, v as u32)?;
    wr32(
        b,
        off.checked_add(4).ok_or(Error::Truncated)?,
        (v >> 32) as u32,
    )
}

/// `b[off..off + len]`, or [`Error::Truncated`].
pub fn span(b: &[u8], off: usize, len: usize) -> Result<&[u8]> {
    b.get(off..off.checked_add(len).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}

pub fn span_mut(b: &mut [u8], off: usize, len: usize) -> Result<&mut [u8]> {
    b.get_mut(off..off.checked_add(len).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}

// Not `copy_from_slice` / `fill` with run-time lengths: those lower to `memcpy` / `memset` calls,
// which the kernel-module gate refuses. Re-exported so the GSP/FSP/NVKV callers keep their paths.
pub use crate::le::idx::{copy, zero};

pub const fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

pub const fn align_down(v: u64, a: u64) -> u64 {
    v & !(a - 1)
}

/// What one PD0 page of the BAR1 window covers: 256 PTEs of 2 MiB.
pub const BAR1_PD0_SPAN: u64 = 512 << 20;

/// What the doorbell takes from the end of the BAR1 window in MMU v3
/// (`kfifoConstructUsermodeMemdescs_GH100`): one PD0 entry (2 MiB).
pub const BAR1_DOORBELL_SLOT: u64 = 2 << 20;

/// The 1:1 video-memory window nvdriver's kernel side puts in BAR1: `(bytes, PD0 pages)`. It is as long as BAR1, but
/// no longer than video memory rounded up to one PD0. BAR1 can be shorter than one PD0 covers (256 MiB when Resizable
/// BAR is off or the resize found no room), so the page count rounds up and the last PD0 is partial. `None`: no BAR1
/// or no video memory, or more than the 512 GiB the window's single PD1 page reaches.
pub const fn bar1_identity_extent(bar1_size: u64, fb_length: u64) -> Option<(u64, usize)> {
    let Some(fb) = checked_align_up(fb_length, BAR1_PD0_SPAN) else {
        return None;
    };
    let len = if bar1_size < fb { bar1_size } else { fb };
    if len == 0 || len > (512 << 30) {
        return None;
    }
    Some((len, len.div_ceil(BAR1_PD0_SPAN) as usize))
}

/// Usable 1:1 BAR1 VRAM bytes and total BAR1 identity page-table bytes (`PD1..PD3`, `PD0[n_pd0]`,
/// plus the 4 KiB doorbell small-PT on MMU v3) for `bar1_identity`.
pub const fn bar1_usable_and_pt_bytes(
    bar1_size: u64,
    fb_length: u64,
    v3: bool,
) -> Option<(u64, u64)> {
    let Some((len, n_pd0)) = bar1_identity_extent(bar1_size, fb_length) else {
        return None;
    };
    let doorbell_bytes = if v3 { BAR1_DOORBELL_SLOT } else { 0 };
    let Some(usable) = len.checked_sub(doorbell_bytes) else {
        return None;
    };
    if usable == 0 {
        return None;
    }
    let pt_pages = (if v3 { 4u64 } else { 2u64 }) + (n_pd0 as u64);
    Some((usable, pt_pages << 12))
}

/// VRAM-resident GR0 global context buffers: `(buffer_id, fifo_engine_id)` matching 580.178.04
/// `NV0080_CTRL_FIFO_GET_ENGINE_CONTEXT_PROPERTIES_ENGINE_ID_GRAPHICS_*` (`ctrl0080fifo.h:138-145`)
/// allocated by `kgraphicsAllocGrGlobalCtxBuffers_TU102` (`kgraphics_tu102.c:150-180`) and
/// `kgraphicsAllocGrGlobalCtxBuffers_GM200` (`kgraphics_gm200.c:71-95, 156-313`). FECS event buffer
/// (`0x17`) lives in system memory (`kernel_graphics.c:181`) and is excluded here.
pub const GR_GLOBAL_VRAM_SLOTS: [(usize, usize); 6] = [
    (3, 0x11),  // BUNDLE_CB
    (4, 0x12),  // PAGEPOOL_GLOBAL
    (5, 0x13),  // ATTRIBUTE_CB
    (6, 0x14),  // RTV_CB_GLOBAL
    (10, 0x18), // PRIV_ACCESS_MAP
    (11, 0x18), // UNRESTRICTED_PRIV_ACCESS_MAP
];

const fn checked_align_up(v: u64, a: u64) -> Option<u64> {
    match v.checked_add(a - 1) {
        Some(s) => Some(s & !(a - 1)),
        None => None,
    }
}

const fn checked_page_align(raw: u64) -> Option<u64> {
    let clamped = if raw < GSP_PAGE { GSP_PAGE } else { raw };
    clamped.checked_next_power_of_two()
}

const fn gr_global_slot_geom(gr_size: &[u32], gr_align: &[u32], eng: usize) -> (u64, u64) {
    if eng >= gr_size.len() || eng >= gr_align.len() || gr_size[eng] == 0 {
        return (0, 0);
    }
    let sz = align_up(gr_size[eng] as u64, GSP_PAGE);
    let Some(eff_align) = checked_page_align(gr_align[eng] as u64) else {
        return (0, 0);
    };
    (sz, eff_align)
}

/// Computes the monotonic byte span `end - base` required to place every non-zero buffer in `order`
/// (from [`gr_global_alloc_order`]) at its aligned address starting at `base`, including both any
/// initial alignment padding from `base` and all inter-buffer alignment padding.
///
/// Because `Ga10xMem::alloc` uses first-fit from `int_floor`, any pool whose free prefix
/// `[int_floor, int_top - bar1_pt_bytes)` is at least `gr_global_order_span(order, int_floor)` is
/// guaranteed to place every GR0 global buffer without `ENOMEM`.
pub const fn gr_global_order_span(order: [(usize, u64, u64); 6], base: u64) -> Option<u64> {
    let mut cursor = base;
    let mut i = 0;
    while i < order.len() {
        let (_, sz, eff_align) = order[i];
        if sz != 0 {
            let Some(pow2_align) = checked_page_align(eff_align) else {
                return None;
            };
            let Some(aligned_sz) = checked_align_up(sz, GSP_PAGE) else {
                return None;
            };
            let Some(start) = checked_align_up(cursor, pow2_align) else {
                return None;
            };
            let Some(end) = start.checked_add(aligned_sz) else {
                return None;
            };
            cursor = end;
        }
        i += 1;
    }
    Some(cursor - base)
}

/// Computes `(aligned_span_bytes, max_eff_align)` for the 6 VRAM-resident GR0 global buffers
/// queried from `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO` (`0x20800a32`),
/// simulated in the exact [`gr_global_alloc_order`] sequence from a `max_eff_align`-aligned base.
///
/// Each non-zero buffer's size is rounded up to 4 KiB and its alignment is normalized the same way
/// `Ga10xMem::alloc` rounds (`align.max(4 KiB).next_power_of_two()`). Inter-buffer alignment
/// padding (for example, two 4 KiB globals that each require 32 MiB alignment) is included in
/// `aligned_span_bytes`. Zero-sized buffers are skipped so unused slots cannot inflate alignment.
pub const fn gr_global_vram_footprint(gr_size: &[u32], gr_align: &[u32]) -> (u64, u64) {
    let order = gr_global_alloc_order(gr_size, gr_align);
    let max_align = if order[0].1 != 0 { order[0].2 } else { 0 };
    let span = match gr_global_order_span(order, 0) {
        Some(s) => s,
        None => u64::MAX,
    };
    (span, max_align)
}

/// Returns the 6 VRAM-resident GR0 global buffers `(buffer_id, aligned_size, eff_align)` sorted by
/// descending `(eff_align, aligned_size)` so large-alignment buffers (such as GB205's 50 MiB
/// Attribute CB) allocate first at `int_floor + 0` with zero alignment padding waste.
pub const fn gr_global_alloc_order(gr_size: &[u32], gr_align: &[u32]) -> [(usize, u64, u64); 6] {
    let mut out = [(0usize, 0u64, 0u64); 6];
    let mut i = 0;
    while i < GR_GLOBAL_VRAM_SLOTS.len() {
        let (id, eng) = GR_GLOBAL_VRAM_SLOTS[i];
        let (sz, eff_align) = gr_global_slot_geom(gr_size, gr_align, eng);
        out[i] = (id, sz, eff_align);
        i += 1;
    }
    // Insertion sort descending by (eff_align, sz).
    let mut j = 1;
    while j < out.len() {
        let key = out[j];
        let mut k = j;
        while k > 0 {
            let prev = out[k - 1];
            if prev.2 < key.2 || (prev.2 == key.2 && prev.1 < key.1) {
                out[k] = prev;
                k -= 1;
            } else {
                break;
            }
        }
        out[k] = key;
        j += 1;
    }
    out
}

/// Inputs to [`plan_internal_vram_split`] gathered from `GET_GSP_STATIC_INFO`, PCI BAR1 geometry,
/// and `0x20800a32`/`0x20800a2a`/`0x20800a48` before initializing `Ga10xMem`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InternalVramSpec {
    pub heap_base: u64,
    pub heap_limit: u64,
    pub bar1_usable: u64,
    /// Effective downward VRAM limit in MiB (`vram_limit_mb` / `vram_limit_mb_map`; `0` = uncapped).
    /// Evaluated against bottom-of-BAR1 placement guards (falling back to top-of-heap when the
    /// capped client range cannot satisfy them) and applied to the returned `client_last`, while
    /// the internal pool remains sized from the physical heap.
    pub vram_limit_mb: u32,
    /// Alignment-padded GR0 global VRAM span from [`gr_global_vram_footprint`] in exact
    /// [`gr_global_alloc_order`] sequence from a `gr_global_max_align`-aligned base.
    pub gr_global_bytes: u64,
    pub gr_global_max_align: u64,
    pub gr_ctx_bytes: u64,
    pub bar1_pt_bytes: u64,
    pub has_display: bool,
    /// The stock CPU-RM's reserved heap for this GPU (`memmgrCalcReservedFbSpaceHal_GM107`,
    /// [`crate::gpu::fb_heap_gmc::reserved_heap`]) where it is modeled, else 0. When set, it is the headroom of a pool
    /// sized for the default number of context sets: the kernel-side area then withholds what stock withholds, and
    /// contexts past it take lent client-heap chunks (stock divergences SD-177, SD-102).
    pub stock_reserved_heap: u64,
}

/// Partition of `[heap_base, heap_limit]` into the kernel-side internal pool `[int_floor, int_top)`
/// and the user client video heap `[client_base, client_last]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InternalVramPlan {
    pub int_floor: u64,
    pub int_top: u64,
    pub client_base: u64,
    pub client_last: u64,
    pub internal_bytes: u64,
}

impl InternalVramPlan {
    /// True when `[int_floor, int_top)` lies entirely inside the 1:1 BAR1 VRAM window, allowing
    /// write-combining BAR1 page-table access (`Ga10xMem::pt_wc`).
    pub const fn pt_wc_eligible(self, bar1_usable: u64) -> bool {
        self.int_top <= bar1_usable
    }
}

/// Sizes and places the kernel-side internal VRAM pool `[int_floor, int_top)` from queried boot
/// footprints rather than a static 128–512 MiB slice:
///
/// - `req_align = gr_global_max_align.max(4 KiB).next_power_of_two()` (0 when `gr_global_bytes == 0`)
/// - `pool_align = req_align.clamp(2 MiB, 64 MiB)`
/// - `floor_pad = req_align.saturating_sub(pool_align)` (0 for alignments `<= 64 MiB`; worst-case
///   initial alignment padding from a `pool_align`-aligned `int_floor` otherwise)
/// - `fixed = align_up(gr_global_bytes, 4 KiB) + floor_pad + align_up(bar1_pt_bytes, 4 KiB)`
///   `+ (64 KiB if has_display else 0) + 64 KiB /* CE scrub + boot margin */`
/// - `headroom = (slots * gr_ctx_bytes + heap / 512).clamp(24 MiB, 256 MiB)`, `slots` = 128 with a
///   display and the whole heap behind BAR1, else 40; in that second case `stock_reserved_heap` instead, where set
///   (clamped the same way), so that the area is what the stock CPU-RM withholds. A desktop keeps the 128-slot
///   formula even then: the area also holds every client's page tables, instance blocks and USERD, which stock places
///   anywhere in the heap and which cannot use a lent client-heap chunk (SD-102), and a desktop's many graphics
///   clients fill stock's reserve with them (heuristic sizing
///   target for GR context sets and kernel VAS page tables, not a capacity guarantee or admission
///   limit: clamping to `[24 MiB, 256 MiB]` means larger context sets or denser 4 KiB page-table
///   workloads can still exhaust the pool earlier)
/// - `raw_internal = align_up(fixed + headroom, 2 MiB)`
///
/// Placement policy:
/// - On fixed small-BAR1 GPUs (`bar1_usable < align_down(heap_limit + 1, 2 MiB)`), places the pool
///   at `[align_up(heap_base, pool_align), bot_top)` when the effective (`vram_limit_mb`-clamped)
///   client range `[bot_top, eff_client_last]` still leaves `>= raw_internal` client bytes and at
///   least 128 MiB of CPU-visible BAR1 (`min(bar1_usable, eff_client_last + 1) - bot_top >= 128 MiB`)
///   for client mappings and display scanout. This unlocks `pt_wc = true` on fixed-256 MiB BAR1 GPUs
///   (intentional trade-off under `vram_limit_mb`: crossing the 128 MiB client-BAR1 threshold moves
///   the pool from top-of-heap into `[bot_floor, bot_top)`, trading that lower span for `pt_wc`).
/// - Otherwise (ReBAR GPUs where top-of-heap already satisfies `int_top <= bar1_usable`, large
///   Attribute CB / tiny BAR1 GPUs, or low `vram_limit_mb` ceilings that would violate the bottom
///   guards), places the pool at `[align_down(top - raw_internal, pool_align), top)` with
///   `client_base = heap_base` and `client_last` clamped by `vram_limit_mb`.
///
/// Returns `None` if the heap is malformed, overflows, cannot leave at least `internal_bytes`
/// of physical client VRAM, or `vram_limit_mb` clamps below `client_base`.
///
/// On the measured RTX 3090 the pool sized by context sets (126 MiB) exceeded the stock CPU-RM's reserved heap
/// (`memmgrCalcReservedFbSpaceHal_GM107`, 94.25 MiB: 39 MiB for contexts and CeUtils, page tables for the whole heap);
/// with `stock_reserved_heap` it is that heap plus what only the area holds (GR global buffers, BAR1 tables, display,
/// margin), 106 MiB, and contexts past it take lent chunks (stock divergences SD-177, SD-102).
pub const fn plan_internal_vram_split(spec: InternalVramSpec) -> Option<InternalVramPlan> {
    const MIB: u64 = 1 << 20;
    const PAGE_2M: u64 = 2 * MIB;
    const DISP_INSTMEM_BYTES: u64 = 0x1_0000;
    const SCRUB_AND_MARGIN_BYTES: u64 = 0x1_0000;
    const GR_CTX_HEADROOM_SLOTS: u64 = 40;
    const GR_CTX_DESKTOP_SLOTS: u64 = 128;
    const MIN_HEADROOM_BYTES: u64 = 24 * MIB;
    const MAX_HEADROOM_BYTES: u64 = 256 * MIB;
    const MAX_POOL_ALIGN: u64 = 64 * MIB;
    const MIN_CLIENT_BAR1_HEADROOM: u64 = 128 * MIB;

    if spec.heap_limit < spec.heap_base {
        return None;
    }
    let Some(heap_end) = spec.heap_limit.checked_add(1) else {
        return None;
    };
    let heap = heap_end - spec.heap_base;

    let req_align = if spec.gr_global_bytes == 0 || spec.gr_global_max_align == 0 {
        0
    } else {
        let Some(pow2) = checked_page_align(spec.gr_global_max_align) else {
            return None;
        };
        pow2
    };
    let pool_align = if req_align > MAX_POOL_ALIGN {
        MAX_POOL_ALIGN
    } else if req_align < PAGE_2M {
        PAGE_2M
    } else {
        req_align
    };
    let floor_pad = req_align.saturating_sub(pool_align);

    let Some(gr_global) = checked_align_up(spec.gr_global_bytes, GSP_PAGE) else {
        return None;
    };
    let Some(gr_global) = gr_global.checked_add(floor_pad) else {
        return None;
    };
    let Some(bar1_pts) = checked_align_up(spec.bar1_pt_bytes, GSP_PAGE) else {
        return None;
    };
    let disp = if spec.has_display {
        DISP_INSTMEM_BYTES
    } else {
        0
    };
    let Some(fixed) = gr_global.checked_add(bar1_pts) else {
        return None;
    };
    let Some(fixed) = fixed.checked_add(disp) else {
        return None;
    };
    let Some(fixed) = fixed.checked_add(SCRUB_AND_MARGIN_BYTES) else {
        return None;
    };

    // A desktop's parallel shader workers hold 3 contexts each; a small BAR1 has no room for the larger pool. A desktop
    // keeps it even with a model of stock's reserved heap: lent client-heap chunks take only context buffers (SD-102),
    // and its graphics clients' page tables, instance blocks and USERD alone outgrow stock's reserve (48 `vkcube` on an
    // 8 GiB AD107 laptop: the 102 MiB reserve filled, page-table pages were refused and the compositor faulted).
    let ctx_slots = if spec.has_display && spec.bar1_usable >= align_down(heap_end, PAGE_2M) {
        GR_CTX_DESKTOP_SLOTS
    } else {
        GR_CTX_HEADROOM_SLOTS
    };
    let raw_headroom = if ctx_slots == GR_CTX_HEADROOM_SLOTS && spec.stock_reserved_heap != 0 {
        spec.stock_reserved_heap
    } else {
        spec.gr_ctx_bytes
            .saturating_mul(ctx_slots)
            .saturating_add(heap / 512)
    };
    let headroom = if raw_headroom < MIN_HEADROOM_BYTES {
        MIN_HEADROOM_BYTES
    } else if raw_headroom > MAX_HEADROOM_BYTES {
        MAX_HEADROOM_BYTES
    } else {
        raw_headroom
    };

    let Some(sum) = fixed.checked_add(headroom) else {
        return None;
    };
    let Some(raw_internal) = checked_align_up(sum, PAGE_2M) else {
        return None;
    };

    let top = align_down(heap_end, PAGE_2M);

    // Fixed small-BAR1 GPUs: place the internal pool at the bottom of the BAR1-visible heap when
    // it fits inside BAR1 and the effective (vram_limit_mb-clamped) client range still leaves
    // >= 128 MiB of CPU-visible BAR1 and >= raw_internal client bytes.
    if spec.bar1_usable < top {
        // Never include physical address 0 in the internal pool (`0` is the absent sentinel in
        // `ga10x_mem`/`ga10x_objects`); align up from at least 1 so `bot_floor >= pool_align > 0`.
        let min_bot_floor = if spec.heap_base == 0 {
            1
        } else {
            spec.heap_base
        };
        if let Some(bot_floor) = checked_align_up(min_bot_floor, pool_align) {
            if let Some(bot_top) = bot_floor.checked_add(raw_internal) {
                if let Some(eff_client_last) = crate::mmu::vram::clamp_client_heap_last(
                    bot_top,
                    spec.heap_limit,
                    spec.vram_limit_mb,
                ) {
                    if let Some(eff_client_end) = eff_client_last.checked_add(1) {
                        let eff_bar1_usable = if spec.bar1_usable < eff_client_end {
                            spec.bar1_usable
                        } else {
                            eff_client_end
                        };
                        if bot_top <= eff_bar1_usable
                            && eff_bar1_usable - bot_top >= MIN_CLIENT_BAR1_HEADROOM
                            && heap >= raw_internal.saturating_mul(2)
                            && eff_client_end - bot_top >= raw_internal
                        {
                            return Some(InternalVramPlan {
                                int_floor: bot_floor,
                                int_top: bot_top,
                                client_base: bot_top,
                                client_last: eff_client_last,
                                internal_bytes: raw_internal,
                            });
                        }
                    }
                }
            }
        }
    }

    // Top-of-heap placement (ReBAR GPUs already satisfy int_top <= bar1_usable, and small-BAR1 or
    // vram_limit_mb-capped GPUs that do not meet the bottom-placement guards fall back cleanly here).
    let Some(unaligned_floor) = top.checked_sub(raw_internal) else {
        return None;
    };
    let int_floor = align_down(unaligned_floor, pool_align);
    if int_floor <= spec.heap_base {
        return None;
    }
    let internal_bytes = top - int_floor;
    let client_bytes = int_floor - spec.heap_base;
    if internal_bytes == 0
        || client_bytes < internal_bytes
        || heap < internal_bytes.saturating_mul(2)
    {
        return None;
    }
    let Some(client_last) =
        crate::mmu::vram::clamp_client_heap_last(spec.heap_base, int_floor - 1, spec.vram_limit_mb)
    else {
        return None;
    };
    Some(InternalVramPlan {
        int_floor,
        int_top: top,
        client_base: spec.heap_base,
        client_last,
        internal_bytes,
    })
}

const fn bar1_probe_page_fits(
    va: u64,
    client_base: u64,
    client_last: u64,
    mapped_len: u64,
) -> bool {
    if (va & 0xfff) != 0 || va < client_base {
        return false;
    }
    match va.checked_add(0x1000) {
        Some(end) => end <= mapped_len && end - 1 <= client_last,
        None => false,
    }
}

/// Chooses the 4 KiB page for the BAR1/BAR0 loopback check inside `[client_base, client_last]`
/// and `[0, mapped_len)`. Keeps the second client page (`client_base + 4 KiB`) when it fits;
/// otherwise falls back to the first page (`client_base`) when it is 4 KiB-aligned and wholly
/// inside both the client range and BAR1.
pub const fn bar1_probe_va(client_base: u64, client_last: u64, mapped_len: u64) -> Option<u64> {
    if let Some(second) = client_base.checked_add(0x1000)
        && bar1_probe_page_fits(second, client_base, client_last, mapped_len)
    {
        return Some(second);
    }
    if bar1_probe_page_fits(client_base, client_base, client_last, mapped_len) {
        Some(client_base)
    } else {
        None
    }
}

/// Hybrid static-low + dynamic-high BAR1 layout for non-ReBAR MMU v2 GSP-RM GPUs
/// (matching stock 580.178.04 `kbusIsStaticBar1Supported_TU102` + `kbusInitBar1_GM107`
/// `bBar1Force64KBMapping` when PCI BAR1 cannot cover the full client VRAM heap).
///
/// - `[0, static_end)` remains permanently 1:1 identity-mapped in 2 MiB `PD0` entries for
///   GSP-RM reserved low VRAM, `Ga10xMem`'s internal `pt_wc` pool `[int_floor, int_top)`,
///   boot `bar1_check`, and static-BAR1 modeset allocations (such as display head LUTs).
/// - `[static_end, dynamic_va_start)` is empty, or [`BAR1_PT_WINDOW`] over the top of an internal
///   pool that lies above BAR1, so its page tables are CPU-writable there (`pt_wc`).
/// - `[dynamic_va_start, dynamic_va_end)` is managed by `DynamicBar1Hw`, remapping arbitrary
///   physical VRAM addresses across the full VRAM heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspDynamicBar1Plan {
    pub static_end: u64,
    pub dynamic_va_start: u64,
    pub dynamic_va_end: u64,
    pub force_64k: bool,
}

/// BAR1 space for page tables when the internal pool is not in the 1:1 prefix: 4096 tables.
pub const BAR1_PT_WINDOW: u64 = 16 << 20;

/// Plans a hybrid static-low + dynamic-high BAR1 layout for a GSP-RM GPU when its PCI BAR1
/// aperture is smaller than usable client VRAM (`bar1_usable < client_last + 1`).
///
/// Returns `None` on:
/// - static-only GPUs (`static_only == true`): zero-FB integrated GPUs whose page tables live in
///   system memory, or `SysmembarFlush::GspControl` GPUs (GH100 / GB100 / GB102) whose `Ga10xMem`
///   dynamic BAR1 adapter cannot issue GSP-control sysmembar flushes,
/// - ReBAR GPUs whose PCI BAR1 already covers `[0, client_last]` 1:1 (AD102 32 GiB, GA100 64 GiB),
/// - degenerate layouts that cannot leave at least 16 MiB of dynamic BAR1 VA above `static_end`,
/// - hybrid layouts whose static prefix contains no probeable client 4 KiB page
///   (`bar1_plan_has_static_client_probe`) when BAR1 still reaches the client heap. When the
///   aperture stops below the client heap (`client_base >= bar1_usable`, e.g. a 64 MiB BAR1
///   with a 74.375 MiB GSP-RM heap base), there is no static client page at all: the plan is
///   accepted with `static_end` holding only the minimum static prefix (2 MiB) below the
///   dynamic VA range, and boot verification moves to the dynamic BAR1 round-trip check
///   (`Ga10xMem::bar1_dyn_check`) after the root switch.
pub const fn plan_gsp_dynamic_bar1(
    bar1_usable: u64,
    int_top: u64,
    client_base: u64,
    client_last: u64,
    static_only: bool,
) -> Option<GspDynamicBar1Plan> {
    use crate::mmu::bar1_dynamic::{
        force_64k_for_aperture, BAR1_MAILBOX_RESERVED, BAR1_PAGE_2M, BAR1_TOP_GUARD,
        BAR1_VA_GRANULE,
    };

    const STATIC_CLIENT_PREFIX: u64 = 8 << 20;
    const MIN_DYNAMIC_WITH_PREFIX: u64 = 64 << 20;
    const MIN_DYNAMIC_BYTES: u64 = 16 << 20;

    if static_only || client_last < client_base {
        return None;
    }
    let Some(client_end) = client_last.checked_add(1) else {
        return None;
    };
    // Stock `kbusIsStaticBar1Supported_TU102`: ReBAR GPUs whose BAR1 covers all usable VRAM
    // stay on static 1:1 BAR1.
    if bar1_usable >= client_end {
        return None;
    }
    let dynamic_va_end = align_down(bar1_usable.saturating_sub(BAR1_TOP_GUARD), BAR1_VA_GRANULE);
    // Preserve `[0, int_top)` when the internal pool is bottom-placed inside BAR1 so `pt_wc`
    // stays permanently 1:1 mapped, and keep at least one 2 MiB slot covering `client_base`
    // for `bar1_check()` and `dynamic_va_start >= BAR1_MAILBOX_RESERVED`.
    let pt_end = if int_top <= bar1_usable { int_top } else { 0 };
    let client_min_end = if client_base < bar1_usable {
        match client_base.checked_add(0x2000) {
            Some(v) => v,
            None => return None,
        }
    } else {
        0
    };
    let min_raw = if pt_end > client_min_end {
        pt_end
    } else {
        client_min_end
    };
    let Some(min_aligned) = checked_align_up(min_raw, BAR1_PAGE_2M) else {
        return None;
    };
    let min_static = if min_aligned < BAR1_PAGE_2M {
        BAR1_PAGE_2M
    } else {
        min_aligned
    };
    // Keep an 8 MiB permanent static 1:1 client prefix (for display head LUTs, `bar1_check`,
    // and small static-BAR1 objects) whenever >= 64 MiB of dynamic VA remains above it.
    let static_end = if client_base < bar1_usable {
        if let Some(pref_end) = client_base.checked_add(STATIC_CLIENT_PREFIX)
            && let Some(pref_raw) = checked_align_up(pref_end, BAR1_PAGE_2M)
        {
            let pref = if pref_raw > min_static {
                pref_raw
            } else {
                min_static
            };
            if pref <= dynamic_va_end && dynamic_va_end - pref >= MIN_DYNAMIC_WITH_PREFIX {
                pref
            } else {
                min_static
            }
        } else {
            min_static
        }
    } else {
        min_static
    };
    if static_end < BAR1_MAILBOX_RESERVED
        || static_end >= dynamic_va_end
        || dynamic_va_end - static_end < MIN_DYNAMIC_BYTES
    {
        return None;
    }
    if client_base < bar1_usable
        && !bar1_plan_has_static_client_probe(bar1_usable, static_end, client_base, client_last)
    {
        return None;
    }
    let pt_window = if int_top > bar1_usable
        && dynamic_va_end - static_end >= MIN_DYNAMIC_WITH_PREFIX + BAR1_PT_WINDOW
    {
        BAR1_PT_WINDOW
    } else {
        0
    };
    Some(GspDynamicBar1Plan {
        static_end,
        dynamic_va_start: static_end + pt_window,
        dynamic_va_end,
        force_64k: force_64k_for_aperture(bar1_usable),
    })
}

/// Whether a hybrid dynamic BAR1 plan has a client 4 KiB page inside its permanent static 1:1
/// prefix, so `bar1_identity` can verify the root switch with the static BAR1 round-trip probe
/// (`bar1_check`). False on the small-BAR1 geometry (`client_base >= bar1_usable`, e.g. a 64 MiB
/// BAR1 below a 74.375 MiB GSP-RM heap base): the client heap lies wholly above the static
/// prefix, so the plan is verified through the dynamic BAR1 round-trip check instead.
pub const fn bar1_plan_has_static_client_probe(
    bar1_usable: u64,
    static_end: u64,
    client_base: u64,
    client_last: u64,
) -> bool {
    client_base < bar1_usable && bar1_probe_va(client_base, client_last, static_end).is_some()
}

/// Chooses a 64 KiB-aligned VRAM physical page inside `[client_base, client_last]` above
/// `static_end` to verify GSP-RM dynamic BAR1 translation at boot, preferring an address at or
/// above `bar1_usable` (crossing the static aperture boundary, e.g. `0x1000_0000` on 256 MiB
/// TU106) when it fits in client VRAM.
pub const fn bar1_dyn_probe_phys(
    client_base: u64,
    client_last: u64,
    static_end: u64,
    bar1_usable: u64,
) -> Option<u64> {
    const GRAN: u64 = crate::mmu::bar1_dynamic::BAR1_VA_GRANULE;
    let Some(client_end) = client_last.checked_add(1) else {
        return None;
    };
    let floor = if client_base > static_end {
        client_base
    } else {
        static_end
    };
    let high_start = if bar1_usable > floor {
        bar1_usable
    } else {
        floor
    };
    if let Some(high) = checked_align_up(high_start, GRAN)
        && let Some(end) = high.checked_add(GRAN)
        && end <= client_end
    {
        return Some(high);
    }
    if let Some(low) = checked_align_up(floor, GRAN)
        && let Some(end) = low.checked_add(GRAN)
        && end <= client_end
    {
        return Some(low);
    }
    None
}

/// Chooses a 4 KiB-aligned VRAM address inside the restored upper static BAR1 range
/// `[max(client_base, static_end), min(client_last + 1, vram))` to roundtrip-verify
/// static 1:1 restoration after a dynamic BAR1 boot fallback.
pub const fn bar1_static_fallback_probe_va(
    client_base: u64,
    client_last: u64,
    static_end: u64,
    vram: u64,
) -> Option<u64> {
    let Some(client_end) = client_last.checked_add(1) else {
        return None;
    };
    let floor = if client_base > static_end {
        client_base
    } else {
        static_end
    };
    let limit = if client_end < vram { client_end } else { vram };
    if let Some(va) = checked_align_up(floor, 0x1000)
        && let Some(end) = va.checked_add(0x1000)
        && end <= limit
    {
        Some(va)
    } else {
        None
    }
}

/// One piece of a writable user VRAM mapping split across a hybrid BAR1 GPU's
/// permanently 1:1 static prefix `[0, static_end)` and its dynamic BAR1 arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HybridBar1Piece {
    Static { base: u64, len: u64 },
    Dynamic { phys: u64, len: u64 },
}

/// Splits a contiguous VRAM span `(phys, len)` at `static_end` so writable user mappings
/// reuse the static 1:1 prefix `[0, static_end)` and only consume dynamic BAR1 VA for
/// bytes at or above `static_end`.
pub const fn split_hybrid_bar1_segment(
    phys: u64,
    len: u64,
    static_end: u64,
) -> ([Option<HybridBar1Piece>; 2], usize) {
    if len == 0 {
        return ([None, None], 0);
    }
    if static_end == 0 || phys >= static_end {
        return ([Some(HybridBar1Piece::Dynamic { phys, len }), None], 1);
    }
    if let Some(end) = phys.checked_add(len)
        && end <= static_end
    {
        return ([Some(HybridBar1Piece::Static { base: phys, len }), None], 1);
    }
    let static_len = static_end - phys;
    let dyn_len = len - static_len;
    (
        [
            Some(HybridBar1Piece::Static {
                base: phys,
                len: static_len,
            }),
            Some(HybridBar1Piece::Dynamic {
                phys: static_end,
                len: dyn_len,
            }),
        ],
        2,
    )
}

/// Reassembles ordered BAR1 `(base, last)` inclusive extents by interleaving static-prefix
/// pieces with dynamic BAR1 chunks (`(base, last)` inclusive) returned by `DynamicBar1Hw::map`.
/// Returns `false` if `dyn_chunks` do not match the exact dynamic byte length or if `emit` fails.
pub fn merge_hybrid_bar1_extents(
    pieces: &[HybridBar1Piece],
    dyn_chunks: &[(u64, u64)],
    mut emit: impl FnMut(u64, u64) -> bool,
) -> bool {
    let mut chunk_idx = 0usize;
    let mut chunk_off = 0u64;
    for &piece in pieces {
        match piece {
            HybridBar1Piece::Static { base, len } => {
                let Some(last) = len.checked_sub(1).and_then(|d| base.checked_add(d)) else {
                    return false;
                };
                if !emit(base, last) {
                    return false;
                }
            }
            HybridBar1Piece::Dynamic { mut len, .. } => {
                while len > 0 {
                    let Some(&(c_base, c_last)) = dyn_chunks.get(chunk_idx) else {
                        return false;
                    };
                    if c_last < c_base {
                        return false;
                    }
                    let Some(c_total) = (c_last - c_base).checked_add(1) else {
                        return false;
                    };
                    if chunk_off >= c_total {
                        return false;
                    }
                    let avail = c_total - chunk_off;
                    let take = if len < avail { len } else { avail };
                    let seg_base = c_base + chunk_off;
                    let seg_last = seg_base + (take - 1);
                    if !emit(seg_base, seg_last) {
                        return false;
                    }
                    len -= take;
                    chunk_off += take;
                    if chunk_off == c_total {
                        chunk_idx += 1;
                        chunk_off = 0;
                    }
                }
            }
        }
    }
    chunk_idx == dyn_chunks.len() && chunk_off == 0
}

/// VF BAR1 bind and PRI MMU fault registers (`tu102/dev_vm.h`, base `0xb8_0000`).
const VF_BAR1_BLOCK: u32 = 0xb8_0f40;
const VF_BIND_STATUS: u32 = 0xb8_0f50;
const VF_MMU_FAULT_ADDR_LO: u32 = 0xb8_3080;
const VF_MMU_FAULT_ADDR_HI: u32 = 0xb8_3084;
const VF_MMU_FAULT_INST_LO: u32 = 0xb8_3088;
const VF_MMU_FAULT_INST_HI: u32 = 0xb8_308c;
const VF_MMU_FAULT_INFO: u32 = 0xb8_3090;
const VF_MMU_FAULT_STATUS: u32 = 0xb8_3094;
pub const VF_MMU_INVALIDATE: u32 = 0xb8_30b0;

#[derive(Clone, Copy)]
pub enum VfTlbInvalidate {
    /// Every PDB; `true` adds [`Self::MEMBAR_WAR`].
    AllPdbs(bool),
    /// One VRAM PDB; `true` adds [`Self::MEMBAR_WAR`].
    VideoPdb(u64, bool),
    /// One sysmem PDB (zero-FB families); `true` adds [`Self::MEMBAR_WAR`].
    SysmemPdb(u64, bool),
    TuringBar1(u64),
    AmpereBar1(u64),
}

impl VfTlbInvalidate {
    /// `SYS_MEMBAR_TRUE` (bit 6) and `ACK_GLOBALLY` (bits 8:7 = 1). Stock adds them to every non-BAR2 PTE
    /// downgrade (`kgmmuInvalidateTlb_GM107` -> `kgmmuSetTlbInvalidateMembarWarParameters_TU102`), so engine
    /// writes already translated through a dropped entry land before the pages are freed. 620.73.04 does it on
    /// every GPU driven here (`g_kern_gmmu_nvoc.c:513-521`), 580.178.04 on Turing only (`:577-585`).
    /// We set them after most upgrades too: stock divergence SD-24.
    pub const MEMBAR_WAR: u32 = (1 << 6) | (1 << 7);

    /// BAR1 invalidates select the VRAM PDB and HUBTLB. Turing additionally sets
    /// SYSMEMBAR and global ACK for downgrades. On Ampere and later the barrier callback is a no-op in
    /// 580.178.04; 620.73.04 sets both bits for BAR1 downgrades there too (`kern_gmmu_gm107.c:231-236`),
    /// which is not done here (stock divergence SD-24).
    /// The normal BAR1 VAS selects NON_LINK_TLBS via gvaspaceInvalidateTlb_IMPL.
    /// (580.178.04: _nv040843rm, _nv040942rm, _nv040948rm/_nv040944rm, _nv040664rm).
    pub fn issue<E>(
        self,
        wait: impl Fn() -> core::result::Result<(), E>,
        mut write: impl FnMut(u32, u32),
    ) -> core::result::Result<(), E> {
        const PDB: u32 = 0xb8_30a0;
        const UPPER_PDB: u32 = 0xb8_30a4;
        const PDB_APERTURE_SYS_MEM: u32 = 1 << 1;
        const TRIGGER_ALL_VA: u32 = 0x8000_0001;
        const ALL_PDBS: u32 = 1 << 1;
        const HUBTLB_ONLY: u32 = 1 << 2;
        const NON_LINK_TLBS: u32 = 2 << 15;

        let (pdb, aperture_bit, command) = match self {
            Self::AllPdbs(war) => (None, 0, TRIGGER_ALL_VA | ALL_PDBS | Self::war(war)),
            Self::VideoPdb(pdb, war) => (Some(pdb), 0, TRIGGER_ALL_VA | Self::war(war)),
            Self::SysmemPdb(pdb, war) => (
                Some(pdb),
                PDB_APERTURE_SYS_MEM,
                TRIGGER_ALL_VA | Self::war(war),
            ),
            Self::TuringBar1(pdb) => (Some(pdb), 0, crate::mmu::bar1_setup::INVALIDATE_ENTRIES),
            Self::AmpereBar1(pdb) => (Some(pdb), 0, TRIGGER_ALL_VA | HUBTLB_ONLY | NON_LINK_TLBS),
        };
        wait()?;
        if let Some(pdb) = pdb {
            // ADDR starts at bit 4; APERTURE (bit 1) is 0 for VID_MEM and 1 for SYS_MEM (`dev_vm.h:121-124`).
            write(PDB, (((pdb >> 12) as u32) << 4) | aperture_bit);
            write(UPPER_PDB, ((pdb >> 40) as u32) & 0xf_ffff);
        }
        write(VF_MMU_INVALIDATE, command);
        wait()
    }

    const fn war(on: bool) -> u32 {
        if on {
            Self::MEMBAR_WAR
        } else {
            0
        }
    }
}

/// GB20x PF: sysmembar, dirty writeback, then invalidate clean sysmem lines.
/// The request read starts each operation. Stock memdescFlushGpuCaches ignores
/// operation status, including a timeout, but attachment loss ends MMIO.
pub fn gb20x_evict_sysmem(
    mut read: impl FnMut(u32) -> Option<u32>,
    mut expired: impl FnMut() -> bool,
) -> bool {
    let mut completed = true;
    let mut read = |reg| read(reg).filter(|&value| value != u32::MAX);
    for request in [XAL_UFLUSH_FB_FLUSH, 0x10_f810, 0xb8_0f10] {
        let Some(start) = read(request) else {
            return false;
        };
        let mut last = false;
        loop {
            let Some(done) = read(request + 4) else {
                return false;
            };
            if xal_uflush_completed(start, done) {
                break;
            }
            if last {
                completed = false;
                break;
            }
            last = expired();
            core::hint::spin_loop();
        }
    }
    completed
}

/// The L2 operations of `kmemsysCacheOp_GM200` for a GPU-cacheable system-memory free (`FB_CACHE_EVICT`),
/// which stock runs on Turing, Ampere and Ada after `kbusSendSysmembar` (the caller's FB flush):
/// `NV_UFLUSH_L2_FLUSH_DIRTY` (0x70010), then `NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE` (VF 0xf00,
/// `kmemsysWriteL2SysmemInvalidateReg_TU102`). Each is written `PENDING_BUSY` and polled until `PENDING`
/// and `OUTSTANDING` (bits 1:0) clear (`kmemsysDoCacheOp_GM107`). Both share the one `GPU_TIMEOUT_DEFAULT`
/// that `kmemsysCacheOp_GM200` sets before the first, and a register is given up only on a busy read after
/// the timeout was seen expired, so the second still gets a read after its write when the first used the
/// budget up. A timed-out register does not stop the sequence: stock's `kmemsysDoCacheOp_GM107` logs it and
/// returns `NV_ERR_TIMEOUT`, and `kmemsysCacheOp_GM200` still writes the sysmem invalidate after a timed-out
/// dirty flush (`kern_mem_sys_gm107.c:117-128`, `kern_mem_sys_gm200.c:91-110`, 620.85.02). A read of all ones
/// (GPU lost) ends it. Returns the first register that did not complete.
pub fn pre_hopper_evict_sysmem(
    mut read: impl FnMut(u32) -> u32,
    mut write: impl FnMut(u32, u32),
    mut expired: impl FnMut() -> bool,
) -> Option<u32> {
    const L2_FLUSH_DIRTY: u32 = 0x7_0010;
    const VF_L2_SYSMEM_INVALIDATE: u32 = 0xb8_0f00;
    const PENDING_OR_OUTSTANDING: u32 = 0b11;
    let mut stuck = None;
    for reg in [L2_FLUSH_DIRTY, VF_L2_SYSMEM_INVALIDATE] {
        write(reg, 1);
        let mut timed_out = false;
        loop {
            match read(reg) {
                u32::MAX => return stuck.or(Some(reg)),
                v if v & PENDING_OR_OUTSTANDING == 0 => break,
                _ if timed_out => {
                    stuck = stuck.or(Some(reg));
                    break;
                }
                _ => {
                    timed_out = expired();
                    core::hint::spin_loop();
                }
            }
        }
    }
    stuck
}

/// `NV_UFLUSH_FB_FLUSH`: writing 1 starts an FB flush, which is busy while bits 1:0 are set.
pub const UFLUSH_FB_FLUSH: u32 = 0x7_0000;
const FB_FLUSH_BUSY: u32 = 0b11;
const FB_FLUSH_FAST_READS: u32 = 1000;
/// Stock polls the `NV_UFLUSH_*` busy bits until `GPU_TIMEOUT_DEFAULT` (seconds), not for a read count
/// (`kmemsysDoCacheOp_GM107`).
const FB_FLUSH_TIMEOUT_US: u64 = 100_000;

/// Waits for an FB flush started by writing 1 to [`UFLUSH_FB_FLUSH`]: [`FB_FLUSH_FAST_READS`] reads without the
/// clock, then up to [`FB_FLUSH_TIMEOUT_US`] with `pause` between reads. The second loop is the kernel's
/// `poll_busy`, taken here so host tests can drive the clock. Returns `Ok(())` once idle, `Err(EIO)` if
/// `NV_UFLUSH_FB_FLUSH` returns a PRI error word (`0xbad0_0000..=0xbadf_ffff`), or `Err(ETIMEDOUT)` if
/// the flush stays busy past the deadline, or at once when the register reads all ones: the GPU is off the bus,
/// where stock's poll stops too (`kern_mem_sys_gm107.c:130-137`, 620.85.02).
pub fn fb_flush_wait(
    mut read: impl FnMut() -> u32,
    mut now_ns: impl FnMut() -> u64,
    mut pause: impl FnMut(),
) -> Bar1Result {
    // The wait's result once a read settles it, `None` while busy.
    let mut settled = || match read() {
        v if super::bar0_poll::is_bus_loss_word(v) => Some(Err(ETIMEDOUT)),
        v if super::bar0_poll::is_pri_error_word(v) => Some(Err(EIO)),
        v if v & FB_FLUSH_BUSY == 0 => Some(Ok(())),
        _ => None,
    };
    for _ in 0..FB_FLUSH_FAST_READS {
        if let Some(done) = settled() {
            return done;
        }
    }
    let end = now_ns() + FB_FLUSH_TIMEOUT_US * 1000;
    loop {
        if let Some(done) = settled() {
            return done;
        }
        if now_ns() > end {
            return settled().unwrap_or(Err(ETIMEDOUT));
        }
        pause();
    }
}

/// Hopper+ `NV_XAL_EP_ZB_UFLUSH_FB_FLUSH` (`XAL_BASE 0x10f000 + 0x800`) and
/// `NV_XAL_EP_ZB_UFLUSH_FB_FLUSH_COMPLETED` (`0x10f000 + 0x804`), derived from stock 580.178.04
/// `kbusSendSysmembarSingleWithXalUflush_GH100` (`kern_bus_gh100.c:3100-3160`,
/// `dev_nv_xal_ep_zb.h:36-44`, `dev_nv_xal_zb_addendum.h:29`).
pub const XAL_UFLUSH_FB_FLUSH: u32 = 0x10_f800;
pub const XAL_UFLUSH_FB_FLUSH_COMPLETED: u32 = 0x10_f804;
pub const XAL_UFLUSH_TOKEN_MASK: u32 = 0x7fff_ffff;
pub const XAL_UFLUSH_STATUS_BUSY: u32 = 1 << 31;
pub const XAL_UFLUSH_MAX_OUTSTANDING: u32 = 140;
/// `NV2080_CTRL_CMD_INTERNAL_BUS_FLUSH_WITH_SYSMEMBAR` (0-byte payload), sent by stock 580.178.04
/// `kbusSendSysmembarSingle_KERNEL` (`kern_bus.c:433-447`) on GH100, GB100, and GB102.
pub const CMD_INTERNAL_BUS_FLUSH_WITH_SYSMEMBAR: u32 = 0x2080_0a70;

/// Per-chip sysmembar flush mechanism matching stock 580.178.04 `kbusSendSysmembarSingle`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysmembarFlush {
    /// Turing, Ampere, Ada (`NV_UFLUSH_FB_FLUSH` `0x70000`).
    LegacyUflush = 0,
    /// GB10B, GB10C, GB110, GB112, GB20x, GB20B, GB20C, Rubin (`0x10f800`/`0x10f804`).
    XalUflush = 1,
    /// GH100, GB100, GB102 (`kbusSendSysmembarSingle_KERNEL` -> GSP control `0x2080_0a70`).
    GspControl = 2,
}

impl SysmembarFlush {
    /// Selects the stock 580.178.04 `kbusSendSysmembarSingle` transport for `boot`.
    pub const fn for_boot(boot: crate::gpu::chip_arch::BootId) -> Self {
        use crate::gpu::chip_arch::ArchFamily;
        match (boot.arch_family(), boot.implementation) {
            // GH100 (0x18:0), GB100 (0x1a:0), GB102 (0x1a:2): kbusSendSysmembarSingle_KERNEL.
            (Some(ArchFamily::Hopper), 0x0) | (Some(ArchFamily::Blackwell1), 0x0 | 0x2) => {
                Self::GspControl
            }
            // GB10B/GB10C/GB110/GB112, GB20x/GB20B/GB20C, Rubin: direct XAL UFLUSH 0x10f800/0x10f804.
            (
                Some(
                    ArchFamily::Hopper
                    | ArchFamily::Blackwell1
                    | ArchFamily::Blackwell2
                    | ArchFamily::Rubin,
                ),
                _,
            ) => Self::XalUflush,
            _ => Self::LegacyUflush,
        }
    }
}

/// Returns `true` when `completed_raw` (read from [`XAL_UFLUSH_FB_FLUSH_COMPLETED`]) indicates
/// the flush started by `start_token` has completed (status bit 31 clear, or token distance
/// past [`XAL_UFLUSH_MAX_OUTSTANDING`]). Bus-loss (`u32::MAX`) is never treated as done.
pub const fn xal_uflush_completed(start_token: u32, completed_raw: u32) -> bool {
    if completed_raw == u32::MAX {
        return false;
    }
    if completed_raw & XAL_UFLUSH_STATUS_BUSY == 0 {
        return true;
    }
    let completed = completed_raw & XAL_UFLUSH_TOKEN_MASK;
    (start_token.wrapping_sub(completed) & XAL_UFLUSH_TOKEN_MASK) > XAL_UFLUSH_MAX_OUTSTANDING
}

/// Hopper/Blackwell sysmembar wait (`kbusSendSysmembarSingleWithXalUflush_GH100`):
/// takes `start_raw` read from [`XAL_UFLUSH_FB_FLUSH`], then polls [`XAL_UFLUSH_FB_FLUSH_COMPLETED`]
/// until [`xal_uflush_completed`], timeout, or bus loss (`u32::MAX`).
pub fn xal_fb_flush_wait(
    start_raw: u32,
    mut read_completed: impl FnMut() -> u32,
    mut now_ns: impl FnMut() -> u64,
    mut pause: impl FnMut(),
) -> bool {
    if start_raw == u32::MAX {
        return false;
    }
    let start_token = start_raw & XAL_UFLUSH_TOKEN_MASK;
    for _ in 0..FB_FLUSH_FAST_READS {
        let raw = read_completed();
        if raw == u32::MAX {
            return false;
        }
        if xal_uflush_completed(start_token, raw) {
            return true;
        }
    }
    let end = now_ns() + FB_FLUSH_TIMEOUT_US * 1000;
    loop {
        let raw = read_completed();
        if raw == u32::MAX {
            return false;
        }
        if xal_uflush_completed(start_token, raw) {
            return true;
        }
        if now_ns() > end {
            return xal_uflush_completed(start_token, read_completed());
        }
        pause();
    }
}

/// Which invalidate a BAR1 change uses. All-zero is [`Self::AllPdbs`], so a zeroed
/// `Ga10xMem` stays on the generic invalidate.
///
/// Turing uses [`VfTlbInvalidate::TuringBar1`]. GA10x (`ArchFamily::Ampere` with
/// `implementation != 0`) uses [`VfTlbInvalidate::AmpereBar1`]. GA100 and every other
/// family stay generic. Every root write flushes FB before invalidating, and `Turing`
/// and `Ampere` rebind the BAR1 instance block (`kbusBar1InstBlkVasUpdate_GM107`,
/// `kbusBar1InstBlkBind_TU102`; 580.178.04: `_nv039291rm`, `gsp_tu10x.bin` 580.196.07).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar1Invalidate {
    AllPdbs = 0,
    Turing = 1,
    Ampere = 2,
}

type Bar1Result = core::result::Result<(), i32>;

impl Bar1Invalidate {
    /// One arch dispatch for the root write and any later BAR1 invalidate.
    pub const fn from_boot(chip: crate::gpu::chip_arch::BootId) -> Self {
        use crate::gpu::chip_arch::ArchFamily;
        match chip.arch_family() {
            Some(ArchFamily::Turing) => Self::Turing,
            // GA100 (implementation 0) keeps the generic invalidate. GA10x does not.
            Some(ArchFamily::Ampere) if chip.implementation != 0 => Self::Ampere,
            _ => Self::AllPdbs,
        }
    }

    /// Invalidates BAR1 translations without rebinding the instance block.
    pub fn issue(self, io: &impl Bar1RootIo, pdb: u64) -> Bar1Result {
        let command = match self {
            Self::Turing => VfTlbInvalidate::TuringBar1(pdb),
            Self::Ampere => VfTlbInvalidate::AmpereBar1(pdb),
            Self::AllPdbs => VfTlbInvalidate::AllPdbs(false),
        };
        command.issue(
            || io.invalidate_wait(),
            |reg, value| io.write_reg(reg, value),
        )
    }

    /// Reject a saved Turing or GA10x root if either DWORD reads as all ones.
    pub const fn root_entry_readable(self, entry: u64) -> bool {
        match self {
            Self::AllPdbs => true,
            Self::Turing | Self::Ampere => {
                entry as u32 != u32::MAX && (entry >> 32) as u32 != u32::MAX
            }
        }
    }

    fn update_bar1_root(
        self,
        io: &mut impl Bar1RootIo,
        root: u64,
        entry: u64,
        fb_len: u64,
    ) -> Bar1Result {
        io.write_root(root, entry);
        // Drain PRAMIN writes and flush FB/L2 before rebinding or invalidating.
        if self == Self::AllPdbs {
            let _ = io.read_fb32(root);
        } else if io.read_root(root) != entry {
            return Err(EIO);
        }
        io.flush_fb()?;
        if matches!(self, Self::Turing | Self::Ampere) {
            rebind_bar1(io, root, fb_len)?;
        }
        self.issue(io, root)
    }

    /// Restore the old root if either installation or verification fails.
    /// Run `on_failure` before rollback so diagnostics observe the failed state.
    /// Return the original error and the rollback result separately.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_bar1_root<I: Bar1RootIo>(
        self,
        io: &mut I,
        root: u64,
        old: u64,
        new: u64,
        fb_len: u64,
        verify: impl FnOnce(&mut I) -> Bar1Result,
        on_failure: impl FnOnce(&I),
    ) -> core::result::Result<(), (i32, Bar1Result)> {
        if let Err(e) = self
            .update_bar1_root(io, root, new, fb_len)
            .and_then(|()| verify(io))
        {
            on_failure(io);
            return Err((e, self.update_bar1_root(io, root, old, fb_len)));
        }
        Ok(())
    }

    /// Puts a previously saved root entry back into service and invalidates BAR1 translations.
    ///
    /// Used when verification of a replacement root was deferred past
    /// [`Self::replace_bar1_root`] (dynamic BAR1 activation) and that verification failed: the
    /// caller restores `old` before failing the open, and retains its page tables when this
    /// returns an error because the GPU may still walk them.
    pub fn restore_bar1_root(
        self,
        io: &mut impl Bar1RootIo,
        root: u64,
        old: u64,
        fb_len: u64,
    ) -> Bar1Result {
        self.update_bar1_root(io, root, old, fb_len)
    }

    /// Captures BAR1 bind registers (`0xb80f40`/`0xb80f50`, `0x1704`/`0x1710`) and
    /// VF PRI MMU fault state (`0xb83080..0xb83094`) when Turing or GA10x setup fails.
    pub fn read_failure_diag(self, io: &impl Bar1RootIo) -> Option<Bar1FailureDiag> {
        match self {
            Self::Turing | Self::Ampere => {
                use crate::mmu::bar1_setup::{BAR1_BLOCK, BIND_STATUS};
                let vf_bar1_block = io.read_reg(VF_BAR1_BLOCK);
                let vf_bind_status = io.read_reg(VF_BIND_STATUS);
                let pbus_bar1_block = io.read_reg(BAR1_BLOCK);
                let pbus_bind_status = io.read_reg(BIND_STATUS);
                let fault_status = io.read_reg(VF_MMU_FAULT_STATUS);
                let fault_info = io.read_reg(VF_MMU_FAULT_INFO);
                let fault_lo = u64::from(io.read_reg(VF_MMU_FAULT_ADDR_LO));
                let fault_hi = u64::from(io.read_reg(VF_MMU_FAULT_ADDR_HI));
                let inst_lo = u64::from(io.read_reg(VF_MMU_FAULT_INST_LO));
                let inst_hi = u64::from(io.read_reg(VF_MMU_FAULT_INST_HI));
                Some(Bar1FailureDiag {
                    vf_bar1_block,
                    vf_bind_status,
                    pbus_bar1_block,
                    pbus_bind_status,
                    fault_addr: (fault_hi << 32) | fault_lo,
                    fault_inst: (inst_hi << 32) | inst_lo,
                    fault_info,
                    fault_status,
                })
            }
            Self::AllPdbs => None,
        }
    }
}

/// Runs `activate`; on error, invokes `on_failure` (forwarding any inner snapshot captured
/// before rollback/unmap) before `recover` so failure diagnostics observe the failed BAR1
/// state prior to teardown or root/static-fallback restoration.
#[inline(always)]
pub fn activate_with_failure_diag<C, E, D>(
    ctx: &mut C,
    activate: impl FnOnce(&mut C) -> core::result::Result<(), (E, Option<D>)>,
    on_failure: impl FnOnce(&C, Option<D>),
    recover: impl FnOnce(&mut C, E) -> core::result::Result<(), E>,
) -> core::result::Result<(), E> {
    if let Err((e, diag)) = activate(ctx) {
        on_failure(ctx, diag);
        return recover(ctx, e);
    }
    Ok(())
}

/// Snapshot of BAR1 bind and VF PRI MMU fault registers captured on Turing / GA10x failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar1FailureDiag {
    pub vf_bar1_block: u32,
    pub vf_bind_status: u32,
    pub pbus_bar1_block: u32,
    pub pbus_bind_status: u32,
    pub fault_addr: u64,
    pub fault_inst: u64,
    pub fault_info: u32,
    pub fault_status: u32,
}

const EIO: i32 = -5;
const ETIMEDOUT: i32 = -110;

/// Re-fetch the enabled video-memory instance block, which must name this PDB.
fn rebind_bar1(io: &impl Bar1RootIo, root: u64, fb_len: u64) -> Bar1Result {
    let value = io.read_reg(VF_BAR1_BLOCK);
    let block = u64::from(value & 0x0fff_ffff) << 12;
    if value >> 31 != 1 || (value >> 28) & 3 != 0 || block + 0x208 > fb_len {
        return Err(EIO);
    }
    let pdb = (u64::from(io.read_fb32(block + 0x204)) << 32)
        | u64::from(io.read_fb32(block + 0x200) & 0xffff_f000);
    if pdb != root {
        return Err(EIO);
    }
    // A prior timed-out bind may still be pending when rollback gets here.
    wait_bind_idle(io)?;
    io.write_reg(VF_BAR1_BLOCK, value);
    io.flush_writes();
    wait_bind_idle(io)
}

fn wait_bind_idle(io: &impl Bar1RootIo) -> Bar1Result {
    let mut pri = false;
    let done = io.poll_bind(|| {
        let status = io.read_reg(VF_BIND_STATUS);
        pri = crate::gpu::gr_golden::is_pri_error(status);
        pri || status & 3 == 0
    });
    if pri {
        Err(EIO)
    } else if done {
        Ok(())
    } else {
        Err(ETIMEDOUT)
    }
}

/// Mockable BAR1 root write, instance-block bind, and invalidate.
pub trait Bar1RootIo {
    fn read_reg(&self, reg: u32) -> u32;
    fn write_reg(&self, reg: u32, value: u32);
    /// `osFlushCpuWriteCombineBuffer` after the instance-block write.
    fn flush_writes(&self);
    /// Architecture-matched FB / sysmembar flush before rebinding or invalidating.
    fn flush_fb(&mut self) -> Bar1Result;
    fn read_fb32(&self, addr: u64) -> u32;
    fn read_root(&self, addr: u64) -> u64;
    fn write_root(&self, addr: u64, entry: u64);
    fn poll_bind(&self, done: impl FnMut() -> bool) -> bool;
    fn invalidate_wait(&self) -> Bar1Result;
}

/// Mockable BAR0 / FB-flush / PCI BAR1 transport for [`bar1_roundtrip_probe_with`].
pub trait Bar1RoundtripIo {
    fn bar1_map(&mut self, bar1_va: u64, bytes: u64) -> i32;
    fn bar1_unmap(&mut self);
    fn bar1_read32(&mut self, offset: u64, value: &mut u32) -> i32;
    fn bar1_write32(&mut self, offset: u64, value: u32) -> i32;
    fn bar0_read32(&mut self, phys: u64) -> u32;
    fn bar0_write32(&mut self, phys: u64, value: u32);
    fn flush_fb(&mut self) -> Bar1Result;
}

/// Runs the BAR0 <-> BAR1 round-trip probe at `(phys, bar1_va)`:
/// maps a 4 KiB BAR1 window, writes `0x6a10_2b1a` to `phys` and clears `phys + 4` via BAR0
/// before draining PRAMIN and flushing FB, verifies all three BAR1 ops return `0`, always
/// unmaps BAR1, and zeroes both words before returning.
pub fn bar1_roundtrip_probe_with(
    io: &mut impl Bar1RoundtripIo,
    phys: u64,
    bar1_va: u64,
) -> core::result::Result<(u32, u32), i32> {
    if io.bar1_map(bar1_va, 0x1000) != 0 {
        return Err(EIO);
    }
    io.bar0_write32(phys, 0x6a10_2b1a);
    io.bar0_write32(phys + 4, 0);
    let _ = io.bar0_read32(phys);
    if let Err(e) = io.flush_fb() {
        io.bar1_unmap();
        io.bar0_write32(phys, 0);
        io.bar0_write32(phys + 4, 0);
        return Err(e);
    }
    let (mut got, mut flush) = (0u32, 0u32);
    let bar1_ok = io.bar1_read32(0, &mut got) == 0
        && io.bar1_write32(4, 0x51de_0ba1) == 0
        && io.bar1_read32(4, &mut flush) == 0;
    io.bar1_unmap();
    if !bar1_ok {
        io.bar0_write32(phys, 0);
        io.bar0_write32(phys + 4, 0);
        return Err(EIO);
    }
    let back = io.bar0_read32(phys + 4);
    io.bar0_write32(phys, 0);
    io.bar0_write32(phys + 4, 0);
    Ok((got, back))
}

// ---- Windows WDDM / R620 LibOS3, Queue, VBIOS, and Static/System Info ----

use crate::gpu::gsp_boot::{
    LibosMemoryRegionInitArgument, LibosMemoryRegionKind, LibosMemoryRegionLoc,
};

/// Compatibility alias for [`Error`].
pub type LayoutError = Error;

/// Standard LibOS3 log ring size (64 KiB: first u64 put pointer + PTE array).
pub const LIBOS_LOG_BYTES: u64 = 0x1_0000;
/// `sizeof(msgqTxHeader)` (`0x20` bytes, followed immediately by `msgqRxHeader`).
pub const MSGQ_TX_HEADER_BYTES: u64 = 0x20;

/// Computes the main GR context buffer size (`kgraphicsGetMainCtxBufferSize_IMPL`).
pub const fn main_ctx_buffer_size(base_size: u32, max_subctx: u32, per_subctx_header: bool) -> u64 {
    let base = base_size as u64;
    if per_subctx_header {
        align_up(base, GSP_PAGE) + ((max_subctx as u64) << 12)
    } else {
        base
    }
}

/// Packed `LIBOS_MEMORY_REGION_INIT_ARGUMENTS` table (up to 12 entries covering R620's 10 regions:
/// `LOGINIT`, `LOGINTR`, `LOGRM`, `LOGMNOC`, `LOGDBG`, `LOGROOT`, `LOGRMON`, `LOGKRNL`, `RMARGS`,
/// `OOMRPT`) matching live `621.01` GSP-RM LibOS3 handoff layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosInitArgsTable {
    pub count: usize,
    pub entries: [LibosMemoryRegionInitArgument; 12],
}

impl LibosInitArgsTable {
    pub const fn empty() -> Self {
        let z = LibosMemoryRegionInitArgument {
            id8: 0,
            pa: 0,
            size: 0,
            kind: 0,
            loc: 0,
            reserved: [0; 6],
        };
        Self {
            count: 0,
            entries: [z; 12],
        }
    }

    pub fn push(
        &mut self,
        entry: LibosMemoryRegionInitArgument,
    ) -> core::result::Result<(), LayoutError> {
        if self.count >= self.entries.len() {
            return Err(LayoutError::BadLayout);
        }
        self.entries[self.count] = entry;
        self.count += 1;
        Ok(())
    }

    /// Serializes all populated `LibosMemoryRegionInitArgument` entries (`32` bytes each) into `out`.
    pub fn write_le_bytes(&self, out: &mut [u8]) -> core::result::Result<usize, LayoutError> {
        let total = self.count * 32;
        if out.len() < total {
            return Err(LayoutError::Truncated);
        }
        for (i, e) in self.entries.iter().enumerate().take(self.count) {
            let base = i * 32;
            out[base..base + 8].copy_from_slice(&e.id8.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&e.pa.to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&e.size.to_le_bytes());
            out[base + 24] = e.kind;
            out[base + 25] = e.loc;
            out[base + 26..base + 32].copy_from_slice(&e.reserved);
        }
        Ok(total)
    }
}

/// Builds the canonical `LOGINIT` / `LOGINTR` / `LOGRM` / `CMDQ` / `MSGQ` LibOS3 init-args table.
pub fn build_libos3_args(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    cmdq_pa: u64,
    msgq_pa: u64,
    queue_size: u64,
) -> LibosInitArgsTable {
    let mut table = LibosInitArgsTable::empty();
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINIT\0",
        log_init_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINTR\0",
        log_intr_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGRM\0\0\0",
        log_rm_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"CMDQ\0\0\0\0",
        cmdq_pa,
        queue_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"MSGQ\0\0\0\0",
        msgq_pa,
        queue_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    table
}

/// Builds the canonical `LOGINIT` / `LOGINTR` / `LOGRM` / `RMARGS` LibOS3 init-args table
/// matching `kgspSetupLibosInitArgs` (`nvdriver/src/nvidia/kernel/ga10x_gsp.rs`).
pub fn build_libos3_rmargs(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    rmargs_pa: u64,
) -> LibosInitArgsTable {
    build_libos3_rmargs_r620(
        log_init_pa,
        log_intr_pa,
        log_rm_pa,
        log_size,
        rmargs_pa,
        0,
        0,
    )
}

/// Builds the R620 (`621.01` `0x1401ba110`) LibOS3 init-args table with optional `OOMRPT`
/// (`0x4000` bytes) region after `RMARGS`.
pub fn build_libos3_rmargs_r620(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    rmargs_pa: u64,
    oom_report_pa: u64,
    oom_report_size: u64,
) -> LibosInitArgsTable {
    let mut table = LibosInitArgsTable::empty();
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINIT\0",
        log_init_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINTR\0",
        log_intr_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGRM\0\0\0",
        log_rm_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"RMARGS\0\0",
        rmargs_pa,
        GSP_PAGE,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    if oom_report_pa != 0 && oom_report_size != 0 {
        let _ = table.push(LibosMemoryRegionInitArgument::new(
            *b"OOMRPT\0\0",
            oom_report_pa,
            oom_report_size,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ));
    }
    table
}

/// Full 10-region R620 (`621.01`) LibOS3 init-args physical addresses verified live on RTX 5090 `[H]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosR620InitArgs {
    pub log_init_pa: u64,
    pub log_intr_pa: u64,
    pub log_rm_pa: u64,
    pub log_mnoc_pa: u64,
    pub log_dbg_pa: u64,
    pub log_root_pa: u64,
    pub log_rmon_pa: u64,
    pub log_krnl_pa: u64,
    pub rmargs_pa: u64,
    pub oom_report_pa: u64,
    pub log_size: u64,
    pub small_log_size: u64,
    pub oom_report_size: u64,
}

/// Writes the exact 10-entry (`0x140`-byte) R620 (`621.01`) `LibosInitArgs` table directly into
/// `out` without staging a large table on the kernel stack.
pub fn write_libos3_rmargs_r620_full(
    out: &mut [u8],
    a: &LibosR620InitArgs,
) -> core::result::Result<usize, LayoutError> {
    let entries: [([u8; 8], u64, u64); 10] = [
        (*b"LOGINIT\0", a.log_init_pa, a.log_size),
        (*b"LOGINTR\0", a.log_intr_pa, a.log_size),
        (*b"LOGRM\0\0\0", a.log_rm_pa, a.log_size),
        (*b"LOGMNOC\0", a.log_mnoc_pa, a.log_size),
        (*b"LOGDBG\0\0", a.log_dbg_pa, a.log_size),
        (*b"LOGROOT\0", a.log_root_pa, a.small_log_size),
        (*b"LOGRMON\0", a.log_rmon_pa, a.small_log_size),
        (*b"LOGKRNL\0", a.log_krnl_pa, a.log_size),
        (*b"RMARGS\0\0", a.rmargs_pa, GSP_PAGE),
        (*b"OOMRPT\0\0", a.oom_report_pa, a.oom_report_size),
    ];
    let total = entries.len() * 32;
    if out.len() < total {
        return Err(LayoutError::Truncated);
    }
    for (i, &(tag, pa, size)) in entries.iter().enumerate() {
        let e = LibosMemoryRegionInitArgument::new(
            tag,
            pa,
            size,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        );
        let base = i * 32;
        out[base..base + 8].copy_from_slice(&e.id8.to_le_bytes());
        out[base + 8..base + 16].copy_from_slice(&e.pa.to_le_bytes());
        out[base + 16..base + 24].copy_from_slice(&e.size.to_le_bytes());
        out[base + 24] = e.kind;
        out[base + 25] = e.loc;
        out[base + 26..base + 32].copy_from_slice(&e.reserved);
    }
    Ok(total)
}

/// Populates a LibOS3 log buffer header: first u64 is the put pointer (0), followed by the
/// 4 KiB page physical addresses of the log buffer itself (`write_log_ptes`).
pub fn write_log_ptes(buf: &mut [u8], dma: u64, len: u64) -> core::result::Result<(), LayoutError> {
    let pages = len / GSP_PAGE;
    let needed = (8 + pages * 8) as usize;
    if buf.len() < needed || (dma & 0xfff) != 0 {
        return Err(LayoutError::Truncated);
    }
    buf[0..8].copy_from_slice(&0u64.to_le_bytes());
    for i in 0..pages {
        let off = (8 + i * 8) as usize;
        buf[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
    }
    Ok(())
}

/// Inputs to 621.01 1406482A0. Encrypted layout selection only describes
/// the wire format. It cannot enable protected traffic by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct R620QueueConfig {
    pub enlarged: bool,
    pub status_kib: Option<u32>,
    pub encrypted: bool,
}

impl R620QueueConfig {
    /// Preserve the 32-bit shift, clamp, then rounding, including a possible
    /// wrap to zero. The RX connector rejects a queue smaller than one element.
    pub const fn status_bytes(self) -> u32 {
        match self.status_kib {
            None => 0x8_0000,
            Some(kib) => {
                let bytes = kib << 10;
                let bounded = if bytes < 0x1_0000 { 0x1_0000 } else { bytes };
                bounded.wrapping_add(0xfff) & !0xfff
            }
        }
    }
}

/// Shared-memory layout of the GSP page table, command and status queues.
/// TX and RX have independent byte capacities and independent cursor moduli.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queues {
    pub ptes: u64,
    pub ptes_bytes: u64,
    pub cmdq: u64,
    pub msgq: u64,
    pub cmdq_bytes: u64,
    pub msgq_bytes: u64,
    pub command_count: u32,
    pub message_count: u32,
    pub message_offset: u32,
    pub encrypted: bool,
}

impl Queues {
    /// Symmetric geometry for the legacy protocol.
    pub const fn new(queue_bytes: u64) -> Self {
        Self::layout(queue_bytes, queue_bytes, false)
    }

    pub const fn r620(config: R620QueueConfig) -> Self {
        Self::layout(
            if config.enlarged { 0x18_0000 } else { 0x4_0000 },
            config.status_bytes() as u64,
            config.encrypted,
        )
    }

    const fn layout(cmdq_bytes: u64, msgq_bytes: u64, encrypted: bool) -> Self {
        let pages = (cmdq_bytes + msgq_bytes) / GSP_PAGE;
        // 14064841B counts entries using data pages. Table storage is then
        // rounded separately. At 512 data pages there are 513 entries but
        // 514 allocated pages. Do not invent an extra firmware-visible PTE.
        let ptes = pages + (pages * 8).div_ceil(GSP_PAGE);
        let ptes_bytes = align_up(ptes * 8, GSP_PAGE);
        Self {
            ptes,
            ptes_bytes,
            cmdq: ptes_bytes,
            msgq: ptes_bytes + cmdq_bytes,
            cmdq_bytes,
            msgq_bytes,
            command_count: (cmdq_bytes.saturating_sub(GSP_PAGE) / GSP_PAGE) as u32,
            message_count: (msgq_bytes.saturating_sub(GSP_PAGE) / GSP_PAGE) as u32,
            message_offset: GSP_PAGE as u32,
            encrypted,
        }
    }

    pub const fn total_bytes(&self) -> u64 {
        self.msgq + self.msgq_bytes
    }

    pub const fn frame_header_bytes(&self) -> u32 {
        if self.encrypted {
            0x28
        } else {
            0x18
        }
    }

    /// R620 fields at W+30..4F and W+0, serialized at RMARGS+30.
    pub const fn r620_parameters(&self) -> [u32; 6] {
        [
            self.frame_header_bytes(),
            GSP_PAGE as u32,
            0x1_0000,
            4,
            12,
            self.ptes as u32,
        ]
    }

    /// CPU command-queue write pointer offset inside `shm`.
    pub const fn cmdq_write_ptr(&self) -> u64 {
        self.cmdq + 0x10
    }

    /// GSP command-queue read pointer offset inside `shm` (in status queue's `msgqRxHeader`).
    pub const fn cmdq_read_ptr(&self) -> u64 {
        self.msgq + MSGQ_TX_HEADER_BYTES
    }

    /// GSP status-queue write pointer offset inside `shm`.
    pub const fn msgq_write_ptr(&self) -> u64 {
        self.msgq + 0x10
    }

    /// CPU status-queue read pointer offset inside `shm` (in command queue's `msgqRxHeader`).
    pub const fn msgq_read_ptr(&self) -> u64 {
        self.cmdq + MSGQ_TX_HEADER_BYTES
    }

    pub const fn cmdq_entry(&self, index: u32) -> u64 {
        self.cmdq + GSP_PAGE + (index as u64) * GSP_PAGE
    }

    pub const fn msgq_entry(&self, index: u32) -> u64 {
        self.msgq + self.message_offset as u64 + (index as u64) * GSP_PAGE
    }

    /// Writes the `shm` PTE array and `cmdq` `msgqTxHeader` into the head of `shm` (R580 V0 layout).
    pub fn write_headers(&self, shm: &mut [u8], dma: u64) -> core::result::Result<(), LayoutError> {
        let need = (self.cmdq + GSP_PAGE) as usize;
        if shm.len() < need || (dma & 0xfff) != 0 {
            return Err(LayoutError::Truncated);
        }
        for i in 0..self.ptes {
            let off = (i * 8) as usize;
            shm[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
        }
        let tx = self.cmdq as usize;
        shm[tx..tx + 4].copy_from_slice(&0u32.to_le_bytes()); // version
        shm[tx + 4..tx + 8].copy_from_slice(&(self.cmdq_bytes as u32).to_le_bytes()); // size
        shm[tx + 8..tx + 12].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // msgSize
        shm[tx + 12..tx + 16].copy_from_slice(&self.command_count.to_le_bytes()); // msgCount
        shm[tx + 16..tx + 20].copy_from_slice(&0u32.to_le_bytes()); // writePtr
        shm[tx + 20..tx + 24].copy_from_slice(&1u32.to_le_bytes()); // flags
        shm[tx + 24..tx + 28].copy_from_slice(&(MSGQ_TX_HEADER_BYTES as u32).to_le_bytes()); // rxHdrOff
        shm[tx + 28..tx + 32].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // entryOff
        Ok(())
    }

    /// Writes the `shm` PTE array and R620 (`621.01` `msgqTxCreate` `0x14095bf90`) Version 2
    /// `cmdq` `msgqTxHeader` (`version=2, size, msgSize, msgCount, entryOff=0x1000`) into `shm`.
    /// Under R620 Version 2, head/tail pointers are monotonic `u32` BAR0 MMIO registers
    /// (`NV_PGSP_QUEUE_HEAD/TAIL`, verified in `621.01` `0x140284780` & live RTX 5090 `[H]`).
    pub fn write_headers_r620(
        &self,
        shm: &mut [u8],
        dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        let need = (self.cmdq + GSP_PAGE) as usize;
        if shm.len() < need || (dma & 0xfff) != 0 {
            return Err(LayoutError::Truncated);
        }
        for i in 0..self.ptes {
            let off = (i * 8) as usize;
            shm[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
        }
        let tx = self.cmdq as usize;
        shm[tx..tx + 32].fill(0);
        shm[tx..tx + 4].copy_from_slice(&2u32.to_le_bytes()); // version = 2
        shm[tx + 4..tx + 8].copy_from_slice(&(self.cmdq_bytes as u32).to_le_bytes()); // size
        shm[tx + 8..tx + 12].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // msgSize
        shm[tx + 12..tx + 16].copy_from_slice(&self.command_count.to_le_bytes()); // msgCount
        shm[tx + 16..tx + 20].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // entryOff
        Ok(())
    }

    /// Writes `GSP_ARGUMENTS_CACHED` (`RMARGS`) into a 4 KiB page (R580 legacy layout).
    pub fn write_rm_args(
        &self,
        page: &mut [u8],
        shm_dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        if page.len() < 0x38 {
            return Err(LayoutError::Truncated);
        }
        page[0..8].copy_from_slice(&shm_dma.to_le_bytes());
        page[8..12].copy_from_slice(&(self.ptes as u32).to_le_bytes());
        page[0x10..0x18].copy_from_slice(&self.cmdq.to_le_bytes());
        page[0x18..0x20].copy_from_slice(&self.msgq.to_le_bytes());
        page[0x30] = 1; // bDmemStack
        Ok(())
    }

    /// Ordinary fresh R620 arguments without optional backing.
    pub fn write_rm_args_r620(
        &self,
        page: &mut [u8],
        shm_dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        self.write_rm_args_r620_ext(page, shm_dma, 0, 0, 0, 0)
    }

    /// Convenience API for callers with physical addresses and no reset
    /// state. Zero addresses here mean absent buffers. Native callers can
    /// pass descriptor presence independently via `RmBoot::write`.
    pub fn write_rm_args_r620_ext(
        &self,
        page: &mut [u8],
        shm_dma: u64,
        shared_page_pa: u64,
        shared_page_size: u64,
        ucodes_radix3_pa: u64,
        ucodes_size: u64,
    ) -> core::result::Result<(), LayoutError> {
        use crate::gpu::gsp_boot::arguments::{Region, RmBoot, RmBuffers, RmQueues};
        let supplied =
            |source, bytes| (source != 0 && bytes != 0).then_some(Region { source, bytes });
        let buffers = RmBuffers {
            shared_page: supplied(shared_page_pa, shared_page_size),
            ucodes: supplied(ucodes_radix3_pa, ucodes_size),
            ..Default::default()
        };
        RmBoot::default().write(
            page,
            &RmQueues::new(self, shm_dma),
            &buffers,
            || None,
            core::convert::identity,
        )
    }
}

/// Parses an external GSP RISC-V bootloader firmware blob (`nvfw_bin_hdr` + `RM_RISCV_UCODE_DESC`
/// container or flat RISC-V image), returning `(image, code_offset, data_offset, manifest_offset)`.
pub fn parse_riscv_bootloader(
    bytes: &[u8],
) -> core::result::Result<(&[u8], u32, u32, u32), LayoutError> {
    if bytes.is_empty() {
        return Err(LayoutError::Truncated);
    }
    let rd32 = |o: usize| -> core::result::Result<u32, LayoutError> {
        let end = o.checked_add(4).ok_or(LayoutError::Truncated)?;
        let s = bytes.get(o..end).ok_or(LayoutError::Truncated)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    if bytes.len() >= 4 && rd32(0)? == 0x10de {
        let version = rd32(4)?;
        if version != 1 {
            return Err(LayoutError::Unsupported);
        }
        let hdr_off = rd32(12)? as usize;
        let data_off = rd32(16)? as usize;
        let data_len = rd32(20)? as usize;
        if data_len == 0 {
            return Err(LayoutError::BadLayout);
        }
        let end = data_off
            .checked_add(data_len)
            .ok_or(LayoutError::Truncated)?;
        let img = bytes.get(data_off..end).ok_or(LayoutError::Truncated)?;
        if hdr_off != 0 && hdr_off.checked_add(0x34).is_some_and(|e| e <= data_off) {
            let desc_ver = rd32(hdr_off)?;
            if desc_ver >= 5 {
                let manifest_offset = rd32(hdr_off + 0x20)?;
                let data_offset = rd32(hdr_off + 0x28)?;
                let code_offset = rd32(hdr_off + 0x30)?;
                if manifest_offset as usize >= data_len
                    || data_offset as usize >= data_len
                    || code_offset as usize >= data_len
                {
                    return Err(LayoutError::BadLayout);
                }
                return Ok((img, code_offset, data_offset, manifest_offset));
            }
        }
        return Ok((img, 0, 0, 0));
    }
    Ok((bytes, 0, 0, 0))
}

/// Locates the PCI expansion ROM signature (`0xAA55`) and BIT (`"BIT\0"`) header in a VBIOS slice.
pub fn find_vbios_bit_offset(vbios: &[u8]) -> core::result::Result<usize, LayoutError> {
    if vbios.len() < 0x100 || vbios[0] != 0x55 || vbios[1] != 0xAA {
        return Err(LayoutError::BadMagic);
    }
    let scan_limit = vbios.len().min(0x10000);
    let mut i = 2usize;
    while i + 6 <= scan_limit {
        if vbios[i] == 0xFF
            && vbios[i + 1] == 0xB8
            && vbios[i + 2] == b'B'
            && vbios[i + 3] == b'I'
            && vbios[i + 4] == b'T'
            && vbios[i + 5] == 0x00
        {
            return Ok(i);
        }
        i += 1;
    }
    Err(LayoutError::NotFound)
}

/// Maps an `NV2080_ENGINE_TYPE_*` value to an internal `RM_ENGINE_TYPE_*` index.
pub const fn nv2080_to_rm_engine_type(nv2080: u32) -> Option<usize> {
    let rm = match nv2080 {
        0x00..=0x12 => nv2080,                 // NULL, GR0..7, COPY0..9
        0x13..=0x1a => nv2080 + 0x0a,          // NVDEC0..7 -> 0x1d..0x24
        0x1b..=0x1d => nv2080 + 0x0a,          // NVENC0..2 -> 0x25..0x27
        0x1e..=0x2a => nv2080 + 0x0b,          // VP..FBFLCN -> 0x29..0x35
        0x2b..=0x32 => nv2080 + 0x0b,          // NVJPEG0..7 -> 0x36..0x3d
        0x33 => 0x3e,                          // OFA0
        0x34..=0x3d => nv2080 - 0x21,          // COPY10..19 -> 0x13..0x1c
        0x3e => 0x3f,                          // OFA1
        0x3f => 0x28,                          // NVENC3
        0x40..=0x53 => (nv2080 - 0x40) + 0x09, // COMP_DECOMP_COPY0..19 -> COPY0..19
        _ => return None,
    };
    Some(rm as usize)
}

/// Default packed registry keys sent to GSP-RM at init.
pub const REGISTRY: [(&[u8], u32); 3] = [
    (b"RMSecBusResetEnable\0", 1),
    (b"RMForcePcieConfigSave\0", 1),
    (b"RMDevidCheckIgnore\0", 1),
];

pub const LOGON_RC: (&[u8], u32) = (b"RmLogonRC\0", 1);

/// Stock 580 `osRmInitRm` registry keys enabled when PCIe relaxed ordering mode is requested.
pub const PCIE_RELAXED_ORDERING_REGISTRY: [(&[u8], u32); 2] = [
    (b"EnablePCIERelaxedOrderingMode\0", 1),
    (b"RmSetPCIERelaxedOrdering\0", 1),
];

/// Decoded static GPU configuration reported by GSP-RM (`GET_GSP_STATIC_INFO` / `GMCAPI_CMD_GSP_INIT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticInfo {
    pub fb_length: u64,
    pub bar1_pde: u64,
    pub bar2_pde: u64,
    pub split_vas: bool,
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    pub engine_caps: [u32; 3],
    pub uuid: Option<[u8; 16]>,
    pub heap_base: u64,
    pub heap_limit: u64,
    pub pma: crate::gpu::fb_heap_gmc::PmaRegions,
    pub is_tesla: bool,
    pub is_mobile: bool,
    pub gcx: GcxSupport,
    pub mig_supported: bool,
}

/// `PDB_PROP_GPU_RTD3_GC6_SUPPORTED`, `_RTD3_GCOFF_SUPPORTED`, and `_LEGACY_GCOFF_SUPPORTED`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcxSupport {
    pub gc6_rtd3: bool,
    pub gcoff_rtd3: bool,
    pub gcoff_legacy: bool,
}

impl GcxSupport {
    pub const fn gc6(self) -> bool {
        self.gc6_rtd3
    }

    pub const fn gcoff(self) -> bool {
        self.gcoff_rtd3 || self.gcoff_legacy
    }
}

/// Wire size of `GSP_SET_SYSTEM_INFO` (`0x3a8` bytes).
pub const SYSTEM_INFO_BYTES: usize = 0x3a8;

/// `HYPERVISOR_UNKNOWN` (`nv-hypervisor.h`).
pub const HYPERVISOR_UNKNOWN: u32 = 4;

/// Offsets inside `GET_GSP_STATIC_INFO` (`GspStaticConfigInfo`, `0x700` bytes).
pub mod static_info {
    pub const BYTES: usize = 0x700;
    pub const GID: usize = 0x18;
    pub const FB_REGIONS: usize = 0x158;
    pub const FB_REGION_BYTES: usize = 0x38;
    pub const ENGINE_CAPS: usize = 0x534;
    pub const FB_LENGTH: usize = 0x548;
    pub const BAR1_PDE: usize = 0x680;
    pub const BAR2_PDE: usize = 0x688;
    pub const IS_MOBILE: usize = 0x674;
    pub const GC6_RTD3: usize = 0x675;
    pub const GCOFF_RTD3: usize = 0x677;
    pub const GCOFF_LEGACY: usize = 0x678;
    pub const MIG_SUPPORTED: usize = 0x679;
    pub const SPLIT_VAS: usize = 0x69d;
    pub const INTERNAL_CLIENT: usize = 0x6c0;
    pub const INTERNAL_DEVICE: usize = 0x6c4;
    pub const INTERNAL_SUBDEVICE: usize = 0x6c8;
    pub const NON_WPR_HEAP_OFFSET: usize = 0x6e8;
    pub const FRTS_OFFSET: usize = 0x6f0;
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes a `gidInfo` payload (either 16-byte binary UUID or ASCII `"GPU-xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"`).
pub fn decode_gid_uuid(length: usize, data: &[u8]) -> Option<[u8; 16]> {
    if length > 256 || data.len() < length {
        return None;
    }
    let slice = &data[..length];
    if length == 16 {
        let mut u = [0u8; 16];
        u.copy_from_slice(slice);
        return Some(u);
    }
    if length >= 40 && slice[0] == b'G' && slice[1] == b'P' && slice[2] == b'U' && slice[3] == b'-'
    {
        if slice[12] != b'-' || slice[17] != b'-' || slice[22] != b'-' || slice[27] != b'-' {
            return None;
        }
        for &c in &slice[40..] {
            if c != 0 {
                return None;
            }
        }
        let mut u = [0u8; 16];
        let mut n = 0usize;
        let mut idx = 4usize;
        while idx < 40 {
            if idx == 12 || idx == 17 || idx == 22 || idx == 27 {
                idx += 1;
                continue;
            }
            let v = hex_digit(slice[idx])?;
            u[n / 2] |= v << if n & 1 == 0 { 4 } else { 0 };
            n += 1;
            idx += 1;
        }
        return Some(u);
    }
    None
}

/// Parses a `GET_GSP_STATIC_INFO` (`GspStaticConfigInfo`, `0x700` bytes) reply into [`StaticInfo`].
pub fn parse_static_info(b: &[u8]) -> Result<StaticInfo> {
    parse_static_info_for_zero_fb(b, false)
}

/// Like [`parse_static_info`], but allows `fb_length == 0` with zero unprotected FB regions
/// on `ZERO_FB` Blackwell SoCs (`GB10B`/`GB20B`/`GB20C`), where internal allocations live in
/// coherent system memory instead of a discrete VRAM heap.
pub fn parse_static_info_for_zero_fb(b: &[u8], zero_fb_allowed: bool) -> Result<StaticInfo> {
    use static_info::*;
    span(b, 0, BYTES)?;
    let mut s = StaticInfo {
        fb_length: rd64(b, FB_LENGTH)?,
        bar1_pde: rd64(b, BAR1_PDE)?,
        bar2_pde: rd64(b, BAR2_PDE)?,
        split_vas: rd8(b, SPLIT_VAS)? != 0,
        is_mobile: rd8(b, IS_MOBILE)? != 0,
        gcx: GcxSupport {
            gc6_rtd3: rd8(b, GC6_RTD3)? != 0,
            gcoff_rtd3: rd8(b, GCOFF_RTD3)? != 0,
            gcoff_legacy: rd8(b, GCOFF_LEGACY)? != 0,
        },
        mig_supported: rd8(b, MIG_SUPPORTED)? != 0,
        client: rd32(b, INTERNAL_CLIENT)?,
        device: rd32(b, INTERNAL_DEVICE)?,
        subdevice: rd32(b, INTERNAL_SUBDEVICE)?,
        engine_caps: [
            rd32(b, ENGINE_CAPS)?,
            rd32(b, ENGINE_CAPS + 4)?,
            rd32(b, ENGINE_CAPS + 8)?,
        ],
        ..StaticInfo::default()
    };
    let glen = rd32(b, GID + 8)? as usize;
    let data = span(b, GID + 12, 256)?;
    s.uuid = decode_gid_uuid(glen, data);
    let regions = (rd32(b, FB_REGIONS)? as usize).min(16);
    let mut best = 0u64;
    for i in 0..regions {
        let e = FB_REGIONS + 8 + i * FB_REGION_BYTES;
        let (base, limit, reserved) = (rd64(b, e)?, rd64(b, e + 8)?, rd64(b, e + 16)?);
        let protected = rd8(b, e + 0x1e)? != 0;
        s.pma
            .add_region(base, limit, reserved, protected)
            .ok_or(Error::BadLayout)?;
        if protected || limit <= base {
            continue;
        }
        let len = (limit - base).checked_add(1).ok_or(Error::BadLayout)?;
        if len > reserved && len - reserved > best {
            best = len - reserved;
            s.heap_base = base;
            s.heap_limit = limit - reserved;
        }
    }
    if best == 0 && !(zero_fb_allowed && s.fb_length == 0) {
        return Err(Error::NotFound);
    }
    Ok(s)
}

/// `BUSINFO` (`g_chipset_nvoc.h:220-227`): PCI IDs of first host bridge (`+0x8a`) and chipset (`+0x94`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusInfo {
    pub device_id: u16,
    pub vendor_id: u16,
    pub subdevice_id: u16,
    pub subvendor_id: u16,
    pub revision_id: u8,
}

/// What `GSP_SET_SYSTEM_INFO` carries from the PCI device (`rpcGspSetSystemInfo_v17_00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemInfo {
    pub bar0: u64,
    pub bar1: u64,
    pub bar3: u64,
    pub io: u64,
    pub bdf: u64,
    pub console_mem_size: u64,
    pub max_user_va: u64,
    pub pci_config_mirror_base: u32,
    pub pci_config_mirror_size: u32,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u8,
    pub oor_arch: u8,
    pub cl_pdb_properties: u64,
    pub chipset: u32,
    pub chipset_l1ss_enable: u32,
    pub behind_bridge: bool,
    pub flr_supported: bool,
    pub bar0_64b: bool,
    pub upstream_l0s_unsupported: bool,
    pub upstream_l1_unsupported: bool,
    pub upstream_address_valid: bool,
    pub fhb_bus_info: BusInfo,
    pub chipset_id_info: BusInfo,
    pub hypervisor_type: u32,
    pub is_passthru: bool,
    pub link_cap: u32,
    pub host_page_size: u64,
}

impl Default for SystemInfo {
    fn default() -> Self {
        Self {
            bar0: 0,
            bar1: 0,
            bar3: 0,
            io: 0,
            bdf: 0,
            console_mem_size: 0,
            max_user_va: 0,
            pci_config_mirror_base: 0,
            pci_config_mirror_size: 0,
            vendor: 0,
            device: 0,
            subsystem_vendor: 0,
            subsystem_device: 0,
            revision: 0,
            oor_arch: 0,
            cl_pdb_properties: 1,
            chipset: 0,
            chipset_l1ss_enable: 0,
            behind_bridge: false,
            flr_supported: false,
            bar0_64b: false,
            upstream_l0s_unsupported: false,
            upstream_l1_unsupported: false,
            upstream_address_valid: false,
            fhb_bus_info: BusInfo::default(),
            chipset_id_info: BusInfo::default(),
            hypervisor_type: HYPERVISOR_UNKNOWN,
            is_passthru: false,
            link_cap: 0,
            host_page_size: 0,
        }
    }
}

pub use super::ga10x_gsp_boot::*;

impl SystemInfo {
    /// Applies PCIe chipset/bridge quirks (`clFindFHBAndGetChipsetInfoIndex` / `clSyncWithGsp`).
    pub fn set_pcie_chipset(
        &mut self,
        upstream_l1: bool,
        upstream_ltr: bool,
        l1ss_control: u32,
        mut bridge_subsystem: impl FnMut(u16, u16) -> Option<(u16, u16)>,
    ) {
        self.cl_pdb_properties =
            1 | (u64::from(upstream_l1) << 13) | (u64::from(upstream_ltr) << 27);
        self.chipset_l1ss_enable = l1ss_control;
        let host = self.fhb_bus_info;
        self.chipset_id_info = BusInfo {
            revision_id: 0,
            ..host
        };
        self.chipset = 0;
        if host.vendor_id != 0x1022 {
            return;
        }
        const ASPM_POR: u64 = 1 << 7;
        const L1_DISABLED: u64 = 1 << 9;
        const WAR_4802761: u64 = 1 << 10;
        const WAR_AMD_5107271: u64 = 1 << 37;
        for (device_id, chipset, flags) in [
            (0x9601, 0x1041, ASPM_POR),
            (0x9600, 0x1038, ASPM_POR | L1_DISABLED),
            (0x790e, 0x1042, ASPM_POR | WAR_AMD_5107271),
            (0x14d8, 0x106a, WAR_4802761),
        ] {
            if let Some((subvendor_id, subdevice_id)) = bridge_subsystem(host.vendor_id, device_id)
            {
                self.chipset_id_info = BusInfo {
                    device_id,
                    vendor_id: host.vendor_id,
                    subdevice_id,
                    subvendor_id,
                    revision_id: 0,
                };
                self.chipset = chipset;
                self.cl_pdb_properties |= flags;
                break;
            }
        }
    }
}

fn write_bus_info(out: &mut [u8], off: usize, b: &BusInfo) -> Result<()> {
    wr16(out, off, b.device_id)?;
    wr16(out, off + 2, b.vendor_id)?;
    wr16(out, off + 4, b.subdevice_id)?;
    wr16(out, off + 6, b.subvendor_id)?;
    wr8(out, off + 8, b.revision_id)
}

pub fn write_system_info(out: &mut [u8], s: &SystemInfo) -> Result<()> {
    span(out, 0, SYSTEM_INFO_BYTES)?;
    wr64(out, 0x00, s.bar0)?;
    wr64(out, 0x08, s.bar1)?;
    wr64(out, 0x10, s.bar3)?;
    wr64(out, 0x18, s.io)?;
    wr64(out, 0x20, s.bdf)?;
    wr64(out, 0x40, s.console_mem_size)?;
    wr64(out, 0x48, s.max_user_va)?;
    wr32(out, 0x50, s.pci_config_mirror_base)?;
    wr32(out, 0x54, s.pci_config_mirror_size)?;
    wr32(out, 0x58, u32::from(s.device) << 16 | u32::from(s.vendor))?;
    wr32(
        out,
        0x5c,
        u32::from(s.subsystem_device) << 16 | u32::from(s.subsystem_vendor),
    )?;
    wr32(out, 0x60, u32::from(s.revision))?;
    wr8(out, 0x68, s.oor_arch)?;
    wr64(out, 0x70, s.cl_pdb_properties)?;
    wr32(out, 0x78, s.chipset)?;
    wr8(out, 0x7c, u8::from(s.behind_bridge))?;
    wr8(out, 0x7d, u8::from(s.flr_supported))?;
    wr8(out, 0x7e, u8::from(s.bar0_64b))?;
    wr32(out, 0x80, s.chipset_l1ss_enable)?;
    wr8(out, 0x84, u8::from(s.upstream_l0s_unsupported))?;
    wr8(out, 0x85, u8::from(s.upstream_l1_unsupported))?;
    wr8(out, 0x89, u8::from(s.upstream_address_valid))?;
    write_bus_info(out, 0x8a, &s.fhb_bus_info)?;
    write_bus_info(out, 0x94, &s.chipset_id_info)?;
    wr32(out, 0x344, s.hypervisor_type)?;
    wr8(out, 0x34a, u8::from(s.is_passthru))?;
    wr32(out, 0x384, s.link_cap)?;
    wr64(out, 0x398, s.host_page_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar1_extent_main_ctx_and_libos3_args_match_expected() {
        // 32 GiB RTX 5090 with Resizable BAR enabled (32 GiB BAR1): 64 PD0 pages.
        assert_eq!(
            bar1_identity_extent(32u64 << 30, 32u64 << 30),
            Some((32u64 << 30, 64))
        );
        // 256 MiB non-ReBAR BAR1 -> 1 partial PD0 page.
        assert_eq!(
            bar1_identity_extent(256u64 << 20, 32u64 << 30),
            Some((256u64 << 20, 1))
        );
        assert_eq!(
            main_ctx_buffer_size(0x12340, 64, true),
            0x13000 + (64 << 12)
        );

        let tbl = build_libos3_args(0x1000, 0x2000, 0x3000, 0x10000, 0x40000, 0x50000, 0x10000);
        assert_eq!(tbl.count, 5);
        let mut raw = [0u8; 256];
        let written = tbl.write_le_bytes(&mut raw).unwrap();
        assert_eq!(written, 160);
        assert_eq!(
            u64::from_le_bytes(raw[0..8].try_into().unwrap()),
            crate::gpu::gsp_boot::encode_libos_id8(b"LOGINIT")
        );
        assert_eq!(u64::from_le_bytes(raw[8..16].try_into().unwrap()), 0x1000);

        let full = LibosR620InitArgs {
            log_init_pa: 0x1_0000,
            log_intr_pa: 0x2_0000,
            log_rm_pa: 0x3_0000,
            log_mnoc_pa: 0x4_0000,
            log_dbg_pa: 0x5_0000,
            log_root_pa: 0x6_0000,
            log_rmon_pa: 0x7_0000,
            log_krnl_pa: 0x8_0000,
            rmargs_pa: 0x9_0000,
            oom_report_pa: 0xa_0000,
            log_size: LIBOS_LOG_BYTES,
            small_log_size: GSP_PAGE,
            oom_report_size: 0x4000,
        };
        let mut full_raw = [0u8; 0x200];
        assert_eq!(
            write_libos3_rmargs_r620_full(&mut full_raw, &full),
            Ok(0x140)
        );
        // Verify exact stock 621.01 id8 ordering (LOGMNOC @ +0x60, LOGKRNL @ +0xe0, RMARGS @ +0x100, OOMRPT @ +0x120)
        assert_eq!(
            u64::from_le_bytes(full_raw[0x60..0x68].try_into().unwrap()),
            0x004c_4f47_4d4e_4f43
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0xe0..0xe8].try_into().unwrap()),
            0x004c_4f47_4b52_4e4c
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0x100..0x108].try_into().unwrap()),
            0x0000_524d_4152_4753
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0x120..0x128].try_into().unwrap()),
            0x0000_4f4f_4d52_5054
        );

        let q = Queues::new(0x4_0000);
        let mut shm_v2 = [0u8; 0x2000];
        q.write_headers_r620(&mut shm_v2, 0x4_7317_f000).unwrap();
        let tx = q.cmdq as usize;
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx..tx + 4].try_into().unwrap()),
            2
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 4..tx + 8].try_into().unwrap()),
            0x4_0000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 8..tx + 12].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 12..tx + 16].try_into().unwrap()),
            0x3f
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 16..tx + 20].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 20..tx + 24].try_into().unwrap()),
            0
        );

        let mut rmargs = [0u8; 0x100];
        q.write_rm_args_r620_ext(
            &mut rmargs,
            0x4_7a17_f000,
            0x4_7fec_d000,
            0x1000,
            0x3_00bb_7000,
            0x0358_7400,
        )
        .unwrap();
        assert_eq!(
            u64::from_le_bytes(rmargs[0x00..0x08].try_into().unwrap()),
            0x0000_00c8_2050_5347
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x18..0x20].try_into().unwrap()),
            0x4_7a17_f000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x88..0x90].try_into().unwrap()),
            0x4_7fec_d000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x90..0x98].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x98..0xa0].try_into().unwrap()),
            0x3_00bb_7000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0xa0..0xa8].try_into().unwrap()),
            0x0358_7400
        );
    }

    #[test]
    fn ad10x_erot_grant_protocol_matches_stock_ad102_hal() {
        extern crate std;
        use std::{vec, vec::Vec};

        // 1. VALID == 0 -> NoErot, no write performed.
        let mut writes = Vec::new();
        let res = request_ad10x_erot_grant(
            |off| {
                assert_eq!(off, NV_PBUS_SW_GLOBAL_EROT_GRANT);
                0x0000_0004
            },
            |off, v| writes.push((off, v)),
            |_| panic!("poll must not run when VALID == 0"),
        );
        assert_eq!(res, Ok(ErotGrantOutcome::NoErot));
        assert!(writes.is_empty());

        // 2. VALID == 1 and ALLOW == 1 -> AlreadyAllowed, no write performed.
        let mut writes = Vec::new();
        let res = request_ad10x_erot_grant(
            |_| 0x0000_003c,
            |off, v| writes.push((off, v)),
            |_| panic!("poll must not run when ALLOW == 1"),
        );
        assert_eq!(res, Ok(ErotGrantOutcome::AlreadyAllowed));
        assert!(writes.is_empty());

        // 3. L4 (#3765): starts at 0x0c (VALID, no REQUEST, no ALLOW), writes 0x1c,
        // polls until preOs sets ALLOW (0x3c).
        let mut writes = Vec::new();
        let mut seq = [0x0cu32, 0x1cu32, 0x1cu32, 0x3cu32].into_iter();
        let res = request_ad10x_erot_grant(
            |off| {
                assert_eq!(off, NV_PBUS_SW_GLOBAL_EROT_GRANT);
                seq.next().unwrap()
            },
            |off, v| writes.push((off, v)),
            |cond| {
                while !cond() {}
                true
            },
        );
        assert_eq!(res, Ok(ErotGrantOutcome::Granted));
        assert_eq!(writes, vec![(NV_PBUS_SW_GLOBAL_EROT_GRANT, 0x1c)]);

        // 4. Timeout waiting for ALLOW -> Timeout(last_value).
        let mut writes = Vec::new();
        let mut reads = 0u32;
        let res = request_ad10x_erot_grant(
            |_| {
                let v = if reads == 0 { 0x0c } else { 0x1c };
                reads += 1;
                v
            },
            |off, v| writes.push((off, v)),
            |cond| {
                let _ = cond();
                false
            },
        );
        assert_eq!(res, Err(ErotGrantError::Timeout(0x1c)));
        assert_eq!(writes, vec![(NV_PBUS_SW_GLOBAL_EROT_GRANT, 0x1c)]);

        // 5. Initial bus loss (0xffff_ffff) or PRI error (0xbadf_0001) fails closed.
        for bad in [u32::MAX, 0xbadf_0001] {
            let mut writes = Vec::new();
            let res = request_ad10x_erot_grant(
                |_| bad,
                |off, v| writes.push((off, v)),
                |_| panic!("poll must not run on initial PRI fault"),
            );
            assert_eq!(res, Err(ErotGrantError::PriFault(bad)));
            assert!(writes.is_empty());
        }

        // 6. Bus loss during poll fails closed (must not interpret 0xffff_ffff as ALLOW=1).
        let mut first = true;
        let res = request_ad10x_erot_grant(
            |_| {
                if first {
                    first = false;
                    0x0c
                } else {
                    u32::MAX
                }
            },
            |_, _| {},
            |cond| cond(),
        );
        assert_eq!(res, Err(ErotGrantError::PriFault(u32::MAX)));
    }

    #[test]
    fn ad10x_erot_grant_wired_chips_are_the_stock_ad102_set() {
        for chip_id in [0x192, 0x193, 0x194, 0x196, 0x197] {
            assert!(ad10x_erot_grant_wired(chip_id), "{chip_id:#x}");
        }
        // AD105 and the other chips are not wired in stock `g_kernel_bif_nvoc.c:996`.
        for chip_id in [0x195, 0x198, 0x172, 0x177, 0x1a0] {
            assert!(!ad10x_erot_grant_wired(chip_id), "{chip_id:#x}");
        }
    }
}

#[cfg(test)]
#[path = "ga10x_gsp_bar1_tests.rs"]
mod bar1_tests;
