//! OS-agnostic GPU adapter lifecycle and MMIO probing boundary.
//! Mirrors `nvdriver/src/nvidia/src/gpu.rs` for Windows WDDM miniport states.

pub mod acpi_nbci;
pub mod acr_image;
pub mod acr_inputs;
pub mod acr_load;
pub mod acr_load_bar2;
pub mod acr_unload;
pub mod acr_wpr_region;
pub mod ada_tensor_unlock;
pub mod balance_guard;
pub mod bar0_poll;
pub mod base_load;
pub mod base_post_load;
pub mod base_pre_init;
pub mod bringup;
pub mod bus_stage;
pub mod capability_contract;
pub mod cbc_compbit;
pub mod channel_idle;
pub mod chip_arch;
pub mod cilp_preempt;
pub mod class_db_580;
pub mod class_list_gmc;
pub mod clock;
pub mod clock_assemble;
pub mod clock_cache;
pub mod clock_factory;
pub mod clock_gating;
pub mod clock_gating_feature_tables;
pub mod clock_gating_gm200_tables;
#[cfg(test)]
mod clock_gating_gm200_tests;
pub mod clock_gating_providers;
pub mod clock_gating_tables;
pub mod clock_inputs;
pub mod clock_level;
pub mod clock_level_memory;
pub mod clock_objects;
pub mod clock_owned;
pub mod clock_pool;
pub mod clock_preinit;
pub mod clock_registry;
pub mod clock_resources;
pub mod component_manifest;
pub mod cpu_rm_info;
pub mod crashcat;
pub mod ctxsw_dump;
pub mod cuda_limit;
pub mod dcb_gpio;
pub mod display;
pub mod display_kms;
pub mod display_maps;
pub mod display_model;
pub mod display_outputs;
pub mod dp_aux;
pub mod dp_dsc;
pub mod drm_peermem;
pub mod ecc_poison;
pub mod edp_power;
pub mod engine_bodies;
pub mod engine_bodies_more;
pub mod engine_construct;
#[cfg(test)]
mod engine_live_support;
pub mod engine_set;
pub mod engine_set_tables;
pub mod evo_pushbuf;
#[cfg(test)]
mod fake_gsp;
pub mod falcon_boot;
pub mod falcon_imem;
pub mod falcon_ls_start;
pub mod fan_cooler;
pub mod fault_notice;
pub mod fault_stop;
pub mod fb_heap_gmc;
pub mod fecs_mailbox;
pub mod firmware_pack;
pub mod firmware_signature;
pub mod firmware_unpack;
pub mod fsp;
pub mod ga10x_gsp;
pub mod ga10x_gsp_boot;
pub mod ga10x_gsp_rpc;
pub mod gddr5x_timings;
pub mod gm107_clock;
pub mod gm107_clock_gating;
pub mod gm107_p0_boost;
pub mod gmmu_fault_buffer_size;
pub mod gp100_acr;
pub mod gp100_clock_domains;
pub mod gp100_clock_plan;
pub mod gp100_clock_tables;
pub mod gp100_cold_devinit;
pub mod gp100_cold_devinit_pio;
pub mod gp100_cold_fb;
pub mod gp100_cold_post;
pub mod gp100_gr_init;
pub mod gp100_inforom;
pub mod gp100_nonstall;
pub mod gp100_operating_point;
pub mod gp100_perf_tables;
#[cfg(test)]
mod gp100_rails_rom_tests;
pub mod gp100_secure_boot;
pub mod gp100_vbios_devinit;
#[cfg(test)]
mod gp100_vbios_rom_tests;
pub mod gp100_vbios_tables;
pub mod gp100_voltage;
pub mod gp102_nonstall;
pub mod gp104_framebuffer;
pub mod gp104_gr_boot;
pub mod gp104_nonstall;
pub mod gp104_pmu_init;
pub mod gp104_sec2;
pub mod gp106_acr;
pub mod gp106_acr_verify;
pub mod gp106_early;
pub mod gp106_gr_init;
pub mod gp106_mclk;
pub mod gp106_sec2_boot;
pub mod gp106_sec2_control;
pub mod gp106_sec2_inputs;
pub mod gp106_sec2_run;
pub mod gp106_sec2_tlb;
pub mod gp106_upload;
pub mod gp106_wpr;
pub mod gp10x_boost3_governor;
pub mod gpu_arch;
pub mod gr_fecs_start;
pub mod gr_global_buffers;
pub mod gr_golden;
pub mod gr_images;
pub mod gr_init;
pub mod gr_level;
pub mod gr_load;
pub mod gr_load_sequence;
pub mod gr_netlist;
pub mod gr_unload;
pub mod gr_zbc;
pub mod gsp_boot;
pub mod gsp_clk_offset;
pub mod gsp_device_info;
pub mod gsp_engine_topology;
pub mod gsp_event;
pub mod gsp_event_base;
pub mod gsp_gmc;
pub mod gsp_hs_falcon;
pub mod gsp_image;
pub mod gsp_live;
pub mod gsp_msgq;
pub mod gsp_pointer_controls;
pub mod gsp_queue;
pub mod gsp_resource_profile;
pub mod gsp_rpc;
pub mod gsp_rpc_codec;
pub mod gsp_sequencer;
pub mod gsp_sleep;
pub mod gsp_split_turing;
pub mod gsp_transport;
pub mod gsp_transport_r580;
pub mod gsp_xid;
pub mod gv100;
pub mod gv100_adc_fuses;
pub mod gv100_ce_scrub;
pub mod gv100_irq_service;
pub mod gv100_p0_boost;
pub mod gv100_pmu_tables;
pub mod gv11b_acr;
pub mod gv11b_bringup;
pub mod gv11b_dvfs;
pub mod gv11b_fb;
pub mod gv11b_fw;
pub mod gv11b_gr;
pub mod hbm_clock;
pub mod hbm_precharge;
pub mod hbm_temperature;
pub mod hdcp;
pub mod host_time;
pub mod hwmon_12vhpwr;
pub mod hwmon_telemetry;
pub mod hwpm;
pub mod inforom;
pub mod inforom_locate;
pub mod inforom_spi;
pub mod instances;
pub mod interrupts;
pub mod intr_init;
pub mod intr_table;
pub mod inventory;
pub mod kchan;
pub mod kepler_clk_1371c0;
pub mod kepler_clk_137da4;
pub mod kepler_flag_bits;
pub mod kepler_gr_bundle;
pub mod kepler_gr_idle;
#[allow(clippy::too_many_arguments)]
pub mod kepler_hal_slot_map;
#[cfg(test)]
mod kepler_hal_slot_map_tests;
pub mod kepler_mmio_rmw_8c;
pub mod kepler_pclock_1371c4;
pub mod kepler_reg_13780c;
pub mod kepler_reg_writeback;
pub mod kernel_mc;
pub mod l2_cache;
pub mod legacy_hal;
pub mod level_guard;
pub mod lpwr_pg;
pub mod lsf_entry;
pub mod lsf_image;
pub mod lsfm_mask;
pub mod maxwell_clock;
pub mod maxwell_cstep_boost;
pub mod maxwell_elcg;
pub mod mc_init;
pub mod mc_load;
pub mod mc_reset;
pub mod mem_scrub;
pub mod memsys_zbc;
pub mod mig_fabric;
pub mod mig_partitions;
pub mod msgq_gmc;
pub mod msix;
pub mod multi_gpu;
pub mod nafll_clock;
pub mod nvdec_hs_inputs;
pub mod nvdec_hs_run;
pub mod nvkv;
pub mod nvlink;
pub mod nvlink_c2c;
pub mod nvlink_gsp;
pub mod nvlink_gsp_ctrl;
pub mod nvlink_gv100;
pub mod nvlink_telemetry;
pub mod nvls_multicast;
pub mod nvpcf;
pub mod oc_watchdog;
pub mod ofa_nvjpg;
pub mod pascal_mmu_fault;
pub mod pascal_sm_order;
pub mod pci_cfg;
pub mod pci_inventory;
pub mod pcie_bif;
pub mod pf;
pub mod pf_construct;
pub mod pmgr_i2c;
pub mod pmu_bar2;
pub mod pmu_clk_groups;
pub mod pmu_clk_vf_status;
pub mod pmu_command_memory;
pub mod pmu_deferred;
pub mod pmu_dmem;
pub mod pmu_events;
pub mod pmu_fbq;
pub mod pmu_i2c;
pub mod pmu_init;
pub mod pmu_irq;
pub mod pmu_irq_service;
pub mod pmu_level;
pub mod pmu_ls_start;
pub mod pmu_pmgr;
pub mod pmu_post_init;
pub mod pmu_queue;
pub mod pmu_reply;
pub mod pmu_reset;
pub mod pmu_sample_rings;
pub mod pmu_sequence;
pub mod pmu_surface_size;
pub mod pmu_task_stack;
pub mod pmu_unload;
pub mod pmu_vfe;
pub mod pmu_volt;
pub mod pmu_wait;
pub mod pramin_plan;
pub mod pre_gsp;
pub mod prom_vbios;
pub mod pstate40_table;
pub mod rc_notify;
pub mod rc_recovery;
pub mod rc_watchdog;
pub mod register_aperture;
pub mod registers;
pub mod registry_options;
pub mod reply_wait;
pub mod rm_ctrl_cache;
pub mod rom;
pub mod rom_acpi;
pub mod rom_acquire;
pub mod rom_bit;
pub mod rom_cache;
pub mod rom_dcb;
pub mod rom_dcb_factory;
pub mod rom_descriptors;
pub mod rom_fw;
pub mod rom_patch;
pub mod rom_prom;
pub mod rom_source;
pub mod rom_tail;
pub mod rom_transform;
pub mod rom_validate;
pub mod rtd3_pm;
pub mod sm_errors;
pub mod sriov_vgpu;
pub mod stage;
pub mod stall_scope;
pub mod start_gate;
pub mod startup;
pub mod sync_timeline;
pub mod telemetry_validity;
#[cfg(test)]
pub mod test_mmio;
pub mod thermal_channels;
pub mod thermal_power;
pub mod thermal_sensor;
pub mod thermal_vbios_table;
pub mod thread_timeout;
pub mod timeout;
pub mod timer;
pub mod tpc_partition;
pub mod uvm_kchan;
pub mod uvm_push;
pub mod vbios_devinit;
pub mod vbios_voltage_map;
pub mod vbios_voltage_map_eval;
pub mod video_falcon;
pub mod vrr_gsync;
pub mod wpr_blob;
pub mod wpr_shadow;

use crate::hardware;
use chip_arch::{ArchFamily, BootId};
use gsp_boot::{driver_store_gsp_filename, GspAbiVersion, DEFAULT_GSP_ABI};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_abi::NvStatus;
use startup::{BootProbe, PciIdentity};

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

/// GPU runtime execution variant used by HAL dispatch tables (`Vf`, `PfKernelOnly`, `PfMonolithic`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RuntimeVariant {
    Vf = 1,
    PfKernelOnly = 2,
    PfMonolithic = 3,
}

impl RuntimeVariant {
    pub const fn hal_index(self) -> u16 {
        match self {
            Self::Vf => 0,
            Self::PfKernelOnly => 1,
            Self::PfMonolithic => 2,
        }
    }
}

impl TryFrom<u32> for RuntimeVariant {
    type Error = NvStatus;

    fn try_from(value: u32) -> Result<Self, NvStatus> {
        match value {
            1 => Ok(Self::Vf),
            2 => Ok(Self::PfKernelOnly),
            3 => Ok(Self::PfMonolithic),
            _ => Err(NvStatus::NOT_SUPPORTED),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbedIdentity {
    pub boot0: u32,
    pub boot42: u32,
    pub boot_id: BootId,
    pub arch_family: ArchFamily,
    pub gsp_abi: GspAbiVersion,
    pub gsp_firmware: Option<&'static str>,
    /// Probed PCI device ID (`0` when probed without a PCI configuration header).
    pub pci_device_id: u16,
    /// Probed PCI subsystem ID (`(subsys_device << 16) | subsys_vendor`, `0` when unknown).
    pub pci_subsys_id: u32,
}

impl ProbedIdentity {
    /// Looks up the exact NVIDIA marketing name from the probed PCI device ID.
    pub fn product_name(&self) -> Option<&'static str> {
        if self.pci_device_id == 0 {
            return None;
        }
        hardware::admit_pci_device(hardware::NVIDIA_PCI_VENDOR_ID, self.pci_device_id)
            .map(|p| p.name)
    }

    /// Marketing product name derived from PCI device ID, falling back to the family representative.
    pub fn display_name(&self) -> &'static str {
        if let Some(name) = self.product_name() {
            return name;
        }
        match self.arch_family {
            // Only GB202 is the RTX 5090. Another Blackwell2 die without a
            // probed PCI ID has no known product name.
            ArchFamily::Blackwell2 if self.boot_id.chip_id == 0x1b2 => "NVIDIA GeForce RTX 5090",
            ArchFamily::Blackwell2 if self.boot_id.chip_id == 0x1b6 => "NVIDIA GeForce RTX 5060",
            ArchFamily::Blackwell2 => "NVIDIA Graphics Device",
            ArchFamily::Blackwell1 => "NVIDIA B200",
            ArchFamily::Hopper => "NVIDIA H100",
            ArchFamily::Ada => "NVIDIA GeForce RTX 4090",
            ArchFamily::Ampere if self.boot_id.implementation == 0 => "NVIDIA A100-PCIE-40GB",
            ArchFamily::Ampere => "NVIDIA GeForce RTX 3090",
            ArchFamily::Turing => "NVIDIA GeForce RTX 2080 Ti",
            ArchFamily::Volta => "NVIDIA Tesla V100-SXM2-32GB",
            ArchFamily::Pascal if self.boot_id.implementation == 4 => "NVIDIA Tesla P4",
            ArchFamily::Pascal => "NVIDIA GeForce GTX 1080 Ti",
            ArchFamily::Maxwell1 | ArchFamily::Maxwell2 => "NVIDIA GeForce GTX 980 Ti",
            ArchFamily::Kepler => "NVIDIA GeForce GTX 770",
            ArchFamily::Rubin => "NVIDIA Rubin GR100",
        }
    }

    /// Short silicon codename matching stock RM `GET_SHORT_NAME_STRING`
    /// (`[O]` stock `621.47`: `"GB202-A"` on RTX 5090, `"GB206-A"` on RTX 5060 per #142).
    pub fn chip_short_name(&self) -> &'static str {
        match self.boot_id.chip_id {
            0x1b2 => "GB202-A",
            0x1b6 => "GB206-A",
            chip => start_gate::chip_codename(chip).unwrap_or("NVIDIA"),
        }
    }
}

/// Core per-GPU adapter state owned by `kernel-wddm`'s WDDM miniport context.
#[derive(Clone, Copy, Debug)]
pub struct GpuAdapter {
    pub lifecycle: AdapterLifecycle,
    pub bar0: PciResourceBar,
    pub bar1: PciResourceBar,
    pub bar2: PciResourceBar,
    pub pci_device_id: u16,
    pub boot_probe: Option<BootProbe>,
    pub identity: Option<ProbedIdentity>,
    pub vbios_version: Option<prom_vbios::VbiosVersion>,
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
            boot_probe: None,
            identity: None,
            vbios_version: None,
        }
    }

    /// Reads the live VBIOS version from BAR0 PROM (`0x0030_0000`) when BAR0 covers the PROM
    /// window (`#236`). Reads only; leaves `vbios_version` as `None` if PROM is unavailable.
    pub fn probe_vbios_version(&mut self, mmio: &impl MmioAccess) {
        self.vbios_version = if self.bar0.size >= prom_vbios::PROM_MIN_BAR0_BYTES {
            prom_vbios::VbiosVersion::read_from_mmio(mmio)
        } else {
            None
        };
    }

    /// For callers without a PCI snapshot. Leave the device ID unknown.
    pub fn start_with_bars_mmio(
        &mut self,
        bar0: PciResourceBar,
        bar1: PciResourceBar,
        bar2: PciResourceBar,
        mmio: &impl MmioAccess,
    ) -> Result<ProbedIdentity, NvStatus> {
        self.start_with_pci(bar0, bar1, bar2, mmio, None)
    }

    /// The ordinary path samples BAR0 for the GPU constructor and uses
    /// the bus interface header for PCI identity (141936646).
    pub fn start_with_pci(
        &mut self,
        bar0: PciResourceBar,
        bar1: PciResourceBar,
        bar2: PciResourceBar,
        mmio: &impl MmioAccess,
        header: Option<&[u8; 256]>,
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

        let probe = BootProbe::read(mmio);
        let BootProbe { boot0, boot42, .. } = probe;
        if boot0 == u32::MAX || boot42 == u32::MAX {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }

        let mut pci_dev_id = 0u16;
        let mut pci_subsys_id = 0u32;
        if let Some(header) = header {
            let (vendor, _dev, sub_vendor, sub_device) = hardware::pci_config_header_ids(header);
            let device = PciIdentity::from_header(header).device;
            if vendor == hardware::NVIDIA_PCI_VENDOR_ID && device != 0 {
                hardware::admit_pci_device(vendor, device).ok_or(NvStatus::NOT_SUPPORTED)?;
                pci_dev_id = device;
                if sub_vendor != 0 || sub_device != 0 {
                    pci_subsys_id = (u32::from(sub_device) << 16) | u32::from(sub_vendor);
                }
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
            pci_device_id: pci_dev_id,
            pci_subsys_id,
        };

        self.bar0 = bar0;
        self.bar1 = bar1;
        self.bar2 = bar2;
        self.pci_device_id = pci_dev_id;
        self.boot_probe = Some(probe);
        self.identity = Some(identity);
        self.vbios_version = None;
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
        self.vbios_version = None;
    }

    pub fn remove(&mut self) {
        self.lifecycle = AdapterLifecycle::Removed;
        self.boot_probe = None;
        self.identity = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chip_arch::{NV_PMC_BOOT_0, NV_PMC_BOOT_42};

    struct MockMmio {
        boot0: u32,
        boot42: u32,
    }

    impl MmioAccess for MockMmio {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                NV_PMC_BOOT_0 => self.boot0,
                NV_PMC_BOOT_42 => self.boot42,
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
        let bar2 = PciResourceBar::default();

        // Synthetic TU106 BOOT_ID from the pinned upstream Linux reference.
        // Tests the offline adapter probe, not WDDM StartDevice or live silicon.
        let mmio = MockMmio {
            boot0: 0x1660_00a1,
            boot42: 0x1660_00a1,
        };
        let mut header = [0u8; 256];
        header[0..2].copy_from_slice(&hardware::NVIDIA_PCI_VENDOR_ID.to_le_bytes());
        for device in [
            0x1f02u16, 0x1f03, 0x1f06, 0x1f07, 0x1f08, 0x1f10, 0x1f11, 0x1f12, 0x1f14, 0x1f15,
            0x1f42, 0x1f47, 0x1f50, 0x1f51, 0x1f54, 0x1f55,
        ] {
            header[2..4].copy_from_slice(&device.to_le_bytes());
            let mut adapter = GpuAdapter::new_added();
            let id = adapter
                .start_with_pci(bar0, bar1, bar2, &mmio, Some(&header))
                .unwrap();
            assert_eq!(adapter.pci_device_id, device);
            assert_eq!(id.boot_id.chip_id, 0x166);
            assert_eq!(id.arch_family, ArchFamily::Turing);
            assert_eq!(id.arch_family.mmu_format(), chip_arch::MmuFormat::Ver2);
            assert_eq!(id.gsp_firmware, Some("gsp_tu10x.bin"));
            assert_eq!(adapter.lifecycle, AdapterLifecycle::Started);
        }

        let mut adapter = GpuAdapter::new_added();
        header[2..4].copy_from_slice(&0x1f04u16.to_le_bytes());
        assert_eq!(
            adapter.start_with_pci(bar0, bar1, bar2, &mmio, Some(&header)),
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
        };
        assert_eq!(
            adapter.start_with_mmio(bar0, bar1, &bad_mmio),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );
        assert_eq!(adapter.lifecycle, AdapterLifecycle::Added);

        let gb202 = MockMmio {
            boot0: 0,
            boot42: (0x1b2 << 20) | (0xa << 16) | (0x1 << 12),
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
