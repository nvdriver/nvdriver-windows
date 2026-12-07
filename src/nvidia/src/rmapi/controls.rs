//! Core CUDA & NVML RM Control handlers (`NV0000`, `NV0080`, `NV2080`) ported from `nvdriver`.
//!
//! Preserves `nvdriver`'s artificial-restriction unlocks:
//! - Resizable BAR enabled by default
//! - Unrestricted PCIe & dynamic BAR1 P2P (no GeForce/Blackwell brand denylist)
//! - Unrestricted NVENC concurrent sessions (`0xFFFF`)
//! - Unprivileged CUPTI / profiling enabled
//! - No artificial hypervisor/vGPU CPUID downgrade or Pre-GSP branch cutoff
//!
//! All handlers are `#[inline(never)]` to keep kernel stack frames well below 1,024 bytes.

use crate::gpu::chip_arch::ArchFamily;
use crate::gpu::ProbedIdentity;
use nv_win_abi::{NvStatus, DRIVER_VERSION};

/// Standard NVIDIA RM Control Command IDs (`NV0000`, `NV0080`, `NV2080`).
pub mod cmd {
    // NV0000_CTRL_SYSTEM_*
    pub const NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION: u32 = 0x0000_0101;
    pub const NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS: u32 = 0x0000_0127;
    pub const NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS_V2: u32 = 0x0000_012b;
    pub const NV0000_CTRL_CMD_SYSTEM_GET_FEATURES: u32 = 0x0000_01f0;

    // NV0000_CTRL_GPU_*
    pub const NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS: u32 = 0x0000_0201;
    pub const NV0000_CTRL_CMD_GPU_GET_ID_INFO: u32 = 0x0000_0202;
    pub const NV0000_CTRL_CMD_GPU_GET_ACTIVE_DEVICE_IDS: u32 = 0x0000_0204;
    pub const NV0000_CTRL_CMD_GPU_GET_VIDEO_LINKS: u32 = 0x0000_0210;
    pub const NV0000_CTRL_CMD_GPU_GET_SLI_CONFIG_INFO: u32 = 0x0000_0213;
    pub const NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO: u32 = 0x0000_0102;
    pub const NV0000_CTRL_CMD_GPU_GET_UUID_INFO: u32 = 0x0000_0274;
    pub const NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID: u32 = 0x0000_0275;
    pub const NV0000_CTRL_CMD_GSYNC_GET_ATTACHED_IDS: u32 = 0x0000_0301;
    pub const NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2: u32 = 0x0000_0205;
    pub const NV0000_CTRL_CMD_GPU_GET_PROBED_IDS: u32 = 0x0000_0214;
    pub const NV0000_CTRL_CMD_GPU_ATTACH_IDS: u32 = 0x0000_0215;
    pub const NV0000_CTRL_CMD_GPU_DETACH_IDS: u32 = 0x0000_0216;
    pub const NV0000_CTRL_CMD_GPU_GET_INIT_STATUS: u32 = 0x0000_0203;
    pub const NV0000_CTRL_CMD_GPU_GET_PCI_INFO: u32 = 0x0000_021b;
    pub const NV0000_CTRL_CMD_GPU_GET_SVM_SIZE: u32 = 0x0000_0240;
    pub const NV0000_CTRL_CMD_GPU_GET_DRAIN_AND_RESET: u32 = 0x0000_0279;
    pub const NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID: u32 = 0x0000_0289;
    pub const NV0000_CTRL_CMD_GPU_WAIT_ATTACH_ID: u32 = 0x0000_0290;

    // NV0073_CTRL_*
    pub const NV0073_CTRL_CMD_SPECIFIC_HDMI_FRL_CAPACITY_COMPUTATION: u32 = 0x0073_02a8;

    // NV0080_CTRL_*
    pub const NV0080_CTRL_CMD_GPU_GET_NUM_SUBDEVICES: u32 = 0x0080_0280;
    pub const NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE: u32 = 0x0080_0289;
    pub const NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2: u32 = 0x0080_0292;
    pub const NV0080_CTRL_CMD_FB_GET_CAPS_V2: u32 = 0x0080_1307;
    pub const NV0080_CTRL_CMD_FIFO_GET_CAPS_V2: u32 = 0x0080_1713;
    pub const NV0080_CTRL_CMD_HOST_GET_CAPS_V2: u32 = 0x0080_1402;
    pub const NV0080_CTRL_CMD_GR_GET_CAPS_V2: u32 = 0x0080_1109;
    pub const NV0080_CTRL_CMD_GR_GET_INFO_V2: u32 = 0x0080_1110;
    pub const NV2080_CTRL_CMD_FB_GET_GPU_CACHE_INFO: u32 = 0x2080_1315;
    pub const NV0080_CTRL_CMD_DMA_ADV_SCHED_GET_VA_CAPS: u32 = 0x0080_1806;
    pub const NV0080_CTRL_CMD_DMA_GET_CAPS: u32 = 0x0080_180d;

    // NV2080_CTRL_GPU_*
    pub const NV2080_CTRL_CMD_GPU_GET_NAME_STRING: u32 = 0x2080_0110;
    pub const NV2080_CTRL_CMD_GPU_GET_SHORT_NAME_STRING: u32 = 0x2080_0111;
    pub const NV2080_CTRL_CMD_GPU_GET_SIMULATION_INFO: u32 = 0x2080_0119;
    pub const NV2080_CTRL_CMD_GPU_GET_ENGINES: u32 = 0x2080_0123;
    pub const NV2080_CTRL_CMD_GPU_GET_ENGINE_CLASSLIST: u32 = 0x2080_0124;
    pub const NV2080_CTRL_CMD_GPU_GET_ID: u32 = 0x2080_0142;
    pub const NV2080_CTRL_CMD_GPU_GET_GID_INFO: u32 = 0x2080_014a;
    pub const NV2080_CTRL_CMD_GPU_GET_ENGINES_V2: u32 = 0x2080_0170;
    pub const NV2080_CTRL_CMD_GPU_GET_INFO_V2: u32 = 0x2080_0175;
    pub const NV2080_CTRL_CMD_GPU_GET_ACTIVE_PARTITION_IDS: u32 = 0x2080_0197;

    // NV2080_CTRL_EVENT_* / TIMER_*
    pub const NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION: u32 = 0x2080_0301;
    pub const NV2080_CTRL_CMD_TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO: u32 = 0x2080_0406;

    // NV2080_CTRL_THERMAL_*
    pub const NV2080_CTRL_CMD_THERMAL_GET_TEMPERATURE: u32 = 0x2080_0504;
    pub const NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2: u32 = 0x2080_0513;

    // NV2080_CTRL_CLK_*
    pub const NV2080_CTRL_CMD_CLK_GET_DOMAINS: u32 = 0x2080_1001;
    pub const NV2080_CTRL_CMD_CLK_GET_INFO: u32 = 0x2080_1002;
    pub const NV2080_CTRL_CMD_CLK_GET_PSTATES2_INFO: u32 = 0x2080_1005;

    // NV2080_CTRL_FIFO_*
    pub const NV2080_CTRL_CMD_FIFO_GET_INFO: u32 = 0x2080_1101;

    // NV2080_CTRL_GR_*
    pub const NV2080_CTRL_CMD_GR_GET_INFO_V2: u32 = 0x2080_1227;
    /// `NV2080_CTRL_CMD_GR_GET_INFO_V2` (`ctrl2080gr.h`, inline `NV0080_CTRL_GR_GET_INFO_V2_PARAMS`).
    pub const NV2080_CTRL_CMD_GR_GET_INFO_V2_INLINE: u32 = 0x2080_1228;

    // NV2080_CTRL_FB_*
    pub const NV2080_CTRL_CMD_FB_GET_INFO_V2: u32 = 0x2080_1303;

    // NV2080_CTRL_MC_*
    pub const NV2080_CTRL_CMD_MC_GET_ARCH_INFO: u32 = 0x2080_1701;

    // NV2080_CTRL_BUS_*
    pub const NV2080_CTRL_CMD_BUS_GET_PCI_INFO: u32 = 0x2080_1801;
    pub const NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO: u32 = 0x2080_1803;
    pub const NV2080_CTRL_CMD_BUS_GET_INFO_V2: u32 = 0x2080_1823;
    pub const NV2080_CTRL_CMD_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS: u32 = 0x2080_182a;
    pub const NV2080_CTRL_CMD_BUS_GET_C2C_INFO: u32 = 0x2080_182b;

    // NV2080_CTRL_PERF_*
    pub const NV2080_CTRL_CMD_PERF_GET_CURRENT_PSTATE: u32 = 0x2080_2068;
    pub const NV2080_CTRL_CMD_PERF_GET_UTILIZATION: u32 = 0x2080_2083;

    // NV2080_CTRL_PMGR_* / FAN_*
    pub const NV2080_CTRL_CMD_PMGR_PWR_MONITOR_GET_STATUS: u32 = 0x2080_2604;
    pub const NV2080_CTRL_CMD_PMGR_PWR_POLICY_LIMIT_GET: u32 = 0x2080_2612;
    pub const NV2080_CTRL_CMD_FAN_COOLER_GET_STATUS: u32 = 0x2080_2702;

    // NV2080_CTRL_NVLINK_* / ECC_*
    pub const NV2080_CTRL_CMD_NVLINK_GET_NVLINK_CAPS: u32 = 0x2080_3001;
    pub const NV2080_CTRL_CMD_NVLINK_GET_NVLINK_STATUS: u32 = 0x2080_3002;
    pub const NV2080_CTRL_CMD_ECC_GET_AGGREGATE_ERROR_COUNTS: u32 = 0x2080_3403;

    // NV2080_CTRL_CE_*
    pub const NV2080_CTRL_CMD_CE_GET_CAPS_V2: u32 = 0x2080_2a03;
    pub const NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS: u32 = 0x2080_2a07;

    // NV2080_CTRL_GSP_*
    pub const NV2080_CTRL_CMD_GSP_GET_FEATURES: u32 = 0x2080_3601;

    // VASpace & NVENC session controls
    pub const NV90F1_CTRL_CMD_VASPACE_GET_GMMU_FORMAT: u32 = 0x90f1_0101;
    pub const NVA0BC_CTRL_CMD_NVENC_SW_SESSION_UPDATE_INFO: u32 = 0xa0bc_0101;
}

/// `sizeof(NV2080_CTRL_CE_GET_CAPS_V2_PARAMS)` (`u32 ceEngineType`, `u8 capsTbl[2]`, 2 B pad).
pub const NV2080_CTRL_CE_GET_CAPS_V2_BYTES: usize = 8;

/// Normalizes an `NV2080_ENGINE_TYPE_COPY*` (`0x09..=0x12`, `0x34..=0x3d`) or
/// `NV2080_ENGINE_TYPE_COMP_DECOMP_COPY*` (`0x40..=0x53`) engine type to the canonical
/// `NV2080_ENGINE_TYPE_COPY(idx)` sent to GSP-RM's `NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS`
/// (`0x2080_2a07`, `kernel_ce.c:560`, `cl2080_notification.h:297-409`).
///
/// Returns `None` for non-copy engine types (which stock `subdeviceCtrlCmdCeGetCapsV2_IMPL`
/// rejects with `NV_ERR_NOT_SUPPORTED`).
pub const fn normalize_ce_engine_type(engine_type: u32) -> Option<u32> {
    match engine_type {
        0x09..=0x12 | 0x34..=0x3d => Some(engine_type),
        0x40..=0x49 => Some(0x09 + (engine_type - 0x40)),
        0x4a..=0x53 => Some(0x34 + (engine_type - 0x4a)),
        _ => None,
    }
}

/// Unlocked capability bits advertised in `NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS*`.
pub const P2P_CAPS_UNLOCKED_MASK: u32 = (1 << 0) // READ
    | (1 << 1) // WRITE
    | (1 << 4) // BAR1_P2P
    | (1 << 5); // ATOMICS_CAPABLE

/// Unlocked system feature mask (`NV0000_CTRL_CMD_SYSTEM_GET_FEATURES`).
pub const SYSTEM_FEATURES_UNLOCKED_MASK: u32 = (1 << 0) // Resizable BAR
    | (1 << 1) // Dynamic BAR1 P2P
    | (1 << 2) // Unprivileged profiling
    | (1 << 3); // Unrestricted NVENC sessions

/// Unrestricted concurrent NVENC sessions reported by `nvdriver-windows`.
pub const NVENC_SESSIONS_UNLIMITED: u32 = 0xFFFF;

#[derive(Clone, Copy, Debug)]
pub(super) struct ChipSpecs {
    pub(super) name: &'static [u8],
    pub(super) short_name: &'static [u8],
    pub(super) pci_device_id: u16,
    pub(super) vram_mb: u32,
    pub(super) bus_width_bits: u32,
    pub(super) sm_count: u32,
    pub(super) max_threads_per_sm: u32,
    pub(super) cc_major: u32,
    pub(super) pcie_gen: u32,
    pub(super) pcie_lanes: u32,
    pub(super) uses_gsp: bool,
    /// True only for the captured GB202 row: chip `0x1b2` (RTX 5090, RTX 5090 D
    /// and the other GB202 boards), and the missing identity the offline RM
    /// server uses for the default 5090. The handlers whose replies are
    /// captured constants (clocks, power, litter counts) test this, never
    /// `pci_device_id`: that field carries the probed PCI ID, so an RTX 5090 D
    /// (`10de:2b87`) would otherwise drop to the other branch. Every other
    /// Blackwell2 die (GB203/205/206/207) has its own row and never this flag.
    pub(super) gb202_row: bool,
    /// Captured or observed `(graphics, memory)` rated clocks in kHz and
    /// `(draw, limit)` power in mW for the rows that have them; zero where
    /// nothing was measured.
    pub(super) clocks_khz: (u32, u32),
    pub(super) power_mw: (u32, u32),
    /// BAR0 size in MiB.
    pub(super) bar0_mb: u32,
}

pub(super) fn chip_specs(identity: Option<ProbedIdentity>) -> ChipSpecs {
    let family = identity.map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    let mut specs = match family {
        ArchFamily::Blackwell2 if identity.is_some_and(|id| id.boot_id.chip_id == 0x1b6) => {
            // [O] GB206 on a retail RTX 5060 (10de:2d05) under stock 621.47 (#141, #142):
            // SM count, bus width, compute capability, PCIe link capability, BAR0 size,
            // rated clocks, light-load draw and default power limit. The RTX 5060 Ti is
            // also GB206: its name comes from the probed PCI ID below, and its VRAM comes
            // from the firmware on a started adapter. `max_threads_per_sm` is the family
            // value and was not observed on GB206. Board partners can differ in clocks.
            ChipSpecs {
                name: b"NVIDIA GeForce RTX 5060\0",
                short_name: b"GB206-A\0",
                pci_device_id: 0x2d05,
                vram_mb: 8 * 1024,
                bus_width_bits: 128,
                sm_count: 30,
                max_threads_per_sm: 1536,
                cc_major: 12,
                pcie_gen: 5,
                pcie_lanes: 16,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (2_550_000, 14_001_000),
                power_mw: (27_900, 145_000),
                bar0_mb: 64,
            }
        }
        ArchFamily::Blackwell2 if identity.is_some_and(|id| id.boot_id.chip_id != 0x1b2) => {
            // GB203 / GB205 / GB207: no stock capture in this repository. Nothing of
            // the GB202 row is inherited: the name comes from the probed PCI ID, VRAM
            // from the firmware on a started adapter, and every count, clock and power
            // figure reads zero (not reported) until a capture supplies it. The compute
            // capability and threads per SM are the family values; the 64 MiB BAR0 is
            // the Blackwell2 size seen on both measured dies (GB202, GB206) and is
            // unverified on these three.
            ChipSpecs {
                name: b"NVIDIA Graphics Device\0",
                short_name: b"GB20x\0",
                pci_device_id: 0,
                vram_mb: 0,
                bus_width_bits: 0,
                sm_count: 0,
                max_threads_per_sm: 1536,
                cc_major: 12,
                pcie_gen: 0,
                pcie_lanes: 0,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (0, 0),
                power_mw: (0, 0),
                bar0_mb: 64,
            }
        }
        ArchFamily::Blackwell2 => ChipSpecs {
            name: b"NVIDIA GeForce RTX 5090\0",
            short_name: b"GB202-A\0",
            pci_device_id: 0x2b85,
            vram_mb: 32 * 1024,
            bus_width_bits: 512,
            sm_count: 170,
            max_threads_per_sm: 1536,
            cc_major: 12,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: true,
            clocks_khz: (2_407_000, 14_000_000),
            power_mw: (42_000, 575_000),
            bar0_mb: 64,
        },
        ArchFamily::Volta => ChipSpecs {
            name: b"NVIDIA Tesla V100-SXM2-32GB\0",
            short_name: b"GV100\0",
            pci_device_id: 0x1db5,
            vram_mb: 32 * 1024,
            bus_width_bits: 4096,
            sm_count: 80,
            max_threads_per_sm: 2048,
            cc_major: 7,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Hopper => ChipSpecs {
            name: b"NVIDIA H100\0",
            short_name: b"GH100\0",
            pci_device_id: 0x2330,
            vram_mb: 80 * 1024,
            bus_width_bits: 5120,
            sm_count: 132,
            max_threads_per_sm: 2048,
            cc_major: 9,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Blackwell1 => ChipSpecs {
            name: b"NVIDIA B200\0",
            short_name: b"GB100\0",
            pci_device_id: 0x2901,
            vram_mb: 192 * 1024,
            bus_width_bits: 8192,
            sm_count: 160,
            max_threads_per_sm: 2048,
            cc_major: 10,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Ada => ChipSpecs {
            name: b"NVIDIA GeForce RTX 4090\0",
            short_name: b"AD102\0",
            pci_device_id: 0x2684,
            vram_mb: 24 * 1024,
            bus_width_bits: 384,
            sm_count: 128,
            max_threads_per_sm: 1536,
            cc_major: 8,
            pcie_gen: 4,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Ampere if identity.is_some_and(|id| id.boot_id.implementation == 0) => {
            // Linux nvdriver PR #654: GA100 (A100 PCIe 40GB HBM2e, cc 8.0, 108 SMs, 5120-bit)
            ChipSpecs {
                name: b"NVIDIA A100-PCIE-40GB\0",
                short_name: b"GA100\0",
                pci_device_id: 0x20f1,
                vram_mb: 40 * 1024,
                bus_width_bits: 5120,
                sm_count: 108,
                max_threads_per_sm: 2048,
                cc_major: 8,
                pcie_gen: 4,
                pcie_lanes: 16,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (1_530_000, 877_000),
                power_mw: (38_000, 300_000),
                bar0_mb: 16,
            }
        }
        ArchFamily::Ampere if identity.is_some_and(|id| id.boot_id.implementation == 4) => {
            // Unverified offline estimate (no Windows stock capture; unreachable live while
            // `start_gate` admits probed Blackwell2 only): GA104 (RTX 3070 / 3070 Ti / 3060 Ti).
            ChipSpecs {
                name: b"NVIDIA GeForce RTX 3070 Ti\0",
                short_name: b"GA104\0",
                pci_device_id: 0x2482,
                vram_mb: 8 * 1024,
                bus_width_bits: 256,
                sm_count: 48,
                max_threads_per_sm: 1536,
                cc_major: 8,
                pcie_gen: 4,
                pcie_lanes: 16,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (1_530_000, 877_000),
                power_mw: (38_000, 300_000),
                bar0_mb: 16,
            }
        }
        ArchFamily::Ampere if identity.is_some_and(|id| id.boot_id.implementation == 6) => {
            // Unverified offline estimate (no Windows stock capture; unreachable live while
            // `start_gate` admits probed Blackwell2 only): GA106 (RTX 3060 / 3050).
            ChipSpecs {
                name: b"NVIDIA GeForce RTX 3060\0",
                short_name: b"GA106\0",
                pci_device_id: 0x2504,
                vram_mb: 12 * 1024,
                bus_width_bits: 192,
                sm_count: 28,
                max_threads_per_sm: 1536,
                cc_major: 8,
                pcie_gen: 4,
                pcie_lanes: 16,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (1_530_000, 877_000),
                power_mw: (38_000, 300_000),
                bar0_mb: 16,
            }
        }
        ArchFamily::Ampere if identity.is_some_and(|id| id.boot_id.implementation == 7) => {
            // Unverified offline estimate (no Windows stock capture; unreachable live while
            // `start_gate` admits probed Blackwell2 only): GA107 (RTX 3050).
            ChipSpecs {
                name: b"NVIDIA GeForce RTX 3050\0",
                short_name: b"GA107\0",
                pci_device_id: 0x2582,
                vram_mb: 8 * 1024,
                bus_width_bits: 128,
                sm_count: 20,
                max_threads_per_sm: 1536,
                cc_major: 8,
                pcie_gen: 4,
                pcie_lanes: 8,
                uses_gsp: true,
                gb202_row: false,
                clocks_khz: (1_530_000, 877_000),
                power_mw: (38_000, 300_000),
                bar0_mb: 16,
            }
        }
        ArchFamily::Ampere => ChipSpecs {
            name: b"NVIDIA GeForce RTX 3090\0",
            short_name: b"GA102\0",
            pci_device_id: 0x2204,
            vram_mb: 24 * 1024,
            bus_width_bits: 384,
            sm_count: 82,
            max_threads_per_sm: 1536,
            cc_major: 8,
            pcie_gen: 4,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Turing => ChipSpecs {
            name: b"NVIDIA GeForce RTX 2080 Ti\0",
            short_name: b"TU102\0",
            pci_device_id: 0x1e04,
            vram_mb: 11 * 1024,
            bus_width_bits: 352,
            sm_count: 68,
            max_threads_per_sm: 1024,
            cc_major: 7,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Pascal if identity.is_some_and(|id| id.boot_id.implementation == 4) => {
            // Linux nvdriver PR #809: GP104 (Tesla P4, cc 6.1, 20 SMs, 256-bit GDDR5)
            ChipSpecs {
                name: b"NVIDIA Tesla P4\0",
                short_name: b"GP104\0",
                pci_device_id: 0x1bb3,
                vram_mb: 8 * 1024,
                bus_width_bits: 256,
                sm_count: 20,
                max_threads_per_sm: 2048,
                cc_major: 6,
                pcie_gen: 3,
                pcie_lanes: 16,
                uses_gsp: false,
                gb202_row: false,
                clocks_khz: (1_530_000, 877_000),
                power_mw: (38_000, 300_000),
                bar0_mb: 16,
            }
        }
        ArchFamily::Pascal => ChipSpecs {
            name: b"NVIDIA GeForce GTX 1080 Ti\0",
            short_name: b"GP102\0",
            pci_device_id: 0x1b06,
            vram_mb: 11 * 1024,
            bus_width_bits: 352,
            sm_count: 28,
            max_threads_per_sm: 2048,
            cc_major: 6,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Kepler => ChipSpecs {
            name: b"NVIDIA GeForce GTX 770\0",
            short_name: b"GK104\0",
            pci_device_id: 0x1184,
            vram_mb: 2 * 1024,
            bus_width_bits: 256,
            sm_count: 8,
            max_threads_per_sm: 2048,
            cc_major: 3,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gb202_row: false,
            clocks_khz: (1_046_000, 1_752_000),
            power_mw: (38_000, 230_000),
            bar0_mb: 16,
        },
        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 => ChipSpecs {
            name: b"NVIDIA GeForce GTX 980 Ti\0",
            short_name: b"GM200\0",
            pci_device_id: 0x17c8,
            vram_mb: 6 * 1024,
            bus_width_bits: 384,
            sm_count: 22,
            max_threads_per_sm: 2048,
            cc_major: 5,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
        ArchFamily::Rubin => ChipSpecs {
            name: b"NVIDIA Rubin GR100\0",
            short_name: b"GR100\0",
            pci_device_id: 0x3000,
            vram_mb: 256 * 1024,
            bus_width_bits: 8192,
            sm_count: 224,
            max_threads_per_sm: 2048,
            cc_major: 13,
            pcie_gen: 6,
            pcie_lanes: 16,
            uses_gsp: true,
            gb202_row: false,
            clocks_khz: (1_530_000, 877_000),
            power_mw: (38_000, 300_000),
            bar0_mb: 16,
        },
    };
    if let Some(id) = identity {
        if id.pci_device_id != 0 {
            specs.pci_device_id = id.pci_device_id;
            if let Some(name) = id.product_name() {
                specs.name = name.as_bytes();
            }
            // Unverified offline estimate (unreachable live while start_gate admits Blackwell2 only):
            // GA102 RTX 3080 Ti (0x2208) is 12 GiB / 80 SMs rather than the 24 GiB / 82 SM RTX 3090 row.
            if id.pci_device_id == 0x2208 {
                specs.vram_mb = 12 * 1024;
                specs.sm_count = 80;
            }
            // Quadro RTX 6000 (TU102GL, 10de:1e30): stock 580.178.04 nvidia-smi -q reports
            // 260 W default/max (ports nvdriver/nvdriver#1884 / 7b06ee8d, #271).
            if id.arch_family == ArchFamily::Turing && id.pci_device_id == 0x1e30 {
                specs.power_mw.1 = 260_000;
            }
        }
        specs.short_name = id.chip_short_name().as_bytes();
    }
    specs
}

#[inline(always)]
fn rd32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline(always)]
fn wr32(buf: &mut [u8], off: usize, v: u32) {
    let b = v.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
    buf[off + 2] = b[2];
    buf[off + 3] = b[3];
}

#[inline(never)]
fn handle_sys_build_version(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // `NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_PARAMS` (40 B):
    // +0x00 sizeOfStrings, +0x08 pDriverVersionBuffer, +0x10 pVersionBuffer,
    // +0x18 pTitleBuffer, +0x20 changelistNumber, +0x24 officialChangelistNumber.
    // Preserve caller user-mode pointers at +0x08..+0x20!
    if params.len() >= 48 {
        crate::le::idx::zero(params);
        wr32(params, 0, 32);
        let n = DRIVER_VERSION.len().min(31);
        params[16..16 + n].copy_from_slice(&DRIVER_VERSION[..n]);
    } else {
        wr32(params, 0, 64);
        if params.len() >= 0x28 {
            wr32(params, 0x20, 62101);
            wr32(params, 0x24, 62101);
        }
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_sys_p2p_caps(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // Always advertise unlocked PCIe & BAR1 P2P without brand/GeForce denylists.
    wr32(params, 0x08, P2P_CAPS_UNLOCKED_MASK);
    wr32(params, 0x0c, 0); // p2pOptimalReadCEs / status = OK
    NvStatus::OK
}

#[inline(never)]
fn handle_sys_features(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return NvStatus::INVALID_ARGUMENT;
    }
    wr32(params, 0, SYSTEM_FEATURES_UNLOCKED_MASK);
    NvStatus::OK
}

#[inline(never)]
/// Per-chip fallback class list for `NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2` (`0x0080_0292`)
/// on non-GB202 chips (GB202 keeps `classes::GB202`). Mirrors `nvdriver/nvdriver`
/// `primary_classes`, `ChipProfile::usermode_class`, and `MediaEngineProfile::for_chip`
/// (Linux commit `238454ee`, issues `#274`, `#256`).
fn fill_chip_classlist(
    family: ArchFamily,
    boot42_arch: u32,
    boot42_impl: u32,
    out: &mut [u32; 16],
) -> usize {
    let primary = crate::gpu::chip_arch::primary_classes_for_chip(family, boot42_arch, boot42_impl);
    let (compute, graphics, channel, copy) = (
        u32::from(primary.compute),
        u32::from(primary.graphics),
        u32::from(primary.channel),
        u32::from(primary.copy),
    );
    let usermode = match family {
        ArchFamily::Kepler | ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => {
            None
        }
        ArchFamily::Volta => Some(0xc361),
        ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada => Some(0xc461),
        ArchFamily::Hopper | ArchFamily::Blackwell1 => Some(0xc661),
        ArchFamily::Blackwell2 | ArchFamily::Rubin => Some(0xc761),
    };
    let (nvdec, nvenc, nvjpg, ofa): (u32, Option<u32>, Option<u32>, Option<u32>) =
        match (family, boot42_impl) {
            (ArchFamily::Kepler, _) => (0xa0b0, Some(0xa0b7), None, None),
            (ArchFamily::Maxwell1, 7) => (0xa0b0, Some(0xc0b7), None, None),
            (ArchFamily::Maxwell1, _) => (0xb0b0, Some(0xc0b7), None, None),
            (ArchFamily::Maxwell2, _) => (0xb6b0, Some(0xd0b7), None, None),
            (ArchFamily::Pascal, 0) => (0xc1b0, Some(0xc1b7), None, None),
            (ArchFamily::Pascal, _) => (0xc2b0, Some(0xc2b7), None, None),
            (ArchFamily::Volta, _) => (0xc3b0, Some(0xc3b7), None, None),
            (ArchFamily::Turing, 7) => (0xc4b0, Some(0xb4b7), Some(0xc4d1), Some(0xc6fa)),
            (ArchFamily::Turing, _) => (0xc4b0, Some(0xc4b7), Some(0xc4d1), Some(0xc6fa)),
            (ArchFamily::Ampere, 0) => (0xc6b0, None, Some(0xc4d1), Some(0xc6fa)),
            (ArchFamily::Ampere, _) => (0xc7b0, Some(0xc7b7), None, Some(0xc7fa)),
            (ArchFamily::Ada, _) => (0xc9b0, Some(0xc9b7), Some(0xc9d1), Some(0xc9fa)),
            (ArchFamily::Hopper, _) => (0xcdb0, None, Some(0xcdd1), Some(0xcdfa)),
            (ArchFamily::Blackwell1, _) => (0xceb0, Some(0xceb7), Some(0xced0), Some(0xcefa)),
            (ArchFamily::Blackwell2, imp) if imp < 0xb => {
                (0xcfb0, Some(0xcfb7), Some(0xcfd1), Some(0xcffa))
            }
            (ArchFamily::Blackwell2 | ArchFamily::Rubin, _) => {
                (0xd1b0, Some(0xd1b7), Some(0xced0), Some(0xd1fa))
            }
        };

    let mut n = 0usize;
    let mut push = |cls: u32| {
        if n < out.len() {
            out[n] = cls;
            n += 1;
        }
    };
    for cls in [
        0x0080, // NV01_DEVICE_0
        0x2080, // NV20_SUBDEVICE_0
        0x90f1, // FERMI_VASPACE_A
        0x503b, // NV50_P2P (unlocked)
        0xa0bc, // NVENC_SW_SESSION (unlocked)
        0xb2cc, // MAXWELL_PROFILER_DEVICE (unprivileged)
        channel, graphics, copy, compute, nvdec,
    ] {
        push(cls);
    }
    if let Some(cls) = usermode {
        push(cls);
    }
    if let Some(cls) = nvenc {
        push(cls);
    }
    if let Some(cls) = nvjpg {
        push(cls);
    }
    if let Some(cls) = ofa {
        push(cls);
    }
    n
}

#[inline(never)]
fn handle_dev_classlist(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    let Some(id) = identity else {
        return super::classes::write_list(super::classes::GB202, params);
    };
    if super::capabilities::gb202(Some(id)) {
        return super::classes::write_list(super::classes::GB202, params);
    }
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let mut classes = [0u32; 16];
    let total = fill_chip_classlist(
        id.arch_family,
        id.boot_id.boot42_arch(),
        id.boot_id.implementation,
        &mut classes,
    );
    let cap = ((params.len() - 4) / 4).min(total);
    wr32(params, 0, cap as u32);
    for (i, &cls) in classes[..cap].iter().enumerate() {
        wr32(params, 4 + i * 4, cls);
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_gpu_name(specs: &ChipSpecs, short: bool, params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // Live-verified [O] on RTX 5090 621.01:
    // - 0x2080_0110 (68B in R620, 132B in R580): +0x00 = flags (0), +0x04 = ASCII name
    // - 0x2080_0111 (64B): +0x00 = ASCII short name ("GB202-A\0"), NO 4-byte flags prefix!
    let (src, dst_off) = if short {
        (specs.short_name, 0)
    } else {
        (specs.name, 4)
    };
    crate::le::idx::zero(params);
    let max_len = params.len().saturating_sub(dst_off).saturating_sub(1);
    let trimmed = src.strip_suffix(b"\0").unwrap_or(src);
    let n = trimmed.len().min(max_len);
    params[dst_off..dst_off + n].copy_from_slice(&trimmed[..n]);
    NvStatus::OK
}

#[inline(never)]
fn handle_gpu_info_v2(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    let (major_rev, minor_rev) = identity.map_or((0xa, 0x1), |id| {
        (id.boot_id.major_rev, id.boot_id.minor_rev)
    });
    for i in 0..count {
        let base = 4 + i * 8;
        let idx = rd32(params, base);
        let val = match idx {
            0x01 => major_rev,                // EC_MAJOR_REV
            0x02 => minor_rev,                // EC_MINOR_REV
            0x14 => NVENC_SESSIONS_UNLIMITED, // NVENC max sessions (unlocked!)
            0x15 => 1,                        // Unprivileged profiling allowed
            _ => 0,
        };
        wr32(params, base + 4, val);
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_fb_info_v2(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    for i in 0..count {
        let base = 4 + i * 8;
        let idx = rd32(params, base);
        let val = match idx {
            // Linux nvdriver PR #824: NV2080_CTRL_FB_INFO_INDEX_RAM_SIZE (0x07) is physical VRAM KiB,
            // BUS_WIDTH is 0x05, HEAP_SIZE is 0x13. Keep 0x00..0x02/0x09 aliases for legacy callers.
            0x00 | 0x01 | 0x02 | 0x07 | 0x09 | 0x13 => specs.vram_mb * 1024,
            0x05 => specs.bus_width_bits, // BUS_WIDTH
            _ => 0,
        };
        wr32(params, base + 4, val);
    }
    NvStatus::OK
}

/// PCI subsystem word `(device << 16) | vendor`. The probed value when there
/// is one. `0x1761:19da` is the board the GB202 capture was taken on: it stays
/// the answer for a GB202 whose subsystem was not probed and for the missing
/// identity, and no other chip inherits it (zero: not known).
pub(super) fn pci_subsys_id(identity: Option<ProbedIdentity>) -> u32 {
    match identity {
        Some(id) if id.pci_subsys_id != 0 => id.pci_subsys_id,
        _ if specs_are_gb202(identity) => 0x1761_19da,
        _ => 0,
    }
}

/// PCI revision byte as the chip reports it (`major << 4 | minor`). `0xa1`
/// (A1) is the captured GB202 and the missing identity.
pub(super) fn pci_revision(identity: Option<ProbedIdentity>) -> u32 {
    identity.map_or(0xa1, |id| {
        (id.boot_id.major_rev << 4) | (id.boot_id.minor_rev & 0xf)
    })
}

/// Chip `0x1b2`, or the missing identity of the default 5090. Chip facts do
/// not depend on the firmware ABI, so unlike `capabilities::gb202` this does
/// not look at it.
pub(super) fn specs_are_gb202(identity: Option<ProbedIdentity>) -> bool {
    identity.is_none_or(|id| id.boot_id.chip_id == 0x1b2)
}

/// Memory bandwidth from the captured RTX 5090 row, in bytes per second.
pub fn qai_captured_memory_bandwidth(identity: Option<ProbedIdentity>, pci_device_id: u16) -> u64 {
    let pci = if pci_device_id != 0 {
        pci_device_id
    } else {
        identity.map_or(0x2b85, |id| id.pci_device_id)
    };
    if pci == 0x2b85 {
        1_792_000_000_000
    } else {
        0
    }
}

#[inline(never)]
fn handle_mc_arch_info(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let (arch, impl_id, rev) = match identity {
        Some(id) => (
            id.boot_id.architecture,
            id.boot_id.implementation,
            (id.boot_id.major_rev << 4) | (id.boot_id.minor_rev & 0xf),
        ),
        None => (0x1b0, 0x2, 0xa1), // GB202 A1
    };
    wr32(params, 0x00, arch);
    wr32(params, 0x04, impl_id);
    wr32(params, 0x08, rev);
    if params.len() >= 16 {
        // The captured GB202 subrevision is not a default for other chips.
        wr32(params, 0x0c, u32::from(specs_are_gb202(identity)));
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_bus_pci_info(
    identity: Option<ProbedIdentity>,
    specs: &ChipSpecs,
    params: &mut [u8],
) -> NvStatus {
    if params.len() < 16 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let pci_dev_id = (u32::from(specs.pci_device_id) << 16) | 0x10de;
    wr32(params, 0x00, pci_dev_id);
    wr32(params, 0x04, pci_subsys_id(identity)); // subsys
    wr32(params, 0x08, pci_revision(identity)); // rev
    wr32(params, 0x0c, u32::from(specs.pci_device_id)); // pciExtDeviceId (live-verified [O])
    NvStatus::OK
}

/// Live-verified `[O]` 200-byte `NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO` (`0x2080_1803`, `621.01`).
#[inline(never)]
fn handle_bus_pci_bar_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 200 {
        return NvStatus::INVALID_ARGUMENT;
    }
    crate::le::idx::zero(params);
    // Sizes follow the family row (BAR0 from chip_specs, BAR1 is that row's VRAM,
    // BAR2 stays 32 MiB). The four offsets are one live RTX 5090 capture — host
    // PA / IO, not a per-GPU measurement — so they stay on 10de:2b85. Other
    // device ids keep the zero fill.
    wr32(params, 0x00, 4);
    // Each entry is 24 bytes starting at +0x08: [flags:u32, barSizeMB:u32, barSizeBytes:u64, barOffset:u64]
    let bar0_mb: u32 = specs.bar0_mb;
    let bar0_bytes = u64::from(bar0_mb) << 20;
    let bar1_mb = specs.vram_mb;
    let bar1_bytes = u64::from(bar1_mb) << 20;
    let bar2_mb: u32 = 32;
    let bar2_bytes = u64::from(bar2_mb) << 20;

    wr32(params, 0x0c, bar0_mb);
    params[0x10..0x18].copy_from_slice(&bar0_bytes.to_le_bytes());

    wr32(params, 0x24, bar1_mb);
    params[0x28..0x30].copy_from_slice(&bar1_bytes.to_le_bytes());

    wr32(params, 0x3c, bar2_mb);
    params[0x40..0x48].copy_from_slice(&bar2_bytes.to_le_bytes());

    if specs.pci_device_id == 0x2b85 {
        params[0x18..0x20].copy_from_slice(&0x0000_0000_8000_0000u64.to_le_bytes());
        params[0x30..0x38].copy_from_slice(&0x0000_3828_0000_0000u64.to_le_bytes());
        params[0x48..0x50].copy_from_slice(&0x0000_3830_0000_0000u64.to_le_bytes());
        params[0x60..0x68].copy_from_slice(&0x6000u64.to_le_bytes());
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_bus_info_v2(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    for i in 0..count {
        let base = 4 + i * 8;
        let idx = rd32(params, base);
        let val = match idx {
            0x00 => 2,                // BUS_TYPE = PCI_EXPRESS
            0x01 => specs.pcie_lanes, // PCIE_GPU_LINK_LINECAPS / width
            0x02 => specs.pcie_gen,   // PCIE_GEN
            0x03 => P2P_CAPS_UNLOCKED_MASK,
            0x0b => 0x01,        // COHERENT_DMA_FLAGS (supported)
            0x0c => 0x01,        // NONCOHERENT_DMA_FLAGS (supported)
            0x0d => 0x0001_0000, // GPU_GART_SIZE (64 GiB in MiB -> unlocks 64-bit WDDM sysmem pool)
            0x32 => 0,           // GPU_GART_SIZE_HI (MiB high 32 bits)
            _ => 0,
        };
        wr32(params, base + 4, val);
    }
    NvStatus::OK
}

#[inline(never)]
fn fill_gr_info_entries_specs(specs: &ChipSpecs, entries: &mut [u8]) {
    let count = entries.len() / 8;
    let warps_per_sm = (specs.max_threads_per_sm / 32).max(32);
    let sm_arch_id: u32 = match specs.cc_major {
        7 => 0x0700,
        8 => 0x0809,
        9 => 0x0900,
        // GB202 (stock 621.01 qai_ump_stock.bin +0x024F) and GB206 ([O] #141):
        // the Blackwell2 compute capability 12.x rows.
        12 => 0x0a04,
        // Pascal, Maxwell, Blackwell1 and Rubin rows: not measured, and they do
        // not inherit the Blackwell2 word.
        _ => 0,
    };
    // 11 GPCs is the captured GB202 (12 in the litter, one floorswept). The
    // other rows keep the estimate of 8 they had; a row without an SM count
    // reports none.
    let gpc_count: u32 = match specs.sm_count {
        0 => 0,
        _ if specs.gb202_row => 11,
        _ => 8,
    };
    let tpc_count: u32 = if specs.sm_count == 0 {
        0
    } else {
        (specs.sm_count / 2).max(1)
    };
    // Indices 0x14..=0x19 are the per-chip litter counts of the GB202 capture
    // (GPCs 12, FBPs 8, ZCULL banks 4, TPCs per GPC 8 and the two FBP words).
    // They are physical counts of that die, so no other row reports them.
    let litter = |v: u32| if specs.gb202_row { v } else { 0 };
    let total_lanes: u32 = specs.sm_count.saturating_mul(128);
    // Exact NV2080_CTRL_GR_INFO_INDEX_* values verified against stock nvlddmkm.sys (621.01) on RTX 5090 / GB202.
    for i in 0..count {
        let base = i * 8;
        let idx = rd32(entries, base);
        let val = match idx {
            0x00 => 0x0001,         // MAXCLIPS
            0x01 => 0x0000,         // MIN_ATTRS_BUG_261894
            0x02 => 0x0000,         // XBUF_MAX_SLICES_PER_GPC
            0x03 => 0x0200,         // BUFFER_ALIGNMENT
            0x04 => 0x0000,         // SWIZZLE_ALIGNMENT
            0x05 => 0x0010,         // VERTEX_CACHE_SIZE
            0x07 => gpc_count,      // SHADER_PIPE_COUNT (11 GPCs on GB202)
            0x08 => specs.sm_count, // SHADER_PIPE_SUB_COUNT (170 SMs on GB202)
            0x09 => tpc_count,      // THREAD_STACK_SCALING_FACTOR / TPC count (85)
            0x0c => sm_arch_id,     // SM_VERSION (0x0a04 on GB202)
            0x0d => warps_per_sm,   // MAX_WARPS_PER_SM (48 on GB202)
            0x0e => 0x0020,
            0x0f => 0x00a0,
            0x10 => 0x00a0,
            0x11 => 0x0020,
            0x12 => 0x0020,
            0x14 => litter(0x000c), // LITTER_NUM_GPCS (12)
            0x15 => litter(0x0008), // LITTER_NUM_TPC_PER_GPC (8)
            0x16 => litter(0x0004), // LITTER_NUM_ZCULL_BANKS_PER_GPC (4)
            0x17 => litter(0x0008),
            0x18 => litter(0x0001),
            0x19 => litter(0x0008),
            0x1a => 0x0001,
            0x1b => 0x0008,
            0x1c => 0x0004,
            0x1d => total_lanes, // TotalLaneCount (0x5500 = 21760 on GB202)
            0x1e => 0x0002,
            0x1f => 0x0002,
            0x20 => 0x0002, // LITTER_NUM_SM_PER_TPC (2)
            0x21 => 0x0004,
            0x22 => specs.sm_count, // SM_COUNT (170 on GB202)
            0x23 => specs.sm_count.saturating_mul(4), // 0x2a8 = 680 on GB202
            0x24 => 0x0004,
            0x25 => 0x0010,
            0x26 => 0x0008,
            0x27 => 0x0001,
            0x28 => 0x0002,
            0x29 => 0x0002,
            0x2a => 0x0008,
            0x2b => 0x0001,
            0x2c => 0x0040,
            0x2d => 0x0002,
            0x2e => 0x0040,
            0x2f => 0x0010,
            0x30 => 0x000c,
            0x31 => 0x0008,
            0x32 => 0x0004,
            0x33 => 0x0004,
            0x34 => 0x000f,
            0x35 => 0x0004,
            0x36 => 0x000c,
            0x37 => 0x0008,
            0x38 => 0x000c,
            0x39 => 0x0004,
            0x3a => 0x0001,
            _ => 0,
        };
        wr32(entries, base + 4, val);
    }
}

/// Fills an array of `NV2080_CTRL_GR_INFO` `(index: u32, data: u32)` pairs for
/// `NV2080_CTRL_CMD_GR_GET_INFO` (`0x2080_1201`) and `GR_GET_INFO_V2`.
#[inline(never)]
pub fn fill_gr_info_entries(identity: Option<ProbedIdentity>, entries: &mut [u8]) {
    let specs = chip_specs(identity);
    fill_gr_info_entries_specs(&specs, entries);
}

#[inline(never)]
fn handle_gr_info_v2(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    fill_gr_info_entries_specs(specs, &mut params[4..4 + count * 8]);
    NvStatus::OK
}

/// Stock `_kgraphicsCtrlCmdGrGetInfoV2` (`ctrl0080gr.h` / `ctrl2080gr.h`) handler for
/// `NV0080_CTRL_CMD_GR_GET_INFO_V2` (`0x0080_1110`) and `NV2080_CTRL_CMD_GR_GET_INFO_V2`
/// (`0x2080_1228`). Accepts both R580 (488 B, `0x3a` = 58 entries) and R620 (528 B,
/// `0x3f` = 63 entries) `NV0080_CTRL_GR_GET_INFO_V2_PARAMS` layouts, rejecting wrong sizes
/// with `NV_ERR_INVALID_PARAM_STRUCT` (`0x3a`) and empty/out-of-range lists with
/// `NV_ERR_INVALID_ARGUMENT` before writing any output.
#[inline(never)]
fn handle_gr_info_v2_inline(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    let max_entries = match params.len() {
        488 => 0x3ausize,
        528 => 0x3fusize,
        _ => return NvStatus(0x3a),
    };
    let count = rd32(params, 0) as usize;
    if count == 0 || count > max_entries {
        return NvStatus::INVALID_ARGUMENT;
    }
    for i in 0..count {
        if rd32(params, 4 + i * 8) >= max_entries as u32 {
            return NvStatus::INVALID_ARGUMENT;
        }
    }
    fill_gr_info_entries_specs(specs, &mut params[4..4 + count * 8]);
    NvStatus::OK
}

/// `NV2080_CTRL_CMD_GR_GET_ZCULL_INFO` (40 B = 10 dwords), verified live on GB202.
pub(super) const GB202_ZCULL_INFO: [u32; 10] = [
    0x550, 0x20, 0x2a80, 0x1400, 0x160, 0x180, 0x900, 0x10, 0x550, 0x40,
];

/// Rated `(graphics, memory, video)` clocks in kHz for the replies that carry
/// all three. 2407 / 14001 / 1950 MHz is the captured GB202 triple (the
/// missing identity keeps it); Volta, Hopper and Ada have their own. GB206
/// has the two observed clocks of its row and no video clock; every other
/// row is unmeasured and reads zero.
pub(super) fn rated_clocks_khz(identity: Option<ProbedIdentity>) -> (u32, u32, u32) {
    if specs_are_gb202(identity) {
        return (2_407_000, 14_001_000, 1_950_000);
    }
    match identity.map(|id| id.arch_family) {
        Some(ArchFamily::Volta) => (1_530_000, 877_000, 1_350_000),
        Some(ArchFamily::Hopper) => (1_980_000, 2_619_000, 1_650_000),
        Some(ArchFamily::Ada) => (2_520_000, 10_501_000, 1_950_000),
        Some(ArchFamily::Blackwell2) => {
            let (gr, mem) = chip_specs(identity).clocks_khz;
            (gr, mem, 0)
        }
        _ => (0, 0, 0),
    }
}

#[inline(never)]
fn handle_fifo_info(params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    for i in 0..count {
        let base = 4 + i * 8;
        let idx = rd32(params, base);
        let val = match idx {
            0x00 => 4096, // MAX_CHANNELS
            0x01 => 4,    // RUNLIST_COUNT
            _ => 0,
        };
        wr32(params, base + 4, val);
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_thermal_temp(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // Baseline 38 C (unthrottled telemetry)
    wr32(params, 0x04, 38);
    NvStatus::OK
}

/// `NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2` (`0x2080_0513`, 1,432 bytes).
///
/// Follows the stock two-pass cache + execute sequence (`_nv058657rm` -> `_nv058656rm`,
/// ported from `nvdriver/nvdriver` `20b129c9`):
/// - Validates exact 1,432-byte struct size (`NV_ERR_INVALID_PARAM_STRUCT = 0x3a`),
///   instruction count `<= 32` (`NV_ERR_INVALID_ARGUMENT = 0x1f`), and
///   `(clientAPIVersion == 1, clientAPIRevision == 0, clientInstructionSizeOf == 0x2c)`
///   (`NV_ERR_NOT_SUPPORTED = 0x56`).
/// - Clears every `executed` flag before executing.
/// - Pass 1 answers cached static topology (`0x500`, `0x510`, `0x520`, `0x101`, `0x301`, `0x540`)
///   and live sensor 0 temperature (`0x1500` when `temp_celsius > 0`), accumulating into the
///   caller's `successfulInstructions` word (`+0x10`).
/// - Pass 2 runs remaining instructions (`0x100`, `0x300`, missing temperature `0x1500`, invalid
///   indices -> `NV_ERR_GENERIC = 0xffff`, unsupported opcodes -> `NV_ERR_INVALID_ARGUMENT`),
///   resetting `successfulInstructions` to the pass-2 success count and stopping at the first
///   error unless `executeFlags` bit 0 (`IGNORE_FAIL`) is set.
#[inline(never)]
pub fn thermal_system_execute_v2(temp_celsius: i32, params: &mut [u8]) -> NvStatus {
    const SIZE: usize = super::stock_local::THERMAL_SYSTEM_EXECUTE_V2_SIZE;
    const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);
    const GENERIC: NvStatus = NvStatus(0xffff);

    if params.len() != SIZE {
        return INVALID_PARAM_STRUCT;
    }
    let count = rd32(params, 20) as usize;
    if count > 32 {
        return NvStatus::INVALID_ARGUMENT;
    }
    if rd32(params, 0) != 1 || rd32(params, 4) != 0 || rd32(params, 8) != 0x2c {
        return NvStatus::NOT_SUPPORTED;
    }
    super::stock_local::prepare_forward(cmd::NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2, params);

    let mut ok_count = rd32(params, 16);
    let mut left = false;
    for i in 0..count {
        let base = 24 + 44 * i;
        let (at, answer) = match (rd32(params, base + 8), rd32(params, base + 12)) {
            (0x500, _) => (12, 1),         // 1 sensor (GPU)
            (0x510 | 0x520, 0) => (16, 0), // sensor 0 provider / target index = 0
            (0x101 | 0x301, 0) => (16, 1), // TARGET_GPU = 1 / PROVIDER_TYPE_GPU_INTERNAL = 1
            (0x540, 0) => {
                wr32(params, base + 20, 127); // 0..127 C range
                (16, 0)
            }
            (0x1500, 0) if temp_celsius > 0 => (16, temp_celsius as u32),
            _ => {
                left = true;
                continue;
            }
        };
        wr32(params, base + at, answer);
        wr32(params, base, 0);
        wr32(params, base + 4, 1);
        ok_count = ok_count.wrapping_add(1);
    }
    if left {
        ok_count = 0;
        let ignore_fail = rd32(params, 12) & 1 != 0;
        for i in 0..count {
            let base = 24 + 44 * i;
            if rd32(params, base + 4) != 0 {
                continue;
            }
            let result = match (rd32(params, base + 8), rd32(params, base + 12)) {
                (0x100 | 0x300, _) => {
                    wr32(params, base + 12, 1); // 1 target / provider (GPU)
                    NvStatus::OK
                }
                (0x1500, 0) => NvStatus::NOT_SUPPORTED, // no live reading available
                // No such target, provider, or sensor index.
                (0x101 | 0x301 | 0x510 | 0x520 | 0x540 | 0x1500, _) => GENERIC,
                _ => NvStatus::INVALID_ARGUMENT,
            };
            wr32(params, base, result.0);
            wr32(params, base + 4, 1);
            if result == NvStatus::OK {
                ok_count += 1;
            } else if !ignore_fail {
                break;
            }
        }
    }
    wr32(params, 16, ok_count);
    NvStatus::OK
}

#[inline(never)]
fn handle_clk_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let (sm_khz, mem_khz) = specs.clocks_khz;
    // Preserve params[0x04..0x10] (clkInfoListSize + NvP64 clkInfoList) when called as
    // pointer-bearing NV2080_CTRL_CMD_CLK_GET_INFO (0x2080_1002); admin.rs marshals entries.
    if params.len() == 16 && rd32(params, 0x04) > 0 && rd32(params, 0x04) <= 32 {
        return NvStatus::OK;
    }
    wr32(params, 0x00, 0x0000_0003); // GPC + MCLK domains
    wr32(params, 0x04, sm_khz);
    wr32(params, 0x08, mem_khz);
    NvStatus::OK
}

#[inline(never)]
fn handle_pmgr_power(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let (draw_mw, limit_mw) = specs.power_mw;
    wr32(params, 0x00, draw_mw);
    wr32(params, 0x04, limit_mw);
    wr32(params, 0x08, limit_mw);
    NvStatus::OK
}

#[inline(never)]
fn handle_nvlink_caps(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    if params.len() < crate::gpu::nvlink::CAPS_PARAMS_BYTES {
        return NvStatus::INVALID_ARGUMENT;
    }
    let family = identity.map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    let profile = crate::gpu::nvlink::NvlinkProfile::for_family(family);
    let mask = if profile.max_links == 0 {
        0
    } else {
        (1u64 << profile.max_links) - 1
    };
    crate::gpu::nvlink::encode_caps(profile, mask, mask, params)
}

/// Restore only the guest PCI identity on a successful firmware BUS reply.
/// The PnP translated resource list supplies this bus via RmServer::set_gpu_id.
/// Never use a zero data word as a missing-value marker. In particular,
/// 0x14041ce9d..ced5 returns low and high halves independently in MiB.
#[inline(never)]
pub fn finish_bus_info(status: NvStatus, gpu_id: u32, params: &mut [u8]) -> NvStatus {
    if status != NvStatus::OK {
        return status;
    }
    if params.len() != 0x1a4 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    if !(1..=52).contains(&count) {
        return NvStatus::INVALID_ARGUMENT;
    }
    for entry in params[4..4 + 8 * count].as_chunks_mut::<8>().0 {
        if rd32(entry, 0) == 0x0f {
            wr32(entry, 4, (gpu_id >> 8) & 0xff);
        }
    }
    status
}

// 621.01 CPU-side snapshot. Keep the pre-existing fallback for other chips.
// V2 descriptors are 0x1a4 (BUS) and 0x404 (FB). The respective RM wrappers
// at 0x14041d0a0 and 0x1404140bb reject zero and out-of-capacity counts.
#[inline(never)]
pub(super) fn indexed_gb202(
    identity: Option<ProbedIdentity>,
    cmd_id: u32,
    gpu_id: u32,
    params: &mut [u8],
    heap: Option<(super::framebuffer::Query, u32, u32)>,
) -> NvStatus {
    let bus = cmd_id == cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2;
    let capacity = if bus { 52 } else { 128 };
    if params.len() != 4 + 8 * capacity {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    if !(1..=capacity).contains(&count) {
        return NvStatus::INVALID_ARGUMENT;
    }
    for entry in params[4..4 + 8 * count].as_chunks_mut::<8>().0 {
        let index = rd32(entry, 0);
        let value = if bus {
            if index >= 52 {
                // 0x14041cf5e updates only the offending value and stops.
                wr32(entry, 4, 0);
                return NvStatus::INVALID_ARGUMENT;
            }
            super::capabilities::bus_entry_for_chip(index, identity, gpu_id)
        } else {
            if index >= 69 {
                return NvStatus::NOT_SUPPORTED;
            }
            if let (Some((query, client, object)), Some(field)) =
                (heap, super::framebuffer::Field::decode(index))
            {
                match query(gpu_id, client, object, field) {
                    Ok(value) => value,
                    Err(status) => return status,
                }
            } else {
                let ram_kib = if specs_are_gb202(identity) {
                    super::capabilities::GB202_RAM_KIB
                } else {
                    chip_specs(identity).vram_mb.saturating_mul(1024)
                };
                super::capabilities::fb_entry_for_chip(index, identity, ram_kib)
            }
        };
        wr32(entry, 4, value);
    }
    NvStatus::OK
}

/// Dispatches core `NV0000` / `NV0080` / `NV2080` RM controls on `params` in-place.
#[inline(never)]
pub fn dispatch_rm_control(
    identity: Option<ProbedIdentity>,
    control_cmd: u32,
    params: &mut [u8],
) -> NvStatus {
    dispatch_rm_control_with_gpu_id(identity, 0x0100, control_cmd, params)
}

#[inline(never)]
pub fn dispatch_rm_control_with_gpu_id(
    identity: Option<ProbedIdentity>,
    gpu_id: u32,
    control_cmd: u32,
    params: &mut [u8],
) -> NvStatus {
    dispatch_registered(
        identity,
        &super::identity::Registration::active(gpu_id),
        None,
        control_cmd,
        params,
    )
}

#[inline(never)]
pub(super) fn dispatch_registered(
    identity: Option<ProbedIdentity>,
    registration: &super::identity::Registration,
    storage: Option<super::ControlStorage>,
    control_cmd: u32,
    params: &mut [u8],
) -> NvStatus {
    if super::identity::Registration::size(control_cmd).is_some() {
        return registration.query(control_cmd, params, storage);
    }
    let gpu_id = registration.id;
    let specs = chip_specs(identity);
    match control_cmd {
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION => handle_sys_build_version(params),
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS | cmd::NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS_V2 => {
            handle_sys_p2p_caps(params)
        }
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_FEATURES => handle_sys_features(params),
        cmd::NV0000_CTRL_CMD_GPU_GET_VIDEO_LINKS => {
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 1);
            wr32(params, 4, 0);
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_SVM_SIZE => {
            // `cliresCtrlCmdGpuGetSvmSize_IMPL` (580.178.04 `client_resource.c`):
            // exact 8-byte struct (`u32 gpuId`, `u32 svmSize`), returns `0` for an attached GPU
            // and `INVALID_ARGUMENT` leaving the buffer untouched for any other GPU ID.
            if params.len() != 8 {
                return NvStatus(0x3a);
            }
            let requested = rd32(params, 0);
            if !registration.attached()
                || registration.id == u32::MAX
                || requested != registration.id
            {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 4, 0);
            NvStatus::OK
        }
        // Stateless callers have no active adapter. The live RM server
        // provides its own captured instance after checking object ownership.
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO => {
            super::cpu::CpuInfo::EMPTY.write_control(params)
        }
        cmd::NV0000_CTRL_CMD_GSYNC_GET_ATTACHED_IDS => {
            if params.len() < 16 {
                return NvStatus::INVALID_ARGUMENT;
            }
            crate::le::idx::fill(&mut params[0..16], 0xff);
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_SLI_CONFIG_INFO => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        cmd::NV0073_CTRL_CMD_SPECIFIC_HDMI_FRL_CAPACITY_COMPUTATION => {
            super::hdmi_frl::capacity(params)
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_NUM_SUBDEVICES => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 1);
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE => {
            // 140EB2800 and 140402BB1. A missing GPU fails before
            // either caller-owned DWORD is touched (14042933B).
            if params.len() != 8 {
                return NvStatus(0x3a);
            }
            let Some(device) = registration.virtualization else {
                return NvStatus::INVALID_ARGUMENT;
            };
            wr32(params, 0, device.mode(None));
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2 => handle_dev_classlist(identity, params),
        cmd::NV0080_CTRL_CMD_FB_GET_CAPS_V2
        | cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS_V2
        | cmd::NV0080_CTRL_CMD_HOST_GET_CAPS_V2
        | cmd::NV0080_CTRL_CMD_GR_GET_CAPS_V2
        | cmd::NV2080_CTRL_CMD_FB_GET_GPU_CACHE_INFO => {
            if super::capabilities::gb202(identity) {
                super::capabilities::control(control_cmd, params)
            } else {
                NvStatus::NOT_SUPPORTED
            }
        }
        cmd::NV0080_CTRL_CMD_DMA_ADV_SCHED_GET_VA_CAPS | cmd::NV0080_CTRL_CMD_DMA_GET_CAPS => {
            super::dma::control(identity, control_cmd, params, None)
        }
        cmd::NV2080_CTRL_CMD_GPU_GET_NAME_STRING => handle_gpu_name(&specs, false, params),
        cmd::NV2080_CTRL_CMD_GPU_GET_SHORT_NAME_STRING => handle_gpu_name(&specs, true, params),
        cmd::NV2080_CTRL_CMD_GPU_GET_SIMULATION_INFO => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0); // SILICON
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_GPU_GET_ID => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, gpu_id);
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO => {
            // `0x108` B: +0x00 source (u8), +0x01 sampleCount (u8), +0x08 + i*16 = (cpuTime, gpuTime).
            if params.len() < 0x18 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let count = (params[1] as usize).clamp(1, 16);
            for i in 0..count {
                let off = 8 + i * 16;
                if off + 16 > params.len() {
                    break;
                }
                let t = 1_000_000_000u64.wrapping_add((i as u64) * 1_000);
                params[off..off + 8].copy_from_slice(&t.to_le_bytes());
                params[off + 8..off + 16].copy_from_slice(&t.to_le_bytes());
            }
            NvStatus::OK
        }
        // No device inventory is available to the stateless helper.
        cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2 => {
            super::engines::EngineInventory::EMPTY.write(params)
        }
        // The property provider is internal. The equivalent user-mode R620
        // request was denied before writing either attribute array.
        super::engines::ATTR_CMD if params.len() == super::engines::ATTR_SIZE => NvStatus(0x1b),
        cmd::NV2080_CTRL_CMD_GPU_GET_INFO_V2 => handle_gpu_info_v2(identity, params),
        cmd::NV2080_CTRL_CMD_THERMAL_GET_TEMPERATURE => handle_thermal_temp(params),
        cmd::NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2 => thermal_system_execute_v2(0, params),
        cmd::NV2080_CTRL_CMD_FIFO_GET_INFO => handle_fifo_info(params),
        cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2 => handle_gr_info_v2(&specs, params),
        cmd::NV0080_CTRL_CMD_GR_GET_INFO_V2 | cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2_INLINE => {
            handle_gr_info_v2_inline(&specs, params)
        }
        cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 | cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2
            if super::capabilities::gb202(identity) =>
        {
            indexed_gb202(identity, control_cmd, gpu_id, params, None)
        }
        cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 => handle_fb_info_v2(&specs, params),
        cmd::NV2080_CTRL_CMD_MC_GET_ARCH_INFO => handle_mc_arch_info(identity, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_PCI_INFO => handle_bus_pci_info(identity, &specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO => handle_bus_pci_bar_info(&specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2 => handle_bus_info_v2(&specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_C2C_INFO
        | 0x2080_012f
        | cmd::NV2080_CTRL_CMD_CE_GET_CAPS_V2 => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            crate::le::idx::zero(params);
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_GSP_GET_FEATURES => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, u32::from(specs.uses_gsp));
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_GPU_GET_ACTIVE_PARTITION_IDS => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            crate::le::idx::zero(params);
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION => NvStatus::OK,
        cmd::NV2080_CTRL_CMD_CLK_GET_DOMAINS => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0x0000_0003); // GPC + MCLK
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_CLK_GET_INFO | cmd::NV2080_CTRL_CMD_CLK_GET_PSTATES2_INFO => {
            handle_clk_info(&specs, params)
        }
        cmd::NV2080_CTRL_CMD_BUS_GET_PCIE_SUPPORTED_GPU_ATOMICS => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0x07); // FETCHADD + SWAP + CAS unlocked
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_PERF_GET_CURRENT_PSTATE => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            // Live-verified [O] on RTX 5090 621.01: P-state is a bitmask (1 << N; 0x01 = P0, 0x100 = P8).
            wr32(params, 0, 1 << 0); // P0
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_PERF_GET_UTILIZATION => {
            if params.len() < 16 {
                return NvStatus::INVALID_ARGUMENT;
            }
            crate::le::idx::zero(params);
            wr32(params, 0, 1); // 1% idle GPU util
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_PMGR_PWR_MONITOR_GET_STATUS
        | cmd::NV2080_CTRL_CMD_PMGR_PWR_POLICY_LIMIT_GET => handle_pmgr_power(&specs, params),
        cmd::NV2080_CTRL_CMD_FAN_COOLER_GET_STATUS => {
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 30); // 30% duty
            wr32(params, 4, 1200); // 1200 RPM
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_NVLINK_GET_NVLINK_CAPS => handle_nvlink_caps(identity, params),
        cmd::NV2080_CTRL_CMD_NVLINK_GET_NVLINK_STATUS
        | cmd::NV2080_CTRL_CMD_ECC_GET_AGGREGATE_ERROR_COUNTS => {
            crate::le::idx::zero(params);
            NvStatus::OK
        }
        cmd::NV90F1_CTRL_CMD_VASPACE_GET_GMMU_FORMAT => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let fmt = crate::mmu::Architecture::from_arch_family(
                identity.map_or(ArchFamily::Blackwell2, |id| id.arch_family),
            )
            .capability()
            .format;
            wr32(params, 0, u32::from(fmt));
            NvStatus::OK
        }
        cmd::NVA0BC_CTRL_CMD_NVENC_SW_SESSION_UPDATE_INFO => NvStatus::OK,
        // NV0090 (KERNEL_GRAPHICS_CONTEXT) controls queried by nvoglv64.dll during vkCreateDevice
        // (e.g. 0x0090_010B = set/configure graphics context property, 4-byte param).
        0x0090_0100..=0x0090_01ff => NvStatus::OK,
        0x2080_1213 | 0x2080_122b | 0x2080_0138 => {
            // Wave 27 (Linux nvdriver PR #795): physical GPC ID -> TPC mask lookup.
            // Stock non-MIG path returns NV_OK with mask 0 for fused or out-of-range physical GPCs.
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let phys_gpc_id = rd32(params, 0);
            let active_gpc_mask: u32 = match identity.map(|id| id.arch_family) {
                // GB202: 11 active GPCs (GPC11 floorswept). The other Blackwell2
                // dies have no capture: every physical GPC reads as absent.
                Some(ArchFamily::Blackwell2) if specs.gb202_row => 0x07ff,
                Some(ArchFamily::Blackwell2) => 0,
                Some(ArchFamily::Ada | ArchFamily::Hopper) => 0x0fff,
                _ => 0x003f,
            };
            let tpc_mask: u32 = if phys_gpc_id < 32 && ((active_gpc_mask >> phys_gpc_id) & 1) != 0 {
                0x00ff
            } else {
                0
            };
            wr32(params, 4, tpc_mask);
            NvStatus::OK
        }
        0x2080_1206 => {
            // NV2080_CTRL_CMD_GR_GET_ZCULL_INFO (40 B = 10 dwords, verified live on GB202):
            // widthAlignPixels, heightAlignPixels, pixelSquaresByAliquots, aliquotTotal,
            // zcullRegionByteMultiplier, zcullRegionHeaderSize, zcullSubregionHeaderSize,
            // subregionCount, subregionWidthAlignPixels, subregionHeightAlignPixels.
            if params.len() < 40 {
                return NvStatus::INVALID_ARGUMENT;
            }
            // The geometry was captured on GB202 and nowhere else, so only that
            // chip gets it. A started adapter of another chip sends
            // this control to its firmware and never reaches this table.
            if !specs.gb202_row {
                return NvStatus::NOT_SUPPORTED;
            }
            for (i, &v) in GB202_ZCULL_INFO.iter().enumerate() {
                wr32(params, i * 4, v);
            }
            NvStatus::OK
        }
        0x2080_1207 => {
            // NV2080_CTRL_CMD_GR_CTXSW_PM_MODE. The 621.47 export record
            // 140ee1ae0 gives 18h bytes. Host RM (1403e7d30) resolves the
            // channel and then forwards the control. No D3D client sends it
            // (621.47 Steel Nomad transcript). `0x0100_016d` is its only
            // miniport-side issuer (141912220). Answered locally.
            if params.len() < 24 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_1208 => {
            // NV2080_CTRL_CMD_GR_CTXSW_ZCULL_BIND (18h, export record 140ee1b00):
            // { hClient, hChannel, vMemPtr: u64, zcullMode }. The miniport
            // issues the bind for its own channels (`HwExec::bind_gr_zcull`,
            // 621.47 14198d0e0). A client-issued bind is answered locally and
            // does not reach the firmware. The 621.47 D3D UMD sends none.
            if params.len() < 24 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_9001 => {
            // NV2080_CTRL_CMD_CLK_GET_DOMAINS (8 B, REA 1030 14194ec85):
            // Supported RM-domain mask returned at +0 (GPCCLK | MCLK | NVDCLK).
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0x0010_1010);
            wr32(params, 4, 0);
            NvStatus::OK
        }
        0x2080_9004 => {
            // NV2080_CTRL_CMD_CLK_GET_INFO_V2 (0x608 B, REA 1030 14194f1a8..14194f255):
            // Count at +4, records at +8, stride 0x30, RM selector at +4, current kHz at +8.
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let count = rd32(params, 4).min(32) as usize;
            let (gr_khz, mem_khz, vid_khz) = rated_clocks_khz(identity);
            for i in 0..count {
                let base = 8 + i * 0x30;
                if base + 0x30 > params.len() {
                    break;
                }
                let rm_dom = rd32(params, base + 4);
                let freq = match rm_dom {
                    0x0000_0001 | 0x0000_1000 => gr_khz,
                    0x0000_0010 => mem_khz,
                    0x0010_0000 => vid_khz,
                    _ => 0,
                };
                wr32(params, base + 8, freq);
            }
            NvStatus::OK
        }
        0x2080_9009 => {
            // NV2080_CTRL_CMD_CLK_GET_PUBLIC_DOMAINS (8 B, verified live on GB202: [0x0, 0xd])
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0);
            wr32(params, 4, 0x0d); // graphics (1) | memory (4) | video (8)
            NvStatus::OK
        }
        0x2080_9064 => {
            // NV2080_CTRL_CMD_CLK_GET_PUBLIC_DOMAINS_INFO (0x208 B, REA 1030 14194e928..14194ec85):
            // Count at +4, records at +8, stride 0x10:
            //   +0 public selector (1/4/8), +4 mapped RM selector, +8 flags, +c scaling factor.
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let count = rd32(params, 4).min(32) as usize;
            for i in 0..count {
                let base = 8 + i * 0x10;
                if base + 0x10 > params.len() {
                    break;
                }
                let pub_dom = rd32(params, base);
                let (rm_dom, factor) = match pub_dom {
                    0x01 => (0x0000_1000u32, 100u32),
                    0x04 => (0x0000_0010u32, 100u32),
                    0x08 => (0x0010_0000u32, 100u32),
                    _ => (0, 0),
                };
                wr32(params, base + 4, rm_dom);
                wr32(params, base + 8, 0);
                wr32(params, base + 12, factor);
            }
            NvStatus::OK
        }
        0x2080_e0af | 0x2080_a0a4 => {
            // NV2080_CTRL_CMD_PERF_LIMITS_SET_STATUS (0x2080_e0af, nvidia-smi -lgc) &
            // NV2080_CTRL_CMD_PERF_BOOST (0x2080_a0a4): accept on pre-GSP, forwarded to GSP-RM on Turing+.
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x00fe_0101 => {
            // NV00FE_CTRL_CMD_SUBMIT_OPERATIONS (NV_MEMORY_MAPPER, Linux PR #838 / Vulkan sparse bind):
            // Enforce admission cap (<= 256 ops per batch) and return NV_OK.
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let op_count = rd32(params, 0);
            if op_count > 256 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 4, op_count); // operationsProcessedCount
            NvStatus::OK
        }
        0x00fe_0102 => {
            // NV00FE_CTRL_CMD_RESIZE_QUEUE (NV_MEMORY_MAPPER, Linux PR #838): cap queue size <= 4096.
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let new_size = rd32(params, 0);
            if new_size == 0 || new_size > 4096 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x0000_0293 => {
            // NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS_MATRIX (Datacenter/Tesla 582.99 / 621.14):
            // Report full unlocked P2P read/write/atomics (0x7) across all queried GPU pairs.
            if params.len() < 16 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let a_cnt = rd32(params, 0).min(8) as usize;
            let b_cnt = rd32(params, 4).min(8) as usize;
            for i in 0..a_cnt {
                for j in 0..b_cnt {
                    let off = 0x48 + (i * 8 + j) * 4;
                    if off + 4 <= params.len() {
                        wr32(params, off, 0x0000_0007); // READ | WRITE | ATOMICS unlocked
                    }
                }
            }
            NvStatus::OK
        }
        0x0000_027c | 0x0080_028a => {
            // NV0000_CTRL_CMD_GPU_SET_PERSISTENT_MODE & TCC/compute mode query (582.99 / 621.14).
            NvStatus::OK
        }
        0x2080_2080 => {
            // NV2080_CTRL_CMD_PERF_GET_VIRTUAL_PSTATE_INFO (Linux nvdriver PR #797):
            // For virtual P-state 0x400 (TURBO_BOOST), return GB202/arch boost frequency in kHz.
            if params.len() < 16 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let vpstate_id = rd32(params, 0);
            let boost_khz = rated_clocks_khz(identity).0;
            let freq = if vpstate_id == 0x400 || vpstate_id == 0x100 {
                boost_khz
            } else {
                boost_khz / 2
            };
            wr32(params, 4, 0); // pstate index P0
            wr32(params, 8, freq);
            wr32(params, 12, freq);
            NvStatus::OK
        }
        0x2080_2081 | 0x2080_2082 => {
            // NV2080_CTRL_CMD_PERF_GET/SET_PSTATES20_DATA
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_3003 | 0x2080_3004 | 0x2080_3006 => {
            // NVLink error info / counters / inband data (582.99 / 621.14 Datacenter)
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_3402 => {
            // ECC detailed error counts & client-exposed counters (582.99 / 621.14 Datacenter)
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_3701..=0x2080_3703 => {
            // MIG / GPU Instance partition query & capacity (582.99 / 621.14 Datacenter)
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_e61e => {
            // Never claim success on the local host fallback when neither GSP-RM nor a
            // hardware power governor enforces the requested limit (ports nvdriver#2665, #222).
            NvStatus::NOT_SUPPORTED
        }
        _ => NvStatus::NOT_SUPPORTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::chip_arch::BootId;
    use crate::gpu::gsp_rpc::GspAbiVersion;
    use crate::rmapi::identity::Registration;

    fn identity(
        arch_family: ArchFamily,
        boot42: u32,
        pci_device_id: u16,
        gsp_firmware: Option<&'static str>,
    ) -> ProbedIdentity {
        ProbedIdentity {
            boot0: 0,
            boot42,
            boot_id: BootId::decode(0, boot42),
            arch_family,
            gsp_abi: GspAbiVersion::R580,
            gsp_firmware,
            pci_device_id,
            pci_subsys_id: 0,
        }
    }

    #[test]
    fn captured_bandwidth_requires_a_known_5090_or_default_profile() {
        let gb202 = identity(ArchFamily::Blackwell2, 0x1b2 << 20, 0, None);
        let mut rtx5090 = gb202;
        rtx5090.pci_device_id = 0x2b85;
        let mut rtx5090d = gb202;
        rtx5090d.pci_device_id = 0x2b87;
        let captured = 1_792_000_000_000;
        assert_eq!(qai_captured_memory_bandwidth(Some(gb202), 0), 0);
        assert_eq!(qai_captured_memory_bandwidth(Some(rtx5090d), 0), 0);
        assert_eq!(qai_captured_memory_bandwidth(Some(rtx5090), 0), captured);
        assert_eq!(qai_captured_memory_bandwidth(Some(gb202), 0x2b85), captured);
        assert_eq!(qai_captured_memory_bandwidth(Some(rtx5090), 0x2b87), 0);
        assert_eq!(qai_captured_memory_bandwidth(None, 0), captured);
    }

    #[test]
    fn power_limit_set_fallback_is_not_supported_without_power_governor() {
        let mut params = [0u8; 12];
        let cases = [
            None,
            Some(identity(ArchFamily::Maxwell2, 0x124 << 20, 0x17c8, None)),
            Some(identity(ArchFamily::Pascal, 0x132 << 20, 0x1b06, None)),
            Some(identity(ArchFamily::Volta, 0x140 << 20, 0x1db1, None)),
            Some(identity(
                ArchFamily::Turing,
                0x162 << 20,
                0x1e30,
                Some("gsp_tu10x.bin"),
            )),
        ];
        for id in cases {
            assert_eq!(
                dispatch_registered(id, &Registration::EMPTY, None, 0x2080_e61e, &mut params),
                NvStatus::NOT_SUPPORTED
            );
        }
    }

    #[test]
    fn quadro_rtx_6000_tu102gl_uses_260w_fallback_power_limit() {
        let tu102gl = identity(
            ArchFamily::Turing,
            0x162 << 20,
            0x1e30,
            Some("gsp_tu10x.bin"),
        );
        let rtx2080ti = identity(
            ArchFamily::Turing,
            0x162 << 20,
            0x1e04,
            Some("gsp_tu10x.bin"),
        );
        let mut p = [0u8; 12];
        assert_eq!(
            dispatch_registered(
                Some(tu102gl),
                &Registration::EMPTY,
                None,
                cmd::NV2080_CTRL_CMD_PMGR_PWR_POLICY_LIMIT_GET,
                &mut p
            ),
            NvStatus::OK
        );
        assert_eq!(rd32(&p, 0x04), 260_000);
        assert_eq!(rd32(&p, 0x08), 260_000);

        let mut p2 = [0u8; 12];
        assert_eq!(
            dispatch_registered(
                Some(rtx2080ti),
                &Registration::EMPTY,
                None,
                cmd::NV2080_CTRL_CMD_PMGR_PWR_POLICY_LIMIT_GET,
                &mut p2
            ),
            NvStatus::OK
        );
        assert_eq!(rd32(&p2, 0x04), 300_000);
        assert_eq!(rd32(&p2, 0x08), 300_000);
    }

    #[test]
    fn dev_classlist_maps_turing_and_other_families_per_chip_profile() {
        let query = |id: Option<ProbedIdentity>, out: &mut [u32; 200]| -> usize {
            let mut buf = [0u8; 4 + 200 * 4];
            assert_eq!(
                dispatch_registered(
                    id,
                    &Registration::EMPTY,
                    None,
                    cmd::NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2,
                    &mut buf,
                ),
                NvStatus::OK
            );
            let count = rd32(&buf, 0) as usize;
            for (i, slot) in out[..count].iter_mut().enumerate() {
                *slot = rd32(&buf, 4 + i * 4);
            }
            count
        };

        let mut scratch = [0u32; 200];
        // TU102/TU104/TU106/TU116: Turing doorbell 0xc461 + media 0xc4b0/0xc4b7, no Blackwell IDs.
        for (chip_id, dev) in [
            (0x162, 0x1e04),
            (0x164, 0x1e84),
            (0x166, 0x1f08),
            (0x168, 0x2182),
        ] {
            let id = identity(
                ArchFamily::Turing,
                chip_id << 20,
                dev,
                Some("gsp_tu10x.bin"),
            );
            let n = query(Some(id), &mut scratch);
            let list = &scratch[..n];
            for expected in [0xc46f, 0xc597, 0xc5b5, 0xc5c0, 0xc461, 0xc4b0, 0xc4b7] {
                assert!(
                    list.contains(&expected),
                    "chip {chip_id:#x} missing {expected:#x}"
                );
            }
            for stale in [
                0xca6f, 0xce97, 0xcec0, 0xd1b0, 0xd1b7, 0xc361, 0xc3b0, 0xc3b7,
            ] {
                assert!(
                    !list.contains(&stale),
                    "chip {chip_id:#x} leaked {stale:#x}"
                );
            }
        }

        // TU117 uses 0xb4b7 NVENC instead of 0xc4b7 (#256, #274).
        let tu117 = identity(
            ArchFamily::Turing,
            0x167 << 20,
            0x1f91,
            Some("gsp_tu10x.bin"),
        );
        let n = query(Some(tu117), &mut scratch);
        let list_tu117 = &scratch[..n];
        assert!(list_tu117.contains(&0xc461));
        assert!(list_tu117.contains(&0xc4b0));
        assert!(list_tu117.contains(&0xb4b7));
        assert!(!list_tu117.contains(&0xc4b7));

        // GA100 and GH100 have no NVENC class; GA102 and AD102 map their own media classes.
        let ga100 = identity(
            ArchFamily::Ampere,
            0x170 << 20,
            0x20b0,
            Some("gsp_ga10x.bin"),
        );
        let n = query(Some(ga100), &mut scratch);
        let list_ga100 = &scratch[..n];
        assert!(list_ga100.contains(&0xc6b0));
        assert!(list_ga100.contains(&0xc461));
        assert!(!list_ga100.contains(&0xc7b7));

        let ga102 = identity(
            ArchFamily::Ampere,
            0x172 << 20,
            0x2204,
            Some("gsp_ga10x.bin"),
        );
        let n = query(Some(ga102), &mut scratch);
        let list_ga102 = &scratch[..n];
        assert!(list_ga102.contains(&0xc7b0));
        assert!(list_ga102.contains(&0xc7b7));

        let gh100 = identity(
            ArchFamily::Hopper,
            0x180 << 20,
            0x2330,
            Some("gsp_ga10x.bin"),
        );
        let n = query(Some(gh100), &mut scratch);
        let list_gh100 = &scratch[..n];
        assert!(list_gh100.contains(&0xc661));
        assert!(list_gh100.contains(&0xcdb0));
        assert!(!list_gh100.contains(&0xc9b7));

        // GM107 uses NVA0B0 / NVC0B7 and exposes no Volta+ usermode doorbell.
        let gm107 = identity(ArchFamily::Maxwell1, 0x117 << 20, 0x1380, None);
        let n = query(Some(gm107), &mut scratch);
        let list_gm107 = &scratch[..n];
        assert!(list_gm107.contains(&0xa0b0));
        assert!(list_gm107.contains(&0xc0b7));
        assert!(!list_gm107.contains(&0xc361));
        assert!(!list_gm107.contains(&0xc461));

        // Non-GB202 Blackwell2 chips split media classes at implementation < 0xb.
        let gb206 = identity(
            ArchFamily::Blackwell2,
            0x1b6 << 20,
            0x2f04,
            Some("gsp_ga10x.bin"),
        );
        let n = query(Some(gb206), &mut scratch);
        let list_gb206 = &scratch[..n];
        for expected in [
            0xca6f, 0xce97, 0xcab5, 0xcec0, 0xc761, 0xcfb0, 0xcfb7, 0xcfd1, 0xcffa,
        ] {
            assert!(
                list_gb206.contains(&expected),
                "GB206 missing {expected:#x}"
            );
        }
        assert!(!list_gb206.contains(&0xd1b0));
        assert!(!list_gb206.contains(&0xd1b7));

        let gb20b = identity(
            ArchFamily::Blackwell2,
            0x1bb << 20,
            0x2f80,
            Some("gsp_ga10x.bin"),
        );
        let n = query(Some(gb20b), &mut scratch);
        let list_gb20b = &scratch[..n];
        for expected in [
            0xca6f, 0xce97, 0xcab5, 0xcec0, 0xc761, 0xd1b0, 0xd1b7, 0xced0, 0xd1fa,
        ] {
            assert!(
                list_gb20b.contains(&expected),
                "GB20B missing {expected:#x}"
            );
        }
        assert!(!list_gb20b.contains(&0xcfb0));
        assert!(!list_gb20b.contains(&0xcfb7));

        // GB202 on R620 stays on the captured classes::GB202 list unchanged.
        let mut gb202 = identity(
            ArchFamily::Blackwell2,
            0x1b2 << 20,
            0x2b85,
            Some("gsp_ga10x.bin"),
        );
        gb202.gsp_abi = GspAbiVersion::R620;
        let n = query(Some(gb202), &mut scratch);
        assert_eq!(&scratch[..n], super::super::classes::GB202);

        // Every class advertised by 0x0080_0292 across all families must be registered in
        // allocation::lookup and allocatable under its expected RM parent (never INVALID_CLASS).
        for (fam, chip_id, dev) in [
            (ArchFamily::Maxwell1, 0x117, 0x1380),
            (ArchFamily::Maxwell1, 0x118, 0x1341),
            (ArchFamily::Maxwell2, 0x124, 0x13c0),
            (ArchFamily::Pascal, 0x130, 0x15f8),
            (ArchFamily::Pascal, 0x132, 0x1b06),
            (ArchFamily::Volta, 0x140, 0x1d81),
            (ArchFamily::Turing, 0x162, 0x1e04),
            (ArchFamily::Turing, 0x167, 0x1f91),
            (ArchFamily::Ampere, 0x170, 0x20b0),
            (ArchFamily::Ampere, 0x172, 0x2204),
            (ArchFamily::Ada, 0x192, 0x2684),
            (ArchFamily::Hopper, 0x180, 0x2330),
            (ArchFamily::Blackwell1, 0x1a0, 0x2900),
            (ArchFamily::Blackwell2, 0x1b6, 0x2f04),
            (ArchFamily::Blackwell2, 0x1bb, 0x2f80),
            (ArchFamily::Rubin, 0x1c0, 0x3000),
        ] {
            let id = identity(fam, chip_id << 20, dev, None);
            let n = query(Some(id), &mut scratch);
            assert!(n >= 11, "chip {chip_id:#x} returned too few classes: {n}");
            let mut srv = super::super::RmServer::new();
            let c = srv.alloc_root(0).unwrap();
            let h_dev = srv.alloc_object(c, c, 0x100, 0x0080).unwrap();
            let h_sub = srv.alloc_object(c, h_dev, 0x101, 0x2080).unwrap();
            let channel_class = scratch[6];
            let h_chan = srv.alloc_object(c, h_dev, 0x102, channel_class).unwrap();
            for (idx, &cls) in scratch[..n].iter().enumerate() {
                assert!(
                    super::super::allocation::lookup(cls).is_some(),
                    "chip {chip_id:#x} advertised unregistered class {cls:#x}"
                );
                if matches!(cls, 0x0080 | 0x2080) || idx == 6 {
                    continue;
                }
                let parent = match cls {
                    0x503b => c,
                    0x90f1 => h_dev,
                    0xa0bc | 0xb2cc | 0xc361 | 0xc461 | 0xc661 | 0xc761 => h_sub,
                    _ => h_chan,
                };
                let handle = 0x200 + idx as u32;
                assert_eq!(
                    srv.alloc_object(c, parent, handle, cls),
                    Ok(handle),
                    "chip {chip_id:#x} failed to allocate advertised class {cls:#x}"
                );
            }
        }
    }

    #[test]
    fn normalize_ce_engine_type_covers_copy_and_comp_decomp_ranges() {
        assert_eq!(normalize_ce_engine_type(0x09), Some(0x09));
        assert_eq!(normalize_ce_engine_type(0x12), Some(0x12));
        assert_eq!(normalize_ce_engine_type(0x34), Some(0x34));
        assert_eq!(normalize_ce_engine_type(0x3d), Some(0x3d));
        assert_eq!(normalize_ce_engine_type(0x40), Some(0x09));
        assert_eq!(normalize_ce_engine_type(0x49), Some(0x12));
        assert_eq!(normalize_ce_engine_type(0x4a), Some(0x34));
        assert_eq!(normalize_ce_engine_type(0x53), Some(0x3d));
        assert_eq!(normalize_ce_engine_type(0x00), None);
        assert_eq!(normalize_ce_engine_type(0x01), None);
        assert_eq!(normalize_ce_engine_type(0x13), None);
        assert_eq!(normalize_ce_engine_type(0x33), None);
        assert_eq!(normalize_ce_engine_type(0x3e), None);
        assert_eq!(normalize_ce_engine_type(0x54), None);
    }

    #[test]
    fn thermal_system_execute_v2_reports_gpu_internal_controller_and_indices() {
        let mut p = [0u8; 1432];
        wr32(&mut p, 0, 1);
        wr32(&mut p, 8, 0x2c);
        // Query sequence matching stock _nv059402rm / _nv058657rm for nvmlDeviceGetThermalSettings.
        let ops: [(u32, u32); 10] = [
            (0x100, 0),  // target count -> 1
            (0x300, 0),  // provider count -> 1
            (0x500, 0),  // sensor count -> 1
            (0x510, 0),  // sensor 0 provider index -> 0
            (0x520, 0),  // sensor 0 target index -> 0
            (0x301, 0),  // provider 0 type -> 1 (PROVIDER_TYPE_GPU_INTERNAL)
            (0x101, 0),  // target 0 type -> 1 (TARGET_GPU)
            (0x540, 0),  // sensor 0 range -> 0..127
            (0x1500, 0), // sensor 0 temp -> 42
            (0x301, 1),  // no provider 1 -> NV_ERR_GENERIC (never temperature)
        ];
        wr32(&mut p, 20, ops.len() as u32);
        for (i, &(op, arg)) in ops.iter().enumerate() {
            let base = 24 + 44 * i;
            wr32(&mut p, base + 8, op);
            wr32(&mut p, base + 12, arg);
            wr32(&mut p, base + 16, 0xdead_beef);
        }
        assert_eq!(thermal_system_execute_v2(42, &mut p), NvStatus::OK);
        assert_eq!(rd32(&p, 16), 2); // 0x100 and 0x300 answered in pass 2
        assert_eq!(rd32(&p, 24 + 12), 1); // 0x100 count
        assert_eq!(rd32(&p, 24 + 44 + 12), 1); // 0x300 count
        assert_eq!(rd32(&p, 24 + 44 * 2 + 12), 1); // 0x500 count
        assert_eq!(rd32(&p, 24 + 44 * 3 + 16), 0); // 0x510(0) provider idx = 0
        assert_eq!(rd32(&p, 24 + 44 * 4 + 16), 0); // 0x520(0) target idx = 0
        assert_eq!(rd32(&p, 24 + 44 * 5 + 16), 1); // 0x301(0) GPU_INTERNAL = 1
        assert_eq!(rd32(&p, 24 + 44 * 6 + 16), 1); // 0x101(0) TARGET_GPU = 1
        assert_eq!(rd32(&p, 24 + 44 * 7 + 16), 0); // 0x540(0) min = 0
        assert_eq!(rd32(&p, 24 + 44 * 7 + 20), 127); // 0x540(0) max = 127
        assert_eq!(rd32(&p, 24 + 44 * 8 + 16), 42); // 0x1500(0) temp = 42
        assert_eq!(rd32(&p, 24 + 44 * 9), 0xffff); // 0x301(1) NV_ERR_GENERIC
        assert_eq!(rd32(&p, 24 + 44 * 9 + 4), 1);
        assert_eq!(rd32(&p, 24 + 44 * 9 + 16), 0xdead_beef);

        // Without a live temperature (0), provider/target type stay 1 while 0x1500 returns NOT_SUPPORTED.
        let mut p0 = [0u8; 1432];
        wr32(&mut p0, 0, 1);
        wr32(&mut p0, 8, 0x2c);
        wr32(&mut p0, 20, 3);
        wr32(&mut p0, 24 + 8, 0x301);
        wr32(&mut p0, 24 + 44 + 8, 0x101);
        wr32(&mut p0, 24 + 88 + 8, 0x1500);
        assert_eq!(
            dispatch_rm_control(
                None,
                cmd::NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2,
                &mut p0
            ),
            NvStatus::OK
        );
        assert_eq!(rd32(&p0, 16), 0);
        assert_eq!(rd32(&p0, 24 + 16), 1);
        assert_eq!(rd32(&p0, 24 + 44 + 16), 1);
        assert_eq!(rd32(&p0, 24 + 88 + 4), 1);
        assert_eq!(rd32(&p0, 24 + 88), NvStatus::NOT_SUPPORTED.0);

        // Struct-size, count, and header validation.
        assert_eq!(
            thermal_system_execute_v2(42, &mut [0u8; 1431]),
            NvStatus(0x3a)
        );
        let mut bad_count = [0u8; 1432];
        wr32(&mut bad_count, 0, 1);
        wr32(&mut bad_count, 8, 0x2c);
        wr32(&mut bad_count, 20, 33);
        assert_eq!(
            thermal_system_execute_v2(42, &mut bad_count),
            NvStatus::INVALID_ARGUMENT
        );
        let mut bad_hdr = [0u8; 1432];
        wr32(&mut bad_hdr, 0, 2);
        wr32(&mut bad_hdr, 8, 0x2c);
        assert_eq!(
            thermal_system_execute_v2(42, &mut bad_hdr),
            NvStatus::NOT_SUPPORTED
        );
    }

    #[test]
    fn thermal_system_execute_v2_stops_at_an_error_like_stock() {
        const ERROR: u32 = 0xffff;
        let run2 = |flags: u32, initial_count: u32, ops: [(u32, u32); 2]| {
            let mut p = [0u8; 1432];
            for (at, value) in [
                (0, 1),
                (8, 0x2c),
                (12, flags),
                (16, initial_count),
                (20, ops.len() as u32),
            ] {
                wr32(&mut p, at, value);
            }
            for (i, &(op, arg)) in ops.iter().enumerate() {
                for (at, value) in [(0, 0xdead), (4, 1), (8, op), (12, arg)] {
                    wr32(&mut p, 24 + 44 * i + at, value);
                }
            }
            assert_eq!(thermal_system_execute_v2(42, &mut p), NvStatus::OK);
            let row = |i: usize| (rd32(&p, 24 + 44 * i), rd32(&p, 24 + 44 * i + 4));
            ([row(0), row(1)], rd32(&p, 16))
        };

        // `(0xdead, 0)` means the instruction was cleared and left unexecuted.
        for (flags, ops, rows, count) in [
            (0, [(0x301, 1), (0x300, 0)], [(ERROR, 1), (0xdead, 0)], 0),
            (1, [(0x301, 1), (0x300, 0)], [(ERROR, 1), (0, 1)], 1),
            (0, [(0x300, 0), (0x301, 1)], [(0, 1), (ERROR, 1)], 1),
            (0, [(0x301, 1), (0x301, 0)], [(ERROR, 1), (0, 1)], 0), // 2nd answered in pass 1
            (0, [(0x301, 0), (0x1500, 0)], [(0, 1), (0, 1)], 7),    // both pass 1: count adds to 5
            (
                0,
                [(0x7777, 0), (0x100, 0)],
                [(NvStatus::INVALID_ARGUMENT.0, 1), (0xdead, 0)],
                0,
            ),
            (
                1,
                [(0x7777, 0), (0x100, 0)],
                [(NvStatus::INVALID_ARGUMENT.0, 1), (0, 1)],
                1,
            ),
        ] {
            assert_eq!(run2(flags, 5, ops), (rows, count), "{flags} {ops:x?}");
        }

        // Wrapping pass-1 accumulation (u32::MAX + 1 == 0) and flag bit 1 alone does not ignore errors.
        let mut p3 = [0u8; 1432];
        wr32(&mut p3, 0, 1);
        wr32(&mut p3, 8, 0x2c);
        wr32(&mut p3, 12, 2);
        wr32(&mut p3, 16, 5);
        wr32(&mut p3, 20, 3);
        for (i, &(op, arg)) in [(0x301, 1), (0x540, 0), (0x100, 0)].iter().enumerate() {
            wr32(&mut p3, 24 + 44 * i, 0xdead);
            wr32(&mut p3, 24 + 44 * i + 4, 1);
            wr32(&mut p3, 24 + 44 * i + 8, op);
            wr32(&mut p3, 24 + 44 * i + 12, arg);
        }
        assert_eq!(thermal_system_execute_v2(42, &mut p3), NvStatus::OK);
        assert_eq!(rd32(&p3, 16), 0);
        assert_eq!((rd32(&p3, 24), rd32(&p3, 28)), (ERROR, 1));
        assert_eq!((rd32(&p3, 24 + 44), rd32(&p3, 24 + 48)), (0, 1));
        assert_eq!((rd32(&p3, 24 + 88), rd32(&p3, 24 + 92)), (0xdead, 0));

        // Every indexed opcode with out-of-range arg 1 returns NV_ERR_GENERIC.
        for op in [0x101u32, 0x301, 0x510, 0x520, 0x540, 0x1500] {
            let mut p1 = [0u8; 1432];
            wr32(&mut p1, 0, 1);
            wr32(&mut p1, 8, 0x2c);
            wr32(&mut p1, 16, 5);
            wr32(&mut p1, 20, 1);
            wr32(&mut p1, 24 + 8, op);
            wr32(&mut p1, 24 + 12, 1);
            assert_eq!(thermal_system_execute_v2(42, &mut p1), NvStatus::OK);
            assert_eq!((rd32(&p1, 24), rd32(&p1, 28)), (ERROR, 1), "{op:#x}");
            assert_eq!(rd32(&p1, 16), 0);
        }
    }

    #[test]
    fn svm_size_returns_zero_for_attached_gpu_and_validates_id_and_size() {
        let mut reg = super::super::identity::Registration::probe(0x0000_0001_0000_0100, 0);
        // Unattached GPU returns INVALID_ARGUMENT and leaves params untouched.
        let mut buf = [0xa5u8; 8];
        wr32(&mut buf, 0, reg.id);
        assert_eq!(
            dispatch_registered(
                None,
                &reg,
                None,
                cmd::NV0000_CTRL_CMD_GPU_GET_SVM_SIZE,
                &mut buf
            ),
            NvStatus::INVALID_ARGUMENT
        );
        assert_eq!(rd32(&buf, 4), 0xa5a5_a5a5);

        // Attached GPU: matching ID writes svmSize = 0 and preserves gpuId; wrong IDs fail cleanly.
        reg.attach(0);
        for (gpu_id, want_st, want_size) in [
            (reg.id, NvStatus::OK, 0u32),
            (0, NvStatus::INVALID_ARGUMENT, 0xa5a5_a5a5),
            (
                reg.id.wrapping_add(1),
                NvStatus::INVALID_ARGUMENT,
                0xa5a5_a5a5,
            ),
            (u32::MAX, NvStatus::INVALID_ARGUMENT, 0xa5a5_a5a5),
        ] {
            let mut p = [0xa5u8; 8];
            wr32(&mut p, 0, gpu_id);
            assert_eq!(
                dispatch_registered(
                    None,
                    &reg,
                    None,
                    cmd::NV0000_CTRL_CMD_GPU_GET_SVM_SIZE,
                    &mut p
                ),
                want_st
            );
            assert_eq!(rd32(&p, 0), gpu_id);
            assert_eq!(rd32(&p, 4), want_size);
        }

        // Wrong parameter struct size returns NV_ERR_INVALID_PARAM_STRUCT (0x3a) untouched.
        for bad_len in [0usize, 4, 7, 9, 12] {
            let mut p = [0x5au8; 12];
            assert_eq!(
                dispatch_registered(
                    None,
                    &reg,
                    None,
                    cmd::NV0000_CTRL_CMD_GPU_GET_SVM_SIZE,
                    &mut p[..bad_len]
                ),
                NvStatus(0x3a)
            );
            assert!(p[..bad_len].iter().all(|&b| b == 0x5a));
        }
    }

    #[test]
    fn gr_get_info_v2_inline_supports_r580_and_r620_layouts() {
        let reg = super::super::identity::Registration::probe(0x0000_0001_0000_0100, 0);
        for cmd_id in [
            cmd::NV0080_CTRL_CMD_GR_GET_INFO_V2,
            cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2_INLINE,
        ] {
            // Wrong struct size -> 0x3a (INVALID_PARAM_STRUCT).
            for bad_len in [0usize, 12, 484, 492, 524, 532] {
                let mut p = [0x5au8; 532];
                assert_eq!(
                    dispatch_registered(None, &reg, None, cmd_id, &mut p[..bad_len]),
                    NvStatus(0x3a)
                );
                assert!(p[..bad_len].iter().all(|&b| b == 0x5a));
            }
            // Both R580 (488 B, max 0x3a) and R620 (528 B, max 0x3f) answer identically for common indices.
            for (size, max_entries) in [(488usize, 0x3ausize), (528usize, 0x3fusize)] {
                let mut p = [0u8; 528];
                wr32(&mut p, 0, 3);
                wr32(&mut p, 4, 0x07); // GPC count
                wr32(&mut p, 12, 0x08); // SM count
                wr32(&mut p, 20, 0x09); // TPC count
                assert_eq!(
                    dispatch_registered(None, &reg, None, cmd_id, &mut p[..size]),
                    NvStatus::OK
                );
                assert_eq!(rd32(&p, 8), 11);
                assert_eq!(rd32(&p, 16), 170);
                assert_eq!(rd32(&p, 24), 85);

                // Count 0 or count > max_entries -> INVALID_ARGUMENT.
                wr32(&mut p, 0, 0);
                assert_eq!(
                    dispatch_registered(None, &reg, None, cmd_id, &mut p[..size]),
                    NvStatus::INVALID_ARGUMENT
                );
                wr32(&mut p, 0, (max_entries + 1) as u32);
                assert_eq!(
                    dispatch_registered(None, &reg, None, cmd_id, &mut p[..size]),
                    NvStatus::INVALID_ARGUMENT
                );

                // Out-of-range entry index fails BEFORE writing earlier valid entries.
                let mut bad = [0xa5u8; 528];
                wr32(&mut bad, 0, 2);
                wr32(&mut bad, 4, 0x08);
                wr32(&mut bad, 12, max_entries as u32);
                assert_eq!(
                    dispatch_registered(None, &reg, None, cmd_id, &mut bad[..size]),
                    NvStatus::INVALID_ARGUMENT
                );
                assert_eq!(rd32(&bad, 8), 0xa5a5_a5a5);
            }
        }
    }

    #[test]
    fn kepler_classlist_uses_per_chip_primary_classes() {
        for (arch, imp, expected_channel, expected_gfx, expected_compute) in [
            (0x0e, 7, 0xa06f, 0xa097, 0xa0c0), // GK107 (Gen A)
            (0x0f, 0, 0xa16f, 0xa197, 0xa1c0), // GK110 (Gen B)
            (0x10, 8, 0xa06f, 0xa197, 0xa1c0), // GK208 (Gen B gfx/compute + Gen A channel)
        ] {
            let mut classes = [0u32; 16];
            let n = fill_chip_classlist(ArchFamily::Kepler, arch, imp, &mut classes);
            let slice = &classes[..n];
            assert!(
                slice.contains(&expected_channel),
                "arch={arch:#x} imp={imp}"
            );
            assert!(slice.contains(&expected_gfx), "arch={arch:#x} imp={imp}");
            assert!(
                slice.contains(&expected_compute),
                "arch={arch:#x} imp={imp}"
            );
            assert!(slice.contains(&0xa0b5), "arch={arch:#x} imp={imp}");
        }
    }
}
