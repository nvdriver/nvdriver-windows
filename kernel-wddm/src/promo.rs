//! Transparent 2 MiB pages: promotion of contiguous 64 KiB leaf tables.
//!
//! VidMm maps VRAM with 64 KiB pages (it can not use 2 MiB pages: with `LargePageSupported` set,
//! CUDA contexts hang on GB202). Whenever a 64 KiB leaf table ends up mapping one physically
//! contiguous, 2 MiB aligned block, the driver points the `PDE0` that VidMm wrote for it at the
//! 2 MiB page directly instead of at the leaf table; when the table stops qualifying, it points the
//! `PDE0` back. Both views translate every address the same way, so a stale TLB entry of either
//! kind is harmless; the leaf table itself is always kept exactly as VidMm wrote it.
//!
//! Bookkeeping (under one spin lock, at PASSIVE_LEVEL from `DxgkDdiBuildPagingBuffer`), in two
//! open-addressing hash tables allocated on first use:
//! - per `PDE0` written by VidMm (keyed by its host physical address): the 64 KiB table it points
//!   to, the value VidMm asked for and the value actually written;
//! - per 64 KiB table (keyed by its GPU-side address): the 2 MiB PTE it allowed at its last update
//!   and the `PDE0` that points to it. A table VidMm reuses is re-evaluated at its next update,
//!   which VidMm makes before the GPU can use the new mapping.
//!
//! A `PDE0` that also points to a 4 KiB table is never promoted (a valid 4 KiB page under the
//! 2 MiB PTE would be hidden). A `PDE0` is rewritten later only through a fresh mapping of its
//! physical address, and only if it still holds the value the driver wrote last.

use core::sync::atomic::{AtomicU32, Ordering};

use nv_win_core::mmu::{promotable_2m_from_64k, V3_PDE_INVALID};

use crate::klog;

const SLOT_CAP: usize = 1 << 15;
const LEAF_CAP: usize = 1 << 15;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
#[repr(C)]
struct Slot {
    /// 0 empty, 1 used, 2 deleted.
    state: u32,
    _pad: u32,
    pde_host_pa: u64,
    big_key: u64,
    normal: [u64; 2],
    written: [u64; 2],
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Leaf {
    /// 0 = empty slot of the hash table.
    key: u64,
    /// 2 MiB PTE allowed at the last update (0 = none).
    promo: u64,
    /// Index in the `PDE0` table of the entry that points here, or `NONE`.
    slot: u32,
    /// 1 once `promo` reflects the table's content.
    seen: u32,
}

struct Tables {
    slots: *mut Slot,
    leaves: *mut Leaf,
}

static mut TABLES: Tables = Tables {
    slots: core::ptr::null_mut(),
    leaves: core::ptr::null_mut(),
};
static LOCK: AtomicU32 = AtomicU32::new(0);

static PROMOTED_NOW: AtomicU32 = AtomicU32::new(0);
static PROMOTIONS: AtomicU32 = AtomicU32::new(0);
static DEMOTIONS: AtomicU32 = AtomicU32::new(0);
static STALE: AtomicU32 = AtomicU32::new(0);
static SLOTS_USED: AtomicU32 = AtomicU32::new(0);
static SMALL_BLOCKED: AtomicU32 = AtomicU32::new(0);
static FULL: AtomicU32 = AtomicU32::new(0);
static ALLOC_FAILED: AtomicU32 = AtomicU32::new(0);

/// Switch for the whole mechanism (false: every `PDE0` is written as VidMm asked).
pub const ENABLED: bool = true;

struct Guard;
impl Guard {
    fn take() -> Self {
        while LOCK
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Guard
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        LOCK.store(0, Ordering::Release);
    }
}

/// The two tables, allocated (zeroed, non-paged) on first use. `None` if that failed.
#[allow(static_mut_refs)]
fn tables() -> Option<(&'static mut [Slot], &'static mut [Leaf])> {
    // Only used with `LOCK` held.
    let t = unsafe { &mut TABLES };
    if t.slots.is_null() {
        if ALLOC_FAILED.load(Ordering::Relaxed) != 0 {
            return None;
        }
        let sb = SLOT_CAP * core::mem::size_of::<Slot>();
        let lb = LEAF_CAP * core::mem::size_of::<Leaf>();
        let s = unsafe {
            crate::nt::ExAllocatePool2(
                crate::nt::POOL_FLAG_NON_PAGED,
                sb,
                crate::nt::NVWIN_POOL_TAG,
            )
        };
        let l = unsafe {
            crate::nt::ExAllocatePool2(
                crate::nt::POOL_FLAG_NON_PAGED,
                lb,
                crate::nt::NVWIN_POOL_TAG,
            )
        };
        if s.is_null() || l.is_null() {
            ALLOC_FAILED.store(1, Ordering::Relaxed);
            unsafe {
                if !s.is_null() {
                    crate::nt::ExFreePoolWithTag(s, crate::nt::NVWIN_POOL_TAG);
                }
                if !l.is_null() {
                    crate::nt::ExFreePoolWithTag(l, crate::nt::NVWIN_POOL_TAG);
                }
            }
            return None;
        }
        // ExAllocatePool2 zeroes the memory: every slot empty, every leaf key 0.
        t.slots = s.cast();
        t.leaves = l.cast();
    }
    Some(unsafe {
        (
            core::slice::from_raw_parts_mut(t.slots, SLOT_CAP),
            core::slice::from_raw_parts_mut(t.leaves, LEAF_CAP),
        )
    })
}

fn hash(k: u64) -> usize {
    (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize
}

/// Index of the used slot for `pa`.
fn slot_find(slots: &[Slot], pa: u64) -> Option<usize> {
    let mut i = hash(pa) & (SLOT_CAP - 1);
    for _ in 0..SLOT_CAP {
        match slots[i].state {
            0 => return None,
            1 if slots[i].pde_host_pa == pa => return Some(i),
            _ => {}
        }
        i = (i + 1) & (SLOT_CAP - 1);
    }
    None
}

/// A free (empty or deleted) slot for `pa` (which must not be present).
fn slot_free(slots: &[Slot], pa: u64) -> Option<usize> {
    let mut i = hash(pa) & (SLOT_CAP - 1);
    for _ in 0..SLOT_CAP {
        if slots[i].state != 1 {
            return Some(i);
        }
        i = (i + 1) & (SLOT_CAP - 1);
    }
    None
}

/// Index of the leaf record for `key`, inserting an empty one (`insert`) if missing.
fn leaf_find(leaves: &mut [Leaf], key: u64, insert: bool) -> Option<usize> {
    let mut i = hash(key) & (LEAF_CAP - 1);
    for _ in 0..LEAF_CAP {
        if leaves[i].key == key {
            return Some(i);
        }
        if leaves[i].key == 0 {
            if !insert {
                return None;
            }
            leaves[i] = Leaf {
                key,
                promo: 0,
                slot: NONE,
                seen: 0,
            };
            return Some(i);
        }
        i = (i + 1) & (LEAF_CAP - 1);
    }
    None
}

/// Key of a leaf table: its GPU-side address, bit 63 set for video memory (never 0).
pub fn leaf_key(addr: u64, video: bool) -> u64 {
    addr | if video { 1u64 << 63 } else { 1u64 << 62 }
}

/// Cache of 4 KiB mappings of page-table pages by host physical address (mapping and unmapping
/// for every entry checked or rewritten dominated the cost). Round-robin eviction. Only used with
/// `LOCK` held. A cached page may have been freed by VidMm meanwhile: reading it is harmless, and
/// a write happens only after the old value has been verified.
const MAP_CACHE: usize = 64;
static mut MAP_PA: [u64; MAP_CACHE] = [0; MAP_CACHE];
static mut MAP_VA: [usize; MAP_CACHE] = [0; MAP_CACHE];
static mut MAP_NEXT: usize = 0;
static MAP_MISSES: AtomicU32 = AtomicU32::new(0);

#[allow(static_mut_refs)]
unsafe fn map_page(page_pa: u64) -> *mut u8 {
    let (pas, vas, next) = unsafe { (&mut MAP_PA, &mut MAP_VA, &mut MAP_NEXT) };
    if let Some(i) = pas.iter().position(|&p| p == page_pa && p != 0) {
        return vas[i] as *mut u8;
    }
    MAP_MISSES.fetch_add(1, Ordering::Relaxed);
    let p = unsafe { crate::nt::MmMapIoSpaceEx(page_pa, 0x1000, crate::nt::PAGE_READWRITE) };
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let i = *next % MAP_CACHE;
    *next = next.wrapping_add(1);
    if vas[i] != 0 {
        unsafe { crate::nt::MmUnmapIoSpace(vas[i] as *mut _, 0x1000) };
    }
    pas[i] = page_pa;
    vas[i] = p as usize;
    p.cast()
}

/// The 2 MiB PTE a 64 KiB leaf table allows, read through a mapping of its host physical
/// address (0 = none).
unsafe fn promo_of_phys(host_pa: u64) -> u64 {
    if host_pa == 0 || host_pa & 0xfff != 0 {
        return 0;
    }
    let p = unsafe { map_page(host_pa) };
    if p.is_null() {
        return 0;
    }
    let mut e = [0u64; 32];
    for (i, v) in e.iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile(p.cast::<u64>().add(i)) };
    }
    promotable_2m_from_64k(&e).unwrap_or(0)
}

fn note_change(old: [u64; 2], new: [u64; 2], normal: [u64; 2]) {
    let was = old != normal;
    let is = new != normal;
    if !was && is {
        let n = PROMOTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        PROMOTED_NOW.fetch_add(1, Ordering::Relaxed);
        // Klog the counters at the first promotion and then every 8192.
        if n == 1 || n.is_multiple_of(8192) {
            log_summary();
        }
    } else if was && !is {
        DEMOTIONS.fetch_add(1, Ordering::Relaxed);
        PROMOTED_NOW.fetch_sub(1, Ordering::Relaxed);
    }
}

fn drop_slot(slots: &mut [Slot], leaves: &mut [Leaf], i: usize) {
    let s = slots[i];
    if s.written != s.normal {
        PROMOTED_NOW.fetch_sub(1, Ordering::Relaxed);
    }
    if let Some(l) = leaf_find(leaves, s.big_key, false)
        && leaves[l].slot == i as u32
    {
        leaves[l].slot = NONE;
    }
    slots[i].state = 2;
    SLOTS_USED.fetch_sub(1, Ordering::Relaxed);
}

/// VidMm writes a dual `PDE0` (`normal`, already encoded) at host physical `pde_host_pa`.
/// `big`: key and host physical address of the 64 KiB table it points to; `small_valid`: it also
/// points to a 4 KiB table (then never promoted). Returns what to write.
///
/// # Safety
/// `big`'s host address must be that table's physical address (it may be read through a mapping).
pub unsafe fn on_pde0(
    pde_host_pa: u64,
    normal: [u64; 2],
    big: Option<(u64, u64)>,
    small_valid: bool,
) -> [u64; 2] {
    if !ENABLED || pde_host_pa == 0 {
        return normal;
    }
    let _g = Guard::take();
    let Some((slots, leaves)) = tables() else {
        return normal;
    };
    if let Some(i) = slot_find(slots, pde_host_pa) {
        drop_slot(slots, leaves, i);
    }
    let Some((big_key, big_host_pa)) = big else {
        return normal;
    };
    let (Some(si), Some(li)) = (
        slot_free(slots, pde_host_pa),
        leaf_find(leaves, big_key, true),
    ) else {
        FULL.fetch_add(1, Ordering::Relaxed);
        return normal;
    };
    let want = if small_valid {
        SMALL_BLOCKED.fetch_add(1, Ordering::Relaxed);
        normal
    } else {
        // The table's state from its last update, or read now if it was never seen.
        let promo = if leaves[li].seen != 0 {
            leaves[li].promo
        } else {
            let p = unsafe { promo_of_phys(big_host_pa) };
            leaves[li].promo = p;
            leaves[li].seen = 1;
            p
        };
        if promo == 0 {
            normal
        } else {
            [promo, 0]
        }
    };
    note_change(normal, want, normal);
    slots[si] = Slot {
        state: 1,
        _pad: 0,
        pde_host_pa,
        big_key,
        normal,
        written: want,
    };
    leaves[li].slot = si as u32;
    SLOTS_USED.fetch_add(1, Ordering::Relaxed);
    want
}

/// VidMm has just updated the 64 KiB leaf table `key`; `entries` is its full content after the
/// update. Rewrites the `PDE0` that points to it if its value changes. Returns true if it did.
///
/// # Safety
/// Must be called from `DxgkDdiBuildPagingBuffer` (PASSIVE_LEVEL).
pub unsafe fn on_leaf64_update(key: u64, entries: &[u64; 32]) -> bool {
    if !ENABLED {
        return false;
    }
    let promo = promotable_2m_from_64k(entries).unwrap_or(0);
    let _g = Guard::take();
    let Some((slots, leaves)) = tables() else {
        return false;
    };
    let Some(li) = leaf_find(leaves, key, true) else {
        FULL.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    leaves[li].promo = promo;
    leaves[li].seen = 1;
    let si = leaves[li].slot;
    if si == NONE {
        return false;
    }
    let si = si as usize;
    let s = slots[si];
    if s.state != 1 || s.big_key != key {
        leaves[li].slot = NONE;
        return false;
    }
    if s.normal[1] != V3_PDE_INVALID && s.normal[1] != 0 {
        return false; // also points to a 4 KiB table: never promoted
    }
    let want = if promo == 0 { s.normal } else { [promo, 0] };
    if want == s.written {
        return false;
    }
    if unsafe { rewrite_pde0(s.pde_host_pa, s.written, want) } {
        note_change(s.written, want, s.normal);
        slots[si].written = want;
        true
    } else {
        STALE.fetch_add(1, Ordering::Relaxed);
        drop_slot(slots, leaves, si);
        false
    }
}

/// Rewrites the 16-byte `PDE0` at host physical `pa` from `expect` to `new` through a temporary
/// mapping. Refuses (false) if it does not hold `expect` any more.
///
/// No TLB flush here: a promotion translates exactly like the table it replaces, and a demotion
/// follows a change of the table's entries, after which VidMm always asks for a TLB flush
/// (`DXGK_OPERATION_FLUSH_TLB`, a full invalidate on this driver) before using the mapping.
unsafe fn rewrite_pde0(pa: u64, expect: [u64; 2], new: [u64; 2]) -> bool {
    if pa & 0xf != 0 {
        return false;
    }
    let p = unsafe { map_page(pa & !0xfff) };
    if p.is_null() {
        return false;
    }
    let e = unsafe { p.cast::<u8>().add((pa & 0xfff) as usize).cast::<u64>() };
    let ok = unsafe {
        core::ptr::read_volatile(e) == expect[0] && core::ptr::read_volatile(e.add(1)) == expect[1]
    };
    if ok {
        unsafe {
            // High word first when promoting (a 2 MiB PTE ignores it), low word first when
            // demoting, so the entry is never a PTE next to a stale table pointer.
            if new[1] == 0 {
                core::ptr::write_volatile(e.add(1), new[1]);
                core::ptr::write_volatile(e, new[0]);
            } else {
                core::ptr::write_volatile(e, new[0]);
                core::ptr::write_volatile(e.add(1), new[1]);
            }
        }
        core::sync::atomic::fence(Ordering::SeqCst);
    }
    ok
}

/// Logged at the first promotion and every 8192 after it.
/// "PromoSum": a = PDE0s pointing at a 2 MiB page now, b = promotions, c = demotions,
/// d = tracked PDE0s. "PromoSu2": a = stale records dropped, b = promotions blocked by a 4 KiB
/// table, c = table-full events, d = bit 0: tables could not be allocated, bits 1..: mapping
/// cache misses.
pub fn log_summary() {
    klog::record(
        b"PromoSum",
        u64::from(PROMOTED_NOW.load(Ordering::Relaxed)),
        u64::from(PROMOTIONS.load(Ordering::Relaxed)),
        u64::from(DEMOTIONS.load(Ordering::Relaxed)),
        u64::from(SLOTS_USED.load(Ordering::Relaxed)),
    );
    klog::record(
        b"PromoSu2",
        u64::from(STALE.load(Ordering::Relaxed)),
        u64::from(SMALL_BLOCKED.load(Ordering::Relaxed)),
        u64::from(FULL.load(Ordering::Relaxed)),
        u64::from(ALLOC_FAILED.load(Ordering::Relaxed))
            | (u64::from(MAP_MISSES.load(Ordering::Relaxed)) << 1),
    );
}

/// Releases the cached page-table mappings (adapter stop or power-down). The bookkeeping stays:
/// every later rewrite verifies the entry first.
#[allow(static_mut_refs)]
pub fn release_mappings() {
    let _g = Guard::take();
    let (pas, vas) = unsafe { (&mut MAP_PA, &mut MAP_VA) };
    for i in 0..MAP_CACHE {
        if vas[i] != 0 {
            unsafe { crate::nt::MmUnmapIoSpace(vas[i] as *mut _, 0x1000) };
        }
        vas[i] = 0;
        pas[i] = 0;
    }
}
