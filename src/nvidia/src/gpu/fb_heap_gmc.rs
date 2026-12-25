//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` GSP-RM client FB heap / PMA region sizing.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/fb_heap_gmc.rs` (`memmgrCalcReservedFbSpaceHal_GM107`,
//! `memmgrPreInitReservedMemory_GM107`, `kbusGetSizeOfBar2PageDirs_GM107`, `pmaGetTotalMemory`).

use crate::gpu::gsp_rpc::FbRegion;

const MIB: u64 = 1 << 20;
/// `memmgrGetMaxContextSize_GB202` adds 50 MiB on the default GSP client.
pub const GB20X_CLIENT_CONTEXT_RESERVE: u64 = 50 * MIB;
const PAGE_64K: u64 = 0x1_0000;
/// `kgmmuGetMaxBigPageSize_GM107` -> `defaultBigPageSize` (64 KiB).
const BIG_PAGE: u64 = 0x1_0000;
/// `GF100_BUS_INSTANCEBLOCK_SIZE`
const INSTANCE_BLOCK: u64 = 0x1000;
/// `RM_PAGE_SIZE`
const RM_PAGE: u64 = 0x1000;
/// `BUS_BAR2_APERTURE_MB`: CPU-visible BAR2 aperture for a GSP FWCLIENT.
const BAR2_APERTURE: u64 = 32 * MIB;
const BAR2_DIRS_V2: [(u32, u64); 4] = [(47, 8), (38, 8), (29, 8), (21, 16)];
const BAR2_DIRS_V3: [(u32, u64); 5] = [(56, 8), (47, 8), (38, 8), (29, 8), (21, 16)];
const PT_SPAN_SHIFT: u32 = 21;
const PT_ENTRY: u64 = 8;

/// `userRegisterAccessMapSize` on Turing/Ampere/Ada GSP clients (512 KiB).
pub const TURING_ACCESS_MAP: u64 = 0x8_0000;

const fn round_up(x: u64, a: u64) -> u64 {
    x.div_ceil(a) * a
}

/// `memmgrCalcReservedFbSpaceHal_GM107` for a GSP client: CPU-RM reserved heap (fast + slow)
/// for `usable` bytes of non-reserved video memory and a user register access map of `access_map`
/// bytes, capped at half of `usable` and rounded up to 64 KiB.
pub const fn reserved_heap(usable: u64, access_map: u64, extra_context: u64) -> u64 {
    let fast = MIB;
    let small_pte = round_up(usable / 0x1000 * 8, 0x1000);
    let big_pte = round_up(usable / BIG_PAGE * 8, 0x1000);
    let userd = 2 * MIB;
    let runlist = 4096 * 8 * 7 * 2;
    let max_context = 32 * MIB + 7 * MIB + extra_context;
    let uvm = MIB;
    let slow = userd + runlist + small_pte + big_pte + max_context + uvm + access_map;
    let (fast, slow) = if fast + slow > usable / 2 {
        let f = fast.saturating_mul(usable) / 2 / (fast + slow);
        (f, usable / 2 - f)
    } else {
        (fast, slow)
    };
    round_up(fast + slow, PAGE_64K)
}

/// `memmgrCalcReservedFbSpaceHal_GM107` for a Turing GSP client (adds 120 MiB GR contexts).
pub const fn reserved_heap_turing(usable: u64, access_map: u64) -> u64 {
    reserved_heap(usable, access_map, 120 * MIB)
}

/// Usable client heap size derived from a Turing GSP-RM static-info usable range.
pub const fn turing_total_from_usable(usable: u64, display: bool) -> u64 {
    let cpu = cpu_rm_reserved(display, false);
    if usable <= cpu {
        return 0;
    }
    let usable = usable - cpu;
    let reserve = reserved_heap_turing(usable, TURING_ACCESS_MAP);
    if usable >= reserve {
        usable - reserve
    } else {
        usable
    }
}

/// Caps `[client_base, client_last]` to `total` bytes when larger than the stock client heap.
pub const fn cap_client_extent(client_base: u64, client_last: u64, total: u64) -> u64 {
    if total == 0 || client_last < client_base {
        return client_last;
    }
    let extent = client_last - client_base + 1;
    if extent > total {
        client_base + total - 1
    } else {
        client_last
    }
}

const fn bar2_dir(span_shift: u32, entry: u64) -> u64 {
    round_up(
        (BAR2_APERTURE - 1).div_ceil(1 << span_shift) * entry,
        RM_PAGE,
    )
}

/// `kbusGetSizeOfBar2PageDirs_GM107` for a GSP FWCLIENT.
pub const fn bar2_page_dirs(mmu_v3: bool) -> u64 {
    let mut size = 0;
    let mut i = 0;
    if mmu_v3 {
        while i < BAR2_DIRS_V3.len() {
            size += bar2_dir(BAR2_DIRS_V3[i].0, BAR2_DIRS_V3[i].1);
            i += 1;
        }
    } else {
        while i < BAR2_DIRS_V2.len() {
            size += bar2_dir(BAR2_DIRS_V2[i].0, BAR2_DIRS_V2[i].1);
            i += 1;
        }
    }
    size
}

/// `kbusGetSizeOfBar2PageTables_GM107` for a GSP FWCLIENT.
pub const fn bar2_page_tables() -> u64 {
    let span = 1u64 << PT_SPAN_SHIFT;
    let floor = BAR2_APERTURE / span;
    if floor == 0 {
        BAR2_APERTURE.div_ceil(RM_PAGE) * PT_ENTRY
    } else {
        BAR2_APERTURE.div_ceil(span) * ((span / RM_PAGE) * PT_ENTRY)
    }
}

/// CPU-RM reserved memory (`memmgrPreInitReservedMemory_GM107`), 64 KiB rounded.
pub const fn cpu_rm_reserved(display: bool, mmu_v3: bool) -> u64 {
    let mut a = if display { 0x1_0000 } else { 0 };
    a = round_up(a, INSTANCE_BLOCK) + INSTANCE_BLOCK;
    a = round_up(a, INSTANCE_BLOCK) + INSTANCE_BLOCK;
    a = round_up(a, RM_PAGE) + bar2_page_dirs(mmu_v3);
    a = round_up(a, RM_PAGE) + bar2_page_tables();
    a = round_up(a, RM_PAGE);
    round_up(a, PAGE_64K)
}

/// Summary of non-reserved GSP-RM FB regions driving `pmaGetTotalMemory`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PmaRegions {
    pub usable: u64,
    pub last: u64,
    pub last_top: u64,
    pub largest_other: u64,
}

impl PmaRegions {
    pub fn of(regions: &[FbRegion]) -> Option<Self> {
        let mut pma = Self::default();
        for r in regions {
            pma.add_region(r.base, r.limit, r.reserved, r.protected)?;
        }
        (pma.usable != 0).then_some(pma)
    }

    pub const fn single_region(base: u64, limit: u64) -> Option<Self> {
        if limit <= base {
            return None;
        }
        let Some(size) = (limit - base).checked_add(1) else {
            return None;
        };
        let Some(top) = limit.checked_add(1) else {
            return None;
        };
        Some(Self {
            usable: size,
            last: size,
            last_top: top,
            largest_other: 0,
        })
    }

    pub fn add_region(
        &mut self,
        base: u64,
        limit: u64,
        reserved: u64,
        protected: bool,
    ) -> Option<()> {
        if reserved != 0 || limit <= base {
            return Some(());
        }
        let size = (limit - base).checked_add(1)?;
        self.usable = self.usable.checked_add(size)?;
        if !protected {
            self.largest_other = self.largest_other.max(self.last);
            self.last = size;
            self.last_top = limit.saturating_add(1);
        }
        Some(())
    }

    pub const fn cpu_rm_carve(&self, reserved: u64) -> u64 {
        if reserved == 0 || self.last_top < reserved {
            return 0;
        }
        let base = (self.last_top - reserved) / PAGE_64K * PAGE_64K;
        let carve = self.last_top - base;
        if carve > self.last {
            0
        } else {
            carve
        }
    }

    pub const fn total(&self, access_map: u64, cpu_rm_reserved: u64, extra_context: u64) -> u64 {
        if self.usable == 0 {
            return 0;
        }
        let carve = self.cpu_rm_carve(cpu_rm_reserved);
        let usable = self
            .usable
            .saturating_sub(carve.div_ceil(RM_PAGE).saturating_mul(RM_PAGE));
        let last = self.last - carve;
        let largest = if last > self.largest_other {
            last
        } else {
            self.largest_other
        };
        let reserve = reserved_heap(usable, access_map, extra_context);
        if largest >= reserve {
            usable.saturating_sub(reserve)
        } else {
            usable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ad102_bar2_and_cpu_rm_reserved_match_stock_observation() {
        assert_eq!(bar2_page_dirs(false), 4 * 0x1000);
        assert_eq!(bar2_page_dirs(true), 5 * 0x1000);
        assert_eq!(bar2_page_tables(), 16 * 0x1000);
        // RTX 4090 stock CPU-RM reserved = 0x3_0000 (196,608 B with display).
        assert_eq!(cpu_rm_reserved(true, false), 0x3_0000);
        assert_eq!(cpu_rm_reserved(false, false), 0x2_0000);
        assert_eq!(cpu_rm_reserved(true, true), 0x3_0000);
    }

    #[test]
    fn pma_regions_carve_reserved_and_compute_usable_total() {
        let regions = [
            FbRegion {
                base: 0,
                limit: 0x1_e7ff_ffff,
                reserved: 0,
                protected: false,
            },
            FbRegion {
                base: 0x1_e800_0000,
                limit: 0x1_ffff_ffff,
                reserved: 0x1800_0000,
                protected: true,
            },
        ];
        let pma = PmaRegions::of(&regions).unwrap();
        assert_eq!(pma.usable, 0x1_e800_0000);
        assert_eq!(pma.last_top, 0x1_e800_0000);
        let cpu = cpu_rm_reserved(true, false);
        let total = pma.total(TURING_ACCESS_MAP, cpu, 0);
        assert!(total < pma.usable);
        assert!(total > 7 * (1 << 30));
    }

    #[test]
    fn cap_client_extent_clamps_only_when_larger() {
        assert_eq!(cap_client_extent(0, 99, 50), 49);
        assert_eq!(cap_client_extent(0, 39, 50), 39);
        assert_eq!(cap_client_extent(0, 99, 0), 99);
    }
}
