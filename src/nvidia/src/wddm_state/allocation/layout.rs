//! 621.01 ordinary allocation, 1418d086f..09ab and 1418ce5c0.
//! The resident record and the query descriptor deliberately differ.
//! The former survives the call. The latter feeds operation 12h.

use super::{AllocationInput, Metadata};
use nv_win_abi::NtStatus;

/// Inputs from the ordinary adapter's options provider at 1418cdb70
/// and the adapter capability words.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub cap0: bool,
    pub cap88: bool,
    pub extended_mask: bool,
    /// O+0c. Preserve an explicit secondary cache mode.
    pub preserve_cache: bool,
    /// O+0a. Applies only to V50 surfaces without a physical pitch.
    pub align_pitch: bool,
    /// O+1c, supplied by A+3b48.
    pub granularity: u32,
}

/// The temporary 20h descriptor and current row count. The prebuilt
/// descriptor's height survives paired row conversion unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    pub surface_type: u32,
    pub primary: u32,
    pub secondary: u32,
    pub flags: u32,
    pub width: u32,
    pub height: u32,
    pub size: u64,
    pub rows: u32,
}

fn prebuilt_unit(primary: u32) -> Result<u8, NtStatus> {
    [1u8, 1, 2, 3, 4, 8, 16]
        .get((primary & 7) as usize)
        .copied()
        .ok_or(NtStatus::INVALID_PARAMETER)
}

impl Metadata {
    /// 1418ce636, 1418ce9f1, 1418d0a00. An ordinary registered object
    /// owns the original descriptor and the selected size and extent.
    /// Reconstruct the normalized unit even after caller bytes are reused.
    pub fn fill_surface(
        &self,
        input: &AllocationInput,
    ) -> Result<crate::paging::fill::Surface, NtStatus> {
        use crate::paging::fill::{Format, Surface};
        let width = if self.record_word(0x34) != 0 {
            prebuilt_unit(self.record_word(0x24))?
        } else {
            self.selectors[0].max(1)
        };
        Ok(Surface {
            format: Format {
                width,
                selector: (self.surface.words[2] & 0xfff) as u16,
            },
            extent: input.extent as u32,
            size: input.size,
        })
    }

    fn prebuilt(
        &mut self,
        input: &mut AllocationInput,
        desc: &mut Descriptor,
        paired: bool,
    ) -> Result<(), NtStatus> {
        desc.surface_type = self.record_word(0);
        desc.primary = self.record_word(0x24);
        desc.secondary = self.record_word(0x50);
        desc.flags = self.record_word(4);
        desc.width = self.record_word(8);
        desc.height = self.record_word(12);
        desc.size = u64::from_le_bytes(self.record[0x14..0x1c].try_into().unwrap());
        desc.rows = desc.height;

        // Jump table 1418cec14. Invalid low bits fail after copying
        // the descriptor and replacing the working row count.
        let unit = prebuilt_unit(desc.primary)?;
        self.selectors[0] = unit;
        if desc.primary & 0x3000 != 0 {
            self.packing[0] = (self.packing[0] & !0x3000) | (desc.primary & 0x3000);
        }
        let pitch = self.record_word(0x10);
        input.pitch = if pitch != 0 {
            pitch
        } else if self.packing[0] & (1 << 17) != 0 {
            input.pitch
        } else {
            desc.width.wrapping_mul(u32::from(unit))
        };
        if input.pitch == 0 {
            input.pitch = 4096;
        }
        if paired {
            if desc.rows != input.rows.wrapping_mul(2) {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            input.extent >>= 1;
            desc.rows >>= 1;
        }

        // 1418cec30. These shifts describe the public dimensions,
        // independently of pitch and the private descriptor dimensions.
        let (samples, x, y) = match (desc.primary >> 4) & 15 {
            1 => (2, 1, 0),
            2 | 3 | 7 | 8 => (4, 1, 1),
            5 | 9 => (8, 2, 1),
            _ => (0, 0, 0),
        };
        input.width = desc.width >> x;
        input.height = desc.height >> y;
        self.surface.words[4] = input.width;
        self.surface.words[5] = input.height;
        self.surface.words[14] = samples;
        Ok(())
    }

    fn fresh(&mut self, input: &mut AllocationInput, desc: &mut Descriptor, paired: bool) {
        desc.primary = self.packing[0];
        desc.secondary = self.packing[1];
        desc.surface_type = match input.flags {
            f if f & 2 != 0 => 8,
            f if f & 8 != 0 => 0,
            f if f & 16 != 0 => 1,
            f if f & 32 != 0 => 2,
            f => 2 + ((f as u32 >> 7) & 1),
        };
        desc.flags = (input.flags as u32 >> 8) & 0x200000;
        if paired {
            input.extent >>= 1;
        }
        desc.rows = input.rows;
        self.selectors[0] = self.selectors[0].max(1);
        desc.width = input.pitch / u32::from(self.selectors[0]);
        // No store to the temporary height on this path.
        let saved = if desc.primary & 8 != 0 {
            self.record_word(0x38)
        } else {
            0
        };
        let tail: [u8; 12] = self.record[0x3c..0x48].try_into().unwrap();
        self.record.fill(0);
        self.set_record_word(0, desc.surface_type);
        self.set_record_word(8, desc.width);
        self.set_record_word(12, desc.rows);
        self.set_record_word(0x10, input.pitch);
        self.set_record_word(0x38, saved);
        self.record[0x3c..0x48].copy_from_slice(&tail);
    }

    /// Normalize an ordinary, non-inherited allocation before the RM
    /// layout queries. On error the caller retires the unpublished object.
    /// The returned descriptor is not a placement or allocation ID.
    pub fn normalize_layout(
        &mut self,
        input: &mut AllocationInput,
        options: Options,
        desc: &mut Descriptor,
    ) -> Result<(), NtStatus> {
        self.providers.extended_mask = options.extended_mask;
        let paired = input.flags & ((1 << 26) | (1 << 52)) != 0;
        if paired {
            let n = match options.granularity {
                0 => 4096,
                n => u64::from(n),
            };
            let end = input.extent.wrapping_add(n - 1);
            input.extent = end - end % n;
            if input.flags & ((1 << 30) | (1 << 51)) == 0 {
                input.extent = input.extent.wrapping_mul(2);
            }
        }

        let prebuilt = self.record_word(0x34) != 0;
        if prebuilt {
            self.prebuilt(input, desc, paired)?;
        } else {
            self.fresh(input, desc, paired);
        }
        desc.size = input
            .extent
            .max(u64::from(input.pitch.wrapping_mul(desc.rows)));
        if !prebuilt {
            self.record[0x14..0x1c].copy_from_slice(&desc.size.to_le_bytes());
        }
        if !options.preserve_cache || desc.secondary & 0xc == 0 {
            desc.secondary = (desc.secondary & !4) | 8;
        }
        if options.extended_mask && desc.secondary & 0x30 == 0 {
            desc.secondary |= 0x20;
        }
        desc.flags |= 1 << 30;
        if input.flags & (1 << 10) != 0
            || options.cap88
            || self.restrict_compression(input, options.cap0)
        {
            self.packing[0] &= !0x3000;
            desc.primary &= !0x3000;
        }
        desc.primary &= !0x1800000;
        desc.secondary &= !0x300000;
        self.set_record_word(4, desc.flags);
        self.set_record_word(0x24, desc.primary);
        self.set_record_word(0x50, desc.secondary);
        if desc.primary & 0x3000 != 0x1000 {
            desc.primary |= 0x800000;
        }

        // 1418d0992. Only the working descriptor sees the new size.
        if self.surface.words[0] & 4 != 0 && self.packing[0] & (1 << 17) == 0 && options.align_pitch
        {
            input.pitch = input.pitch.wrapping_add(511) & !511;
            desc.size = u64::from(input.pitch.wrapping_mul(desc.rows));
        }
        Ok(())
    }
}
