//! BAR1 address space and the CPU host aperture of the local segment.
//!
//! 621.47 `nvlddmkm.sys`: the host RM creates the BAR1 address space over
//! `[0, BAR1 length)` (14065de30), writes its instance block (1403348f0,
//! 14085efd0) and binds it through `NV_VIRTUAL_FUNCTION_PRIV` `+0F60h` /
//! `+0F64h` (140a384e0). No RPC to GSP-RM takes part. The WDDM layer
//! reserves one range of it (1419a2a30), publishes that range as the
//! segment's `DXGK_CPUHOSTAPERTURE` (1419a92b0, 1419c3110) and fills it
//! from `DxgkDdiMapCpuHostAperture` (1419a41e0) and
//! `DxgkDdiUnmapCpuHostAperture` (1419a9ac0) with control `0080_1802`.
//! Stock keeps the instance block in its reserved video memory
//! (1406f9960) and reaches video memory without BAR1 through the BAR0
//! window (14065eee0).
//!
//! Different from stock: this driver does not write an instance block or
//! the bind registers. GSP-RM leaves BAR1 bound to an instance block with
//! the same words stock writes, over a root directory at the
//! `bar1PdeBase` of its static info whose tree maps nothing (read on the
//! card under build 20.0.16.2526). The directories and tables of this
//! driver live in video memory above the VidMm segment, are written
//! through the BAR0 window and are put under entry 0 of that root; the
//! entry the firmware had there is put back at stop. Builds 2521..2523
//! bound an instance block and tables in system memory instead and lost
//! the engine. Every table is written at start, so the two DDIs only
//! store entries.

use core::ptr;
use core::sync::atomic::{fence, Ordering};

use nv_win_core::gpu::MmioAccess;
use nv_win_core::mmu::bar1 as fmt;
use nv_win_core::mmu::host_aperture;
use nv_win_core::mmu::window;
use nv_win_core::segments::HostAperture;

use crate::klog;

/// 32 GiB of BAR1 in 512 MiB directory entries. A larger BAR is covered
/// up to here.
pub const MAX_CHUNKS: usize = 64;
/// 14018ea70 supplies the kind when the fill carries none. The WDDM path
/// never sets flag bit 30: 1419a4565..1419a458b requires the allocation's
/// `+190h` virtual to return 1, and 1400a6460 never returns 1. Video
/// memory without a compression kind is kind 6 throughout this driver.
const KIND_GENERIC: u8 = 6;
/// Entries stored per window access.
const BATCH: usize = 32;

pub struct Bar1 {
    /// Directories and tables in video memory.
    tables: Option<fmt::Tables>,
    /// Root directory of the bound instance block, and what its entry 0
    /// held before this driver replaced it.
    root: u64,
    root_saved: u64,
    physical: u64,
    /// Bytes of BAR1 the tables cover.
    span: u64,
    /// The host aperture is `[0, aperture)`; the rest up to `span` is the
    /// driver's own window.
    aperture: u64,
    /// Root entry 0 names this driver's directories.
    bound: bool,
    /// [`Self::probe`] saw the same bytes through BAR1 and through the
    /// BAR0 window, so the tables are the ones the hardware walks.
    usable: bool,
    /// The segment publishes the host aperture.
    publish: bool,
    /// 64 KiB pages of the window that currently hold entries.
    window_pages: u32,
}

/// Read, or write and read back, one qword of BAR1 at CPU address `cpu`.
///
/// # Safety
/// PASSIVE_LEVEL; `cpu` is a 4 KiB aligned address inside BAR1.
unsafe fn qword(cpu: u64, write: Option<u64>) -> Option<u64> {
    let map = unsafe { crate::nt::MmMapIoSpaceEx(cpu, 0x1000, crate::nt::PAGE_READWRITE) };
    if map.is_null() {
        return None;
    }
    let p = map.cast::<u64>();
    if let Some(v) = write {
        // SAFETY: the mapping covers one page.
        unsafe { ptr::write_volatile(p, v) };
        fence(Ordering::SeqCst);
    }
    // SAFETY: as above.
    let v = unsafe { ptr::read_volatile(p) };
    unsafe { crate::nt::MmUnmapIoSpace(map, 0x1000) };
    Some(v)
}

/// One qword of video memory through the BAR0 window.
fn peek(bar0: &mut impl MmioAccess, fb: u64) -> Option<u64> {
    let mut w = [0u32; 2];
    window::read32s(bar0, fb, &mut w).ok()?;
    Some(u64::from(w[0]) | (u64::from(w[1]) << 32))
}

fn poke(bar0: &mut impl MmioAccess, fb: u64, value: u64) -> bool {
    window::write32s(bar0, fb, &[value as u32, (value >> 32) as u32]).is_ok()
}

/// Store and read back.
fn put_checked(bar0: &mut impl MmioAccess, fb: u64, value: u64) -> bool {
    poke(bar0, fb, value) && peek(bar0, fb) == Some(value)
}

impl Bar1 {
    pub const fn new() -> Self {
        Self {
            tables: None,
            root: 0,
            root_saved: 0,
            physical: 0,
            span: 0,
            aperture: 0,
            bound: false,
            usable: false,
            publish: false,
            window_pages: 0,
        }
    }

    /// Root entry 0 names this driver's tables.
    pub fn bound(&self) -> bool {
        self.bound
    }

    /// The driver window reaches video memory.
    pub fn usable(&self) -> bool {
        self.usable
    }

    /// The host fixture maps every BAR1 access onto fresh pool, which
    /// cannot answer [`Self::probe`]. Its tests take an address space of
    /// `bytes` with tables at `tables_fb` as proven.
    #[cfg(test)]
    pub fn proven(physical: u64, bytes: u64, tables_fb: u64) -> Self {
        let (span, chunks) = Self::geometry(bytes).unwrap();
        let aperture =
            host_aperture::aperture_bytes(span, false, false).unwrap() & !(fmt::BIG_PAGE - 1);
        Self {
            tables: fmt::Tables::new(tables_fb, chunks),
            physical,
            span,
            aperture,
            bound: true,
            usable: true,
            ..Self::new()
        }
    }

    /// The segment's `DXGK_CPUHOSTAPERTURE`, once the address space is
    /// proven. 1419a2e44..1419a2e60: CPU address of the range and its
    /// length in 64 KiB units.
    pub fn host_aperture(&self) -> Option<HostAperture> {
        (self.usable && self.publish && self.aperture != 0).then_some(HostAperture {
            physical: self.physical,
            pages: (self.aperture >> 16) as u32,
        })
    }

    /// Video memory the tables of a BAR1 of `bytes` occupy from `base`.
    pub fn table_bytes(base: u64, bytes: u64) -> Option<u64> {
        let (_, chunks) = Self::geometry(bytes)?;
        Some(fmt::Tables::new(base, chunks)?.bytes())
    }

    fn geometry(bytes: u64) -> Option<(u64, usize)> {
        let span = bytes.min(MAX_CHUNKS as u64 * fmt::CHUNK_BYTES) & !0x1f_ffff;
        (span != 0).then(|| (span, span.div_ceil(fmt::CHUNK_BYTES) as usize))
    }

    /// Write the tables into video memory at `tables_fb`, put them under
    /// the root GSP-RM bound and prove them. False leaves BAR1 as the
    /// firmware bound it and the segment without a host aperture.
    ///
    /// # Safety
    /// PASSIVE_LEVEL, with the device started, `bar0` mapped, GSP-RM
    /// running, and `[tables_fb, tables_fb + table_bytes)` and
    /// `[scratch_fb, scratch_fb + 128 KiB)` video memory nothing else
    /// uses. The caller holds the BAR1 mutex or runs before any other
    /// user exists.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn start(
        &mut self,
        bar0: &mut impl MmioAccess,
        physical: u64,
        bytes: u64,
        tables_fb: u64,
        firmware_root: u64,
        scratch_fb: u64,
        publish: bool,
    ) -> bool {
        if self.bound {
            return self.usable;
        }
        let Some((span, chunks)) = Self::geometry(bytes) else {
            return false;
        };
        // Capability 24h, which would widen the reserve to a quarter of
        // BAR1 (1418bf7b8), depends on a query that is not derived. It is
        // taken as clear. One adapter.
        let Some(aperture) = host_aperture::aperture_bytes(span, false, false) else {
            return false;
        };
        let aperture = aperture & !(fmt::BIG_PAGE - 1);
        let Some(tables) = fmt::Tables::new(tables_fb, chunks) else {
            return false;
        };
        if physical == 0 || aperture >= span {
            return false;
        }
        // What is bound: the block registers, the instance words and the
        // root they name.
        let low = bar0.read32(fmt::BAR1_BLOCK_LOW);
        let high = bar0.read32(fmt::BAR1_BLOCK_HIGH);
        let mut words = [0u32; 4];
        let instance = fmt::block_instance(low, high);
        let read = instance.is_some_and(|at| {
            window::read32s(bar0, at + fmt::INSTANCE_PDB_LO as u64, &mut words).is_ok()
        });
        let root = fmt::instance_root(words[0], words[1]);
        klog::record(
            b"Bar1Pre",
            u64::from(low) | (u64::from(high) << 32),
            u64::from(words[0]) | (u64::from(words[1]) << 32),
            u64::from(words[3]),
            firmware_root,
        );
        let Some(root) = root else { return false };
        if !read || root != firmware_root || root == 0 || words[3] != fmt::INSTANCE_MAGIC_VALUE {
            return false;
        }
        let Some(saved) = peek(bar0, root) else {
            return false;
        };
        if !self.build(bar0, tables) {
            klog::record(b"Bar1BuildBad", tables.base, tables.bytes(), 0, 0);
            return false;
        }
        let Ok(entry) = fmt::directory_entry(tables.pd3()) else {
            return false;
        };
        self.tables = Some(tables);
        self.root = root;
        self.root_saved = saved;
        self.physical = physical;
        self.span = span;
        self.aperture = aperture;
        crate::hw_exec::flush_tlb_gb202(bar0);
        let hooked = put_checked(bar0, root, entry);
        crate::hw_exec::flush_tlb_gb202(bar0);
        klog::record(b"Bar1Root", root, saved, entry, u64::from(hooked));
        if !hooked {
            let _ = poke(bar0, root, saved);
            crate::hw_exec::flush_tlb_gb202(bar0);
            self.release();
            return false;
        }
        self.bound = true;
        self.usable = unsafe { self.probe(bar0, scratch_fb) };
        self.publish = publish;
        if !self.usable {
            self.stop(bar0);
        }
        self.usable
    }

    /// Prove the tables translate, with every step checked against the
    /// BAR0 window: two neighbouring 64 KiB pages of video memory at `fb`
    /// are mapped at the start of the driver window; a pattern written
    /// through the BAR0 window must be read through BAR1, and one written
    /// through BAR1 must be read through the BAR0 window, in different
    /// pages. Both qwords are left zero.
    ///
    /// # Safety
    /// PASSIVE_LEVEL, bound, no other user of the window.
    #[inline(never)]
    unsafe fn probe(&mut self, bar0: &mut impl MmioAccess, fb: u64) -> bool {
        const A: u64 = 0x1bad_cafe_5a5a_0001;
        const B: u64 = 0x2bad_cafe_a5a5_0002;
        let cpu = self.physical + self.aperture;
        if fb & (fmt::BIG_PAGE - 1) != 0 || !self.put(bar0, self.aperture, 2, Some(fb)) {
            return false;
        }
        crate::hw_exec::flush_tlb_gb202(bar0);
        // Read before any write through BAR1.
        let seeded = poke(bar0, fb, A);
        let a = unsafe { qword(cpu, None) };
        let mut b = None;
        let mut through = None;
        if seeded && a == Some(A) {
            b = unsafe { qword(cpu + fmt::BIG_PAGE, Some(B)) };
            through = peek(bar0, fb + fmt::BIG_PAGE);
            let _ = unsafe { qword(cpu + fmt::BIG_PAGE, Some(0)) };
        }
        let _ = poke(bar0, fb, 0);
        let _ = self.put(bar0, self.aperture, 2, None);
        crate::hw_exec::flush_tlb_gb202(bar0);
        let pass = seeded && a == Some(A) && b == Some(B) && through == Some(B);
        klog::record(
            if pass { b"Bar1TestOk" } else { b"Bar1TestBad" },
            a.unwrap_or(u64::MAX),
            b.unwrap_or(u64::MAX),
            through.unwrap_or(u64::MAX),
            u64::from(seeded),
        );
        pass
    }

    /// Zero the tables and chain PD3 -> PD2 -> PD1 -> PD0 -> big tables.
    #[inline(never)]
    fn build(&mut self, bar0: &mut impl MmioAccess, t: fmt::Tables) -> bool {
        if window::fill64(bar0, t.base, (t.bytes() / 8) as usize, 0).is_err() {
            return false;
        }
        let (Ok(to_pd2), Ok(to_pd1)) =
            (fmt::directory_entry(t.pd2()), fmt::directory_entry(t.pd1()))
        else {
            return false;
        };
        if !put_checked(bar0, t.pd3(), to_pd2) || !put_checked(bar0, t.pd2(), to_pd1) {
            return false;
        }
        let mut c = 0usize;
        while c < t.chunks {
            let mut i = 0usize;
            while i < 256 {
                let Ok(pair) = fmt::pd0_entry(t.big(c), i) else {
                    return false;
                };
                // The second half stays zero from the fill.
                if !poke(bar0, t.pd0(c) + (i as u64) * 16, pair[0]) {
                    return false;
                }
                i += 1;
            }
            let Ok(entry) = fmt::directory_entry(t.pd0(c)) else {
                return false;
            };
            if !put_checked(bar0, t.pd1() + (c as u64) * 8, entry)
                || peek(bar0, t.pd0(c) + 255 * 16)
                    != fmt::pd0_entry(t.big(c), 255).ok().map(|p| p[0])
            {
                return false;
            }
            c += 1;
        }
        true
    }

    fn release(&mut self) {
        self.tables = None;
        self.root = 0;
        self.root_saved = 0;
        self.physical = 0;
        self.span = 0;
        self.aperture = 0;
        self.bound = false;
        self.usable = false;
        self.publish = false;
        self.window_pages = 0;
    }

    /// Store entries for `pages` 64 KiB pages from address `va`: video
    /// memory from `fb`, or invalid.
    fn put(&mut self, bar0: &mut impl MmioAccess, va: u64, pages: u64, fb: Option<u64>) -> bool {
        let Some(tables) = self.tables else {
            return false;
        };
        // Checked: `pages` at or above 2^48 must not wrap past the bound.
        if pages
            .checked_mul(fmt::BIG_PAGE)
            .and_then(|bytes| va.checked_add(bytes))
            .is_none_or(|end| end > self.span)
        {
            return false;
        }
        let mut done = 0u64;
        while done < pages {
            // Below `span` by the check above.
            let at = va + done * fmt::BIG_PAGE;
            let Some(slot) = fmt::slot(at) else {
                return false;
            };
            let Some(entry) = tables.entry(slot) else {
                return false;
            };
            // A batch stays inside one chunk's table.
            let room = (fmt::BIG_TABLE_BYTES / 8 - slot.entry) as u64;
            let n = (pages - done).min(BATCH as u64).min(room) as usize;
            let mut words = [0u32; BATCH * 2];
            let mut i = 0usize;
            while i < n {
                let value = match fb {
                    Some(base) => {
                        let Some(fb) = base.checked_add((done + i as u64) * fmt::BIG_PAGE) else {
                            return false;
                        };
                        match fmt::video_entry(fb, KIND_GENERIC) {
                            Ok(v) => v,
                            Err(_) => return false,
                        }
                    }
                    None => 0,
                };
                words[i * 2] = value as u32;
                words[i * 2 + 1] = (value >> 32) as u32;
                i += 1;
            }
            if window::write32s(bar0, entry, &words[..n * 2]).is_err() {
                return false;
            }
            done += n as u64;
        }
        fence(Ordering::SeqCst);
        true
    }

    /// One run of `DxgkDdiMapCpuHostAperture`: `pages` 64 KiB pages from
    /// aperture page `aperture_page` onto segment page `segment_page`.
    /// The caller invalidates once after its last run.
    pub fn map(
        &mut self,
        bar0: &mut impl MmioAccess,
        aperture_page: u32,
        segment_page: u64,
        pages: u32,
        limit: u64,
    ) -> bool {
        let va = u64::from(aperture_page) << 16;
        let bytes = u64::from(pages) << 16;
        let Some(fb) = segment_page.checked_mul(fmt::BIG_PAGE) else {
            return false;
        };
        if !self.usable
            || va.checked_add(bytes).is_none_or(|end| end > self.aperture)
            || fb.checked_add(bytes).is_none_or(|end| end > limit)
        {
            return false;
        }
        self.put(bar0, va, u64::from(pages), Some(fb))
    }

    /// One run of `DxgkDdiUnmapCpuHostAperture`. 1419a9d56: the entries
    /// become invalid and the invalidate is deferred.
    pub fn unmap(&mut self, bar0: &mut impl MmioAccess, aperture_page: u32, pages: u32) -> bool {
        let va = u64::from(aperture_page) << 16;
        let bytes = u64::from(pages) << 16;
        if !self.usable || va.checked_add(bytes).is_none_or(|end| end > self.aperture) {
            return false;
        }
        self.put(bar0, va, u64::from(pages), None)
    }

    /// Map framebuffer range `[fb, fb + len)` into the driver's window
    /// and return its CPU physical address. One window at a time; the
    /// caller invalidates, uses it and calls [`Self::close_window`].
    pub fn open_window(&mut self, bar0: &mut impl MmioAccess, fb: u64, len: usize) -> Option<u64> {
        if !self.usable || len == 0 || self.window_pages != 0 {
            return None;
        }
        let first = fb & !(fmt::BIG_PAGE - 1);
        let end = fb.checked_add(len as u64)?;
        let pages = (end - first).div_ceil(fmt::BIG_PAGE);
        let room = self.span.checked_sub(self.aperture)?;
        if pages
            .checked_mul(fmt::BIG_PAGE)
            .is_none_or(|bytes| bytes > room)
        {
            return None;
        }
        let window_pages = u32::try_from(pages).ok()?;
        let cpu = self
            .physical
            .checked_add(self.aperture)?
            .checked_add(fb - first)?;
        if !self.put(bar0, self.aperture, pages, Some(first)) {
            let _ = self.put(bar0, self.aperture, pages, None);
            return None;
        }
        self.window_pages = window_pages;
        Some(cpu)
    }

    pub fn close_window(&mut self, bar0: &mut impl MmioAccess) {
        let pages = core::mem::take(&mut self.window_pages);
        let _ = self.put(bar0, self.aperture, u64::from(pages), None);
    }

    /// The device is going away or being reset: root entry 0 gets back
    /// what the firmware had there, so the hardware no longer walks this
    /// driver's tables. 14065ce40, the stock teardown, writes no register
    /// either.
    pub fn stop(&mut self, bar0: &mut impl MmioAccess) {
        if self.bound {
            let restored = put_checked(bar0, self.root, self.root_saved);
            crate::hw_exec::flush_tlb_gb202(bar0);
            klog::record(
                b"Bar1Stop",
                self.root,
                self.root_saved,
                u64::from(restored),
                0,
            );
        }
        self.release();
    }
}

impl Default for Bar1 {
    fn default() -> Self {
        Self::new()
    }
}
