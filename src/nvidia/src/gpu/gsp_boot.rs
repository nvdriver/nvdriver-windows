//! GSP-RM WPR2 metadata (`GspFwWprMeta`), heap sizing (`_nv041332rm`), and DriverStore
//! firmware selection for Turing–Blackwell (`GB202` RTX 5090)–Rubin.
//!
//! Ported directly from `nvdriver/src/nvidia/src/gpu/gsp_boot.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

pub mod arguments;
pub mod attempt;
pub mod launch;
pub mod radix;
pub mod registry;
pub mod request;
pub mod wpr;

use crate::gpu::chip_arch::ArchFamily;
pub use crate::gpu::gsp_rpc::{GspAbiVersion, DEFAULT_GSP_ABI};

pub const GSP_FW_WPR_META_MAGIC: u64 = 0xdc3a_ae21_371a_60b3;
pub const GSP_FW_WPR_META_REVISION: u64 = 1;
pub const GSP_FW_WPR_META_VERIFIED: u64 = 0xa0a0_a0a0_a0a0_a0a0;

pub const GSP_FW_WPR_META_FLAG_BOOST_CLOCKS: u8 = 1 << 0;
pub const GSP_FW_WPR_META_FLAG_SRIOV_ENABLED: u8 = 1 << 2;
pub const GSP_FW_WPR_META_FLAG_MULTI_GPU_NVLE: u8 = 1 << 3;

/// Registry key that turns [`boots_with_boost_clocks`] off with the value `0`
/// (`NV_REG_STR_RM_BOOT_GSPRM_WITH_BOOST_CLOCKS`, `nvrm_registry.h`).
pub const BOOST_CLOCKS_REGKEY: &[u8] = b"RmBootGspRmWithBoostClocks";

/// `bBootGspRmWithBoostClocks` for a Booter boot (`kgspPopulateWprMeta_TU102`, identical across
/// R580, R615, and R620; ports `nvdriver/nvdriver` `ee52b180`, issue `#234`):
/// enabled for Turing, Ampere, and Ada chips unless the registry key is `0` or the board is
/// `10de:20bb` with subsystem `10de:14a1`. IDs are packed as `device << 16 | vendor`.
/// FMC boots (Hopper and later) never set the flag.
pub const fn boots_with_boost_clocks(
    regkey: Option<u32>,
    pci_id: u32,
    pci_subsystem_id: u32,
) -> bool {
    !matches!(regkey, Some(0)) && !(pci_id == 0x20bb_10de && pci_subsystem_id == 0x14a1_10de)
}

pub const DEFAULT_VGA_WORKSPACE_SIZE: u64 = 0x10_0000;
pub const GH100_VGA_WORKSPACE_SIZE: u64 = 0x2_0000;
pub const WPR2_META_GUARD_SIZE: u64 = 0x10_0000;
/// `kpmuReservedMemorySizeGet` (`KernelPmu + 0x120`) on GB202..GB207 in R620 (`621.01`
/// `0x1417e6f76` -> `0x1406a8060`): `0x0090_0000` (9 MiB, 128 KiB-aligned via `0x140327370`).
pub const GB20X_PMU_RESERVED: u64 = 0x0090_0000;
/// Key GSP RISC-V / Falcon & WPR2 MMIO register offsets (`GB202`).
pub const NV_PGSP_FALCON_MAILBOX0: u32 = 0x0011_0040;
pub const NV_PGSP_FALCON_MAILBOX1: u32 = 0x0011_0044;

/// Programs `NV_PGSP_FALCON_MAILBOX0/1` with the 64-bit DMA address of
/// `LibosMemoryRegionInitArgument[]`, matching `_nv041407rm` (`[A]`).
pub fn program_libos_boot_args_addr(
    io: &mut impl super::registers::RegisterIo,
    libos_args_dma: u64,
) -> Result<(), nv_win_abi::NvStatus> {
    io.write32(NV_PGSP_FALCON_MAILBOX0, libos_args_dma as u32)?;
    io.write32(NV_PGSP_FALCON_MAILBOX1, (libos_args_dma >> 32) as u32)?;
    Ok(())
}
pub const NV_PGSP_FALCON_OS: u32 = 0x0011_0080;
pub const NV_PGSP_FALCON_HWCFG2: u32 = 0x0011_00f4;
/// `NV_PGSP_FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN` (bit 13 = `0x2000`, verified in `621.01` `0x140956c2b` `btl $0xd, %eax`).
pub const FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN: u32 = 1 << 13;
pub const NV_PGSP_RISCV_CPUCTL: u32 = 0x0011_1388;
pub const RISCV_CPUCTL_HALTED: u32 = 1 << 4;
pub const RISCV_CPUCTL_ACTIVE: u32 = 1 << 7;
pub const NV_PFB_PRI_MMU_WPR2_ADDR_LO: u32 = 0x001f_a824;
pub const NV_PFB_PRI_MMU_WPR2_ADDR_HI: u32 = 0x001f_a828;

/// `kgspIsWpr2Up_GH100` (`621.01` `0x140955850`): returns `true` when WPR2 is already locked
/// (`NV_PFB_PRI_MMU_WPR2_ADDR_HI >= 0x10`, ignoring PCIe bus-drop `u32::MAX`).
pub fn is_wpr2_up(io: &impl crate::gpu::MmioAccess) -> bool {
    let hi = io.read32(NV_PFB_PRI_MMU_WPR2_ADDR_HI);
    hi != u32::MAX && hi >= 0x10
}

/// `_kgspLockdownReleasedOrFmcError` (`GH100`/`GB202`, verified in `621.01` `0x140956be0..0x140956c3b`):
/// - `Ok(false)` while `MAILBOX0/1` still hold `fmc_args_dma`
/// - `Ok(true)` once `FALCON_HWCFG2.RISCV_BR_PRIV_LOCKDOWN == 0` (even if LibOS3 already overwrote
///   `MAILBOX0/1` with `rmargs_pa + 0xc8` right after handoff)
/// - `Ok(false)` while lockdown is still active and `MAILBOX0 == 0`
/// - `Err(mb0)` when lockdown is still active and `MAILBOX0` reports a non-zero FMC error code.
pub fn poll_gh100_bcr_boot_done(
    io: &impl crate::gpu::MmioAccess,
    fmc_args_dma: u64,
) -> Result<bool, u32> {
    let mb0 = io.read32(NV_PGSP_FALCON_MAILBOX0);
    if mb0 == (fmc_args_dma as u32) {
        let mb1 = io.read32(NV_PGSP_FALCON_MAILBOX1);
        if mb1 == ((fmc_args_dma >> 32) as u32) {
            return Ok(false);
        }
    }
    let hwcfg2 = io.read32(NV_PGSP_FALCON_HWCFG2);
    if (hwcfg2 & FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN) == 0 {
        return Ok(true);
    }
    if mb0 == 0 {
        return Ok(false);
    }
    Err(mb0)
}

/// Returns the Windows DriverStore GSP firmware filename (`%13%\gsp_*.bin`) required for
/// `family`, or `None` for pre-GSP architectures (Maxwell, Pascal, Volta).
pub const fn driver_store_gsp_filename(family: ArchFamily) -> Option<&'static str> {
    match family {
        ArchFamily::Kepler
        | ArchFamily::Maxwell1
        | ArchFamily::Maxwell2
        | ArchFamily::Pascal
        | ArchFamily::Volta => None,
        ArchFamily::Turing => Some("gsp_tu10x.bin"),
        ArchFamily::Ampere
        | ArchFamily::Ada
        | ArchFamily::Hopper
        | ArchFamily::Blackwell1
        | ArchFamily::Blackwell2
        | ArchFamily::Rubin => Some("gsp_ga10x.bin"),
    }
}

/// 256-byte `GspFwWprMeta` handoff structure shared between CPU-RM, Booter/FSP, and GSP-RM.
/// Field offsets match `_nv041392rm` (TU102–AD10x) and `_nv041391rm` (GH100/GB10x/GB20x) + R620 `pagingConfig`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspFwWprMeta {
    pub magic: u64,                         // +0x00
    pub revision: u64,                      // +0x08
    pub sysmem_addr_of_radix3_elf: u64,     // +0x10
    pub size_of_radix3_elf: u64,            // +0x18
    pub sysmem_addr_of_bootloader: u64,     // +0x20
    pub size_of_bootloader: u64,            // +0x28
    pub bootloader_code_offset: u64,        // +0x30
    pub bootloader_data_offset: u64,        // +0x38
    pub bootloader_manifest_offset: u64,    // +0x40
    pub sysmem_addr_of_signature: u64,      // +0x48
    pub size_of_signature: u64,             // +0x50
    pub gsp_fw_rsvd_start: u64,             // +0x58
    pub non_wpr_heap_offset: u64,           // +0x60
    pub non_wpr_heap_size: u64,             // +0x68
    pub gsp_fw_wpr_start: u64,              // +0x70
    pub gsp_fw_heap_offset: u64,            // +0x78
    pub gsp_fw_heap_size: u64,              // +0x80
    pub gsp_fw_offset: u64,                 // +0x88
    pub boot_bin_offset: u64,               // +0x90
    pub frts_offset: u64,                   // +0x98
    pub frts_size: u64,                     // +0xa0
    pub gsp_fw_wpr_end: u64,                // +0xa8
    pub fb_size: u64,                       // +0xb0
    pub vga_workspace_offset: u64,          // +0xb8
    pub vga_workspace_size: u64,            // +0xc0
    pub boot_count: u64,                    // +0xc8
    pub partition_rpc_padding: [u32; 4],    // +0xd0
    pub sysmem_addr_of_crash_report: u64,   // +0xe0
    pub size_of_crash_report: u32,          // +0xe8
    pub ls_ucode_version: u32,              // +0xec
    pub gsp_fw_heap_vf_partition_count: u8, // +0xf0
    pub flags: u8,                          // +0xf1
    pub paging_config: u16,                 // +0xf2
    pub pmu_reserved_size: u32,             // +0xf4
    pub verified: u64,                      // +0xf8
}

const _: () = assert!(core::mem::size_of::<GspFwWprMeta>() == 256);

impl GspFwWprMeta {
    pub const fn zeroed() -> Self {
        Self {
            magic: 0,
            revision: 0,
            sysmem_addr_of_radix3_elf: 0,
            size_of_radix3_elf: 0,
            sysmem_addr_of_bootloader: 0,
            size_of_bootloader: 0,
            bootloader_code_offset: 0,
            bootloader_data_offset: 0,
            bootloader_manifest_offset: 0,
            sysmem_addr_of_signature: 0,
            size_of_signature: 0,
            gsp_fw_rsvd_start: 0,
            non_wpr_heap_offset: 0,
            non_wpr_heap_size: 0,
            gsp_fw_wpr_start: 0,
            gsp_fw_heap_offset: 0,
            gsp_fw_heap_size: 0,
            gsp_fw_offset: 0,
            boot_bin_offset: 0,
            frts_offset: 0,
            frts_size: 0,
            gsp_fw_wpr_end: 0,
            fb_size: 0,
            vga_workspace_offset: 0,
            vga_workspace_size: 0,
            boot_count: 0,
            partition_rpc_padding: [0; 4],
            sysmem_addr_of_crash_report: 0,
            size_of_crash_report: 0,
            ls_ucode_version: 0,
            gsp_fw_heap_vf_partition_count: 0,
            flags: 0,
            paging_config: 0,
            pmu_reserved_size: 0,
            verified: 0,
        }
    }

    pub const fn is_verified(&self) -> bool {
        self.magic == GSP_FW_WPR_META_MAGIC
            && self.revision == GSP_FW_WPR_META_REVISION
            && self.verified == GSP_FW_WPR_META_VERIFIED
    }

    /// Updates `GSP_FW_WPR_META_FLAG_BOOST_CLOCKS` for Booter chips (`Turing`, `Ampere`, `Ada`)
    /// using [`boots_with_boost_clocks`]; FMC boots (`Hopper`, `Blackwell1`, `Blackwell2`, `Rubin`)
    /// and pre-GSP architectures always clear the bit (`#234`).
    pub fn apply_booter_boost_clocks(
        &mut self,
        family: ArchFamily,
        regkey: Option<u32>,
        pci_id: u32,
        pci_subsystem_id: u32,
    ) {
        let is_booter = matches!(
            family,
            ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada
        );
        if is_booter && boots_with_boost_clocks(regkey, pci_id, pci_subsystem_id) {
            self.flags |= GSP_FW_WPR_META_FLAG_BOOST_CLOCKS;
        } else {
            self.flags &= !GSP_FW_WPR_META_FLAG_BOOST_CLOCKS;
        }
    }

    pub fn write_le_bytes(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < 256 {
            return None;
        }
        let put64 = |buf: &mut [u8], off: usize, v: u64| {
            buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
        };
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put64(out, 0x00, self.magic);
        put64(out, 0x08, self.revision);
        put64(out, 0x10, self.sysmem_addr_of_radix3_elf);
        put64(out, 0x18, self.size_of_radix3_elf);
        put64(out, 0x20, self.sysmem_addr_of_bootloader);
        put64(out, 0x28, self.size_of_bootloader);
        put64(out, 0x30, self.bootloader_code_offset);
        put64(out, 0x38, self.bootloader_data_offset);
        put64(out, 0x40, self.bootloader_manifest_offset);
        put64(out, 0x48, self.sysmem_addr_of_signature);
        put64(out, 0x50, self.size_of_signature);
        put64(out, 0x58, self.gsp_fw_rsvd_start);
        put64(out, 0x60, self.non_wpr_heap_offset);
        put64(out, 0x68, self.non_wpr_heap_size);
        put64(out, 0x70, self.gsp_fw_wpr_start);
        put64(out, 0x78, self.gsp_fw_heap_offset);
        put64(out, 0x80, self.gsp_fw_heap_size);
        put64(out, 0x88, self.gsp_fw_offset);
        put64(out, 0x90, self.boot_bin_offset);
        put64(out, 0x98, self.frts_offset);
        put64(out, 0xa0, self.frts_size);
        put64(out, 0xa8, self.gsp_fw_wpr_end);
        put64(out, 0xb0, self.fb_size);
        put64(out, 0xb8, self.vga_workspace_offset);
        put64(out, 0xc0, self.vga_workspace_size);
        put64(out, 0xc8, self.boot_count);
        put32(out, 0xd0, self.partition_rpc_padding[0]);
        put32(out, 0xd4, self.partition_rpc_padding[1]);
        put32(out, 0xd8, self.partition_rpc_padding[2]);
        put32(out, 0xdc, self.partition_rpc_padding[3]);
        put64(out, 0xe0, self.sysmem_addr_of_crash_report);
        put32(out, 0xe8, self.size_of_crash_report);
        put32(out, 0xec, self.ls_ucode_version);
        out[0xf0] = self.gsp_fw_heap_vf_partition_count;
        out[0xf1] = self.flags;
        out[0xf2..0xf4].copy_from_slice(&self.paging_config.to_le_bytes());
        put32(out, 0xf4, self.pmu_reserved_size);
        put64(out, 0xf8, self.verified);
        Some(256)
    }
}

/// One physically contiguous run of 4 KiB pages backing part of a linear buffer (`PageRun`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRun {
    /// Device/physical address of this run's first byte (4 KiB aligned).
    pub dma: u64,
    /// Length in bytes (multiple of 4 KiB).
    pub bytes: u64,
}

impl PageRun {
    pub const fn new(dma: u64, bytes: u64) -> Self {
        Self { dma, bytes }
    }
}

pub fn page_run_bytes(runs: &[PageRun]) -> u64 {
    runs.iter()
        .fold(0u64, |total, run| total.saturating_add(run.bytes))
}

pub fn page_run_address(runs: &[PageRun], page: u64) -> Option<u64> {
    let byte = page.checked_mul(0x1000)?;
    let mut base = 0u64;
    for run in runs {
        if (run.dma & 0xfff) != 0 || (run.bytes & 0xfff) != 0 {
            return None;
        }
        let end = base.checked_add(run.bytes)?;
        if byte < end {
            return run.dma.checked_add(byte - base);
        }
        base = end;
    }
    None
}

/// 3-level Radix3 page-table geometry matching `_nv041234rm` (`kgspCreateRadix3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspRadix3Layout {
    pub num_pages: u64,
    pub lvl0_pages: u64,
    pub lvl1_pages: u64,
    pub lvl2_pages: u64,
    pub pt_bytes: u64,
}

impl GspRadix3Layout {
    pub const fn compute(size_bytes: u64) -> Option<Self> {
        if size_bytes == 0 {
            return None;
        }
        let num_pages = match size_bytes.checked_add(0xfff) {
            Some(n) => n >> 12,
            None => return None,
        };
        let last = num_pages - 1;
        let lvl0_pages = (last >> 27) + 1;
        if lvl0_pages != 1 {
            return None;
        }
        let lvl1_pages = (last >> 18) + 1;
        let lvl2_pages = (last >> 9) + 1;
        let pt_bytes = (lvl0_pages + lvl1_pages + lvl2_pages) * 0x1000;
        Some(Self {
            num_pages,
            lvl0_pages,
            lvl1_pages,
            lvl2_pages,
            pt_bytes,
        })
    }

    pub const fn lvl1_offset(&self) -> u64 {
        self.lvl0_pages * 0x1000
    }

    pub const fn lvl2_offset(&self) -> u64 {
        (self.lvl0_pages + self.lvl1_pages) * 0x1000
    }

    pub const fn data_offset(&self) -> u64 {
        self.pt_bytes
    }

    pub const fn total_bytes(&self) -> u64 {
        self.pt_bytes + self.num_pages * 0x1000
    }

    pub const fn level_offset(&self, level: usize) -> u64 {
        match level {
            0 => 0,
            1 => self.lvl1_offset(),
            _ => self.lvl2_offset(),
        }
    }

    pub const fn level_pages(&self, level: usize) -> u64 {
        match level {
            0 => self.lvl0_pages,
            1 => self.lvl1_pages,
            _ => self.lvl2_pages,
        }
    }

    /// Fills one 4 KiB page-table page from `pte_base_dma` (levels 0..1) and `data_runs` (level 2).
    pub fn pte_page_paged(
        &self,
        level: usize,
        page: u64,
        pte_base_dma: u64,
        data_runs: &[PageRun],
        out: &mut [u8],
    ) -> Option<()> {
        if level > 2 || out.len() != 0x1000 || (pte_base_dma & 0xfff) != 0 {
            return None;
        }
        if page >= self.level_pages(level) {
            return None;
        }
        let (words, _) = out.as_chunks_mut::<8>();
        for word in words {
            *word = core::hint::black_box(0u64).to_le_bytes();
        }
        let (first, count, next_offset) = if level == 2 {
            let first = page * 512;
            let count = self.num_pages.saturating_sub(first).min(512);
            (first, count, self.data_offset())
        } else {
            let first = page * 512;
            let count = self.level_pages(level + 1).saturating_sub(first).min(512);
            (first, count, self.level_offset(level + 1))
        };
        for i in 0..count {
            let addr = if level == 2 {
                page_run_address(data_runs, first + i)?
            } else {
                pte_base_dma
                    .checked_add(next_offset)?
                    .checked_add((first + i) * 0x1000)?
            };
            let at = (i as usize) * 8;
            out[at..at + 8].copy_from_slice(&addr.to_le_bytes());
        }
        Some(())
    }

    /// Fills all 3 page-table levels (`out.len() == self.pt_bytes`) for `data_runs`.
    pub fn build_page_tables(
        &self,
        out: &mut [u8],
        pte_base_dma: u64,
        data_runs: &[PageRun],
    ) -> Option<()> {
        if (out.len() as u64) != self.pt_bytes || (pte_base_dma & 0xfff) != 0 {
            return None;
        }
        if page_run_bytes(data_runs) < self.num_pages.checked_mul(0x1000)? {
            return None;
        }
        for level in 0..3usize {
            let pages = self.level_pages(level);
            let table = self.level_offset(level);
            for page in 0..pages {
                let at = (table + page * 0x1000) as usize;
                self.pte_page_paged(
                    level,
                    page,
                    pte_base_dma,
                    data_runs,
                    &mut out[at..at + 0x1000],
                )?;
            }
        }
        Some(())
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibosMemoryRegionKind {
    None = 0,
    Contiguous = 1,
    Radix3 = 2,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibosMemoryRegionLoc {
    None = 0,
    Sysmem = 1,
    Fb = 2,
}

/// Exact `nv_firmware_chip_family_t` enum from `common/inc/nv-firmware.h`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspFirmwareChipFamily {
    Null = 0,
    Tu10x = 1,
    Tu11x = 2,
    Ga100 = 3,
    Ga10x = 4,
    Ad10x = 5,
    Gh100 = 6,
    Gb10x = 8,
    Gb20x = 9,
    Gb10y = 11,
    Gb20y = 12,
}

/// Hardware boot mechanism used by a GSP-RM chip family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspBootMode {
    /// VBIOS PROM FWSEC-FRTS + SEC2 Booter Load + RISC-V bootloader (Turing, Ampere, Ada).
    FwsecBooter,
    /// Direct RISC-V FMC BootROM handshake (Hopper, Blackwell).
    Fmc,
}

impl GspFirmwareChipFamily {
    /// Returns the hardware boot mechanism for this GSP-RM family, or `None` for `Null`.
    pub const fn boot_mode(self) -> Option<GspBootMode> {
        match self {
            Self::Null => None,
            Self::Tu10x | Self::Tu11x | Self::Ga100 | Self::Ga10x | Self::Ad10x => {
                Some(GspBootMode::FwsecBooter)
            }
            Self::Gh100 | Self::Gb10x | Self::Gb20x | Self::Gb10y | Self::Gb20y => {
                Some(GspBootMode::Fmc)
            }
        }
    }

    /// GH100+ base RM size arm of `fwHeapParamBaseSize`.
    pub const fn hopper_plus(self) -> bool {
        matches!(
            self,
            Self::Gh100 | Self::Gb10x | Self::Gb20x | Self::Gb10y | Self::Gb20y
        )
    }

    /// `bScrubberUcodeSupported` (`g_kernel_gsp_nvoc.c`): AD102–AD107 only in 580/615/620.
    pub const fn scrubber_ucode(self) -> bool {
        matches!(self, Self::Ad10x)
    }

    /// Resolves `nv_firmware_chip_family_t` from a decoded [`super::chip_arch::BootId`].
    pub const fn from_boot_id(boot: &super::chip_arch::BootId) -> Self {
        use super::chip_arch::ArchFamily;
        let Some(family) = boot.arch_family() else {
            return Self::Null;
        };
        match (family, boot.implementation) {
            (ArchFamily::Turing, 7 | 8) => Self::Tu11x,
            (ArchFamily::Turing, _) => Self::Tu10x,
            (ArchFamily::Ampere, 0) => Self::Ga100,
            (ArchFamily::Ampere, _) => Self::Ga10x,
            (ArchFamily::Ada, _) => Self::Ad10x,
            (ArchFamily::Hopper, _) => Self::Gh100,
            (ArchFamily::Blackwell1, 0xb) => Self::Gb10y,
            (ArchFamily::Blackwell1, _) => Self::Gb10x,
            (ArchFamily::Blackwell2, 0xb | 0xc) => Self::Gb20y,
            (ArchFamily::Blackwell2 | ArchFamily::Rubin, _) => Self::Gb20x,
            _ => Self::Null,
        }
    }

    /// Matches `nv_firmware_chip_family_to_string()` in `nv-firmware.h`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Null => "",
            Self::Tu10x => "tu10x",
            Self::Tu11x => "tu11x",
            Self::Ga100 => "ga100",
            Self::Ga10x => "ga10x",
            Self::Ad10x => "ad10x",
            Self::Gh100 => "gh100",
            Self::Gb10x => "gb10x",
            Self::Gb20x => "gb20x",
            Self::Gb10y => "gb10y",
            Self::Gb20y => "gb20y",
        }
    }
}

/// 32-byte `LibosMemoryRegionInitArgument` passed to GSP LIBOS at boot.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosMemoryRegionInitArgument {
    pub id8: u64,
    pub pa: u64,
    pub size: u64,
    pub kind: u8,
    pub loc: u8,
    pub reserved: [u8; 6],
}

const _: () = assert!(core::mem::size_of::<LibosMemoryRegionInitArgument>() == 32);

pub const fn encode_libos_id8(tag: &[u8]) -> u64 {
    let mut id8 = 0u64;
    let mut i = 0usize;
    let limit = if tag.len() < 8 { tag.len() } else { 8 };
    while i < limit {
        let b = tag[i];
        if b == 0 {
            break;
        }
        id8 = (id8 << 8) | (b as u64);
        i += 1;
    }
    id8
}

impl LibosMemoryRegionInitArgument {
    pub const fn new(
        tag: [u8; 8],
        pa: u64,
        size: u64,
        kind: LibosMemoryRegionKind,
        loc: LibosMemoryRegionLoc,
    ) -> Self {
        Self {
            id8: encode_libos_id8(&tag),
            pa,
            size,
            kind: kind as u8,
            loc: loc as u8,
            reserved: [0; 6],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_expected_driver_store_firmware_and_gb202_wpr_meta() {
        assert_eq!(driver_store_gsp_filename(ArchFamily::Volta), None);
        assert_eq!(
            driver_store_gsp_filename(ArchFamily::Turing),
            Some("gsp_tu10x.bin")
        );
        assert_eq!(
            driver_store_gsp_filename(ArchFamily::Blackwell2),
            Some("gsp_ga10x.bin")
        );
        assert_eq!(
            driver_store_gsp_filename(ArchFamily::Rubin),
            Some("gsp_ga10x.bin")
        );

        let mut meta = GspFwWprMeta::zeroed();
        wpr::WprConfig::default()
            .populate(
                &mut meta,
                true,
                Some(wpr::Bootloader {
                    bytes: 0x1_0000,
                    code: 0x100,
                    data: 0x8000,
                    manifest: 0,
                }),
                0x117_28d8,
                &mut wpr::MappedSources {
                    bootloader: 0x1_0200_0000,
                    radix3: 0x1_0000_0000,
                    signature: Some((0x1_0202_0000, 0x1000)),
                    framebuffer_bytes: || 32u64 << 30,
                    crash_report: None,
                },
            )
            .unwrap();
        assert_eq!(meta.gsp_fw_heap_size, 50 << 20);
        assert_eq!(meta.non_wpr_heap_size, 0x0135_0000);
        assert_eq!(meta.magic, GSP_FW_WPR_META_MAGIC);
        assert_eq!(meta.vga_workspace_size, GH100_VGA_WORKSPACE_SIZE);
        let mut wire = [0u8; 256];
        assert_eq!(meta.write_le_bytes(&mut wire), Some(256));
        assert_eq!(
            u64::from_le_bytes(wire[0..8].try_into().unwrap()),
            GSP_FW_WPR_META_MAGIC
        );
    }

    #[test]
    fn poll_bcr_handles_post_handoff_mailbox_and_wpr2_guard() {
        struct MockBcr {
            mb0: u32,
            mb1: u32,
            hwcfg2: u32,
            wpr2_hi: u32,
        }
        impl crate::gpu::MmioAccess for MockBcr {
            fn read32(&self, offset: u32) -> u32 {
                match offset {
                    NV_PGSP_FALCON_MAILBOX0 => self.mb0,
                    NV_PGSP_FALCON_MAILBOX1 => self.mb1,
                    NV_PGSP_FALCON_HWCFG2 => self.hwcfg2,
                    NV_PFB_PRI_MMU_WPR2_ADDR_HI => self.wpr2_hi,
                    _ => 0,
                }
            }
            fn write32(&mut self, _offset: u32, _value: u32) {}
        }

        let fmc_args = 0x0000_0004_7fed_9000u64;
        // Still running FMC with fmc_args in MB0/1
        let mut io = MockBcr {
            mb0: fmc_args as u32,
            mb1: (fmc_args >> 32) as u32,
            hwcfg2: 0x8187_a7f7,
            wpr2_hi: 0,
        };
        assert_eq!(poll_gh100_bcr_boot_done(&io, fmc_args), Ok(false));
        assert!(!is_wpr2_up(&io));

        // Lockdown still active + genuine FMC error (0xaff)
        io.mb0 = 0xaff;
        assert_eq!(poll_gh100_bcr_boot_done(&io, fmc_args), Err(0xaff));

        // Lockdown cleared (`0x8187_87f7`) + LibOS3 already wrote `rmargs_pa + 0xc8` into MB0/1
        io.hwcfg2 = 0x8187_87f7;
        io.mb0 = 0x7fed_c0c8;
        io.mb1 = 0x4;
        io.wpr2_hi = 0x07f5_5c00;
        assert_eq!(poll_gh100_bcr_boot_done(&io, fmc_args), Ok(true));
        assert!(is_wpr2_up(&io));

        // Bus drop (`u32::MAX`) must not falsely trigger WPR2-up guard
        io.wpr2_hi = u32::MAX;
        assert!(!is_wpr2_up(&io));
    }

    #[test]
    fn boost_clocks_policy_matches_booter_and_fmc_rules() {
        assert_eq!(BOOST_CLOCKS_REGKEY, b"RmBootGspRmWithBoostClocks");
        assert!(boots_with_boost_clocks(None, 0x1e87_10de, 0x12a4_10de));
        assert!(boots_with_boost_clocks(Some(1), 0x1e87_10de, 0x12a4_10de));
        assert!(!boots_with_boost_clocks(Some(0), 0x1e87_10de, 0x12a4_10de));
        assert!(!boots_with_boost_clocks(None, 0x20bb_10de, 0x14a1_10de));
        assert!(boots_with_boost_clocks(None, 0x20bb_10de, 0x1450_10de));

        let mut meta = GspFwWprMeta::zeroed();
        for booter_fam in [ArchFamily::Turing, ArchFamily::Ampere, ArchFamily::Ada] {
            meta.apply_booter_boost_clocks(booter_fam, None, 0x1e87_10de, 0x12a4_10de);
            assert_eq!(meta.flags, GSP_FW_WPR_META_FLAG_BOOST_CLOCKS);
            meta.apply_booter_boost_clocks(booter_fam, Some(0), 0x1e87_10de, 0x12a4_10de);
            assert_eq!(meta.flags, 0);
            meta.apply_booter_boost_clocks(booter_fam, Some(1), 0x20bb_10de, 0x14a1_10de);
            assert_eq!(meta.flags, 0);
        }
        // FMC chips (Hopper/Blackwell/Rubin) and pre-GSP chips never set BOOST_CLOCKS.
        for non_booter_fam in [
            ArchFamily::Maxwell1,
            ArchFamily::Pascal,
            ArchFamily::Volta,
            ArchFamily::Hopper,
            ArchFamily::Blackwell1,
            ArchFamily::Blackwell2,
            ArchFamily::Rubin,
        ] {
            meta.flags = GSP_FW_WPR_META_FLAG_BOOST_CLOCKS | GSP_FW_WPR_META_FLAG_SRIOV_ENABLED;
            meta.apply_booter_boost_clocks(non_booter_fam, None, 0x2b85_10de, 0x1234_10de);
            assert_eq!(meta.flags, GSP_FW_WPR_META_FLAG_SRIOV_ENABLED);
        }
    }
}
