//! Dynamic local VRAM segment & KMD internal FB window placement from GSP-RM's FB region table.
//!
//! Eliminates two critical classes of bugs on 8–24 GiB and ReBAR-enabled GPUs:
//! 1. **ReBAR WPR2 overrun (`a169c4c`, `#132`):** sizing VidMm's local segment from raw BAR1 ran
//!    past GSP-RM's WPR2/FRTS/reserved heaps at top of VRAM. Walking GSP-RM's contiguous unreserved
//!    regions stops strictly below the first reserved region.
//! 2. **Hardcoded 30 GiB KMD FB windows (`0x7_8000_0000`):** placing GR global circular buffers,
//!    ZCull, MAIN, and BAR1 page tables at 30 GiB failed on 8–24 GiB cards (forcing GR globals into
//!    sysmem -> 5 FPS geometry). [`KmdFbWindows::compute`] carves those windows dynamically from the
//!    top of the usable unreserved VRAM range and publishes the remaining lower range to VidMm.

use crate::gpu::gsp_rpc::FbRegion;

/// Previous fixed cap (30 GiB) when GSP-RM reported no usable regions.
pub const LEGACY_VRAM_SEGMENT_CAP: u64 = 30 << 30;
/// Large-page alignment (2 MiB) for the WDDM local VRAM segment.
pub const VRAM_SEGMENT_ALIGN: u64 = 2 << 20;
/// Channel GR context stride alignment (4 MiB) for `MAIN` FB window base.
pub const KMD_WINDOW_ALIGN: u64 = 4 << 20;
/// Minimum usable VRAM accepted from a GSP-RM region table.
const MIN_VRAM_SEGMENT: u64 = 256 << 20;

/// Legacy GB202 (32 GiB RTX 5090) KMD FB window defaults above 30 GiB.
pub const LEGACY_GR_FB_BASE: u64 = 0x0000_0007_8000_0000;
pub const LEGACY_GR_FB_SIZE: u64 = 0x0400_0000; // 64 MiB
pub const LEGACY_ZCULL_FB_SIZE: u64 = 0x0800_0000; // 128 MiB
pub const LEGACY_MAIN_FB_SIZE: u64 = 0x1000_0000; // 256 MiB (64 x 4 MiB slots)
pub const LEGACY_BAR1_FB_SIZE: u64 = 0x0080_0000; // 8 MiB

/// Contiguous unreserved frame-buffer range starting at address `0` described by `regions`
/// (in any order), rounded down to 2 MiB and bounded by `bar1_size` when `clamp_bar1` is true.
/// Falls back to `bar1_size.min(LEGACY_VRAM_SEGMENT_CAP)` when no usable regions are present.
pub fn contiguous_unreserved_end(regions: &[FbRegion]) -> u64 {
    let mut end = 0u64;
    'next: loop {
        for r in regions {
            if r.base == end && r.reserved == 0 && !r.protected && r.limit >= r.base {
                match r.limit.checked_add(1) {
                    Some(e) => {
                        end = e;
                        continue 'next;
                    }
                    None => break 'next,
                }
            }
        }
        break;
    }
    end & !(VRAM_SEGMENT_ALIGN - 1)
}

/// Maximum CPU-visible local VRAM range strictly below GSP-RM's reserved regions and within `bar1_size`.
pub fn vram_segment_size(bar1_size: u64, regions: &[FbRegion]) -> u64 {
    let legacy = bar1_size.min(LEGACY_VRAM_SEGMENT_CAP);
    let size = contiguous_unreserved_end(regions);
    if size < MIN_VRAM_SEGMENT {
        return legacy;
    }
    size.min(bar1_size)
}

/// Non-overlapping local VRAM layout partitioning `[0, usable_end)` into:
/// - `[0, wddm_local_bytes)`: VidMm Segment 2 (`LOCAL`), strictly below KMD & GSP-RM reserves
/// - `[gr_fb_base, gr_fb_end)`: GR global circular buffers (64 MiB -> VRAM, never sysmem)
/// - `[zcull_fb_base, zcull_fb_end)`: per-channel ZCull context images
/// - `[main_fb_base, main_fb_end)`: per-channel GR `MAIN` context images (4 MiB aligned)
/// - `[bar1_fb_base, bar1_fb_end)`: BAR1 page directory/table backing store
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KmdFbWindows {
    pub wddm_local_bytes: u64,
    pub gr_fb_base: u64,
    pub gr_fb_end: u64,
    pub zcull_fb_base: u64,
    pub zcull_fb_end: u64,
    pub main_fb_base: u64,
    pub main_fb_end: u64,
    pub bar1_fb_base: u64,
    pub bar1_fb_end: u64,
}

impl KmdFbWindows {
    /// Zeroed sentinel indicating GSP-RM has not populated dynamic windows yet.
    pub const EMPTY: Self = Self {
        wddm_local_bytes: 0,
        gr_fb_base: 0,
        gr_fb_end: 0,
        zcull_fb_base: 0,
        zcull_fb_end: 0,
        main_fb_base: 0,
        main_fb_end: 0,
        bar1_fb_base: 0,
        bar1_fb_end: 0,
    };

    /// Exact legacy GB202 32 GiB layout (`0x7_8000_0000..0x7_9c80_0000`).
    pub const LEGACY_GB202: Self = Self {
        wddm_local_bytes: LEGACY_VRAM_SEGMENT_CAP,
        gr_fb_base: LEGACY_GR_FB_BASE,
        gr_fb_end: LEGACY_GR_FB_BASE + LEGACY_GR_FB_SIZE,
        zcull_fb_base: LEGACY_GR_FB_BASE + LEGACY_GR_FB_SIZE,
        zcull_fb_end: LEGACY_GR_FB_BASE + LEGACY_GR_FB_SIZE + LEGACY_ZCULL_FB_SIZE,
        main_fb_base: LEGACY_GR_FB_BASE + LEGACY_GR_FB_SIZE + LEGACY_ZCULL_FB_SIZE,
        main_fb_end: LEGACY_GR_FB_BASE
            + LEGACY_GR_FB_SIZE
            + LEGACY_ZCULL_FB_SIZE
            + LEGACY_MAIN_FB_SIZE,
        bar1_fb_base: LEGACY_GR_FB_BASE
            + LEGACY_GR_FB_SIZE
            + LEGACY_ZCULL_FB_SIZE
            + LEGACY_MAIN_FB_SIZE,
        bar1_fb_end: LEGACY_GR_FB_BASE
            + LEGACY_GR_FB_SIZE
            + LEGACY_ZCULL_FB_SIZE
            + LEGACY_MAIN_FB_SIZE
            + LEGACY_BAR1_FB_SIZE,
    };

    /// Computes non-overlapping KMD VRAM windows below `usable_fb_end` (the contiguous unreserved
    /// GSP-RM FB ceiling) and bounded by `bar1_size` for the CPU-visible WDDM segment.
    ///
    /// Returns [`Self::LEGACY_GB202`] when `usable_fb_end < MIN_VRAM_SEGMENT` (no GSP regions yet).
    pub const fn compute(usable_fb_end: u64, bar1_size: u64) -> Self {
        let usable = usable_fb_end & !(KMD_WINDOW_ALIGN - 1);
        if usable < (1 << 30) {
            return Self::LEGACY_GB202;
        }
        // On >= 16 GiB cards reserve the full 456 MiB KMD window (64 + 128 + 256 + 8 MiB);
        // on 8..16 GiB cards (e.g. RTX 3070 Ti 8 GiB, RTX 3080 Ti 12 GiB) use a compact 264 MiB
        // window (64 + 64 + 128 + 8 MiB) so GR globals still live in VRAM without wasting VRAM.
        let (gr_sz, zcull_sz, main_sz, bar1_sz) = if usable >= (16 << 30) {
            (
                LEGACY_GR_FB_SIZE,
                LEGACY_ZCULL_FB_SIZE,
                LEGACY_MAIN_FB_SIZE,
                LEGACY_BAR1_FB_SIZE,
            )
        } else {
            (
                64 << 20,  // GR globals: 64 MiB (fixes 5 FPS sysmem geometry)
                64 << 20,  // ZCull images: 64 MiB
                128 << 20, // MAIN contexts: 128 MiB (32 x 4 MiB slots)
                8 << 20,   // BAR1 page tables: 8 MiB
            )
        };
        let total_kmd = gr_sz + zcull_sz + main_sz + bar1_sz;
        let gr_base = (usable - total_kmd) & !(KMD_WINDOW_ALIGN - 1);
        let gr_end = gr_base + gr_sz;
        let zcull_base = gr_end;
        let zcull_end = zcull_base + zcull_sz;
        let main_base = zcull_end;
        let main_end = main_base + main_sz;
        let bar1_base = main_end;
        let bar1_end = bar1_base + bar1_sz;
        let wddm_local = if bar1_size >= MIN_VRAM_SEGMENT && bar1_size < gr_base {
            bar1_size & !(VRAM_SEGMENT_ALIGN - 1)
        } else {
            gr_base & !(VRAM_SEGMENT_ALIGN - 1)
        };
        Self {
            wddm_local_bytes: wddm_local,
            gr_fb_base: gr_base,
            gr_fb_end: gr_end,
            zcull_fb_base: zcull_base,
            zcull_fb_end: zcull_end,
            main_fb_base: main_base,
            main_fb_end: main_end,
            bar1_fb_base: bar1_base,
            bar1_fb_end: bar1_end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    const fn region(base: u64, limit: u64, reserved: u64) -> FbRegion {
        FbRegion {
            base,
            limit,
            reserved,
            protected: false,
        }
    }

    const RTX_5090: [FbRegion; 4] = [
        region(0, 0x7_ecd4_ffff, 0),
        region(0x7_ecd5_0000, 0x7_efd6_ffff, 0x302_0000),
        region(0x7_efd7_0000, 0x7_efdc_ffff, 0x6_0000),
        region(0x7_efdd_0000, 0x7_f5ef_ffff, 0x613_0000),
    ];

    #[test]
    fn rtx_5090_gets_first_unreserved_region_and_dynamic_windows() {
        let end = vram_segment_size(32 * GIB, &RTX_5090);
        assert_eq!(end, 0x7_ecc0_0000);
        assert_eq!(end >> 20, 32_460);
        let w = KmdFbWindows::compute(end, 32 * GIB);
        assert!(w.wddm_local_bytes > 30 * GIB);
        assert_eq!(w.wddm_local_bytes, w.gr_fb_base);
        assert_eq!(w.main_fb_base & (KMD_WINDOW_ALIGN - 1), 0);
        assert!(w.bar1_fb_end <= end);
    }

    #[test]
    fn ga104_8gb_rebar_and_ga102_12gb_stay_below_wpr2() {
        // 8 GiB RTX 3070 Ti with ReBAR (BAR1 == 8 GiB, GSP reserves top ~384 MiB)
        let ga104_regions = [
            region(0, 0x1_e7ff_ffff, 0),
            region(0x1_e800_0000, 0x1_ffff_ffff, 0x1800_0000),
        ];
        let end = vram_segment_size(8 * GIB, &ga104_regions);
        assert_eq!(end, 0x1_e800_0000);
        let w = KmdFbWindows::compute(end, 8 * GIB);
        assert!(w.bar1_fb_end <= 0x1_e800_0000);
        assert_eq!(w.gr_fb_end - w.gr_fb_base, 64 * MIB);
        assert_eq!(w.wddm_local_bytes, w.gr_fb_base);
        assert!(w.wddm_local_bytes >= 7 * GIB);

        // 12 GiB RTX 3080 Ti with 256 MiB non-ReBAR BAR1
        let ga102_regions = [
            region(0, 0x2_e7ff_ffff, 0),
            region(0x2_e800_0000, 0x2_ffff_ffff, 0x1800_0000),
        ];
        let full_end = contiguous_unreserved_end(&ga102_regions);
        let w12 = KmdFbWindows::compute(full_end, 256 * MIB);
        assert_eq!(w12.wddm_local_bytes, 256 * MIB);
        assert!(w12.bar1_fb_end <= full_end);
        assert!(w12.gr_fb_base >= 11 * GIB);
    }

    #[test]
    fn region_order_gaps_and_fallback_behave_deterministically() {
        let mut rev = RTX_5090;
        rev.reverse();
        assert_eq!(vram_segment_size(32 * GIB, &rev), 0x7_ecc0_0000);
        let gap = [
            region(0, 0x3fff_ffff, 0),
            region(0x4020_0000, 0x7fff_ffff, 0),
        ];
        assert_eq!(vram_segment_size(32 * GIB, &gap), GIB);
        assert_eq!(vram_segment_size(32 * GIB, &[]), LEGACY_VRAM_SEGMENT_CAP);
        assert_eq!(vram_segment_size(8 * GIB, &[]), 8 * GIB);
        assert_eq!(
            KmdFbWindows::compute(0, 32 * GIB),
            KmdFbWindows::LEGACY_GB202
        );
    }
}
