//! Private, contiguous mappings under the execution manager lock.
//!
//! 621.47 releases the image of a context with the context, not with the
//! address space: 1419252f0 (and 141993240 for the record at context
//! `+338h`) detaches the image (14198d890) and calls 141924760, which
//! gives the allocation back in three steps, `DxgkCbDestroyContextAllocation`
//! (400a9710, interface `+0C0h`) for record `+18h`, the opened allocation
//! (1418d9a70) for `+10h` and the allocation itself (1418d5a20) for `+8`.
//! The address range is then free for the next context.
//!
//! Here the ranges are fixed per slot and the pages are our own. After a
//! confirmed release of the channel the entries of its slot are written
//! invalid, and the pages and the slot are given back once the translation
//! invalidate has completed. Until then, and when the release itself is
//! not confirmed, the slot and its pages stay with the old owner.
use super::{
    encode_dual_pde0_v3, fence, gr_page_entry, gr_vram_page_entry, Aperture, DmaAllocation,
    ExAllocatePool2, ExFreePoolWithTag, HwChannel, HwVaSpace, Ordering, AUX_VA_COUNT,
    DEFAULT_DMA_MAX_PHYS, GR0_SIBLING_COUNT, K4, KMD_GR_VA_BASE, KMD_SIB_SLOT_STRIDE,
    KMD_SIB_VA_BASE, KMD_WINDOW_END, KMD_ZCULL_VA_BASE, KMD_ZCULL_VA_END, NVWIN_POOL_TAG,
    POOL_FLAG_NON_PAGED,
};
use core::{ptr, ptr::NonNull};

// One reservation per primary VA slot, allocated before the first PTE.
// No allocation is allowed to fail at the point of ownership transfer.
struct Backing {
    queue: [Option<DmaAllocation>; 3],
    context: [Option<DmaAllocation>; 2],
    members: [[Option<DmaAllocation>; 3]; GR0_SIBLING_COUNT],
    /// Auxiliary range of each member, plus one. Zero: none.
    auxiliary: [u16; GR0_SIBLING_COUNT],
    /// The entries of the slot are invalid, the invalidate is outstanding.
    withdrawn: bool,
}

// HwExecManager is zero-initialized. Keep None as the null pointer.
#[repr(transparent)]
pub(super) struct Reservation(NonNull<Backing>);

impl Reservation {
    #[inline(never)]
    pub(super) fn new() -> Option<Self> {
        // Allocate off the kernel stack. Initialize each Option in place
        // without relying on a specific representation of None.
        let raw =
            unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size_of::<Backing>(), NVWIN_POOL_TAG) };
        let ptr = NonNull::new(raw.cast::<Backing>())?;
        unsafe {
            let p = ptr.as_ptr();
            ptr::addr_of_mut!((*p).queue).write([const { None }; 3]);
            ptr::addr_of_mut!((*p).context).write([None, None]);
            let members = ptr::addr_of_mut!((*p).members).cast::<[Option<DmaAllocation>; 3]>();
            for i in 0..GR0_SIBLING_COUNT {
                members.add(i).write([const { None }; 3]);
            }
            ptr::addr_of_mut!((*p).auxiliary).write([0; GR0_SIBLING_COUNT]);
            ptr::addr_of_mut!((*p).withdrawn).write(false);
        }
        Some(Self(ptr))
    }

    /// Member `member` of the group has its queue in auxiliary range `slot`.
    pub(super) fn note_auxiliary(&mut self, member: usize, slot: usize) {
        let b = unsafe { self.0.as_mut() };
        if let (Some(entry), true) = (b.auxiliary.get_mut(member), slot < AUX_VA_COUNT) {
            *entry = slot as u16 + 1;
        }
    }

    pub(super) fn withdrawn(&self) -> bool {
        unsafe { self.0.as_ref() }.withdrawn
    }

    #[inline(never)]
    pub(super) fn retain(&mut self, ch: &mut HwChannel) {
        // Only the channel that reserved this slot can reach it. No
        // subsequent channel can claim the slot in the same directory.
        let b = unsafe { self.0.as_mut() };
        b.queue[0] = ch.gpfifo_dma.take();
        b.queue[1] = ch.fence_pb_dma.take();
        b.queue[2] = ch.sem_dma.take();
        b.context[0] = ch.main_ctx_dma.take();
        b.context[1] = ch.patch_ctx_dma.take();
        for (dst, src) in b.members.iter_mut().zip(&mut ch.siblings) {
            dst[0] = src.gpfifo_dma.take();
            dst[1] = src.fence_pb_dma.take();
            dst[2] = src.sem_dma.take();
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        unsafe {
            ptr::drop_in_place(self.0.as_ptr());
            ExFreePoolWithTag(self.0.as_ptr().cast(), NVWIN_POOL_TAG);
        }
    }
}

/// A single contiguous, page-aligned extent. All address and encoding
/// checks precede publication. A span never crosses a protection boundary.
pub(super) struct Span {
    start: u64,
    end: u64,
    first: u64,
}

impl Span {
    pub(super) fn dma(start: u64, dma: &DmaAllocation) -> Option<Self> {
        Self::new(start, dma.phys_addr(), dma.size())
    }

    pub(super) fn vram(start: u64, phys: u64, bytes: usize) -> Option<Self> {
        let len = bytes as u64;
        let end = start.checked_add(len)?;
        if len == 0
            || (start | len) & (K4 - 1) != 0
            || phys == 0
            || start < KMD_GR_VA_BASE
            || (end > KMD_SIB_VA_BASE && !(start >= KMD_ZCULL_VA_BASE && end <= KMD_ZCULL_VA_END))
        {
            return None;
        }
        let first = gr_vram_page_entry(phys)?;
        let last = len - K4;
        if first.checked_add(last)? != gr_vram_page_entry(phys.checked_add(last)?)? {
            return None;
        }
        Some(Self { start, end, first })
    }

    pub(super) fn new(start: u64, phys: u64, bytes: usize) -> Option<Self> {
        let len = bytes as u64;
        let end = start.checked_add(len)?;
        if len == 0
            || (start | len) & (K4 - 1) != 0
            || phys == 0
            || start < KMD_GR_VA_BASE
            || end > KMD_WINDOW_END
            || start < KMD_SIB_VA_BASE && end > KMD_SIB_VA_BASE
        {
            return None;
        }
        // ZCull images are context pages in their own window. A span may
        // not straddle either edge of it.
        let zcull = start >= KMD_ZCULL_VA_BASE && end <= KMD_ZCULL_VA_END;
        if !zcull && start < KMD_ZCULL_VA_END && end > KMD_ZCULL_VA_BASE {
            return None;
        }
        let context = start < KMD_SIB_VA_BASE || zcull;
        let first = gr_page_entry(phys, context)?;
        let last = len - K4;
        // Ver3 encodes the page address in bits 51:12. Only those bits
        // change within the checked run.
        if first.checked_add(last)? != gr_page_entry(phys.checked_add(last)?, context)? {
            return None;
        }
        Some(Self { start, end, first })
    }
}

/// Verify both halves before populating a leaf or claiming its parent.
/// A missing software page is only free when the directory still has
/// the invalid pair written by get_or_create_vaspace.
pub(super) fn check_parent(
    pd: &DmaAllocation,
    slot: usize,
    table: Option<&DmaAllocation>,
) -> Option<()> {
    if slot >= pd.size() / 16 {
        return None;
    }
    let expected = encode_dual_pde0_v3(
        None,
        table.map(|t| (t.phys_addr(), Aperture::SystemCoherent, true)),
    )
    .ok()?;
    let actual = unsafe {
        let p = pd.as_ptr().cast::<u64>().add(2 * slot);
        [p.read_volatile(), p.add(1).read_volatile()]
    };
    (actual == expected).then_some(())
}

impl HwVaSpace {
    pub(super) fn next_auxiliary(&self) -> Option<(usize, u64)> {
        for (i, &word) in self.auxiliary.iter().enumerate() {
            if word != u64::MAX {
                let slot = i * 64 + word.trailing_ones() as usize;
                return (slot < AUX_VA_COUNT)
                    .then_some((slot, KMD_SIB_VA_BASE + slot as u64 * KMD_SIB_SLOT_STRIDE));
            }
        }
        None
    }

    /// Prepare empty, directory-owned leaf tables. Leaving an empty
    /// table on a later error is safe. It contains no borrowed pages.
    #[inline(never)]
    unsafe fn prepare_table(&mut self, slot: usize) -> Option<()> {
        let table = self.kmd_gr_pts.get_mut(slot)?;
        let pd = self.kmd_pd0_dma.as_mut()?;
        check_parent(pd, slot, table.as_ref())?;
        if let Some(page) = table {
            return (page.size() >= K4 as usize).then_some(());
        }
        let page = unsafe { DmaAllocation::alloc_coherent(K4 as usize, DEFAULT_DMA_MAX_PHYS)? };
        let [lo, hi] = encode_dual_pde0_v3(
            None,
            Some((page.phys_addr(), Aperture::SystemCoherent, true)),
        )
        .ok()?;
        *table = Some(page);
        fence(Ordering::SeqCst);
        unsafe {
            let dst = pd.as_mut_ptr().cast::<u64>().add(2 * slot);
            dst.write_volatile(lo);
            dst.add(1).write_volatile(hi);
        }
        Some(())
    }

    /// Write the entries of `[start, start + len)` invalid. A range
    /// without a leaf table has none.
    fn clear_range(&mut self, start: u64, len: u64) {
        let Some(end) = start.checked_add(len) else {
            return;
        };
        if start < KMD_GR_VA_BASE || end > KMD_WINDOW_END || (start | len) & (K4 - 1) != 0 {
            return;
        }
        let mut va = start;
        while va < end {
            let slot = ((va - KMD_GR_VA_BASE) >> 21) as usize;
            let stop = end.min((va | 0x1f_ffff) + 1);
            if let Some(Some(table)) = self.kmd_gr_pts.get_mut(slot) {
                while va < stop {
                    let idx = ((va >> 12) & 511) as usize;
                    unsafe { table.as_mut_ptr().cast::<u64>().add(idx).write_volatile(0) };
                    va += K4;
                }
            }
            va = stop;
        }
    }

    /// Write every entry of private slot `slot` invalid: its queue, its
    /// fence and semaphore pages, its context images (`zcull` is the
    /// address and size of the third) and the queues of its members.
    /// The pages stay owned until `free_withdrawn`. Caller: no channel
    /// in use has this slot, and the release of the one that had it is
    /// confirmed. Returns whether the slot had mappings of its own.
    #[inline(never)]
    pub(super) fn withdraw_private(&mut self, slot: usize, zcull: Option<(u64, u64)>) -> bool {
        let auxiliary = match self.private.get_mut(slot) {
            Some(Some(r)) if !r.withdrawn() => {
                let b = unsafe { r.0.as_mut() };
                b.withdrawn = true;
                b.auxiliary
            }
            _ => return false,
        };
        self.clear_range(
            super::primary_gp_base(slot),
            super::GPFIFO_RING_BYTES as u64,
        );
        self.clear_range(super::private_pb_base(slot), 0x2_0000);
        self.clear_range(
            super::KMD_CH_GR_VA_BASE + slot as u64 * super::KMD_CH_GR_STRIDE,
            super::KMD_CH_GR_STRIDE,
        );
        if let Some((start, len)) = zcull {
            if start >= KMD_ZCULL_VA_BASE
                && start
                    .checked_add(len)
                    .is_some_and(|e| e <= KMD_ZCULL_VA_END)
            {
                self.clear_range(start, len);
            }
        }
        for aux in auxiliary {
            if let Some(i) = usize::from(aux).checked_sub(1) {
                self.clear_range(
                    KMD_SIB_VA_BASE + i as u64 * KMD_SIB_SLOT_STRIDE,
                    KMD_SIB_SLOT_STRIDE,
                );
            }
        }
        fence(Ordering::SeqCst);
        true
    }

    pub(super) fn withdrawn_pending(&self) -> bool {
        self.private.iter().flatten().any(Reservation::withdrawn)
    }

    /// The invalidate after `withdraw_private` has completed: free the
    /// pages and give the slots and auxiliary ranges back.
    #[inline(never)]
    pub(super) fn free_withdrawn(&mut self) -> usize {
        let mut freed = 0;
        for i in 0..self.private.len() {
            if !self.private[i].as_ref().is_some_and(Reservation::withdrawn) {
                continue;
            }
            if let Some(r) = self.private[i].take() {
                for aux in unsafe { r.0.as_ref() }.auxiliary {
                    if let Some(a) = usize::from(aux).checked_sub(1) {
                        self.auxiliary[a / 64] &= !(1u64 << (a % 64));
                    }
                }
                freed += 1;
            }
        }
        freed
    }

    /// First free range of the graphics preemption window.
    pub(super) fn gfxp_free(&self) -> Option<usize> {
        (0..super::GFXP_VA_SLOTS).find(|&i| self.gfxp_used & (1 << i) == 0)
    }

    /// Map video memory `[pa, pa + len)` at range `slot` of the graphics
    /// preemption window with the context encoding of `MAIN`. The window's
    /// directory and the leaf tables of the range are created on first use
    /// and stay with the address space. Nothing is published on failure
    /// except empty tables.
    #[inline(never)]
    pub(super) unsafe fn map_gfxp(&mut self, slot: usize, pa: u64, len: u64) -> Option<()> {
        use super::{encode_pde_v3, GFXP_SLOT_STRIDE, GFXP_SLOT_TABLES, GFXP_VA_SLOTS};
        if slot >= GFXP_VA_SLOTS
            || self.gfxp_used & (1 << slot) != 0
            || len == 0
            || len > GFXP_SLOT_STRIDE
            || (pa | len) & (K4 - 1) != 0
        {
            return None;
        }
        let last = gr_vram_page_entry(pa.checked_add(len - K4)?)?;
        let first = gr_vram_page_entry(pa)?;
        if first.checked_add(len - K4)? != last {
            return None;
        }
        if self.gfxp_pd0.is_none() {
            let mut pd0 =
                unsafe { DmaAllocation::alloc_coherent(K4 as usize, DEFAULT_DMA_MAX_PHYS)? };
            super::fill_invalid_pdes_4k(&mut pd0, true);
            let pde = encode_pde_v3(pd0.phys_addr(), Aperture::SystemCoherent, true).ok()?;
            let pd1 = self.kmd_pd1_dma.as_mut()?;
            fence(Ordering::SeqCst);
            unsafe {
                pd1.as_mut_ptr()
                    .cast::<u64>()
                    .add(super::KMD_GFXP_PD1_INDEX)
                    .write_volatile(pde)
            };
            self.gfxp_pd0 = Some(pd0);
        }
        if self.gfxp_pts[slot].is_none() {
            let tables = unsafe {
                DmaAllocation::alloc_coherent(GFXP_SLOT_TABLES * K4 as usize, DEFAULT_DMA_MAX_PHYS)?
            };
            // Every pair is encoded before the first one is published.
            let pair = |i: usize| {
                encode_dual_pde0_v3(
                    None,
                    Some((
                        tables.phys_addr() + i as u64 * K4,
                        Aperture::SystemCoherent,
                        true,
                    )),
                )
                .ok()
            };
            for i in 0..GFXP_SLOT_TABLES {
                pair(i)?;
            }
            let pd0 = self.gfxp_pd0.as_mut()?;
            fence(Ordering::SeqCst);
            for i in 0..GFXP_SLOT_TABLES {
                let [lo, hi] = pair(i)?;
                unsafe {
                    let dst = pd0
                        .as_mut_ptr()
                        .cast::<u64>()
                        .add(2 * (slot * GFXP_SLOT_TABLES + i));
                    dst.write_volatile(lo);
                    dst.add(1).write_volatile(hi);
                }
            }
            self.gfxp_pts[slot] = Some(tables);
        }
        let tables = self.gfxp_pts[slot].as_mut()?;
        let entries = tables.as_mut_ptr().cast::<u64>();
        for n in 0..len / K4 {
            unsafe { entries.add(n as usize).write_volatile(first + n * K4) };
        }
        fence(Ordering::SeqCst);
        self.gfxp_used |= 1 << slot;
        Some(())
    }

    /// Write every entry of range `slot` of the graphics preemption window
    /// invalid and give the range back. The caller invalidates.
    pub(super) fn unmap_gfxp(&mut self, slot: usize) {
        if let Some(Some(tables)) = self.gfxp_pts.get_mut(slot) {
            let entries = tables.as_mut_ptr().cast::<u64>();
            for n in 0..tables.size() / 8 {
                unsafe { entries.add(n).write_volatile(0) };
            }
            fence(Ordering::SeqCst);
        }
        if slot < super::GFXP_VA_SLOTS {
            self.gfxp_used &= !(1 << slot);
        }
    }

    /// Caller holds the execution lock and keeps all DMA owners alive
    /// after successful publication. Validate every destination in the
    /// group before writing the first entry, including across tables.
    #[inline(never)]
    pub(super) unsafe fn map_private(&mut self, spans: &[Span]) -> Option<()> {
        for (i, span) in spans.iter().enumerate() {
            if spans[..i]
                .iter()
                .any(|other| other.start < span.end && span.start < other.end)
            {
                return None;
            }
            let mut va = span.start;
            while va < span.end {
                let slot = ((va - KMD_GR_VA_BASE) >> 21) as usize;
                unsafe { self.prepare_table(slot)? };
                let table = self.kmd_gr_pts[slot].as_ref()?;
                let end = span.end.min((va | 0x1f_ffff) + 1);
                while va < end {
                    let idx = ((va >> 12) & 511) as usize;
                    if unsafe { table.as_ptr().cast::<u64>().add(idx).read_volatile() } != 0 {
                        return None;
                    }
                    va += K4;
                }
            }
        }
        for span in spans {
            let mut va = span.start;
            while va < span.end {
                let slot = ((va - KMD_GR_VA_BASE) >> 21) as usize;
                let idx = ((va >> 12) & 511) as usize;
                // All tables and indices were checked under the same lock.
                let page = self.kmd_gr_pts[slot].as_mut().unwrap();
                let entry = span.first + (va - span.start);
                unsafe {
                    page.as_mut_ptr()
                        .cast::<u64>()
                        .add(idx)
                        .write_volatile(entry)
                };
                va += K4;
            }
        }
        fence(Ordering::SeqCst);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_memory_windows_follow_the_board() {
        use super::super::{
            own_window, KMD_BAR1_FB_BASE, KMD_BAR1_FB_END, KMD_GFXP_FB_BASE, KMD_GFXP_FB_END,
            KMD_GR_FB_BASE, KMD_GR_FB_END, KMD_MAIN_FB_BASE, KMD_MAIN_FB_END, KMD_ZCULL_FB_BASE,
            KMD_ZCULL_FB_END,
        };
        use nv_win_core::segments::division;
        const MIB: u64 = 1 << 20;
        let windows = [
            (KMD_GR_FB_BASE, KMD_GR_FB_END),
            (KMD_ZCULL_FB_BASE, KMD_ZCULL_FB_END),
            (KMD_MAIN_FB_BASE, KMD_MAIN_FB_END),
            (KMD_BAR1_FB_BASE, KMD_BAR1_FB_END),
        ];
        // GB202, 32 GiB: every address stays.
        for (base, end) in windows
            .into_iter()
            .chain([(KMD_GFXP_FB_BASE, KMD_GFXP_FB_END)])
        {
            assert_eq!(own_window(base, end, 0x7_f5f0_0000), (base, end));
        }
        // 16 GiB and 24 GiB: whole windows, side by side, inside the part.
        for fb in [16303 * MIB, 24467 * MIB] {
            let part = division(fb);
            let mut next = part.own;
            for (base, end) in windows {
                let window = own_window(base, end, fb);
                assert_eq!(window, (next, next + (end - base)));
                assert_eq!(window.0 & 0x3f_ffff, 0);
                next = window.1;
            }
            assert_eq!(next, part.end);
            // No room behind them: the preemption buffers must not reach
            // into the memory of the firmware.
            let (base, end) = own_window(KMD_GFXP_FB_BASE, KMD_GFXP_FB_END, fb);
            assert!(base >= end);
        }
        // Nothing reported: no window at all.
        let (base, end) = own_window(KMD_MAIN_FB_BASE, KMD_MAIN_FB_END, 0);
        assert!(base >= end);
    }

    #[test]
    fn private_spans_validate_both_endpoints_and_protection() {
        let last_pa = (1u64 << 52) - K4;
        for (start, phys, size) in [
            (KMD_GR_VA_BASE - K4, K4, 4096),
            (KMD_GR_VA_BASE + 1, K4, 4096),
            (KMD_GR_VA_BASE, 0, 4096),
            (KMD_GR_VA_BASE, K4 + 1, 4096),
            (KMD_GR_VA_BASE, K4, 0),
            (KMD_GR_VA_BASE, K4, 4097),
            (KMD_GR_VA_BASE, last_pa, 8192),
            (KMD_SIB_VA_BASE - K4, K4, 8192),
            (KMD_WINDOW_END - K4, K4, 8192),
            (u64::MAX - K4 + 1, K4, 4096),
        ] {
            assert!(Span::new(start, phys, size).is_none());
        }
        for (start, flags) in [
            (KMD_GR_VA_BASE, 0x695),
            (KMD_SIB_VA_BASE - K4, 0x695),
            (KMD_SIB_VA_BASE, 0x68d),
            (KMD_WINDOW_END - K4, 0x68d),
        ] {
            let span = Span::new(start, last_pa, 4096).unwrap();
            assert_eq!(
                (span.start, span.end, span.first),
                (start, start + K4, last_pa | flags)
            );
        }
        // ZCull images take the context encoding inside their own window
        // and may not straddle either edge of it.
        for (start, flags) in [
            (KMD_ZCULL_VA_BASE - K4, 0x68d),
            (KMD_ZCULL_VA_BASE, 0x695),
            (KMD_ZCULL_VA_END - K4, 0x695),
            (KMD_ZCULL_VA_END, 0x68d),
        ] {
            let span = Span::new(start, last_pa, 4096).unwrap();
            assert_eq!(span.first, last_pa | flags);
        }
        for start in [KMD_ZCULL_VA_BASE - K4, KMD_ZCULL_VA_END - K4] {
            assert!(Span::new(start, K4, 8192).is_none());
        }
        let vram = Span::vram(KMD_GR_VA_BASE, 0x7_8000_0000, 4096).unwrap();
        assert_eq!(
            (vram.start, vram.end, vram.first),
            (KMD_GR_VA_BASE, KMD_GR_VA_BASE + K4, 0x7_8000_0691)
        );
        // Video-memory spans end at the sibling window, except inside
        // the ZCull window.
        let zcull = Span::vram(KMD_ZCULL_VA_BASE, 0x7_8400_0000, 8192).unwrap();
        assert_eq!(zcull.first, 0x7_8400_0691);
        assert!(Span::vram(KMD_SIB_VA_BASE, 0x7_8400_0000, 4096).is_none());
        assert!(Span::vram(KMD_ZCULL_VA_BASE - K4, 0x7_8400_0000, 8192).is_none());
        assert!(Span::vram(KMD_ZCULL_VA_END - K4, 0x7_8400_0000, 8192).is_none());
    }
}
