//! `DxgkDdiPresent`: the picture of a window goes from the memory of the card to where Windows wants to have it.
//!
//! This driver shows nothing on a monitor of its card, so no surface is flipped here. What comes is a copy: the window of a
//! program that presents by copy (Direct3D 9, OpenGL, the blt model of Direct3D 11) is on the monitor of another card.
//! Windows has its back buffer copied to a staging surface in system memory, waits for that, and draws the window from it.

use super::*;
use nv_win_core::present::{Copy, Picture, Rect, LEAST_WORDS, NOTHING};
use nv_win_core::scheduler::monitored_fence::{initialize_present_private, PRIVATE_BYTES};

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

/// All of `DXGKARG_PRESENT`, as `DxgkDdiPresentToHwQueue` gets it.
#[repr(C)]
struct QueuePresent {
    present: Present,
    dma_segment: u32,
    dma_physical: u64,
    reserved: usize,
    dma_va: u64,
    source_count: u32,
    target_count: u32,
    data_size: u32,
    data: *const u8,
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
    assert!(size_of::<Present>() == 0x70);
    assert!(offset_of!(QueuePresent, dma_va) == 0x88);
    assert!(offset_of!(QueuePresent, data_size) == 0x98);
    assert!(offset_of!(QueuePresent, data) == 0xa0);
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
    let node = unsafe { context.cast::<WddmContextWrapper>().as_ref() }.map(|c| c.node_ordinal);
    let (mut used, mut next) = match unsafe { copy(node, a) } {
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

/// Writes the DMA buffer of a present on a hardware queue.
///
/// Only a plain copy between two allocations: 621.47 1419117d0 turns the other
/// flags it reads into a different request, and 0xc7 bytes of library data can
/// override the surfaces (141917cbc..d49). Unproven multipass flags, empty
/// copies, shared backing and overlapping GPU ranges are also refused.
///
/// # Safety
/// The arguments of `DxgkDdiPresentToHwQueue`, at PASSIVE_LEVEL, for the live `queue`.
/// The header of the library data was checked.
#[inline(never)]
pub(super) unsafe fn present_to_queue(queue: &WddmHwQueueWrapper, args: Pvoid) -> NtStatusRaw {
    /// 1419cd34e: replaces the offset once every part is written.
    const COMPLETE: u32 = 0x0400_0000;
    const PLAIN_DATA: u32 = 0x1c;

    let q = unsafe { &mut *args.cast::<QueuePresent>() };
    let a = &mut q.present;
    if !queue.tracked
        || a.flags != BLT
        || a.part_count == 0
        || a.multipass & !0x1_ffff != 0
        || (a.multipass & 0x1_ffff) >= a.part_count
        || (q.data_size != 0 && !q.data.is_null() && q.data_size != PLAIN_DATA)
    {
        return NtStatus::NOT_SUPPORTED.raw();
    }
    let cursor = a.dma_buffer as usize;
    if cursor == 0 || cursor & 3 != 0 || (a.part_count != 0 && a.parts.is_null()) {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let private = a.private.cast::<u8>();
    let fresh = cursor & 0xfff == 0;
    // Stock writes the record without a look at the size.
    if !private.is_null() && (a.private_size as usize) < if fresh { PRIVATE_BYTES } else { 8 } {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let Some(copy) = (unsafe { copy(Some(queue.node), a) }) else {
        return NtStatus::NOT_SUPPORTED.raw();
    };
    // `copy` has read both entries.
    let (from, to) = unsafe { (&*a.allocations.add(SOURCE), &*a.allocations.add(TARGET)) };
    let from_backing = unsafe { (*from.allocation.cast::<allocation::Opening>()).backing };
    let to_backing = unsafe { (*to.allocation.cast::<allocation::Opening>()).backing };
    let from_size = unsafe { (*from_backing).entry.size };
    let to_size = unsafe { (*to_backing).entry.size };
    let (Some(from_end), Some(to_end)) = (
        from.address.checked_add(from_size),
        to.address.checked_add(to_size),
    ) else {
        return NtStatus::NOT_SUPPORTED.raw();
    };
    // The encoder writes one pass. A paired destination needs a second
    // dispatch even when the first pass consumed every rectangle.
    if unsafe { allocation::paired(to_backing) }
        || from_backing == to_backing
        || from_size == 0
        || to_size == 0
        || (from.address < to_end && to.address < from_end)
    {
        return NtStatus::NOT_SUPPORTED.raw();
    }
    let parts = unsafe { core::slice::from_raw_parts(a.parts, a.part_count as usize) };
    let words = unsafe { core::slice::from_raw_parts_mut(a.dma_buffer, a.dma_size as usize / 4) };
    let mut multipass = a.multipass;
    let Some((used, complete)) = copy.write_queue_blt(parts, &mut multipass, words) else {
        return NtStatus::NOT_SUPPORTED.raw();
    };
    let bytes = (used * 4) as u32;
    if !private.is_null() {
        if fresh {
            // SAFETY: the DDI gives this many private bytes; a byte array has no alignment.
            initialize_present_private(
                unsafe { &mut *private.cast::<[u8; PRIVATE_BYTES]>() },
                cursor,
                a.allocations as usize,
                q.dma_va,
                queue.adapter as usize,
                queue.device,
            );
        }
        // 1419185f9..600: a buffer that goes on keeps the count of the command before.
        let count = unsafe { private.cast::<u32>().add(1) };
        unsafe { count.write_unaligned(count.read_unaligned().wrapping_add(bytes)) };
    }
    core::sync::atomic::fence(Ordering::Release);
    a.dma_buffer = unsafe { a.dma_buffer.add(used) };
    a.dma_size -= bytes;
    if !complete {
        a.multipass = multipass;
        return GOES_ON;
    }
    a.multipass = COMPLETE;
    NtStatus::SUCCESS.raw()
}

/// The copy that is asked for, if it is one that the 2D engine can do.
#[inline(never)]
unsafe fn copy(node: Option<u32>, a: &Present) -> Option<Copy> {
    static DONE: AtomicU32 = AtomicU32::new(0);
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    let Some(node) = node.filter(|_| a.flags & BLT != 0 && !a.allocations.is_null()) else {
        if REFUSED.fetch_add(1, Ordering::Relaxed) < 16 {
            klog::record(
                b"PresNo",
                u64::from(a.flags),
                u64::from(node.is_some()),
                0,
                0,
            );
        }
        return None;
    };
    let (from, to) = unsafe { (&*a.allocations.add(SOURCE), &*a.allocations.add(TARGET)) };
    let shapes = unsafe {
        [
            allocation::shape(from.allocation),
            allocation::shape(to.allocation),
        ]
    };
    // The 2D engine is a part of the graphics engine.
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
