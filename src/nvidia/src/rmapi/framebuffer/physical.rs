//! 621.01 physical heap children, slots 08h, 10h and 40h.
//! The owner supplies exclusive pool buffers and holds synchronization
//! across registration, page state changes, queries and teardown.
use super::{Field, Plane, Region};
mod search;
pub use search::{Candidate, Search};
mod update;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    pub base_bytes: u64,
    pub pages: u32,
    pub prefix: u32,
    pub interior: u32,
    pub mirrored: bool,
}

impl Layout {
    fn new(base_bytes: u64, pages: u32, mirrored: bool) -> Option<Self> {
        if pages == 0 || base_bytes & 0xffff != 0 {
            return None;
        }
        let base = base_bytes >> 16;
        base_bytes.checked_add(u64::from(pages) << 16)?;
        let prefix = (base.wrapping_neg() & 1023) as u32;
        // Only complete 64 MiB groups have metadata. Reject a descriptor
        // ending before its first boundary instead of wrapping the extent.
        let interior = pages.checked_sub(prefix)? & !1023;
        Some(Self {
            base_bytes,
            pages,
            prefix,
            interior,
            mirrored,
        })
    }

    fn account(self, counters: &mut [u64; 12], add: bool) {
        let n = u64::from(self.pages);
        let q = n >> 5;
        let m = u64::from(self.interior) >> 1;
        let r = m >> 5;
        let (marked, units) = if self.mirrored { (n, q) } else { (0, 0) };
        for (field, delta) in counters
            .iter_mut()
            .zip([q, n, q, units, marked, units, r, r, m, m, r, r])
        {
            *field = if add {
                field.wrapping_add(delta)
            } else {
                field.wrapping_sub(delta)
            };
        }
    }
}

// Keep the backing objects in the same release order as 1406D26C0.
// Scalar fields reside in the pool record. References are owned Rust
// values and are never exposed as addresses in this record.
struct Child<B> {
    planes: [B; 7],
    groups: Option<B>,
    record: B,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Child<B> {
    fn layout(&self) -> Layout {
        let b = self.record.as_ref();
        let get = |n| u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
        Layout {
            base_bytes: get(0),
            pages: get(8) as u32,
            prefix: get(16) as u32,
            interior: get(24) as u32,
            mirrored: b[0x78] != 0,
        }
    }

    fn region(&self) -> Region<'_> {
        let layout = self.layout();
        Region {
            base_bytes: layout.base_bytes,
            pages: layout.pages,
            left: Plane::Bytes(self.planes[0].as_ref().as_chunks::<8>().0),
            right: Plane::Bytes(self.planes[1].as_ref().as_chunks::<8>().0),
        }
    }

    #[inline(never)]
    fn build(
        layout: Layout,
        counters: &mut [u64; 12],
        mut alloc: impl FnMut(usize) -> Option<B>,
    ) -> Option<Self> {
        let mut zero = |size| {
            let mut b = alloc(size)?;
            if b.as_mut().len() != size {
                return None;
            }
            b.as_mut().fill(0);
            Some(b)
        };
        let mut record = zero(128)?;
        let words = layout.pages.div_ceil(64) as usize;
        let b = record.as_mut();
        for (dest, value) in b.as_chunks_mut::<8>().0.iter_mut().zip([
            layout.base_bytes,
            u64::from(layout.pages),
            u64::from(layout.prefix),
            u64::from(layout.interior),
            words as u64,
        ]) {
            *dest = value.to_le_bytes();
        }
        b[0x78] = u8::from(layout.mirrored);
        layout.account(counters, true);
        let children = (|| {
            let mut planes = [const { None }; 7];
            for plane in &mut planes {
                *plane = Some(zero(words * 8)?);
            }
            let mut planes = planes.map(Option::unwrap);
            if !layout.pages.is_multiple_of(64) {
                let pad = u64::MAX << (layout.pages % 64);
                planes[1].as_mut()[8 * (words - 1)..].copy_from_slice(&pad.to_le_bytes());
            }
            let count = (layout.interior >> 10) as usize;
            let groups = if count == 0 {
                None
            } else {
                Some(zero(count * 4)?)
            };
            Some((planes, groups))
        })();
        match children {
            Some((planes, groups)) => Some(Self {
                planes,
                groups,
                record,
            }),
            None => {
                layout.account(counters, false);
                None
            }
        }
    }

    fn release(self, counters: &mut [u64; 12]) {
        let layout = self.layout();
        drop(self.planes);
        layout.account(counters, false);
        drop(self.groups);
        drop(self.record);
    }
}

/// A shared set of 64 KiB regions. The adapter owns these buffers for
/// the entire registered lifetime. B must keep the requested byte extent
/// stable and release its nonpaged backing on drop.
pub struct Heap<B, const N: usize> {
    children: [Option<Child<B>>; N],
    len: usize,
    counters: [u64; 12],
}

impl<B: AsRef<[u8]> + AsMut<[u8]>, const N: usize> Heap<B, N> {
    pub const EMPTY: Self = Self {
        children: [const { None }; N],
        len: 0,
        counters: [0; 12],
    };

    /// Slot 08h. Publish only after the entire child has been initialized.
    pub fn register(
        &mut self,
        base_bytes: u64,
        pages: u32,
        mirrored: bool,
        alloc: impl FnMut(usize) -> Option<B>,
    ) -> Option<usize> {
        let index = self.len;
        let slot = self.children.get_mut(index)?;
        let layout = Layout::new(base_bytes, pages, mirrored)?;
        *slot = Some(Child::build(layout, &mut self.counters, alloc)?);
        self.len += 1;
        Some(index)
    }

    /// Slot 10h. The caller must retire outstanding reservations first.
    pub fn release_last(&mut self) -> bool {
        let Some(index) = self.len.checked_sub(1) else {
            return false;
        };
        self.len = index;
        self.children[index]
            .take()
            .unwrap()
            .release(&mut self.counters);
        true
    }

    pub fn layout(&self, index: usize) -> Option<Layout> {
        Some(self.children.get(index)?.as_ref()?.layout())
    }
    pub fn counters(&self) -> &[u64; 12] {
        &self.counters
    }

    /// Slot 40h. Reads two occupancy bits or the full seven state bits.
    pub fn page_state(&self, index: usize, page: u32, extended: bool) -> Option<u8> {
        let c = self.children.get(index)?.as_ref()?;
        if page >= c.layout().pages {
            return None;
        }
        let mut state = 0;
        for (i, b) in c
            .planes
            .iter()
            .take(if extended { 7 } else { 2 })
            .enumerate()
        {
            state |= ((b.as_ref()[page as usize / 8] >> (page % 8)) & 1) << i;
        }
        Some(state)
    }

    pub fn ordinary_kib(&self, field: Field) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        Some(
            field.measure(
                self.children[..self.len]
                    .iter()
                    .flatten()
                    .map(Child::region),
                self.counters[1],
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn initialize_only_out_of_range_bits_on_the_second_plane() {
        for tail in 0..64u32 {
            let mut heap: Heap<Vec<u8>, 1> = Heap::EMPTY;
            let pages = 2048 + tail;
            assert_eq!(
                heap.register(3 << 16, pages, true, |n| Some(std::vec![0x55;n])),
                Some(0)
            );
            let child = heap.children[0].as_ref().unwrap();
            let layout = child.layout();
            assert_eq!((layout.prefix, layout.interior), (1021, 1024));
            assert_eq!(child.groups.as_deref(), Some(&[0; 4][..]));
            for (i, plane) in child.planes.iter().enumerate() {
                let j = plane.len() - 8;
                assert!(plane[..j].iter().all(|&b| b == 0));
                let pad = if i == 1 && tail != 0 {
                    u64::MAX << tail
                } else {
                    0
                };
                assert_eq!(plane[j..], pad.to_le_bytes());
            }
            assert_eq!(heap.page_state(0, pages - 1, true), Some(0));
            assert_eq!(heap.page_state(0, pages, true), None);
            assert_eq!(heap.layout(1), None);
            assert!(heap.release_last());
            assert_eq!(*heap.counters(), [0; 12]);
        }
    }

    #[test]
    fn invalid_descriptor_never_reaches_the_pool() {
        let mut heap: Heap<Vec<u8>, 1> = Heap::EMPTY;
        for (base, pages) in [(0, 0), (2, 100), (65536, 1), (u64::MAX << 16, 1)] {
            assert_eq!(heap.register(base, pages, false, |_| panic!()), None);
        }
        assert_eq!(
            heap.register(0, 64, false, |n| Some(std::vec![0;n-1])),
            None
        );
        assert_eq!(*heap.counters(), [0; 12]);
    }
}
