//! 1406D0360. Split the region at aligned 64 MiB boundaries. Each
//! piece must see the occupancy produced by every preceding piece.
use super::{Child, Heap, Layout};
use core::ops::Range;

impl Layout {
    fn group(self, page: u32) -> Option<usize> {
        let offset = page.checked_sub(self.prefix)?;
        (offset < self.interior).then_some((offset >> 10) as usize)
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>, const N: usize> Heap<B, N> {
    /// 1406D2E50. The upper half counts occupied pages. Exterior
    /// pages have no metadata record and return zero.
    pub fn group_state(&self, index: usize, page: u32) -> Option<u32> {
        let c = self.children.get(index)?.as_ref()?;
        let layout = c.layout();
        if page >= layout.pages {
            return None;
        }
        let Some(k) = layout.group(page) else {
            return Some(0);
        };
        let b = c.groups.as_ref()?.as_ref();
        Some(u32::from_le_bytes(b.as_chunks::<4>().0[k]))
    }

    /// Slot 30h applies the low word of value after clearing the
    /// masked bits. It leaves the occupancy count untouched.
    pub fn set_group_flags(
        &mut self,
        index: usize,
        page: u32,
        value: u16,
        mask: u16,
    ) -> Option<()> {
        let c = self.children.get_mut(index)?.as_mut()?;
        let layout = c.layout();
        if page >= layout.pages {
            return None;
        }
        if let Some(k) = layout.group(page) {
            let w = &mut c.groups.as_mut()?.as_mut().as_chunks_mut::<2>().0[2 * k];
            *w = ((u16::from_le_bytes(*w) & !mask) | value).to_le_bytes();
        }
        Some(())
    }

    /// Slot 28h operates in pages. Only the seven selected state
    /// bits are writable. Invalid extents never begin a partial update.
    #[inline(never)]
    pub fn update(&mut self, index: usize, pages: Range<u32>, value: u32, mask: u32) -> Option<()> {
        let c = self.children.get_mut(index)?.as_mut()?;
        let layout = c.layout();
        if pages.is_empty() || pages.end > layout.pages {
            return None;
        }
        let group = |x: u32| (u64::from(x) + 1024 - u64::from(layout.prefix)) >> 10;
        let first = group(pages.start);
        let last = group(pages.end - 1);
        let change = Change {
            layout,
            value,
            mask,
        };
        if first == last {
            c.apply(&mut self.counters, &change, pages, true);
        } else {
            let edge = |g: u64| layout.prefix + (g << 10) as u32;
            c.apply(&mut self.counters, &change, pages.start..edge(first), false);
            c.apply(
                &mut self.counters,
                &change,
                edge(last - 1)..pages.end,
                false,
            );
            for k in first..last - 1 {
                c.apply(&mut self.counters, &change, edge(k)..edge(k + 1), false);
            }
        }
        Some(())
    }
}

struct Change {
    layout: Layout,
    value: u32,
    mask: u32,
}

// H counts 32-page units whose occupancy switched between empty and
// nonempty. The final word includes occupied tail padding from creation.
fn half_changes(old: u64, new: u64) -> u64 {
    u64::from((old as u32 == 0) != (new as u32 == 0))
        + u64::from((old >> 32 == 0) != (new >> 32 == 0))
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Child<B> {
    fn occupancy(&self, i: usize) -> u64 {
        let read = |k: usize| u64::from_le_bytes(self.planes[k].as_ref().as_chunks::<8>().0[i]);
        read(0) | read(1)
    }

    #[inline(never)]
    fn apply(
        &mut self,
        counters: &mut [u64; 12],
        change: &Change,
        pages: Range<u32>,
        single: bool,
    ) {
        let Change {
            layout,
            value,
            mask,
        } = *change;
        let (mut count, mut halves) = (0, 0);
        let first = pages.start / 64;
        let last = (pages.end - 1) / 64;
        for word in first..=last {
            let mut selected = u64::MAX;
            if word == first {
                selected <<= pages.start % 64;
            }
            if word == last {
                selected &= u64::MAX >> (63 - (pages.end - 1) % 64);
            }
            let i = word as usize;
            let before = self.occupancy(i);
            for k in (2..7).chain(0..2) {
                let bit = 1 << k;
                if mask & bit != 0 {
                    let bytes = &mut self.planes[k].as_mut().as_chunks_mut::<8>().0[i];
                    let old = u64::from_le_bytes(*bytes);
                    let new = if value & bit == 0 {
                        old & !selected
                    } else {
                        old | selected
                    };
                    *bytes = new.to_le_bytes();
                }
            }
            let after = self.occupancy(i);
            count += u64::from((before ^ after).count_ones());
            halves += half_changes(before, after);
        }
        if count == 0 {
            return;
        }
        let consuming = value & mask & 3 != 0;
        let mut adjust = |i: usize, n: u64| {
            let v = counters[i];
            counters[i] = if consuming {
                v.wrapping_sub(n)
            } else {
                v.wrapping_add(n)
            };
        };
        if let Some(k) = layout.group(pages.start) {
            let groups = self
                .groups
                .as_mut()
                .unwrap()
                .as_mut()
                .as_chunks_mut::<4>()
                .0;
            let record = &mut groups[k];
            let alternate = single && record[0] & 1 != 0;
            let old = u16::from_le_bytes([record[2], record[3]]);
            let delta = count as u16;
            let new = if consuming {
                old.wrapping_add(delta)
            } else {
                old.wrapping_sub(delta)
            };
            record[2..].copy_from_slice(&new.to_le_bytes());
            // First use or last release changes availability for the
            // whole group in the opposite accounting mode.
            let boundary = if consuming { old == 0 } else { old == delta };
            if alternate {
                if boundary {
                    adjust(1, 1024);
                    adjust(2, 32);
                }
                let side = (((pages.start - layout.prefix) >> 9) & 1) as usize;
                adjust(8 + side, count);
                adjust(10 + side, halves);
                return;
            }
            if boundary {
                for side in 0..2 {
                    adjust(8 + side, 512);
                    adjust(10 + side, 16);
                }
            }
        }
        adjust(1, count);
        adjust(2, halves);
        if layout.mirrored {
            adjust(4, count);
            adjust(5, halves);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::super::Field;
    use super::*;
    use std::vec::Vec;

    fn region(base: u64, n: u32) -> Heap<Vec<u8>, 1> {
        let mut h = Heap::EMPTY;
        assert_eq!(
            h.register(base, n, true, |size| Some(std::vec![0;size])),
            Some(0)
        );
        h
    }
    #[test]
    fn occupancy_is_the_union_and_flags_are_independent() {
        let mut h = region(0, 4096);
        let clean = *h.counters();
        h.update(0, 0..1, 0x12, 0x7f).unwrap();
        let busy = [128, 4095, 127, 128, 4095, 127, 64, 64, 1536, 1536, 48, 48];
        assert_eq!(*h.counters(), busy);
        assert_eq!(h.group_state(0, 1), Some(1 << 16));
        assert_eq!(h.page_state(0, 0, true), Some(0x12));
        assert_eq!(h.page_state(0, 0, false), Some(2));
        h.update(0, 0..1, 1, 1).unwrap();
        assert_eq!(*h.counters(), busy);
        h.update(0, 0..1, 0x48, 0x48).unwrap();
        assert_eq!(h.page_state(0, 0, true), Some(0x5b));
        h.update(0, 0..1, 0, 0xffff_ffbb).unwrap();
        assert_eq!(*h.counters(), clean);
        assert_eq!(h.page_state(0, 0, true), Some(0x40));
    }

    #[test]
    fn partial_halves_are_counted_once_across_group_boundaries() {
        let mut h = region(65536, 4051);
        let clean = *h.counters();
        assert_eq!(h.update(0, 0..4052, 1, 1), None);
        assert_eq!(h.update(0, 4051..4051, 1, 1), None);
        assert_eq!(h.update(1, 0..5, 1, 1), None);
        assert_eq!(*h.counters(), clean);
        h.update(0, 0..4051, 0x12, 0x7f).unwrap();
        assert_eq!(*h.counters(), [126, 0, 0, 126, 0, 0, 32, 32, 0, 0, 0, 0]);
        assert_eq!(h.group_state(0, 1022), Some(0));
        assert_eq!(h.group_state(0, 1023), Some(1024 << 16));
        assert_eq!(h.group_state(0, 3070), Some(1024 << 16));
        assert_eq!(h.group_state(0, 3071), Some(0));
        assert_eq!(h.ordinary_kib(Field::Length), Some(0));
        h.update(0, 0..4051, 0, 0x7f).unwrap();
        assert_eq!(*h.counters(), clean);
    }

    #[test]
    fn alternate_group_charges_the_whole_group_and_only_the_starting_half() {
        let mut h = region(0, 1024);
        let clean = *h.counters();
        h.set_group_flags(0, 5, 0x81, 1).unwrap();
        assert_eq!(h.group_state(0, 1), Some(0x81));
        h.update(0, 511..513, 2, 2).unwrap();
        assert_eq!(
            *h.counters(),
            [32, 0, 0, 32, 1024, 32, 16, 16, 510, 512, 14, 16]
        );
        assert_eq!(h.group_state(0, 900), Some(0x20081));
        h.update(0, 511..513, 0, 2).unwrap();
        assert_eq!(*h.counters(), clean);
    }
}
