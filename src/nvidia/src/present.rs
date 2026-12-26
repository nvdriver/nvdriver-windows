//! Copies from one surface to another with the 2D engine (class 902Dh, FERMI_TWOD_A), for `DxgkDdiPresent`: a window whose
//! program presents by copy, or whose picture goes to a card that shows it, gets its pixels through these.
//!
//! The methods, their values and the formats are those of the stock driver: 621.47 1419d8570 (the copy), 1419d6890 (its
//! source), 1419d60c0 (its target), 1419d63e0 (the operation) and 1419d7970 (the formats). The class is bound to subchannel 3
//! of every graphics channel.

const SUBCHANNEL: u32 = 3;

// cl902d.h
const NO_OPERATION: u32 = 0x100;
const WAIT_FOR_IDLE: u32 = 0x110;
const SET_DST_FORMAT: u32 = 0x200;
const SET_DST_MEMORY_LAYOUT: u32 = 0x204;
const SET_DST_BLOCK_SIZE: u32 = 0x208;
const SET_DST_DEPTH: u32 = 0x20c; // and SET_DST_LAYER
const SET_DST_PITCH: u32 = 0x214;
const SET_DST_WIDTH: u32 = 0x218; // and SET_DST_HEIGHT
const SET_DST_OFFSET: u32 = 0x220;
const SET_SRC_FORMAT: u32 = 0x230;
const SET_SRC_MEMORY_LAYOUT: u32 = 0x234;
const SET_SRC_BLOCK_SIZE: u32 = 0x238;
const SET_SRC_DEPTH: u32 = 0x23c;
const INVALIDATE_TEXTURE_DATA_CACHE: u32 = 0x240;
const SET_SRC_PITCH: u32 = 0x244;
const SET_SRC_WIDTH: u32 = 0x248; // and SET_SRC_HEIGHT
const SET_SRC_OFFSET: u32 = 0x250;
const SET_CLIP_ENABLE: u32 = 0x290;
const SET_COLOR_KEY_ENABLE: u32 = 0x29c;
const SET_OPERATION: u32 = 0x2ac;
const SET_CORRAL_SIZE: u32 = 0x884;
const SET_SAFE_OVERLAP: u32 = 0x888;
const SET_SAMPLE_MODE: u32 = 0x88c;
const SET_DST_X0: u32 = 0x8b0; // Y0, WIDTH, HEIGHT
const SET_DU_DX: u32 = 0x8c0; // fraction, integer, and the same of DV_DY
const SET_DV_DY: u32 = 0x8c8;
const SET_SRC_X0: u32 = 0x8d0; // fraction, integer, Y0 fraction; Y0 integer starts the copy

const BLOCK_LINEAR: u32 = 0;
const PITCH: u32 = 1;
const SRCCOPY: u32 = 3;
const L1_AND_L2: u32 = 2;
const ORIGIN_CORNER: u32 = 1;
const FILTER_BILINEAR: u32 = 1 << 4;

/// `RECT` of Windows: `right` and `bottom` are outside.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn size(&self) -> [i64; 2] {
        [
            i64::from(self.right) - i64::from(self.left),
            i64::from(self.bottom) - i64::from(self.top),
        ]
    }

    fn clip(&self, to: &Self) -> Self {
        Self {
            left: self.left.max(to.left),
            top: self.top.max(to.top),
            right: self.right.min(to.right),
            bottom: self.bottom.min(to.bottom),
        }
    }

    fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    fn holds(&self, other: &Self) -> bool {
        self.clip(other) == *other
    }
}

/// Format of the 2D engine, and bytes of a sample, for the format codes that NVIDIA's libraries put into the private data
/// of an allocation. Codes that Windows gets to see as the same D3D format are the same here.
const fn format(code: u32) -> Option<(u32, u32)> {
    Some(match code {
        0x07 | 0x87 | 0x88 => (0xcf, 4),        // A8R8G8B8
        0x09 | 0x0a | 0x89 | 0x8a => (0xe6, 4), // X8R8G8B8
        0x20 | 0x58 | 0x59 => (0xd5, 4),        // A8B8G8R8
        0x35 => (0xdf, 4),                      // A2R10G10B10
        0x36 | 0x56 | 0x8b => (0xd1, 4),        // A2B10G10R10
        0x28 => (0xce, 8),                      // RF16_GF16_BF16_X16
        0x29 => (0xca, 8),                      // RF16_GF16_BF16_AF16
        0x2a => (0xc6, 8),                      // R16_G16_B16_A16
        0x01 => (0xee, 2),                      // Y16
        0x03 => (0xe9, 2),                      // A1R5G5B5
        0x04 => (0xf8, 2),                      // X1R5G5B5
        0x05 | 0x25 => (0xea, 2),               // G8R8
        0x06 => (0xe8, 2),                      // R5G6B5
        _ => return None,
    })
}

/// The same with the sRGB curve, for a target that a linear picture is converted to.
const fn with_srgb_curve(format: u32) -> u32 {
    match format {
        0xcf | 0xd5 | 0xe6 | 0xf9 => format + 1,
        other => other,
    }
}

/// How a surface is in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Format code of the private data (+28h).
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    pub tiled: bool,
    /// Bytes of a row. Of the blocks next to each other if the surface is tiled.
    pub pitch: u32,
    /// Exponents of the height and the depth of a block, in GOBs.
    pub block: [u32; 2],
}

/// A surface that the 2D engine can work with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    format: u32,
    tiled: bool,
    pitch: u32,
    block: u32,
    /// What SET_xxx_WIDTH and SET_xxx_HEIGHT get, in samples.
    extent: [u32; 2],
    /// Its size, in pixels.
    size: [i32; 2],
    /// Samples of a pixel, next to and below each other.
    samples: [i64; 2],
}

impl Picture {
    pub fn new(s: &Shape) -> Option<Self> {
        const LARGEST: u32 = 1 << 15;
        let (format, bytes) = format(s.format)?;
        let samples = match s.samples {
            0 | 1 => [1, 1],
            2 => [2, 1],
            4 => [2, 2],
            8 => [4, 2],
            _ => return None,
        };
        if s.width == 0 || s.height == 0 || s.width > LARGEST || s.height > LARGEST {
            return None;
        }
        let across = s.pitch / bytes;
        if across < s.width * samples[0]
            || s.block[0] > 5
            || s.block[1] > 5
            || (!s.tiled && (s.pitch & 0x7f != 0 || s.pitch >= 0x4_0000))
        {
            return None;
        }
        Some(Self {
            format,
            tiled: s.tiled,
            pitch: s.pitch,
            block: s.block[0] << 4 | s.block[1] << 8,
            extent: [
                if s.tiled {
                    across
                } else {
                    s.width * samples[0]
                },
                s.height * samples[1],
            ],
            size: [s.width as i32, s.height as i32],
            samples: samples.map(i64::from),
        })
    }

    pub fn bounds(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.size[0],
            bottom: self.size[1],
        }
    }

    /// The stock driver has the same demands on the addresses.
    fn is_place(&self, address: u64) -> bool {
        address != 0 && address & if self.tiled { 0x1ff } else { 0x7f } == 0
    }
}

/// One `DxgkDdiPresent`: `from_rect` of the source becomes `to_rect` of the target. Only the parts (in the target) are copied.
#[derive(Clone, Copy, Debug)]
pub struct Copy {
    pub from: Picture,
    pub from_address: u64,
    pub from_rect: Rect,
    pub to: Picture,
    pub to_address: u64,
    pub to_rect: Rect,
    /// The source holds linear colours, the target gets sRGB ones.
    pub to_srgb: bool,
}

struct Methods<'a> {
    words: &'a mut [u32],
    used: usize,
}

impl Methods<'_> {
    fn put(&mut self, method: u32, data: &[u32]) {
        let header = 1 << 29 | (data.len() as u32) << 16 | SUBCHANNEL << 13 | method >> 2;
        self.words[self.used] = header;
        self.words[self.used + 1..][..data.len()].copy_from_slice(data);
        self.used += 1 + data.len();
    }

    fn free(&self) -> usize {
        self.words.len() - self.used
    }
}

/// Words of a buffer that does nothing.
pub const NOTHING: [u32; 2] = [1 << 29 | 1 << 16 | SUBCHANNEL << 13 | NO_OPERATION >> 2, 0];

const PART_WORDS: usize = 10;
/// The end of a buffer: WAIT_FOR_IDLE.
const END_WORDS: usize = 2;
/// Smallest buffer that `Copy::write` makes progress with.
pub const LEAST_WORDS: usize = 64;

fn low_high(n: i64) -> [u32; 2] {
    [n as u32, (n >> 32) as u32]
}

impl Copy {
    /// Whether the 2D engine can do it without a look outside of the two surfaces.
    pub fn is_possible(&self) -> bool {
        !self.from_rect.is_empty()
            && !self.to_rect.is_empty()
            && self.from.bounds().holds(&self.from_rect)
            && self.from.is_place(self.from_address)
            && self.to.is_place(self.to_address)
    }

    /// Writes the copies of `parts` from number `first` on. Returns the words in use and the number of the part that comes
    /// next, which is `parts.len()` unless the buffer is full.
    pub fn write(&self, parts: &[Rect], first: usize, words: &mut [u32]) -> (usize, usize) {
        let mut m = Methods { words, used: 0 };
        if !self.is_possible() || m.free() < LEAST_WORDS {
            return (0, first);
        }
        // Whatever was drawn before is in memory when the engine reads it.
        m.put(WAIT_FOR_IDLE, &[0]);
        m.put(INVALIDATE_TEXTURE_DATA_CACHE, &[L1_AND_L2]);
        self.write_copy_state(&mut m);
        let step = self.steps();
        let ([dx, dx_whole], [dy, dy_whole]) = (low_high(step[0]), low_high(step[1]));
        m.put(SET_DU_DX, &[dx, dx_whole, dy, dy_whole]);
        let limits = self.to_rect.clip(&self.to.bounds());
        let mut next = first;
        while next < parts.len() && m.free() >= PART_WORDS + END_WORDS {
            let part = parts[next].clip(&limits);
            next += 1;
            if part.is_empty() {
                continue;
            }
            self.write_part(part, step, &mut m);
        }
        m.put(WAIT_FOR_IDLE, &[0]);
        (m.used, next)
    }

    // 1419d89eb..1419d8aca with a fresh 2D cache (1419d8060) and SRCCOPY.
    fn write_copy_state(&self, m: &mut Methods<'_>) {
        m.put(SET_CORRAL_SIZE, &[0]);
        let (from, to) = (&self.from, &self.to);
        let halves = |n: u64| [(n >> 32) as u32, n as u32];
        m.put(SET_SRC_FORMAT, &[from.format]);
        m.put(SET_SRC_DEPTH, &[1]);
        if from.tiled {
            m.put(SET_SRC_MEMORY_LAYOUT, &[BLOCK_LINEAR]);
            m.put(SET_SRC_BLOCK_SIZE, &[from.block]);
        } else {
            m.put(SET_SRC_MEMORY_LAYOUT, &[PITCH]);
            m.put(SET_SRC_PITCH, &[from.pitch]);
        }
        m.put(SET_SRC_WIDTH, &from.extent);
        m.put(SET_SRC_OFFSET, &halves(self.from_address));
        let format = if self.to_srgb {
            with_srgb_curve(to.format)
        } else {
            to.format
        };
        m.put(SET_DST_FORMAT, &[format]);
        m.put(SET_DST_DEPTH, &[1, 0]);
        if to.tiled {
            m.put(SET_DST_MEMORY_LAYOUT, &[BLOCK_LINEAR]);
            m.put(SET_DST_BLOCK_SIZE, &[to.block]);
        } else {
            m.put(SET_DST_MEMORY_LAYOUT, &[PITCH]);
            m.put(SET_DST_PITCH, &[to.pitch]);
        }
        m.put(SET_DST_WIDTH, &to.extent);
        m.put(SET_DST_OFFSET, &halves(self.to_address));
        m.put(SET_CLIP_ENABLE, &[0]);
        m.put(SET_COLOR_KEY_ENABLE, &[0]);
        m.put(SET_OPERATION, &[SRCCOPY]);
        let filter = if from.samples != [1, 1] && to.samples == [1, 1] {
            FILTER_BILINEAR
        } else {
            0
        };
        m.put(SET_SAMPLE_MODE, &[ORIGIN_CORNER | filter]);
        m.put(SET_SAFE_OVERLAP, &[0]);
    }

    // Samples of the source for a sample of the target, with 32 bits after the point.
    fn steps(&self) -> [i64; 2] {
        let (source, target) = (self.from_rect.size(), self.to_rect.size());
        core::array::from_fn(|i| {
            ((source[i] * self.from.samples[i]) << 32) / (target[i] * self.to.samples[i])
        })
    }

    fn write_part(&self, part: Rect, step: [i64; 2], m: &mut Methods<'_>) {
        let at = [part.left, part.top];
        let start = [self.to_rect.left, self.to_rect.top];
        let origin = [self.from_rect.left, self.from_rect.top];
        let size = part.size();
        let to_at: [u32; 2] =
            core::array::from_fn(|i| (i64::from(at[i]) * self.to.samples[i]) as u32);
        let to_size: [u32; 2] = core::array::from_fn(|i| (size[i] * self.to.samples[i]) as u32);
        // The middle of the first sample.
        let from_at: [i64; 2] = core::array::from_fn(|i| {
            (i64::from(at[i]) - i64::from(start[i])) * self.to.samples[i] * step[i]
                + ((i64::from(origin[i]) * self.from.samples[i]) << 32)
                + (step[i] >> 1)
        });
        m.put(SET_DST_X0, &[to_at[0], to_at[1], to_size[0], to_size[1]]);
        let ([x, x_whole], [y, y_whole]) = (low_high(from_at[0]), low_high(from_at[1]));
        m.put(SET_SRC_X0, &[x, x_whole, y, y_whole]);
    }

    /// 621.47 1419d8b77..1419d8e29: step and rectangle packets after surface setup.
    /// Only for single-sample, untransformed, pre-clipped parts, with no alternate
    /// per-part origins or optional 0x200160b8 state. Returns (words, complete).
    /// The caller owns the outer passes and clears the index on completion.
    pub fn write_queue_rectangles(
        &self,
        parts: &[Rect],
        multipass: &mut u32,
        words: &mut [u32],
    ) -> Option<(usize, bool)> {
        self.queue_packets(parts, multipass, words, false)
    }

    /// Full 2D packets for the first copy after cache initialization.
    /// As for `write_queue_rectangles`, the caller must have selected SRCCOPY,
    /// distinct non-aliasing allocations and no optional state. For tiled images
    /// the pitch must describe the selected GOB row (1418dae80).
    pub fn write_queue_blt(
        &self,
        parts: &[Rect],
        multipass: &mut u32,
        words: &mut [u32],
    ) -> Option<(usize, bool)> {
        // 1419d8684 checks for strictly more than 60 dwords before setup.
        if words.len() <= 60 {
            return Some((0, false));
        }
        if self.from_address == self.to_address
            || [self.from, self.to]
                .iter()
                .any(|p| p.tiled && (p.pitch & 63 != 0 || p.pitch / 64 > u16::MAX as u32))
        {
            return None;
        }
        self.queue_packets(parts, multipass, words, true)
    }

    fn queue_packets(
        &self,
        parts: &[Rect],
        multipass: &mut u32,
        words: &mut [u32],
        setup: bool,
    ) -> Option<(usize, bool)> {
        const INDEX: u32 = 0x1_ffff;
        // Corral, source, destination, operation, sample mode and overlap.
        const STATE_WORDS: usize = 2 + 14 + 15 + 6 + 4;
        let header = 6 + if setup { STATE_WORDS } else { 0 };
        let first = (*multipass & INDEX) as usize;
        if words.len() < header
            || parts.len() > INDEX as usize + 1
            || first > parts.len()
            || self.from.samples != [1, 1]
            || self.to.samples != [1, 1]
            || !self.is_possible()
            || !self.to.bounds().holds(&self.to_rect)
        {
            return None;
        }
        // 1419d8c2b: exactly ten free words still require a retry.
        let count =
            (parts.len() - first).min((words.len() - header).saturating_sub(1) / PART_WORDS);
        let next = first + count;
        let batch = &parts[first..next];
        if batch.iter().any(|r| r.is_empty() || !self.to_rect.holds(r)) {
            return None;
        }
        let mut m = Methods { words, used: 0 };
        if setup {
            self.write_copy_state(&mut m);
            debug_assert_eq!(m.used, STATE_WORDS);
        }
        let step = self.steps();
        m.put(SET_DU_DX, &low_high(step[0]));
        m.put(SET_DV_DY, &low_high(step[1]));
        for &part in batch {
            self.write_part(part, step, &mut m);
        }
        let complete = next == parts.len();
        if !complete {
            *multipass = (*multipass & !INDEX) | next as u32;
        }
        Some((m.used, complete))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    const SHAPE: Shape = Shape {
        format: 7,
        width: 160,
        height: 160,
        samples: 1,
        tiled: true,
        pitch: 640,
        block: [2, 0],
    };

    fn staging() -> Shape {
        Shape {
            format: 9,
            tiled: false,
            block: [0, 0],
            ..SHAPE
        }
    }

    fn copy() -> Copy {
        let (from, to) = (
            Picture::new(&SHAPE).unwrap(),
            Picture::new(&staging()).unwrap(),
        );
        Copy {
            from,
            from_address: 0x1_2345_6000,
            from_rect: from.bounds(),
            to,
            to_address: 0x2_0000_0080,
            to_rect: to.bounds(),
            to_srgb: false,
        }
    }

    /// State of the engine after the methods, and the copies it was told to do.
    fn run(words: &[u32]) -> (Vec<(u32, u32)>, Vec<[i64; 6]>) {
        let (mut state, mut copies, mut i) = (vec![0u32; 0x400], vec![], 0);
        let mut order = vec![];
        while i < words.len() {
            let h = words[i];
            assert_eq!((h >> 29, h >> 13 & 7), (1, 3), "{h:08x}");
            let (n, at) = ((h >> 16 & 0x1fff) as usize, (h & 0x1fff) as usize);
            for k in 0..n {
                state[at + k] = words[i + 1 + k];
                order.push((((at + k) * 4) as u32, words[i + 1 + k]));
                if (at + k) * 4 == 0x8dc {
                    let s = |m: usize| i64::from(state[m / 4]);
                    let long = |m: usize| s(m + 4) << 32 | s(m);
                    copies.push([
                        s(0x8b0),
                        s(0x8b4),
                        s(0x8b8),
                        s(0x8bc),
                        long(0x8d0),
                        long(0x8d8),
                    ]);
                }
            }
            i += 1 + n;
        }
        assert_eq!(i, words.len());
        (order, copies)
    }

    const HALF: i64 = 1 << 31;

    #[test]
    fn a_window_goes_to_the_staging_surface() {
        let c = copy();
        let mut words = [0; 256];
        let (n, next) = c.write(&[c.to_rect], 0, &mut words);
        assert_eq!(next, 1);
        let (order, copies) = run(&words[..n]);
        let last = |m: u32| order.iter().rev().find(|(at, _)| *at == m).unwrap().1;
        assert_eq!([last(0x230), last(0x234), last(0x238)], [0xcf, 0, 0x20]);
        assert_eq!([last(0x248), last(0x24c)], [160, 160]);
        assert_eq!([last(0x250), last(0x254)], [1, 0x2345_6000]);
        assert_eq!([last(0x200), last(0x204), last(0x214)], [0xe6, 1, 640]);
        assert_eq!([last(0x220), last(0x224)], [2, 0x80]);
        assert_eq!([last(0x8c0), last(0x8c4)], [0, 1]);
        assert_eq!([last(0x8c8), last(0x8cc)], [0, 1]);
        assert_eq!(copies, [[0, 0, 160, 160, HALF, HALF]]);
    }

    #[test]
    fn only_the_parts_are_copied() {
        let c = copy();
        let parts = [
            Rect {
                left: 10,
                top: 20,
                right: 30,
                bottom: 60,
            },
            Rect::default(),
            Rect {
                left: 150,
                top: -5,
                right: 1000,
                bottom: 8,
            },
        ];
        let mut words = [0; 256];
        let (n, next) = c.write(&parts, 0, &mut words);
        assert_eq!(next, 3);
        let at = |n: i64| (n << 32) + HALF;
        assert_eq!(
            run(&words[..n]).1,
            [
                [10, 20, 20, 40, at(10), at(20)],
                [150, 0, 10, 8, at(150), at(0)]
            ]
        );
    }

    #[test]
    fn a_window_that_is_scaled_takes_its_samples_from_the_middle() {
        let mut c = copy();
        c.from_rect = Rect {
            left: 40,
            top: 0,
            right: 120,
            bottom: 160,
        };
        let mut words = [0; 256];
        let (n, _) = c.write(&[c.to_rect], 0, &mut words);
        let (order, copies) = run(&words[..n]);
        assert!(order.contains(&(0x8c0, 1 << 31)) && order.contains(&(0x8c4, 0)));
        assert_eq!(copies, [[0, 0, 160, 160, (40 << 32) + (1 << 30), HALF]]);
    }

    #[test]
    fn fresh_queue_copy_checks_space_before_emitting_the_surface_state() {
        let c = copy();
        let parts = [c.to_rect; 2];
        let mut words = [0xdead_beef; 69];
        let mut pass = 0x1248_0000;
        assert_eq!(
            c.write_queue_blt(&parts, &mut pass, &mut words[..60]),
            Some((0, false))
        );
        assert_eq!(pass, 0x1248_0000);
        assert_eq!(words, [0xdead_beef; 69]);
        for room in [61, 67, 68] {
            words.fill(0xdead_beef);
            pass = 0x1248_0000;
            let complete = room == 68;
            let n = if complete { 67 } else { 57 };
            assert_eq!(
                c.write_queue_blt(&parts, &mut pass, &mut words[..room]),
                Some((n, complete))
            );
            assert_eq!(pass, 0x1248_0000 | u32::from(!complete));
            assert_eq!(
                words[..41],
                [
                    0x2001_6221,
                    0,
                    0x2001_608c,
                    0xcf,
                    0x2001_608f,
                    1,
                    0x2001_608d,
                    0,
                    0x2001_608e,
                    0x20,
                    0x2002_6092,
                    160,
                    160,
                    0x2002_6094,
                    1,
                    0x2345_6000,
                    0x2001_6080,
                    0xe6,
                    0x2002_6083,
                    1,
                    0,
                    0x2001_6081,
                    1,
                    0x2001_6085,
                    640,
                    0x2002_6086,
                    160,
                    160,
                    0x2002_6088,
                    2,
                    0x80,
                    0x2001_60a4,
                    0,
                    0x2001_60a7,
                    0,
                    0x2001_60ab,
                    3,
                    0x2001_6223,
                    1,
                    0x2001_6222,
                    0,
                ]
            );
            assert_eq!(words[41..47], [0x2002_6230, 0, 1, 0x2002_6232, 0, 1]);
            assert!(words[n..].iter().all(|&word| word == 0xdead_beef));
        }
    }

    #[test]
    fn rejected_queue_copy_leaves_no_surface_packets() {
        let c = copy();
        let mut words = [0xdead_beef; 68];
        let mut pass = 0;
        for bad in [
            Copy {
                to_address: c.from_address,
                ..c
            },
            Copy {
                from: Picture::new(&Shape {
                    pitch: 644,
                    ..SHAPE
                })
                .unwrap(),
                ..c
            },
            Copy {
                from: Picture::new(&Shape {
                    pitch: 1 << 22,
                    ..SHAPE
                })
                .unwrap(),
                ..c
            },
        ] {
            assert_eq!(
                bad.write_queue_blt(&[c.to_rect], &mut pass, &mut words),
                None
            );
        }
        assert_eq!(
            c.write_queue_blt(&[c.to_rect, Rect::default()], &mut pass, &mut words),
            None
        );
        assert_eq!(pass, 0);
        assert_eq!(words, [0xdead_beef; 68]);
    }

    #[test]
    fn queue_rectangles_resume_without_overwriting_the_outer_pass() {
        let mut c = copy();
        c.from_rect = Rect {
            left: 10,
            top: 8,
            right: 90,
            bottom: 48,
        };
        let part = Rect {
            left: 10,
            top: 11,
            right: 74,
            bottom: 120,
        };
        let parts = [c.to_rect, part];
        let mut pass = 0x1248_0000;
        let mut words = [0xdead_beef; 27];
        let steps = [0x2002_6230, 0x8000_0000, 0, 0x2002_6232, 0x4000_0000, 0];
        assert_eq!(
            c.write_queue_rectangles(&parts, &mut pass, &mut words[..16]),
            Some((6, false))
        );
        assert_eq!(pass, 0x1248_0000);
        assert_eq!(words[..6], steps);
        assert_eq!(words[6..], [0xdead_beef; 21]);
        assert_eq!(
            c.write_queue_rectangles(&parts, &mut pass, &mut words[..26]),
            Some((16, false))
        );
        assert_eq!(pass, 0x1248_0001);
        assert_eq!(
            words[6..16],
            [
                0x2004_622c,
                0,
                0,
                160,
                160,
                0x2004_6234,
                0x4000_0000,
                10,
                0x2000_0000,
                8
            ]
        );
        assert_eq!(
            c.write_queue_rectangles(&parts, &mut pass, &mut words[..17]),
            Some((16, true))
        );
        assert_eq!(pass, 0x1248_0001);
        assert_eq!(words[..6], steps);
        assert_eq!(
            words[6..16],
            [
                0x2004_622c,
                10,
                11,
                64,
                109,
                0x2004_6234,
                0x4000_0000,
                15,
                0xe000_0000,
                10
            ]
        );
        assert_eq!(words[16..], [0xdead_beef; 11]);
    }

    #[test]
    fn queue_rectangles_reject_invalid_batches_before_writing() {
        let c = copy();
        let mut words = [0xdead_beef; 27];
        let mut pass = 0x480000;
        let outside = Rect {
            right: 161,
            ..c.to_rect
        };
        for bad in [Rect::default(), outside] {
            assert_eq!(
                c.write_queue_rectangles(&[c.to_rect, bad], &mut pass, &mut words),
                None
            );
        }
        assert_eq!(
            c.write_queue_rectangles(&[c.to_rect], &mut pass, &mut words[..5]),
            None
        );
        assert_eq!(pass, 0x480000);
        pass += 2;
        assert_eq!(
            c.write_queue_rectangles(&[c.to_rect], &mut pass, &mut words),
            None
        );
        assert_eq!(pass, 0x480002);
        assert_eq!(words, [0xdead_beef; 27]);
    }

    #[test]
    fn a_full_buffer_goes_on_in_the_next() {
        let c = copy();
        let parts: Vec<_> = (0..100)
            .map(|i| Rect {
                left: i,
                top: 0,
                right: i + 1,
                bottom: 160,
            })
            .collect();
        let (mut next, mut seen, mut turns) = (0, vec![], 0);
        while next < parts.len() {
            let mut words = [0xdead_beef; 128];
            let (n, then) = c.write(&parts, next, &mut words);
            assert!(then > next && n <= 128);
            seen.extend(run(&words[..n]).1.iter().map(|c| c[0]));
            next = then;
            turns += 1;
        }
        assert!(turns > 1);
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn what_the_engine_cannot_do_is_refused() {
        let c = copy();
        let mut words = [0; 256];
        let bad = |change: fn(&mut Copy)| {
            let mut c = c;
            change(&mut c);
            c
        };
        for c in [
            bad(|c| c.from_address = 0),
            bad(|c| c.from_address += 0x100),
            bad(|c| c.to_address += 0x40),
            bad(|c| c.from_rect.right = 161),
            bad(|c| c.from_rect.left = -1),
            bad(|c| c.from_rect.bottom = 0),
            bad(|c| c.to_rect.right = 0),
        ] {
            assert_eq!(c.write(&[c.to_rect], 0, &mut words), (0, 0));
        }
        assert_eq!(c.write(&[c.to_rect], 0, &mut words[..63]), (0, 0));
        for shape in [
            Shape {
                format: 0x16,
                ..SHAPE
            },
            Shape {
                width: 161,
                ..SHAPE
            },
            Shape { height: 0, ..SHAPE },
            Shape {
                samples: 3,
                ..SHAPE
            },
            Shape {
                pitch: 648,
                tiled: false,
                ..SHAPE
            },
            Shape {
                width: 1 << 16,
                pitch: 1 << 18,
                ..SHAPE
            },
        ] {
            assert_eq!(Picture::new(&shape), None, "{shape:?}");
        }
    }

    #[test]
    fn samples_are_averaged() {
        let mut c = copy();
        c.from = Picture::new(&Shape {
            samples: 4,
            pitch: 1280,
            ..SHAPE
        })
        .unwrap();
        let mut words = [0; 256];
        let (n, _) = c.write(&[c.to_rect], 0, &mut words);
        let (order, copies) = run(&words[..n]);
        assert!(order.contains(&(0x88c, 0x11)) && order.contains(&(0x248, 320)));
        assert!(order.contains(&(0x24c, 320)) && order.contains(&(0x8c4, 2)));
        assert_eq!(copies, [[0, 0, 160, 160, 1 << 32, 1 << 32]]);
    }

    #[test]
    fn linear_colours_become_srgb() {
        let mut c = copy();
        c.to_srgb = true;
        let mut words = [0; 256];
        let (n, _) = c.write(&[c.to_rect], 0, &mut words);
        assert!(run(&words[..n]).0.contains(&(0x200, 0xe7)));
    }

    #[test]
    fn the_empty_buffer_is_a_method_of_the_class() {
        assert_eq!(run(&NOTHING).0, [(0x100, 0)]);
    }
}
