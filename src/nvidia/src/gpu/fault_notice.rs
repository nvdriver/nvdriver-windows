//! The firmware's notice that a non-replayable MMU fault is queued, and the
//! read-only registers that describe the fault.
//!
//! On R620 GSP-RM sends the notice as GMCAPI event `0x0004_0001`
//! (`MMU_FAULT_QUEUED`, `GMCAPI_ID(MEMORY_MGMT, 1)`), on R580 as RPC event
//! `0x1005`. It arrived at the moment the compute engine stopped in the
//! measurements of issue 277 (RTX 5090, a D3D12 application that released
//! the objects of pending compute work).
//!
//! Nothing here acts on the fault. The decoder and the register list exist
//! so that a capture on the card records which channel faulted, at which
//! address and with which type, before a service path is written.
#![forbid(unsafe_code)]

/// GMCAPI `MMU_FAULT_QUEUED` command id on R620.
pub const GMC_MMU_FAULT_QUEUED: u32 = 0x0004_0001;

/// `NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET`: base of the VF register window.
pub const VF_BASE: u32 = 0x00b8_0000;
/// Index of the non-replayable fault buffer (the replayable one is 1).
pub const NON_REPLAYABLE: u32 = 0;

/// The registers a capture reads when the notice arrives. All are plain
/// reads: none of them clears on read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registers {
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_GET(0)`.
    pub get: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_BUFFER_PUT(0)`.
    pub put: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_ADDR_LO`.
    pub addr_lo: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_ADDR_HI`.
    pub addr_hi: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_INST_LO`.
    pub inst_lo: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_INST_HI`.
    pub inst_hi: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_INFO`.
    pub info: u32,
    /// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_STATUS`.
    pub status: u32,
}

impl Registers {
    /// The VF-window layout of GA102 and later (`dev_vm.h`): buffer
    /// registers at `0x3000 + index * 0x20`, the fault snapshot at `0x3080`.
    pub const fn vf_window() -> Self {
        let buffer = VF_BASE + 0x3000 + NON_REPLAYABLE * 0x20;
        Self {
            get: buffer + 0x08,
            put: buffer + 0x0c,
            addr_lo: VF_BASE + 0x3080,
            addr_hi: VF_BASE + 0x3084,
            inst_lo: VF_BASE + 0x3088,
            inst_hi: VF_BASE + 0x308c,
            info: VF_BASE + 0x3090,
            status: VF_BASE + 0x3094,
        }
    }
}

/// What the notice carried: its declared size and its first seven words
/// (zero where the payload is shorter). Words, not quadwords: a log record
/// prints 32 bits per field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Notice {
    pub size: u32,
    pub words: [u32; 7],
}

/// Decodes a GMCAPI event. `None` unless it is the fault notice. A response
/// frame with the same id is not a notice.
pub fn decode(command: u32, response: bool, size: u32, payload: &[u8]) -> Option<Notice> {
    if response || command != GMC_MMU_FAULT_QUEUED {
        return None;
    }
    let mut words = [0u32; 7];
    for (i, word) in words.iter_mut().enumerate() {
        let mut bytes = [0u8; 4];
        let start = i * 4;
        let end = payload.len().min(start + 4);
        if start < end {
            bytes[..end - start].copy_from_slice(&payload[start..end]);
        }
        *word = u32::from_le_bytes(bytes);
    }
    Some(Notice { size, words })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_fault_notice_decodes() {
        assert_eq!(decode(0x0001_0001, false, 0, &[]), None);
        assert_eq!(decode(GMC_MMU_FAULT_QUEUED, true, 0, &[]), None);
        assert_eq!(
            decode(GMC_MMU_FAULT_QUEUED, false, 0, &[]),
            Some(Notice::default())
        );
    }

    #[test]
    fn a_short_payload_is_zero_extended() {
        let payload = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        let notice = decode(GMC_MMU_FAULT_QUEUED, false, 11, &payload).unwrap();
        assert_eq!(notice.size, 11);
        assert_eq!(notice.words[0], 0x0403_0201);
        assert_eq!(notice.words[1], 0x0807_0605);
        assert_eq!(notice.words[2], 0x000b_0a09);
        assert_eq!(notice.words[3], 0);
    }

    #[test]
    fn a_long_payload_gives_its_first_seven_words() {
        let mut payload = [0u8; 80];
        for (i, b) in payload.iter_mut().enumerate() {
            *b = i as u8;
        }
        let notice = decode(GMC_MMU_FAULT_QUEUED, false, 80, &payload).unwrap();
        assert_eq!(notice.words[6], 0x1b1a_1918);
    }

    #[test]
    fn the_registers_are_those_of_the_non_replayable_buffer() {
        let r = Registers::vf_window();
        assert_eq!(r.get, 0x00b8_3008);
        assert_eq!(r.put, 0x00b8_300c);
        assert_eq!(r.addr_lo, 0x00b8_3080);
        assert_eq!(r.inst_lo, 0x00b8_3088);
        assert_eq!(r.info, 0x00b8_3090);
        assert_eq!(r.status, 0x00b8_3094);
    }
}
