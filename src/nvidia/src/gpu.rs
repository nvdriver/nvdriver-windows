//! OS-agnostic GPU adapter lifecycle and MMIO probing boundary.
//! Mirrors `nvdriver/src/nvidia/src/gpu.rs` for Windows WDDM miniport states.

pub mod ada_tensor_unlock;
pub mod chip_arch;
pub mod display;
pub mod fan_cooler;
pub mod fsp;
pub mod ga10x_gsp;
pub mod gsp_boot;
pub mod gsp_image;
pub mod gsp_live;
pub mod gsp_pointer_controls;
pub mod gsp_queue;
pub mod gsp_rpc;
pub mod gsp_sequencer;
pub mod gsp_split_turing;
pub mod gsp_transport;
pub mod nvlink;
pub mod ofa_nvjpg;
pub mod pre_gsp;
pub mod rc_watchdog;
pub mod rtd3_pm;
pub mod sync_timeline;
pub mod video_falcon;

use crate::hardware;
use chip_arch::{ArchFamily, BootId, NV_PMC_BOOT_0, NV_PMC_BOOT_42};
use gsp_boot::{driver_store_gsp_filename, GspAbiVersion, DEFAULT_GSP_ABI};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_abi::NvStatus;

/// BAR0 mirror of PCI Configuration Space offset `0x00` (Vendor ID [15:0], Device ID [31:16]).
pub const NV_PCFG_VENDOR_DEVICE: u32 = 0x0008_8000;
/// NVIDIA PCI Vendor ID (`0x10DE`).
pub const PCI_VENDOR_ID_NVIDIA: u16 = 0x10de;

/// Safe MMIO access trait implemented by `kernel-wddm` (over `MmMapIoSpaceEx`)
/// and by offline host unit tests.
pub trait MmioAccess {
    fn read32(&self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterLifecycle {
    Added,
    Started,
    Stopped,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbedIdentity {
    pub boot0: u32,
    pub boot42: u32,
    pub boot_id: BootId,
    pub arch_family: ArchFamily,
    pub gsp_abi: GspAbiVersion,
    pub gsp_firmware: Option<&'static str>,
}

/// Core per-GPU adapter state owned by `kernel-wddm`'s WDDM miniport context.
#[derive(Clone, Copy, Debug)]
pub struct GpuAdapter {
    pub lifecycle: AdapterLifecycle,
    pub bar0: PciResourceBar,
    pub bar1: PciResourceBar,
    pub bar2: PciResourceBar,
    pub pci_device_id: u16,
    pub identity: Option<ProbedIdentity>,
}

impl GpuAdapter {
    pub const fn new_added() -> Self {
        Self {
            lifecycle: AdapterLifecycle::Added,
            bar0: PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0,
                size: 0,
            },
            bar1: PciResourceBar {
                bar_index: 1,
                flags: 0,
                physical_address: 0,
                size: 0,
            },
            bar2: PciResourceBar {
                bar_index: 2,
                flags: 0,
                physical_address: 0,
                size: 0,
            },
            pci_device_id: 0,
            identity: None,
        }
    }

    /// Probes `PMC_BOOT_0`, `PMC_BOOT_42`, and `NV_PCFG` over BAR0, verifying multi-gen PCI
    /// admission when a live NVIDIA PCI Device ID is present, and transitions `Added|Stopped -> Started`.
    pub fn start_with_bars_mmio(
        &mut self,
        bar0: PciResourceBar,
        bar1: PciResourceBar,
        bar2: PciResourceBar,
        mmio: &impl MmioAccess,
    ) -> Result<ProbedIdentity, NvStatus> {
        if !matches!(
            self.lifecycle,
            AdapterLifecycle::Added | AdapterLifecycle::Stopped
        ) {
            return Err(NvStatus::STATE_IN_USE);
        }
        if bar0.size < 0x1000 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }

        let boot0 = mmio.read32(NV_PMC_BOOT_0);
        let boot42 = mmio.read32(NV_PMC_BOOT_42);
        if boot0 == u32::MAX || boot42 == u32::MAX {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }

        // Verify PCI admission when BAR0 mirrors live NVIDIA PCI config space (`0x88000`).
        let pcfg_id = mmio.read32(NV_PCFG_VENDOR_DEVICE);
        let mut pci_dev_id = 0u16;
        if pcfg_id != 0 && pcfg_id != u32::MAX {
            let vendor = (pcfg_id & 0xffff) as u16;
            let device = (pcfg_id >> 16) as u16;
            if vendor == PCI_VENDOR_ID_NVIDIA && device != 0 {
                hardware::admit_pci_device(vendor, device).ok_or(NvStatus::NOT_SUPPORTED)?;
                pci_dev_id = device;
            }
        }

        let boot_id = BootId::decode(boot0, boot42);
        let arch_family = boot_id.arch_family().ok_or(NvStatus::NOT_SUPPORTED)?;
        let identity = ProbedIdentity {
            boot0,
            boot42,
            boot_id,
            arch_family,
            gsp_abi: DEFAULT_GSP_ABI,
            gsp_firmware: driver_store_gsp_filename(arch_family),
        };

        self.bar0 = bar0;
        self.bar1 = bar1;
        self.bar2 = bar2;
        self.pci_device_id = pci_dev_id;
        self.identity = Some(identity);
        self.lifecycle = AdapterLifecycle::Started;
        Ok(identity)
    }

    /// Convenience wrapper over [`Self::start_with_bars_mmio`] for BAR0 + BAR1 callers.
    pub fn start_with_mmio(
        &mut self,
        bar0: PciResourceBar,
        bar1: PciResourceBar,
        mmio: &impl MmioAccess,
    ) -> Result<ProbedIdentity, NvStatus> {
        self.start_with_bars_mmio(bar0, bar1, PciResourceBar::default(), mmio)
    }

    pub fn stop(&mut self) {
        if self.lifecycle == AdapterLifecycle::Started {
            self.lifecycle = AdapterLifecycle::Stopped;
        }
    }

    pub fn remove(&mut self) {
        self.lifecycle = AdapterLifecycle::Removed;
        self.identity = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockMmio {
        boot0: u32,
        boot42: u32,
        pci_config: u32,
    }

    impl MmioAccess for MockMmio {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                NV_PMC_BOOT_0 => self.boot0,
                NV_PMC_BOOT_42 => self.boot42,
                NV_PCFG_VENDOR_DEVICE => self.pci_config,
                _ => 0,
            }
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn tu106_probe_admits_rtx2070_and_2060_with_turing_firmware() {
        let bar0 = PciResourceBar {
            bar_index: 0,
            flags: 0,
            physical_address: 0xf600_0000,
            size: 0x0100_0000,
        };
        let bar1 = PciResourceBar::default();

        // Synthetic TU106 BOOT_ID vector from upstream Linux chip_arch.rs.
        // This verifies only the OS-agnostic probe, never hardware execution.
        for device in [0x1f02_u32, 0x1f08, 0x1f10, 0x1f50, 0x1f54] {
            let mut adapter = GpuAdapter::new_added();
            let mmio = MockMmio {
                boot0: 0x1660_00a1,
                boot42: 0x1660_00a1,
                pci_config: (device << 16) | u32::from(PCI_VENDOR_ID_NVIDIA),
            };
            let id = adapter.start_with_mmio(bar0, bar1, &mmio).unwrap();
            assert_eq!(adapter.pci_device_id, device as u16);
            assert_eq!(id.boot_id.chip_id, 0x166);
            assert_eq!(id.arch_family, ArchFamily::Turing);
            assert_eq!(id.arch_family.mmu_format(), chip_arch::MmuFormat::Ver2);
            assert_eq!(id.gsp_firmware, Some("gsp_tu10x.bin"));
        }

        let mut adapter = GpuAdapter::new_added();
        let unlisted = MockMmio {
            boot0: 0x1660_00a1,
            boot42: 0x1660_00a1,
            pci_config: (0x1f04 << 16) | u32::from(PCI_VENDOR_ID_NVIDIA),
        };
        assert_eq!(
            adapter.start_with_mmio(bar0, bar1, &unlisted),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Added);
    }

    #[test]
    fn lifecycle_probes_gb202_and_rejects_bus_drop() {
        let bar0 = PciResourceBar {
            bar_index: 0,
            flags: 0,
            physical_address: 0xf600_0000,
            size: 0x0100_0000,
        };
        let bar1 = PciResourceBar {
            bar_index: 1,
            flags: 0,
            physical_address: 0x10_0000_0000,
            size: 0x08_0000_0000,
        };

        let mut adapter = GpuAdapter::new_added();
        let bad_mmio = MockMmio {
            boot0: u32::MAX,
            boot42: u32::MAX,
            pci_config: 0,
        };
        assert_eq!(
            adapter.start_with_mmio(bar0, bar1, &bad_mmio),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Added);

        let gb202 = MockMmio {
            boot0: 0,
            boot42: (0x1b2 << 20) | (0xa << 16) | (0x1 << 12),
            pci_config: 0,
        };
        let id = adapter.start_with_mmio(bar0, bar1, &gb202).unwrap();
        assert_eq!(id.arch_family, ArchFamily::Blackwell2);
        assert_eq!(id.gsp_firmware, Some("gsp_ga10x.bin"));
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Started);

        adapter.stop();
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Stopped);
        adapter.remove();
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Removed);
    }
}
