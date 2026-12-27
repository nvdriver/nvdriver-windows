//! Multi-architecture NVLink 1.0–5.0 capabilities and `NV2080_CTRL_CMD_NVLINK_GET_NVLINK_CAPS`
//! (`0x20803001`, 48 bytes) encoder.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/nvlink.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::chip_arch::ArchFamily;
use nv_win_abi::NvStatus;

pub const CAPS_PARAMS_BYTES: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NvlinkVersion {
    None = 0,
    V1_0 = 1,
    V2_0 = 2,
    // `NV2080_CTRL_NVLINK_CAPS_NVLINK_VERSION_*`: 3 is not a version code (#233).
    V2_2 = 4,
    V3_0 = 5,
    V3_1 = 6,
    V4_0 = 7,
    V5_0 = 8,
}

/// `NV2080_CTRL_NVLINK_CAPS_SLI_BRIDGE_SENSABLE` (byte 0 of `capsTbl`): a property of the
/// board's links, not of the protocol version.
const CAPS_SLI_BRIDGE_SENSABLE: u32 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvlinkProfile {
    pub version: NvlinkVersion,
    pub max_links: u8,
    pub caps_tbl: u32,
}

impl NvlinkProfile {
    pub const fn caps_tbl_for_version(version: NvlinkVersion, enabled: bool) -> u32 {
        let mut lo: u32 = match version {
            NvlinkVersion::None => return 0,
            NvlinkVersion::V1_0 => 0x0f,
            _ => 0x1f,
        };
        let mut hi: u32 = match version {
            NvlinkVersion::None => 0,
            NvlinkVersion::V1_0 | NvlinkVersion::V2_0 => 0x01,
            // L0 and L2.
            NvlinkVersion::V2_2
            | NvlinkVersion::V3_0
            | NvlinkVersion::V3_1
            | NvlinkVersion::V4_0 => 0x05,
            NvlinkVersion::V5_0 => 0x03,
        };
        if enabled {
            hi |= 0x10;
        }
        lo |= hi << 8;
        lo
    }

    pub const fn for_family(family: ArchFamily) -> Self {
        match family {
            ArchFamily::Kepler | ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Ada => {
                Self {
                    version: NvlinkVersion::None,
                    max_links: 0,
                    caps_tbl: 0,
                }
            }
            ArchFamily::Pascal => Self {
                version: NvlinkVersion::V1_0,
                max_links: 4,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V1_0, true),
            },
            ArchFamily::Volta => Self {
                version: NvlinkVersion::V2_0,
                max_links: 6,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V2_0, true),
            },
            // TU102 stock capsTbl is 0x159f (measured with the Linux driver's stock
            // capture): its links can sense an SLI bridge.
            ArchFamily::Turing => Self {
                version: NvlinkVersion::V2_2,
                max_links: 2,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V2_2, true)
                    | CAPS_SLI_BRIDGE_SENSABLE,
            },
            ArchFamily::Ampere => Self {
                version: NvlinkVersion::V3_0,
                max_links: 12,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V3_0, true),
            },
            ArchFamily::Hopper => Self {
                version: NvlinkVersion::V4_0,
                max_links: 18,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V4_0, true),
            },
            ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin => Self {
                version: NvlinkVersion::V5_0,
                max_links: 18,
                caps_tbl: Self::caps_tbl_for_version(NvlinkVersion::V5_0, true),
            },
        }
    }
}

/// Encodes `NV2080_CTRL_CMD_NVLINK_GET_NVLINK_CAPS` (`0x20803001`, 48 bytes).
pub fn encode_caps(
    profile: NvlinkProfile,
    discovered_mask: u64,
    enabled_mask: u64,
    out: &mut [u8],
) -> NvStatus {
    if out.len() < CAPS_PARAMS_BYTES {
        return NvStatus::INVALID_ARGUMENT;
    }
    for b in out.iter_mut() {
        *b = core::hint::black_box(0);
    }
    let ver = profile.version as u8;
    let ver_word = u32::from_le_bytes([ver, ver, ver, ver]);
    out[0x00..0x04].copy_from_slice(&profile.caps_tbl.to_le_bytes());
    out[0x04..0x08].copy_from_slice(&ver_word.to_le_bytes());
    out[0x08..0x0c].copy_from_slice(&(discovered_mask as u32).to_le_bytes());
    out[0x0c..0x10].copy_from_slice(&(enabled_mask as u32).to_le_bytes());
    if discovered_mask != 0 {
        out[0x10..0x14].copy_from_slice(&1u32.to_le_bytes());
        out[0x18..0x20].copy_from_slice(&discovered_mask.to_le_bytes());
    }
    if enabled_mask != 0 {
        out[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());
        out[0x28..0x30].copy_from_slice(&enabled_mask.to_le_bytes());
    }
    NvStatus::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_codes_and_caps_match_stock() {
        assert_eq!(NvlinkVersion::V2_0 as u8, 2);
        assert_eq!(NvlinkVersion::V2_2 as u8, 4);
        assert_eq!(NvlinkVersion::V3_0 as u8, 5);
        assert_eq!(NvlinkVersion::V3_1 as u8, 6);
        assert_eq!(NvlinkVersion::V4_0 as u8, 7);
        assert_eq!(NvlinkVersion::V5_0 as u8, 8);
        // V100-SXM2 stock capsTbl.
        assert_eq!(
            NvlinkProfile::for_family(ArchFamily::Volta).caps_tbl,
            0x111f
        );
        // TU102 stock capsTbl: L0 and L2, SLI bridge sensable.
        let turing = NvlinkProfile::for_family(ArchFamily::Turing);
        assert_eq!(turing.caps_tbl, 0x159f);
        let mut out = [0xa5u8; CAPS_PARAMS_BYTES];
        assert_eq!(encode_caps(turing, 3, 3, &mut out), NvStatus::OK);
        assert_eq!(&out[..8], &[0x9f, 0x15, 0, 0, 4, 4, 4, 4]);
        assert_eq!(NvlinkProfile::for_family(ArchFamily::Ada).caps_tbl, 0);
    }
}
