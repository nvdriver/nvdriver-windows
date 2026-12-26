//! VidMm geometry from the 621.01 adapter and device VA-control response.
//! A single OS root spans multiple hardware directories. Physical page-table
//! updates have to be ordered with paging work before advertising these caps.
use nv_win_abi::{wddm::QueryGpuMmuCaps, NtStatus, Wire};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressWidth {
    Narrow = 40,
    Wide = 44,
}

impl AddressWidth {
    /// 1418c1bda, 1418b2e7c and 140e0dc90. Bit 7 identifies linked operation.
    pub const fn select(major: u32, build: u32, architecture: u32, adapter_flags: u8) -> Self {
        if adapter_flags & 0x80 == 0 && major >= 10 && build >= 22621 && architecture >= 0x1a0 {
            Self::Wide
        } else {
            Self::Narrow
        }
    }

    pub const fn root_pages(self) -> usize {
        1 << (self as u32 - 38)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub width: AddressWidth,
    /// Device 00801806h +4 (14196bbd9), initialized to 27 until that succeeds.
    coverage_shift: u32,
    large_pages: bool,
    expanded_middle: bool,
}

impl Geometry {
    /// The initial values can subsequently be overridden by settings.
    pub const fn defaults(width: AddressWidth, shift: u32, version: u32, build: u32) -> Self {
        Self::new(width, shift, version, build <= 0x3810, build > 0x3810)
    }

    pub const fn new(
        width: AddressWidth,
        shift: u32,
        version: u32,
        expand: bool,
        large: bool,
    ) -> Self {
        let large_pages = version >= 0x2100 && large;
        Self {
            width,
            coverage_shift: shift,
            large_pages,
            expanded_middle: expand && !large_pages,
        }
    }

    pub const fn middle_entry_bytes(self) -> usize {
        if self.expanded_middle {
            256
        } else {
            16
        }
    }

    pub const fn coverage(self) -> u64 {
        1u64.wrapping_shl(self.coverage_shift.wrapping_add(if self.expanded_middle {
            4
        } else {
            0
        }))
    }

    /// Query 13, 1419526f0. Only nine low capability bits and one legacy
    /// behavior bit belong to this handler. Keep the rest of the caller's data.
    pub fn write_caps(self, out: &mut [u8]) -> Result<(), NtStatus> {
        let bytes = out
            .get_mut(..QueryGpuMmuCaps::SIZE)
            .ok_or(NtStatus::INVALID_PARAMETER)?;
        let prior = QueryGpuMmuCaps::decode(bytes).map_err(|_| NtStatus::INVALID_PARAMETER)?;
        QueryGpuMmuCaps {
            flags: (prior.flags & !0x1ff) | 0x9d | (u32::from(self.large_pages) << 6),
            page_table_update_mode: 2,
            va_bit_count: self.width as u32,
            leaf_page_table_size_64k: round_page(
                8u32.wrapping_shl(self.coverage_shift.wrapping_sub(16)),
            ),
            page_table_level_count: 3,
            legacy_behaviors: prior.legacy_behaviors & !1,
        }
        .encode(bytes)
        .map_err(|_| NtStatus::INVALID_PARAMETER)
    }

    /// Query 14, 141951e00. The two segment calls are independent. For a
    /// diagnostic out-of-range level, keep the prefilled index in normal mode.
    pub fn write_level(
        self,
        level: u16,
        out: &mut [u8],
        mut segment: impl FnMut() -> u32,
    ) -> Result<(), NtStatus> {
        let out = out.get_mut(..20).ok_or(NtStatus::INVALID_PARAMETER)?;
        let bits = match (self.expanded_middle, level) {
            (true, 0) => self.coverage_shift.wrapping_sub(8),
            (true, 1) => 4,
            (true, _) => 11,
            (false, 0) => self.coverage_shift.wrapping_sub(12),
            (false, 1) => 8,
            (false, 2) => self.width as u32 - 29,
            (false, _) => u32::from_le_bytes([out[0], out[1], out[2], out[3]]),
        };
        let stride = if level == 1 {
            self.middle_entry_bytes() as u32
        } else {
            8
        };
        let size = stride.wrapping_shl(bits);
        out[..4].copy_from_slice(&bits.to_le_bytes());
        out[12..16].copy_from_slice(&size.to_le_bytes());
        out[16..20].copy_from_slice(&4096u32.to_le_bytes());
        out[4..8].copy_from_slice(&segment().to_le_bytes());
        out[8..12].copy_from_slice(&segment().to_le_bytes());
        out[12..16].copy_from_slice(&round_page(size).to_le_bytes());
        Ok(())
    }
}

const fn round_page(v: u32) -> u32 {
    v.wrapping_add(0xfff) & !0xfff
}
