//! CPU host aperture runs. 621.47 `nvlddmkm.sys` 1419a41e0
//! (`DxgkDdiMapCpuHostAperture`) and 1419a9ac0 (`DxgkDdiUnmapCpuHostAperture`).
//!
//! VidMm hands the driver two parallel arrays: aperture page numbers and
//! segment page numbers, both in units of the segment page size (64 KiB on
//! the local segment, which is published with `Use64KBPages`). Stock walks
//! them once and issues one page-table fill per run.

/// One fill issued by the map path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapRun {
    /// First aperture page of the run.
    pub aperture_page: u32,
    /// First segment page of the run.
    pub segment_page: u64,
    /// Pages in the run.
    pub pages: u32,
}

/// One fill issued by the unmap path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnmapRun {
    pub aperture_page: u32,
    pub pages: u32,
}

/// 1419a463e..1419a48d4. A run continues only while the aperture page and
/// the segment page both advance by one (1419a4653..1419a4675). The arrays
/// are walked over the shorter length; the DDI supplies equal lengths.
pub fn map_runs<'a>(aperture: &'a [u32], segment: &'a [u64]) -> impl Iterator<Item = MapRun> + 'a {
    let len = aperture.len().min(segment.len());
    let mut i = 0usize;
    core::iter::from_fn(move || {
        if i >= len {
            return None;
        }
        let first = i;
        i += 1;
        while i < len
            && u64::from(aperture[i]) == u64::from(aperture[i - 1]) + 1
            && segment[i - 1].checked_add(1) == Some(segment[i])
        {
            i += 1;
        }
        Some(MapRun {
            aperture_page: aperture[first],
            segment_page: segment[first],
            pages: (i - first) as u32,
        })
    })
}

/// 1419a9d68..1419a9ec4. Only the aperture pages decide a run.
pub fn unmap_runs(aperture: &[u32]) -> impl Iterator<Item = UnmapRun> + '_ {
    let mut i = 0usize;
    core::iter::from_fn(move || {
        if i >= aperture.len() {
            return None;
        }
        let first = i;
        i += 1;
        while i < aperture.len() && u64::from(aperture[i]) == u64::from(aperture[i - 1]) + 1 {
            i += 1;
        }
        Some(UnmapRun {
            aperture_page: aperture[first],
            pages: (i - first) as u32,
        })
    })
}

/// Bytes of BAR1 that stock keeps out of the host aperture, 141946423..
/// 4194647a: 32 MiB, or 48 MiB when the adapter count comparison at
/// 14194616b..4194617c holds (`many_adapters`). Capability bit 24h raises
/// it to a quarter of BAR1, rounded up to 1 MiB, when BAR1 is larger than
/// 512 MiB (`quarter`).
pub const fn reserve_bytes(bar1_bytes: u64, many_adapters: bool, quarter: bool) -> u64 {
    let base = (2 + many_adapters as u64) << 24;
    if quarter && bar1_bytes > 0x2000_0000 {
        let q = (bar1_bytes / 100 * 25 + (bar1_bytes % 100 * 25) / 100 + 0xf_ffff) & !0xf_ffff;
        if q > base {
            return q;
        }
    }
    base
}

/// Host aperture length for a BAR1 of `bar1_bytes`, 1419464b6 and
/// 1419c3710..1419c372b (never below 2 MiB once the mode is enabled).
/// `None` when BAR1 cannot hold the reserve.
pub const fn aperture_bytes(bar1_bytes: u64, many_adapters: bool, quarter: bool) -> Option<u64> {
    let reserve = reserve_bytes(bar1_bytes, many_adapters, quarter);
    if bar1_bytes <= reserve {
        return None;
    }
    let bytes = bar1_bytes - reserve;
    Some(if bytes < 0x20_0000 { 0x20_0000 } else { bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;
    use std::vec::Vec;

    #[test]
    fn map_run_needs_both_arrays_contiguous() {
        let aperture = [4u32, 5, 6, 7, 9, 10];
        let segment = [100u64, 101, 200, 201, 202, 203];
        let runs: Vec<_> = map_runs(&aperture, &segment).collect();
        assert_eq!(
            runs,
            [
                MapRun {
                    aperture_page: 4,
                    segment_page: 100,
                    pages: 2
                },
                MapRun {
                    aperture_page: 6,
                    segment_page: 200,
                    pages: 2
                },
                MapRun {
                    aperture_page: 9,
                    segment_page: 202,
                    pages: 2
                },
            ]
        );
    }

    #[test]
    fn map_run_does_not_continue_across_the_end_of_the_segment_page_range() {
        let runs: Vec<_> = map_runs(&[1, 2], &[u64::MAX, 0]).collect();
        assert_eq!(
            runs,
            [
                MapRun {
                    aperture_page: 1,
                    segment_page: u64::MAX,
                    pages: 1
                },
                MapRun {
                    aperture_page: 2,
                    segment_page: 0,
                    pages: 1
                },
            ]
        );
    }

    #[test]
    fn unmap_run_follows_aperture_pages_only() {
        let runs: Vec<_> = unmap_runs(&[1, 2, 3, 7, 8, 0xffff_ffff]).collect();
        assert_eq!(
            runs,
            [
                UnmapRun {
                    aperture_page: 1,
                    pages: 3
                },
                UnmapRun {
                    aperture_page: 7,
                    pages: 2
                },
                UnmapRun {
                    aperture_page: 0xffff_ffff,
                    pages: 1
                },
            ]
        );
        assert_eq!(map_runs(&[], &[]).count(), 0);
        assert_eq!(unmap_runs(&[]).count(), 0);
    }

    #[test]
    fn reserve_follows_the_stock_arithmetic() {
        // 256 MiB BAR1: 32 MiB reserve whatever the capability says.
        assert_eq!(reserve_bytes(256 << 20, false, true), 32 << 20);
        assert_eq!(aperture_bytes(256 << 20, false, false), Some(224 << 20));
        // 32 GiB BAR1 with the capability: a quarter.
        assert_eq!(reserve_bytes(32 << 30, false, true), 8 << 30);
        assert_eq!(
            aperture_bytes(32 << 30, false, false),
            Some((32 << 30) - (32 << 20))
        );
        assert_eq!(reserve_bytes(1 << 30, true, false), 48 << 20);
        assert_eq!(aperture_bytes(16 << 20, false, false), None);
    }
}
