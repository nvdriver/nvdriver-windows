//! CPU-RM framebuffer reserved-heap, PMA region carve, and R580 Turing BAR1 availability helpers.
//!
//! Ported from `nvdriver/nvdriver`'s `src/nvidia/src/gpu/fb_heap_gmc.rs` and
//! `turing_580_bar1_avail_stats` (`a50ad920`, `3bdbd727`, `cd56ee2e`). All formulas here follow
//! the open-gpu-kernel-modules CPU-RM functions (`memmgrCalcReservedFbSpaceHal_GM107`,
//! `memmgrPreInitReservedMemory_GM107`, `memmgrInitReservedMemory_GM107`,
//! `kbusGetSizeOfBar2PageDirs_GM107`, `kbusGetSizeOfBar2PageTables_GM107`, `pmaGetTotalMemory`).
//!
//! [`reserved_heap`] takes the user register access map (`pGpu->userRegisterAccessMapSize`,
//! answered by GSP-RM for `NV2080_CTRL_CMD_INTERNAL_GPU_GET_USER_REGISTER_ACCESS_MAP`; 512 KiB
//! on AD10x and Turing).
//!
//! [`cpu_rm_reserved`] is the CPU-RM reserved memory of a GSP client: display instance memory
//! (`0x1_0000` with a KernelDisplay), BAR1 and BAR2 instance blocks (`0x1000` each), and the
//! BAR2 page directories and page tables for the 32 MiB CPU-visible BAR2 aperture, rounded up
//! to 64 KiB.
//!
//! Note: these constants match Linux R580/615 CPU-RM behavior; before wiring them onto live
//! Windows WDDM R580/Turing bring-up paths, confirm any OS-specific deltas against stock
//! Windows `582.78` captures.

const MIB: u64 = 1 << 20;

/// `memmgrGetMaxContextSize_GB202` adds 50 MiB on the default GSP client.
pub const GB20X_CLIENT_CONTEXT_RESERVE: u64 = 50 * MIB;

/// `userRegisterAccessMapSize` on Turing (`kgraphicsDoesUcodeSupportPrivAccessMap` is true for
/// TU102..TU117; 512 KiB).
pub const TURING_ACCESS_MAP: u64 = 0x8_0000;

/// `NV2080_CTRL_FB_INFO_INDEX_BAR1_AVAIL_SIZE`.
pub const FB_INFO_INDEX_BAR1_AVAIL_SIZE: u32 = 0x1d;
/// `NV2080_CTRL_FB_INFO_INDEX_BAR1_MAX_CONTIGUOUS_AVAIL_SIZE`.
pub const FB_INFO_INDEX_BAR1_MAX_CONTIGUOUS_AVAIL_SIZE: u32 = 0x1f;

/// Fixed byte length of `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO_PARAMS` (`0x2080_1320`).
pub const FB_REGION_INFO_PARAMS_BYTES: usize = 0x388;

const PAGE_64K: u64 = 0x1_0000;
/// `kgmmuGetMaxBigPageSize_GM107` -> `defaultBigPageSize` (AD10x/Turing, per-VA-space big pages off).
const BIG_PAGE: u64 = 0x1_0000;
/// `GF100_BUS_INSTANCEBLOCK_SIZE`.
const INSTANCE_BLOCK: u64 = 0x1000;
/// `RM_PAGE_SIZE`.
const RM_PAGE: u64 = 0x1000;
/// `BUS_BAR2_APERTURE_MB`: a GSP client's CPU-visible BAR2 VA range (32 MiB).
const BAR2_APERTURE: u64 = 32 * MIB;

/// `kbusGetSizeOfBar2PageDirs_GM107` walks the directory levels from the root down to PD0, each
/// entry's VA span (`mmuFmtEntryVirtAddrMask + 1`) and size: MMU format version 2
/// (`kgmmuFmtInitLevels_GP10X`/`_GA10X`: PD3 [48:47], PD2 [46:38], PD1 [37:29], PD0 [28:21] with
/// dual 16-byte PDEs) and version 3 (`kgmmuFmtInitLevels_GH10X`: PD4 [56] above them).
const BAR2_DIRS_V2: [(u32, u64); 4] = [(47, 8), (38, 8), (29, 8), (21, 16)];
const BAR2_DIRS_V3: [(u32, u64); 5] = [(56, 8), (47, 8), (38, 8), (29, 8), (21, 16)];
/// The 4 KiB page table level (`mmuFmtFindLevelWithPageShift(.., 12)`): [20:12], 8-byte PTEs.
const PT_SPAN_SHIFT: u32 = 21;
const PT_ENTRY: u64 = 8;

/// One framebuffer region entry from GSP-RM's region table (`GspFbRegionInfo`).
pub use super::gsp_gmc::FbRegion;

const fn round_up(x: u64, a: u64) -> u64 {
    x.div_ceil(a).saturating_mul(a)
}

/// The parts of the CPU-RM's reserved heap, as `memmgrCalcReservedFbSpaceHal_GM107` adds them up for a GSP
/// client. Its fault buffers and fault method buffers are 0 there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeapParts {
    /// circular buffer & fudge, the only fast part
    circular: u64,
    /// small and big page PTEs for the whole usable FB
    page_pte: u64,
    userd: u64,
    runlist: u64,
    context: u64,
    /// `memmgrCalcReservedFbSpaceForUVM_GM107`; stock logs no owner for it
    uvm: u64,
    /// added last, before the capping (`kgraphicsDoesUcodeSupportPrivAccessMap`: true on every GSP chip,
    /// g_kernel_graphics_nvoc.c)
    access_map: u64,
}

impl HeapParts {
    const fn of(usable: u64, access_map: u64, extra_context: u64) -> Self {
        Self {
            circular: MIB,
            page_pte: round_up((usable / 0x1000).saturating_mul(8), 0x1000)
                .saturating_add(round_up((usable / BIG_PAGE).saturating_mul(8), 0x1000)),
            userd: 2 * MIB,
            runlist: 4096 * 8 * 7 * 2,
            context: (32 * MIB + 7 * MIB).saturating_add(extra_context),
            uvm: MIB,
            access_map,
        }
    }
}

/// `memmgrCalcReservedFbSpaceHal_GM107` for a GSP client: the CPU-RM reserved heap (fast + slow)
/// for `usable` bytes of non-reserved video memory and a user register access map of `access_map`
/// bytes (`pGpu->userRegisterAccessMapSize`, 0 when GSP-RM reports none), capped at half of
/// `usable`.
pub const fn reserved_heap(usable: u64, access_map: u64, extra_context: u64) -> u64 {
    let p = HeapParts::of(usable, access_map, extra_context);
    let fast = p.circular;
    let slow = p
        .page_pte
        .saturating_add(p.userd)
        .saturating_add(p.runlist)
        .saturating_add(p.context)
        .saturating_add(p.uvm)
        .saturating_add(p.access_map);
    let total_raw = fast.saturating_add(slow);
    let (fast, slow) = if total_raw > usable / 2 {
        // `*rsvdFastSize * fbUsableMemSize / 2 / (*rsvdFastSize + *rsvdSlowSize)`, left to right.
        let f = fast.saturating_mul(usable) / 2 / total_raw;
        (f, usable / 2 - f)
    } else {
        (fast, slow)
    };
    // !bPreferSlowRegion: everything in the fast region, rounded up to 64 KiB.
    round_up(fast.saturating_add(slow), PAGE_64K)
}

/// Extra context reservation (`memmgrGetMaxContextSize_AD102`) for Ampere and Ada GPUs:
/// AD104 with `< 12 GiB` usable FB adds 10 MiB; all other Ampere/Ada SKUs add 0.
pub const fn stock_extra_context(
    family: crate::gpu::chip_arch::ArchFamily,
    boot42_impl: u8,
    usable: u64,
) -> Option<u64> {
    use crate::gpu::chip_arch::ArchFamily;
    match family {
        ArchFamily::Ampere => Some(0),
        ArchFamily::Ada if boot42_impl == 4 && round_up(usable, 1 << 30) >> 30 < 12 => {
            Some(10 * MIB)
        }
        ArchFamily::Ada => Some(0),
        _ => None,
    }
}

/// `memmgrCalcReservedFbSpaceHal_GM107` on the R580 GSP client for a Turing GPU:
/// `memmgrGetMaxContextSize_TU102` reserves 120 MiB for GR contexts on top of PMA 32 MiB +
/// CeUtils 7 MiB (no context-buffer pool on this client).
pub const fn reserved_heap_turing(usable: u64, access_map: u64) -> u64 {
    reserved_heap(usable, access_map, 120 * MIB)
}

/// Heap size the R580 CPU-RM reports for a Turing GPU whose GSP-RM static-info heap spans
/// `usable` bytes (`[heap_base, heap_limit]`): `memmgrInitReservedMemory_GM107` first takes the
/// CPU-RM reserved memory off `fbUsableMemSize`, then `memmgrCalcReservedFbSpace` books
/// [`reserved_heap_turing`] on the region that holds it.
///
/// Returns `0` for a usable range too small for the CPU-RM reserved memory. `display` indicates a
/// KernelDisplay (adding 64 KiB display instance memory to the CPU-RM reservation).
pub const fn turing_total_from_usable(usable: u64, display: bool) -> u64 {
    let cpu = cpu_rm_reserved(display, false);
    if usable <= cpu {
        return 0;
    }
    // cpu_rm_reserved is 64 KiB rounded, so the top-of-region carve is exactly that many bytes.
    let usable = usable - cpu;
    let reserve = reserved_heap_turing(usable, TURING_ACCESS_MAP);
    if usable >= reserve {
        usable - reserve
    } else {
        usable
    }
}

/// Caps the client heap extent `[client_base, client_last]` to `total` bytes when its extent is
/// larger, matching the stock CPU-RM heap size (`HEAP_SIZE` / CUDA total memory).
///
/// Returns `client_last` unchanged when `total == 0`, `client_last < client_base`, or the client
/// extent is already within `total`.
pub const fn cap_client_extent(client_base: u64, client_last: u64, total: u64) -> u64 {
    if total == 0 || client_last < client_base {
        return client_last;
    }
    let Some(extent) = (client_last - client_base).checked_add(1) else {
        // Full u64 range (`0..=u64::MAX`) exceeds any finite `total: u64`.
        return client_base.saturating_add(total - 1);
    };
    if extent > total {
        client_base + total - 1
    } else {
        client_last
    }
}

/// `_kbusGetSizeOfBar2PageDir_GM107` for the CPU-visible aperture `[0, BAR2_APERTURE - 1]`: the
/// entries the range needs (`NV_CEIL(vaLimit - vaBase, vaPerEntry)`, `vaLimit` inclusive), 4 KiB
/// rounded.
const fn bar2_dir(span_shift: u32, entry: u64) -> u64 {
    round_up(
        (BAR2_APERTURE - 1).div_ceil(1 << span_shift) * entry,
        RM_PAGE,
    )
}

/// `kbusGetSizeOfBar2PageDirs_GM107` for a FWCLIENT (contiguous: no CPU-invisible part).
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

/// `kbusGetSizeOfBar2PageTables_GM107` for a FWCLIENT: `vaLimit` is the aperture size; whole
/// 4 KiB-page tables (`mmuFmtLevelSize`) when it spans at least one, else only the entries it
/// needs.
pub const fn bar2_page_tables() -> u64 {
    let span = 1u64 << PT_SPAN_SHIFT;
    let floor = BAR2_APERTURE / span;
    if floor == 0 {
        BAR2_APERTURE.div_ceil(RM_PAGE) * PT_ENTRY
    } else {
        BAR2_APERTURE.div_ceil(span) * ((span / RM_PAGE) * PT_ENTRY)
    }
}

/// CPU-RM reserved memory of a GSP client (`memmgrPreInitReservedMemory_GM107` with BAR instance
/// blocks and BAR2 page tables in video memory, without `RMInstLoc` overrides), rounded up to
/// 64 KiB as `memmgrInitReservedMemory_GM107` does.
///
/// `display`: whether the GPU has a KernelDisplay.
/// `mmu_v3`: true on Hopper/Blackwell (`kgmmuFmtInitLevels_GH10X`), false on Turing/Ampere/Ada.
pub const fn cpu_rm_reserved(display: bool, mmu_v3: bool) -> u64 {
    let mut a = if display { 0x1_0000 } else { 0 };
    // BAR1, then BAR2 instance block.
    a = round_up(a, INSTANCE_BLOCK) + INSTANCE_BLOCK;
    a = round_up(a, INSTANCE_BLOCK) + INSTANCE_BLOCK;
    // memmgrReserveBar2BackingStore: page directories, then page tables, each 4 KiB aligned.
    a = round_up(a, RM_PAGE) + bar2_page_dirs(mmu_v3);
    a = round_up(a, RM_PAGE) + bar2_page_tables();
    a = round_up(a, RM_PAGE);
    round_up(a, PAGE_64K)
}

/// Stock 580.178.04 `FB_GET_INFO_V2` BAR1 availability for a `bar1_size_bytes` aperture, as
/// `(avail_bytes, max_contiguous_bytes)`.
///
/// Stock on a 256 MiB BAR1 board (`10de:1e30`) answers `BAR1_AVAIL_SIZE` (`0x1d`) 259,456 KiB
/// and `BAR1_MAX_CONTIGUOUS_AVAIL_SIZE` (`0x1f`) 259,392 KiB: 2,688 KiB and 2,752 KiB below the
/// aperture, keeping the 64 KiB gap between them. Below a 1 MiB aperture this uses the stock
/// helper's 32 GiB fallback aperture (`0x200_0000` KiB).
pub const fn turing_580_bar1_avail_stats(bar1_size_bytes: u64) -> (u64, u64) {
    const STOCK_BAR1_AVAIL_DEDUCTION_KIB: u32 = 2_688;
    const STOCK_BAR1_MAX_CONTIG_DEDUCTION_KIB: u32 = 2_752;
    const FALLBACK_BAR1_32G_KIB: u32 = 0x200_0000;

    let bar1_kib = if bar1_size_bytes >= MIB {
        let shifted = bar1_size_bytes >> 10;
        if shifted > u32::MAX as u64 {
            u32::MAX
        } else {
            shifted as u32
        }
    } else {
        FALLBACK_BAR1_32G_KIB
    };
    let avail_kib = bar1_kib.saturating_sub(STOCK_BAR1_AVAIL_DEDUCTION_KIB);
    let max_contig_kib = bar1_kib.saturating_sub(STOCK_BAR1_MAX_CONTIG_DEDUCTION_KIB);
    ((avail_kib as u64) << 10, (max_contig_kib as u64) << 10)
}

/// Patches `BAR1_AVAIL_SIZE` (`0x1d`) and `BAR1_MAX_CONTIGUOUS_AVAIL_SIZE` (`0x1f`) entries (in
/// KiB) inside an `NV2080_CTRL_CMD_FB_GET_INFO_V2` (`0x2080_1303`) reply buffer, leaving
/// `BAR1_SIZE` (`0x05`) and all other indices untouched.
pub fn patch_fb_info_v2_bar1_avail(params: &mut [u8], avail_bytes: u64, max_contig_bytes: u64) {
    if params.len() < 4 {
        return;
    }
    let count = rd_u32(params, 0) as usize;
    let max_items = (params.len() - 4) / 8;
    let n = count.min(max_items);
    let avail_kib = (avail_bytes >> 10).min(u64::from(u32::MAX)) as u32;
    let max_contig_kib = (max_contig_bytes >> 10).min(u64::from(u32::MAX)) as u32;
    for i in 0..n {
        let base = 4 + i * 8;
        match rd_u32(params, base) {
            FB_INFO_INDEX_BAR1_AVAIL_SIZE => wr_u32(params, base + 4, avail_kib),
            FB_INFO_INDEX_BAR1_MAX_CONTIGUOUS_AVAIL_SIZE => {
                wr_u32(params, base + 4, max_contig_kib);
            }
            _ => {}
        }
    }
}

/// Summary of GSP-RM's framebuffer region table needed by `pmaGetTotalMemory`:
/// total non-reserved size (`fbUsableMemSize`), the last non-reserved unprotected region (where
/// CPU-RM reserved memory is carved off the top), and the largest other unprotected region that
/// may hold the reserved heap. All zeros represent no usable region.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PmaRegions {
    pub usable: u64,
    /// Size of the last non-reserved, non-protected region (`memmgrGetLastUsableFbRegion`).
    pub last: u64,
    /// End of that region (`limit + 1`).
    pub last_top: u64,
    /// Size of the largest other non-reserved, non-protected region.
    pub largest_other: u64,
}

/// The CPU-RM's own part of the usable video memory ([`PmaRegions::cpu_rm_cut`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuRmCut {
    /// `fbUsableMemSize` without the reserved memory, which the reserved heap is sized for
    pub usable: u64,
    /// the region `CPU_RM_RESERVED` (`memmgrInitReservedMemory_GM107`), 0 if it did not fit
    pub reserved: u64,
    /// the region `CPU_RM_RESERVED_HEAP` (`memmgrRegionSetupCommon`), 0 if no region holds it
    pub heap: u64,
}

impl PmaRegions {
    /// Builds a [`PmaRegions`] summary from a slice of [`FbRegion`] entries in GSP-RM table order.
    /// Returns `None` if there is no usable region or if sizes overflow `u64`.
    pub fn of(regions: &[FbRegion]) -> Option<Self> {
        let mut pma = Self::default();
        for r in regions {
            pma.add_region(r.base, r.limit, r.reserved, r.protected)?;
        }
        (pma.usable != 0).then_some(pma)
    }

    /// Single non-reserved, non-protected region `[base, limit]` (inclusive): models the R580
    /// GSP-RM static-info heap of a Turing GPU whose region table is not decoded.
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

    /// Accumulates one region in GSP-RM table order.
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
            if self.last > self.largest_other {
                self.largest_other = self.last;
            }
            self.last = size;
            self.last_top = limit.saturating_add(1);
        }
        Some(())
    }

    /// Bytes `memmgrInitReservedMemory_GM107` takes off the top of the last usable region for
    /// `reserved` bytes of CPU-RM reserved memory: from the 64 KiB-aligned base below the
    /// region's end up to the end. Returns `0` when the region is missing or too small.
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

    /// `pmaGetTotalMemory` after CPU-RM region setup: CPU-RM reserved memory comes off the last
    /// usable region and `fbUsableMemSize`, then `memmgrCalcReservedFbSpace` books the reserved
    /// heap on the largest non-reserved, non-protected region that holds it. Returns `0` without
    /// a usable region.
    pub const fn total(&self, access_map: u64, cpu_rm_reserved: u64, extra_context: u64) -> u64 {
        let cut = self.cpu_rm_cut(access_map, cpu_rm_reserved, extra_context);
        // The heap's region can be up to a page larger than `usable` (the reserved memory comes off
        // that page rounded).
        cut.usable.saturating_sub(cut.heap)
    }

    /// What the CPU-RM takes for itself off the usable regions; all zero without a region table.
    pub const fn cpu_rm_cut(
        &self,
        access_map: u64,
        cpu_rm_reserved: u64,
        extra_context: u64,
    ) -> CpuRmCut {
        if self.usable == 0 {
            return CpuRmCut {
                usable: 0,
                reserved: 0,
                heap: 0,
            };
        }
        let carve = self.cpu_rm_carve(cpu_rm_reserved);
        // `carve` is at most `last`, but rounded up to a page it can pass `usable` when region
        // ends are not page aligned: saturate to 0 instead of underflowing.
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
        CpuRmCut {
            usable,
            reserved: carve,
            heap: if largest >= reserve { reserve } else { 0 },
        }
    }

    /// Removes the CPU-RM top carves from a matching single-region `FB_GET_FB_REGION_INFO`
    /// (`0x2080_1320`, `0x388` bytes) GSP reply.
    ///
    /// If `client_last` reaches into the carve (for example, a bottom-placed internal pool),
    /// keeps the raw GSP bounds so UVM address-bound checks remain valid.
    pub fn patch_single_region_reply(&self, reply: &mut [u8], pma_total: u64, client_last: u64) {
        if reply.len() != FB_REGION_INFO_PARAMS_BYTES
            || rd_u32(reply, 0) != 1
            || rd_u64(reply, 0x18) != 0
            || reply[0x26] != 0
            || self.usable != self.last
            || pma_total == 0
            || pma_total >= self.usable
        {
            return;
        }
        let base = rd_u64(reply, 8);
        let limit = rd_u64(reply, 0x10);
        if limit.checked_add(1) == Some(self.last_top)
            && self.last_top.checked_sub(base) == Some(self.usable)
        {
            let carved_limit = limit - (self.usable - pma_total);
            if client_last <= carved_limit {
                wr_u64(reply, 0x10, carved_limit);
            }
        }
    }
}

/// `NV2080_FB_REGION_TAG_NONE` and `_GSP_CARVEOUT` (ctrl2080internal.h; the same in 615.71.09, 620 and 621).
const REGION_TAG_NONE: u32 = 0;
const REGION_TAG_GSP_CARVEOUT: u32 = 1;

/// The reserved regions of GSP-RM's region table (`reserved != 0`, `bRsvdRegion` on the CPU side), summed up as
/// `subdeviceCtrlCmdFbStatsGet_IMPL` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReservedRegions {
    /// the sizes of all of them
    pub total: u64,
    /// the reserved size of the first region tagged `GSP_CARVEOUT`, 0 without one
    pub gsp_carveout: u64,
    /// the sizes of those without a tag
    pub untagged: u64,
}

impl ReservedRegions {
    /// Accumulates one region in GSP-RM table order.
    pub fn add(&mut self, base: u64, limit: u64, reserved: u64, tag: u32) {
        if reserved == 0 || limit < base {
            return;
        }
        let size = (limit - base).saturating_add(1);
        self.total = self.total.saturating_add(size);
        if tag == REGION_TAG_NONE {
            self.untagged = self.untagged.saturating_add(size);
        } else if tag == REGION_TAG_GSP_CARVEOUT && self.gsp_carveout == 0 {
            self.gsp_carveout = reserved;
        }
    }

    pub fn of(regions: &[FbRegion]) -> Self {
        let mut sum = Self::default();
        for r in regions {
            sum.add(r.base, r.limit, r.reserved, r.tag);
        }
        sum
    }
}

/// `NV2080_CTRL_CMD_FB_STATS_GET` (615+): `total`, `os`, `gspCarveout`, `miscReserved`, then the CPU-RM's and
/// GSP-RM's `NV2080_CTRL_CMD_RM_FB_STATS_ENTRY`.
pub const CMD_FB_STATS_GET: u32 = 0x2080_132f;
/// `NV2080_CTRL_CMD_GSP_FB_STATS_GET`: GSP-RM's entry, asked for by the CPU-RM (INTERNAL, ROUTE_TO_PHYSICAL).
pub const CMD_GSP_FB_STATS_GET: u32 = 0x2080_132a;
/// `NV2080_CTRL_CMD_FB_STATS_MAX_OWNER`, the same in 615.71.09, 620 and 621, as are the owner numbers below.
const FB_STATS_OWNERS: usize = 201;
const FB_STATS_OWNER_BYTES: usize = 24;
/// An entry: `reservedHeap`, `reservedHeapFree`, `reserved`, then `fbBlockInfo` (`allocSize`, `numBlocks`,
/// `rsvdSize` for each owner).
pub const FB_STATS_ENTRY_BYTES: usize = 24 + FB_STATS_OWNERS * FB_STATS_OWNER_BYTES;
const FB_STATS_CPU_ENTRY: usize = 32;
pub const FB_STATS_GSP_ENTRY: usize = FB_STATS_CPU_ENTRY + FB_STATS_ENTRY_BYTES;
pub const FB_STATS_BYTES: usize = FB_STATS_GSP_ENTRY + FB_STATS_ENTRY_BYTES;

/// `NV_FB_ALLOC_RM_INTERNAL_OWNER_*` less `__MIN` (g_mem_desc_nvoc.h); `fbBlockInfo` starts at 1.
mod owner {
    pub const CONTEXT_BUFFER: usize = 2;
    pub const CIRCULAR_BUFFER: usize = 5;
    pub const ACCESS_MAP: usize = 7;
    pub const USERD_BUFFER: usize = 17;
    pub const RUNLIST_ENTRIES: usize = 18;
    pub const PAGE_PTE: usize = 19;
    /// where stock counts a block whose descriptor has no valid owner
    pub const UNKNOWN: usize = super::FB_STATS_OWNERS;
}

/// The CPU side of an `FB_STATS_GET` answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbStats {
    /// `fb_length` of the static info
    pub fb_length: u64,
    /// `vram_limit_mb` in bytes, 0 without one: caps the totals as it caps `RAM_SIZE` and `HEAP_SIZE`
    pub limit: u64,
    pub regions: ReservedRegions,
    pub cut: CpuRmCut,
    pub access_map: u64,
    pub extra_context: u64,
    /// bytes in use in the kernel-side area
    pub used: u64,
}

impl FbStats {
    /// Everything of `subdeviceCtrlCmdFbStatsGet_IMPL` (615.71.09 `mem_mgr_ctrl.c`) but `gspFbInfo`, which GSP-RM
    /// answers. `false`: a region stock looks up by its tag is missing (it returns `NV_ERR_GENERIC`), or `reply` is
    /// not an answer's size; nothing is written then.
    ///
    /// The reservations are stock's; the use is the kernel-side area's, which keeps no owner per buffer: it is one
    /// block of the unknown owner (stock divergence SD-177).
    #[inline(never)]
    pub fn write(&self, reply: &mut [u8]) -> bool {
        use crate::le::set;

        let cut = self.cut;
        if reply.len() != FB_STATS_BYTES
            || cut.reserved == 0
            || cut.heap == 0
            || self.regions.gsp_carveout == 0
        {
            return false;
        }
        let cap = |size: u64| {
            if self.limit == 0 {
                size
            } else {
                size.min(self.limit)
            }
        };
        // `fbTotalMemSizeMb` is `fb_length` rounded up to a MiB
        let total = round_up(self.fb_length, MIB);
        let os = total
            .saturating_sub(self.regions.total)
            .saturating_sub(cut.reserved)
            .saturating_sub(cut.heap);
        set::u64(reply, 0, cap(total));
        set::u64(reply, 8, cap(os));
        set::u64(reply, 16, self.regions.gsp_carveout);
        set::u64(reply, 24, self.regions.untagged);

        let entry = &mut reply[FB_STATS_CPU_ENTRY..FB_STATS_GSP_ENTRY];
        set::u64(entry, 0, cut.heap);
        set::u64(entry, 8, cut.heap.saturating_sub(self.used));
        set::u64(entry, 16, cut.reserved);
        let parts = HeapParts::of(cut.usable, self.access_map, self.extra_context);
        for index in 1..=FB_STATS_OWNERS {
            let reserved = match index {
                owner::CONTEXT_BUFFER => parts.context,
                owner::CIRCULAR_BUFFER => parts.circular,
                owner::ACCESS_MAP => parts.access_map,
                owner::USERD_BUFFER => parts.userd,
                owner::RUNLIST_ENTRIES => parts.runlist,
                owner::PAGE_PTE => parts.page_pte,
                _ => 0,
            };
            let used = if index == owner::UNKNOWN {
                self.used
            } else {
                0
            };
            let at = 24 + (index - 1) * FB_STATS_OWNER_BYTES;
            set::u64(entry, at, used);
            set::u32(entry, at + 8, u32::from(used != 0));
            set::u32(entry, at + 12, 0);
            set::u64(entry, at + 16, reserved);
        }
        true
    }
}

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

#[inline]
fn wr_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(base: u64, limit: u64, reserved: u64, performance: u32) -> FbRegion {
        FbRegion {
            base,
            limit,
            reserved,
            performance,
            tag: 0,
            support_compressed: true,
            support_iso: true,
            protected: false,
        }
    }

    /// The RTX 4090's user register access map as stock 615 reserves it (512 KiB).
    const ACCESS_MAP: u64 = 0x8_0000;

    fn total(regions: &[FbRegion], access_map: u64) -> Option<u64> {
        PmaRegions::of(regions).map(|p| p.total(access_map, 0, 0))
    }

    #[test]
    fn rtx4090_reserved_heap_parts() {
        let usable = 0x5_f243_0000 - 0x61e_0000;
        assert_eq!(reserved_heap(usable, 0, 0), 0x5dd_0000);
        let stock_usable = 0x5_f243_0000 - 0x65a_0000;
        let pte = |u: u64| round_up(u / 0x1000 * 8, 0x1000) + round_up(u / BIG_PAGE * 8, 0x1000);
        assert_eq!(pte(stock_usable), 52_781_056);
        assert_eq!(reserved_heap(stock_usable, ACCESS_MAP, 0), 98_893_824);
        assert_eq!(reserved_heap(usable, ACCESS_MAP, 0), 0x5e5_0000);
    }

    #[test]
    fn pma_total_carves_the_reservation_from_the_usable_region() {
        let regions = [
            region(0, 0x61d_ffff, 0x61e_0000, 0),
            region(0x61e_0000, 0x5_f242_ffff, 0, 1),
            region(0x5_f243_0000, 0x5_ff3f_ffff, 0xcfd_0000, 0),
        ];
        let usable = 0x5_f243_0000 - 0x61e_0000;
        assert_eq!(
            PmaRegions::of(&regions),
            Some(PmaRegions {
                usable,
                last: usable,
                last_top: 0x5_f243_0000,
                largest_other: 0,
            })
        );
        assert_eq!(total(&regions, 0), Some(usable - 0x5dd_0000));
        assert_eq!(total(&regions, ACCESS_MAP), Some(usable - 0x5e5_0000));
        assert_eq!(PmaRegions::default().total(ACCESS_MAP, 0x3_0000, 0), 0);
    }

    #[test]
    fn no_usable_region_and_no_region_large_enough() {
        assert_eq!(
            PmaRegions::of(&[region(0, 0xfff_ffff, 0x1000_0000, 0)]),
            None
        );
        // Small FB: reservation capped at half usable memory and carved from the one region.
        assert_eq!(reserved_heap(0x40_0000, 0, 0), 0x20_0000);
        assert_eq!(reserved_heap(0x40_0000, ACCESS_MAP, 0), 0x20_0000);
        assert_eq!(total(&[region(0, 0x3f_ffff, 0, 0)], 0), Some(0x20_0000));
        // Three 20 MiB regions: 30 MiB cap fits none of them, so nothing is carved.
        let three = [
            region(0, 20 * MIB - 1, 0, 0),
            region(20 * MIB, 40 * MIB - 1, 0, 0),
            region(40 * MIB, 60 * MIB - 1, 0, 0),
        ];
        assert_eq!(reserved_heap(60 * MIB, 0, 0), 30 * MIB);
        assert_eq!(total(&three, 0), Some(60 * MIB));
        // A protected region does not hold the reservation, but still counts as usable.
        let mut prot = [region(0, 0x3f_ffff, 0, 0)];
        prot[0].protected = true;
        assert_eq!(total(&prot, 0), Some(0x40_0000));
    }

    #[test]
    fn cpu_rm_reserved_matches_stock_rtx4090_and_v3() {
        assert_eq!(bar2_page_dirs(false), 0x4000);
        assert_eq!(bar2_page_dirs(true), 0x5000);
        assert_eq!(bar2_page_tables(), 0x1_0000);
        assert_eq!(cpu_rm_reserved(true, false), 0x3_0000);
        assert_eq!(cpu_rm_reserved(true, true), 0x3_0000);
        assert_eq!(cpu_rm_reserved(false, false), 0x2_0000);
        assert_eq!(cpu_rm_reserved(false, true), 0x2_0000);
    }

    #[test]
    fn rtx4090_and_r580_rtx5070_ti_totals_match_stock() {
        let rtx4090 = [
            region(0, 0x659_ffff, 0x65a_0000, 0),
            region(0x65a_0000, 0x5_f242_ffff, 0, 1),
            region(0x5_f243_0000, 0x5_ff3f_ffff, 0xcfd_0000, 0),
        ];
        let p4090 = PmaRegions::of(&rtx4090).unwrap();
        let reserved_v2 = cpu_rm_reserved(true, false);
        assert_eq!(p4090.cpu_rm_carve(reserved_v2), 0x3_0000);
        assert_eq!(
            reserved_heap(p4090.usable - 0x3_0000, ACCESS_MAP, 0),
            98_893_824
        );
        assert_eq!(p4090.total(ACCESS_MAP, reserved_v2, 0), 0x5_e601_0000);
        assert_eq!(p4090.total(ACCESS_MAP, 0, 0), 0x5_e604_0000);

        // RTX 5070 Ti (GB203, R580): usable 0x30_0000..=0x3_e5f1_ffff.
        let rtx5070ti = [
            region(0, 0x2f_ffff, 0x30_0000, 0),
            region(0x30_0000, 0x3_e5f1_ffff, 0, 1),
        ];
        let p5070ti = PmaRegions::of(&rtx5070ti).unwrap();
        let reserved_v3 = cpu_rm_reserved(true, true);
        assert_eq!(p5070ti.cpu_rm_carve(reserved_v3), 0x3_0000);
        assert_eq!(
            reserved_heap(
                p5070ti.usable - reserved_v3,
                ACCESS_MAP,
                GB20X_CLIENT_CONTEXT_RESERVE
            ),
            0x7f2_0000
        );
        let total_5070ti = p5070ti.total(ACCESS_MAP, reserved_v3, GB20X_CLIENT_CONTEXT_RESERVE);
        assert_eq!(total_5070ti, 16_606_101_504);

        let mut raw = [0u8; FB_REGION_INFO_PARAMS_BYTES];
        wr_u32(&mut raw, 0, 1);
        wr_u64(&mut raw, 8, 0x30_0000);
        wr_u64(&mut raw, 0x10, 0x3_e5f1_ffff);
        wr_u32(&mut raw, 0x20, 8);
        raw[0x24..=0x25].fill(1);
        let mut expected = raw;
        wr_u64(&mut expected, 0x10, 0x3_ddfc_ffff);
        let uncarved = raw;
        // Client heap reaches top of usable range (bottom-placed internal pool): keep uncarved.
        p5070ti.patch_single_region_reply(&mut raw, total_5070ti, 0x3_e5f1_ffff);
        assert_eq!(raw, uncarved);
        // Client heap stays below carved limit: apply carve.
        p5070ti.patch_single_region_reply(&mut raw, total_5070ti, 0x3_d7df_ffff);
        assert_eq!(raw, expected);
    }

    #[test]
    fn cpu_rm_reserved_carves_last_unprotected_region_64k_aligned() {
        let mut regions = [
            region(0, 64 * MIB - 1, 0, 0),
            region(64 * MIB, 128 * MIB - 1, 0, 0),
        ];
        regions[1].protected = true;
        let p = PmaRegions::of(&regions).unwrap();
        assert_eq!(
            (p.last, p.last_top, p.largest_other),
            (64 * MIB, 64 * MIB, 0)
        );

        // Non-64 KiB aligned end: base aligns down, so carve exceeds requested size.
        let odd = [region(0, 64 * MIB + 0x8fff, 0, 0)];
        let p = PmaRegions::of(&odd).unwrap();
        assert_eq!(p.cpu_rm_carve(0x3_0000), 0x3_9000);
        assert_eq!(
            p.total(0, 0x3_0000, 0),
            (p.usable - 0x3_9000) - reserved_heap(p.usable - 0x3_9000, 0, 0)
        );

        // Page-rounded carve passing usable saturates to 0 without underflow.
        let tight = [region(0, 0x3_0000, 0, 0)];
        let p = PmaRegions::of(&tight).unwrap();
        assert_eq!((p.usable, p.cpu_rm_carve(0x3_0000)), (0x3_0001, 0x3_0001));
        assert_eq!(p.total(0, 0x3_0000, 0), 0);

        let above = [region(0, 0x4_0000, 0, 0)];
        let p = PmaRegions::of(&above).unwrap();
        assert_eq!(p.cpu_rm_carve(0x3_0000), 0x3_0001);
        assert_eq!(reserved_heap(0xf001, 0, 0), 0x1_0000);
        assert_eq!(p.total(0, 0x3_0000, 0), 0);

        // Region too small or unprotected absent -> 0 carve.
        let small = [region(0, 0xffff, 0, 0)];
        assert_eq!(PmaRegions::of(&small).unwrap().cpu_rm_carve(0x3_0000), 0);
        let mut prot = [region(0, 0x3f_ffff, 0, 0)];
        prot[0].protected = true;
        assert_eq!(PmaRegions::of(&prot).unwrap().cpu_rm_carve(0x3_0000), 0);
    }

    #[test]
    fn turing_580_total_and_client_cap_match_stock_tu102_and_tu117() {
        // TU102 Quadro RTX 6000 (10de:1e30) under stock 580.178.04:
        // GSP-RM heap 0x8f40000..=0x5f3b6ffff -> CUDA total 25,188,630,528 B.
        let usable = 0x5_f3b6_ffffu64 - 0x8f4_0000 + 1;
        assert_eq!(usable, 0x5_eac3_0000);
        assert_eq!(cpu_rm_reserved(true, false), 0x3_0000);
        assert_eq!(
            reserved_heap_turing(usable - 0x3_0000, TURING_ACCESS_MAP),
            0xd64_0000
        );
        let total = turing_total_from_usable(usable, true);
        assert_eq!(total, 25_188_630_528);

        // TU117: usable 0xf2ef0000 -> stock total 3,895,132,160 B.
        assert_eq!(
            reserved_heap_turing(0xf2ef_0000 - 0x3_0000, TURING_ACCESS_MAP),
            0xac1_0000
        );
        assert_eq!(turing_total_from_usable(0xf2ef_0000, true), 3_895_132_160);

        // Headless path (no 64 KiB display instance memory).
        assert_eq!(cpu_rm_reserved(false, false), 0x2_0000);
        assert_eq!(
            turing_total_from_usable(usable, false),
            usable - 0x2_0000 - reserved_heap_turing(usable - 0x2_0000, TURING_ACCESS_MAP)
        );
        assert_eq!(turing_total_from_usable(0x3_0000, true), 0);

        // Client heap extent capping.
        let base = 0x8f4_0000u64;
        let old_last = 0x5_ec3f_ffffu64;
        let capped = cap_client_extent(base, old_last, total);
        assert_eq!(capped, base + total - 1);
        assert_eq!(capped - base + 1, total);
        assert!(capped < old_last);
        assert_eq!(cap_client_extent(base, old_last, 0), old_last);
        assert_eq!(
            cap_client_extent(base, old_last, old_last - base + 1),
            old_last
        );
        assert_eq!(cap_client_extent(base, old_last, u64::MAX), old_last);
        // Full u64 range does not overflow.
        assert_eq!(cap_client_extent(0, u64::MAX, 0x1000), 0xfff);
    }

    #[test]
    fn turing_580_single_region_reply_carve_and_vram_limits() {
        let base = 0x8f4_0000u64;
        let limit = 0x5_f3b6_ffffu64;
        let usable = limit - base + 1;
        let total = turing_total_from_usable(usable, true);
        assert_eq!(total, 25_188_630_528);

        let pma = PmaRegions::single_region(base, limit).unwrap();
        assert_eq!(
            pma,
            PmaRegions {
                usable,
                last: usable,
                last_top: limit + 1,
                largest_other: 0,
            }
        );
        assert_eq!(PmaRegions::single_region(base, base), None);
        assert_eq!(PmaRegions::single_region(base, base - 1), None);
        assert_eq!(PmaRegions::single_region(base, u64::MAX), None);

        let raw_reply = || {
            let mut raw = [0u8; FB_REGION_INFO_PARAMS_BYTES];
            wr_u32(&mut raw, 0, 1);
            wr_u64(&mut raw, 8, base);
            wr_u64(&mut raw, 0x10, limit);
            wr_u32(&mut raw, 0x20, 12);
            raw[0x24..=0x25].fill(1);
            raw
        };
        let stock_region = 0x5_e64f_ffffu64;
        let client_last = cap_client_extent(base, limit, total);
        assert_eq!(client_last, stock_region);

        let mut raw = raw_reply();
        pma.patch_single_region_reply(&mut raw, total, client_last);
        assert_eq!(rd_u64(&raw, 0x10), stock_region);
        assert_eq!(rd_u64(&raw, 0x10) - base + 1, total);

        // Bottom-placed internal pool reaching into the carve keeps raw GSP bounds.
        let mut bottom = raw_reply();
        pma.patch_single_region_reply(&mut bottom, total, stock_region + 1);
        assert_eq!(bottom, raw_reply());

        // Replies with numRegions != 1, reserved != 0, protected != 0, wrong base, or wrong len stay unchanged.
        for (off, bytes) in [
            (0usize, [2u8, 0, 0, 0].as_slice()),
            (0x18usize, [1, 0, 0, 0, 0, 0, 0, 0].as_slice()),
            (0x26usize, [1].as_slice()),
        ] {
            let mut other = raw_reply();
            other[off..off + bytes.len()].copy_from_slice(bytes);
            let unmodified = other;
            pma.patch_single_region_reply(&mut other, total, client_last);
            assert_eq!(other, unmodified);
        }
        let mut wrong_base = raw_reply();
        wr_u64(&mut wrong_base, 8, base + 0x2_0000);
        let unmodified = wrong_base;
        pma.patch_single_region_reply(&mut wrong_base, total, client_last);
        assert_eq!(wrong_base, unmodified);
        let mut zero_total = raw_reply();
        pma.patch_single_region_reply(&mut zero_total, 0, client_last);
        assert_eq!(zero_total, raw_reply());
        let mut short = [0u8; 0x30];
        let short_orig = short;
        pma.patch_single_region_reply(&mut short, total, client_last);
        assert_eq!(short, short_orig);

        // VRAM limit alignment: carving with min(total, vram_limit) matches HEAP_SIZE.
        for vram_limit in [8u64 << 30, 12u64 << 30, 16u64 << 30, total, 24u64 << 30] {
            let pma_eff = total.min(vram_limit);
            let lim_client_last = client_last.min(base + vram_limit - 1);
            let mut patched = raw_reply();
            pma.patch_single_region_reply(&mut patched, pma_eff, lim_client_last);
            assert_eq!(rd_u64(&patched, 0x10) - base + 1, pma_eff);
        }
    }

    #[test]
    fn turing_580_bar1_avail_stats_and_fb_info_v2_patch_match_stock() {
        // Stock 580.178.04 on Quadro RTX 6000 (10de:1e30, 256 MiB BAR1):
        // BAR1_SIZE = 262,144 KiB, BAR1_AVAIL_SIZE (0x1d) = 259,456 KiB,
        // BAR1_MAX_CONTIGUOUS_AVAIL (0x1f) = 259,392 KiB.
        let (avail, max_contig) = turing_580_bar1_avail_stats(256 * MIB);
        assert_eq!((avail, max_contig), (259_456u64 << 10, 259_392u64 << 10));

        let mut fb = [0u8; 4 + 3 * 8];
        wr_u32(&mut fb, 0, 3);
        wr_u32(&mut fb, 4, 0x05);
        wr_u32(&mut fb, 8, 262_144);
        wr_u32(&mut fb, 12, FB_INFO_INDEX_BAR1_AVAIL_SIZE);
        wr_u32(&mut fb, 16, 262_144);
        wr_u32(&mut fb, 20, FB_INFO_INDEX_BAR1_MAX_CONTIGUOUS_AVAIL_SIZE);
        wr_u32(&mut fb, 24, 262_144);

        patch_fb_info_v2_bar1_avail(&mut fb, avail, max_contig);
        assert_eq!(rd_u32(&fb, 8), 262_144); // BAR1_SIZE untouched
        assert_eq!(rd_u32(&fb, 16), 259_456); // BAR1_AVAIL_SIZE
        assert_eq!(rd_u32(&fb, 24), 259_392); // BAR1_MAX_CONTIGUOUS_AVAIL_SIZE

        // Below 1 MiB aperture uses the 32 GiB fallback aperture.
        assert_eq!(
            turing_580_bar1_avail_stats(0),
            ((0x200_0000u64 - 2_688) << 10, (0x200_0000u64 - 2_752) << 10)
        );
        // Oversized count / tiny buffer do not panic.
        let mut tiny = [0u8; 2];
        patch_fb_info_v2_bar1_avail(&mut tiny, avail, max_contig);
        let mut truncated = [0u8; 12];
        wr_u32(&mut truncated, 0, 99);
        wr_u32(&mut truncated, 4, FB_INFO_INDEX_BAR1_AVAIL_SIZE);
        patch_fb_info_v2_bar1_avail(&mut truncated, avail, max_contig);
        assert_eq!(rd_u32(&truncated, 8), 259_456);
    }
}

#[cfg(test)]
#[path = "fb_heap_gmc_tests.rs"]
mod gmc_tests;
