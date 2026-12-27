//! Multi-architecture GPU chip identity decoder aligned 1:1 with `nvdriver/src/nvidia/src/gpu/chip_arch.rs`.
//!
//! Bit-exact decoding of `PMC_BOOT_0` (`0x0`) and `PMC_BOOT_42` (`0xa00`) matches `_nv030823rm`.

/// `NV_PMC_BOOT_0` BAR0 register offset.
pub const NV_PMC_BOOT_0: u32 = 0x0000_0000;
/// `NV_PMC_BOOT_42` BAR0 register offset.
pub const NV_PMC_BOOT_42: u32 = 0x0000_0a00;

/// Decoded `PMC_BOOT_0` + `PMC_BOOT_42` identity tuple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootId {
    pub architecture: u32,
    pub implementation: u32,
    pub chip_id: u32,
    pub major_rev: u32,
    pub minor_rev: u32,
    pub minor_ext_rev: u32,
    pub boot0_arch: u32,
    pub boot0_impl: u32,
    pub boot0_major: u32,
    pub boot0_minor: u32,
}

impl BootId {
    /// Exact `_nv030823rm` decode of `(PMC_BOOT_0, PMC_BOOT_42)`.
    pub const fn decode(boot0: u32, boot42: u32) -> Self {
        let arch_impl_42 = boot42 >> 20;
        Self {
            architecture: arch_impl_42 & 0x3f0,
            implementation: arch_impl_42 & 0xf,
            chip_id: arch_impl_42 & 0x3ff,
            major_rev: (boot42 >> 16) & 0xf,
            minor_rev: (boot42 >> 12) & 0xf,
            minor_ext_rev: (boot42 >> 8) & 0xf,
            boot0_arch: (((boot0 >> 3) & 0x20) | ((boot0 >> 24) & 0x1f)) << 4,
            boot0_impl: (boot0 >> 20) & 0xf,
            boot0_major: (boot0 >> 4) & 0xf,
            boot0_minor: boot0 & 0xf,
        }
    }

    /// True for GP10x Pascal (GP102–GP108): legacy `PMC_BOOT_0` architecture
    /// `0x130` with a nonzero implementation. GP100 is also `0x130` but has
    /// implementation `0`.
    pub const fn is_gp10x(&self) -> bool {
        self.boot0_arch == 0x130 && self.boot0_impl != 0
    }

    /// 6-bit `PMC_BOOT_42` architecture number (`0x11..=0x1c`).
    pub const fn boot42_arch(&self) -> u32 {
        self.architecture >> 4
    }

    pub const fn arch_family(&self) -> Option<ArchFamily> {
        ArchFamily::from_boot42_arch(self.boot42_arch())
    }
}

/// GMMU page-table format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmuFormat {
    Ver1,
    Ver2,
    Ver3,
}

/// GPU architecture families supported across `nvdriver` and `nvdriver-windows`.
///
/// Discriminants are serialized directly in `QueryChipIdentity` native escape replies,
/// so existing family numbers must remain stable across releases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ArchFamily {
    Maxwell1 = 0,
    Maxwell2 = 1,
    Pascal = 2,
    Volta = 3,
    Turing = 4,
    Ampere = 5,
    Hopper = 6,
    Ada = 7,
    Blackwell1 = 8,
    Blackwell2 = 9,
    Rubin = 10,
    Kepler = 11,
}

/// Kepler primary class generations across GK10x (A), GK11x (B), and GK20x (B with A channel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeplerClassSet {
    GenerationA,
    GenerationB,
    GenerationBWithGenerationAChannel,
}

pub const fn kepler_class_set(boot42_arch: u32, boot42_impl: u32) -> KeplerClassSet {
    match (boot42_arch, boot42_impl) {
        (0x0f, 0..=2) => KeplerClassSet::GenerationB,
        (0x10, 6 | 8) => KeplerClassSet::GenerationBWithGenerationAChannel,
        _ => KeplerClassSet::GenerationA,
    }
}

impl ArchFamily {
    pub const fn from_boot42_arch(arch: u32) -> Option<Self> {
        match arch {
            0x0e..=0x10 => Some(Self::Kepler),
            0x11 => Some(Self::Maxwell1),
            0x12 => Some(Self::Maxwell2),
            0x13 => Some(Self::Pascal),
            0x14 | 0x15 => Some(Self::Volta),
            0x16 => Some(Self::Turing),
            0x17 => Some(Self::Ampere),
            0x18 => Some(Self::Hopper),
            0x19 => Some(Self::Ada),
            0x1a => Some(Self::Blackwell1),
            0x1b => Some(Self::Blackwell2),
            0x1c => Some(Self::Rubin),
            _ => None,
        }
    }

    pub const fn from_boot0_arch(arch: u32) -> Option<Self> {
        match arch {
            0x0e0..=0x10f => Some(Self::Kepler),
            0x110..=0x11f => Some(Self::Maxwell1),
            0x120..=0x12f => Some(Self::Maxwell2),
            0x130..=0x13f => Some(Self::Pascal),
            // GV100 (0x140) and the Tegra194 integrated GV11B (0x150).
            0x140..=0x15f => Some(Self::Volta),
            0x160..=0x16f => Some(Self::Turing),
            0x170..=0x17f => Some(Self::Ampere),
            0x180..=0x18f => Some(Self::Hopper),
            0x190..=0x19f => Some(Self::Ada),
            0x1a0..=0x1af => Some(Self::Blackwell1),
            0x1b0..=0x1bf => Some(Self::Blackwell2),
            0x1c0..=0x1cf => Some(Self::Rubin),
            _ => None,
        }
    }

    pub const fn mmu_format(self) -> MmuFormat {
        match self {
            Self::Kepler | Self::Maxwell1 | Self::Maxwell2 => MmuFormat::Ver1,
            Self::Pascal | Self::Volta | Self::Turing | Self::Ampere | Self::Ada => MmuFormat::Ver2,
            Self::Hopper | Self::Blackwell1 | Self::Blackwell2 | Self::Rubin => MmuFormat::Ver3,
        }
    }

    pub const fn is_pre_gsp(self) -> bool {
        matches!(
            self,
            Self::Kepler | Self::Maxwell1 | Self::Maxwell2 | Self::Pascal | Self::Volta
        )
    }

    pub const fn requires_gsp(self) -> bool {
        matches!(
            self,
            Self::Hopper | Self::Blackwell1 | Self::Blackwell2 | Self::Rubin
        )
    }

    /// Returns `true` for families that boot via GSP-RM (`Turing` through `Rubin`).
    pub const fn uses_gsp_rm(self) -> bool {
        !self.is_pre_gsp()
    }
}

/// Primary RM engine class IDs for a GPU family and implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrimaryClasses {
    pub compute: u16,
    pub graphics: u16,
    pub channel: u16,
    pub copy: u16,
}

impl PrimaryClasses {
    pub const fn new(compute: u16, graphics: u16, channel: u16, copy: u16) -> Self {
        Self {
            compute,
            graphics,
            channel,
            copy,
        }
    }
}

const fn kepler_primary_classes(class_set: KeplerClassSet) -> PrimaryClasses {
    match class_set {
        KeplerClassSet::GenerationA => PrimaryClasses::new(0xa0c0, 0xa097, 0xa06f, 0xa0b5),
        KeplerClassSet::GenerationB => PrimaryClasses::new(0xa1c0, 0xa197, 0xa16f, 0xa0b5),
        KeplerClassSet::GenerationBWithGenerationAChannel => {
            PrimaryClasses::new(0xa1c0, 0xa197, 0xa06f, 0xa0b5)
        }
    }
}

/// Selects the exact primary class metadata for a `(family, boot42_arch, boot42_impl)` tuple.
pub const fn primary_classes_for_chip(
    family: ArchFamily,
    boot42_arch: u32,
    boot42_impl: u32,
) -> PrimaryClasses {
    match family {
        ArchFamily::Kepler => kepler_primary_classes(kepler_class_set(boot42_arch, boot42_impl)),
        _ => primary_classes(family, boot42_impl),
    }
}

/// Primary engine class IDs by architecture family and `PMC_BOOT_42` implementation ID.
pub const fn primary_classes(family: ArchFamily, boot42_impl: u32) -> PrimaryClasses {
    match (family, boot42_impl) {
        (ArchFamily::Kepler, _) => kepler_primary_classes(KeplerClassSet::GenerationA),
        (ArchFamily::Maxwell1, _) => PrimaryClasses::new(0xb0c0, 0xb097, 0xb06f, 0xb0b5),
        (ArchFamily::Maxwell2, _) => PrimaryClasses::new(0xb1c0, 0xb197, 0xb06f, 0xb0b5),
        (ArchFamily::Pascal, 0) => PrimaryClasses::new(0xc0c0, 0xc097, 0xc06f, 0xc0b5),
        (ArchFamily::Pascal, _) => PrimaryClasses::new(0xc1c0, 0xc197, 0xc06f, 0xc1b5),
        (ArchFamily::Volta, _) => PrimaryClasses::new(0xc3c0, 0xc397, 0xc36f, 0xc3b5),
        (ArchFamily::Turing, _) => PrimaryClasses::new(0xc5c0, 0xc597, 0xc46f, 0xc5b5),
        (ArchFamily::Ampere, 0) => PrimaryClasses::new(0xc6c0, 0xc697, 0xc56f, 0xc6b5),
        (ArchFamily::Ampere, _) => PrimaryClasses::new(0xc7c0, 0xc797, 0xc56f, 0xc7b5),
        (ArchFamily::Ada, _) => PrimaryClasses::new(0xc9c0, 0xc997, 0xc56f, 0xc7b5),
        (ArchFamily::Hopper, _) => PrimaryClasses::new(0xcbc0, 0xcb97, 0xc86f, 0xc8b5),
        (ArchFamily::Blackwell1, _) => PrimaryClasses::new(0xcdc0, 0xcd97, 0xc96f, 0xc9b5),
        (ArchFamily::Blackwell2, _) => PrimaryClasses::new(0xcec0, 0xce97, 0xca6f, 0xcab5),
        (ArchFamily::Rubin, _) => PrimaryClasses::new(0xcfc0, 0xcf97, 0xcb6f, 0xcbb5),
    }
}

/// Static HAL profile for a discrete GPU chip in NVIDIA 580.178.04.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipProfile {
    pub family: ArchFamily,
    pub boot42_arch: u8,
    pub boot42_impl: u8,
    pub mmu_format: MmuFormat,
    /// Primary Compute class ID (verified against `_nv041172rm`).
    pub compute_class: u16,
    /// Primary 3D class ID (verified against `_nv041172rm`).
    pub three_d_class: u16,
    /// Primary GPFIFO channel class ID (verified against `_nv000100rm`).
    pub channel_class: u16,
    /// Primary DMA Copy Engine class ID (verified against `_nv039713rm`).
    pub copy_engine_class: u16,
    /// Primary Usermode doorbell class ID (verified against `_nv046795rm` / `.rodata` class tables).
    pub usermode_class: Option<u16>,
    /// Shipped 580.178.04 GSP-RM ELF firmware filename (`gsp_tu10x.bin` or `gsp_ga10x.bin`), when supported.
    pub gsp_firmware: Option<&'static str>,
    /// GSP-RM capability from `_nv031458rm`.
    pub gsp_supported: bool,
    pub gsp_default: bool,
}

/// Resolves the static [`ChipProfile`] for a `(boot42_arch, boot42_impl)` pair.
pub fn profile_for(boot42_arch: u32, boot42_impl: u32) -> Option<ChipProfile> {
    let family = ArchFamily::from_boot42_arch(boot42_arch)?;
    let classes = primary_classes_for_chip(family, boot42_arch, boot42_impl);
    let usermode_class = match family {
        ArchFamily::Kepler | ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => {
            None
        }
        ArchFamily::Volta => Some(0xc361),
        ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada => Some(0xc461),
        ArchFamily::Hopper | ArchFamily::Blackwell1 => Some(0xc661),
        ArchFamily::Blackwell2 | ArchFamily::Rubin => Some(0xc761),
    };
    let gsp_supported = (boot42_arch & 0x3f) > 0x15;
    let gsp_default =
        gsp_supported && !((boot42_arch & 0x3f) == 0x1b && (boot42_impl & 0xf) == 0xb);
    let gsp_firmware = if !gsp_supported {
        None
    } else if family == ArchFamily::Turing || (family == ArchFamily::Ampere && boot42_impl == 0) {
        Some("gsp_tu10x.bin")
    } else {
        Some("gsp_ga10x.bin")
    };
    Some(ChipProfile {
        family,
        boot42_arch: boot42_arch as u8,
        boot42_impl: boot42_impl as u8,
        mmu_format: family.mmu_format(),
        compute_class: classes.compute,
        three_d_class: classes.graphics,
        channel_class: classes.channel,
        copy_engine_class: classes.copy,
        usermode_class,
        gsp_firmware,
        gsp_supported,
        gsp_default,
    })
}

/// Pre-GSP discrete chip identifiers (`nvdriver` `legacy_hal::chip::ChipId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyChipId {
    Gk104,
    Gk106,
    Gk107,
    Gm107,
    Gm108,
    Gm200,
    Gm204,
    Gm206,
    Gp100,
    Gp102,
    Gp104,
    Gp106,
    Gp107,
    Gp108,
}

impl LegacyChipId {
    pub const fn is_kepler(self) -> bool {
        matches!(self, Self::Gk104 | Self::Gk106 | Self::Gk107)
    }

    pub const fn is_maxwell(self) -> bool {
        matches!(
            self,
            Self::Gm107 | Self::Gm108 | Self::Gm200 | Self::Gm204 | Self::Gm206
        )
    }

    pub const fn is_maxwell_gen1(self) -> bool {
        matches!(self, Self::Gm107 | Self::Gm108)
    }

    pub const fn is_pascal(self) -> bool {
        matches!(
            self,
            Self::Gp100 | Self::Gp102 | Self::Gp104 | Self::Gp106 | Self::Gp107 | Self::Gp108
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_gb202_rtx_5090_and_gv100() {
        // Synthetic GB202 A1 PMC_BOOT_42: arch=0x1b, impl=0x2, major=0xa, minor=0x1
        let gb202_boot42 = (0x1b2_u32 << 20) | (0xa << 16) | (0x1 << 12);
        let id = BootId::decode(0, gb202_boot42);
        assert_eq!(id.boot42_arch(), 0x1b);
        assert_eq!(id.implementation, 0x2);
        assert_eq!(id.chip_id, 0x1b2);
        assert_eq!(id.major_rev, 0xa);
        assert_eq!(id.minor_rev, 0x1);
        assert_eq!(id.arch_family(), Some(ArchFamily::Blackwell2));
        assert_eq!(id.arch_family().unwrap().mmu_format(), MmuFormat::Ver3);
        assert!(id.arch_family().unwrap().requires_gsp());

        // GV100 A1: arch=0x14, impl=0x0
        let gv100_boot42 = (0x140_u32 << 20) | (0xa << 16) | (0x1 << 12);
        let gv = BootId::decode(0, gv100_boot42);
        assert_eq!(gv.arch_family(), Some(ArchFamily::Volta));
        assert!(gv.arch_family().unwrap().is_pre_gsp());
        assert_eq!(gv.arch_family().unwrap().mmu_format(), MmuFormat::Ver2);

        // Rubin GR100: arch=0x1c
        let gr100_boot42 = 0x1c0_u32 << 20;
        let gr = BootId::decode(0, gr100_boot42);
        assert_eq!(gr.arch_family(), Some(ArchFamily::Rubin));
        assert_eq!(gr.arch_family().unwrap().mmu_format(), MmuFormat::Ver3);
    }

    #[test]
    fn arch_family_wire_discriminants_are_stable() {
        assert_eq!(ArchFamily::Maxwell1 as u32, 0);
        assert_eq!(ArchFamily::Maxwell2 as u32, 1);
        assert_eq!(ArchFamily::Pascal as u32, 2);
        assert_eq!(ArchFamily::Volta as u32, 3);
        assert_eq!(ArchFamily::Turing as u32, 4);
        assert_eq!(ArchFamily::Ampere as u32, 5);
        assert_eq!(ArchFamily::Hopper as u32, 6);
        assert_eq!(ArchFamily::Ada as u32, 7);
        assert_eq!(ArchFamily::Blackwell1 as u32, 8);
        assert_eq!(ArchFamily::Blackwell2 as u32, 9);
        assert_eq!(ArchFamily::Rubin as u32, 10);
        assert_eq!(ArchFamily::Kepler as u32, 11);
    }
}
