//! R620 platform discovery, per-GPU classification, and Device 00800289.
//! The guest CPUID selector, GPU constructor role, and Device reply are
//! distinct. Capture them before publication, outside escape dispatch.
use crate::gpu::{startup::BootProbe, MmioAccess};
use nv_win_abi::NvStatus;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[repr(u32)]
pub enum Hypervisor {
    Xen,
    Vmware,
    Microsoft,
    Kvm,
}

#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub struct Platform {
    pub hypervisor: Option<Hypervisor>,
    pub guest: bool,
    pub microsoft_child: bool,
    pub microsoft_host: bool,
}

impl Platform {
    /// 1401C4860 / 1401C48F0. Fresh platform object. The ordinary path has
    /// no preexisting host override. The highest recognized leaf wins even
    /// when the lower leaf reports a different vendor or a shorter range.
    pub fn discover(mut cpuid: impl FnMut(u32) -> [u32; 4]) -> Self {
        let mut result = Self::default();
        for slot in 0..16 {
            let [_, b, c, d] = cpuid(0x4000_0000 + slot * 256);
            let signature = [b, c, d];
            let matches = |name: &[u8; 12]| {
                signature
                    .iter()
                    .zip(name.as_chunks::<4>().0)
                    .all(|(value, bytes)| value.to_le_bytes() == *bytes)
            };
            result.hypervisor = if matches(b"XenVMMXenVMM") {
                Some(Hypervisor::Xen)
            } else if matches(b"VMwareVMware") {
                Some(Hypervisor::Vmware)
            } else if matches(b"Microsoft Hv") {
                Some(Hypervisor::Microsoft)
            } else if matches(b"KVMKVMKVM\0\0\0") {
                Some(Hypervisor::Kvm)
            } else {
                continue;
            };
        }
        // 1406607A0 and 1406607B0. Use the fixed feature leaves even
        // when the Microsoft signature was found at a shifted base.
        if result.hypervisor == Some(Hypervisor::Microsoft) {
            let features = cpuid(0x4000_0003)[1];
            let recommendations = cpuid(0x4000_0004)[0];
            result.microsoft_child = features & 0x1001 == 1;
            result.microsoft_host = features & 0x1000 != 0 && recommendations & 0x1000 == 0;
        }
        result.guest = result.hypervisor.is_some() && !result.microsoft_host;
        result
    }

    /// 1401C4AC0. Both the initial selector and the null fallback are 4.
    pub fn selector(self) -> u32 {
        self.hypervisor.map_or(4, |vendor| vendor as u32)
    }
}

/// GPU state used by the Windows Device control. The host-only indicators
/// are supplied after host eligibility checks, never inferred from CPUID.
#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub struct Device {
    pub function: bool,
    pub passthrough: bool,
    pub secondary_function: bool,
    pub flag_5475: bool,
    pub pci_present: bool,
    pub bar1_64: bool,
    pub bar2_nonzero: bool,
}

impl Device {
    /// 140125BF3, 140122B80. Ordinary fresh, single attached GPU with
    /// no cached secondary selector. No firmware operation owns these
    /// reads. A PCI token is acquired independently of whether BAR1 or
    /// BAR2 is present. No token leaves the device out of pass-through.
    #[inline(never)]
    pub fn probe(
        boot: BootProbe,
        platform: Platform,
        io: &impl MmioAccess,
        pci: impl FnMut(u32) -> Option<u32>,
    ) -> Result<Self, NvStatus> {
        let function = boot.is_function();
        let flag_5475 = function && io.read32(4) & 0x30000 == 0x20000;
        let mode = io.read32(4) & 0x30000;
        let secondary = if mode == 0x10000 {
            io.read32(if flag_5475 { 0xf020 } else { 0x8f020 }) & 0x3000
        } else {
            0
        };
        let secondary_function = matches!(secondary, 0x1000 | 0x2000);
        let expected = mode == 0x20000 || mode == 0x10000 && !secondary_function;
        let classification = Self {
            function,
            flag_5475,
            secondary_function,
            ..Self::default()
        }
        .with_pci(platform, pci);
        // 140122FBF. Constructor and classifier sample independently.
        if function != expected {
            return Err(NvStatus(0x40));
        }
        Ok(classification)
    }

    /// 140122EB9..F80. The physical-function flags precede PCI discovery.
    /// BAR read failures use the all-ones value from 1400FD2B0.
    pub fn with_pci(mut self, platform: Platform, mut pci: impl FnMut(u32) -> Option<u32>) -> Self {
        self.pci_present = !self.secondary_function && platform.guest && pci(0).is_some();
        self.passthrough = self.pci_present && !self.flag_5475 && !self.function;
        self.bar1_64 = false;
        self.bar2_nonzero = false;
        if self.passthrough {
            self.bar1_64 = pci(0x14).unwrap_or(u32::MAX) & 6 == 4;
            self.bar2_nonzero = !self.bar1_64 && pci(0x18).unwrap_or(u32::MAX) != 0;
        }
        self
    }

    /// At 140429320 host roles require both platform predicates and either
    /// GPU+547E or the successful eligibility query. The ordinary physical
    /// adapter has no host manager.
    pub fn mode(self, host: Option<HostRoles>) -> u32 {
        if self.function {
            return 2;
        }
        if self.passthrough {
            return 1;
        }
        if let Some(h) = host {
            if h.platform_override && (h.enabled || h.eligible) {
                if h.role_aa9 {
                    return 3;
                }
                if h.role_aaa {
                    return 4;
                }
            }
        }
        0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HostRoles {
    pub platform_override: bool,
    pub enabled: bool,
    pub eligible: bool,
    pub role_aa9: bool,
    pub role_aaa: bool,
}
