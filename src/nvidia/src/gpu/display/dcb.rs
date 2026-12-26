//! VBIOS DCB 4.x display output parser and EDID 1.4 validator/builder.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/{rom_dcb.rs,display_outputs.rs}` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use nv_win_abi::NvStatus;

pub const DCB_SIGNATURE: u32 = 0x4edc_bdcb;
pub const MAX_DCB_OUTPUTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DcbDeviceType {
    Crt = 0,
    Tv = 1,
    Tmds = 2,
    Lvds = 3,
    Sdi = 5,
    Dp = 6,
    Eol = 0xe,
    Skip = 0xf,
}

impl DcbDeviceType {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v & 0xf {
            0 => Some(Self::Crt),
            1 => Some(Self::Tv),
            2 => Some(Self::Tmds),
            3 => Some(Self::Lvds),
            5 => Some(Self::Sdi),
            6 => Some(Self::Dp),
            0xe => Some(Self::Eol),
            0xf => Some(Self::Skip),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DcbOutputEntry {
    pub valid: bool,
    pub device_type: DcbDeviceType,
    pub head_mask: u8,
    pub or_mask: u8,
    pub connector_index: u8,
    pub i2c_port: u8,
}

impl DcbOutputEntry {
    pub const fn empty() -> Self {
        Self {
            valid: false,
            device_type: DcbDeviceType::Eol,
            head_mask: 0,
            or_mask: 0,
            connector_index: 0,
            i2c_port: 0,
        }
    }
}

/// Parses a VBIOS DCB 4.x table at `dcb_offset` into up to `MAX_DCB_OUTPUTS` entries.
pub fn parse_dcb4x(
    vbios: &[u8],
    dcb_offset: usize,
    out: &mut [DcbOutputEntry; MAX_DCB_OUTPUTS],
) -> Result<usize, NvStatus> {
    if dcb_offset + 23 > vbios.len() {
        return Err(NvStatus::INVALID_DATA);
    }
    let version = vbios[dcb_offset];
    if !(0x40..=0x43).contains(&version) {
        return Err(NvStatus::INVALID_DATA);
    }
    let hdr_len = usize::from(vbios[dcb_offset + 1]);
    let entry_count = usize::from(vbios[dcb_offset + 2]);
    let entry_size = usize::from(vbios[dcb_offset + 3]);
    let sig = u32::from_le_bytes([
        vbios[dcb_offset + 6],
        vbios[dcb_offset + 7],
        vbios[dcb_offset + 8],
        vbios[dcb_offset + 9],
    ]);
    if sig != DCB_SIGNATURE || (entry_count > 0 && entry_size != 8) {
        return Err(NvStatus::INVALID_DATA);
    }

    let entries_start = dcb_offset
        .checked_add(hdr_len)
        .ok_or(NvStatus::INVALID_DATA)?;
    let mut found = 0usize;
    for i in 0..entry_count {
        let off = entries_start + i * 8;
        if off + 8 > vbios.len() {
            break;
        }
        let w0 = u32::from_le_bytes([vbios[off], vbios[off + 1], vbios[off + 2], vbios[off + 3]]);
        if w0 == 0 {
            break;
        }
        let Some(dev_type) = DcbDeviceType::from_u8((w0 & 0xf) as u8) else {
            continue;
        };
        if dev_type == DcbDeviceType::Eol {
            break;
        }
        if dev_type == DcbDeviceType::Skip {
            continue;
        }
        if found < MAX_DCB_OUTPUTS {
            out[found] = DcbOutputEntry {
                valid: true,
                device_type: dev_type,
                i2c_port: ((w0 >> 4) & 0xf) as u8,
                head_mask: ((w0 >> 8) & 0xf) as u8,
                connector_index: ((w0 >> 12) & 0xf) as u8,
                or_mask: ((w0 >> 24) & 0xf) as u8,
            };
            found += 1;
        }
    }
    Ok(found)
}

/// Validates a 128-byte EDID 1.x base block (header magic + byte sum == 0 mod 256).
pub fn validate_edid_block(edid: &[u8]) -> bool {
    if edid.len() < 128 {
        return false;
    }
    const MAGIC: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    if edid[0..8] != MAGIC {
        return false;
    }
    let sum: u8 = edid[..128].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    sum == 0
}

/// Builds a valid checksummed 128-byte EDID 1.4 block for a 3840x2160 virtual/DP monitor.
pub fn build_default_4k_edid(out: &mut [u8; 128]) {
    out.fill(0);
    out[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
    // Manufacturer ID "NVD", product 0x5090, EDID 1.4
    out[8] = 0x3a;
    out[9] = 0xc4;
    out[10] = 0x90;
    out[11] = 0x50;
    out[18] = 1;
    out[19] = 4;
    // Digital input, 10-bit color, DisplayPort
    out[20] = 0xa5;
    out[21] = 70; // 70 cm
    out[22] = 39; // 39 cm
    out[23] = 120; // gamma 2.2
    out[24] = 0x06; // RGB444 + preferred timing
                    // Preferred DTD at byte 54: 3840x2160 @ 60Hz (pixel clock 533.25 MHz -> 53325 / 10kHz)
    let pclk: u16 = 53325;
    out[54..56].copy_from_slice(&pclk.to_le_bytes());
    out[56] = (3840 & 0xff) as u8;
    out[57] = 160; // hblank low
    out[58] = 0xf0; // hactive high nibble (3840 >> 8 == 0xf)
    out[59] = (2160 & 0xff) as u8;
    out[60] = 62; // vblank low
    out[61] = 0x80; // vactive high nibble (2160 >> 8 == 0x8)
    let partial: u8 = out[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    out[127] = 0u8.wrapping_sub(partial);
}

/// Decodes an EDID 2-byte Standard Timing Descriptor `(byte0, byte1)` into `(width, height, refresh_hz)`.
///
/// Mirrors Linux `nvdriver` PR #828 (`847c73e6`): in EDID 1.2 and earlier (`version == 1 && revision < 3`),
/// aspect ratio code `0` means `1:1` (historical VESA EDID 1.0–1.2), whereas EDID 1.3+ uses `16:10`.
pub const fn decode_edid_standard_timing(
    byte0: u8,
    byte1: u8,
    edid_version: u8,
    edid_revision: u8,
) -> Option<(u32, u32, u32)> {
    if (byte0 == 0x01 && byte1 == 0x01) || (byte0 == 0x00 && byte1 == 0x00) {
        return None;
    }
    let width = ((byte0 as u32) + 31) * 8;
    let aspect = (byte1 >> 6) & 0x3;
    let height = match aspect {
        0 => {
            if edid_version == 1 && edid_revision < 3 {
                width // EDID 1.0..1.2 historical 1:1 aspect ratio
            } else {
                (width * 10) / 16 // EDID 1.3+ 16:10
            }
        }
        1 => (width * 3) / 4,  // 4:3
        2 => (width * 4) / 5,  // 5:4
        _ => (width * 9) / 16, // 16:9
    };
    let refresh_hz = ((byte1 & 0x3f) as u32) + 60;
    Some((width, height, refresh_hz))
}
