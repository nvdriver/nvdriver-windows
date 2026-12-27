//! Replacement-image gate `_nv000893rm` with actual CPU validation/DCB policy.
//! Selected DCB offset-discovery callbacks remain required owning services.
use super::{rom_bit, rom_dcb, rom_validate};
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub bit_offset_2f8: u32,
    pub primary_510: u32,
    pub dcb_17c: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffsetError {
    Status(NvStatus),
    Safety(rom_validate::SafetyError),
}
/// The actual selected DCB+f8 methods, never success-default callbacks. These
/// discover an offset only; the replacement algorithm and DCB gate stay here.
pub trait OffsetLookup {
    fn legacy_100(&mut self, image: &[u8]) -> Result<u32, OffsetError>;
    fn bit_108(&mut self, image: &[u8], bit_offset: u32) -> Result<u32, OffsetError>;
}
/// Verify a temporary candidate view without replacing the owning image's
/// pointer or length. This models the original unconditional pointer/length
/// restoration; BIT-offset and +510/+17c metadata mutations intentionally
/// survive errors. Actual image object+50 must permit CPU reads, and both
/// primary VBIOS and DCB objects must be present. Caller retains their owner.
/// No source is selected, promoted, or marked ready by this operation.
pub fn verify_replacement<S: OffsetLookup>(
    image: &[u8],
    packed_pci: u32,
    platform_92b: bool,
    dcb_12d: bool,
    state: &mut State,
    lookup: &mut S,
) -> Result<NvStatus, rom_validate::SafetyError> {
    let validation = rom_validate::validate(image, packed_pci, 0x27, platform_92b, [0; 88])?;
    if validation.status != NvStatus::OK {
        return Ok(validation.status);
    }
    let bit = rom_bit::locate(image, state.bit_offset_2f8)?;
    state.bit_offset_2f8 = bit.offset;
    if bit.status != NvStatus::OK {
        return Ok(bit.status);
    }
    if bit.offset != 0 {
        let status = rom_bit::check_versions(image, bit.offset, false);
        if status != NvStatus::OK {
            return Ok(status);
        }
    }
    let offset = if dcb_12d {
        if state.bit_offset_2f8 == 0 {
            return Ok(NvStatus(0x40));
        }
        match lookup.bit_108(image, state.bit_offset_2f8) {
            Ok(offset) => offset,
            Err(OffsetError::Status(NvStatus(0x56))) => match lookup.legacy_100(image) {
                Ok(offset) => offset,
                Err(OffsetError::Status(status)) => return Ok(status),
                Err(OffsetError::Safety(error)) => return Err(error),
            },
            Err(OffsetError::Status(status)) => return Ok(status),
            Err(OffsetError::Safety(error)) => return Err(error),
        }
    } else {
        match lookup.legacy_100(image) {
            Ok(offset) => offset,
            Err(OffsetError::Status(status)) => return Ok(status),
            Err(OffsetError::Safety(error)) => return Err(error),
        }
    };
    // Original formatted byte read zeros the output on bounds failure; its
    // status is ignored here. Do not turn this path into an invented rejection.
    let version = image.get(offset as usize).copied().unwrap_or(0);
    if version & 0xc0 == 0 {
        return Ok(NvStatus::OK);
    }
    rom_dcb::check_signature(image, offset, &mut state.primary_510, &mut state.dcb_17c)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Case {
        spec: [u32; 15],
        status: u32,
        bit: u32,
        primary: u32,
        dcb: u32,
        count: usize,
        trace: [u16; 2],
    }
    include!("rom_patch_vectors.rs");
    struct Lookup {
        legacy: u32,
        bit: u32,
        offset: u32,
        trace: [u16; 2],
        count: usize,
    }
    impl Lookup {
        fn call(&mut self, kind: u16, status: u32) -> Result<u32, OffsetError> {
            self.trace[self.count] = kind;
            self.count += 1;
            if status == 0 {
                Ok(self.offset)
            } else {
                Err(OffsetError::Status(NvStatus(status)))
            }
        }
    }
    impl OffsetLookup for Lookup {
        fn legacy_100(&mut self, _: &[u8]) -> Result<u32, OffsetError> {
            self.call(100, self.legacy)
        }
        fn bit_108(&mut self, _: &[u8], bit: u32) -> Result<u32, OffsetError> {
            assert_ne!(bit, 0);
            self.call(108, self.bit)
        }
    }
    fn put16(data: &mut [u8], offset: usize, value: u16) {
        data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn put32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    #[test]
    fn original_transitive_replacement_policy_and_metadata_match() {
        for (index, case) in PATCH_CASES.iter().enumerate() {
            let [dcb12d, legacy_status, bit_status, selected_offset, version, length, magic, bversion, iversion, btoken, bitpresent, good, platform, existing, declared] =
                case.spec;
            let mut data = [0u8; 2048];
            put16(&mut data, 0, 0xaa55);
            put16(&mut data, 0x18, 0x40);
            put32(&mut data, 0x40, 0x52494350);
            put32(&mut data, 0x44, 0x1db510de);
            data[0x4f] = 3;
            data[0x50] = 2;
            data[0x55] = 0x80;
            if bitpresent != 0 {
                data[0x80..0x86].copy_from_slice(&[0xff, 0xb8, b'B', b'I', b'T', 0]);
                data[0x88..0x8b].copy_from_slice(&[12, 8, 2]);
                data[0x8b] =
                    0u8.wrapping_sub(data[0x80..0x8b].iter().fold(0u8, |s, b| s.wrapping_add(*b)));
                data[0x8c..0x90].copy_from_slice(&[b'B', btoken as u8, 22, 0]);
                put32(&mut data, 0x90, 0x100);
                data[0x94..0x98].copy_from_slice(&[b'i', 1, 11, 0]);
                put32(&mut data, 0x98, 0x180);
                put32(&mut data, 0x100, bversion);
                put32(&mut data, 0x180, iversion);
            }
            let offset = selected_offset as usize;
            data[offset..offset + 4].copy_from_slice(&[version as u8, length as u8, 5, 8]);
            put32(
                &mut data,
                offset + if version == 0x43 { 8 } else { 6 },
                magic,
            );
            data[1023] = 0u8
                .wrapping_sub(data[..1023].iter().fold(0u8, |s, b| s.wrapping_add(*b)))
                .wrapping_add(u8::from(good == 0));
            let mut state = State {
                bit_offset_2f8: existing,
                primary_510: 0xaabbccdd,
                dcb_17c: 0x11223344,
            };
            let mut lookup = Lookup {
                legacy: legacy_status,
                bit: bit_status,
                offset: selected_offset,
                trace: [0; 2],
                count: 0,
            };
            let result = verify_replacement(
                &data[..declared as usize],
                0x1db510de,
                platform != 0,
                dcb12d != 0,
                &mut state,
                &mut lookup,
            )
            .unwrap();
            assert_eq!(result.0, case.status, "case {index} {:?}", case.spec);
            assert_eq!(
                state,
                State {
                    bit_offset_2f8: case.bit,
                    primary_510: case.primary,
                    dcb_17c: case.dcb
                },
                "case {index}"
            );
            assert_eq!(
                (lookup.count, lookup.trace),
                (case.count, case.trace),
                "case {index}"
            );
        }
    }
}
