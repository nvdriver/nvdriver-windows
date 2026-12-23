//! Size of the local VRAM segment reported to Windows (VidMm), taken from the frame-buffer regions
//! GSP-RM reports at GSP_INIT instead of a fixed cap.
//!
//! GSP-RM keeps the top of the frame buffer for itself: its own reserved region (BAR1/BAR2 page
//! tables and other RM data), the heaps, WPR2 and the firmware. It reports every region with the
//! number of bytes reserved in it. The segment covers the regions from address 0 upwards that have
//! nothing reserved, and stops at the first region that does.

/// One frame-buffer region as GSP-RM reports it at GSP_INIT (tags `0x1011` base, `0x1012`
/// limit (inclusive), `0x1013` reserved bytes; see `R620StaticConfig::fb_regions`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbRegion {
    pub base: u64,
    pub limit: u64,
    pub reserved: u64,
}

/// Regions GSP-RM reports at most (`NV2080_CTRL_FB_GET_FB_REGION_INFO` allows 16).
pub const MAX_FB_REGIONS: usize = 16;

/// Previous fixed size of the VRAM segment (30 GiB), still used when GSP-RM reported no usable
/// regions (GSP-RM not running, older firmware, or values that make no sense).
pub const LEGACY_VRAM_SEGMENT_CAP: u64 = 30 << 30;
/// The segment size is rounded down to this (2 MiB, the large-page size).
pub const VRAM_SEGMENT_ALIGN: u64 = 2 << 20;
/// Smallest segment size accepted from the regions; anything smaller means bad data.
const MIN_VRAM_SEGMENT: u64 = 256 << 20;

/// Size of the local VRAM segment: the contiguous unreserved range from address 0 described by
/// `regions` (in any order), rounded down to 2 MiB and limited to `bar1_size` (the segment is CPU
/// visible through BAR1). Without usable regions: BAR1 capped at 30 GiB.
pub fn vram_segment_size(bar1_size: u64, regions: &[FbRegion]) -> u64 {
    let legacy = bar1_size.min(LEGACY_VRAM_SEGMENT_CAP);
    let mut end = 0u64;
    // Follow unreserved regions that start exactly where the previous one ended.
    'next: loop {
        for r in regions {
            if r.base == end && r.reserved == 0 && r.limit >= r.base {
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
    let size = end & !(VRAM_SEGMENT_ALIGN - 1);
    if size < MIN_VRAM_SEGMENT {
        return legacy;
    }
    size.min(bar1_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    const fn region(base: u64, limit: u64, reserved: u64) -> FbRegion {
        FbRegion {
            base,
            limit,
            reserved,
        }
    }

    /// The four regions GSP-RM 620.67.01 reported on the RTX 5090 test machine (fb_length
    /// 0x7f5f00000): free VRAM, then RM's reserved region (holds the BAR1 page table at
    /// 0x7efb62000), a region with the BAR2 page table (0x7efd72000), and the non-WPR heap, WPR2
    /// and firmware up to the end.
    const RTX_5090: [FbRegion; 4] = [
        region(0, 0x7_ecd4_ffff, 0),
        region(0x7_ecd5_0000, 0x7_efd6_ffff, 0x302_0000),
        region(0x7_efd7_0000, 0x7_efdc_ffff, 0x6_0000),
        region(0x7_efdd_0000, 0x7_f5ef_ffff, 0x613_0000),
    ];

    #[test]
    fn rtx_5090_gets_the_first_region() {
        let size = vram_segment_size(32 * GIB, &RTX_5090);
        // 0x7ecd50000 rounded down to 2 MiB: 32,460 MiB.
        assert_eq!(size, 0x7_ecc0_0000);
        assert_eq!(size >> 20, 32_460);
        assert!(size > LEGACY_VRAM_SEGMENT_CAP);
        // Below the BAR1 page table (and so also below the BAR2 one above it).
        assert!(size <= 0x7_efb6_2000);
    }

    #[test]
    fn region_order_does_not_matter() {
        let mut r = RTX_5090;
        r.reverse();
        assert_eq!(vram_segment_size(32 * GIB, &r), 0x7_ecc0_0000);
    }

    #[test]
    fn adjacent_unreserved_regions_are_joined() {
        let r = [
            region(0, 0x3fff_ffff, 0),
            region(0x4000_0000, 0x7fff_ffff, 0),
            region(0x8000_0000, 0x8fff_ffff, 0x1000_0000),
        ];
        assert_eq!(vram_segment_size(32 * GIB, &r), 2 * GIB);
    }

    #[test]
    fn stops_at_a_partly_reserved_region_or_a_gap() {
        let partly = [
            region(0, 0x3fff_ffff, 0),
            region(0x4000_0000, 0x7fff_ffff, 0x1000),
        ];
        assert_eq!(vram_segment_size(32 * GIB, &partly), GIB);
        let gap = [
            region(0, 0x3fff_ffff, 0),
            region(0x4020_0000, 0x7fff_ffff, 0),
        ];
        assert_eq!(vram_segment_size(32 * GIB, &gap), GIB);
    }

    #[test]
    fn never_larger_than_bar1() {
        assert_eq!(vram_segment_size(16 * GIB, &RTX_5090), 16 * GIB);
    }

    #[test]
    fn falls_back_to_the_legacy_cap_without_usable_regions() {
        assert_eq!(vram_segment_size(32 * GIB, &[]), LEGACY_VRAM_SEGMENT_CAP);
        // First region reserved, or not starting at 0.
        assert_eq!(
            vram_segment_size(32 * GIB, &[region(0, 0x7_ecd4_ffff, 0x1000)]),
            LEGACY_VRAM_SEGMENT_CAP
        );
        assert_eq!(
            vram_segment_size(32 * GIB, &[region(0x10_0000, 0x7_ecd4_ffff, 0)]),
            LEGACY_VRAM_SEGMENT_CAP
        );
        // Implausibly small.
        assert_eq!(
            vram_segment_size(32 * GIB, &[region(0, 0xf_ffff, 0)]),
            LEGACY_VRAM_SEGMENT_CAP
        );
        // Small BAR1 still limits the fallback.
        assert_eq!(vram_segment_size(8 * GIB, &[]), 8 * GIB);
    }
}
