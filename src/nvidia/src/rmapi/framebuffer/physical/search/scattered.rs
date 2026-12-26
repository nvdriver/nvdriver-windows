//! Slot 68h. A vector search has one scan with two insertion points.
//! It may leave partial results in storage on exhaustion.
use super::{locate, Child, Heap, NvStatus, Scan, Search, EXHAUSTED, RECOVER};

impl<B: AsRef<[u8]> + AsMut<[u8]>, const N: usize> Heap<B, N> {
    /// 1406D30F0. Supply exactly one address word per requested page.
    /// The completed count records only preferred pages. Other words may
    /// be recovery candidates or scratch data, never owned allocations.
    /// None rejects a local shape outside the verified input contract.
    pub fn scattered(
        &self,
        index: usize,
        q: Search,
        addresses: &mut [[u8; 8]],
        completed: &mut u64,
    ) -> Option<NvStatus> {
        let c = self.children.get(index)?.as_ref()?;
        let layout = c.layout();
        if let Some(status) = q.early_error(layout) {
            return Some(status);
        }
        let n = addresses.len();
        if q.count != n as u64
            || n == 0
            || q.alignment != q.page_bytes
            || q.page_bytes == 0
            || ((q.minimum != 0 || q.maximum != 0)
                && (!q.minimum.is_multiple_of(q.page_bytes)
                    || !q.maximum.wrapping_add(1).is_multiple_of(q.page_bytes)))
        {
            return None;
        }
        let scan = Scan::new(layout, Search { count: 1, ..q })?;
        let mut staged = Staged {
            addresses,
            preferred: 0,
            tail: n,
        };
        c.collect_pages(&scan, &mut staged);
        *completed = staged.preferred as u64;
        Some(staged.finalize(layout.base_bytes, q.suppress_fallback))
    }
}

struct Staged<'a> {
    addresses: &'a mut [[u8; 8]],
    preferred: usize,
    tail: usize,
}

impl Staged<'_> {
    fn push(&mut self, pos: u64, fallback: bool) {
        let slot = if fallback {
            self.tail -= 1;
            self.tail
        } else {
            self.preferred += 1;
            self.preferred - 1
        };
        self.addresses[slot] = pos.to_le_bytes();
    }

    fn finalize(self, base: u64, suppress: bool) -> NvStatus {
        let n = self.addresses.len();
        let mut convert = self.preferred;
        if !suppress {
            // Even unused scratch entries participate in the reversal.
            self.addresses[self.preferred..].reverse();
            convert += (n - self.tail).min(n - self.preferred);
        }
        for dst in self.addresses[..convert].iter_mut().rev() {
            *dst = (base + (u64::from_le_bytes(*dst) << 16)).to_le_bytes();
        }
        if self.preferred == n {
            NvStatus::OK
        } else if convert == n {
            RECOVER
        } else {
            EXHAUSTED
        }
    }
}

impl<B: AsRef<[u8]>> Child<B> {
    #[inline(never)]
    fn collect_pages(&self, s: &Scan, staged: &mut Staged<'_>) -> Option<()> {
        let last = s.limit.checked_sub(s.length)?;
        let mut pos = s.align(if s.reverse { s.limit } else { s.lower })?;
        'candidate: while pos >= s.lower && pos <= last && staged.preferred < staged.addresses.len()
        {
            let end = pos + s.length;
            // The ordinary vector path tests only the leading page
            // in the search direction. Restricted checks cover the extent.
            let (a, b) = if s.half.is_some() {
                (pos, end)
            } else if s.reverse {
                (end - 1, end)
            } else {
                (pos, pos + 1)
            };
            if let Some(next) = self.skip_group(s, a, b) {
                pos = next;
                continue;
            }
            let mut fallback = false;
            for (i, plane) in self.planes.iter().enumerate() {
                let words = plane.as_ref().as_chunks::<8>().0;
                if let Some(bit) = locate(words, pos, end, s.reverse, false) {
                    if matches!(i, 0 | 4) && staged.tail > staged.preferred {
                        fallback = true;
                        continue;
                    }
                    pos = s.align(s.after_conflict(words, bit)?)?;
                    continue 'candidate;
                }
            }
            staged.push(pos, fallback);
            pos = if s.reverse {
                pos.checked_sub(s.length)?
            } else {
                end
            };
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    const BASE: u64 = 3072 << 16;
    fn page(p: u64) -> u64 {
        BASE + (p << 16)
    }
    fn query(n: usize, reverse: bool, suppress: bool) -> (u32, u64, Vec<u64>) {
        let mut heap = Heap::<Vec<u8>, 1>::EMPTY;
        heap.register(BASE, 8, false, |n| Some(std::vec![0;n]))
            .unwrap();
        for (i, v) in [1, 0, 16, 2, 0, 0x11, 8, 0].into_iter().enumerate() {
            let i = i as u32;
            heap.update(0, i..i + 1, v, 127).unwrap();
        }
        let search = Search {
            minimum: 0,
            maximum: 0,
            count: n as u64,
            page_bytes: 65536,
            alignment: 65536,
            upper_half: None,
            suppress_fallback: suppress,
            reverse,
        };
        let mut out: Vec<_> = (11111..11111 + n as u64).map(u64::to_le_bytes).collect();
        let mut preferred = 222;
        let status = heap.scattered(0, search, &mut out, &mut preferred).unwrap();
        (
            status.0,
            preferred,
            out.into_iter().map(u64::from_le_bytes).collect(),
        )
    }

    #[test]
    fn preferred_replaces_staged_entries_and_recovery_keeps_discovery_order() {
        for (n, reverse, skip, status, pages) in [
            (3, false, false, 0, &[1, 4, 7][..]),
            (4, false, false, 23, &[1, 4, 7, 0]),
            (6, true, false, 23, &[7, 4, 1, 5, 2, 0]),
            (2, true, true, 0, &[7, 4]),
        ] {
            assert_eq!(
                query(n, reverse, skip),
                (
                    status,
                    n.min(3) as u64,
                    pages.iter().copied().map(page).collect()
                )
            );
        }
    }

    #[test]
    fn exhaustion_keeps_raw_indices_when_suppressed_and_reverses_unused_words_otherwise() {
        assert_eq!(
            query(7, false, true),
            (81, 3, std::vec![page(1), page(4), page(7), 11114, 5, 2, 0])
        );
        assert_eq!(
            query(8, false, false),
            (
                81,
                3,
                std::vec![
                    page(1),
                    page(4),
                    page(7),
                    page(0),
                    page(2),
                    page(5),
                    11115,
                    11114
                ]
            )
        );
    }

    #[test]
    fn early_exits_and_unverified_shapes_do_not_mutate_outputs() {
        let mut h = Heap::<Vec<u8>, 1>::EMPTY;
        h.register(0, 30, false, |n| Some(std::vec![0;n])).unwrap();
        let q = Search {
            minimum: 0,
            maximum: 0,
            count: 1,
            page_bytes: 65536,
            alignment: 65536,
            upper_half: Some(true),
            suppress_fallback: false,
            reverse: false,
        };
        for (r, status) in [
            (q, Some(EXHAUSTED)),
            (Search { reverse: true, ..q }, Some(NvStatus(31))),
            (
                Search {
                    upper_half: None,
                    alignment: 131072,
                    ..q
                },
                None,
            ),
            (
                Search {
                    upper_half: None,
                    count: 2,
                    ..q
                },
                None,
            ),
        ] {
            let mut out = [[0xaa; 8]];
            let mut done = 123;
            assert_eq!(h.scattered(0, r, &mut out, &mut done), status);
            assert_eq!((out, done), ([[0xaa; 8]], 123));
        }
    }
}
