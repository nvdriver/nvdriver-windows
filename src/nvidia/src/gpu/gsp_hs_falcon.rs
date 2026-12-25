//! Clean-room GA102/GA104/GA106/Ampere+ GSP-RM HS Falcon execution, RSA-3K signature patching,
//! and VBIOS FWSEC-FRTS / FWSEC-SB extraction & DMEMMAPPER patching.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_hs_falcon.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).
//! Contains ZERO proprietary binaries or firmware blobs; signed firmware is read from the host
//! system at runtime.

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

#[inline]
fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn wr_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// BAR0 fuse registers (`kgspIsDebugModeEnabled_GA100`, `kgspReadUcodeFuseVersion_GA100`,
/// `ksec2ReadUcodeFuseVersion_GA100`).
pub const NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS: u32 = 0x0082_074c;
pub const NV_FUSE_OPT_FPF_GSP_UCODE_BASE: u32 = 0x0082_41bc; // UCODE1 = 0x8241c0
pub const NV_FUSE_OPT_FPF_SEC2_UCODE_BASE: u32 = 0x0082_413c; // UCODE1 = 0x824140
/// `NV_PGC6_BSI_SECURE_SCRATCH_14` bit 26 (`_kgspIsReloadCompleted`).
pub const NV_PGC6_BSI_SECURE_SCRATCH_14: u32 = 0x0011_80f8;
pub const NV_PGC6_BSI_SECURE_SCRATCH_14_RELOAD_DONE: u32 = 1 << 26;
/// `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (`kmemsysReadUsableFbSize_GP102`).
pub const NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE: u32 = 0x0010_0ce0;

/// Falcon engine register window configuration (`ksec2ConfigureFalcon_TU102` / `kgspConfigureFalcon_GA102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FalconRegs {
    pub reg_base: u32,
    pub reg_base2: u32,
    pub fbif_base: u32,
}

impl FalconRegs {
    /// GA102/GA104/GA106 SEC2 Falcon (`0x840000`, `0x841000`, `0x840600`).
    pub const GA102_SEC2: Self = Self {
        reg_base: 0x0084_0000,
        reg_base2: 0x0084_1000,
        fbif_base: 0x0084_0600,
    };

    /// GA102/GA104/GA106 GSP Falcon/RISC-V (`0x110000`, `0x111000`, `0x110600`).
    pub const GA102_GSP: Self = Self {
        reg_base: 0x0011_0000,
        reg_base2: 0x0011_1000,
        fbif_base: 0x0011_0600,
    };
}

/// Falcon register offsets relative to `reg_base` / `reg_base2` / `fbif_base`.
pub mod flcn_off {
    pub const MAILBOX0: u32 = 0x040;
    pub const MAILBOX1: u32 = 0x044;
    pub const FALCON_RM: u32 = 0x084;
    pub const HWCFG2: u32 = 0x0f4;
    pub const CPUCTL: u32 = 0x100;
    pub const BOOTVEC: u32 = 0x104;
    pub const DMACTL: u32 = 0x10c;
    pub const DMATRFBASE: u32 = 0x110;
    pub const DMATRFMOFFS: u32 = 0x114;
    pub const DMATRFCMD: u32 = 0x118;
    pub const DMATRFFBOFFS: u32 = 0x11c;
    pub const DMATRFBASE1: u32 = 0x128;
    pub const CPUCTL_ALIAS: u32 = 0x130;
    pub const ENGINE: u32 = 0x3c0;

    // `reg_base2` (`NV_FALCON2_*_BASE` at `+0x1000`) offsets:
    pub const BROM_MOD_SEL: u32 = 0x180;
    pub const BROM_CURR_UCODE_ID: u32 = 0x198;
    pub const BROM_ENGIDMASK: u32 = 0x19c;
    pub const BROM_PARAADDR0: u32 = 0x210;
    pub const RISCV_CPUCTL: u32 = 0x388;
    pub const RISCV_BCR_CTRL: u32 = 0x668;

    // `fbif_base` offsets:
    pub const FBIF_TRANSCFG0: u32 = 0x000;
    pub const FBIF_CTL: u32 = 0x024;

    // Register bitfields:
    pub const CPUCTL_STARTCPU: u32 = 1 << 1;
    pub const CPUCTL_HALTED: u32 = 1 << 4;
    pub const CPUCTL_ALIAS_EN: u32 = 1 << 6;
    pub const HWCFG2_RISCV: u32 = 1 << 10;
    pub const HWCFG2_MEM_SCRUBBING: u32 = 1 << 12;
    pub const HWCFG2_RESET_READY: u32 = 1 << 31;
    pub const DMATRFCMD_FULL: u32 = 1 << 0;
    pub const DMATRFCMD_IDLE: u32 = 1 << 1;
    pub const DMATRFCMD_IMEM_SEC_256B: u32 = 0x0000_0614;
    pub const DMATRFCMD_DMEM_256B: u32 = 0x0000_0600;
    pub const DMATRFCMD_DMEM_SET_DMTAG_256B: u32 = 0x0001_0600;
    pub const MOD_SEL_RSA3K: u32 = 1;
    pub const RISCV_CPUCTL_ACTIVE_STAT: u32 = 1 << 7;
    pub const RISCV_BCR_CTRL_VALID: u32 = 1 << 0;
    pub const RISCV_BCR_CTRL_CORE_SELECT_RISCV: u32 = 1 << 4;
    pub const RISCV_BCR_CTRL_BRFETCH: u32 = 1 << 8;
}

/// 36-byte (`9 * u32`) Booter HS ucode layout header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BooterHeader {
    pub os_code_offset: u32,
    pub os_code_size: u32,
    pub os_data_offset: u32,
    pub os_data_size: u32,
    pub num_apps: u32,
    pub app_code_offset: u32,
    pub app_code_size: u32,
    pub app_data_offset: u32,
    pub app_data_size: u32,
}

impl BooterHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, NvStatus> {
        if bytes.len() < 36 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let h = Self {
            os_code_offset: rd_u32(bytes, 0x00),
            os_code_size: rd_u32(bytes, 0x04),
            os_data_offset: rd_u32(bytes, 0x08),
            os_data_size: rd_u32(bytes, 0x0c),
            num_apps: rd_u32(bytes, 0x10),
            app_code_offset: rd_u32(bytes, 0x14),
            app_code_size: rd_u32(bytes, 0x18),
            app_data_offset: rd_u32(bytes, 0x1c),
            app_data_size: rd_u32(bytes, 0x20),
        };
        if h.num_apps != 1 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(h)
    }
}

/// 12-byte (`3 * u32`) Booter patch metadata (`fuse_ver`, `engine_id`, `ucode_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BooterPatchMeta {
    pub fuse_ver: u32,
    pub engine_id: u32,
    pub ucode_id: u32,
}

impl BooterPatchMeta {
    pub fn parse(bytes: &[u8]) -> Result<Self, NvStatus> {
        if bytes.len() < 12 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(Self {
            fuse_ver: rd_u32(bytes, 0x00),
            engine_id: rd_u32(bytes, 0x04),
            ucode_id: rd_u32(bytes, 0x08),
        })
    }
}

/// Returns `true` when GA100/GA102/GA104/GA106 debug-fused silicon is detected.
pub fn is_debug_mode_ga100(io: &impl MmioAccess) -> bool {
    (io.read32(NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS) & 1) == 0
}

fn decode_fpf_fuse_version(reg: u32) -> u32 {
    if reg == 0 {
        0
    } else {
        32 - reg.leading_zeros()
    }
}

/// Reads GSP HS ucode fuse version for `ucode_id` in `1..=16` (`kgspReadUcodeFuseVersion_GA100`).
pub fn read_gsp_ucode_fuse_version_ga100(io: &impl MmioAccess, ucode_id: u32) -> u32 {
    if !(1..=16).contains(&ucode_id) {
        return 0;
    }
    decode_fpf_fuse_version(io.read32(NV_FUSE_OPT_FPF_GSP_UCODE_BASE + ucode_id * 4))
}

/// Reads SEC2 HS ucode fuse version for `ucode_id` in `1..=16` (`ksec2ReadUcodeFuseVersion_GA100`).
pub fn read_sec2_ucode_fuse_version_ga100(io: &impl MmioAccess, ucode_id: u32) -> u32 {
    if !(1..=16).contains(&ucode_id) {
        return 0;
    }
    decode_fpf_fuse_version(io.read32(NV_FUSE_OPT_FPF_SEC2_UCODE_BASE + ucode_id * 4))
}

/// Patches the matching RSA-3K signature into a mutable copy of a Booter HS image,
/// matching `s_patchBooterUcodeSignature` (`num_sigs > 1 -> idx = (num_sigs - 1) - fuse_ver`).
pub fn patch_booter_signature(
    image: &mut [u8],
    sigs: &[u8],
    num_sigs: u32,
    patch_loc: u32,
    fuse_ver: u32,
) -> Result<usize, NvStatus> {
    if num_sigs == 0 || sigs.is_empty() || !(sigs.len() as u32).is_multiple_of(num_sigs) {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let sig_size = sigs.len() / (num_sigs as usize);
    let loc = patch_loc as usize;
    if loc >= image.len() || image.len() - loc < sig_size {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let sig_idx = if num_sigs == 1 {
        0usize
    } else {
        let max_idx = num_sigs - 1;
        if fuse_ver > max_idx {
            return Err(NvStatus(0x5b)); // NV_ERR_INVALID_LIMIT
        }
        (max_idx - fuse_ver) as usize
    };
    let src_off = sig_idx * sig_size;
    image[loc..loc + sig_size].copy_from_slice(&sigs[src_off..src_off + sig_size]);
    Ok(sig_size)
}

/// Parameters for executing a GA102/GA104/GA106 RSA-3K HS Falcon ucode (`kgspExecuteHsFalcon_GA102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HsFalconExecParams {
    pub image_dma: u64,
    pub imem_off: u32,
    pub imem_size: u32,
    pub imem_pa: u32,
    pub imem_va: u32,
    pub dmem_off: u32,
    pub dmem_size: u32,
    pub dmem_pa: u32,
    pub dmem_va: u32,
    pub pkc_data_offset: u32,
    pub engine_id_mask: u32,
    pub ucode_id: u8,
    pub mailbox0_in: u32,
    pub mailbox1_in: u32,
    pub max_poll_iters: u32,
}

impl HsFalconExecParams {
    pub const fn from_booter(
        image_dma: u64,
        hdr: &BooterHeader,
        meta: &BooterPatchMeta,
        patch_loc: u32,
        mailbox0_in: u32,
        mailbox1_in: u32,
    ) -> Self {
        Self {
            image_dma,
            imem_off: hdr.app_code_offset,
            imem_size: hdr.app_code_size,
            imem_pa: 0,
            imem_va: hdr.app_code_offset,
            dmem_off: hdr.os_data_offset,
            dmem_size: hdr.os_data_size,
            dmem_pa: 0,
            dmem_va: u32::MAX,
            pkc_data_offset: patch_loc.saturating_sub(hdr.os_data_offset),
            engine_id_mask: meta.engine_id,
            ucode_id: meta.ucode_id as u8,
            mailbox0_in,
            mailbox1_in,
            max_poll_iters: 200_000,
        }
    }
}

/// Post-halt mailbox values from [`execute_hs_falcon_ga102`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HsFalconOutcome {
    pub mailbox0: u32,
    pub mailbox1: u32,
}

#[inline(never)]
fn reset_falcon_hw_common_ga102(
    io: &mut impl MmioAccess,
    regs: FalconRegs,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    for _ in 0..150u32 {
        if (io.read32(regs.reg_base + flcn_off::HWCFG2) & flcn_off::HWCFG2_RESET_READY) != 0 {
            break;
        }
        delay_us(1);
    }
    let eng_reg = regs.reg_base + flcn_off::ENGINE;
    let eng = io.read32(eng_reg);
    io.write32(eng_reg, eng | 1);
    for _ in 0..10u32 {
        let _ = io.read32(eng_reg);
    }
    let eng2 = io.read32(eng_reg);
    io.write32(eng_reg, eng2 & !1);
    for _ in 0..10u32 {
        let _ = io.read32(eng_reg);
    }
    let polls = max_polls.max(1);
    for _ in 0..polls {
        if (io.read32(regs.reg_base + flcn_off::HWCFG2) & flcn_off::HWCFG2_MEM_SCRUBBING) == 0 {
            return Ok(());
        }
        delay_us(1);
    }
    Err(NvStatus::TIMEOUT)
}

/// Resets a GA10x Falcon into Falcon core mode (`kflcnReset_TU102` / `kflcnSwitchToFalcon_GA102`).
#[inline(never)]
pub fn reset_falcon_ga102(
    io: &mut impl MmioAccess,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    reset_falcon_hw_common_ga102(io, regs, max_polls, &mut delay_us)?;
    if (io.read32(regs.reg_base + flcn_off::HWCFG2) & flcn_off::HWCFG2_RISCV) != 0 {
        let bcr_reg = regs.reg_base2 + flcn_off::RISCV_BCR_CTRL;
        if (io.read32(bcr_reg) & flcn_off::RISCV_BCR_CTRL_CORE_SELECT_RISCV) != 0 {
            io.write32(bcr_reg, 0);
            let polls = max_polls.max(1);
            let mut valid = false;
            for _ in 0..polls {
                if (io.read32(bcr_reg) & flcn_off::RISCV_BCR_CTRL_VALID) != 0 {
                    valid = true;
                    break;
                }
                delay_us(1);
            }
            if !valid {
                return Err(NvStatus::TIMEOUT);
            }
        }
    }
    let chip_id0 = io.read32(0);
    io.write32(regs.reg_base + flcn_off::FALCON_RM, chip_id0);
    Ok(())
}

/// Resets a GA10x Falcon into RISC-V BootROM mode (`kflcnResetIntoRiscv_GA102`).
#[inline(never)]
pub fn reset_into_riscv_ga102(
    io: &mut impl MmioAccess,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    reset_falcon_hw_common_ga102(io, regs, max_polls, &mut delay_us)?;
    let bcr_val = flcn_off::RISCV_BCR_CTRL_VALID
        | flcn_off::RISCV_BCR_CTRL_CORE_SELECT_RISCV
        | flcn_off::RISCV_BCR_CTRL_BRFETCH;
    io.write32(regs.reg_base2 + flcn_off::RISCV_BCR_CTRL, bcr_val);
    Ok(())
}

/// Returns `true` when the GA10x RISC-V core is active (`kflcnIsRiscvActive_GA102`).
pub fn is_riscv_active_ga102(io: &impl MmioAccess, regs: FalconRegs) -> bool {
    (io.read32(regs.reg_base2 + flcn_off::RISCV_CPUCTL) & flcn_off::RISCV_CPUCTL_ACTIVE_STAT) != 0
}

#[inline(never)]
fn wait_dmatrf(
    io: &impl MmioAccess,
    regs: FalconRegs,
    wait_idle: bool,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    let polls = max_polls.max(1);
    for _ in 0..polls {
        let v = io.read32(regs.reg_base + flcn_off::DMATRFCMD);
        if wait_idle {
            if (v & flcn_off::DMATRFCMD_IDLE) != 0 {
                return Ok(());
            }
        } else if (v & flcn_off::DMATRFCMD_FULL) == 0 {
            return Ok(());
        }
        delay_us(1);
    }
    Err(NvStatus::TIMEOUT)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn dma_transfer_ga102(
    io: &mut impl MmioAccess,
    regs: FalconRegs,
    mem_offset: u32,
    fb_offset: u32,
    size: u32,
    phys_base: u64,
    cmd: u32,
    max_polls: u32,
    delay_us: &mut impl FnMut(u32),
) -> Result<(), NvStatus> {
    if size.checked_add(0xff).is_none() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    wait_dmatrf(io, regs, false, max_polls, delay_us)?;
    io.write32(
        regs.reg_base + flcn_off::DMATRFBASE,
        (phys_base >> 8) as u32,
    );
    io.write32(
        regs.reg_base + flcn_off::DMATRFBASE1,
        ((phys_base >> 40) & 0x1ff) as u32,
    );
    let mut pos = 0u32;
    while pos < size {
        wait_dmatrf(io, regs, false, max_polls, delay_us)?;
        io.write32(
            regs.reg_base + flcn_off::DMATRFMOFFS,
            mem_offset.wrapping_add(pos) & 0x00ff_ffff,
        );
        io.write32(
            regs.reg_base + flcn_off::DMATRFFBOFFS,
            fb_offset.wrapping_add(pos),
        );
        io.write32(regs.reg_base + flcn_off::DMATRFCMD, cmd);
        pos = pos.checked_add(0x100).ok_or(NvStatus::INVALID_ARGUMENT)?;
    }
    wait_dmatrf(io, regs, true, max_polls, delay_us)
}

/// Starts a Falcon CPU (`kflcnStartCpu_TU102`).
pub fn start_falcon_cpu_tu102(io: &mut impl MmioAccess, regs: FalconRegs) {
    let cpuctl = io.read32(regs.reg_base + flcn_off::CPUCTL);
    let reg = if (cpuctl & flcn_off::CPUCTL_ALIAS_EN) != 0 {
        regs.reg_base + flcn_off::CPUCTL_ALIAS
    } else {
        regs.reg_base + flcn_off::CPUCTL
    };
    io.write32(reg, flcn_off::CPUCTL_STARTCPU);
}

/// Polls `CPUCTL` bit 4 (`HALTED`) until set (`kflcnWaitForHalt`).
#[inline(never)]
pub fn wait_falcon_halt(
    io: &impl MmioAccess,
    regs: FalconRegs,
    max_polls: u32,
    mut delay_us: impl FnMut(u32),
) -> Result<(), NvStatus> {
    let polls = max_polls.max(1);
    for _ in 0..polls {
        if (io.read32(regs.reg_base + flcn_off::CPUCTL) & flcn_off::CPUCTL_HALTED) != 0 {
            return Ok(());
        }
        delay_us(10);
    }
    Err(NvStatus::TIMEOUT)
}

/// Executes an RSA-3K HS Falcon binary on GA102/GA104/GA106 SEC2 or GSP (`kgspExecuteHsFalcon_GA102`),
/// restoring FBIF registers cleanly on both success and failure.
#[inline(never)]
pub fn execute_hs_falcon_ga102(
    io: &mut impl MmioAccess,
    regs: FalconRegs,
    params: &HsFalconExecParams,
    mut delay_us: impl FnMut(u32),
) -> Result<HsFalconOutcome, NvStatus> {
    reset_falcon_ga102(io, regs, params.max_poll_iters, &mut delay_us)?;
    let fbif_ctl_reg = regs.fbif_base + flcn_off::FBIF_CTL;
    let transcfg_reg = regs.fbif_base + flcn_off::FBIF_TRANSCFG0;
    let saved_fbif_ctl = io.read32(fbif_ctl_reg);
    let saved_transcfg = io.read32(transcfg_reg);
    io.write32(fbif_ctl_reg, saved_fbif_ctl | (1 << 7));
    io.write32(transcfg_reg, (saved_transcfg & !7) | 5);
    io.write32(regs.reg_base + flcn_off::DMACTL, 0);

    let imem_base = params
        .image_dma
        .wrapping_add(u64::from(params.imem_off))
        .wrapping_sub(u64::from(params.imem_va));
    let (dmem_cmd, dmem_fb_off, dmem_base) = if params.dmem_va == u32::MAX {
        (
            flcn_off::DMATRFCMD_DMEM_256B,
            0u32,
            params.image_dma.wrapping_add(u64::from(params.dmem_off)),
        )
    } else {
        (
            flcn_off::DMATRFCMD_DMEM_SET_DMTAG_256B,
            params.dmem_va,
            params
                .image_dma
                .wrapping_add(u64::from(params.dmem_off))
                .wrapping_sub(u64::from(params.dmem_va)),
        )
    };

    let run = (|| -> Result<(), NvStatus> {
        dma_transfer_ga102(
            io,
            regs,
            params.imem_pa,
            params.imem_va,
            params.imem_size,
            imem_base,
            flcn_off::DMATRFCMD_IMEM_SEC_256B,
            params.max_poll_iters,
            &mut delay_us,
        )?;
        dma_transfer_ga102(
            io,
            regs,
            params.dmem_pa,
            dmem_fb_off,
            params.dmem_size,
            dmem_base,
            dmem_cmd,
            params.max_poll_iters,
            &mut delay_us,
        )?;
        io.write32(
            regs.reg_base2 + flcn_off::BROM_PARAADDR0,
            params.pkc_data_offset,
        );
        io.write32(
            regs.reg_base2 + flcn_off::BROM_ENGIDMASK,
            params.engine_id_mask,
        );
        io.write32(
            regs.reg_base2 + flcn_off::BROM_CURR_UCODE_ID,
            u32::from(params.ucode_id),
        );
        io.write32(
            regs.reg_base2 + flcn_off::BROM_MOD_SEL,
            flcn_off::MOD_SEL_RSA3K,
        );
        io.write32(regs.reg_base + flcn_off::BOOTVEC, params.imem_va);
        io.write32(regs.reg_base + flcn_off::MAILBOX0, params.mailbox0_in);
        io.write32(regs.reg_base + flcn_off::MAILBOX1, params.mailbox1_in);
        start_falcon_cpu_tu102(io, regs);
        wait_falcon_halt(io, regs, params.max_poll_iters, &mut delay_us)
    })();

    if let Err(err) = run {
        let _ = reset_falcon_ga102(io, regs, params.max_poll_iters, &mut delay_us);
        io.write32(transcfg_reg, saved_transcfg);
        io.write32(fbif_ctl_reg, saved_fbif_ctl);
        return Err(err);
    }

    let outcome = HsFalconOutcome {
        mailbox0: io.read32(regs.reg_base + flcn_off::MAILBOX0),
        mailbox1: io.read32(regs.reg_base + flcn_off::MAILBOX1),
    };
    io.write32(transcfg_reg, saved_transcfg);
    io.write32(fbif_ctl_reg, saved_fbif_ctl);
    Ok(outcome)
}

/// Parsed GA10x VBIOS FWSEC (`FALCON_UCODE_DESC_V3_44`) descriptor & payload offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FwsecVbiosDesc {
    pub desc_offset: usize,
    pub sig_count: u8,
    pub sig_versions: u16,
    pub ucode_id: u8,
    pub engine_id_mask: u16,
    pub pkc_data_offset: u32,
    pub interface_offset: u32,
    pub imem_phys_base: u32,
    pub imem_load_size: u32,
    pub imem_virt_base: u32,
    pub dmem_phys_base: u32,
    pub dmem_load_size: u32,
    pub image_offset: usize,
    pub image_size: usize,
    pub sigs_offset: usize,
    pub sig_entry_size: usize,
}

/// Decodes usable VRAM size in bytes from `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (`0x100ce0`),
/// matching `kmemsysReadUsableFbSize_GP102`.
pub const fn decode_usable_fb_size_gp102(local_mem_range: u32) -> u64 {
    let lower_mag = ((local_mem_range >> 4) & 0x3f) as u64;
    let lower_scale = (local_mem_range & 0x0f) + 20;
    let mut bytes = lower_mag << lower_scale;
    if (local_mem_range & (1 << 30)) != 0 {
        bytes = (bytes & !0xf) - (bytes >> 4);
    }
    bytes
}

/// Scans a raw VBIOS ROM image for the GA102/GA104/GA106 FWSEC (`AppID = 0x85` or `0x05`,
/// `V3_44`) ucode via PCI Expansion ROM (`PCIR`/`NPDS`/`RGIS` + `NPDE`) + BIT `FALCON_DATA`
/// (`0x70`) + `FalconUcodeTable`.
#[inline(never)]
pub fn parse_fwsec_from_vbios(vbios: &[u8]) -> Result<FwsecVbiosDesc, NvStatus> {
    if vbios.len() < 0x100 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let sig0 = rd_u16(vbios, 0);
    if sig0 != 0xaa55 && sig0 != 0x4e56 && sig0 != 0xbb77 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let mut off = 0usize;
    let mut e0_off = 0usize;
    let mut first_x86_size = 0usize;
    let mut img0_end = vbios.len();
    for img_idx in 0..16 {
        if off + 0x1c > vbios.len() {
            break;
        }
        let pcir_rel = usize::from(rd_u16(vbios, off + 0x18));
        let pcir = off.saturating_add(pcir_rel);
        if pcir + 0x18 > vbios.len() {
            break;
        }
        let sig = rd_u32(vbios, pcir);
        if sig != 0x5249_4350 && sig != 0x5344_504e && sig != 0x5349_4752 {
            break;
        }
        let mut last_img = (vbios[pcir + 0x15] >> 7) & 1;
        let mut img_blocks = rd_u16(vbios, pcir + 0x10);
        let pcir_len = usize::from(rd_u16(vbios, pcir + 0x0a));

        let npde = (pcir + pcir_len + 0xf) & !0xf;
        if npde + 0x0a <= vbios.len() && rd_u32(vbios, npde) == 0x4544_504e {
            let npde_rev = rd_u16(vbios, npde + 4);
            if npde_rev == 0x0100 || npde_rev == 0x0101 {
                let npde_len = rd_u16(vbios, npde + 6);
                let npde_sub = rd_u16(vbios, npde + 8);
                if npde_len > 0x0a && npde + 0x0b <= vbios.len() {
                    last_img = (vbios[npde + 0x0a] >> 7) & 1;
                    img_blocks = npde_sub;
                } else {
                    if img_blocks > npde_sub {
                        last_img = 0;
                    }
                    img_blocks = npde_sub;
                }
            }
        }

        let code_type = vbios[pcir + 0x14];
        let img_len = usize::from(img_blocks) << 9;
        if img_idx == 0 {
            img0_end = (off + img_len).min(vbios.len());
        }
        if e0_off == 0 && code_type == 0xe0 {
            e0_off = off;
        } else if first_x86_size == 0 && code_type == 0x00 {
            first_x86_size = img_len;
        }
        if img_len == 0 || last_img != 0 {
            break;
        }
        off = off.saturating_add(img_len);
    }
    let expansion_rom_off = if e0_off != 0 && first_x86_size != 0 && e0_off >= first_x86_size {
        e0_off - first_x86_size
    } else {
        0
    };

    let mut bit_off = None;
    let scan_end = img0_end.saturating_sub(12);
    let mut p = 0usize;
    while p <= scan_end {
        if vbios[p] == 0xff
            && vbios[p + 1] == 0xb8
            && vbios[p + 2] == b'B'
            && vbios[p + 3] == b'I'
            && vbios[p + 4] == b'T'
            && vbios[p + 5] == 0
        {
            bit_off = Some(p);
            break;
        }
        p += 1;
    }
    let bit = bit_off.ok_or(NvStatus::INVALID_ARGUMENT)?;
    let hdr_size = usize::from(vbios[bit + 8]);
    let tok_size = usize::from(vbios[bit + 9]);
    let tok_entries = usize::from(vbios[bit + 10]);
    if tok_size < 6 || bit + hdr_size + tok_entries * tok_size > vbios.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let mut falcon_data_ptr: Option<usize> = None;
    for i in 0..tok_entries {
        let t = bit + hdr_size + i * tok_size;
        let id = vbios[t];
        let data_size = usize::from(rd_u16(vbios, t + 2));
        let data_ptr = usize::from(rd_u16(vbios, t + 4));
        if id == 0x70 && data_size >= 4 && data_ptr + 4 <= vbios.len() {
            falcon_data_ptr = Some(rd_u32(vbios, data_ptr) as usize);
            break;
        }
    }
    let ucode_table_rel = falcon_data_ptr.ok_or(NvStatus::INVALID_ARGUMENT)?;
    let ucode_table = expansion_rom_off
        .checked_add(ucode_table_rel)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if ucode_table + 6 > vbios.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let tbl_hdr_sz = usize::from(vbios[ucode_table + 1]);
    let entry_sz = usize::from(vbios[ucode_table + 2]);
    let entry_cnt = usize::from(vbios[ucode_table + 3]);
    if entry_sz < 6 || ucode_table + tbl_hdr_sz + entry_cnt * entry_sz > vbios.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let mut fwsec_desc_rel: Option<usize> = None;
    for i in 0..entry_cnt {
        let e = ucode_table + tbl_hdr_sz + i * entry_sz;
        let app_id = vbios[e];
        if app_id == 0x85 || app_id == 0x05 {
            let rel = rd_u32(vbios, e + 2) as usize;
            let Some(d) = expansion_rom_off.checked_add(rel) else {
                continue;
            };
            if d.checked_add(44).is_none_or(|end| end > vbios.len()) {
                continue;
            }
            let hdr = rd_u32(vbios, d);
            if (hdr & 1) == 0 || ((hdr >> 8) & 0xff) != 3 || (hdr >> 16) < 44 {
                continue;
            }
            fwsec_desc_rel = Some(rel);
            if app_id == 0x85 {
                break;
            }
        }
    }
    let desc_off = expansion_rom_off
        .checked_add(fwsec_desc_rel.ok_or(NvStatus::INVALID_ARGUMENT)?)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if desc_off + 44 > vbios.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let v_desc = rd_u32(vbios, desc_off);
    let flags_ver = (v_desc & 0xff) as u8;
    let desc_ver = ((v_desc >> 8) & 0xff) as u8;
    let desc_sz = ((v_desc >> 16) & 0xffff) as usize;
    if (flags_ver & 1) == 0 || desc_ver != 3 || desc_sz < 44 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let stored_size = rd_u32(vbios, desc_off + 0x04) as usize;
    let pkc_data_offset = rd_u32(vbios, desc_off + 0x08);
    let interface_offset = rd_u32(vbios, desc_off + 0x0c);
    let imem_phys_base = rd_u32(vbios, desc_off + 0x10);
    let imem_load_size = rd_u32(vbios, desc_off + 0x14);
    let imem_virt_base = rd_u32(vbios, desc_off + 0x18);
    let dmem_phys_base = rd_u32(vbios, desc_off + 0x1c);
    let dmem_load_size = rd_u32(vbios, desc_off + 0x20);
    let engine_id_mask = rd_u16(vbios, desc_off + 0x24);
    let ucode_id = vbios[desc_off + 0x26];
    let sig_count = vbios[desc_off + 0x27];
    let sig_versions = rd_u16(vbios, desc_off + 0x28);

    let sig_entry_size = 384usize;
    let sigs_offset = desc_off + 44;
    let sigs_total = desc_sz - 44;
    let image_offset = desc_off + desc_sz;
    let aligned_size = (stored_size + 0xff) & !0xff;
    if sigs_total < usize::from(sig_count) * sig_entry_size
        || (imem_load_size & 0xff) != 0
        || image_offset + aligned_size > vbios.len()
        || (imem_load_size as usize) + (dmem_load_size as usize) > aligned_size
    {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    Ok(FwsecVbiosDesc {
        desc_offset: desc_off,
        sig_count,
        sig_versions,
        ucode_id,
        engine_id_mask,
        pkc_data_offset,
        interface_offset,
        imem_phys_base,
        imem_load_size,
        imem_virt_base,
        dmem_phys_base,
        dmem_load_size,
        image_offset,
        image_size: aligned_size,
        sigs_offset,
        sig_entry_size,
    })
}

/// Patches the RSA-3K signature AND `DMEMMAPPER` command into a mutable copy of the FWSEC
/// ucode image (`frts = Some((frts_offset, frts_size))` -> `FWSEC-FRTS` `0x15`, `None` -> `FWSEC-SB` `0x19`).
#[inline(never)]
pub fn patch_fwsec_image(
    fwsec_img: &mut [u8],
    vbios: &[u8],
    desc: &FwsecVbiosDesc,
    fuse_ver: u32,
    frts: Option<(u64, u64)>,
) -> Result<(), NvStatus> {
    let imem_sz = desc.imem_load_size as usize;
    let dmem_sz = desc.dmem_load_size as usize;
    let img_end = imem_sz
        .checked_add(dmem_sz)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if fwsec_img.len() < img_end {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let dmem = &mut fwsec_img[imem_sz..img_end];

    if fuse_ver >= 16 {
        return Err(NvStatus(0x5b));
    }
    let bit = 1u16 << fuse_ver;
    if (desc.sig_versions & bit) == 0 {
        return Err(NvStatus(0x5b));
    }
    let sig_idx = (desc.sig_versions & (bit - 1)).count_ones() as usize;
    if sig_idx >= usize::from(desc.sig_count) {
        return Err(NvStatus(0x5b));
    }
    let src_sig_off = desc
        .sigs_offset
        .checked_add(
            sig_idx
                .checked_mul(desc.sig_entry_size)
                .ok_or(NvStatus::INVALID_ARGUMENT)?,
        )
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    let pkc_off = desc.pkc_data_offset as usize;
    let pkc_end = pkc_off
        .checked_add(desc.sig_entry_size)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    let src_end = src_sig_off
        .checked_add(desc.sig_entry_size)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if pkc_end > dmem.len() || src_end > vbios.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    dmem[pkc_off..pkc_end].copy_from_slice(&vbios[src_sig_off..src_end]);

    let if_off = desc.interface_offset as usize;
    if if_off.checked_add(4).is_none_or(|end| end > dmem.len()) {
        return Err(NvStatus(0x37));
    }
    let count = usize::from(dmem[if_off + 3]);
    let if_end = if_off
        .checked_add(4)
        .and_then(|v| v.checked_add(count.checked_mul(8)?))
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if count < 2 || if_end > dmem.len() {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let mut dmap_off: Option<usize> = None;
    for i in 0..count {
        let e = if_off + 4 + i * 8;
        if rd_u32(dmem, e) == 4 {
            dmap_off = Some(rd_u32(dmem, e + 4) as usize);
        }
    }
    let dmap = dmap_off.ok_or(NvStatus(0x37))?;
    if dmap.checked_add(0x40).is_none_or(|end| end > dmem.len()) {
        return Err(NvStatus(0x37));
    }

    let (init_cmd, payload_bytes) = if frts.is_some() {
        (0x15u32, 0x30usize)
    } else {
        (0x19u32, 0x18usize)
    };
    let init_cmd_off = dmap + 0x2c;
    let cmd_off = rd_u32(dmem, dmap + 0x08) as usize;
    let cmd_end = cmd_off.checked_add(payload_bytes).ok_or(NvStatus(0x37))?;
    let overlaps = |a0: usize, a1: usize, b0: usize, b1: usize| a0 < b1 && b0 < a1;
    if cmd_end > dmem.len()
        || overlaps(cmd_off, cmd_end, init_cmd_off, init_cmd_off + 4)
        || overlaps(cmd_off, cmd_end, pkc_off, pkc_end)
    {
        return Err(NvStatus(0x37));
    }
    wr_u32(dmem, init_cmd_off, init_cmd);
    wr_u32(dmem, cmd_off, 1);
    wr_u32(dmem, cmd_off + 0x04, 0x18);
    wr_u32(dmem, cmd_off + 0x08, 0);
    wr_u32(dmem, cmd_off + 0x0c, 0);
    wr_u32(dmem, cmd_off + 0x10, 0);
    wr_u32(dmem, cmd_off + 0x14, 2);
    if let Some((frts_offset, frts_size)) = frts {
        wr_u32(dmem, cmd_off + 0x18, 1);
        wr_u32(dmem, cmd_off + 0x1c, 0x14);
        wr_u32(dmem, cmd_off + 0x20, (frts_offset >> 12) as u32);
        wr_u32(dmem, cmd_off + 0x24, (frts_size >> 12) as u32);
        wr_u32(dmem, cmd_off + 0x28, 2);
        wr_u32(dmem, cmd_off + 0x2c, 0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;

    struct MockMmio(BTreeMap<u32, u32>);

    impl MmioAccess for MockMmio {
        fn read32(&self, offset: u32) -> u32 {
            self.0.get(&offset).copied().unwrap_or(0)
        }
        fn write32(&mut self, offset: u32, value: u32) {
            let regs = FalconRegs::GA102_SEC2;
            if offset == regs.reg_base + flcn_off::DMATRFCMD {
                // Hardware completes DMA and sets IDLE bit (1 << 1).
                self.0.insert(offset, flcn_off::DMATRFCMD_IDLE);
            } else if offset == regs.reg_base + flcn_off::CPUCTL
                && value == flcn_off::CPUCTL_STARTCPU
            {
                // Hardware executes HS binary and sets HALTED bit (1 << 4).
                self.0.insert(offset, flcn_off::CPUCTL_HALTED);
            } else {
                self.0.insert(offset, value);
            }
        }
    }

    #[test]
    fn usable_fb_size_and_fuse_decoding_match_silicon() {
        // 8 GiB: lower_mag=8, lower_scale=10 (2^30) -> 8 GiB
        assert_eq!(decode_usable_fb_size_gp102((8 << 4) | 10), 8u64 << 30);
        // 12 GiB: lower_mag=12, lower_scale=10 -> 12 GiB
        assert_eq!(decode_usable_fb_size_gp102((12 << 4) | 10), 12u64 << 30);
        // ECC 1/16 reduction bit 30
        assert_eq!(
            decode_usable_fb_size_gp102((1 << 30) | (16 << 4) | 10),
            15u64 << 30
        );

        let mut io = MockMmio(BTreeMap::new());
        io.write32(NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS, 1);
        assert!(!is_debug_mode_ga100(&io));
        io.write32(NV_FUSE_OPT_FPF_GSP_UCODE_BASE + 4, 0b111);
        assert_eq!(read_gsp_ucode_fuse_version_ga100(&io, 1), 3);
        io.write32(NV_FUSE_OPT_FPF_SEC2_UCODE_BASE + 12, 0b11);
        assert_eq!(read_sec2_ucode_fuse_version_ga100(&io, 3), 2);
    }

    #[test]
    fn booter_signature_patch_selects_reverse_fuse_index() {
        let mut img = [0u8; 64];
        let mut sigs = [0u8; 48];
        sigs[0..16].fill(0xaa);
        sigs[16..32].fill(0xbb);
        sigs[32..48].fill(0xcc);
        assert_eq!(patch_booter_signature(&mut img, &sigs, 3, 16, 0), Ok(16));
        assert_eq!(&img[16..32], &[0xcc; 16]);
        assert_eq!(patch_booter_signature(&mut img, &sigs, 3, 16, 2), Ok(16));
        assert_eq!(&img[16..32], &[0xaa; 16]);
        assert_eq!(
            patch_booter_signature(&mut img, &sigs, 3, 16, 3),
            Err(NvStatus(0x5b))
        );
    }

    #[test]
    fn execute_hs_falcon_programs_brom_dma_and_restores_fbif() {
        let regs = FalconRegs::GA102_SEC2;
        let mut io = MockMmio(BTreeMap::new());
        io.write32(
            regs.reg_base + flcn_off::HWCFG2,
            flcn_off::HWCFG2_RESET_READY,
        );
        io.write32(
            regs.reg_base + flcn_off::DMATRFCMD,
            flcn_off::DMATRFCMD_IDLE,
        );
        io.write32(regs.reg_base + flcn_off::CPUCTL, flcn_off::CPUCTL_HALTED);
        io.write32(regs.fbif_base + flcn_off::FBIF_CTL, 0x12);
        io.write32(regs.fbif_base + flcn_off::FBIF_TRANSCFG0, 0x30);
        let params = HsFalconExecParams {
            image_dma: 0x0001_2345_0000,
            imem_off: 0x100,
            imem_size: 0x200,
            imem_pa: 0,
            imem_va: 0x100,
            dmem_off: 0x300,
            dmem_size: 0x100,
            dmem_pa: 0,
            dmem_va: u32::MAX,
            pkc_data_offset: 0x40,
            engine_id_mask: 0x400,
            ucode_id: 3,
            mailbox0_in: 0xfeed_0001,
            mailbox1_in: 0x0000_0002,
            max_poll_iters: 16,
        };
        let out = execute_hs_falcon_ga102(&mut io, regs, &params, |_| {}).unwrap();
        assert_eq!(out.mailbox0, 0xfeed_0001);
        assert_eq!(out.mailbox1, 0x0000_0002);
        assert_eq!(io.read32(regs.reg_base2 + flcn_off::BROM_MOD_SEL), 1);
        assert_eq!(io.read32(regs.reg_base2 + flcn_off::BROM_CURR_UCODE_ID), 3);
        assert_eq!(io.read32(regs.fbif_base + flcn_off::FBIF_CTL), 0x12);
        assert_eq!(io.read32(regs.fbif_base + flcn_off::FBIF_TRANSCFG0), 0x30);
    }
}
