//! Standard allocations for the unlinked render-only adapter.
//! Private offsets include the 16-byte NVDA header. All writes target
//! the original buffers so status and partial mutations remain distinct.

pub mod layout;

use crate::wddm_state::{standard_surface, AllocationInput};
use nv_win_abi::NtStatus;

type Descriptor = [u8; AllocationInput::PRIVATE_BYTES];

fn put(p: &mut Descriptor, offset: usize, value: u32) {
    p[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(p: &mut Descriptor, offset: usize, value: u64) {
    p[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// 1418c9053..90d4. The unlinked path retains a zero adapter mask.
pub fn initialize(p: &mut Descriptor) {
    p.fill(0);
    put(p, 0, nv_win_abi::wddm::NVL_ESC_SIGNATURE);
    put(p, 4, 0x0001_0004);
    put(p, 8, AllocationInput::PRIVATE_BYTES as u32);
    put(p, 12, 0x4e56_4b4d);
    put(p, 0x8a, 0x7810_0000);
}

pub fn input_words(kind: u32) -> Option<usize> {
    match kind {
        1 | 4 => Some(6),
        2 | 5 => Some(4),
        3 => Some(3),
        _ => None,
    }
}

pub fn standard_format(fmt: u32) -> (u32, u32) {
    // 1418cdec0 and 1418ccbb0 have different domains. Code 33 has
    // an internal format but no bit count.
    let bpp: u32 = match fmt {
        0 => 0,
        28 | 41 | 50 | 85 => 8,
        23 | 24 | 25 | 26 | 40 | 51 | 70 | 80 | 81 | 111 | 0x4742_4752 | 0x3154_5844 => 16,
        21 | 22 | 31 | 32 | 34 | 35 | 64 | 75 | 77 | 112 | 114 | 119 => 32,
        36 | 113 | 115 => 64,
        116 => 128,
        0x3254_5844 | 0x3354_5844 | 0x3454_5844 | 0x3554_5844 => 32,
        _ => 0,
    };

    let nv_fmt = match fmt {
        0 => 0x42,
        21 => 0x07,           // A8R8G8B8
        22 => 0x09,           // X8R8G8B8
        23 => 0x06,           // R5G6B5
        24 => 0x04,           // X1R5G5B5
        25 => 0x03,           // A1R5G5B5
        26 => 0x05,           // A4R4G4B4
        28 => 0x24,           // A8
        31 => 0x36,           // A2B10G10R10
        32 | 33 => 0x20,      // A8B8G8R8 / X8B8G8R8
        34 => 0x0b,           // G16R16
        35 => 0x35,           // A2R10G10B10
        36 => 0x2a,           // A16B16G16R16
        40 | 51 => 0x25,      // A8P8 / A8L8
        41 | 50 | 85 => 0x00, // P8 / L8
        64 => 0x27,
        70 | 80 => 0x16, // D16
        75 => 0x17,      // D24S8
        77 => 0x19,      // D24X8
        81 => 0x01,      // L16
        111 => 0x37,     // R16F
        112 => 0x2c,     // G16R16F
        113 => 0x29,     // A16B16G16R16F
        114 => 0x2b,     // R32F
        115 => 0x32,     // G32R32F
        116 => 0x2d,     // A32B32G32R32F
        119 => 0x8b,
        0x3131_7833 => 0x43,
        0x3154_5844 => 0x10,               // DXT1
        0x3254_5844 | 0x3354_5844 => 0x11, // DXT2/3
        0x3454_5844 | 0x3554_5844 => 0x12, // DXT4/5
        0x3149_5441 => 0x40,               // ATI1
        0x3249_5441 => 0x3f,               // ATI2
        0x3631_7833 => 0x28,
        0x4742_4752 => 0x2f, // RGBG
        _ => 0x42,
    };
    (bpp, nv_fmt)
}

fn size_code(bytes: u32) -> u32 {
    match bytes {
        1..=4 => bytes,
        8 => 5,
        16 => 6,
        _ => 0,
    }
}

/// 1418c1a74 constructs M+218 with a 64-byte unit and 8 rows.
/// 1418c9f50 calls 1400db3e0 then 1400db4c0 up to 512 rows.
/// Above 512 the alternative 1400dbb80 always selects exponent four
/// for 2D surfaces. Both finish in 1400db550 with depth and divisors one.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct BlockLayout {
    pub y_shift: u32,
    pub blocks_x: u32,
    pub blocks_y: u32,
    pub bytes: u64,
    pub pitch: u32,
}

pub fn block_layout(width: u32, height: u32, bytes_per_pixel: u32) -> BlockLayout {
    let rows = height.max(1);
    let mut shift = 4;
    if height <= 512 {
        while shift > 0 {
            let mask = (8 << shift) - 1;
            let padding = height.wrapping_neg() & mask;
            let mut budget = height >> shift;
            if shift < 4 {
                budget += height >> (shift + 1);
            }
            if padding <= budget {
                break;
            }
            shift -= 1;
        }
        while shift > 0 && rows <= (8 << (shift - 1)) {
            shift -= 1;
        }
    }
    let row_bytes = width.max(1).wrapping_mul(bytes_per_pixel);
    let x = row_bytes.div_ceil(64);
    let y = rows.div_ceil(8 << shift);
    let bytes = (u64::from(x) * u64::from(y)).saturating_mul(512u64 << shift);
    BlockLayout {
        y_shift: shift,
        blocks_x: x,
        blocks_y: y,
        bytes,
        pitch: x.wrapping_mul(64).wrapping_add(127) & !127,
    }
}

/// The constructor consumes the packed grid, independently of the
/// rounded pitch the producer returned to VidMm (1418ca528..595).
pub fn physical_pitch(exponent: u32, columns: u32) -> u32 {
    (64u32 << (exponent & 15)).wrapping_mul(columns & 0xffff)
}

fn write_grid(p: &mut Descriptor, grid: BlockLayout) {
    put(p, 0x112, grid.bytes as u32);
    put(p, 0x12a, grid.y_shift);
    put(p, 0x132, grid.blocks_x);
    put(p, 0x136, grid.blocks_y);
    put(p, 0x13a, 1);
    put64(p, 0x146, grid.bytes);
}

fn placement(p: &mut Descriptor, read: u32, write: u32, preferred: u32) {
    put(p, 0x72, read);
    put(p, 0x76, write);
    put(p, 0x7a, preferred);
}

fn finish(p: &mut Descriptor, kind: u32, attributes: u64) -> NtStatus {
    put64(p, 0x10, attributes | (1 << 56));
    put(p, 0x1e6, kind);
    NtStatus::SUCCESS
}

/// Generate a descriptor initialized by initialize(). 1418c8dd0 owns
/// both the input structure's output pitch and NVKM private writes.
pub fn generate(p: &mut Descriptor, kind: u32, d: &mut [u32]) -> NtStatus {
    if input_words(kind) != Some(d.len()) {
        return NtStatus::INVALID_PARAMETER;
    }
    // 1418c91ec. The explicit segment is a one-based WDDM ID. This
    // descriptor carries a qword size and no ordinary format or dimension.
    if kind == 5 {
        let size = u64::from(d[0]) | (u64::from(d[1]) << 32);
        let pitch = (size >> 12) as u32;
        put64(p, 0x116, size);
        put(p, 0x10e, pitch);
        put(p, 0x6a, 4096);
        put(p, 0x30, pitch >> 2);
        put(p, 0x34, 4);
        put(p, 0x38, 1);
        put(p, 0x7e, d[3]);
        placement(p, 1, 1, 1);
        let access = if crate::rmapi::WDDM_VERSION >= 0x3000 {
            0x800
        } else {
            0
        };
        return finish(p, kind, (1 << 50) | access);
    }

    let (width, height) = (d[0], d[1]);
    let format = if kind == 3 { 0 } else { d[2] };
    let (bits, code) = if kind == 3 {
        (32, 9)
    } else {
        standard_format(format)
    };
    let gdi = if kind == 4 { d[3] } else { 0 };
    if bits == 0 && gdi != 7 {
        return NtStatus::INVALID_PARAMETER;
    }
    let b = bits >> 3;
    let mut pitch = width.wrapping_mul(b).wrapping_add(127) & !127;
    let mut rows = height;
    let mut layout_code = size_code(b);
    put(p, 0x24, 3);
    put(p, 0x28, code);
    put(p, 0x30, width);
    put(p, 0x34, height);
    put(p, 0x38, 1);
    put(p, 0x3c, 1);
    put64(p, 0x40, 1);
    put(p, 0x6e, b);
    put(p, 0x122, 8);
    let (usage, attributes);
    let mut valid = true;
    if kind != 4 {
        let Some(surface) = standard_surface(kind, width, height, bits) else {
            return NtStatus::INVALID_PARAMETER;
        };
        usage = surface.usage;
        attributes = surface.attributes;
        pitch = surface.pitch;
        rows = surface.rows;
        placement(p, surface.segments, surface.segments, surface.segments);
        match kind {
            1 => {
                put(p, 0x48, d[5]);
                put(p, 0x50, d[3]);
                put(p, 0x54, d[4]);
            }
            2 => d[3] = pitch,
            _ => d[2] = pitch,
        }
    } else {
        // Second, independent format admission table at 1418c9371.
        // An unsupported format still reaches subtype-specific writes.
        valid = matches!(format,21..=25|28|31..=33|35|113|119) || (format == 0 && gdi == 7);
        match gdi {
            1 | 3 | 4 => {
                // No active display source on the render-only adapter.
                // 140da3700 only restricts writes with active participants.
                placement(p, 3, 3, 1);
                (usage, attributes) = if gdi == 1 {
                    (0x8000_8011, 0x808)
                } else {
                    (0x8000_0010, 0x800)
                };
            }
            2 | 5 => {
                placement(p, 0x40, 0x40, 0x40);
                usage = 0x8000_2200;
                attributes = if gdi == 5 { 1 << 24 } else { 0 };
                d[5] = pitch;
            }
            7 => {
                // 1418c96f5..97c1. On the supported Windows 11 builds
                // service +178 tests the advertised WDDM version.
                if bits == 0 {
                    pitch = width;
                    put(p, 0x24, 1);
                    put(p, 0x6e, 1);
                } else {
                    rows = height.wrapping_add(3) & !3;
                }
                d[5] = pitch;
                let bytes = pitch.wrapping_mul(rows);
                put(p, 0x112, bytes);
                put(p, 0x1ca, bytes);
                put(p, 0x122, 9);
                placement(p, 0x40, 0x40, 0x40);
                usage = 0x8100_8000;
                attributes = if crate::rmapi::WDDM_VERSION >= 0x2300 {
                    0
                } else {
                    0x800
                };
            }
            _ => {
                valid = false;
                (usage, attributes) = (0, 0);
            }
        }
    }
    if kind == 1 || matches!(gdi, 1 | 3 | 4) {
        let grid = block_layout(width, height, b);
        pitch = grid.pitch;
        layout_code |= 1 << 17;
        write_grid(p, grid);
    }
    put(p, 0x20, usage);
    put(p, 0x6a, rows);
    put(p, 0x10e, pitch);
    put(p, 0x11e, layout_code);
    if !valid {
        put64(p, 0x10, attributes);
        return NtStatus::INVALID_PARAMETER;
    }
    finish(p, kind, attributes)
}
