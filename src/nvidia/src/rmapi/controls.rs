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
    pub const NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID: u32 = 0x0000_0275;
    pub const NV0000_CTRL_CMD_GSYNC_GET_ATTACHED_IDS: u32 = 0x0000_0301;
    pub const NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2: u32 = 0x0000_0205;
    pub const NV0000_CTRL_CMD_GPU_GET_PROBED_IDS: u32 = 0x0000_0214;
    pub const NV0000_CTRL_CMD_GPU_ATTACH_IDS: u32 = 0x0000_0215;
    pub const NV0000_CTRL_CMD_GPU_DETACH_IDS: u32 = 0x0000_0216;
    pub const NV0000_CTRL_CMD_GPU_GET_INIT_STATUS: u32 = 0x0000_021b;
    pub const NV0000_CTRL_CMD_GPU_GET_DRAIN_AND_RESET: u32 = 0x0000_0279;
    pub const NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID: u32 = 0x0000_0289;
    pub const NV0000_CTRL_CMD_GPU_WAIT_ATTACH_ID: u32 = 0x0000_0290;

    // NV0080_CTRL_*
    pub const NV0080_CTRL_CMD_GPU_GET_NUM_SUBDEVICES: u32 = 0x0080_0280;
    pub const NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE: u32 = 0x0080_0289;
    pub const NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2: u32 = 0x0080_0292;
    pub const NV0080_CTRL_CMD_FB_GET_CAPS_V2: u32 = 0x0080_1307;
    pub const NV0080_CTRL_CMD_FIFO_GET_CAPS_V2: u32 = 0x0080_170d;
    pub const NV0080_CTRL_CMD_DMA_GET_CAPS: u32 = 0x0080_1806;

    // NV2080_CTRL_GPU_*
    pub const NV2080_CTRL_CMD_GPU_GET_NAME_STRING: u32 = 0x2080_0110;
    pub const NV2080_CTRL_CMD_GPU_GET_SHORT_NAME_STRING: u32 = 0x2080_0111;
    pub const NV2080_CTRL_CMD_GPU_GET_SIMULATION_INFO: u32 = 0x2080_0119;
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

    // NV2080_CTRL_GSP_*
    pub const NV2080_CTRL_CMD_GSP_GET_FEATURES: u32 = 0x2080_3601;

    // VASpace & NVENC session controls
    pub const NV90F1_CTRL_CMD_VASPACE_GET_GMMU_FORMAT: u32 = 0x90f1_0101;
    pub const NVA0BC_CTRL_CMD_NVENC_SW_SESSION_UPDATE_INFO: u32 = 0xa0bc_0101;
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
pub(crate) struct ChipSpecs {
    pub(crate) name: &'static [u8],
    pub(crate) short_name: &'static [u8],
    pub(crate) pci_device_id: u16,
    pub(crate) vram_mb: u32,
    pub(crate) bus_width_bits: u32,
    pub(crate) sm_count: u32,
    pub(crate) max_threads_per_sm: u32,
    pub(crate) cc_major: u32,
    pub(crate) cc_minor: u32,
    pub(crate) pcie_gen: u32,
    pub(crate) pcie_lanes: u32,
    pub(crate) uses_gsp: bool,
    pub(crate) gpc_count: u16,
    pub(crate) tpc_per_gpc: u16,
    pub(crate) sm_per_tpc: u16,
    pub(crate) fbp_count: u32,
    pub(crate) l2_cache_mb: u32,
    pub(crate) ram_type: u32,
}

/// Returns the NUL-terminated ASCII product name for `identity` (e.g. `b"NVIDIA GeForce RTX 2080 SUPER\0"`).
pub fn chip_name(identity: Option<ProbedIdentity>) -> &'static [u8] {
    chip_specs(identity).name
}

pub(crate) fn chip_specs(identity: Option<ProbedIdentity>) -> ChipSpecs {
    let family = identity.map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    match family {
        ArchFamily::Blackwell2 => ChipSpecs {
            name: b"NVIDIA GeForce RTX 5090\0",
            short_name: b"GB202-A\0",
            pci_device_id: 0x2b85,
            vram_mb: 32 * 1024,
            bus_width_bits: 512,
            sm_count: 170,
            max_threads_per_sm: 1536,
            cc_major: 12,
            cc_minor: 0,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 12,
            tpc_per_gpc: 8,
            sm_per_tpc: 2,
            fbp_count: 16,
            l2_cache_mb: 96,
            ram_type: 18, // GDDR7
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
            cc_minor: 0,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gpc_count: 6,
            tpc_per_gpc: 7,
            sm_per_tpc: 2,
            fbp_count: 8,
            l2_cache_mb: 6,
            ram_type: 14, // HBM2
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
            cc_minor: 0,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 8,
            tpc_per_gpc: 9,
            sm_per_tpc: 2,
            fbp_count: 10,
            l2_cache_mb: 50,
            ram_type: 19, // HBM3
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
            cc_minor: 0,
            pcie_gen: 5,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 8,
            tpc_per_gpc: 10,
            sm_per_tpc: 2,
            fbp_count: 16,
            l2_cache_mb: 96,
            ram_type: 19, // HBM3E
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
            cc_minor: 9,
            pcie_gen: 4,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 12,
            tpc_per_gpc: 6,
            sm_per_tpc: 2,
            fbp_count: 12,
            l2_cache_mb: 72,
            ram_type: 17, // GDDR6X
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
                cc_minor: 0,
                pcie_gen: 4,
                pcie_lanes: 16,
                uses_gsp: true,
                gpc_count: 8,
                tpc_per_gpc: 7,
                sm_per_tpc: 2,
                fbp_count: 10,
                l2_cache_mb: 40,
                ram_type: 14, // HBM2E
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
            cc_minor: 6,
            pcie_gen: 4,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 7,
            tpc_per_gpc: 6,
            sm_per_tpc: 2,
            fbp_count: 6,
            l2_cache_mb: 6,
            ram_type: 17, // GDDR6X
        },
        ArchFamily::Turing if identity.is_some_and(|id| id.boot_id.implementation == 4) => {
            // TU104 (GeForce RTX 2080 SUPER / Open-IOV Turing vGPU: cc 7.5, 48 SMs, 32 warps/SM)
            ChipSpecs {
                name: b"NVIDIA GeForce RTX 2080 SUPER\0",
                short_name: b"TU104\0",
                pci_device_id: 0x1e81,
                vram_mb: 8 * 1024,
                bus_width_bits: 256,
                sm_count: 48,
                max_threads_per_sm: 1024,
                cc_major: 7,
                cc_minor: 5,
                pcie_gen: 3,
                pcie_lanes: 16,
                uses_gsp: true,
                gpc_count: 6,
                tpc_per_gpc: 4,
                sm_per_tpc: 2,
                fbp_count: 4,
                l2_cache_mb: 4,
                ram_type: 16, // GDDR6
            }
        }
        ArchFamily::Turing => ChipSpecs {
            name: b"NVIDIA GeForce RTX 2080 Ti\0",
            short_name: b"TU102\0",
            pci_device_id: 0x1e04,
            vram_mb: 11 * 1024,
            bus_width_bits: 352,
            sm_count: 68,
            max_threads_per_sm: 1024,
            cc_major: 7,
            cc_minor: 5,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 6,
            tpc_per_gpc: 6,
            sm_per_tpc: 2,
            fbp_count: 6,
            l2_cache_mb: 6,
            ram_type: 16, // GDDR6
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
                cc_minor: 1,
                pcie_gen: 3,
                pcie_lanes: 16,
                uses_gsp: false,
                gpc_count: 4,
                tpc_per_gpc: 5,
                sm_per_tpc: 1,
                fbp_count: 4,
                l2_cache_mb: 2,
                ram_type: 8, // GDDR5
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
            cc_minor: 1,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gpc_count: 6,
            tpc_per_gpc: 5,
            sm_per_tpc: 1,
            fbp_count: 6,
            l2_cache_mb: 3,
            ram_type: 15, // GDDR5X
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
            cc_minor: 2,
            pcie_gen: 3,
            pcie_lanes: 16,
            uses_gsp: false,
            gpc_count: 6,
            tpc_per_gpc: 4,
            sm_per_tpc: 1,
            fbp_count: 6,
            l2_cache_mb: 3,
            ram_type: 8, // GDDR5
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
            cc_minor: 0,
            pcie_gen: 6,
            pcie_lanes: 16,
            uses_gsp: true,
            gpc_count: 14,
            tpc_per_gpc: 8,
            sm_per_tpc: 2,
            fbp_count: 16,
            l2_cache_mb: 128,
            ram_type: 19, // HBM4
        },
    }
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
        params.fill(0);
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
fn handle_gpu_attached_ids(gpu_id: u32, params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // Live-verified [O] on RTX 5090 621.01:
    // - GPU_GET_ATTACHED_IDS (128B = 32 dwords): gpuIds[0] = gpu_id, [1..32] = 0xFFFFFFFF
    // - GPU_GET_PROBED_IDS (384B = 96 dwords): gpuIds[0] = gpu_id, [1..32] & excludedGpuIds[32..64] = 0xFFFFFFFF
    let slots = (params.len() / 4).min(64);
    wr32(params, 0, gpu_id); // GPU 0 ID
    for i in 1..slots {
        wr32(params, i * 4, u32::MAX);
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_gpu_id_info(default_gpu_id: u32, params: &mut [u8], v2: bool) -> NvStatus {
    if params.len() < 32 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let gpu_id = rd32(params, 0);
    let eff_id = if gpu_id == 0 { default_gpu_id } else { gpu_id };
    if v2 {
        // Live-verified [O] 32-byte NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS (621.01):
        // +0x00 gpuId, +0x04 gpuFlags=1, +0x08 devInst=0, +0x0c subDevInst=0,
        // +0x10 sliStatus=1, +0x14 boardId, +0x18 gpuInst=0, +0x1c numaId=-1
        params.fill(0);
        wr32(params, 0x00, eff_id);
        wr32(params, 0x04, 1);
        wr32(params, 0x10, 1);
        wr32(params, 0x14, eff_id);
        wr32(params, 0x1c, u32::MAX);
    } else if params.len() >= 40 {
        // 40-byte NV0000_CTRL_GPU_GET_ID_INFO_PARAMS: preserve caller's `szName` pointer at +0x10..+0x18.
        wr32(params, 0x00, eff_id);
        wr32(params, 0x04, 0x0000_0003); // gpuFlags: IN_USE | ATTACHED
        wr32(params, 0x08, 0); // deviceInstance
        wr32(params, 0x0c, 0); // subDeviceInstance
        wr32(params, 0x18, 1); // sliStatus
        wr32(params, 0x1c, eff_id); // boardId
        wr32(params, 0x20, 0); // gpuInstance
        wr32(params, 0x24, u32::MAX); // numaId = -1
    } else {
        params.fill(0);
        wr32(params, 0x00, eff_id);
        wr32(params, 0x04, 0x0000_0003); // gpuFlags: IN_USE | ATTACHED
        wr32(params, 0x08, 0); // deviceInstance
        wr32(params, 0x0c, 0); // subDeviceInstance
        wr32(params, 0x10, eff_id); // boardId
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_dev_classlist(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    const BLACKWELL_CLASSES: [u32; 21] = [
        0x0080, // NV01_DEVICE_0
        0x2080, // NV20_SUBDEVICE_0
        0x90f1, // FERMI_VASPACE_A
        0x503b, // NV50_P2P (unlocked)
        0xa0bc, // NVENC_SW_SESSION (unlocked)
        0xb2cc, // MAXWELL_PROFILER_DEVICE (unprivileged)
        0xc96f, // HOPPER_CHANNEL_GPFIFO_A
        0xca6f, // BLACKWELL_CHANNEL_GPFIFO_B
        0xce97, // BLACKWELL_B (3D)
        0xcab5, // BLACKWELL_DMA_COPY_A
        0xceb5, // BLACKWELL_DMA_COPY_B
        0xcec0, // BLACKWELL_COMPUTE_B (GB202)
        0xcdc0, // BLACKWELL_COMPUTE_A
        0xd1b0, // NVD1B0_VIDEO_DECODER (Blackwell NVDEC)
        0xcfb0, // NVCFB0_VIDEO_DECODER
        0xceb0, // NVCEB0_VIDEO_DECODER
        0xd1b7, // NVD1B7_VIDEO_ENCODER (Blackwell NVENC)
        0xcfb7, // NVCFB7_VIDEO_ENCODER
        0xceb7, // NVCEB7_VIDEO_ENCODER
        0xcefa, // NVCEFA_VIDEO_OFA (Blackwell OFA)
        0xc9d1, // NVC9D1_VIDEO_NVJPG (NVJPG)
    ];
    const TURING_CLASSES: [u32; 14] = [
        0x0080, // NV01_DEVICE_0
        0x2080, // NV20_SUBDEVICE_0
        0x90f1, // FERMI_VASPACE_A
        0x503b, // NV50_P2P (unlocked)
        0xa0bc, // NVENC_SW_SESSION (unlocked)
        0xb2cc, // MAXWELL_PROFILER_DEVICE (unprivileged)
        0x902d, // FERMI_TWOD_A
        0xa140, // KEPLER_INLINE_TO_MEMORY_B
        0xc461, // TURING_USERMODE_A
        0xc46f, // TURING_CHANNEL_GPFIFO_A
        0xc597, // TURING_A (3D)
        0xc5b5, // TURING_DMA_COPY_A
        0xc5c0, // TURING_COMPUTE_A
        0xc4b0, // NVC4B0_VIDEO_DECODER
    ];
    const AMPERE_CLASSES: [u32; 13] = [
        0x0080, // NV01_DEVICE_0
        0x2080, // NV20_SUBDEVICE_0
        0x90f1, // FERMI_VASPACE_A
        0x503b, // NV50_P2P (unlocked)
        0xa0bc, // NVENC_SW_SESSION (unlocked)
        0xb2cc, // MAXWELL_PROFILER_DEVICE (unprivileged)
        0x902d, // FERMI_TWOD_A
        0xa140, // KEPLER_INLINE_TO_MEMORY_B
        0xc56f, // AMPERE_CHANNEL_GPFIFO_A
        0xc797, // AMPERE_B (3D)
        0xc6b5, // AMPERE_DMA_COPY_A
        0xc7c0, // AMPERE_COMPUTE_B
        0xc6b0, // NVC6B0_VIDEO_DECODER
    ];
    let classes: &[u32] = match identity.map(|id| id.arch_family) {
        Some(ArchFamily::Turing) => &TURING_CLASSES,
        Some(ArchFamily::Ampere) => &AMPERE_CLASSES,
        _ => &BLACKWELL_CLASSES,
    };
    let cap = ((params.len() - 4) / 4).min(classes.len());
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
    params.fill(0);
    let max_len = params.len().saturating_sub(dst_off);
    let n = src.len().min(max_len);
    params[dst_off..dst_off + n].copy_from_slice(&src[..n]);
    NvStatus::OK
}

#[inline(never)]
fn handle_gpu_engines(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    // Engine type IDs: GR0=1, COPY0..3=0x16..0x19, NVDEC0=0x0d, NVENC0..2=0x0e..0x10
    const ENGINES: [u32; 9] = [1, 0x16, 0x17, 0x18, 0x19, 0x0d, 0x0e, 0x0f, 0x10];
    let cap = ((params.len() - 4) / 4).min(ENGINES.len());
    wr32(params, 0, cap as u32);
    for (i, &eng) in ENGINES[..cap].iter().enumerate() {
        wr32(params, 4 + i * 4, eng);
    }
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
fn handle_fb_info_v2(specs: &ChipSpecs, vram_override_bytes: u64, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = rd32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    if count > max_items {
        return NvStatus::INVALID_ARGUMENT;
    }
    let vram_kb = if vram_override_bytes >= (64u64 << 20) {
        (vram_override_bytes >> 10) as u32
    } else {
        specs.vram_mb * 1024
    };
    for i in 0..count {
        let base = 4 + i * 8;
        let idx = rd32(params, base);
        let val = match idx {
            // Linux nvdriver PR #824: NV2080_CTRL_FB_INFO_INDEX_RAM_SIZE (0x07) is physical VRAM KiB,
            // BUS_WIDTH is 0x05, HEAP_SIZE is 0x13. Keep 0x00..0x02/0x09 aliases for legacy callers.
            0x00 | 0x01 | 0x02 | 0x07 | 0x09 | 0x13 | 0x26 => vram_kb,
            0x05 => specs.bus_width_bits, // BUS_WIDTH
            0x06 | 0x15 => specs.fbp_count,
            0x10 => specs.l2_cache_mb * 1024 * 1024,
            _ => 0,
        };
        wr32(params, base + 4, val);
    }
    NvStatus::OK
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
        wr32(params, 0x0c, 1); // subRevision (live-verified [O] on GB202 A1)
    }
    NvStatus::OK
}

#[inline(never)]
fn handle_bus_pci_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let pci_dev_id = (u32::from(specs.pci_device_id) << 16) | 0x10de;
    wr32(params, 0x00, pci_dev_id);
    wr32(params, 0x04, 0x1761_19da); // subsys
    wr32(params, 0x08, 0xa1); // rev
    wr32(params, 0x0c, u32::from(specs.pci_device_id)); // pciExtDeviceId (live-verified [O])
    NvStatus::OK
}

/// Live-verified `[O]` 200-byte `NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO` (`0x2080_1803`, `621.01`).
#[inline(never)]
fn handle_bus_pci_bar_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 200 {
        return NvStatus::INVALID_ARGUMENT;
    }
    params.fill(0);
    // 4 BARs matching live RTX 5090: BAR0 64 MiB, BAR1 full ReBAR VRAM, BAR2 32 MiB, BAR3 IO
    wr32(params, 0x00, 4);
    // Each entry is 24 bytes starting at +0x08: [flags:u32, barSizeMB:u32, barSizeBytes:u64, barOffset:u64]
    let bar0_mb: u32 = if specs.pci_device_id == 0x2b85 {
        64
    } else {
        16
    };
    let bar0_bytes = u64::from(bar0_mb) << 20;
    let bar1_mb = specs.vram_mb;
    let bar1_bytes = u64::from(bar1_mb) << 20;
    let bar2_mb: u32 = 32;
    let bar2_bytes = u64::from(bar2_mb) << 20;

    wr32(params, 0x0c, bar0_mb);
    params[0x10..0x18].copy_from_slice(&bar0_bytes.to_le_bytes());
    params[0x18..0x20].copy_from_slice(&0x0000_0000_8000_0000u64.to_le_bytes());

    wr32(params, 0x24, bar1_mb);
    params[0x28..0x30].copy_from_slice(&bar1_bytes.to_le_bytes());
    params[0x30..0x38].copy_from_slice(&0x0000_3828_0000_0000u64.to_le_bytes());

    wr32(params, 0x3c, bar2_mb);
    params[0x40..0x48].copy_from_slice(&bar2_bytes.to_le_bytes());
    params[0x48..0x50].copy_from_slice(&0x0000_3830_0000_0000u64.to_le_bytes());

    params[0x60..0x68].copy_from_slice(&0x6000u64.to_le_bytes());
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
    let sm_ver = (specs.cc_major << 8) | specs.cc_minor;
    let sm_per_tpc = u32::from(specs.sm_per_tpc.max(1));
    let tpc_count = (specs.sm_count / sm_per_tpc).max(1);
    for i in 0..count {
        let base = i * 8;
        let idx = rd32(entries, base);
        let val = match idx {
            0x00 => specs.sm_count,
            0x01 => 32, // warp size
            0x02 => specs.max_threads_per_sm,
            0x03 => specs.cc_major,
            0x04 => specs.cc_minor,
            0x07 => u32::from(specs.gpc_count), // SHADER_PIPE_COUNT (GPCs, non-zero divisor in nvoglv64)
            0x08 => specs.sm_count,             // THREAD_STACK_SCALING_FACTOR (total SMs)
            0x09 => tpc_count, // SHADER_PIPE_SUB_COUNT (total TPCs; nvcuda multiplies by SM_PER_TPC)
            0x0b => specs.sm_count * 128, // GPU_CORE_COUNT (legacy alias)
            0x0c => sm_ver,    // SM_VERSION (0x0c00 for GB202, 0x0705 for TU104)
            0x0d => warps_per_sm, // MAX_WARPS_PER_SM (48 on GB202, 32 on TU104)
            0x0e => 32,        // MAX_THREADS_PER_WARP
            0x10 => u32::from(specs.gpc_count), // LITTER_NUM_GPCS alias
            0x14 => u32::from(specs.gpc_count), // LITTER_NUM_GPCS
            0x17 => u32::from(specs.tpc_per_gpc), // LITTER_NUM_TPC_PER_GPC
            0x1a => 1,         // THREAD_STACK_SCALING_FACTOR alias
            0x1d => specs.sm_count, // GPU_CORE_COUNT (SM count)
            0x20 => sm_per_tpc, // LITTER_NUM_SM_PER_TPC
            0x22 => specs.fbp_count, // LITTER_NUM_FBPS / RT_CORE_COUNT
            _ => 0,
        };
        wr32(entries, base + 4, val);
    }
}

/// Handles `NV2080_CTRL_CMD_GR_GET_GLOBAL_SM_ORDER` (`0x2080_121b`) for both R620 (`>= 0x2804` B,
/// 20-byte `globalSmId[512]` entries, `numSm`/`numTpc` at `+0x2800`) and legacy (`>= 0x2404` B,
/// 18-byte entries, `numSm`/`numTpc` at `+0x2400`) callers such as `nvcuda64.dll`.
#[inline(never)]
fn handle_gr_global_sm_order(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    let (stride, tail_off, r620_layout) = if params.len() >= 0x2804 {
        (20usize, 0x2800usize, true)
    } else if params.len() >= 0x2404 {
        (18usize, 0x2400usize, false)
    } else {
        return NvStatus::INVALID_ARGUMENT;
    };
    params[..tail_off + 4].fill(0);
    let target_sms = (specs.sm_count as u16).min(512);
    let sm_per_tpc = specs.sm_per_tpc.max(1);
    let mut nsm: u16 = 0;
    let mut gtpc: u16 = 0;
    'outer: for gpc in 0..specs.gpc_count {
        for ltpc in 0..specs.tpc_per_gpc {
            let mut tpc_used = false;
            for lsm in 0..sm_per_tpc {
                if nsm >= target_sms {
                    if tpc_used {
                        gtpc = gtpc.saturating_add(1);
                    }
                    break 'outer;
                }
                let off = (nsm as usize) * stride;
                params[off..off + 2].copy_from_slice(&gpc.to_le_bytes());
                params[off + 2..off + 4].copy_from_slice(&ltpc.to_le_bytes());
                params[off + 4..off + 6].copy_from_slice(&lsm.to_le_bytes());
                params[off + 6..off + 8].copy_from_slice(&gtpc.to_le_bytes());
                params[off + 8..off + 10].copy_from_slice(&gpc.to_le_bytes()); // virtualGpcId
                if r620_layout {
                    params[off + 12..off + 14].copy_from_slice(&gtpc.to_le_bytes()); // migratableTpcId
                    params[off + 18..off + 20].copy_from_slice(&gtpc.to_le_bytes());
                // virtualTpcId
                } else {
                    params[off + 10..off + 12].copy_from_slice(&gtpc.to_le_bytes());
                    params[off + 16..off + 18].copy_from_slice(&gtpc.to_le_bytes());
                }
                nsm = nsm.saturating_add(1);
                tpc_used = true;
            }
            if tpc_used {
                gtpc = gtpc.saturating_add(1);
            }
        }
    }
    params[tail_off..tail_off + 2].copy_from_slice(&nsm.to_le_bytes());
    params[tail_off + 2..tail_off + 4].copy_from_slice(&gtpc.to_le_bytes());
    NvStatus::OK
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

#[inline(never)]
fn handle_gpu_gid_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    // Live-verified [O] NV2080_CTRL_GPU_GET_GID_INFO_PARAMS (621.01, 268 B):
    // +0x00 index, +0x04 flags (bit 0 = ASCII "GPU-..." format), +0x08 length, +0x0c data[...]
    if params.len() < 28 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let flags = rd32(params, 0x04);
    if (flags & 1) != 0 && params.len() >= 0x0c + 41 {
        const ASCII_GID: &[u8; 41] = b"GPU-4e562b85-aa12-0005-8001-10de00000001\0";
        wr32(params, 0x08, ASCII_GID.len() as u32);
        params[0x0c..0x0c + ASCII_GID.len()].copy_from_slice(ASCII_GID);
        return NvStatus::OK;
    }
    wr32(params, 0x08, 16);
    // Deterministic 16-byte GPU UUID derived from PCI device ID + SM count.
    let uuid: [u8; 16] = [
        0x4e,
        0x56,
        (specs.pci_device_id >> 8) as u8,
        (specs.pci_device_id & 0xff) as u8,
        (specs.sm_count & 0xff) as u8,
        specs.cc_major as u8,
        specs.cc_minor as u8,
        specs.pcie_gen as u8,
        0x80,
        0x01,
        0x10,
        0xde,
        0x00,
        0x00,
        0x00,
        0x01,
    ];
    params[0x0c..0x1c].copy_from_slice(&uuid);
    NvStatus::OK
}

#[inline(never)]
fn handle_clk_info(specs: &ChipSpecs, params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let sm_khz = if specs.pci_device_id == 0x2b85 {
        2_407_000
    } else {
        1_530_000
    };
    let mem_khz = if specs.pci_device_id == 0x2b85 {
        14_000_000
    } else {
        877_000
    };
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
    let (draw_mw, limit_mw) = if specs.pci_device_id == 0x2b85 {
        (42_000, 575_000)
    } else {
        (38_000, 300_000)
    };
    wr32(params, 0x00, draw_mw);
    wr32(params, 0x04, limit_mw);
    wr32(params, 0x08, limit_mw);
    NvStatus::OK
}

#[inline(never)]
fn handle_nvlink_caps(identity: Option<ProbedIdentity>, params: &mut [u8]) -> NvStatus {
    let family = identity.map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    let profile = crate::gpu::nvlink::NvlinkProfile::for_family(family);
    let mask = if profile.max_links == 0 {
        0
    } else {
        (1u64 << profile.max_links) - 1
    };
    crate::gpu::nvlink::encode_caps(profile, mask, mask, params)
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
    dispatch_rm_control_with_gpu_id_and_vram(identity, gpu_id, 0, control_cmd, params)
}

#[inline(never)]
pub fn dispatch_rm_control_with_gpu_id_and_vram(
    identity: Option<ProbedIdentity>,
    gpu_id: u32,
    vram_override_bytes: u64,
    control_cmd: u32,
    params: &mut [u8],
) -> NvStatus {
    let specs = chip_specs(identity);
    match control_cmd {
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION => handle_sys_build_version(params),
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS | cmd::NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS_V2 => {
            handle_sys_p2p_caps(params)
        }
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_FEATURES => handle_sys_features(params),
        cmd::NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS | cmd::NV0000_CTRL_CMD_GPU_GET_PROBED_IDS => {
            handle_gpu_attached_ids(gpu_id, params)
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_ID_INFO => handle_gpu_id_info(gpu_id, params, false),
        cmd::NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2 => handle_gpu_id_info(gpu_id, params, true),
        cmd::NV0000_CTRL_CMD_GPU_GET_ACTIVE_DEVICE_IDS => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 1); // bit 0 = device 0 active
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_VIDEO_LINKS => {
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 1);
            wr32(params, 4, 0);
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO => {
            if params.len() < 108 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params[0..93].fill(0);
            params[96..101].fill(0);
            params[104..108].fill(0);
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID => {
            if params.len() < 0x10c {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GSYNC_GET_ATTACHED_IDS => {
            if params.len() < 16 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params[0..16].fill(0xff);
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_SLI_CONFIG_INFO => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_ATTACH_IDS => {
            if params.len() >= 0x84 {
                wr32(params, 0x80, u32::MAX); // failedId = NV0000_CTRL_GPU_INVALID_ID
            }
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_DETACH_IDS
        | cmd::NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID
        | cmd::NV0000_CTRL_CMD_GPU_WAIT_ATTACH_ID => NvStatus::OK,
        cmd::NV0000_CTRL_CMD_GPU_GET_INIT_STATUS => {
            // 0x0000_021B (`NV0000_CTRL_CMD_GPU_GET_PCI_INFO`, 12 B, verified via REA on `nvml+0x34a05`):
            // +0x00 gpuId, +0x04 domain (u32), +0x08 bus (u16), +0x0A slot (u16).
            if params.len() >= 12 {
                let req_id = rd32(params, 0);
                let eff_id = if req_id != 0 { req_id } else { gpu_id };
                let domain = (eff_id >> 16) & 0xffff;
                let bus = ((eff_id >> 8) & 0xff) as u16;
                let slot = (eff_id & 0xff) as u16;
                wr32(params, 0x04, domain);
                params[0x08..0x0a].copy_from_slice(&bus.to_le_bytes());
                params[0x0a..0x0c].copy_from_slice(&slot.to_le_bytes());
            }
            NvStatus::OK
        }
        cmd::NV0000_CTRL_CMD_GPU_GET_DRAIN_AND_RESET => {
            if params.len() >= 12 {
                wr32(params, 0x04, 0);
                wr32(params, 0x08, 0);
            }
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_NUM_SUBDEVICES => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 1);
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0); // NONE / bare-metal (no hypervisor penalty)
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2 => handle_dev_classlist(identity, params),
        cmd::NV0080_CTRL_CMD_FB_GET_CAPS_V2 | cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS_V2 => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params.fill(0);
            params[0] = 0x01; // Resizable BAR / baseline cap bit
            NvStatus::OK
        }
        cmd::NV0080_CTRL_CMD_DMA_GET_CAPS => {
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params.fill(0);
            wr32(params, 0, if specs.uses_gsp { 57 } else { 49 }); // GPU VA bits
            NvStatus::OK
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
        cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2 => handle_gpu_engines(params),
        cmd::NV2080_CTRL_CMD_GPU_GET_INFO_V2 => handle_gpu_info_v2(identity, params),
        cmd::NV2080_CTRL_CMD_THERMAL_GET_TEMPERATURE
        | cmd::NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2 => handle_thermal_temp(params),
        cmd::NV2080_CTRL_CMD_FIFO_GET_INFO => handle_fifo_info(params),
        cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2 => handle_gr_info_v2(&specs, params),
        0x2080_121b => handle_gr_global_sm_order(&specs, params),
        cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 => {
            handle_fb_info_v2(&specs, vram_override_bytes, params)
        }
        cmd::NV2080_CTRL_CMD_MC_GET_ARCH_INFO => handle_mc_arch_info(identity, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_PCI_INFO => handle_bus_pci_info(&specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO => handle_bus_pci_bar_info(&specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2 => handle_bus_info_v2(&specs, params),
        cmd::NV2080_CTRL_CMD_BUS_GET_C2C_INFO | 0x2080_012f | 0x2080_2a03 => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params.fill(0);
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_GSP_GET_FEATURES => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, u32::from(specs.uses_gsp));
            NvStatus::OK
        }
        cmd::NV2080_CTRL_CMD_GPU_GET_GID_INFO => handle_gpu_gid_info(&specs, params),
        cmd::NV2080_CTRL_CMD_GPU_GET_ACTIVE_PARTITION_IDS => {
            if params.len() < 4 {
                return NvStatus::INVALID_ARGUMENT;
            }
            params.fill(0);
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
            params.fill(0);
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
            params.fill(0);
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
                Some(ArchFamily::Blackwell2) => 0x07ff, // GB202: 11 active GPCs (GPC11 floorswept)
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
            const GB202_ZCULL_INFO: [u32; 10] = [
                0x550, 0x20, 0x2a80, 0x1400, 0x160, 0x180, 0x900, 0x10, 0x550, 0x40,
            ];
            for (i, &v) in GB202_ZCULL_INFO.iter().enumerate() {
                wr32(params, i * 4, v);
            }
            NvStatus::OK
        }
        0x2080_1207 => {
            // NV2080_CTRL_CMD_GR_CTXSW_ZCULL_BIND (24 B): { hClient, hChannel, vMemPtr: u64, zcullMode, pad }.
            if params.len() < 24 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let zcull_mode = rd32(params, 0x10);
            if zcull_mode > 3 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_1208 => {
            // NV2080_CTRL_CMD_GR_SET_CTXSW_ZCULL_MODE (12 B)
            if params.len() < 12 {
                return NvStatus::INVALID_ARGUMENT;
            }
            NvStatus::OK
        }
        0x2080_9009 => {
            // NV2080_CTRL_CMD_CLK_GET_PUBLIC_DOMAINS (8 B, verified live on GB202: [0x0, 0xd])
            if params.len() < 8 {
                return NvStatus::INVALID_ARGUMENT;
            }
            wr32(params, 0, 0);
            wr32(params, 4, 0x0d); // GPC | SYS | MCLK
            NvStatus::OK
        }
        0x2080_9064 => {
            // NV2080_CTRL_CMD_CLK_GET_PUBLIC_DOMAINS_INFO (0x208 B, used by nvml.dll)
            if params.len() < 0x18 {
                return NvStatus::INVALID_ARGUMENT;
            }
            let count = rd32(params, 4).min(16) as usize;
            let (gr_khz, mem_khz, vid_khz) = match identity.map(|id| id.arch_family) {
                Some(ArchFamily::Volta) => (1_530_000u32, 877_000u32, 1_350_000u32),
                Some(ArchFamily::Turing) => (1_815_000u32, 7_750_000u32, 1_650_000u32),
                Some(ArchFamily::Ampere) => (1_700_000u32, 9_750_000u32, 1_650_000u32),
                Some(ArchFamily::Hopper) => (1_980_000u32, 2_619_000u32, 1_650_000u32),
                Some(ArchFamily::Ada) => (2_520_000u32, 10_501_000u32, 1_950_000u32),
                _ => (2_407_000u32, 14_001_000u32, 1_950_000u32),
            };
            for i in 0..count {
                let base = 8 + i * 0x18;
                if base + 0x18 > params.len() {
                    break;
                }
                let dom = rd32(params, base);
                let freq = match dom {
                    0x01 | 0x04 => gr_khz,
                    0x08 => mem_khz,
                    _ => vid_khz,
                };
                wr32(params, base + 4, 1);
                wr32(params, base + 8, freq);
                wr32(params, base + 12, freq);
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
            let boost_khz = match identity.map(|id| id.arch_family) {
                Some(ArchFamily::Volta) => 1_530_000u32,
                Some(ArchFamily::Turing) => 1_815_000u32,
                Some(ArchFamily::Ampere) => 1_700_000u32,
                Some(ArchFamily::Hopper) => 1_980_000u32,
                Some(ArchFamily::Ada) => 2_520_000u32,
                _ => 2_407_000u32,
            };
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
            // Wave 27 (Linux nvdriver PR #796): refuse local power-limit mutation on GSP-RM GPUs.
            if identity.is_none_or(|id| id.gsp_firmware.is_some()) {
                NvStatus::NOT_SUPPORTED
            } else {
                NvStatus::OK
            }
        }
        _ => NvStatus::NOT_SUPPORTED,
    }
}
