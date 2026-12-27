//! Foundational GPU facts, framebuffer/GR/ECC topology, copy-engine state, system properties,
//! and info-list helpers shared by `rmapi::nvml_ctrl`, `rmapi::system`, and `uvm::interface_dispatch`.
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/rmapi/gpu.rs`.
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`.

use crate::gpu::chip_arch::{ArchFamily, MmuFormat};
use crate::rmapi::channel;
use crate::rmapi::ctrl_ext;
use crate::rmapi::memory::{self, VideoRegion};
use crate::rmapi::providers::bif::Atomics;
use crate::rmapi::providers::class_db::{self, DisplayFuse, Stage};
use crate::rmapi::providers::kernel_bus::Chipset;
use crate::rmapi::providers::kernel_ce::{self, CeMapping};
use crate::rmapi::providers::kernel_rc::Watchdog;
use crate::rmapi::status;
use crate::rmapi::vaspace::{self, VaSpace};
use nv_win_abi::NvStatus;

pub use crate::rmapi::ctrl_common::write_uuid_text;

pub const CLASS_GRID_DISPLAYLESS: u32 = 0xa083;
pub const CMD_PMGR_PWR_POLICY_GET_INFO: u32 = 0x2080_a618;
pub const CMD_PMGR_PWR_POLICY_GET_CONTROL: u32 = 0x2080_a61a;
pub const CMD_PMGR_PWR_POLICY_IDX_LIMIT_ARB_INPUT_GET_CLIENT: u32 = 0x2080_a61d;
pub const CMD_PMGR_PWR_POLICY_IDX_LIMIT_ARB_INPUT_GET: u32 = 0x2080_a61f;
pub const CMD_PMGR_PWR_POLICY_IDX_LIMIT_ARB_INPUT_SET: u32 = 0x2080_e61e;

/// Maximum `biosInfoListSize` accepted by `NV2080_CTRL_CMD_BIOS_GET_INFO` / `_V2` (`0x0f`).
pub const BIOS_INFO_MAX_SIZE: usize = 0x0f;

/// Attach-register indices from `rmapi::node` (`ATTACH_FB`, `ATTACH_VGX_FUSE`, `ATTACH_NVENC`).
const ATTACH_FB: usize = 30;
const ATTACH_VGX_FUSE: usize = 41;
const ATTACH_NVENC: usize = 45;

fn get(params: &[u8], offset: usize) -> u32 {
    crate::le::idx::u32(params, offset)
}

fn clear(buf: &mut [u8]) {
    crate::le::idx::zero(buf);
}

pub fn fb_topology_from_geometry(geo: FbGeometry) -> FbTopology {
    let ltc_mask = if geo.ltc_count < 32 {
        (1u32 << geo.ltc_count) - 1
    } else {
        u32::MAX
    };
    FbTopology {
        bus_width: geo.bus_width,
        ram_type: geo.ram_type,
        fbp_count: geo.fbp_count,
        fbp_mask: geo.fbp_mask,
        partition_mask: geo.partition_mask,
        ltc_count: geo.ltc_count,
        ltc_mask,
        lts_count: geo.lts_count,
        l2_size: geo.l2_cache_bytes,
        bank_swizzle_alignment: None,
    }
}

pub fn fb_topology_for_gpu(gpu: &GpuFacts, fb_geo: Option<FbGeometry>) -> Option<FbTopology> {
    if let Some(topo) = gpu.fb_topology {
        Some(topo)
    } else if gpu.uses_gsp_rm() {
        None
    } else {
        let geo = fb_geo.unwrap_or_else(FbGeometry::gv100_default);
        Some(fb_topology_from_geometry(geo))
    }
}

pub const BYTE_TABLE_ENTRIES: usize = 0x29;
/// `NV2080_MAX_SUBDEVICES`: the subdevice constructor refuses larger instance numbers.
pub const MAX_SUBDEVICES: u32 = 8;
pub const MAX_DEVICE_INSTANCE: u32 = 0x1f;

/// PCI BAR physical bases and sizes captured at probe time for `0x20801803`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciBars {
    pub bar0: u64,
    pub bar0_size: u64,
    pub bar1: u64,
    pub bar1_size: u64,
    pub bar2: u64,
    pub bar2_size: u64,
}

/// Active GPC and per-GPC TPC masks derived from GV100 PTOP (`0x22430`, `0x22434`) and
/// FUSE (`0x21c1c`, `0x21c38 + 4*gpc`) registers read at device open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrFloorsweeping {
    pub gpc_mask: u32,
    pub tpc_masks: [u32; 8],
}

impl GrFloorsweeping {
    /// The active GPCs, from the GPC count (`0x22430`) and the GPC fuses (`0x21c1c`).
    fn gpc_mask_from(count: u32, fuses: u32) -> u32 {
        ((1 << (count & 0x1f).min(6)) - 1) & !fuses
    }

    /// The active GPCs, from the same two words read from the GPU: `None` when one is a failed read.
    pub fn read_gpc_mask(count: u32, fuses: u32) -> Option<u32> {
        let failed = crate::gpu::bar0_poll::is_pri_fault_word;
        (!failed(count) && !failed(fuses)).then(|| Self::gpc_mask_from(count, fuses))
    }

    pub fn from_registers(words: &[u32; 9]) -> Self {
        let num_gpcs = (words[0] & 0x1f).min(6);
        let tpcs_per_gpc = (words[1] & 0x1f).min(31);
        let gpc_mask = Self::gpc_mask_from(words[0], words[2]);
        let full_tpc = if tpcs_per_gpc == 0 {
            0
        } else {
            (1u32 << tpcs_per_gpc) - 1
        };
        let mut tpc_masks = [0u32; 8];
        let mut logical = 0usize;
        for phys in 0..(num_gpcs as usize) {
            if gpc_mask & (1u32 << phys) != 0 {
                tpc_masks[logical] = full_tpc & !words[3 + phys];
                logical += 1;
            }
        }
        Self {
            gpc_mask,
            tpc_masks,
        }
    }

    /// [`Self::from_registers`] for words read from the GPU: `None` when a word that it uses is a failed
    /// read. The TPC words of GPCs that the chip does not have or that are fused off are not used
    /// (stock divergence SD-179).
    pub fn from_read(words: &[u32; 9]) -> Option<Self> {
        let failed = |index: usize| crate::gpu::bar0_poll::is_pri_fault_word(words[index]);
        let gpcs = (words[0] & 0x1f).min(6) as usize;
        let tpc_word_failed = |gpc: usize| words[2] >> gpc & 1 == 0 && failed(3 + gpc);
        if (0..3).any(failed) || (0..gpcs).any(tpc_word_failed) {
            return None;
        }
        Some(Self::from_registers(words))
    }

    /// TPC mask for a PHYSICAL GPC id, as the stock non-MIG path (`_nv041177rm`) reads it.
    /// `tpc_masks` is packed by logical index, so count the active GPCs below `phys`.
    /// A fused or out-of-range GPC gives 0.
    pub fn tpc_mask_of_physical_gpc(&self, phys: u32) -> u32 {
        if phys >= 32 || self.gpc_mask & (1u32 << phys) == 0 {
            return 0;
        }
        let logical = (self.gpc_mask & ((1u32 << phys) - 1)).count_ones() as usize;
        self.tpc_masks.get(logical).copied().unwrap_or(0)
    }
}

/// Board-specific framebuffer topology populated from GSP-RM or hardware discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FbTopology {
    pub bus_width: u32,
    pub ram_type: u32,
    pub fbp_count: u32,
    pub fbp_mask: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_PARTITION_MASK` (`0x14`), the present-FBPA mask.
    /// `NV2080_CTRL_FB_INFO_INDEX_PARTITION_COUNT` (`0x4`) is its popcount.
    pub partition_mask: u32,
    pub ltc_count: u32,
    pub ltc_mask: u32,
    pub lts_count: u32,
    pub l2_size: u32,
    pub bank_swizzle_alignment: Option<u32>,
}

/// Hardware framebuffer, L2 cache, and DRAM bus geometry for pre-GSP GPUs
/// (`NV2080_CTRL_CMD_FB_GET_INFO_V2` indices `0xb`, `0xd`, `0x19`, `0x1a`, `0x1b`, `0x22`, `0x23`),
/// matching 580.178.04 (`_nv044749rm`, `_nv044750rm`, `_nv044759rm`, `_nv044799rm`, `_nv044800rm`,
/// `_nv044940rm`, `_nv044942rm`, `_nv044963rm`, `_nv044964rm`, `_nv045280rm`, `_nv045286rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FbGeometry {
    /// `NV2080_CTRL_FB_INFO_INDEX_BUS_WIDTH` (`0xb`), in bits.
    pub bus_width: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_RAM_TYPE` (`0xd`, `NV2080_CTRL_FB_INFO_RAM_TYPE_*`).
    pub ram_type: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_FBP_COUNT` (`0x19`).
    pub fbp_count: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_FBP_MASK` (`0x1a`).
    pub fbp_mask: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_PARTITION_MASK` (`0x14`), the present-FBPA mask: what
    /// `_nv030402rm` returns, the complement of fuse `0xff000033` masked to
    /// `NV_PTOP_SCAL_NUM_FBPAS` bits. `NV2080_CTRL_FB_INFO_INDEX_PARTITION_COUNT`
    /// (`0x4`) is its popcount (`_nv045244rm`).
    pub partition_mask: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_L2CACHE_SIZE` (`0x1b`), in bytes.
    pub l2_cache_bytes: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_LTC_COUNT` (`0x22`).
    pub ltc_count: u32,
    /// `NV2080_CTRL_FB_INFO_INDEX_LTS_COUNT` (`0x23`).
    pub lts_count: u32,
    /// Active FBPA subpartition bitmask (`i * 2 + s` for non-floorswept FBPA `i`, excluding
    /// disabled second subpartitions from `NV_FUSE_STATUS_OPT_HALF_FBPA`).
    pub active_subp_mask: u32,
}

impl FbGeometry {
    /// BAR0 registers required by [`Self::from_registers`].
    pub const REGISTERS: [u32; 11] = [
        0x0002_2438, // [0] NV_PTOP_SCAL_NUM_FBPS
        0x0002_243c, // [1] NV_PTOP_SCAL_NUM_FBPAS
        0x0002_1d38, // [2] NV_FUSE_STATUS_OPT_FBP
        0x0002_1c14, // [3] NV_FUSE_STATUS_OPT_FBIO
        0x0002_1c00, // [4] NV_FUSE_STATUS_OPT_HALF_FBPA
        0x0012_006c, // [5] NV_PPRIV_MASTER_RING_ENUMERATE_RESULTS_L2 (active LTC count)
        0x0017_e480, // [6] NV_PLTCG_LTCS_LTSS_CBC_PARAM (slices/LTC in [31:28])
        0x0014_058c, // [7] NV_PLTCG_LTC0_LTS0_TSTG_INFO_1 (Pascal/Volta unicast)
        0x0017_e58c, // [8] NV_PLTCG_LTCS_LTSS_TSTG_INFO_1 (Pascal/Volta broadcast fallback)
        0x009a_0590, // [9] NV_PFB_FBPA_FBIO_BROADCAST (Pascal/Volta, _nv045584rm)
        0x0010_f590, // [10] NV_PFB_FBPA_FBIO_BROADCAST (Maxwell, _nv045583rm)
    ];

    /// Fallback GV100 (Tesla V100 HBM2) geometry used when hardware registers have not been read.
    pub const fn gv100_default() -> Self {
        Self {
            bus_width: 0x1000,
            ram_type: 0x0f,
            fbp_count: 8,
            fbp_mask: 0xff,
            partition_mask: 0xffff,
            l2_cache_bytes: 0x60_0000,
            ltc_count: 0x10,
            lts_count: 0x40,
            active_subp_mask: 0xffff_ffff,
        }
    }

    #[inline]
    const fn is_valid_fb_pri(v: u32) -> bool {
        (v >> 20) != 0xbad && v != u32::MAX
    }

    #[inline]
    fn pre_gsp_fb_arch(boot0: u32) -> Option<u32> {
        let arch = (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f)) << 4;
        matches!(arch, 0x110 | 0x120 | 0x130 | 0x140).then_some(arch)
    }

    /// Decodes active FBPA subpartition mask (`i * 2 + s`), subpartition count, and FBIO partition
    /// mask (`NV_FUSE_STATUS_OPT_FBIO`) from `NV_PTOP_SCAL_NUM_FBPAS`, `NV_FUSE_STATUS_OPT_FBIO`,
    /// and `NV_FUSE_STATUS_OPT_HALF_FBPA`.
    fn decode_active_fbpa_subps(
        boot0: u32,
        num_fbpas_reg: u32,
        opt_fbio: u32,
        opt_half_fbpa: u32,
    ) -> Option<(u32, u32, u32)> {
        Self::pre_gsp_fb_arch(boot0)?;
        if !Self::is_valid_fb_pri(num_fbpas_reg)
            || !Self::is_valid_fb_pri(opt_fbio)
            || !Self::is_valid_fb_pri(opt_half_fbpa)
        {
            return None;
        }
        let num_fbpas = num_fbpas_reg & 0x1f;
        if num_fbpas == 0 || num_fbpas > 31 {
            return None;
        }
        let fbio_mask = (!opt_fbio) & ((1u32 << num_fbpas) - 1);
        if fbio_mask == 0 {
            return None;
        }
        let mut active_subpartitions = 0u32;
        let mut active_subp_mask = 0u32;
        for i in 0..num_fbpas {
            if (fbio_mask & (1u32 << i)) != 0 {
                if i >= 16 {
                    // Active FBPA indices >= 16 cannot be represented in the 32-bit
                    // subpartition completeness mask (`i * 2 + s`); fail closed.
                    return None;
                }
                let is_half = ((opt_half_fbpa >> i) & 1) != 0;
                active_subpartitions += if is_half { 1 } else { 2 };
                active_subp_mask |= 1u32 << (i * 2);
                if !is_half {
                    active_subp_mask |= 1u32 << (i * 2 + 1);
                }
            }
        }
        (active_subp_mask != 0).then_some((active_subp_mask, active_subpartitions, fbio_mask))
    }

    /// Decodes the active FBPA subpartition bitmask (`i * 2 + s`) directly from PTOP/FUSE
    /// registers, independent of full DRAM/L2 `FbGeometry` decoding.
    pub fn active_fbpa_subp_mask_from_fuses(
        boot0: u32,
        num_fbpas_reg: u32,
        opt_fbio: u32,
        opt_half_fbpa: u32,
    ) -> Option<u32> {
        Self::decode_active_fbpa_subps(boot0, num_fbpas_reg, opt_fbio, opt_half_fbpa)
            .map(|(mask, _, _)| mask)
    }

    /// Decodes live pre-GSP framebuffer, L2, and bus-width geometry from [`Self::REGISTERS`].
    /// Returns `None` if any required register reads as a PRI error (`0xbadxxxxx` / `0xffffffff`)
    /// or zero (e.g. before cold-POST Devinit completes).
    pub fn from_registers(boot0: u32, words: &[u32; Self::REGISTERS.len()]) -> Option<Self> {
        Self::decode(boot0, words).map(|(geometry, _)| geometry)
    }

    /// [`Self::from_registers`], and the words the result rests on (bit i for word i). The unicast L2 word
    /// (7) also counts as the broadcast word (8) that it goes before.
    pub fn decode(boot0: u32, words: &[u32; Self::REGISTERS.len()]) -> Option<(Self, u16)> {
        let arch = Self::pre_gsp_fb_arch(boot0)?;
        if !Self::is_valid_fb_pri(words[0]) || !Self::is_valid_fb_pri(words[2]) {
            return None;
        }
        let num_fbps = words[0] & 0x1f;
        if num_fbps == 0 || num_fbps > 16 {
            return None;
        }
        let fbp_mask = (!words[2]) & ((1u32 << num_fbps) - 1);
        let fbp_count = fbp_mask.count_ones();
        if fbp_count == 0 {
            return None;
        }
        let (active_subp_mask, active_subpartitions, fbio_mask) =
            Self::decode_active_fbpa_subps(boot0, words[1], words[3], words[4])?;
        let fbio_bc = if matches!(arch, 0x110 | 0x120) {
            words[10]
        } else {
            words[9]
        };
        if !Self::is_valid_fb_pri(fbio_bc) {
            return None;
        }
        let ram_type =
            crate::gpu::gddr5x_timings::DramType::from_fbio_ddr_mode((fbio_bc & 0x0f) as u8)
                .nv2080_ram_type();
        // A zero or unknown DDR_MODE (e.g. before cold-POST Devinit completes) is rejected
        // first, on every chip.
        if ram_type == 0 {
            return None;
        }
        // GP100 (arch 0x130, impl 0) is HBM2 on every board, but its FBIO broadcast reads
        // DDR_MODE 0xb (0x9a0590 = 0xd0b on two Tesla P100 PCIe 16 GB), which the table above
        // maps to HBM1; 580.178.04 answers NV2080_CTRL_FB_INFO_RAM_TYPE_HBM2 (0xf) there.
        let ram_type = if arch == 0x130 && ((boot0 >> 20) & 0xf) == 0 {
            0x0f
        } else {
            ram_type
        };
        // `_nv044799rm` / `_nv044800rm`: HBM1 (0xe) / HBM2 (0xf) = 128 bits per subpartition;
        // GDDR5 / GDDR5X / SDDR3 / etc. = 32 bits per subpartition.
        let bus_width = if ram_type == 0x0e || ram_type == 0x0f {
            active_subpartitions.saturating_mul(128)
        } else {
            active_subpartitions.saturating_mul(32)
        };
        if !Self::is_valid_fb_pri(words[5]) {
            return None;
        }
        let ltc_count = words[5] & 0x1f;
        if ltc_count == 0 {
            return None;
        }
        let fbio_word = if matches!(arch, 0x110 | 0x120) { 10 } else { 9 };
        let mut rests_on = 0x3f | 1u16 << fbio_word;
        if matches!(arch, 0x110 | 0x120) && Self::is_valid_fb_pri(words[6]) && (words[6] >> 28) != 0
        {
            rests_on |= 1 << 6;
        }
        let (lts_count, l2_cache_bytes) = if arch == 0x110 {
            // GM10x Maxwell 1 (`_nv044940rm` + `_nv044963rm`): 16 ways * 128 sets * 128 B = 256 KiB/slice.
            let slices_per_ltc = if Self::is_valid_fb_pri(words[6]) && (words[6] >> 28) != 0 {
                words[6] >> 28
            } else {
                4
            };
            let lts = ltc_count.saturating_mul(slices_per_ltc);
            (lts, lts.saturating_mul(256 * 1024))
        } else if arch == 0x120 {
            // GM20x Maxwell 2 (`_nv044940rm` + `_nv044964rm`): 16 ways * 64 sets * 128 B = 128 KiB/slice.
            let slices_per_ltc = if Self::is_valid_fb_pri(words[6]) && (words[6] >> 28) != 0 {
                words[6] >> 28
            } else {
                4
            };
            let lts = ltc_count.saturating_mul(slices_per_ltc);
            (lts, lts.saturating_mul(128 * 1024))
        } else {
            // Pascal / Volta (`_nv044942rm`): `TSTG_INFO_1` [20:16] = slices/LTC, [15:0] = KiB/slice.
            let tstg1_ok =
                |v: u32| Self::is_valid_fb_pri(v) && (v & 0xffff) != 0 && ((v >> 16) & 0x1f) != 0;
            let tstg1 = if tstg1_ok(words[7]) {
                rests_on |= 1 << 7 | 1 << 8;
                words[7]
            } else if tstg1_ok(words[8]) {
                rests_on |= 1 << 8;
                words[8]
            } else {
                return None;
            };
            let slices_per_ltc = (tstg1 >> 16) & 0x1f;
            let slice_size_kb = tstg1 & 0xffff;
            let lts = ltc_count.saturating_mul(slices_per_ltc);
            (lts, lts.saturating_mul(slice_size_kb).saturating_mul(1024))
        };
        if lts_count == 0 || l2_cache_bytes == 0 {
            return None;
        }
        let geometry = Self {
            bus_width,
            ram_type,
            fbp_count,
            fbp_mask,
            partition_mask: fbio_mask,
            l2_cache_bytes,
            ltc_count,
            lts_count,
            active_subp_mask,
        };
        Some((geometry, rests_on))
    }
}

/// Session-volatile BAR0 FBPA DRAM ECC counters and per-subpartition baselines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveEccState {
    pub dram_sbe: u64,
    pub dram_dbe: u64,
    pub per_fbpa_sbe: [u64; 16],
    pub per_fbpa_dbe: [u64; 16],
    pub per_subp_sbe: [[u64; 2]; 16],
    pub per_subp_dbe: [[u64; 2]; 16],
    pub base_subp_sbe: [[u64; 2]; 16],
    pub base_subp_dbe: [[u64; 2]; 16],
    pub established_subp_mask: u32,
    pub valid_subp_mask: u32,
    pub valid: bool,
}

impl Default for LiveEccState {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveEccState {
    pub const EMPTY: Self = Self {
        dram_sbe: 0,
        dram_dbe: 0,
        per_fbpa_sbe: [0; 16],
        per_fbpa_dbe: [0; 16],
        per_subp_sbe: [[0; 2]; 16],
        per_subp_dbe: [[0; 2]; 16],
        base_subp_sbe: [[0; 2]; 16],
        base_subp_dbe: [[0; 2]; 16],
        established_subp_mask: 0,
        valid_subp_mask: 0,
        valid: false,
    };

    pub fn new() -> Self {
        Self {
            dram_sbe: 0,
            dram_dbe: 0,
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            per_fbpa_sbe: [core::hint::black_box(0); 16],
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            per_fbpa_dbe: [core::hint::black_box(0); 16],
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            per_subp_sbe: [[core::hint::black_box(0); 2]; 16],
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            per_subp_dbe: [[core::hint::black_box(0); 2]; 16],
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            base_subp_sbe: [[core::hint::black_box(0); 2]; 16],
            // hygiene-allow: black_box (prevent LLVM memset/memcpy lowering in forbid(unsafe_code) core)
            base_subp_dbe: [[core::hint::black_box(0); 2]; 16],
            established_subp_mask: 0,
            valid_subp_mask: 0,
            valid: false,
        }
    }
}

struct LiveEccOutputs<'a> {
    per_subp_sbe: &'a mut [[u64; 2]; 16],
    per_subp_dbe: &'a mut [[u64; 2]; 16],
    per_fbpa_sbe: &'a mut [u64; 16],
    per_fbpa_dbe: &'a mut [u64; 16],
    dram_sbe: &'a mut u64,
    dram_dbe: &'a mut u64,
    valid_subp_mask: &'a mut u32,
}

impl LiveEccState {
    #[inline(never)]
    fn publish_subpartition_outputs(
        out: LiveEccOutputs<'_>,
        effective_valid: u32,
        mut read_subp: impl FnMut(usize, usize, u32, u64, u64) -> (u64, u64),
    ) -> (u64, u64) {
        let mut total_sbe = 0u64;
        let mut total_dbe = 0u64;
        let mut i = 0usize;
        while i < 16 {
            let mut part_sbe = 0u64;
            let mut part_dbe = 0u64;
            let mut s = 0usize;
            while s < 2 {
                let bit = 1u32 << (i * 2 + s);
                if (effective_valid & bit) != 0 {
                    let prev_s = out.per_subp_sbe[i][s];
                    let prev_d = out.per_subp_dbe[i][s];
                    let (subp_s, subp_d) = read_subp(i, s, bit, prev_s, prev_d);
                    out.per_subp_sbe[i][s] = subp_s;
                    out.per_subp_dbe[i][s] = subp_d;
                }
                // While a subpartition cannot be read, keep its last published counts so
                // partition and device totals do not drop transiently (matching #2567/#2575).
                part_sbe = part_sbe.saturating_add(out.per_subp_sbe[i][s]);
                part_dbe = part_dbe.saturating_add(out.per_subp_dbe[i][s]);
                s += 1;
            }
            out.per_fbpa_sbe[i] = part_sbe;
            out.per_fbpa_dbe[i] = part_dbe;
            total_sbe = total_sbe.saturating_add(part_sbe);
            total_dbe = total_dbe.saturating_add(part_dbe);
            i += 1;
        }
        *out.dram_sbe = total_sbe;
        *out.dram_dbe = total_dbe;
        *out.valid_subp_mask = effective_valid;
        (total_sbe, total_dbe)
    }

    fn normalize_expected_subp_mask(expected_subp_mask: u32) -> u32 {
        if expected_subp_mask == 0 {
            u32::MAX
        } else {
            expected_subp_mask
        }
    }

    fn has_all_expected_subps(expected_subp_mask: u32, effective_valid: u32) -> bool {
        effective_valid != 0
            && (expected_subp_mask == 0 || (expected_subp_mask & !effective_valid) == 0)
    }

    /// Updates volatile per-subpartition and aggregate ECC deltas from a BAR0 snapshot.
    /// Known-inactive (`expected_subp_mask` bit `0`) and unreadable (`snap.valid_subp_mask` bit `0`)
    /// subpartitions never initialize/reset baselines; unreadable established subpartitions keep
    /// their last published counts so totals do not drop transiently. If no active subpartition is
    /// valid, any expected active subpartition is missing, or any previously established active
    /// subpartition failed in this poll, `self.valid` becomes `false`.
    pub fn update_from_snapshot(
        &mut self,
        snap: &crate::gpu::hbm_clock::FbpaEccSnapshot,
        expected_subp_mask: u32,
    ) {
        let active_subps = Self::normalize_expected_subp_mask(expected_subp_mask);
        self.reconcile_expected_mask(expected_subp_mask);
        let effective_valid = snap.valid_subp_mask & active_subps;
        let out = LiveEccOutputs {
            per_subp_sbe: &mut self.per_subp_sbe,
            per_subp_dbe: &mut self.per_subp_dbe,
            per_fbpa_sbe: &mut self.per_fbpa_sbe,
            per_fbpa_dbe: &mut self.per_fbpa_dbe,
            dram_sbe: &mut self.dram_sbe,
            dram_dbe: &mut self.dram_dbe,
            valid_subp_mask: &mut self.valid_subp_mask,
        };
        let established = &mut self.established_subp_mask;
        let base_sbe = &mut self.base_subp_sbe;
        let base_dbe = &mut self.base_subp_dbe;
        let _ = Self::publish_subpartition_outputs(
            out,
            effective_valid,
            |i, s, bit, prev_s, prev_d| {
                let raw_s = snap.per_subp_sbe[i][s];
                let raw_d = snap.per_subp_dbe[i][s];
                if (*established & bit) == 0 {
                    base_sbe[i][s] = raw_s;
                    base_dbe[i][s] = raw_d;
                    *established |= bit;
                    (0, 0)
                } else {
                    // When the hardware count falls (external clear or second 32-bit overflow,
                    // SD-120), keep the published count or drop to `raw` if smaller so old
                    // pre-start errors are never published.
                    if raw_s < base_sbe[i][s].saturating_add(prev_s) {
                        base_sbe[i][s] = raw_s.saturating_sub(prev_s);
                    }
                    if raw_d < base_dbe[i][s].saturating_add(prev_d) {
                        base_dbe[i][s] = raw_d.saturating_sub(prev_d);
                    }
                    (raw_s - base_sbe[i][s], raw_d - base_dbe[i][s])
                }
            },
        );
        self.established_subp_mask &= active_subps;
        self.valid = Self::has_all_expected_subps(expected_subp_mask, effective_valid)
            && ((self.established_subp_mask & active_subps) & !effective_valid) == 0;
    }

    /// Prunes established subpartition bits and baselines outside `expected_subp_mask` when a
    /// previously unknown mask narrows after initial snapshots, and recomputes `per_fbpa_*` and
    /// `dram_*` totals from the remaining subpartitions.
    #[inline(never)]
    pub fn reconcile_expected_mask(&mut self, expected_subp_mask: u32) {
        if expected_subp_mask == 0 {
            return;
        }
        self.established_subp_mask &= expected_subp_mask;
        self.valid_subp_mask &= expected_subp_mask;
        let mut dram_sbe = 0u64;
        let mut dram_dbe = 0u64;
        let mut i = 0usize;
        while i < 16 {
            let mut s = 0usize;
            while s < 2 {
                let bit = 1u32 << (i * 2 + s);
                if (expected_subp_mask & bit) == 0 {
                    self.per_subp_sbe[i][s] = 0;
                    self.per_subp_dbe[i][s] = 0;
                    self.base_subp_sbe[i][s] = 0;
                    self.base_subp_dbe[i][s] = 0;
                }
                s += 1;
            }
            let part_sbe = self.per_subp_sbe[i][0].saturating_add(self.per_subp_sbe[i][1]);
            let part_dbe = self.per_subp_dbe[i][0].saturating_add(self.per_subp_dbe[i][1]);
            self.per_fbpa_sbe[i] = part_sbe;
            self.per_fbpa_dbe[i] = part_dbe;
            dram_sbe = dram_sbe.saturating_add(part_sbe);
            dram_dbe = dram_dbe.saturating_add(part_dbe);
            i += 1;
        }
        self.dram_sbe = dram_sbe;
        self.dram_dbe = dram_dbe;
        self.valid = Self::has_all_expected_subps(expected_subp_mask, self.valid_subp_mask);
    }

    /// Clears live BAR0 FBPA DRAM ECC telemetry and baselines on teardown.
    #[inline(never)]
    pub fn clear(&mut self) {
        let mut i = 0usize;
        while i < 16 {
            self.per_fbpa_sbe[i] = 0;
            self.per_fbpa_dbe[i] = 0;
            let mut s = 0usize;
            while s < 2 {
                self.per_subp_sbe[i][s] = 0;
                self.per_subp_dbe[i][s] = 0;
                self.base_subp_sbe[i][s] = 0;
                self.base_subp_dbe[i][s] = 0;
                s += 1;
            }
            i += 1;
        }
        self.dram_sbe = 0;
        self.dram_dbe = 0;
        self.established_subp_mask = 0;
        self.valid_subp_mask = 0;
        self.valid = false;
    }

    /// Copies the published volatile outputs from `src` without `memcpy`, filtering to active
    /// `expected_subp_mask` bits and enforcing completeness against floorswept partitions.
    #[inline(never)]
    pub fn copy_outputs_from(&mut self, src: &Self, expected_subp_mask: u32) {
        let active_subps = Self::normalize_expected_subp_mask(expected_subp_mask);
        self.reconcile_expected_mask(expected_subp_mask);
        let effective_valid = src.valid_subp_mask & active_subps;
        let copy_mask = (src.valid_subp_mask | src.established_subp_mask) & active_subps;
        let out = LiveEccOutputs {
            per_subp_sbe: &mut self.per_subp_sbe,
            per_subp_dbe: &mut self.per_subp_dbe,
            per_fbpa_sbe: &mut self.per_fbpa_sbe,
            per_fbpa_dbe: &mut self.per_fbpa_dbe,
            dram_sbe: &mut self.dram_sbe,
            dram_dbe: &mut self.dram_dbe,
            valid_subp_mask: &mut self.valid_subp_mask,
        };
        let _ = Self::publish_subpartition_outputs(out, copy_mask, |i, s, _, _, _| {
            (src.per_subp_sbe[i][s], src.per_subp_dbe[i][s])
        });
        self.valid_subp_mask = effective_valid;
        self.valid = src.valid && Self::has_all_expected_subps(expected_subp_mask, effective_valid);
    }
}

/// What the original's probe and attach leave in the GPU object for the commands above.
/// The register-derived fields are named with the routine that fills them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFacts {
    /// GPU+0xde0: PMC_BOOT_0 (BAR0 0x0), read by the attach.
    pub boot0: u32,
    /// GPU+0xcec: PCI device and vendor id, `_nv030601rm` from BAR0 0x88000.
    pub pci_device_id: u32,
    /// GPU+0xcf4: PCI subsystem and subsystem vendor id, from BAR0 0x8802c.
    pub pci_subsystem_id: u32,
    /// GPU+0xcf8: PCI revision, low byte of BAR0 0x88008.
    pub pci_revision: u32,
    /// BAR0 0x21510 bit 0, the VGX branding fuse of Maxwell, Pascal and GV100 (`_nv030821rm`,
    /// fuse id `0xff000021`): GPU+0x541d. Unknown or unreadable is false.
    pub is_vgx: bool,
    /// The attach has read the VGX branding fuse, so a false `is_vgx` is a clear fuse.
    pub vgx_fuse_read: bool,
    /// BAR0 0x21610 (fuse id `0xff000026`) and 0x22408 as the attach of a GV100 read them.
    pub nvenc_caps_words: Option<[u32; 2]>,
    /// The NVENC capability bits of the VBIOS of a GV100 (`nvml_ctrl::read_prom_nvenc_flags`).
    pub vbios_nvenc_flags: Option<u32>,
    /// A PROM read of those bits failed and none has given them since: the next open reads again.
    pub vbios_nvenc_flags_failed: bool,
    /// Bit i: attach register i came unread the last time that it was asked for, and the chip takes a value
    /// from it. The next open reads it again (`lacks_attach_register`).
    pub attach_unread: u64,
    /// The words that the `Loaded` copy-engine map was made from (`CeMapping::words_read`).
    pub ce_words: u32,
    /// The words that `fb_geo` rests on (`FbGeometry::decode`).
    pub fb_words: u16,
    /// The answer of `0x00800294`, from the branding registers (`brand_caps::from_attach`).
    pub brand_caps: u32,
    /// PCI class code (base class, sub class, programming interface; config dword 8 >> 8) as the
    /// PCI probe saw it. 0 until the probe supplies it.
    pub pci_class: u32,
    /// BAR0 0x1373a0 and 0x21c04 as the attach-time fuse query of the display engines read
    /// them; `None` while the driver has not read them from the GPU.
    pub display_fuse: Option<DisplayFuse>,
    /// Whether the missing-engine sweep of PreInit has been applied to the class database.
    pub swept: bool,
    /// The copy-engine topology (`providers::kernel_ce`).
    pub ce: CeState,
    /// GP104 copy engines discovered from the live P4 FIFO table.
    pub gp104_topology: Option<kernel_ce::Gp104Topology>,
    /// The framebuffer range the physical memory allocator manages, once the memory
    /// manager's heap exists (`rmapi::memory`); `None` leaves video memory unavailable.
    pub video: Option<VideoRegion>,
    /// Effective total framebuffer size in bytes after any `vram_limit_mb` / `vram_limit_mb_map`
    /// clamp (0 if not explicitly supplied, falling back to `video` + 512 MiB).
    pub vram_total_bytes: u64,
    /// PCI BAR bases and sizes from probe (`0x20801803`).
    pub bars: Option<PciBars>,
    /// Board-specific FB topology from GSP-RM or hardware registers (`0x20801303`).
    pub fb_topology: Option<FbTopology>,
    /// GV100 GPC/TPC floorsweeping masks read at attach (`0x2080122a`, `0x2080122b`, `0x20803801`).
    pub gr_fs: Option<GrFloorsweeping>,
    /// The active GPCs, from the last good read of `0x22430` and `0x21c1c`. Unlike `gr_fs` it does not need
    /// the TPC words: the clock tables of the Tesla P40 and P4 use only this mask.
    pub gpc_mask: Option<u32>,
    /// Pascal: the PES masks the SMs are numbered from (`gpu::pascal_sm_order`); `0x2080120f` and
    /// `0x2080121b` answer that order. The runtime of a GP100 reads them at activation. `None`
    /// without a runtime, and on every other chip.
    pub gr_pes: Option<crate::gpu::pascal_sm_order::PesMasks>,
    /// The loaded GV100 runtime has published KernelGraphics static information.
    pub gv100_gr_static_info_loaded: bool,
    /// Pre-GSP framebuffer, L2 cache, and DRAM bus geometry read from BAR0 (`0x20801301`/`0x20801303`).
    pub fb_geo: Option<FbGeometry>,
    /// L2 layout of each partition, read at activation (`0x20801328`).
    pub l2_layout: Option<super::l2_layout::L2Layout>,
    /// Hardware FBPA/L2 ECC enabled state from `0x9a050c` bit 0 (`NV_PFB_FBPA_ECC_CONTROL`).
    pub ecc_enabled: bool,
    /// Whether `ecc_enabled` has received a valid non-PRI reading of `0x9a050c`
    /// (stock divergence SD-237).
    pub ecc_enabled_known: bool,
    /// GV100: ECC on or off for all units, read at activation (`nvml_ctrl::read_gv100_ecc_units`);
    /// `None` when unknown, mixed or with `disable_ecc=1`. Only `ecc_units_enabled` uses it.
    pub gv100_ecc_units: Option<bool>,
    /// The answer to `0x20800133` from `nvml_ctrl::read_ecc_modes`; `None` when not read, then `ecc_enabled` answers.
    /// `0x20800157` takes its status from here too.
    pub ecc_modes: Option<crate::rmapi::nvml_ctrl::EccModes>,
    /// Active GV100 NVLink link bitmask from `NV_PNVL_LINK_STATE` (`0xa10000 + 0x8000 * i`,
    /// bits `[7:0] == 3` ACTIVE). 0 on single-GPU VFIO / PCIe; 0x3f on 8-GPU SXM2 NVLink.
    pub active_nvlink_mask: u32,
    /// Per-link live GV100 NVLink 2.0 topology (`active`, `remote_gpu_id`, `remote_link`).
    pub nvlink_links: [crate::gpu::nvlink::NvlinkLiveLinkInfo; 6],
    /// GPU core temperature in whole degrees Celsius, 0 when unknown
    /// (`thermal_power::die_temperature_celsius`).
    pub temp_celsius: i32,
    /// Temperature of the hottest HBM2 stack of a GV100, `None` when unknown (`hbm_temperature`).
    pub hbm_celsius: Option<u8>,
    /// `gpu+0x915` (GPU initialized / attached on hardware, used by `0x208001b2` `_nv057839rm`).
    pub gpu_initialized: bool,
    /// Hardware SHA-1 GPU UUID computed from `0x2125c..0x21274` + `0x0` + `0xa00` (`_nv048788rm`)
    /// or populated from GSP-RM static config.
    pub uuid: [u8; 16],
    /// Marketing GPU name populated from GSP-RM static config (NUL-terminated ASCII).
    pub gpu_name: [u8; 64],
    /// The InfoROM that activation read out of the board's flash file system
    /// (`gpu::gp100_inforom`): a Pascal board whose VBIOS `RI` record locates it, the Tesla P100
    /// PCIe 16 GB and GV100, where a scan finds it. `None` elsewhere or when no file system was
    /// found, which keeps the other InfoROM answers. The object lives in a per-GPU static of the
    /// kernel crate; the facts only hold the reference.
    pub gp100_inforom: Option<&'static crate::gpu::gp100_inforom::Gp100InfoRom>,
    /// Live VBIOS revision from PROM BIT `'B'` (`BIOSDATA`) token (e.g. `0x8800_8000` + `0x01`).
    pub bios_version: u32,
    pub bios_oem_version: u8,
    /// Activation has tried the PROM read of `bios_version` (whatever its result). Until then
    /// the two fields above hold the registration seed, not this board's values.
    pub bios_version_read: bool,
    /// Per-board P0 / Boost clock ratings parsed from PROM VBIOS (`BIT 'C'` + `BIT 'P'`).
    pub vbios_clocks: Option<crate::rmapi::nvml_ctrl::VbiosP0Clocks>,
    pub gv100_nvlink_caps: Option<crate::gpu::nvlink_gv100::Gv100NvlinkCaps>,
    /// Cached Tesla P40/P4 clocks or GV100 P-state rows.
    pub vbios_tesla_clocks: Option<&'static crate::rmapi::nvml_ctrl::VbiosTeslaClocks>,
    /// Live `NV_THERM` threshold registers (`0x20054`, `0x204a0`, `0x2070c`, `0x20714`, `0x20718`)
    /// read after Devinit on Pascal/Volta (`0x20808546`); `None` falls back to board constants.
    pub thermal_event_regs: Option<crate::rmapi::nvml_ctrl::ThermalEventRegs>,
    /// The same on Maxwell. `None`: not read, or no engine; `0x20808546` then has no answer.
    pub maxwell_thermal_limits: Option<super::maxwell_therm::MaxwellThermalLimits>,
    /// The VBIOS PERF TEST SPEC record (`nvml_ctrl::read_prom_perf_test_spec`) that
    /// `0x2080a034` returns; `None` keeps the zero fields.
    pub perf_test_spec: Option<crate::rmapi::nvml_ctrl::PerfTestSpec>,
    /// The final VBIOS load record (OBJVBIOS+0xfdc..+0x124c) that `0x2080880a` returns, kept when
    /// this GPU's acquisition ran stock's source sequence (`rom_acquire`). `None`: no such
    /// acquisition ran, and the control keeps its zero reply (stock divergence SD-167).
    pub vbios_load_record: Option<crate::gpu::rom_acquire::LoadRecord>,
    /// The VBIOS ECC gate (OBJVBIOS+0x2c2 / +0x53c bit 0 in 580.178.04): `Some(bit)` from
    /// PROM BIT `'i'` v2 data byte `0x43` (`nvml_ctrl::read_prom_vbios_ecc_capable`), `None`
    /// where stock leaves the gate unset or it was not read. `Some(false)` makes
    /// `0x2080012f` answer `NV_ERR_NOT_SUPPORTED`, and `0x20800157` when `ecc_modes` is `None`.
    /// Every activation reads it: GV100, Maxwell and Pascal (`read_vbios_facts`), and boards with
    /// GSP-RM (`apply_ga10x_vbios_facts`).
    pub vbios_ecc_capable: Option<bool>,
    /// VBIOS Thermal Device Table 1.0 (`BIT 'P'` v2 slot `0x14`) used to serve `0x20808536`
    /// on non-GP100/non-GV100 boards; `None` falls back to the GV100 thermal device table.
    pub vbios_thermal_device: Option<&'static crate::rmapi::nvml_ctrl::VbiosThermalDevice>,
    pub vbios_thermal_policy:
        Option<crate::rmapi::nvml_ctrl::VbiosTableRef<crate::rmapi::nvml_ctrl::VbiosThermalPolicy>>,
    /// Decoded VBIOS Thermal Channel Table (`BIT 'P'` v2 slot `0x48`), `None` when not read or
    /// unsupported so GV100 keeps its prior reply.
    pub vbios_thermal_channel: Option<
        crate::rmapi::nvml_ctrl::VbiosTableRef<crate::rmapi::nvml_ctrl::VbiosThermalChannel>,
    >,
    /// Tesla P100 PCIe 16 GB (10de:15f8), GP102 and GP104 (the name is historical): the GPU
    /// PDI from the fuse words at
    /// `pdi_fuse_offsets` (`gp100_pdi_from_fuses`), read by the Maxwell/Pascal activation.
    /// `None` elsewhere or when not read: `0x20800102` then answers `NOT_SUPPORTED` for the PDI.
    pub gp100_pdi: Option<u64>,
    /// Tesla P100 PCIe 16 GB (10de:15f8) only: the chip SKU from the VBIOS (BIT `'i'` data +
    /// 0x30, `nvml_ctrl::read_prom_chip_sku`), NUL-terminated; all zero while unknown.
    pub vbios_chip_sku: [u8; 4],
    /// Maxwell to GV100: the answer of `0x2080a084` (`nvml_ctrl::read_prom_boost_caps`). `None`
    /// elsewhere or when not read (stock divergence SD-137).
    pub vbios_boost_caps: Option<u32>,
    /// GM107: the maximum clocks (`nvml_ctrl::read_prom_max_clocks`), for the replies only. `None`
    /// elsewhere or when not read: the replies then keep the boost clock and a constant.
    pub vbios_max_clocks: Option<crate::rmapi::nvml_ctrl::MaxClocks>,
    /// GM107: the VBIOS names no virtual P-state for NVML's "Max Customer Boost"
    /// (`nvml_ctrl::read_prom_no_customer_boost`). `false` elsewhere or when not read.
    pub vbios_no_customer_boost: bool,
    /// GM107: word `+0x0c` of `0x2080a080` (`nvml_ctrl::read_prom_perf_points`). `None`
    /// elsewhere or when not read: the reply then keeps the GV100 word.
    pub vbios_perf_points: Option<u32>,
    /// GM107: the event mask of `0x20808542` (`nvml_ctrl::gm107_thermal_events`), with the same
    /// fallback.
    pub thermal_events: Option<u32>,
    /// GM107: stock's public video clock is SYS2CLK (`maxwell_clock::gm107_video_is_sys2clk`),
    /// read when the GPU is activated. `0x20809004` then answers NVDCLK with the SYS clock
    /// (stock divergence SD-140).
    pub gm107_video_is_sys2clk: bool,
    /// Live clock frequencies (kHz), GPU utilization (%), and board power (mW) refreshed at 1 Hz.
    pub live_gpc_khz: u32,
    pub live_xbar_khz: u32,
    pub live_sys_khz: u32,
    pub live_nvd_khz: u32,
    pub live_mclk_khz: u32,
    /// Validity of the live memory-clock read, kept with the facts for this GPU.
    pub mclk_state: crate::gpu::telemetry_validity::State,
    /// True once `live_mclk_khz` has been populated from a successful live hardware sample.
    pub live_mclk_observed: bool,
    /// True while the idle P-state governor is holding a P8 low-power state (`<= 555 MHz`).
    pub live_pstate_low_power: bool,
    /// Why the runtime worker holds the GPC clock below its target
    /// (`thermal_power::CLOCK_REASON_*`); 0 without a worker.
    pub clock_reasons: u32,
    /// Time for which the power limit held the GPC clock below the rated clock, in ns, since the
    /// runtime worker started.
    pub power_cap_time_ns: u64,
    pub live_power_mw: u32,
    pub power_limit_mw: u32,
    /// Accepted operator power-limit request in mW; 0 means no override (including RMAPI
    /// reset-to-default). Kept separate from `power_limit_mw` (effective, envelope-clamped)
    /// so a temporary fallback envelope can constrain the cap without erasing the request.
    pub power_limit_request_mw: u32,
    /// User-configured GV100 GPC locked clock range (`0x2080e0af`, `nvidia-smi -lgc` / `-rgc`).
    pub locked_gpc_range: crate::gpu::gv100_p0_boost::LockedGpcRange,
    /// Board power policy envelope `(min, default, max)` parsed from VBIOS `PWR_POLICY`
    /// (BIT `'P'` slot `0x2c`, `tgpPolicyIdx`), when available; overrides the static
    /// PCI-ID fallback in `nvml_ctrl::pwr_limits_for_board`.
    pub vbios_pwr_limits: Option<crate::rmapi::nvml_ctrl::PwrLimits>,
    /// The VBIOS has no total GPU power policy (its index is 0xff) and `vbios_pwr_limits` comes
    /// from the next one that NVML reads.
    pub vbios_pwr_limits_not_tgp: bool,
    /// The VBIOS of a Maxwell or Pascal GPU was read and names no board power limit. `false`
    /// when a read failed: [`Self::pwr_limits`] then gives the fallback limits.
    pub vbios_no_pwr_limit: bool,
    /// VBIOS-discovered TI INA3221 board power monitor coordinates (`BIT 'P'` `+0x28` + DCB),
    /// used for live pre-GSP board power telemetry.
    pub vbios_ina3221: Option<crate::rmapi::nvml_ctrl::VbiosIna3221>,
    pub live_gpu_util_pct: u32,
    pub live_mem_util_pct: u32,
    /// Encoder and decoder utilisation of the GV100 idle counters.
    pub live_video_util: crate::gpu::pmu_pmgr::VideoUtil,
    /// Core voltage in uV for hwmon; 0 = no reading.
    pub live_volt_uv: u32,
    /// VBIOS Voltage Device Table 5.0 PWM regulator parameters (`BIT 'P'` slot `0x0c`),
    /// used on pre-GSP GPUs to compute live core voltage from `NV_THERM_VID0_PWM`/`VID1_PWM`.
    pub vbios_volt_pwm: Option<crate::rmapi::nvml_ctrl::VbiosVoltPwmV50>,
    /// Whether stock 580.178.04 builds its VOLT 3.x rail, device and policy groups from this
    /// VBIOS ([`crate::rmapi::nvml_ctrl::read_prom_vbios_volt3x_built`]); `None` when not
    /// read or not modelled. Decides the `0x20802605` reply.
    pub vbios_volt3x_built: Option<bool>,
    /// The `0x20802605` reply of the legacy volt load
    /// ([`crate::rmapi::nvml_ctrl::read_prom_volt_legacy_block`]), read only when
    /// `vbios_volt3x_built` is `Some(false)`.
    pub volt_legacy_block: Option<[u8; 20]>,
    /// Whether the VBIOS Fan Cooler Table (`BIT 'P'` slot `0x58`) constructs at least one
    /// active Fan Cooler (`type == 1 || type == 2`); `Some(false)` suppresses PWM polling on
    /// passive/headless cards so `0x2080852e`/`0x2080852f` report no cooler (`Fan Speed : N/A`).
    pub vbios_fan_cooler_built: Option<bool>,
    /// Primary active cooler PWM polarity from VBIOS DCB 4.1 GPIO (`true` = active-low).
    pub vbios_fan_pwm_inverted: bool,
    /// Live fan PWM duty, encoded as `UFXP16_16` in `0..=0x10000`, or `None` when inactive/headless.
    /// Polled from the `NV_THERM_PWM0`/`PWM1` pair, but not on GV100: there only the runtime worker may
    /// publish it (`NV_PGC6_SCI_FAN` / PMU `FAN_COOLER`).
    pub live_fan_pwm_fxp16: Option<u32>,
    /// Active GV100 cooler slot and host type, retained across transient PMU `GET_STATUS`
    /// fallbacks (`None` on legacy Maxwell/Pascal BAR0 path).
    pub live_fan_cooler_identity: Option<crate::gpu::fan_cooler::LiveFanCoolerIdentity>,
    /// Live PMU `FAN_COOLER` `GET_STATUS` extended fields (`rpmCurr`, `pwmRequested`,
    /// `bMaxFanActive`, type-2 tach-corr `pwmActual`/`rpmTarget`/`rpmLast`, and bounds);
    /// `None` on legacy Maxwell/Pascal BAR0 `THERM_PWM` readout.
    pub live_fan_pmu_status: Option<crate::gpu::fan_cooler::LivePmuFanStatus>,
    /// Non-zero activation generation binding this GPU's RM fan fields to its active runtime
    /// publication slot (`0` when stopped/retired so stale samples are never applied).
    pub live_fan_gen: u32,
    /// Live BAR0 GV100/Pascal FBPA DRAM ECC counters refreshed at 1 Hz (volatile deltas since
    /// module load, baselined on first snapshot so sticky hardware latches clear on reload).
    pub live_ecc: LiveEccState,
    /// Active FBPA subpartition bitmask (`i * 2 + s`) decoded from PTOP/FUSE registers even when
    /// full DRAM/L2 `fb_geo` decode is unavailable.
    pub ecc_active_subp_mask: Option<u32>,
    /// Live PCIe Link Capabilities & Link Control/Status read from PCIe config space
    /// for pre-GSP GPUs (`0x2080_1802` / `0x2080_1823`). `None` falls back to static defaults.
    pub pcie_link_caps: Option<crate::gpu::cpu_rm_info::LinkCaps>,
    pub props: GpuProps,
    /// `PDB_PROP_GPU_PRIMARY_DEVICE` (the BOOT_MASTER bit of `NV0000_CTRL_GPU_ID_INFO`): the boot VGA device or
    /// the GPU of a firmware framebuffer console, as the PCI adapter found it.
    pub primary_device: bool,
    /// `PDB_PROP_GPU_IS_MOBILE` (GPU+0x94c, the MOBILE bit of `NV0000_CTRL_GPU_ID_INFO`): `bIsMobile` of the GSP-RM
    /// static config (`kgspInitRm`).
    pub mobile: bool,
    /// ZERO_FB SoC, with the SDM display present (true) or iGPU alone (false).
    /// None until confirmed by GSP, and for discrete GPUs.
    pub zero_fb_display: Option<bool>,
}

/// What is known of the copy-engine class update of KernelCE StateLoad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CeState {
    /// The load has not run: every constructed copy engine still owns its classes.
    NotLoaded,
    /// The load is taken as done but the PCE-LCE registers could not be read.
    Unknown,
    /// The PCE-LCE words the registers held.
    Loaded(CeMapping),
    /// A live CE topology refresh failed to read back a confirmed mapping; blocks copy-class
    /// admission and topology-dependent CE queries (`GET_CE_PCE_MASK`, `GET_ALL_CAPS`) until
    /// a subsequent refresh publishes a verified `Loaded` mapping.
    Invalidated,
}

/// Bytes and words of the GPU object that no routine of this driver produces. The values a
/// GV100 has after the original's constructors are the defaults (all zero); the oracle
/// varies each to pin the handler logic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuProps {
    /// GPU+0xe00 (IS_VIRTUAL).
    pub is_virtual: bool,
    /// Memory manager (GPU+0x1ed0) +0xd04, bUseVirtualCopyOnSuspend.
    pub use_virtual_copy_on_suspend: bool,
    /// GPU+0x4de6 (passthrough).
    pub passthru: bool,
    /// GPU+0x4de3, +0x4de4, +0x4de5, +0x90e, +0x4de2: simulation and emulation properties.
    /// On hardware `_nv030643rm` derives them from BAR0 0x1070 during the attach.
    pub simulation: [bool; 5],
    /// GPU+0xd38, the fourth field of 0x20801701. No attach routine writes it.
    pub subrevision: u8,
    /// GPU+0x52fc, reported by _nv057667rm for FB_INFO index 0x24.
    pub cache_only_mode: bool,
    /// GPU+0x541f, the reply of 0x20808162 on GV100.
    pub byte_541f: u8,
    /// GPU+0x6d66.., the replies of 0x20808159.
    pub byte_table: [u8; BYTE_TABLE_ENTRIES],
    /// GPU+0x1e2c: compute mode rules (0 default, 1 exclusive thread, 2 prohibited,
    /// 3 exclusive process). Set by 0x20800130, which has no body here.
    pub compute_mode_rules: u32,
    /// GPU+0x1e34: client that holds the compute-mode reservation, or 0.
    pub compute_reservation: u32,
    /// GPU+0x93f, an input of the host capabilities (0x801402).
    pub byte_93f: bool,
    /// OBJBIF+0xbf0..: the PCIe atomics records (0x2080182a). Zero after the constructors.
    pub atomics: Atomics,
    /// KernelRc watchdog request counts and flags (0x2080220c, 0x20802210).
    pub watchdog: Watchdog,
    /// GPU+0x91b: SW state persistence enabled flag (`0x800287` `_nv022214rm`, `0x800288` `_nv022215rm`).
    pub sw_state_persistence: bool,
    /// GPU+0x1e38: compute-prohibited / drain-and-reset toggle (`0x20800143` `_nv057903rm`, `0x20800144` `_nv057811rm`).
    pub byte_1e38: bool,
    /// Per-device CUDA limit refcount (`0x801909` `_nv022243rm` `device+0x198`).
    pub cuda_limit_refs: u32,
    /// The last `powerState` a client set (`0x2080205b`) was battery. AC until then: stock divergence SD-129.
    pub on_battery: bool,
    /// `perf+0x881c8`: active clocking / power-mizer boost refcount (`0x2080a005`/`0x2080a006`).
    pub perf_boost_count: u32,
    /// `_nv029075rm+0x16c[0..3]`: resource lock counts (`0x20808163`/`0x20808164`).
    pub resource_locks: [u32; 3],
    /// Remove artificial 8-session concurrent NVENC limit (`0x20808163`, kind 0) on Pre-GSP GPUs
    /// when `unlock_nvenc_sessions=1` (matching GSP-RM `gsp_route::try_unlock_nvenc_acquire`).
    pub unlock_nvenc_sessions: bool,
    /// `rc+0x128`/`+0x129`: clean error history flags (`0x20802211`/`0x20802212`).
    pub rc_clean_err_hist: [u8; 2],
    /// `perf+0x337`: stateful perf flag (`0x2080a030` `_nv058385rm` / `0x2080a031` `_nv058522rm`).
    pub perf_flag_337: bool,
    /// Per-GPU HWPM & SM debugger (`0x83de`/`0x83df`/`0xb0cc`) state.
    pub hwpm: crate::gpu::hwpm::HwpmState,
    /// Compact live InfoROM cache populated from SPI/PROM (`inforom_spi`).
    pub inforom_valid: bool,
    pub inforom_obd_valid: bool,
    pub inforom_build_date: u32,
    pub inforom_img_version: [u8; 16],
    pub inforom_marketing: [u8; 24],
    pub inforom_serial: [u8; 16],
    pub inforom_part: [u8; 20],
    /// Generation-checked InfoROM `ECC` v4.1 per-partition aggregate counters (`16 × 8 u32`)
    /// when present; uses `VbiosTableRef` rather than `&'static` so `Copy` `GpuProps` values
    /// never alias cleared/rebound static storage.
    pub inforom_ecc_v41: Option<crate::rmapi::nvml_ctrl::VbiosTableRef<[[u32; 8]; 16]>>,
    /// Per-GPU L2 persisting way reservation (`l2_cache`), CILP/GFXP preemption (`cilp_preempt`),
    /// Fan 2.0/3.0 PWM cooler (`fan_cooler`), and PCIe BIF/ASPM (`pcie_bif`).
    pub l2_cache: crate::gpu::l2_cache::L2CachePartition,
    pub preempt: crate::gpu::cilp_preempt::PreemptController,
    pub fan: crate::gpu::fan_cooler::FanCoolerState,
    pub pcie_bif: crate::gpu::pcie_bif::PcieBifState,
    /// Per-GPU RC watchdog (`rc_watchdog`) and eDP panel power sequencer (`edp_power`).
    pub rc_watchdog: crate::gpu::rc_watchdog::RcWatchdog,
    pub edp_power: crate::gpu::edp_power::EdpPowerSequencer,
}

impl GpuProps {
    pub const fn new() -> Self {
        Self {
            is_virtual: false,
            use_virtual_copy_on_suspend: false,
            passthru: false,
            simulation: [false; 5],
            subrevision: 0,
            cache_only_mode: false,
            byte_541f: 0,
            byte_table: [0; BYTE_TABLE_ENTRIES],
            compute_mode_rules: 0,
            compute_reservation: 0,
            byte_93f: false,
            atomics: Atomics::new(),
            watchdog: Watchdog::new(),
            sw_state_persistence: false,
            byte_1e38: false,
            cuda_limit_refs: 0,
            on_battery: false,
            perf_boost_count: 0,
            resource_locks: [0; 3],
            unlock_nvenc_sessions: true,
            rc_clean_err_hist: [0; 2],
            perf_flag_337: false,
            hwpm: crate::gpu::hwpm::HwpmState::new(),
            inforom_valid: false,
            inforom_obd_valid: false,
            inforom_build_date: 0,
            inforom_img_version: [0; 16],
            inforom_marketing: [0; 24],
            inforom_serial: [0; 16],
            inforom_part: [0; 20],
            inforom_ecc_v41: None,
            l2_cache: crate::gpu::l2_cache::L2CachePartition::gv100(),
            preempt: crate::gpu::cilp_preempt::PreemptController::gv100(),
            fan: crate::gpu::fan_cooler::FanCoolerState::new(),
            pcie_bif: crate::gpu::pcie_bif::PcieBifState::new(
                crate::gpu::pcie_bif::PcieSpeed::Gen3,
            ),
            rc_watchdog: crate::gpu::rc_watchdog::RcWatchdog::new(),
            edp_power: crate::gpu::edp_power::EdpPowerSequencer::new(),
        }
    }

    /// Derives GPU+0x4de6 (`passthru`) following `_nv031028rm`:
    /// `true` on physical PCI GPUs (`!is_virtual && !simulation[4]`) when the
    /// host hypervisor exposes `is_hvm && is_passthru_capable`.
    pub const fn derive_passthru(&self, passthru_capable_hypervisor: bool) -> bool {
        passthru_capable_hypervisor && !self.is_virtual && !self.simulation[4]
    }

    /// Applies a live SPI/PROM InfoROM snapshot into this GPU's compact RM cache,
    /// clearing any previous scan first so stale InfoROM / OBD fields never survive a rescan.
    pub fn apply_inforom(&mut self, ir: &crate::gpu::inforom_spi::LiveInfoRom) {
        self.inforom_valid = false;
        self.inforom_obd_valid = false;
        self.inforom_build_date = 0;
        clear(&mut self.inforom_img_version);
        clear(&mut self.inforom_marketing);
        clear(&mut self.inforom_serial);
        clear(&mut self.inforom_part);
        self.inforom_ecc_v41 = None;
        if !ir.valid {
            return;
        }
        self.inforom_valid = true;
        let _ = ir.format_image_version(&mut self.inforom_img_version);
        if let Some(obd) = ir.obd {
            self.inforom_obd_valid = true;
            self.inforom_build_date = obd.build_date;
            self.inforom_marketing = obd.marketing_name;
            self.inforom_serial = obd.serial_number;
            self.inforom_part = obd.part_number;
        }
    }

    /// Scans live BAR0 `NV_PROM_DATA` (`0x300000..0x3fffff`) into caller-supplied
    /// scratch storage (keeping kernel stack frames bounded) and applies any valid
    /// InfoROM / `OBD` metadata to this GPU's RM property cache before controls dispatch.
    #[inline(never)]
    pub fn populate_inforom_from_prom<R: crate::gpu::registers::RegisterIo>(
        &mut self,
        regs: &mut R,
        scratch: &mut crate::gpu::inforom_spi::InfoRomScanScratch,
    ) {
        crate::gpu::inforom_spi::scan_inforom_from_prom_with_scratch(regs, scratch);
        self.apply_inforom(&scratch.info);
    }
}

impl Default for GpuProps {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuFacts {
    /// Architecture-appropriate baseline `(base_gpc_khz, boost_gpc_khz, mclk_khz)` defaults
    /// for Pre-GSP families when no live PMU/PLL reading has overridden them (#141).
    /// A zero `mclk_khz` means the memory clock is unknown until a live reading arrives.
    pub fn arch_clock_defaults(boot0: u32) -> (u32, u32, u32) {
        let arch = (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f)) << 4;
        let imp = (boot0 >> 20) & 0xf;
        match (arch, imp) {
            (0x150, 0xb) => Self::gv11b_clock_defaults(),
            // GP100 (Tesla P100 / CMP 100-100): 1189.5 MHz base, 1328 MHz boost, 715.5 MHz HBM2.
            (0x130, 0x0) => (1_189_500, 1_328_000, 715_500),
            // GP102..GP108 (Pascal GDDR5/GDDR5X): 1480.5 MHz base, 1582 MHz boost, 1251 MHz MCLK.
            (0x130, _) => (1_480_500, 1_582_000, 1_251_000),
            // GM10x / GM20x (Maxwell): 1126.5 MHz base, 1215 MHz boost, 1752 MHz MCLK.
            (0x110 | 0x120, _) => (1_126_500, 1_215_000, 1_752_000),
            // GV100 (Tesla V100) and default: 1290 MHz base, 1530 MHz boost, 877.5 MHz HBM2.
            _ => (1_290_000, 1_530_000, 877_500),
        }
    }

    /// MCLK value shared by RM and hwmon. Failed live reads suppress stale/default values;
    /// unread preserves the architecture-seeded value, and zero is never reported.
    pub fn reported_mclk_khz(&self) -> Option<u32> {
        (self.mclk_state != crate::gpu::telemetry_validity::State::Failed
            && self.live_mclk_khz != 0)
            .then_some(self.live_mclk_khz)
    }

    /// GV11B (Xavier) has no VBIOS P-state table: BPMP owns GPCCLK and EMC.
    /// Base and boost are the BPMP OPP ceilings of the default and maximum
    /// nvpmodel power envelopes. EMC is SoC DRAM, not a GPU MCLK, so it is
    /// left unknown (0) rather than borrowed from another board.
    fn gv11b_clock_defaults() -> (u32, u32, u32) {
        use crate::gpu::gv11b_dvfs::max_gpcclk_for_power_mw;
        use crate::rmapi::nvml_ctrl::GV11B_PWR_LIMITS;

        let base_khz = max_gpcclk_for_power_mw(GV11B_PWR_LIMITS.default_mw);
        let boost_khz = max_gpcclk_for_power_mw(GV11B_PWR_LIMITS.max_mw);
        (base_khz, boost_khz, 0)
    }

    pub fn new(boot0: u32, device_id: u32, subsystem_id: u32, revision: u8) -> Self {
        let arch = (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f)) << 4;
        let imp = (boot0 >> 20) & 0xf;
        let (base_gpc_khz, _, default_mclk_khz) = Self::arch_clock_defaults(boot0);
        let default_pwr_mw =
            crate::rmapi::nvml_ctrl::pwr_limits_for_board([arch, imp, 0], device_id).default_mw;
        Self {
            primary_device: false,
            mobile: false,
            zero_fb_display: None,
            boot0,
            pci_device_id: device_id,
            pci_subsystem_id: subsystem_id,
            pci_revision: revision as u32,
            is_vgx: false,
            vgx_fuse_read: false,
            nvenc_caps_words: None,
            vbios_nvenc_flags: None,
            vbios_nvenc_flags_failed: false,
            attach_unread: 0,
            ce_words: 0,
            fb_words: 0,
            brand_caps: 0,
            pci_class: 0,
            display_fuse: None,
            swept: false,
            ce: CeState::NotLoaded,
            gp104_topology: None,
            video: None,
            vram_total_bytes: 0,
            bars: None,
            fb_topology: None,
            gr_fs: None,
            gpc_mask: None,
            gr_pes: None,
            gv100_gr_static_info_loaded: false,
            fb_geo: None,
            l2_layout: None,
            ecc_enabled: false,
            ecc_enabled_known: false,
            gv100_ecc_units: None,
            ecc_modes: None,
            active_nvlink_mask: 0,
            nvlink_links: [crate::gpu::nvlink::NvlinkLiveLinkInfo {
                active: false,
                remote_gpu_id: 0,
                remote_link: 0,
            }; 6],
            // 0 = unknown until a valid live hardware thermal reading arrives (#141 fail-safe:
            // never report a synthetic healthy temperature to chassis fan daemons).
            temp_celsius: 0,
            hbm_celsius: None,
            gpu_initialized: false,
            uuid: [0; 16],
            gpu_name: [0; 64],
            gp100_inforom: None,
            bios_version: 0x8800_4300,
            bios_oem_version: 0x03,
            bios_version_read: false,
            gv100_nvlink_caps: None,
            vbios_clocks: None,
            vbios_tesla_clocks: None,
            thermal_event_regs: None,
            maxwell_thermal_limits: None,
            perf_test_spec: None,
            vbios_load_record: None,
            vbios_ecc_capable: None,
            vbios_thermal_device: None,
            vbios_thermal_policy: None,
            vbios_thermal_channel: None,
            gp100_pdi: None,
            vbios_chip_sku: [0; 4],
            vbios_boost_caps: None,
            vbios_max_clocks: None,
            vbios_no_customer_boost: false,
            vbios_perf_points: None,
            thermal_events: None,
            gm107_video_is_sys2clk: false,
            live_gpc_khz: base_gpc_khz,
            live_xbar_khz: 0x0012_c4b0, // 1230 MHz
            live_sys_khz: if Self::video_clock_is_sys(boot0, device_id) {
                0 // unknown until the first read of the board
            } else {
                0x0012_4f80 // 1200 MHz
            },
            live_nvd_khz: 0x0011_bb10, // 1162 MHz
            live_mclk_khz: default_mclk_khz,
            mclk_state: crate::gpu::telemetry_validity::State::Unread,
            live_mclk_observed: false,
            live_pstate_low_power: false,
            clock_reasons: 0,
            power_cap_time_ns: 0,
            live_power_mw: 0, // 0 = no live PMGR/INA3221 telemetry yet
            power_limit_mw: default_pwr_mw,
            power_limit_request_mw: 0,
            locked_gpc_range: crate::gpu::gv100_p0_boost::LockedGpcRange::UNLOCKED,
            vbios_pwr_limits: None,
            vbios_pwr_limits_not_tgp: false,
            vbios_no_pwr_limit: false,
            vbios_ina3221: None,
            live_gpu_util_pct: 0,
            live_mem_util_pct: 0,
            live_video_util: Default::default(),
            // 0.83 V is GV100's VBIOS boot voltage. GP100 has no voltage reading on this path, so
            // it starts at 0 = unknown and hwmon offers no `in0_input` (`with_volt_uv`).
            live_volt_uv: if (arch, imp) == (0x130, 0) {
                0
            } else {
                830_000
            },
            vbios_volt_pwm: None,
            vbios_volt3x_built: None,
            volt_legacy_block: None,
            vbios_fan_cooler_built: None,
            vbios_fan_pwm_inverted: false,
            live_fan_pwm_fxp16: None,
            live_fan_cooler_identity: None,
            live_fan_pmu_status: None,
            live_fan_gen: 0,
            live_ecc: LiveEccState::new(),
            ecc_active_subp_mask: None,
            pcie_link_caps: None,
            props: GpuProps::new(),
        }
    }
    /// Whether `0xc0e1` has verified hardware FB geometry (`is_gp100()` or decoded `fb_geo`).
    pub fn has_verified_c0e1_geometry(&self) -> bool {
        self.is_gp100() || self.fb_geo.is_some()
    }
    /// Collapses a 32-bit active FBPA subpartition mask (`i * 2 + s`) into a 16-bit active
    /// physical FBPA partition mask. Shared across `subp_mask_ecc_layout` and kernel polling
    /// (`rmapi_node::gpu_ecc_partition_mask`).
    pub fn subp_mask_to_fbpa_mask(active_subp_mask: u32) -> u16 {
        let mut active_fbpa_mask = 0u16;
        let mut p = 0usize;
        while p < 16 {
            if (active_subp_mask & (0b11u32 << (p * 2))) != 0 {
                active_fbpa_mask |= 1u16 << p;
            }
            p += 1;
        }
        active_fbpa_mask
    }
    /// Derives `(partition_count, subpartition_count)` from a non-zero active FBPA subpartition
    /// mask (`i * 2 + s`). Shared across `fb_geo_ecc_layout` and `c0e1_ecc_geometry`.
    fn subp_mask_ecc_layout(active_subp_mask: u32) -> (u32, u32) {
        let parts = u32::from(Self::subp_mask_to_fbpa_mask(active_subp_mask))
            .count_ones()
            .clamp(1, 16);
        let subp = if (active_subp_mask & 0xaaaa_aaaa) != 0 {
            2
        } else {
            1
        };
        (parts, subp)
    }
    /// Centralizes `(partition_count, subpartition_count, active_subp_mask)` derivation from
    /// `FbGeometry` for both `c0e1_ecc_geometry` and `expected_live_ecc_subp_mask`.
    ///
    /// When `active_subp_mask == 0`, requires a valid 64-bit-aligned full-partition bus width
    /// (`64..=1024` bits, `1..=16` 2-subpartition FBPAs) so asymmetric widths (e.g. 224-bit)
    /// fail closed (`None`) instead of silently truncating a trailing 32-bit subpartition.
    fn fb_geo_ecc_layout(geo: FbGeometry) -> Option<(u32, u32, u32)> {
        if geo.active_subp_mask != 0 {
            let (parts, subp) = Self::subp_mask_ecc_layout(geo.active_subp_mask);
            return Some((parts, subp, geo.active_subp_mask));
        }
        if geo.bus_width == 0 || !geo.bus_width.is_multiple_of(64) {
            return None;
        }
        let parts = geo.bus_width / 64;
        if !(1..=16).contains(&parts) {
            return None;
        }
        let mask = if parts == 16 {
            u32::MAX
        } else {
            (1u32 << (parts * 2)) - 1
        };
        Some((parts, 2, mask))
    }
    /// Known active FBPA subpartition mask (`i * 2 + s`) derived from `fb_geo` or PTOP/FUSE, or
    /// `None` when geometry has not yet been decoded. Note that `Some(u32::MAX)` is a valid
    /// known mask (e.g. an un-floorswept 16-partition GV100/GP100 with 32 active subpartitions).
    pub fn known_live_ecc_subp_mask(&self) -> Option<u32> {
        if let Some(fb) = self.fb_geo {
            if let Some((_, _, mask)) = Self::fb_geo_ecc_layout(fb) {
                return Some(mask);
            }
        }
        self.ecc_active_subp_mask.filter(|&m| m != 0)
    }
    /// Expected active FBPA subpartition mask (`i * 2 + s`), excluding floorswept partitions.
    /// When non-GP100 geometry (`fb_geo`) is unavailable or ambiguous, returns all 32
    /// subpartitions (`u32::MAX`) rather than guessing a subset so incomplete polls cannot be
    /// marked valid.
    pub fn expected_live_ecc_subp_mask(&self) -> u32 {
        self.known_live_ecc_subp_mask().unwrap_or(u32::MAX)
    }
    /// Updates session-volatile BAR0 FBPA DRAM ECC counts from a raw hardware register
    /// snapshot (`per_fbpa_*` mapped onto subpartition 0 with all partitions valid).
    pub fn update_live_ecc_snapshot(&mut self, raw_sbe: &[u64; 16], raw_dbe: &[u64; 16]) {
        let mut snap = crate::gpu::hbm_clock::FbpaEccSnapshot::zero();
        let mut i = 0usize;
        while i < 16 {
            snap.per_subp_sbe[i][0] = raw_sbe[i];
            snap.per_subp_dbe[i][0] = raw_dbe[i];
            snap.valid_subp_mask |= 1u32 << (i * 2);
            i += 1;
        }
        self.live_ecc.update_from_snapshot(&snap, 0);
    }
    /// Updates session-volatile BAR0 FBPA DRAM ECC counts from a full `FbpaEccSnapshot`,
    /// requiring all expected active subpartitions (excluding floorswept FBPAs) to succeed.
    pub fn update_live_ecc_from_snapshot(&mut self, snap: &crate::gpu::hbm_clock::FbpaEccSnapshot) {
        let expected = self.expected_live_ecc_subp_mask();
        self.live_ecc.update_from_snapshot(snap, expected);
    }
    /// Clears live BAR0 FBPA DRAM ECC telemetry when the producer runtime retires so no
    /// stale counts or prior baseline leak into a subsequent session.
    pub fn clear_live_ecc(&mut self) {
        self.live_ecc.clear();
    }
    /// State of the class database, when its inputs are known. After the sweep the display
    /// fuse decides which records are left; without a read of it the list is unavailable.
    pub fn class_stage(&self) -> Option<Stage> {
        if !self.swept {
            return Some(Stage::Constructed);
        }
        let fuse = self
            .display_fuse
            .or_else(|| self.is_gv11b().then_some(DisplayFuse { jtag: 0, fuse: 1 }))?;
        if let Some(topology) = self.gp104_topology {
            return Some(Stage::Loaded(fuse, !u32::from(topology.present)));
        }
        Some(match self.ce {
            CeState::Loaded(mapping) => kernel_ce::stage(fuse, &mapping),
            // With the mapping unknown the class list is taken as unaffected, which holds
            // unless every copy engine is stubbed.
            CeState::NotLoaded | CeState::Unknown => Stage::Swept(fuse),
            // Failed post-switch snapshot: stub all 9 copy engines so copy-class admission is
            // blocked until a subsequent refresh reads back a verified CE mapping.
            CeState::Invalidated => Stage::Loaded(fuse, 0x1ff),
        })
    }
    /// The class database the engine table is built from; unknown on GV100 when the copy-engine
    /// registers were not read. Maxwell/Pascal fall back to `Stage::Swept(fuse)`.
    pub fn engine_stage(&self) -> Option<Stage> {
        if self.swept
            && matches!(self.ce, CeState::Unknown | CeState::Invalidated)
            && self.is_gv100()
        {
            return None;
        }
        self.class_stage()
    }
    /// `_nv030823rm`: architecture, implementation and revision from PMC_BOOT_0.
    pub fn arch(&self) -> [u32; 3] {
        let boot0 = self.boot0;
        let architecture = (boot0 >> 3 & 0x20 | boot0 >> 24 & 0x1f) << 4;
        let implementation = boot0 >> 20 & 0xf;
        let revision = (boot0 >> 4 & 0xf) << 4 | boot0 & 0xf;
        [architecture, implementation, revision]
    }
    /// Revision in the GPU part number (`0x208001a4`): major in bits 7:4, minor in bits 3:0.
    /// Stock 580.178.04 `_nv030823rm` takes it from PMC_BOOT_42 (bits 19:16 and 15:12) when the
    /// adapter is initialised; here it is PMC_BOOT_0 bits 7:0 (stock divergence SD-133). A GSP-RM GPU
    /// keeps A1.
    pub fn part_revision(&self) -> u32 {
        if self.uses_gsp_rm() {
            0xa1
        } else {
            self.arch()[2]
        }
    }
    /// GMMU format of the chip's architecture; an architecture `chip_arch` does not list
    /// answers as version 2, which is what this module assumed for every chip before.
    pub fn mmu_format(&self) -> MmuFormat {
        ArchFamily::from_boot42_arch(self.arch()[0] >> 4)
            .map_or(MmuFormat::Ver2, ArchFamily::mmu_format)
    }
    /// Big page size of a space that names none on this chip (`vaspace::default_big_page`).
    /// GM10x (arch 0x11: GM107, GM108) is the family whose instance block has no
    /// per-space big page bit (`ChipProfile::supports_per_vas_big_page`).
    pub fn default_big_page(&self) -> u32 {
        let family = ArchFamily::from_boot42_arch(self.arch()[0] >> 4);
        vaspace::default_big_page(
            self.mmu_format(),
            !matches!(family, Some(ArchFamily::Maxwell1)),
        )
    }
    /// Total usable framebuffer size, including the driver's existing 512 MiB fallback
    /// above the managed video region when the explicit total is not known.
    pub fn usable_vram_bytes(&self) -> u64 {
        if self.vram_total_bytes != 0 {
            self.vram_total_bytes
        } else {
            self.video
                .map_or(0, |v| v.last.saturating_add(1).saturating_add(0x2000_0000))
        }
    }
    /// Stock `_nv057824rm`'s `0x20800188` answer for chips whose GMMU page properties
    /// are modeled here. Stock's `_nv040816rm` fallback returns 128 KiB when KernelGmmu
    /// `+0x4e8` is set (GM200/GM204/GM206, from `_nv054326rm`), otherwise KernelGmmu `+0x498`.
    /// On GM107/GM108, `_nv040636rm` computes `+0x498` from the same framebuffer threshold as
    /// `gpu+0x92c`, so the handler reuses `sparse_texture_compute_default` there.
    /// `_nv040666rm` is the KernelGmmu `ConstructEngine` body; when existing
    /// `gpu+0x52fc` (`cache_only_mode`)
    /// is set it clears the `+0x6728/+0x6729` tiers. This runs after GPU construction and
    /// before GMMU InitLocked/Load. The dormant confidential-compute 2 MiB override,
    /// registry `RMFermiBigPageSize` (`+0x4e0`) and
    /// `RmDisableBigPagePerAddressSpace` (clears `+0x4e8`), and the `gpu+0x965` bypass value,
    /// are not modeled. [E] GV100 returns 2 MiB in all three
    /// stock UVM input states (the recorded GV100 stock UVM replies).
    pub fn max_supported_page_size(&self) -> u64 {
        let [architecture, implementation, _] = self.arch();
        match (architecture, implementation) {
            (0x120, 0 | 4 | 6) => 0x2_0000,
            (0x110, 7 | 8) => {
                if ctrl_ext::sparse_texture_compute_default(
                    architecture,
                    implementation,
                    self.usable_vram_bytes(),
                ) {
                    0x2_0000
                } else {
                    0x1_0000
                }
            }
            (0x130, 0 | 2 | 4 | 6 | 7 | 8) | (0x140, 0) if !self.props.cache_only_mode => 0x20_0000,
            (0x130, 0 | 2 | 4 | 6 | 7 | 8) | (0x140, 0) => u64::from(self.default_big_page()),
            _ => 0,
        }
    }
    /// The space a device of VA mode 0 or 1 is constructed with on this chip.
    pub fn default_space(&self) -> VaSpace {
        VaSpace::device_default(self.mmu_format(), self.default_big_page())
    }
    /// RM memory-allocation page geometry for this chip (`memmgrDeterminePageSize_IMPL`,
    /// `memmgrAllocDetermineAlignment_GM107`, `kgmmuIsHugePageSupported`).
    ///
    /// MMU version 1 chips (Kepler/Maxwell) have no 2 MiB huge pages and use the chip's
    /// big page size ([`Self::default_big_page`]: 128 KiB on GM10x, 64 KiB on GM20x).
    /// MMU version 2/3 chips (Pascal+) use 64 KiB big pages and 2 MiB huge pages.
    pub fn page_geometry(&self) -> memory::PageGeometry {
        if self.mmu_format() == MmuFormat::Ver1 {
            memory::PageGeometry {
                big_page: u64::from(self.default_big_page()),
                huge_page: false,
            }
        } else {
            memory::PageGeometry::V2_DEFAULT
        }
    }
    /// The stock chip index (`_nv005860rm` and the other property initializers) of a Maxwell or
    /// Pascal GPU, from its PMC_BOOT_0 architecture and implementation through the chip profiles.
    /// `None` for every other GPU, Tegra parts and GV100 included.
    pub fn maxwell_pascal_chip_index(&self) -> Option<u32> {
        self.maxwell_pascal_chip().map(|profile| profile.hal_index)
    }
    /// The chip profile of a Maxwell or Pascal GPU (see `maxwell_pascal_chip_index`).
    /// Kepler profiles share this lookup but are not Maxwell/Pascal: their 470 RM
    /// caps, clocks and DMA tables have not been ported, so exclude them here.
    pub fn maxwell_pascal_chip(
        &self,
    ) -> Option<&'static crate::gpu::legacy_hal::chip::ChipProfile> {
        let [architecture, implementation, _] = self.arch();
        let architecture = u8::try_from(architecture >> 4).ok()?;
        let profile = crate::gpu::legacy_hal::chip::profile_for_arch_impl(
            architecture,
            implementation as u8,
        )?;
        (!profile.id.is_kepler()).then_some(profile)
    }
    /// Stores the rail voltage: the one the PMU confirmed, else what the rail PWM is set to.
    /// GV100 images have no table for `vbios_volt_pwm`, and its PWM needs none. A chip without a
    /// PWM to read keeps its value.
    ///
    /// Without a settled PWM it stores 0, unknown, which leaves the voltage out of the hwmon
    /// sample. Returns whether the PWM gave no valid setting at all; hwmon then has to drop its
    /// older reading at once. While a new setting is only pending, the rail is still at the older
    /// one, which may stay readable until it expires.
    #[must_use]
    pub fn update_live_volt_uv(&mut self, confirmed: Option<u32>, rd: impl Fn(u64) -> u32) -> bool {
        use crate::gpu::pmu_volt::{PwmVoltScale, VidPwmSample};
        let uv = if let Some(uv) = confirmed.filter(|uv| (500_000..=1_500_000).contains(uv)) {
            Some(uv)
        } else if let Some(vp) = self.vbios_volt_pwm {
            vp.live_volt_uv(rd)
        } else if self.is_gv100() {
            match PwmVoltScale::STANDARD.decode_sample(rd(0x2_0340), rd(0x2_0344)) {
                VidPwmSample::Settled(pwm) => Some(pwm.rail_uv),
                VidPwmSample::Pending(_) => Some(0),
                VidPwmSample::Invalid => None,
            }
        } else {
            return false;
        };
        self.live_volt_uv = uv.unwrap_or(0);
        uv.is_none()
    }
    /// The chip the commands of this module were established for (`GV100`, `0x140:0`).
    pub fn is_gv100(&self) -> bool {
        let [architecture, implementation, _] = self.arch();
        (architecture, implementation) == (0x140, 0)
    }
    /// Does this driver hold the GPU to the power limit of `nvidia-smi -pl`? Only the runtime
    /// engine of GV100 does (`PowerCapGovernor`), so not with `runtime_engines=0`. A chip that
    /// gets a governor is added here. GPUs with GSP-RM do not come here.
    pub fn has_power_governor(&self) -> bool {
        self.is_gv100() && self.gv100_gr_static_info_loaded
    }
    /// The framebuffer region that `0x20801320` reports: the client heap, whose size `HEAP_SIZE` of
    /// `0x20801303` also gives, and the number of L2 partitions. `None` while no engine runs, or if
    /// the framebuffer registers were not readable. Also `None` on GM108 and GM200 to GP100: their
    /// answer in stock was not executed.
    pub fn fb_region(&self) -> Option<(VideoRegion, u32)> {
        match self.arch() {
            [0x110, 7, _] | [0x130, 2 | 4 | 6 | 7 | 8, _] | [0x140, 0, _] => {
                Some((self.video?, self.fb_geo?.ltc_count))
            }
            _ => None,
        }
    }
    /// Updates `ecc_enabled` from `NV_PFB_FBPA_ECC_CONTROL` (`0x9a050c`, attach slot 22).
    /// A PRI-fault word leaves the previously known state unchanged.
    pub fn update_ecc_enabled(&mut self, ecc_ctl: u32) {
        if !crate::gpu::bar0_poll::is_pri_fault_word(ecc_ctl) {
            self.ecc_enabled = (ecc_ctl & 1) != 0;
            self.ecc_enabled_known = true;
        }
    }
    /// Returns `Some(ecc_enabled)` once `0x9a050c` has been read validly, or `None` while the
    /// ECC mode is still unknown (stock divergence SD-237).
    pub fn known_ecc_enabled(&self) -> Option<bool> {
        self.ecc_enabled_known.then_some(self.ecc_enabled)
    }
    /// Whether the ECC units are on: `None` where `0x2080012f` answers NOT_SUPPORTED.
    pub fn ecc_units_enabled(&self) -> Option<bool> {
        let physical = self.is_physical();
        // On GV100 `ecc_enabled` only decides when the unit states are unknown or mixed, or
        // off without a valid `EEN` (stock divergence SD-113).
        let units = self.gv100_ecc_units.filter(|_| physical && self.is_gv100());
        if units == Some(false) && self.flash_inforom().is_some_and(|ir| ir.een_valid) {
            return Some(false);
        }
        let on = self.ecc_enabled || units == Some(true);
        (!physical || (on && self.vbios_ecc_capable != Some(false))).then_some(on)
    }
    /// Neither a virtual nor a simulated GPU.
    pub fn is_physical(&self) -> bool {
        !self.props.is_virtual && !self.props.simulation[3] && !self.props.simulation[4]
    }
    /// 0x20801109 `NV2080_CTRL_CMD_FIFO_GET_INFO` (`_nv057711rm`) on a chip without GSP-RM.
    /// `channels` is the number of channel ids of the GPU. The indices without a proven
    /// value (0, 4, 6 to 9) give 0, as before.
    pub fn fifo_info_value(&self, index: u32, channels: u32) -> u32 {
        let gv100 = self.is_gv100();
        match index {
            1 => channels,
            // Channels in one group: `_nv040313rm`, `_nv040314rm`.
            2 if gv100 => channel::MAX_GROUP_CHANNELS as u32,
            2 => 32,
            // Subcontexts in one group. GV100 (`_nv040326rm`) reads 0x404030 bits 11:0, 0x40 on
            // the traced V100, because `_nv005792rm` sets KernelFifo+0x44d there; `_nv040325rm` is
            // GM107 and GM108, `_nv040327rm` GM200 to GP108.
            3 | 10 if gv100 => channel::MAX_SUBCONTEXTS,
            3 | 10 if self.arch()[0] == 0x110 => 1,
            3 | 10 => 2,
            // Default time slice in microseconds: `_nv040210rm`, `_nv040211rm`.
            5 => channel::DEFAULT_TIMESLICE_US as u32,
            _ => 0,
        }
    }
    /// MCLK (kHz) reported for a virtual P-state (`0x2080a026`): the VBIOS P0 rating until a
    /// live sample arrives, then that rating (or the architecture default), unless the live
    /// clock is above it in whole MHz. Stock answers the clock of the VBIOS P-state table
    /// (`_nv050425rm`), in whole MHz: 877 MHz on a V100, whose PLL runs at 877.5 MHz. On Maxwell
    /// (`GM10x` / `GM20x`) the rating comes from P-state Table 4.0 clock domain 3
    /// (`_nv058431rm` -> `_nv050458rm` -> `_nv050425rm`; #1251, #1314).
    ///
    /// Kept out of line so the control handler's stack frame stays within the kernel object's
    /// 1,024-byte limit (`tools/check_kernel_module.py`).
    #[inline(never)]
    pub fn vp_mclk_khz(&self) -> u32 {
        let rating = self.vbios_clocks.map_or(0, |c| c.p0_mclk_khz);
        if !self.live_mclk_observed && rating != 0 {
            return rating;
        }
        let (_, _, default) = Self::arch_clock_defaults(self.boot0);
        let p0 = if rating != 0 { rating } else { default };
        if self.live_mclk_khz / 1000 > p0 / 1000 {
            self.live_mclk_khz
        } else {
            p0
        }
    }

    /// The clock-reporting scope beyond GP100: the Tesla P40 (`10de:1b38`) and the Tesla P4
    /// (`10de:1bb3`), whose whole reply set is known (`docs/gp102-p40-clock-controls.md`). A
    /// GTX 1060 capture has an unexplained +152 MHz in `0x2080a0a8`.
    pub fn has_tesla_clocks(&self) -> bool {
        let [architecture, implementation, _] = self.arch();
        matches!(
            (architecture, implementation, self.pci_device_id >> 16),
            (0x130, 2, 0x1b38) | (0x130, 4, 0x1bb3)
        )
    }

    /// GP102 to GP108, where `0x20809004` answers the domain of the public video clock (NVDCLK in
    /// `0x20809064`) with the SYS clock. Stock names SYS2CLK at 50 % for it, which is the same
    /// clock [O]. No NVD clock is read on these chips. The Tesla P40 answers in stock's domains.
    fn video_clock_is_sys(boot0: u32, pci_device_id: u32) -> bool {
        crate::gpu::chip_arch::BootId::decode(boot0, 0).is_gp10x() && pci_device_id >> 16 != 0x1b38
    }

    /// Activation: reads the VBIOS tables [`GpuFacts::tesla_clocks`] needs into `slot`, the
    /// record kept for this GPU, or clears the reference on another board.
    #[inline(never)]
    pub fn refresh_tesla_clocks(
        &mut self,
        try_rd32: impl FnMut(u64) -> Option<u32>,
        slot: &'static mut crate::rmapi::nvml_ctrl::VbiosTeslaClocks,
    ) {
        self.vbios_tesla_clocks = None;
        if self.has_tesla_clocks() {
            crate::rmapi::nvml_ctrl::read_prom_vbios_tesla_clocks(try_rd32, slot);
        } else if self.is_gv100() {
            crate::rmapi::nvml_ctrl::read_prom_gv100_pstates(try_rd32, slot);
        } else {
            return;
        }
        self.vbios_tesla_clocks = Some(slot);
    }

    /// Whether this board answers `0x20809001`, `0x20809004`, `0x20809019`, `0x20809064`,
    /// `0x2080a026`, `0x2080a060` and `0x2080a0a4`/`a6`/`a7`/`a8` in stock's 2x domains. NVML
    /// joins these by domain and row position, so all of them ask this one question. `0x2080a026`
    /// answers from `vbios_clocks`, so that record must agree with the virtual P-states of the
    /// others. `0x20809019` holds the GPC mask, so that must have been read. `0x2080a097` follows
    /// too: it answers for the graphics domain that `0x20809064` names.
    #[inline(never)]
    pub fn tesla_clocks(&self) -> Option<&crate::rmapi::nvml_ctrl::VbiosTeslaClocks> {
        let tables = self.vbios_tesla_clocks?;
        if !self.has_tesla_clocks() || !tables.read || self.tesla_gpc_mask() == 0 {
            return None;
        }
        let clocks = self.vbios_clocks?;
        // GPC2CLK MHz of the selected entry, as GPCCLK kHz. The reader bounded the selectors.
        let gpc_khz = |selector: usize| {
            let index = usize::from(tables.vpstate_selectors[selector]);
            tables
                .vpstates
                .get(index)
                .map_or(0, |v| u32::from(v[0]) * 500)
        };
        (clocks.base_gpc_khz == gpc_khz(0)
            && clocks.boost_gpc_khz == gpc_khz(1)
            && clocks.cuda_max_gpc_khz == gpc_khz(5)
            // 0x2080a026 gives the P0 memory clock with each of the three; an entry with 0 names none.
            && [0, 1, 5].into_iter().all(|selector| {
                let index = usize::from(tables.vpstate_selectors[selector]);
                let mclk = tables.vpstates.get(index).map_or(0, |v| u32::from(v[2]) * 1000);
                mclk == 0 || mclk == clocks.p0_mclk_khz
            }))
        .then_some(tables)
    }

    /// The active GPCs, 0 when they are not known.
    fn tesla_gpc_mask(&self) -> u32 {
        self.gpc_mask.unwrap_or(0)
    }

    /// Whether an activation reads the list of retired pages from the flash file system: Pascal and
    /// GV100 (whose own activation path always does). Stock's reader `_nv037253rm` has no chip test
    /// (stock divergence SD-128).
    pub fn has_flash_page_list(&self) -> bool {
        self.arch()[0] == 0x130 || self.is_gv100()
    }
    /// Pascal family (`GP100`..`GP108`, `0x130`).
    pub fn is_pascal(&self) -> bool {
        self.arch()[0] == 0x130
    }
    /// ECC is on, and only the DRAM error counters are read: on Pascal nothing reads the counters of the graphics
    /// memories and of L2, so their counts are not known (stock divergence SD-148).
    pub fn counts_dram_ecc_only(&self) -> bool {
        self.is_pascal() && self.ecc_enabled
    }
    /// Tesla P100 (`GP100`, `0x130:0`).
    pub fn is_gp100(&self) -> bool {
        let [architecture, implementation, _] = self.arch();
        (architecture, implementation) == (0x130, 0)
    }
    /// Shortest TSG timeslice in microseconds that 0xa06c0103 takes: 60 on GP102..GP108, no minimum
    /// elsewhere. KernelFifo slot 0x130 of 580.178.04, which `_nv040216rm` compares the request
    /// with (`_nv040409rm` returns 60, `_nv040408rm` 0).
    pub fn min_timeslice_us(&self) -> u64 {
        match self.arch() {
            [0x130, 2 | 4 | 6 | 7 | 8, _] => 60,
            _ => 0,
        }
    }
    /// Hardware partition/subpartition/LTC geometry for Pascal `0xc0e1` (`GP100_SUBDEVICE_FB`)
    /// controls (`_nv005807rm`, `_nv044860rm`, `_nv045244rm`, `_nv044867rm`..`_nv044869rm`).
    pub fn c0e1_ecc_geometry(&self) -> crate::rmapi::nvml_ctrl::C0e1EccGeometry {
        let (partition_count, subpartition_count, ltc_slice_count, geometry_valid) = match self
            .fb_geo
            .and_then(|geo| Self::fb_geo_ecc_layout(geo).map(|(parts, subp, _)| (geo, parts, subp)))
        {
            Some((geo, parts, subp)) => {
                let slices = geo
                    .lts_count
                    .checked_div(geo.ltc_count)
                    .map_or(2, |s| s.clamp(1, 2));
                (parts, subp, slices, true)
            }
            None => match self.ecc_active_subp_mask.filter(|&m| m != 0) {
                Some(mask) => {
                    let (parts, subp) = Self::subp_mask_ecc_layout(mask);
                    (parts, subp, 2, true)
                }
                None if self.is_gp100() => (16, 2, 2, true),
                None => (0, 0, 0, false),
            },
        };
        let is_gp100 = self.is_gp100();
        crate::rmapi::nvml_ctrl::C0e1EccGeometry {
            partition_count,
            subpartition_count,
            ltc_slice_count,
            dram_ecc_enabled: self.ecc_enabled,
            // `_nv005807rm` sets OBJFB+0x1332 (LTC ECC) only on GP100 (chip index 0x1d);
            // GP102/GP104+ clear OBJFB+0x1332.
            ltc_ecc_enabled: is_gp100 && self.ecc_enabled,
            is_gp100,
            geometry_valid,
        }
    }
    /// Active FBPA subpartition mask used to map logical `0xc0e1` partition indices onto
    /// physical FBPA BAR0 indices (or `0` when 1:1 physical == logical applies).
    /// Shares `known_live_ecc_subp_mask` with `c0e1_ecc_geometry` so `partition_count` and
    /// logical-to-physical mapping always derive from the same authoritative geometry source.
    pub fn c0e1_active_subp_mask(&self) -> u32 {
        self.known_live_ecc_subp_mask().unwrap_or(0)
    }
    /// The InfoROM read from the flash file system, which answers the board-info, image and
    /// object-version queries on Pascal and GV100; `None` on other architectures, or when it was
    /// not found. Stock 580.178.04 runs the same handlers on GP100 and GV100 (chip HAL 0x1d and
    /// 0x23: `_nv037280rm`, `_nv037086rm`, `_nv037095rm`).
    pub fn flash_inforom(&self) -> Option<&'static crate::gpu::gp100_inforom::Gp100InfoRom> {
        self.gp100_inforom
            .filter(|ir| ir.found && (self.arch()[0] == 0x130 || self.is_gv100()))
    }
    /// Whether `0x2080012f` shows units 0 (FBPA) and 1 (L2) enabled, for a physical GV100 only.
    pub fn gv100_fb_ecc_on(&self) -> Option<bool> {
        (self.is_physical() && self.is_gv100()).then(|| self.ecc_units_enabled() == Some(true))
    }
    /// What stock answers to `0x2080b402` on a GV100 for a unit, a location and a sublocation [D], for units 0 to 39 also
    /// [O]. `_nv057610rm` picks the handler by the unit. The two ECC tests come before the test of the place. Without an
    /// Nvlink object stock faults for units 0x20 to 0x23 (stock divergence SD-159).
    pub fn gv100_ecc_place(&self, fb_ecc_on: bool, unit: u32, loc: u32, subloc: u32) -> NvStatus {
        let exists = match unit {
            // `_nv044862rm`: the L2 slices of each LTC, and the two halves of each enabled FBPA. Past the last FBPA
            // stock answers OK without a count and does not look at the sublocation.
            8 | 9 if !fb_ecc_on => return status::NOT_SUPPORTED,
            8 | 9 => fb_topology_for_gpu(self, self.fb_geo).is_some_and(|fb| match unit {
                8 => loc < fb.ltc_count && subloc < fb.lts_count / fb.ltc_count,
                _ => loc >= fb.partition_mask.count_ones() || subloc < 2,
            }),
            // `_nv031952rm`: the location is a logical GPC, and the sublocation a TPC (`_nv033002rm`), or for unit 0xb
            // one unit in each GPC (`_nv033568rm`). For three units stock ignores it. Without the GPC table both of
            // stock's counts are 0, so no place exists.
            0 | 1 | 3 | 4 | 7 | 0xa | 0xb | 0xf | 0x10 | 0x12 => self.gr_fs.is_some_and(|fs| {
                loc < fs.gpc_mask.count_ones()
                    && match unit {
                        0xa | 0xf | 0x10 => true,
                        0xb => subloc == 0,
                        _ => fs
                            .tpc_masks
                            .get(loc as usize)
                            .is_some_and(|tpcs| subloc < tpcs.count_ones()),
                    }
            }),
            2 | 5 | 6 | 0x1c | 0x1d | 0x24.. => false,
            // The GV100 handlers of the other units only return this status, and `_nv044862rm` finds 0x19 and 0x1a off [O].
            // The handler of 0x11 was not found; its answer is [O] only.
            _ => return status::NOT_SUPPORTED,
        };
        if exists {
            status::OK
        } else {
            status::INVALID_ARGUMENT
        }
    }
    /// Whether the board's product name is a Tesla-branded SKU. `0x20800102` index `0x11`
    /// (`TESLA_GRID_VWS_CAPABILITY`) is non-zero only on those boards, which is what lets
    /// unmodified `libnvidia-ml` report `Product Brand: Tesla` on V100/P100 and `GeForce`
    /// on a P106-090 (`10de:1c09`) instead of branding every GPU as Tesla.
    pub fn is_tesla_brand(&self) -> bool {
        use crate::le::idx::eq;
        let device = (self.pci_device_id >> 16) as u16;
        let subvendor = (self.pci_subsystem_id & 0xffff) as u16;
        let subdevice = (self.pci_subsystem_id >> 16) as u16;
        let Some(product) = crate::hardware::product(device, subvendor, subdevice) else {
            return false;
        };
        let name = product.name.as_bytes();
        let name = match name.get(..7) {
            Some(prefix) if eq(prefix, b"NVIDIA ") => &name[7..],
            _ => name,
        };
        match name.get(..5) {
            Some(prefix) => eq(prefix, b"Tesla"),
            None => false,
        }
    }
    /// The board's power policy envelope: VBIOS `PWR_POLICY` limits when captured,
    /// falling back to `nvml_ctrl::pwr_limits_for_board`.
    pub fn pwr_limits(&self) -> crate::rmapi::nvml_ctrl::PwrLimits {
        self.vbios_pwr_limits.unwrap_or_else(|| {
            crate::rmapi::nvml_ctrl::pwr_limits_for_board(self.arch(), self.pci_device_id)
        })
    }
    /// Applies VBIOS `PWR_POLICY` limits discovered during bring-up. With no explicit
    /// operator request (`power_limit_request_mw == 0`) the effective cap follows
    /// `limits.default_mw`; otherwise the preserved request is clamped into
    /// `[limits.min_mw, limits.max_mw]`. Ignores malformed bounds.
    pub fn set_vbios_pwr_limits(&mut self, limits: crate::rmapi::nvml_ctrl::PwrLimits) {
        if !limits.is_ordered() {
            return;
        }
        self.vbios_pwr_limits = Some(limits);
        self.power_limit_mw = if self.power_limit_request_mw != 0 {
            limits.retarget(self.power_limit_request_mw, false)
        } else {
            limits.default_mw
        };
    }
    /// Clears any cached VBIOS `PWR_POLICY` limits so the board falls back to
    /// `nvml_ctrl::pwr_limits_for_board`. A preserved explicit operator request stays
    /// stored and is clamped into the fallback envelope; without one the effective cap
    /// follows the fallback default. A reset (`request == 0`) therefore does not turn
    /// into an override on a later envelope change.
    pub fn clear_vbios_pwr_limits(&mut self) {
        self.vbios_pwr_limits = None;
        let fallback = self.pwr_limits();
        self.power_limit_mw = if self.power_limit_request_mw != 0 {
            fallback.retarget(self.power_limit_request_mw, false)
        } else {
            fallback.default_mw
        };
    }
    /// The floorsweeping for the per-GPC controls `0x20801234`, `0x20801237` and `0x20800139`. Before
    /// GSP-RM it is what the fuses say, or nothing. A GSP-RM GPU has no fuse words here and keeps the
    /// fixed layout that it always answered.
    pub fn gr_fs_or_gsp_layout(&self) -> Option<GrFloorsweeping> {
        let layout = GrFloorsweeping {
            gpc_mask: 0x3f,
            tpc_masks: [0x7f, 0x7f, 0x7f, 0x7f, 0x3f, 0x3f, 0, 0],
        };
        self.gr_fs.or(self.uses_gsp_rm().then_some(layout))
    }
    /// Any pre-GSP GPU (Maxwell GM10x/GM20x, Pascal GP100..GP108, Volta GV100, Xavier GV11B).
    pub fn is_pre_gsp(&self) -> bool {
        matches!(self.arch()[0], 0x110 | 0x120 | 0x130 | 0x140) || self.is_gv11b()
    }
    /// An Ampere GA10x GPU (GA102..GA107), driven through GSP-RM.
    pub fn is_ga10x(&self) -> bool {
        let [architecture, implementation, _] = self.arch();
        architecture == 0x170 && implementation >= 2
    }
    /// Any Turing through Rubin GPU (`arch >= 0x160`) driven through GSP-RM.
    pub fn uses_gsp_rm(&self) -> bool {
        let [architecture, _, _] = self.arch();
        architecture >= 0x160
    }
    /// Whether the display fuse was read, and not with a word of a failed read.
    pub fn display_fuse_read(&self) -> bool {
        let failed = crate::gpu::bar0_poll::is_pri_fault_word;
        self.display_fuse.is_some_and(|fuse| !failed(fuse.fuse))
    }
    /// Publishes the copy-engine map that `words` gave.
    pub fn publish_ce(&mut self, mapping: CeMapping, words: &[u32; kernel_ce::REGISTERS.len()]) {
        self.ce_words = CeMapping::words_read(self.arch(), words);
        self.ce = CeState::Loaded(mapping);
    }
    /// Publishes a geometry of [`FbGeometry::decode`].
    pub fn publish_fb_geo(&mut self, geometry: FbGeometry, rests_on: u16) {
        self.fb_words = rests_on;
        self.fb_geo = Some(geometry);
        self.props.l2_cache.total_l2_bytes = geometry.l2_cache_bytes;
    }
    /// Publishes GP104 framebuffer geometry decoded from [`crate::gpu::rom_bit::gp104_ram_type`]
    /// and [`crate::gpu::gp104_framebuffer::Gp104FramebufferGeometry::read`], preserving any
    /// `partition_mask` and `active_subp_mask` already decoded by [`Self::publish_fb_geo`] or
    /// verified fuse-only ECC state (`ecc_active_subp_mask`).
    pub fn publish_gp104_fb_geometry(
        &mut self,
        ram_type: u32,
        geometry: crate::gpu::gp104_framebuffer::Gp104FramebufferGeometry,
    ) {
        let active_subp_mask = self
            .fb_geo
            .map(|geo| geo.active_subp_mask)
            .filter(|&m| m != 0)
            .or_else(|| self.ecc_active_subp_mask.filter(|&m| m != 0))
            .unwrap_or(0);
        let partition_mask = self
            .fb_geo
            .map(|geo| geo.partition_mask)
            .filter(|&m| m != 0)
            .or_else(|| {
                (active_subp_mask != 0)
                    .then(|| u32::from(Self::subp_mask_to_fbpa_mask(active_subp_mask)))
            })
            .unwrap_or(0);
        self.publish_fb_geo(
            FbGeometry {
                bus_width: geometry.bus_width_bits,
                ram_type,
                fbp_count: geometry.fbp_count,
                fbp_mask: geometry.fbp_mask,
                partition_mask,
                l2_cache_bytes: geometry.l2_bytes,
                ltc_count: geometry.ltc_count,
                lts_count: geometry.lts_count,
                active_subp_mask,
            },
            self.fb_words,
        );
    }
    /// Reads `vbios_nvenc_flags` from the PROM. A failed read keeps what an earlier one gave.
    pub fn read_vbios_nvenc_flags(&mut self, rd32: impl FnMut(u64) -> Option<u32>) {
        match crate::rmapi::nvml_ctrl::read_prom_nvenc_flags(rd32) {
            Some(flags) => {
                self.vbios_nvenc_flags = flags.or(self.vbios_nvenc_flags);
                self.vbios_nvenc_flags_failed = false;
            }
            None => self.vbios_nvenc_flags_failed = self.vbios_nvenc_flags.is_none(),
        }
    }
    /// Whether this chip has attach register `index` (`node::ATTACH_REGISTERS`): Maxwell, Pascal and GV100 have the
    /// branding registers, and only GV100 the Titan fuse and the NVENC words after it.
    pub fn has_attach_register(&self, index: usize) -> bool {
        index < ATTACH_VGX_FUSE
            || self.is_gv100()
            || index < ATTACH_NVENC - 1 && self.maxwell_pascal_chip().is_some()
    }
    /// Whether the next open reads attach register `index`: what it gives is not there, or it came unread. A
    /// value that needs more than one register reads all of them again. The registers without a fact of their own
    /// that shows a good read are also read with the first read of the display fuse, the copy engines and the
    /// floorsweeping words.
    pub fn lacks_attach_register(&self, index: usize) -> bool {
        let display = !self.display_fuse_read();
        let ce = self.ce == CeState::Unknown;
        let floorsweeping = self.gr_fs.is_none();
        let bits = |from: usize, to: usize| (1u64 << to) - (1u64 << from);
        let group = match index {
            0..2 => bits(0, 2),
            2..13 => bits(2, 13),
            ATTACH_FB..ATTACH_VGX_FUSE => bits(ATTACH_FB, ATTACH_VGX_FUSE),
            ATTACH_VGX_FUSE..ATTACH_NVENC => bits(ATTACH_VGX_FUSE, ATTACH_NVENC),
            _ => 1 << index,
        };
        let unread = self.attach_unread & group != 0;
        match index {
            0..2 => display,
            2..13 => ce || unread,
            13..22 => floorsweeping,
            ATTACH_VGX_FUSE..ATTACH_NVENC => {
                (!self.vgx_fuse_read || unread) && self.has_attach_register(index)
            }
            ATTACH_NVENC..47 => self.nvenc_caps_words.is_none() && self.is_gv100(),
            _ => display || ce || floorsweeping || unread,
        }
    }
    /// Whether an unread attach register `index` leaves a value of this chip missing that no fact of its own
    /// shows. The others: nothing reads the JTAG word 0; the display fuse, the floorsweeping words and the NVENC
    /// words have their own facts; a chip does not take the copy-engine map from words outside its window, the
    /// NVLink state from a chip without NVLink, or the geometry from the words of the other generation.
    pub fn attach_word_decides(&self, index: usize) -> bool {
        let arch = self.arch();
        let maxwell = matches!(arch[0], 0x110 | 0x120);
        match index {
            0..=1 | 13..=21 => false,
            2..13 => CeMapping::words_used(arch) >> (index - 2) & 1 != 0,
            23..=28 => arch[0] == 0x140 || arch[..2] == [0x130, 0],
            ATTACH_FB..ATTACH_VGX_FUSE => match index - ATTACH_FB {
                6 | 10 => maxwell,
                7..=9 => !maxwell,
                _ => true,
            },
            ATTACH_NVENC..47 => false,
            _ => self.has_attach_register(index),
        }
    }
    /// Whether the display engine is known to be unusable: fused off, or its fuse gave a failed read. A
    /// fuse that was not read yet says nothing.
    pub fn display_ruled_out(&self) -> bool {
        self.display_fuse
            .is_some_and(|fuse| !fuse.display_present())
    }
    /// Whether this GPU admits display RM objects (`0x0073`, `0xc370`, `0xc372`,
    /// NvDisplay channels) and display ContextDMA binding: true for GSP-RM GPUs and
    /// for pre-GSP GPUs whose `DisplayFuse` confirmed display hardware is present.
    pub fn allows_display_rm_objects(&self) -> bool {
        self.uses_gsp_rm() || self.display_fuse.is_some_and(|fuse| fuse.display_present())
    }
    /// Whether stock gives this board virtual heads in place of a display engine (`_nv030928rm`). It decides by a list of
    /// PCI ids (`_nv030279rm`), here the GV100 part: Tesla V100 boards, but no TITAN V and no Quadro GV100. The display
    /// fuse must say that there is no display engine; one that was not read, or reads as a fault, says nothing.
    pub fn has_virtual_heads(&self) -> bool {
        let device = self.pci_device_id >> 16;
        let subsystem = self.pci_subsystem_id >> 16;
        self.is_gv100()
            && self.display_fuse.is_some_and(|fuse| {
                !crate::gpu::bar0_poll::is_pri_fault_word(fuse.fuse) && fuse.fuse & 1 != 0
            })
            && (matches!(device, 0x1db1 | 0x1db3..=0x1db6)
                || (device, subsystem) == (0x1df6, 0x13d6))
    }
    /// Whether the class list has `NVA083_GRID_DISPLAYLESS`. Stock's PreInit deletes the class unless the board has
    /// virtual heads (`_nv030928rm`). Not settled, so still listed: the Tesla M10 (`10de:13bd`, subsystem `1160`), which is on
    /// stock's board list but may have a display engine, and the chips that this rule was not read for.
    pub fn lists_displayless_class(&self) -> bool {
        !self.swept
            || !matches!(self.arch()[0], 0x110 | 0x120 | 0x130 | 0x140)
            || self.has_virtual_heads()
            || (self.pci_device_id >> 16, self.pci_subsystem_id >> 16) == (0x13bd, 0x1160)
    }
    /// `gpuGetClassList` of this board: [`class_db::write_class_list`] without the classes that stock deletes for it.
    pub fn write_classes(
        &self,
        stage: Stage,
        capacity: u32,
        list: Option<&mut [u8]>,
    ) -> Result<u32, NvStatus> {
        let displayless = self.lists_displayless_class();
        let records = class_db::records_for_arch(self.arch(), stage)
            .filter(|&(class, _)| displayless || class != CLASS_GRID_DISPLAYLESS);
        class_db::write_class_list(records, capacity, list)
    }
    /// Architecture `DisplayProfile` for this GPU, when `boot0` resolves to a known family.
    pub fn display_profile(&self) -> Option<crate::gpu::display::DisplayProfile> {
        let [architecture, implementation, _] = self.arch();
        let boot42_arch = architecture >> 4;
        let family = crate::gpu::chip_arch::ArchFamily::from_boot42_arch(boot42_arch)?;
        Some(crate::gpu::display::DisplayProfile::for_chip(
            family,
            boot42_arch,
            implementation,
        ))
    }
    /// Whether this GPU admits a specific display RM class `rm_class`: GSP-RM GPUs preserve
    /// existing GSP routing, while pre-GSP GPUs require both a confirmed unfused `DisplayFuse`
    /// and that `rm_class` is supported by this GPU's architecture `DisplayProfile`.
    pub fn allows_display_rm_class(&self, rm_class: u32) -> bool {
        if self.uses_gsp_rm() {
            return true;
        }
        if !self.display_fuse.is_some_and(|fuse| fuse.display_present()) {
            return false;
        }
        self.display_profile()
            .is_some_and(|p| p.supports_rm_class(rm_class))
    }
    /// Any Turing–Blackwell GPU driven through GSP-RM (`TU10x`/`TU11x`, `GA100`/`GA10x`,
    /// `AD10x`, `GH100`, `GB10x`/`GB20x`).
    pub fn is_gsp_rm(&self) -> bool {
        matches!(
            self.arch()[0],
            0x160 | 0x170 | 0x180 | 0x190 | 0x1a0 | 0x1b0
        )
    }
    /// `NV2080_CTRL_CMD_FB_GET_SEMAPHORE_SURFACE_LAYOUT` (`0x2080_1352`,
    /// `subdeviceCtrlCmdGbGetSemaphoreSurfaceLayout_IMPL` `0x257160`) caps:
    /// bit 0 = `isMonitoredFenceSupported`, bit 1 = `is64BitSemaphores`.
    /// Volta (`0x140`) / Turing (`0x160`) -> `0`; Ampere (`0x170`) and newer -> `0x3`.
    pub fn semsurf_caps(&self) -> u32 {
        let [architecture, _, _] = self.arch();
        if architecture >= 0x170 {
            0x3
        } else {
            0x0
        }
    }
    /// Tegra194 Xavier integrated Volta GPU (`GV11B`, `0x150:0xb` / `0x15b`).
    pub fn is_gv11b(&self) -> bool {
        let [architecture, implementation, _] = self.arch();
        (architecture, implementation) == (0x150, 0xb)
    }
    /// Discrete (`GV100`) or integrated Xavier (`GV11B`) Volta GPU.
    pub fn is_volta(&self) -> bool {
        self.is_gv100() || self.is_gv11b()
    }
    /// P8/P0 cutoff on the live GPC clock (kHz); a clock below it is reported as P8.
    ///
    /// This is an approximation of this driver. Stock does not use a clock here: `_nv058389rm`
    /// (0x20802068) returns the P-state of the performance level that is stored as current [D].
    ///
    /// - GP100: 0, so never P8. This is shown for the Tesla P100 only: one VBIOS image
    ///   (86.00.41.00.06) has one performance level, P0 [D], and stock shows four boards with
    ///   86.00.4D.00.01 in P0 at 405 MHz [O]. The levels of a Quadro GP100 are not known.
    /// - GP10x: NDIV 74 at its step of `405 MHz / 32`. An idle desktop GP107 in P8 can request
    ///   NDIV 48 (`607.5 MHz`), which a fixed 555 MHz cutoff misclassifies as P0.
    /// - Others: `555_000`, GV100's NDIV 74 at 7.5 MHz.
    pub fn p8_ceiling_khz(boot0: u32) -> u32 {
        let boot_id = crate::gpu::chip_arch::BootId::decode(boot0, 0);
        match (boot_id.boot0_arch, boot_id.boot0_impl) {
            (0x130, 0) => 0,
            (0x130, _) => 74 * 405_000 / 32,
            _ => 555_000,
        }
    }
    /// Current performance state index (`0` for `P0`, `8` for `P8`) derived from the
    /// idle P-state governor flag and live GPC clock (kHz). `boot0` selects the
    /// NAFLL step whose NDIV-74 ceiling bounds P8.
    pub fn pstate_index_for(low_power: bool, live_gpc_khz: u32, boot0: u32) -> u32 {
        if low_power || (live_gpc_khz > 0 && live_gpc_khz < Self::p8_ceiling_khz(boot0)) {
            8
        } else {
            0
        }
    }
    /// Current performance state index (`0` for `P0`, `8` for `P8`) for this GPU.
    pub fn current_pstate_index(&self) -> u32 {
        Self::pstate_index_for(self.live_pstate_low_power, self.live_gpc_khz, self.boot0)
    }
}

/// System-wide inputs of the commands above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemProps {
    /// System object +0x67 (0x27b).
    pub memop: bool,
    /// System object +0x6c, +0x6d, +0x6e (0x136).
    pub fabric: [bool; 3],
    /// System object +0xa4, +0xa5, +0xa7, +0xa8: confidential-computing state of the CPU
    /// side, which the original takes from the `os_cc_*` probes at construction.
    pub cc: [bool; 4],
    /// `os_is_grid_supported()`.
    pub grid_supported: bool,
    /// The chipset object (system+0x208): inputs of the host capabilities (0x801402).
    pub chipset: Chipset,
    /// Whether `cpu_info` has been populated from the host OS.
    pub cpu_info_valid: bool,
    /// Host CPU facts reported by `NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO` (0x102).
    pub cpu_info: crate::rmapi::client::HostCpuInfo,
    /// `OBJSYS::rmInstanceId`: the wall-clock time of the module load in microseconds, reported by 0x139.
    pub rm_instance_id: u64,
}

impl SystemProps {
    pub const fn new() -> Self {
        Self {
            memop: false,
            fabric: [false; 3],
            cc: [false; 4],
            grid_supported: false,
            chipset: Chipset::new(),
            cpu_info_valid: false,
            cpu_info: crate::rmapi::client::HostCpuInfo::new(),
            rm_instance_id: 0,
        }
    }
}

impl Default for SystemProps {
    fn default() -> Self {
        Self::new()
    }
}

/// `ctrlparamAcquire` (`rmapi_deprecated_control.c:236-265` in 580.178.04 & 620.73.04) and
/// `rmapiParamsCopyIn` (`param_copy.c:207-216`):
/// - `params.len() < 16` -> `INVALID_PARAM_STRUCT`;
/// - `count == 0` -> `Ok(0)` without inspecting `listPtr` (passes on to V2's zero-count rule);
/// - `count > max` -> `OUT_OF_RANGE` (`0x5b`, checked before `listPtr`);
/// - `listPtr == 0` or `nested.len() < 8 * count` -> `INVALID_ARGUMENT` (`0x1f`).
pub fn v1_info_list_count(params: &[u8], nested: &[u8], max: usize) -> Result<usize, NvStatus> {
    if params.len() < 16 {
        return Err(status::INVALID_PARAM_STRUCT);
    }
    let count = get(params, 0) as usize;
    if count == 0 {
        return Ok(0);
    }
    if count > max {
        return Err(status::OUT_OF_RANGE);
    }
    let list_ptr = u64::from(get(params, 8)) | (u64::from(get(params, 12)) << 32);
    let needed = count.checked_mul(8);
    if list_ptr == 0 || needed.is_none_or(|n| nested.len() < n) {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(count)
}

/// Like [`v1_info_list_count`], but rejects `count == 0` with `NV_ERR_INVALID_ARGUMENT`
/// for info-list controls whose V2 path requires a non-empty list.
pub fn v1_info_list_nonzero_count(
    params: &[u8],
    nested: &[u8],
    max: usize,
) -> Result<usize, NvStatus> {
    match v1_info_list_count(params, nested, max)? {
        0 => Err(status::INVALID_ARGUMENT),
        n => Ok(n),
    }
}

/// Computes GV100 copy-engine capabilities (`CE_GET_ALL_CAPS`) from active NVLink mask and `CeMapping`.
pub fn gv100_ce_caps(active_nvlink_mask: u32, mapping: &CeMapping) -> (u8, [u16; 8]) {
    let max_mask: u32 = if active_nvlink_mask != 0 { 0xff } else { 0x0f };
    let mut present = (!mapping.stubbed()) & max_mask;
    if present == 0 {
        present = max_mask;
    }
    let mut words = [0u16; 8];
    for (lce, word) in words.iter_mut().enumerate() {
        if (present >> lce) & 1 == 0 {
            continue;
        }
        let shared = mapping.is_lce_shared(lce);
        let pce_count = mapping.pce_mask_for_lce(lce).count_ones();
        let bl_bits: u16 = if !shared {
            0x0300
        } else {
            let pipelined = if pce_count <= 2 { 0x0100 } else { 0 };
            let nonpipelined = if pce_count == 1 { 0x0200 } else { 0 };
            pipelined | nonpipelined
        };
        let role_bits: u16 = match lce {
            0 | 1 => 0x0001,
            2 => 0x0004,
            3 => 0x0008,
            _ => {
                if active_nvlink_mask != 0 {
                    0x0010
                } else {
                    0
                }
            }
        };
        *word = 0x00e0 | bl_bits | role_bits | if shared { 0x0002 } else { 0 };
    }
    (present as u8, words)
}

impl GpuFacts {
    /// Returns the GPU's 16-byte binary UUID, falling back to a deterministic board/id
    /// fingerprint when no hardware UUID was recorded.
    pub fn gid_uuid(&self, gpu_id: u32) -> [u8; 16] {
        if self.uuid != [0u8; 16] {
            return self.uuid;
        }
        let mut fallback = [0u8; 16];
        crate::le::idx::put_u32(&mut fallback, 0, self.pci_device_id ^ 0x5631_3030);
        crate::le::idx::put_u32(&mut fallback, 4, self.pci_subsystem_id ^ self.boot0);
        crate::le::idx::put_u32(&mut fallback, 8, gpu_id ^ 0x4e56_5253);
        crate::le::idx::put_u32(
            &mut fallback,
            12,
            self.boot0.rotate_left(13) ^ gpu_id.rotate_right(5),
        );
        fallback
    }
}

/// Implement only for a quiesced GPU with coherent DMA and complete external pin tracking.
pub trait EvictionEngine: crate::rmapi::channel::Engine {
    fn hardware_pinned(&self, source: &crate::rmapi::memory::Object) -> bool;
    fn copy_eviction(
        &mut self,
        gpu: u32,
        path: crate::gpu::gv100_ce_scrub::CopyPath<'_>,
        runlists: &dyn crate::rmapi::channel::RunlistOwner,
    ) -> crate::gpu::gv100_ce_scrub::ScrubCeOutcome;
    fn eviction_retired(
        &mut self,
        gpu: u32,
        runlists: &dyn crate::rmapi::channel::RunlistOwner,
    ) -> bool;
    /// Whether [`Self::copy_eviction`] can start a copy now. Without it a copy that has ended can still be retired.
    fn copy_ready(&self, gpu: u32) -> bool;
    /// Takes every channel in the RM VA space `space` off the hardware (`run` false), or lets them run again.
    fn set_space_running(
        &mut self,
        _gpu: u32,
        _space: u64,
        _run: bool,
        _space_of: &dyn Fn(u32, u32, u32) -> u64,
    ) -> bool {
        false
    }
}
