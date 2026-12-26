//! 621.01 host RM queries of the 64 KiB framebuffer allocator.
//! The reported span is a statistic. It is not an allocation decision.
//! The allocator owns and synchronizes both bitmaps for the whole scan.

use nv_win_abi::NvStatus;
mod physical;
pub use physical::{Candidate, Heap, Layout, Search};

/// A single request against the current adapter. No pointers into a
/// caller's packet or allocator storage survive the call.
pub type Query = fn(gpu: u32, client: u32, object: u32, field: Field) -> Result<u32, NvStatus>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Capacity,
    Extra,
    Base,
    Length,
    Offset,
    Available,
}

impl Field {
    pub(super) fn decode(index: u32) -> Option<Self> {
        Some(match index {
            9 => Self::Capacity,
            0x10 => Self::Extra,
            0x11 => Self::Base,
            0x12 => Self::Length,
            0x13 => Self::Offset,
            0x16 => Self::Available,
            _ => return None,
        })
    }

    /// Ordinary local heap, no redirected counter, reservation adjustment
    /// or special client override, extra getter 140006210. The caller must
    /// establish these conditions separately for each selector.
    pub fn ordinary_kib(self, regions: &[Region<'_>], available_pages: u64) -> u32 {
        self.measure(regions.iter().copied(), available_pages)
    }

    fn measure<'a>(self, regions: impl Iterator<Item = Region<'a>>, available_pages: u64) -> u32 {
        let pages = match self {
            Self::Capacity => regions.fold(0u64, |sum, r| sum.wrapping_add(u64::from(r.pages))),
            Self::Extra => 0,
            Self::Available => available_pages,
            Self::Base | Self::Length | Self::Offset => {
                // 1402BF870 passes the same offset output to every
                // child, but updates the base only on strict improvement.
                let (mut length, mut base, mut offset) = (0, 0, 0);
                for region in regions {
                    let (size, at) = region.reported_span();
                    offset = at;
                    if size > length {
                        length = size;
                        base = region.base_bytes;
                    }
                }
                if self == Self::Base {
                    return (base >> 10) as u32;
                }
                u64::from(if self == Self::Length { length } else { offset })
            }
        };
        (pages << 6) as u32
    }
}

// The nonpaged pool exposes bytes. Read the same little-endian
// words without reinterpreting an unaligned buffer as a typed slice.
#[derive(Clone, Copy)]
enum Plane<'a> {
    Words(&'a [u64]),
    Bytes(&'a [[u8; 8]]),
}
impl Plane<'_> {
    fn read(&self, i: usize) -> u64 {
        match self {
            Self::Words(words) => words[i],
            Self::Bytes(words) => u64::from_le_bytes(words[i]),
        }
    }
}

/// One child of the local allocator, with two independent occupancy
/// planes. Only bits below the declared capacity participate.
#[derive(Clone, Copy)]
pub struct Region<'a> {
    pages: u32,
    base_bytes: u64,
    left: Plane<'a>,
    right: Plane<'a>,
}

impl<'a> Region<'a> {
    pub fn new(pages: u32, base_bytes: u64, left: &'a [u64], right: &'a [u64]) -> Option<Self> {
        if pages == 0 {
            return None;
        }
        let words = pages.div_ceil(64) as usize;
        Some(Self {
            pages,
            base_bytes,
            left: Plane::Words(left.get(..words)?),
            right: Plane::Words(right.get(..words)?),
        })
    }

    /// 1406D27A0, (length, relative offset) in pages. Each full clear
    /// word extends the pending run. The local result wins ties against
    /// a run crossing a word boundary. Earlier global winners survive ties.
    pub fn reported_span(&self) -> (u32, u32) {
        let (mut best, mut start, mut carry) = (0, 0, 0);
        let words = self.pages.div_ceil(64) as usize;
        for i in 0..words {
            let mut word = self.left.read(i) | self.right.read(i);
            if i + 1 == words && !self.pages.is_multiple_of(64) {
                word |= u64::MAX << (self.pages % 64);
            }
            if word == 0 {
                carry += 64;
                continue;
            }
            let pos = (i as u32) * 64;
            let incoming = carry + word.trailing_zeros();
            let (local, at) = word_span(word);
            let size = incoming.max(local);
            if size > best {
                best = size;
                start = if local >= incoming {
                    pos + at
                } else {
                    pos - carry
                };
            }
            carry = word.leading_zeros();
        }
        if carry > best {
            (carry, self.pages - carry)
        } else {
            (best, start)
        }
    }
}

// The nonzero word is left-aligned first. The introduced zeros take
// part in the scan. The shifted high bit stays set until the cursor has
// exhausted its budget, so no interior zero run can have length 64.
fn word_span(word: u64) -> (u32, u32) {
    let head = word.leading_zeros();
    let mut bits = word << head;
    let mut pos = head;
    let (mut best, mut at) = (head, 64 - head);
    while pos < 64 {
        let skip = bits.trailing_ones();
        pos += skip;
        if pos >= 64 {
            break;
        }
        bits >>= skip;
        let run = bits.trailing_zeros();
        if run > best {
            best = run;
            at = pos;
        }
        pos += run;
        bits >>= run;
    }
    (best, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_alignment_and_ties_follow_the_query_worker() {
        let cases = [
            (0u64, (64, 0)),
            (u64::MAX, (0, 0)),
            (0x7fff_ffff_ffff_fffe, (2, 1)),
            (0xffff_ffff_ffff_f0f0, (4, 0)),
            (1, (63, 1)),
            (1 << 63, (63, 0)),
        ];
        for (word, expected) in cases {
            assert_eq!(
                Region::new(64, 0, &[word], &[0]).unwrap().reported_span(),
                expected
            );
        }
        // A global tie preserves the earlier four pages.
        let tie = Region::new(128, 0, &[u64::MAX >> 4, !0xf00], &[0, 0]).unwrap();
        assert_eq!(tie.reported_span(), (4, 60));
        // Both four-page candidates improve on two. The local one wins.
        let tie = Region::new(128, 0, &[u64::MAX >> 2, !0xf03], &[0, 0]).unwrap();
        assert_eq!(tie.reported_span(), (4, 72));
    }

    #[test]
    fn bounds_tail_mask_and_cross_word_carry() {
        assert!(Region::new(0, 0, &[], &[]).is_none());
        assert!(Region::new(65, 0, &[0], &[0, 0]).is_none());
        assert!(Region::new(65, 0, &[0, 0], &[0]).is_none());
        let r = Region::new(191, 0, &[0x3ff, 0, 0, 0], &[0, 0, 0, 0]).unwrap();
        assert_eq!(r.reported_span(), (181, 10));
        let r = Region::new(192, 0, &[0, 0, 0], &[0x3ff, 0, 0]).unwrap();
        assert_eq!(r.reported_span(), (182, 10));
    }

    #[test]
    fn descriptor_belongs_to_first_winner_offset_to_final_child() {
        let regions = [
            Region::new(64, 0x12345, &[0], &[0]).unwrap(),
            Region::new(64, 0x50000, &[0], &[0]).unwrap(),
            Region::new(8, 0x90000, &[3], &[4]).unwrap(),
        ];
        use Field::*;
        let got = [Capacity, Extra, Available, Base, Length, Offset]
            .map(|q| q.ordinary_kib(&regions, 133));
        assert_eq!(got, [136 * 64, 0, 133 * 64, 0x12345 >> 10, 64 * 64, 3 * 64]);
    }
}
