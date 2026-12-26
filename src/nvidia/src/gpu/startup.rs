//! NVIDIA 621.01 GPU role selection. Firmware policy and construction
//! sample registers separately, on opposite sides of resource loading.
use super::{
    chip_arch::{NV_PMC_BOOT_0, NV_PMC_BOOT_42},
    MmioAccess,
};

const BOOT1: u32 = 4;
const FUNCTION_MODE: u32 = 0x8f020;

/// The PCI header captured by the PDO bus interface supplies C+14/+18.
/// It is independent of the later GPU-specific PCI register window.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PciIdentity {
    pub device: u16,
    pub subsystem: u16,
}
impl PciIdentity {
    pub fn from_header(header: &[u8; 256]) -> Self {
        Self {
            device: u16::from_le_bytes([header[2], header[3]]),
            subsystem: u16::from_le_bytes([header[0x2e], header[0x2f]]),
        }
    }
}

/// 1400F5AAD builds a temporary descriptor. The boot descriptor consumed
/// by 14010D140 is a different object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareInputs {
    pub pci: PciIdentity,
    pub adapter_type: u32,
    /// C+1A8, set by the alternate adapter entry point.
    pub alternate: bool,
    /// C+1B8.
    pub bypass_eligibility: bool,
    /// Global platform +58 and +59 are both set (1401AA340).
    pub platform_override: bool,
    pub enable_gpu_firmware: Option<u32>,
    pub enable_gpu_firmware_logs: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwarePolicy {
    /// Keep the policy sample for image dispatch. The later constructor
    /// sample must not be substituted for it.
    pub boot42: u32,
    pub prepare: bool,
    pub tolerate_missing: bool,
    pub load_logs: bool,
}

impl FirmwareInputs {
    /// 1400F5A42, 14010E750 and 14010F360. This is the initial pair
    /// of reads. A successful policy decision does not imply a successful
    /// firmware load.
    pub fn evaluate(&self, io: &impl MmioAccess) -> FirmwarePolicy {
        let version = io.read32(NV_PMC_BOOT_42);
        let mode = io.read32(BOOT1);
        let arch = (version >> 24) & 0x3f;
        let implementation = (version >> 20) & 15;
        let config = self.enable_gpu_firmware.unwrap_or(0x12);
        let selector = config & 15;
        let eligible = self.bypass_eligibility
            || if self.platform_override {
                arch > 0x17
            } else {
                arch >= 0x16
            };
        let automatic = !(self.bypass_eligibility || arch == 0x1b && implementation == 0xb)
            && (self.platform_override
                || (mode & 0x30000 != 0x20000 && self.auto_for_chip(arch, config)));
        FirmwarePolicy {
            boot42: version,
            prepare: eligible && (selector == 1 || (selector != 0 && automatic)),
            tolerate_missing: !self.platform_override && config & 16 != 0,
            load_logs: self.enable_gpu_firmware_logs.unwrap_or(2) == 1,
        }
    }

    fn auto_for_chip(&self, arch: u32, config: u32) -> bool {
        // Jump table at 14010F500, then five WORD pairs at 140EAB6E8.
        let use_descriptor = self.alternate || matches!(self.adapter_type, 4 | 5);
        match arch {
            0x1b if config & 32 != 0 => {
                use_descriptor
                    || matches!(
                        (self.pci.device, self.pci.subsystem),
                        (0x2bb5, 0x204e | 0x220b) | (0x2bb9, 0x2091 | 0x2092) | (0x2c3a, 0x21f4)
                    )
            }
            0x18 | 0x1a..=0x3f => use_descriptor,
            _ => false,
        }
    }
}

/// Constructor argument eight at 14010967B. 1402CADC0 subtracts one
/// before storing the selector at G+68.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Role {
    Function = 1,
    GspClient = 2,
    Default = 3,
}
impl Role {
    pub const fn selector(self) -> u16 {
        self as u16 - 1
    }
}

/// The four outputs of 14010D140 that are independent of D+1158. Role is
/// evaluated using the actual preparation result, including partial loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootProbe {
    pub boot0: u32,
    pub boot42: u32,
    pub descriptor_id: u32,
    ordinary: bool,
    function: bool,
}
impl BootProbe {
    /// Ordinary descriptor, D+1160 and D+60 clear.
    pub fn read(io: &impl MmioAccess) -> Self {
        let boot0 = io.read32(NV_PMC_BOOT_0);
        let boot42 = io.read32(NV_PMC_BOOT_42);
        let function = match (io.read32(BOOT1) >> 16) & 3 {
            1 => io.read32(FUNCTION_MODE) & 0x3000 == 0,
            2 => true,
            _ => false,
        };
        Self {
            boot0,
            boot42,
            descriptor_id: 0,
            ordinary: true,
            function,
        }
    }
    /// D+60 uses D+1150. Higher-priority D+1160 uses D+1510 and
    /// optionally samples offset zero of its own D+1168 mapping.
    pub fn supplied(id: u32, alternate: Option<&dyn MmioAccess>) -> Self {
        Self {
            boot0: alternate.map_or(id, |io| io.read32(0)),
            boot42: 0,
            descriptor_id: id,
            ordinary: false,
            function: false,
        }
    }
    /// The fifth output is independent of the role. Its source on the
    /// ordinary path is D+1150, not the PCI header.
    pub const fn has_saved_id(self, saved_id: u32) -> bool {
        self.ordinary && saved_id != 0
    }
    /// This selector precedes the firmware preparation decision.
    pub const fn is_function(self) -> bool {
        self.function
    }
    pub const fn role(self, prepared: bool) -> Role {
        if self.function {
            Role::Function
        } else if prepared && (self.boot42 >> 24) & 63 >= 0x16 {
            Role::GspClient
        } else {
            Role::Default
        }
    }
}
