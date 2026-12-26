//! UVM Thrashing Detection (`uvm_perf_thrashing.c`) & Tree Prefetch (`uvm_perf_prefetch.c`).
//!
//! Matches stock `580.178.04` unified-memory performance heuristics:
//! - Detects rapid CPU<->GPU or GPU<->GPU page ping-pong within `lapse_ns` and escalates
//!   to `MapRemote` / `Pin` / `Throttle` to prevent livelock under oversubscription.
//! - Computes density-based prefetch expansion (`>= 51%` resident sub-region threshold)
//!   across 64 KiB pages within a 2 MiB VA block.

/// Thrashing mitigation decision (`uvm_perf_thrashing_hint_type_t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrashingAction {
    None,
    Pin,
    Throttle,
    MapRemote,
}

/// Per-page thrashing detector matching `uvm_perf_thrashing.c` defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThrashingDetector {
    pub lapse_ns: u64,
    pub threshold: u16,
    pub pin_threshold: u16,
    pub last_timestamp_ns: u64,
    pub last_processor: u8,
    pub count: u16,
}

impl Default for ThrashingDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl ThrashingDetector {
    pub const fn new() -> Self {
        Self {
            lapse_ns: 500_000, // 500 us stock default
            threshold: 3,
            pin_threshold: 10,
            last_timestamp_ns: 0,
            last_processor: u8::MAX,
            count: 0,
        }
    }

    /// Records a fault/migration from `processor` at `now_ns` and returns the mitigation action.
    pub fn record_fault(
        &mut self,
        processor: u8,
        now_ns: u64,
        remote_map_supported: bool,
    ) -> ThrashingAction {
        if self.last_processor != u8::MAX {
            if let Some(elapsed_ns) = now_ns.checked_sub(self.last_timestamp_ns) {
                if self.last_processor != processor && elapsed_ns <= self.lapse_ns {
                    self.count = self.count.saturating_add(1);
                } else if elapsed_ns > self.lapse_ns {
                    self.count = 0;
                }
            }
        }
        // Never rewind the high-water timestamp on out-of-order SMP fault delivery.
        if self.last_processor == u8::MAX || now_ns >= self.last_timestamp_ns {
            self.last_timestamp_ns = now_ns;
            self.last_processor = processor;
        }

        if self.count >= self.pin_threshold {
            if remote_map_supported {
                ThrashingAction::MapRemote
            } else {
                ThrashingAction::Pin
            }
        } else if self.count >= self.threshold {
            ThrashingAction::Throttle
        } else {
            ThrashingAction::None
        }
    }
}

/// Computes `uvm_perf_prefetch.c` tree-based prefetch range over a 32-page (2 MiB / 64 KiB)
/// resident bitmap using the stock `51%` (`> 50%`) density threshold.
///
/// Given `resident_mask` (bit `i` = 1 if 64 KiB page `i` is already resident on target GPU)
/// and `fault_page` (`0..32`), returns the widest power-of-two aligned `[start_page, end_page)`
/// containing `fault_page` whose density exceeds the stock 51% threshold (`uvm_perf_prefetch.c:118`).
pub fn compute_prefetch_region(resident_mask: u32, fault_page: u8) -> (u8, u8) {
    let page = fault_page.min(31);
    let mask_with_fault = resident_mask | (1u32 << page);
    let mut best = (page, page + 1);

    let mut width = 2u8;
    while width <= 32 {
        let start = page & !(width - 1);
        let region_mask: u32 = if width == 32 {
            u32::MAX
        } else {
            ((1u32 << width) - 1) << start
        };
        let pop = (mask_with_fault & region_mask).count_ones();
        // Stock uvm_perf_prefetch.c:118: counter * 100 > subregion_pages * g_uvm_perf_prefetch_threshold (51).
        if pop * 100 > (width as u32) * 51 {
            best = (start, start + width);
        }
        width = width.saturating_mul(2);
    }
    best
}

/// `UVM_PREFETCH_THRESHOLD_DEFAULT` (`uvm_perf_prefetch.c:41`): default 51% density threshold.
pub const PREFETCH_THRESHOLD_DEFAULT: u32 = 51;

/// Number of 4 KiB pages per 2 MiB UVM VA block (`PAGES_PER_UVM_VA_BLOCK = 512`).
pub const PREFETCH_PAGES_PER_BLOCK: usize = 512;

/// 512-page bitmap for a 2 MiB UVM VA block (`uvm_page_mask_t`, 64 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrefetchPageMask {
    pub words: [u64; PREFETCH_PAGES_PER_BLOCK / 64],
}

impl PrefetchPageMask {
    pub const fn empty() -> Self {
        Self {
            words: [0; PREFETCH_PAGES_PER_BLOCK / 64],
        }
    }

    pub const fn test(&self, page: usize) -> bool {
        page < PREFETCH_PAGES_PER_BLOCK && ((self.words[page / 64] >> (page % 64)) & 1) != 0
    }

    pub fn set(&mut self, page: usize) {
        if page < PREFETCH_PAGES_PER_BLOCK {
            self.words[page / 64] |= 1u64 << (page % 64);
        }
    }

    pub fn region_fill(&mut self, region: PrefetchRegion) {
        let mut page = usize::from(region.first);
        let outer = usize::from(region.outer).min(PREFETCH_PAGES_PER_BLOCK);
        while page < outer {
            self.set(page);
            page += 1;
        }
    }

    pub fn weight(&self) -> u32 {
        let mut n = 0u32;
        for w in self.words {
            n += w.count_ones();
        }
        n
    }

    pub fn region_weight(&self, region: PrefetchRegion) -> u32 {
        let mut n = 0u32;
        let mut page = usize::from(region.first);
        let outer = usize::from(region.outer).min(PREFETCH_PAGES_PER_BLOCK);
        while page < outer {
            if self.test(page) {
                n += 1;
            }
            page += 1;
        }
        n
    }

    pub fn or(&self, other: &Self) -> Self {
        let mut out = *self;
        for (dst, src) in out.words.iter_mut().zip(other.words.iter()) {
            *dst |= *src;
        }
        out
    }

    pub fn and_not(&self, other: &Self) -> Self {
        let mut out = *self;
        for (dst, src) in out.words.iter_mut().zip(other.words.iter()) {
            *dst &= !*src;
        }
        out
    }

    pub fn shift_right(&self, shift: usize) -> Self {
        let mut out = Self::empty();
        let limit = PREFETCH_PAGES_PER_BLOCK.saturating_sub(shift);
        let mut page = 0;
        while page < limit {
            if self.test(page + shift) {
                out.set(page);
            }
            page += 1;
        }
        out
    }
}

/// Half-open `[first, outer)` page index range within a 512-page UVM VA block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefetchRegion {
    pub first: u16,
    pub outer: u16,
}

impl PrefetchRegion {
    pub const fn new(first: u16, outer: u16) -> Self {
        Self { first, outer }
    }

    pub const fn num_pages(self) -> usize {
        self.outer.saturating_sub(self.first) as usize
    }

    pub const fn contains_region(self, other: Self) -> bool {
        self.first <= other.first && other.outer <= self.outer
    }
}

struct BitmapTree {
    pages: PrefetchPageMask,
    offset: u16,
    leaf_count: u16,
    level_count: u8,
}

fn tree_levels(leaf_count: u16) -> u8 {
    let pow2 = u32::from(leaf_count.max(1)).next_power_of_two();
    (31 - pow2.leading_zeros()) as u8 + 1
}

/// `compute_prefetch_region` (`uvm_perf_prefetch.c:102-146`) over a 512-page bitmap tree.
fn compute_tree_prefetch_region(
    page_index: u16,
    tree: &BitmapTree,
    max_region: PrefetchRegion,
    threshold: u32,
) -> (u16, u16) {
    let mut region = (0u16, 0u16);
    let node = page_index
        .wrapping_sub(max_region.first)
        .wrapping_add(tree.offset);
    for level in (0..tree.level_count).rev() {
        let max_leaves = 1u16 << (tree.level_count - 1 - level);
        let start = node & !(max_leaves - 1);
        let end = start.saturating_add(max_leaves).min(tree.leaf_count);
        let leaves = end.saturating_sub(start);
        if leaves == 0 {
            continue;
        }
        let counter = tree
            .pages
            .region_weight(PrefetchRegion::new(start, start + leaves));
        if u64::from(counter) * 100 > u64::from(leaves) * u64::from(threshold) {
            region = (start, start + leaves);
        }
    }
    if region.1 != 0 {
        region.0 = region.0.wrapping_add(max_region.first);
        if region.0 < tree.offset {
            region.0 = tree.offset;
        } else {
            region.0 -= tree.offset;
            if region.0 < max_region.first {
                region.0 = max_region.first;
            }
        }
        region.1 = region.1.wrapping_add(max_region.first);
        if region.1 < tree.offset {
            region.1 = tree.offset;
        } else {
            region.1 -= tree.offset;
            if region.1 > max_region.outer {
                region.1 = max_region.outer;
            }
        }
    }
    region
}

/// `uvm_perf_prefetch_compute_ats` (`uvm_perf_prefetch.c:466-486`): computes the prefetch page
/// mask for `faulted` pages within `faulted_region`, clamped to `max_region`, optionally combining
/// pages already `resident` at the destination.
pub fn prefetch_compute_ats(
    threshold: u32,
    faulted: &PrefetchPageMask,
    faulted_region: PrefetchRegion,
    max_region: PrefetchRegion,
    resident: Option<&PrefetchPageMask>,
) -> PrefetchPageMask {
    if max_region.num_pages() == 0
        || usize::from(max_region.outer) > PREFETCH_PAGES_PER_BLOCK
        || !max_region.contains_region(faulted_region)
    {
        return PrefetchPageMask::empty();
    }
    let pages = match resident {
        Some(r) => r.or(faulted),
        None => *faulted,
    };
    let leaf_count = max_region.num_pages() as u16;
    let tree = BitmapTree {
        pages: pages.shift_right(usize::from(max_region.first)),
        offset: 0,
        leaf_count,
        level_count: tree_levels(leaf_count),
    };
    let mut out = PrefetchPageMask::empty();
    for page in usize::from(faulted_region.first)..usize::from(faulted_region.outer) {
        if !faulted.test(page) {
            continue;
        }
        let (first, outer) =
            compute_tree_prefetch_region(page as u16, &tree, max_region, threshold);
        if first < outer {
            out.region_fill(PrefetchRegion::new(first, outer));
        }
        if outer == max_region.outer {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("prefetch_vectors.rs");

    #[test]
    fn thrashing_detector_escalates_and_prefetch_expands_above_51_pct() {
        let mut det = ThrashingDetector::new();
        assert_eq!(det.record_fault(0, 1000, true), ThrashingAction::None);
        assert_eq!(det.record_fault(1, 2000, true), ThrashingAction::None);
        assert_eq!(det.record_fault(0, 3000, true), ThrashingAction::None);
        assert_eq!(det.record_fault(1, 4000, true), ThrashingAction::Throttle);

        for i in 0..8u64 {
            let proc_id = (i % 2) as u8;
            let _ = det.record_fault(proc_id, 5000 + i * 1000, true);
        }
        assert_eq!(
            det.record_fault(1, 20_000, true),
            ThrashingAction::MapRemote
        );

        // 3 of 4 pages resident in [0..4) -> 75% > 51% -> prefetch [0..4)
        let (s, e) = compute_prefetch_region(0b0000_1101, 1);
        assert_eq!((s, e), (0, 4));
        // Only 1 of 4 pages resident -> stay at single page [1..2)
        let (s2, e2) = compute_prefetch_region(0, 1);
        assert_eq!((s2, e2), (1, 2));
    }

    #[test]
    fn thrashing_detector_ignores_out_of_order_timestamps_without_rewinding() {
        let mut det = ThrashingDetector::new();
        assert_eq!(det.record_fault(0, 10_000, false), ThrashingAction::None);
        assert_eq!(det.record_fault(1, 20_000, false), ThrashingAction::None);
        assert_eq!(det.count, 1);
        // Stale SMP delivery with older timestamp must not count as thrashing or rewind last_timestamp_ns.
        assert_eq!(det.record_fault(0, 5_000, false), ThrashingAction::None);
        assert_eq!(det.count, 1);
        assert_eq!(det.last_timestamp_ns, 20_000);
        assert_eq!(det.last_processor, 1);
        // Fault beyond lapse_ns from 20_000 resets count.
        assert_eq!(
            det.record_fault(0, 20_000 + det.lapse_ns + 1, false),
            ThrashingAction::None
        );
        assert_eq!(det.count, 0);
    }

    #[test]
    fn prefetch_compute_ats_matches_all_240_stock_vectors() {
        let mut prefetched = 0usize;
        for (i, c) in PREFETCH_CASES.iter().enumerate() {
            let faulted = PrefetchPageMask { words: c.faulted };
            let resident = c.resident.map(|words| PrefetchPageMask { words });
            let out = prefetch_compute_ats(
                c.threshold,
                &faulted,
                PrefetchRegion::new(c.faulted_region.0, c.faulted_region.1),
                PrefetchRegion::new(c.max_region.0, c.max_region.1),
                resident.as_ref(),
            );
            assert_eq!(out.words, c.prefetch, "case {i}");
            prefetched += usize::from(out.and_not(&faulted).weight() != 0);
        }
        assert!(prefetched > PREFETCH_CASES.len() / 4, "{prefetched}");
        assert_eq!(PREFETCH_THRESHOLD_DEFAULT, 51);
    }
}
