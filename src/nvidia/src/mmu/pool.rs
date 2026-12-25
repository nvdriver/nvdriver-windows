//! Which pages of a memory pool are compressed.

use core::sync::atomic::{AtomicU64, Ordering};

/// The pages of 64 KiB in 2 MiB, the biggest entry of a page table. Each has two bits, so one word holds them all.
const PAGES: usize = 32;
const WORDS: usize = 16;
/// The bit "known" of each page of a word. The bit "compressed" is the next one.
const KNOWN: u64 = 0x5555_5555_5555_5555;

/// The state of each 64 KiB page of a memory pool (usage bit 25). 621.47 keeps the same two bits in two bitmaps (1419b23b0).
///
/// Vulkan and OpenGL place images of any sort in the same 32 MiB pool (compressed and uncompressed) and communicate which
/// via `DriverProtection`: a protection with bit 4 decides about its pages, and bits 2 and 3 are 0 for an image that is not
/// compressed (`0x1000_0011`, and `0x1000_0015` for one that is). A mapping without bit 4 is an additional view of the pages
/// and decides only about those not yet decided. A page that is compressed stays so.
///
/// Both bits of a page live in one atomic word and update in one CAS step, so concurrent mappings converge identically to
/// serialized mappings.
#[derive(Debug, Default)]
pub struct PoolPages([AtomicU64; WORDS]);

impl PoolPages {
    /// 32 MiB, the largest pool that the driver hands to Vulkan/OpenGL. Pages beyond that are not compressed.
    pub const COUNT: usize = PAGES * WORDS;

    /// Records a mapping of `count` 64 KiB pages starting at `first` and returns whether `first` (and any 2 MiB page
    /// anchored at `first`, matching `1419b23b0`) may use a compressible PTE kind.
    pub fn map(&self, first: usize, count: usize, protection: u64) -> bool {
        let tag = (protection as u32) >> 28;
        let packed = match tag {
            _ if protection & 1 == 0 => None,
            0 => Some((protection >> 8) as u8 >= 8),
            1 => Some(protection & 0xc != 0),
            _ => None,
        };
        if let Some(packed) = packed {
            let decides = tag == 1 && protection & 0x10 != 0;
            let end = first.saturating_add(count).min(Self::COUNT);
            let mut page = first;
            while page < end {
                let (word, at) = (page / PAGES, page % PAGES);
                let part = (end - page).min(PAGES - at);
                let known = (KNOWN >> (64 - 2 * part)) << (2 * at);
                self.set(word, known, packed, decides);
                page += part;
            }
        }
        self.may_be_packed(first)
    }

    fn set(&self, word: usize, known: u64, packed: bool, decides: bool) {
        let Some(state) = self.0.get(word) else {
            return;
        };
        let mut old = state.load(Ordering::Acquire);
        loop {
            let change = match (packed, decides) {
                (false, _) => 0,
                (true, true) => known,
                (true, false) => known & !old,
            };
            let new = old | known | change << 1;
            match state.compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return,
                Err(now) => old = now,
            }
        }
    }

    /// An undecided page (e.g. protection 0) retains the allocation's compressible kind until explicitly marked plain.
    fn may_be_packed(&self, page: usize) -> bool {
        self.0
            .get(page / PAGES)
            .is_some_and(|state| state.load(Ordering::Acquire) >> (2 * (page % PAGES)) & 3 != 1)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    const PLAIN: u64 = 0x1000_0011;
    const PACKED: u64 = 0x1000_0015;
    const VIEW: u64 = 0x1000_0009;

    #[test]
    fn a_pool_has_images_of_both_sorts() {
        let pool = PoolPages::default();
        assert!(!pool.map(0, 512, PLAIN));
        assert!(pool.map(16, 32, PACKED));
        assert!((0..512).all(|page| pool.map(page, 1, VIEW) == (16..48).contains(&page)));
        assert!(pool.map(16, 1, PLAIN));
        assert!(!pool.map(48, 1, PLAIN));
    }

    #[test]
    fn the_first_mapping_always_decides() {
        let pool = PoolPages::default();
        assert!(pool.map(3, 1, 0) && pool.map(3, 1, 0x2000_0301));
        assert!(pool.map(3, 1, VIEW) && pool.map(4, 1, 0x0801));
        assert!(!pool.map(5, 1, 0x0601) && !pool.map(5, 1, VIEW));
        assert!(!pool.map(6, 1, 0x1000_0001) && !pool.map(6, 1, VIEW));
    }

    #[test]
    fn a_mapping_changes_only_its_own_pages() {
        for first in 0..70 {
            for count in 1..70 {
                let pool = PoolPages::default();
                assert!(!pool.map(0, 160, PLAIN));
                assert!(pool.map(first, count, PACKED));
                let own = first..first + count;
                assert!((0..160).all(|page| pool.map(page, 1, VIEW) == own.contains(&page)));
            }
        }
    }

    #[test]
    fn an_entry_of_two_mebibytes_asks_for_its_first_page() {
        let pool = PoolPages::default();
        assert!(!pool.map(33, 1, PLAIN) && pool.map(32, 1, PACKED));
        assert!(pool.map(32, 32, VIEW));
        assert!(!pool.map(33, 1, VIEW) && pool.map(34, 1, VIEW));
        assert!(!pool.map(64, 1, PLAIN) && pool.map(65, 1, PACKED));
        assert!(!pool.map(64, 32, VIEW));
    }

    #[test]
    fn two_mappings_at_once_leave_what_one_after_the_other_would() {
        for _ in 0..2000 {
            let pool = PoolPages::default();
            let start = std::sync::Barrier::new(2);
            let (view, plain) = std::thread::scope(|s| {
                let view = s.spawn(|| (start.wait(), pool.map(7, 1, VIEW)).1);
                let plain = s.spawn(|| (start.wait(), pool.map(7, 1, PLAIN)).1);
                (view.join().unwrap(), plain.join().unwrap())
            });
            assert_eq!(view, plain);
            assert_eq!(pool.map(7, 1, VIEW), view);
        }
    }

    #[test]
    fn a_page_of_two_mebibytes_has_one_answer() {
        let pool = PoolPages::default();
        assert!(pool.map(32, 32, PACKED));
        assert!((32..64).all(|page| pool.map(page, 1, VIEW)));
        assert!(!pool.map(PoolPages::COUNT, 32, PACKED) && !pool.map(usize::MAX, 2, PACKED));
        assert!(pool.map(PoolPages::COUNT - 1, 32, PACKED));
    }
}
