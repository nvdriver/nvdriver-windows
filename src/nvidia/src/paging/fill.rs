//! 621.01 14199eb30 and 141999530. Ordinary FillVirtual with no
//! indexed synchronization association or secondary range records.
use super::{checked_range, Command, Error, STRIDE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: u8,
    /// Allocation H+3c bits 16..27, before D3D format conversion.
    pub selector: u16,
}

impl Format {
    pub const RAW32: Self = Self {
        width: 4,
        selector: 0,
    };
}

#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub format: Format,
    /// 621.01 reads V+D8 and V+E0 as DWORDs even with QWORD backing. Both are kept whole here: an allocation of 4 GiB
    /// or more would be cleared and counted only in part, and one of exactly 4 GiB would not be cleared at all.
    pub extent: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub dst: u64,
    pub bytes: u64,
    pub offset: u64,
    pub pattern: u32,
    pub progress: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub command: Option<Command>,
    /// Commit only after successful emission or an empty pass.
    pub progress: u32,
    /// Mode 4 is visited even when the primary has insufficient space.
    pub account: bool,
}

impl Request {
    pub fn ordinary(self, surface: Option<Surface>, enabled: bool) -> Plan {
        let mut plan = Plan {
            command: None,
            progress: self.progress,
            account: false,
        };
        if !enabled {
            return plan;
        }
        plan.account = surface.is_some() && self.offset == 0 && self.progress == 0;
        let (span, length, format) = match surface {
            Some(s) => (self.bytes.min(s.size), self.bytes.min(s.extent), s.format),
            None => (
                self.bytes,
                self.bytes,
                Format {
                    width: 16,
                    selector: 0,
                },
            ),
        };
        let mut pos = u64::from(self.progress) << 12;
        if pos < span {
            // The supplied virtual address already includes the allocation offset.
            plan.command = Some(Command::Fill {
                dst: self.dst,
                bytes: length,
                pattern: self.pattern,
                format,
            });
            pos = pos.wrapping_add(span);
        }
        // 14199eda0..ee1b. With no auxiliary table, the second span
        // advances without appending another descriptor.
        if pos >= span && pos < span.wrapping_mul(2) {
            pos = pos.wrapping_add(span);
        }
        plan.progress = (pos >> 12) as u32;
        plan
    }
}

/// The nearest binary32 representation of byte / 255. Normalize into
/// [1,2) first. The denominator is odd, so there is no halfway case.
fn normalized(byte: u8) -> u32 {
    if byte == 0 {
        return 0;
    }
    let shift = if byte == 255 {
        0
    } else {
        byte.leading_zeros() + 1
    };
    let significand = ((u32::from(byte) << (23 + shift)) + 127) / 255;
    ((126 - shift) << 23) + significand
}

/// The normalized nonzero inputs all fall in the normal binary16 range.
/// The stock converter discards thirteen fraction bits without rounding.
fn half(byte: u8) -> u32 {
    if byte == 0 {
        0
    } else {
        (normalized(byte) >> 13) - (112 << 10)
    }
}

fn constants(format: Format, pattern: u32) -> [[u32; 3]; 2] {
    let [b0, b1, b2, b3] = pattern.to_le_bytes();
    let pack = |a: u32, b: u32| a | (b << 16);
    let mut passes = [[0; 3]; 2];
    passes[0] = match format.width {
        1 => [0, 0, 4],
        2 => [0, 0, 0x10004],
        4 => [
            if format.selector == 10 {
                pattern & !255
            } else {
                pattern
            },
            0,
            0x30004,
        ],
        8 => {
            let (x, y) = match format.selector {
                0x28 => (pack(half(b1), half(b2)), half(b3)),
                0x29 => (pack(half(b1), half(b2)), pack(half(b3), half(b0))),
                0x2a => (
                    pack(b1.into(), b2.into()) << 8,
                    pack(b3.into(), b0.into()) << 8,
                ),
                _ => (normalized(b1), normalized(b2)),
            };
            [x, y, 0x01130054]
        }
        12 | 16 => {
            let rgb = format.width == 12;
            passes[1] = [
                normalized(b3),
                normalized(b0),
                if rgb { 0x02230466 } else { 0x03335466 },
            ];
            [
                normalized(b1),
                normalized(b2),
                if rgb { 0x02230654 } else { 0x03336654 },
            ]
        }
        // 14199a1e1 reaches the zero-initialized controls when the
        // width diagnostic returns (including the prebuilt 3-byte unit).
        _ => [0; 3],
    };
    passes
}

#[inline(never)]
pub(super) fn encode(
    dst: u64,
    bytes: u64,
    pattern: u32,
    format: Format,
    out: &mut [u32],
) -> Result<usize, Error> {
    if out.len() <= 256 {
        return Err(Error::Full);
    }
    // A nonempty stage can be clipped to zero by V+D8. The address
    // and remap headers still appear, without a launch.
    checked_range(dst, bytes.max(4))?;
    let width = u32::from(format.width);
    if !(1..=16).contains(&width) {
        return Err(Error::Invalid);
    }
    let rows = (bytes / STRIDE) as u32;
    let tail = (bytes % STRIDE) as u32;
    let stride = STRIDE as u32;
    let address = |va: u64| {
        [
            0x2004_8100,
            (va >> 32) as u32,
            va as u32,
            (va >> 32) as u32,
            va as u32,
        ]
    };
    let mut n = 0;
    for &[a, b, control] in &constants(format, pattern)[..width.div_ceil(8) as usize] {
        out[n..n + 5].copy_from_slice(&address(dst));
        out[n + 5..n + 9].copy_from_slice(&[0x2003_81c0, a, b, control]);
        n += 9;
        if rows != 0 {
            out[n..n + 7].copy_from_slice(&[
                0x2004_8104,
                stride,
                stride,
                stride / width,
                rows,
                0x2001_80c0,
                0x0400_0786,
            ]);
            n += 7;
        }
        if tail != 0 {
            // 621.01 multiplies in 32 bits here. From two whole rows on (8 GiB), its last part lands inside the first ones.
            let base = dst + (bytes - u64::from(tail));
            out[n..n + 5].copy_from_slice(&address(base));
            n += 5;
            out[n..n + 7].copy_from_slice(&[
                0x2004_8104,
                tail,
                tail,
                tail / width,
                1,
                0x2001_80c0,
                0x0400_0586,
            ]);
            n += 7;
        }
    }
    Ok(n)
}
