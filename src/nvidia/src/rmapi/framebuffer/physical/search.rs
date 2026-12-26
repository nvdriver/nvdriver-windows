//! Physical candidate selection. An address returned here is a search
//! result only. Admission, recovery, commit and notification belong to
//! the allocator holding the child lock.
mod scattered;
use super::{Child, Heap, Layout};
use nv_win_abi::NvStatus;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Search {
    /// Inclusive byte offsets relative to this child. Two zeros mean all.
    pub minimum: u64,
    pub maximum: u64,
    pub count: u64,
    pub page_bytes: u64,
    pub alignment: u64,
    /// None for an ordinary search, otherwise select the low or high
    /// 32 MiB half of a complete 64 MiB group.
    pub upper_half: Option<bool>,
    pub suppress_fallback: bool,
    pub reverse: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Candidate {
    pub address: u64,
    pub completed: u64,
}

const EXHAUSTED: NvStatus = NvStatus(0x51);
const RECOVER: NvStatus = NvStatus(0x17);

impl<B: AsRef<[u8]> + AsMut<[u8]>, const N: usize> Heap<B, N> {
    /// Slot 60h, 1406D2EB0. None indicates invalid local input. A fallback
    /// address requires recovery and carries zero completed pages. Early
    /// errors leave both output words intact. The caller must validate
    /// restricted sizes before committing any result (see below).
    pub fn contiguous(&self, index: usize, q: Search, out: &mut Candidate) -> Option<NvStatus> {
        let c = self.children.get(index)?.as_ref()?;
        let layout = c.layout();
        if let Some(status) = q.early_error(layout) {
            return Some(status);
        }
        let scan = Scan::new(layout, q)?;
        for fallback in [false, true] {
            if fallback && q.suppress_fallback {
                break;
            }
            if let Some(page) = c.find(&scan, fallback) {
                out.address = layout.base_bytes + (page << 16);
                if fallback {
                    return Some(RECOVER);
                }
                out.completed = q.count;
                return Some(NvStatus::OK);
            }
            out.completed = 0;
        }
        Some(EXHAUSTED)
    }
}

impl Search {
    fn early_error(self, layout: Layout) -> Option<NvStatus> {
        self.upper_half?;
        if self.reverse || self.alignment > 1 << 25 {
            return Some(NvStatus(0x1f));
        }
        (layout.interior == 0).then_some(EXHAUSTED)
    }
}

struct Scan {
    base: u64,
    prefix: u64,
    end: u64,
    lower: u64,
    limit: u64,
    length: u64,
    mask: u64,
    half: Option<bool>,
    reverse: bool,
}

impl Scan {
    fn new(l: Layout, q: Search) -> Option<Self> {
        let length = q.count.checked_mul(q.page_bytes >> 16)?;
        if length == 0
            || q.page_bytes & 0xffff != 0
            || q.alignment < 65536
            || !q.alignment.is_power_of_two()
        {
            return None;
        }
        let prefix = u64::from(l.prefix);
        let end = prefix + u64::from(l.interior);
        let mut lower = q.minimum >> 16;
        let mut limit = u64::from(l.pages);
        if q.minimum != 0 || q.maximum != 0 {
            limit = limit.min((q.maximum >> 16) + 1);
        }
        if q.upper_half.is_some() {
            lower = lower.max(prefix);
            limit = limit.min(end);
        }
        Some(Self {
            base: l.base_bytes >> 16,
            prefix,
            end,
            lower,
            limit,
            length,
            mask: (q.alignment >> 16) - 1,
            half: q.upper_half,
            reverse: q.reverse,
        })
    }

    fn after_conflict(&self, words: &[[u8; 8]], bit: u64) -> Option<u64> {
        if self.reverse {
            Some(locate(words, self.lower, bit, true, true)? + 1)
        } else {
            locate(words, bit + 1, self.limit, false, true)
        }
    }

    // The cursor is a start in forward mode and an exclusive end in reverse.
    fn align(&self, cursor: u64) -> Option<u64> {
        if self.reverse {
            let start = cursor.checked_sub(self.length)?;
            start.checked_sub((start + self.base) & self.mask)
        } else {
            Some(cursor + ((cursor + self.base).wrapping_neg() & self.mask))
        }
    }
}

impl<B: AsRef<[u8]>> Child<B> {
    // A marked group moves the cursor directly to a boundary. Only an
    // actual bitmap collision repeats the alignment step.
    fn skip_group(&self, s: &Scan, start: u64, limit: u64) -> Option<u64> {
        let groups = self.groups.as_ref()?.as_ref().as_chunks::<4>().0;
        if let Some(upper) = s.half {
            let i = (start - s.prefix) >> 10;
            let group = s.prefix + (i << 10);
            let half = group + u64::from(upper) * 512;
            if start < half {
                return Some(half);
            }
            let flags = u32::from_le_bytes(groups[i as usize]);
            return (limit > half + 512 || (flags & 1 == 0 && flags >> 16 != 0))
                .then_some(half + 1024);
        }
        let lo = start.max(s.prefix);
        let hi = limit.min(s.end);
        if lo >= hi {
            return None;
        }
        let mut indices = ((lo - s.prefix) >> 10)..=(((hi - 1) - s.prefix) >> 10);
        let marked = |i: &u64| groups[*i as usize][0] & 1 != 0;
        if s.reverse {
            let i = indices.rfind(marked)?;
            Some(
                (s.prefix + i * 1024)
                    .checked_sub(s.length)
                    .unwrap_or(u64::MAX),
            )
        } else {
            let i = indices.find(marked)?;
            Some(s.prefix + (i + 1) * 1024)
        }
    }

    #[inline(never)]
    fn find(&self, s: &Scan, fallback: bool) -> Option<u64> {
        // 1406CF7D8 returns positive 1Fh before testing the bounds.
        // 1406D2FF2 treats it as an index. This models the observable
        // slot return, never permission to use that extent.
        if s.half.is_some() && s.length > 512 {
            return Some(31);
        }
        let last = s.limit.checked_sub(s.length)?;
        let mut pos = s.align(if s.reverse { s.limit } else { s.lower })?;
        let mut checked = [if s.reverse { s.limit } else { s.lower }; 7];
        'candidate: while pos >= s.lower && pos <= last {
            let end = pos + s.length;
            if let Some(next) = self.skip_group(s, pos, end) {
                pos = next;
                continue;
            }
            for (i, cursor) in checked.iter_mut().enumerate() {
                if fallback && matches!(i, 0 | 4) {
                    continue;
                }
                let words = self.planes[i].as_ref().as_chunks::<8>().0;
                let (a, b) = if s.reverse {
                    (pos, end.min(*cursor))
                } else {
                    (pos.max(*cursor), end)
                };
                if let Some(bit) = locate(words, a, b, s.reverse, false) {
                    // Advance over the entire set run on the first
                    // conflicting plane, even beyond this candidate.
                    *cursor = s.after_conflict(words, bit)?;
                    pos = s.align(*cursor)?;
                    continue 'candidate;
                }
                *cursor = if s.reverse { pos } else { end };
            }
            return Some(pos);
        }
        None
    }
}

// First (last in reverse) bit of the requested polarity in [lo,hi).
fn locate(words: &[[u8; 8]], lo: u64, hi: u64, reverse: bool, clear: bool) -> Option<u64> {
    if lo >= hi {
        return None;
    }
    let first = lo / 64;
    let last = (hi - 1) / 64;
    let range = first..=last;
    for k in range {
        let i = if reverse { last - (k - first) } else { k };
        let word = u64::from_le_bytes(words[i as usize]);
        let mut bits = if clear { !word } else { word };
        if i == first {
            bits &= u64::MAX << (lo % 64);
        }
        if i == last {
            bits &= u64::MAX >> (63 - (hi - 1) % 64);
        }
        if bits != 0 {
            let bit = if reverse {
                63 - bits.leading_zeros()
            } else {
                bits.trailing_zeros()
            };
            return Some(i * 64 + u64::from(bit));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;
    type TestHeap = Heap<Vec<u8>, 1>;
    const ONE: Search = Search {
        minimum: 0,
        maximum: 0,
        count: 1,
        page_bytes: 65536,
        alignment: 65536,
        upper_half: None,
        suppress_fallback: false,
        reverse: false,
    };
    fn heap(base: u64, n: u32) -> TestHeap {
        let mut h = TestHeap::EMPTY;
        h.register(base << 16, n, false, |n| Some(std::vec![0;n]))
            .unwrap();
        h
    }
    fn probe(h: &TestHeap, q: Search) -> (u32, u64, u64) {
        let mut out = Candidate {
            address: 111,
            completed: 222,
        };
        let before = *h.counters();
        let status = h.contiguous(0, q, &mut out).unwrap();
        assert_eq!(*h.counters(), before);
        (status.0, out.address, out.completed)
    }

    #[test]
    fn preferred_pass_precedes_recovery_across_words() {
        let mut h = heap(3, 1131);
        h.update(0, 0..1131, 0x11, 0x7f).unwrap();
        h.update(0, 60..136, 0, 0x7f).unwrap();
        let q = Search {
            count: 2,
            page_bytes: 32 << 16,
            alignment: 8 << 16,
            ..ONE
        };
        assert_eq!(probe(&h, q), (0, 64 << 16, 2));
        assert_eq!(probe(&h, Search { reverse: true, ..q }), (0, 72 << 16, 2));
        for bit in [2, 4, 8, 32, 64] {
            h.update(0, 64..65, bit, 0x7f).unwrap();
            assert_eq!(probe(&h, q), (0, 72 << 16, 2));
            h.update(0, 64..65, 0, 0x7f).unwrap();
            h.update(0, 70..71, bit, 0x7f).unwrap();
            assert_eq!(probe(&h, q), (0x17, 8 << 16, 0));
            assert_eq!(
                probe(
                    &h,
                    Search {
                        suppress_fallback: true,
                        ..q
                    }
                ),
                (0x51, 111, 0)
            );
            h.update(0, 70..71, 0, 0x7f).unwrap();
        }
        let q = Search {
            minimum: 65 << 16,
            maximum: (129 << 16) - 1,
            alignment: 1 << 16,
            ..q
        };
        assert_eq!(probe(&h, q), (0, 68 << 16, 2));
        assert_eq!(
            probe(
                &h,
                Search {
                    maximum: q.maximum - 65536,
                    ..q
                }
            ),
            (0x51, 111, 0)
        );
    }

    #[test]
    fn group_skips_and_bitmap_skips_have_different_alignment() {
        let mut h = heap(0, 2048);
        let q = Search {
            count: 2,
            alignment: 64 << 16,
            reverse: true,
            ..ONE
        };
        h.set_group_flags(0, 1024, 1, 1).unwrap();
        assert_eq!(probe(&h, q), (0, 1022 << 16, 2));
        h.set_group_flags(0, 1024, 0, 1).unwrap();
        h.update(0, 1024..2048, 2, 0x7f).unwrap();
        assert_eq!(probe(&h, q), (0, 960 << 16, 2));
        let mut h = heap(2307, 3201);
        h.set_group_flags(0, 765, 1, 1).unwrap();
        h.set_group_flags(0, 1789, 1, 1).unwrap();
        assert_eq!(
            probe(
                &h,
                Search {
                    count: 4,
                    page_bytes: 8 << 16,
                    alignment: 4096 << 16,
                    ..ONE
                }
            ),
            (0, 5120 << 16, 4)
        );
    }

    #[test]
    fn restricted_half_metadata_and_early_outputs() {
        let mut h = heap(0, 2048);
        let q = Search {
            upper_half: Some(true),
            ..ONE
        };
        assert_eq!(probe(&heap(0, 63), q), (0x51, 111, 222));
        assert_eq!(probe(&h, Search { reverse: true, ..q }), (31, 111, 222));
        assert_eq!(
            probe(
                &h,
                Search {
                    alignment: 1 << 26,
                    ..q
                }
            ),
            (31, 111, 222)
        );
        h.update(0, 0..1, 2, 0x7f).unwrap();
        assert_eq!(probe(&h, q), (0, 1536 << 16, 1));
        h.set_group_flags(0, 0, 1, 1).unwrap();
        assert_eq!(probe(&h, Search { count: 512, ..q }), (0, 512 << 16, 512));
        assert_eq!(
            probe(
                &h,
                Search {
                    count: 513,
                    minimum: 1536 << 16,
                    maximum: 1700 << 16,
                    ..q
                }
            ),
            (0, 31 << 16, 513)
        );
        assert_eq!(
            probe(
                &h,
                Search {
                    upper_half: Some(false),
                    count: 512,
                    ..q
                }
            ),
            (0, 1024 << 16, 512)
        );
    }
}
