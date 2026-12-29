//! `DxgkDdiPresent`: the picture of a window goes from the memory of the card to where Windows wants to have it.
//!
//! This driver shows nothing on a monitor of its card, so no surface is flipped here. What comes is a copy: the window of a
//! program that presents by copy (Direct3D 9, OpenGL, the blt model of Direct3D 11) is on the monitor of another card.
//! Windows has its back buffer copied to a staging surface in system memory, waits for that, and draws the window from it.

use super::*;
use nv_win_core::present::{Copy, Picture, Rect, LEAST_WORDS, NOTHING};

/// `DXGKARG_PRESENT` up to its flags.
#[repr(C)]
struct Present {
    dma_buffer: *mut u32,
    dma_size: u32,
    private: *mut [u32; 4],
    private_size: u32,
    allocations: *const Place,
    patch_locations: Pvoid,
    patch_location_count: u32,
    multipass: u32,
    color: u32,
    to: Rect,
    from: Rect,
    part_count: u32,
    parts: *const Rect,
    interval: u32,
    flags: u32,
}

/// `DXGK_PRESENTALLOCATIONINFO`.
#[repr(C)]
struct Place {
    allocation: Pvoid,
    address: u64,
    physical: u64,
    segment: u16,
    adapter: u16,
}

const _: () = {
    assert!(offset_of!(Present, private) == 0x10);
    assert!(offset_of!(Present, allocations) == 0x20);
    assert!(offset_of!(Present, multipass) == 0x34);
    assert!(offset_of!(Present, to) == 0x3c);
    assert!(offset_of!(Present, from) == 0x4c);
    assert!(offset_of!(Present, part_count) == 0x5c);
    assert!(offset_of!(Present, parts) == 0x60);
    assert!(offset_of!(Present, flags) == 0x6c);
    assert!(size_of::<Place>() == 0x20);
};

/// `DXGK_PRESENT_SOURCE_INDEX` and `DXGK_PRESENT_DESTINATION_INDEX`.
const SOURCE: usize = 1;
const TARGET: usize = 2;

const BLT: u32 = 1;
const COLOR_FILL: u32 = 2;
const LINEAR_TO_SRGB: u32 = 1 << 6;

/// STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER: Windows runs this buffer and calls again with an empty one.
const GOES_ON: NtStatusRaw = 0xc01e_0001_u32 as i32;

/// The private data of such a DMA buffer. The first word says that no library has written them: the buffer itself is the
/// work.
pub(super) const MARK: [u32; 4] = [6, u32::from_le_bytes(*b"Blt2"), 0, 0];

/// Writes the DMA buffer of a present.
///
/// # Safety
/// The arguments of `DxgkDdiPresent`, at PASSIVE_LEVEL.
pub(super) unsafe fn present(context: Pvoid, args: Pvoid) -> NtStatusRaw {
    let a = unsafe { &mut *args.cast::<Present>() };
    // 621.47 14189057c..590: contextless Blt and ColorFill fail before DMA setup.
    if context.is_null() && a.flags & (BLT | COLOR_FILL) != 0 {
        return NtStatus::INVALID_HANDLE.raw();
    }
    let room = a.dma_size as usize / 4;
    if a.dma_buffer.is_null() || room < LEAST_WORDS {
        return GOES_ON;
    }
    let words = unsafe { core::slice::from_raw_parts_mut(a.dma_buffer, room) };
    let whole = [a.to];
    let parts = if a.part_count == 0 || a.parts.is_null() {
        &whole[..]
    } else {
        unsafe { core::slice::from_raw_parts(a.parts, a.part_count as usize) }
    };
    let (mut used, mut next) = match unsafe { copy(context, a) } {
        Some(copy) => copy.write(parts, a.multipass as usize, words),
        None => (0, 0),
    };
    if used == 0 {
        // Windows wants to have something in the buffer.
        words[..NOTHING.len()].copy_from_slice(&NOTHING);
        (used, next) = (NOTHING.len(), parts.len());
    }
    a.dma_buffer = unsafe { a.dma_buffer.add(used) };
    if !a.private.is_null() && a.private_size as usize >= size_of_val(&MARK) {
        unsafe {
            a.private.write_unaligned(MARK);
            a.private = a.private.add(1);
        }
    }
    if next < parts.len() {
        a.multipass = next as u32;
        return GOES_ON;
    }
    NtStatus::SUCCESS.raw()
}

/// The copy that is asked for, if it is one that the 2D engine can do.
#[inline(never)]
unsafe fn copy(context: Pvoid, a: &Present) -> Option<Copy> {
    static DONE: AtomicU32 = AtomicU32::new(0);
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    if a.flags & BLT == 0 || a.allocations.is_null() || context.is_null() {
        if REFUSED.fetch_add(1, Ordering::Relaxed) < 16 {
            klog::record(b"PresNo", u64::from(a.flags), context as u64, 0, 0);
        }
        return None;
    }
    let (from, to) = unsafe { (&*a.allocations.add(SOURCE), &*a.allocations.add(TARGET)) };
    let shapes = unsafe {
        [
            allocation::shape(from.allocation),
            allocation::shape(to.allocation),
        ]
    };
    // The 2D engine is a part of the graphics engine.
    let node = unsafe { (*context.cast::<WddmContextWrapper>()).node_ordinal };
    let copy = match shapes.each_ref().map(|s| s.as_ref().and_then(Picture::new)) {
        [Some(source), Some(target)] if node == 0 => Some(Copy {
            from: source,
            from_address: from.address,
            from_rect: a.from,
            to: target,
            to_address: to.address,
            to_rect: a.to,
            to_srgb: a.flags & LINEAR_TO_SRGB != 0,
        }),
        _ => None,
    }
    .filter(Copy::is_possible);
    // `Pres`, or `PresBad` for a copy that cannot be done: flags << 32 | number of parts, the two addresses, size << 32 |
    // format codes. `PresSh` for the latter: a surface.
    let (tag, count): (&[u8], _) = match copy {
        Some(_) => (b"Pres", &DONE),
        None => (b"PresBad", &REFUSED),
    };
    if count.fetch_add(1, Ordering::Relaxed) < 16 {
        let half = |r: &Rect| {
            u64::from(r.right.wrapping_sub(r.left) as u16) << 16
                | u64::from(r.bottom.wrapping_sub(r.top) as u16)
        };
        let format = |s: &Option<nv_win_core::present::Shape>| {
            u64::from(s.as_ref().map_or(0xffff, |s| s.format) as u16)
        };
        klog::record(
            tag,
            u64::from(a.flags) << 32 | u64::from(a.part_count),
            from.address,
            to.address,
            half(&a.from) << 32 | format(&shapes[0]) << 16 | format(&shapes[1]),
        );
        if copy.is_none() {
            for s in shapes.iter().flatten() {
                klog::record(
                    b"PresSh",
                    u64::from(node) << 32 | u64::from(s.format),
                    u64::from(s.width) << 32 | u64::from(s.height),
                    u64::from(s.tiled) << 32 | u64::from(s.pitch),
                    u64::from(s.samples) << 32 | u64::from(s.block[0]) << 8 | u64::from(s.block[1]),
                );
            }
        }
    }
    copy
}
