//! R620 GB202 role-one size metadata (140957F20), as distinct from the
//! older host-placement path (140955900). All sizes are in bytes except
//! for explicit registry and limit values in MiB.
use super::{
    GspFwWprMeta, GB20X_PMU_RESERVED, GH100_VGA_WORKSPACE_SIZE, GSP_FW_WPR_META_FLAG_SRIOV_ENABLED,
    GSP_FW_WPR_META_MAGIC, GSP_FW_WPR_META_REVISION,
};
use nv_win_abi::NvStatus;

const MIB: u64 = 1 << 20;
pub const USABLE_FB_MIB: u32 = 0x0011_83a4;

// 140644140, 140281C50 and 14001AE90 are constant on this HAL.
// 1401B64F0 rounds their sum to a 64 KiB boundary.
pub const NON_WPR_BYTES: u64 = (0x300000u64 + 0x1040000 + 0x1000 + 0xffff) & !0xffff;

// 140642190 initializes 6A634 and 6A638 independently.
const HEAP_EXTRA: u32 = 18 << 20;
const VGPU_EXTRA: u32 = 55 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Partitioning {
    #[default]
    Native,
    SingleVm {
        adjustment_mb: i32,
    },
    Multiple {
        device_id: u16,
        subsystem_id: u16,
    },
}

impl Partitioning {
    // Shared by 140959450 and 1409594E0.
    const fn large_partition_set(self) -> bool {
        matches!(
            self,
            Self::Multiple {
                device_id: 0x2bb5,
                subsystem_id: 0x204e | 0x220b
            } | Self::Multiple {
                device_id: 0x2bb1,
                subsystem_id: 0x204b
            }
        )
    }

    pub const fn count(self) -> u8 {
        match self {
            Self::Native => 0,
            Self::SingleVm { .. } => 1,
            Self::Multiple { .. } if self.large_partition_set() => 48,
            Self::Multiple { .. } => 32,
        }
    }
}

/// Configuration already resolved by the caller. The same object owns
/// the override across metadata generation and subsequent attempts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WprConfig {
    pub heap_mb: u32,
    pub margin_mb: u32,
    pub paging_config: u32,
    pub partitions: Partitioning,
    /// G[AA2] selects the extended base, independently of G[5796].
    pub extended_base: bool,
    /// G[B20][88] suppresses the framebuffer query.
    pub one_gib: bool,
    pub sriov_enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bootloader {
    pub bytes: u32,
    pub code: u32,
    pub data: u32,
    pub manifest: u32,
}

/// Deferred descriptor lookups. Missing optional descriptors leave
/// existing metadata intact, including when retrying a launch.
pub trait Sources {
    fn bootloader(&mut self) -> u64;
    fn radix3(&mut self) -> u64;
    fn signature(&mut self) -> Option<(u64, u64)>;
    fn framebuffer_bytes(&mut self) -> u64;
    fn crash_report(&mut self) -> Option<(u64, u32)>;
}

/// Session-owned coherent allocations already have device addresses.
/// A fresh framebuffer query is needed only on the automatic path.
pub struct MappedSources<F> {
    pub bootloader: u64,
    pub radix3: u64,
    pub signature: Option<(u64, u64)>,
    pub framebuffer_bytes: F,
    pub crash_report: Option<(u64, u32)>,
}
impl<F: FnMut() -> u64> Sources for MappedSources<F> {
    fn bootloader(&mut self) -> u64 {
        self.bootloader
    }
    fn radix3(&mut self) -> u64 {
        self.radix3
    }
    fn signature(&mut self) -> Option<(u64, u64)> {
        self.signature
    }
    fn framebuffer_bytes(&mut self) -> u64 {
        (self.framebuffer_bytes)()
    }
    fn crash_report(&mut self) -> Option<(u64, u32)> {
        self.crash_report
    }
}

impl WprConfig {
    /// At 1401B6230 both size-builder reservations are zero, and +898
    /// returns all ones. An explicit override is corrected in place.
    pub fn heap_size(&mut self, framebuffer: impl FnOnce() -> u64) -> u64 {
        if self.heap_mb != 0 {
            let (minimum, maximum) = match self.partitions {
                Partitioning::Native => (37, 265),
                Partitioning::SingleVm { .. } => (64, 1088),
                Partitioning::Multiple { .. } => (348, 1088),
            };
            self.heap_mb = self.heap_mb.clamp(minimum, maximum);
            return u64::from(self.heap_mb) * MIB;
        }
        match self.partitions {
            Partitioning::SingleVm { adjustment_mb } => {
                return (174 + i64::from(adjustment_mb)).clamp(64, 1088) as u64 * MIB
            }
            Partitioning::Multiple { .. } => {
                return if self.partitions.large_partition_set() {
                    0x55a0_0000
                } else {
                    0x2450_0000
                }
            }
            Partitioning::Native => {}
        }

        let gib = if self.one_gib {
            1
        } else {
            (framebuffer().wrapping_add(0x3fff_ffff) >> 30) as u32
        };
        let rounded = gib.wrapping_mul(0x18000).wrapping_add(0xfffff) & !0xfffff;
        let subtotal = rounded.wrapping_add(HEAP_EXTRA).wrapping_add(7 << 20);
        let base = if self.extended_base {
            96 * MIB + u64::from(VGPU_EXTRA)
        } else {
            22 * MIB
        };
        (u64::from(subtotal) + base).max(37 * MIB)
    }

    /// At 140957F20 validate the launch mode and bootloader descriptor,
    /// then sample addresses and sizes in wire producer order.
    pub fn populate(
        &mut self,
        meta: &mut GspFwWprMeta,
        enabled: bool,
        loader: Option<Bootloader>,
        image_bytes: u64,
        sources: &mut impl Sources,
    ) -> Result<(), NvStatus> {
        if !enabled {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let loader = loader.filter(|v| v.bytes != 0).ok_or(NvStatus(0x40))?;
        meta.vga_workspace_size = GH100_VGA_WORKSPACE_SIZE;
        meta.pmu_reserved_size = GB20X_PMU_RESERVED as u32;
        meta.size_of_bootloader = u64::from(loader.bytes);
        meta.sysmem_addr_of_bootloader = sources.bootloader();
        meta.size_of_radix3_elf = image_bytes;
        meta.sysmem_addr_of_radix3_elf = sources.radix3();
        meta.bootloader_code_offset = loader.code.into();
        meta.bootloader_data_offset = loader.data.into();
        meta.bootloader_manifest_offset = loader.manifest.into();
        if let Some((address, size)) = sources.signature() {
            meta.sysmem_addr_of_signature = address;
            meta.size_of_signature = size;
        }
        meta.non_wpr_heap_size = NON_WPR_BYTES;
        meta.gsp_fw_heap_size = self.heap_size(|| sources.framebuffer_bytes());
        meta.frts_size = MIB;
        meta.gsp_fw_heap_vf_partition_count = self.partitions.count();
        if let Some((address, size)) = sources.crash_report() {
            meta.sysmem_addr_of_crash_report = address;
            meta.size_of_crash_report = size;
        }
        meta.revision = GSP_FW_WPR_META_REVISION;
        meta.magic = GSP_FW_WPR_META_MAGIC;
        meta.paging_config = self.paging_config as u16;
        meta.flags &= !GSP_FW_WPR_META_FLAG_SRIOV_ENABLED;
        if self.sriov_enabled {
            meta.flags |= GSP_FW_WPR_META_FLAG_SRIOV_ENABLED;
        }
        Ok(())
    }

    /// At 140957A80 the candidate can change the heap override even
    /// when the final gate clears the margin. Bit 2 belongs to the
    /// separate launch descriptor, not the WPR metadata flag byte.
    pub fn end_margin(
        &mut self,
        meta: Option<&GspFwWprMeta>,
        loader_bytes: u32,
        attempt: u32,
        launch_flags: &mut u64,
        framebuffer: impl FnOnce() -> u64,
    ) -> u64 {
        let Some(meta) = meta else { return 0 };
        let fixed = u64::from(self.margin_mb & 0x7fff_ffff) * MIB;
        let bytes = if fixed != 0 {
            fixed
        } else {
            let size = (GB20X_PMU_RESERVED + MIB + u64::from(loader_bytes))
                .wrapping_add(meta.size_of_radix3_elf)
                .wrapping_add(self.heap_size(framebuffer))
                .wrapping_add(NON_WPR_BYTES);
            size.wrapping_mul(u64::from(attempt.max(1)))
        };
        if self.margin_mb >> 31 != 0 || attempt != 0 {
            *launch_flags |= 4;
            bytes
        } else {
            *launch_flags &= !4;
            0
        }
    }
}
