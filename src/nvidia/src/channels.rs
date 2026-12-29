//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` GPFIFO descriptor and pushbuffer method codecs.
//!
//! Ported from `nvdriver/src/nvidia/src/channels.rs` (Maxwell -> Hopper/Blackwell).

use crate::gpu::chip_arch::ArchFamily;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFormat {
    MaxwellKernel,
    Turing,
    Hopper { segment_base: u64 },
}

impl HostFormat {
    pub const fn for_family(family: ArchFamily, segment_base: u64) -> Self {
        match family {
            ArchFamily::Kepler
            | ArchFamily::Maxwell1
            | ArchFamily::Maxwell2
            | ArchFamily::Pascal
            | ArchFamily::Volta => Self::MaxwellKernel,
            ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada => Self::Turing,
            ArchFamily::Hopper
            | ArchFamily::Blackwell1
            | ArchFamily::Blackwell2
            | ArchFamily::Rubin => Self::Hopper { segment_base },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    Unaligned,
    Empty,
    LengthOverflow,
    AddressOverflow,
    SegmentMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct GpEntry(pub u64);

impl GpEntry {
    pub const NOP: Self = Self(0);

    pub fn encode(
        format: HostFormat,
        address: u64,
        bytes: u32,
        wait: bool,
    ) -> Result<Self, EncodeError> {
        if address & 3 != 0 || bytes & 3 != 0 {
            return Err(EncodeError::Unaligned);
        }
        if bytes == 0 {
            return Err(EncodeError::Empty);
        }
        if bytes >> 2 > 0x1f_ffff {
            return Err(EncodeError::LengthOverflow);
        }
        let end = address
            .checked_add(u64::from(bytes) - 1)
            .ok_or(EncodeError::AddressOverflow)?;
        let low_mask = (1u64 << 40) - 1;
        match format {
            HostFormat::Hopper { segment_base } => {
                if segment_base & low_mask != 0
                    || address & !low_mask != segment_base
                    || end & !low_mask != segment_base
                {
                    return Err(EncodeError::SegmentMismatch);
                }
            }
            _ if end > low_mask => return Err(EncodeError::AddressOverflow),
            _ => {}
        }
        let low = (address as u32) & !3;
        let high = ((address >> 32) as u32 & 0xff)
            | ((bytes >> 2) << 10)
            | if matches!(format, HostFormat::MaxwellKernel) {
                1 << 8
            } else {
                0
            }
            | if wait { 1 << 31 } else { 0 };
        Ok(Self(u64::from(low) | (u64::from(high) << 32)))
    }

    pub const fn to_le_bytes(self) -> [u8; 8] {
        self.0.to_le_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodMode {
    Increment,
    NonIncrement,
    IncrementOnce,
}

/// Encodes a counted pushbuffer method header. Method offsets are byte offsets.
pub fn method_header(
    mode: MethodMode,
    method: u32,
    subchannel: u8,
    count: u16,
) -> Result<u32, EncodeError> {
    if method & 3 != 0 {
        return Err(EncodeError::Unaligned);
    }
    if method >> 2 > 0xfff || subchannel > 7 {
        return Err(EncodeError::AddressOverflow);
    }
    if count == 0 {
        return Err(EncodeError::Empty);
    }
    if count > 0x1fff {
        return Err(EncodeError::LengthOverflow);
    }
    let opcode = match mode {
        MethodMode::Increment => 1,
        MethodMode::NonIncrement => 3,
        MethodMode::IncrementOnce => 5,
    };
    Ok((opcode << 29) | (u32::from(count) << 16) | (u32::from(subchannel) << 13) | (method >> 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpfifo_entry_and_method_header_match_nvdriver() {
        let a = GpEntry::encode(HostFormat::MaxwellKernel, 0x1234567800, 4096, true).unwrap();
        let b = GpEntry::encode(HostFormat::Turing, 0x1234567800, 4096, true).unwrap();
        assert_eq!(a.0 ^ b.0, 1u64 << 40);
        assert_eq!(b.0, 0x8010001234567800);
        assert_eq!(
            method_header(MethodMode::Increment, 0x100, 2, 3),
            Ok(0x20034040)
        );
    }
}
