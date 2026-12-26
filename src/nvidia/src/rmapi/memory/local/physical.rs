//! Physical placement for the ordinary, unmanaged, single-child allocator.
//! The registration must exclude redirection, waits, auxiliary release
//! records and forced marking. Recovery requires a separate provider.
pub mod publication;
use super::{Placement, NO_MEMORY};
use crate::rmapi::framebuffer::{Candidate, Heap, Layout, Search};
use core::ops::Range;
use nv_win_abi::NvStatus;

pub trait Notification {
    /// A+310, called once with the post-update A+268 under the primary lock.
    fn publish(&mut self, available_pages: u64);
}

/// The adapter keeps its descriptor and registration stable across both
/// calls. The guard must cover every mutation and the entire notification,
/// including early exits. No pool requests occur in this scope.
pub trait LocalHeap {
    type Buffer: AsRef<[u8]> + AsMut<[u8]>;
    type Sink: Notification;
    /// 1406D56E0, a single descriptor with D+16 clear.
    fn eligible(&self) -> bool;
    fn with_primary<R>(
        &mut self,
        f: impl FnOnce(&mut Heap<Self::Buffer, 1>, &mut Self::Sink) -> R,
    ) -> R;
}

/// Mutable request fields at +28 and +30. The caller can observe partial
/// writes even if the allocation fails.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub committed: u64,
    pub managed: u32,
}

/// Local errors outside the proven allocation path. None of these
/// represent a stock return code or transfer ownership of any pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    Unsupported,
    Geometry,
    Registration,
    NeedsRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Status(NvStatus),
    Boundary(Boundary),
}
impl From<NvStatus> for Error {
    fn from(status: NvStatus) -> Self {
        Self::Status(status)
    }
}

fn valid_size(bytes: u64) -> bool {
    matches!(bytes, 0x10000 | 0x20000 | 0x200000 | 0x20000000)
}

// 1406D4D80. The optional 2 MiB test uses the input alignment.
fn capacity(c: &[u64; 12], p: Placement) -> bool {
    let pages = u64::from(p.pages);
    let large = p.alignment == 0x200000 || p.page_bytes == 0x200000;
    (!large || c[2].wrapping_sub(c[5]) >= pages)
        && (c[1].wrapping_sub(c[4]) << 16) >= p.page_bytes.wrapping_mul(pages)
}

fn extent(layout: Layout, word: [u8; 8], bytes: u64) -> Option<Range<u32>> {
    let offset = u64::from_le_bytes(word).checked_sub(layout.base_bytes)?;
    let limit = offset.checked_add(bytes)?;
    if (bytes | offset) & 65535 != 0 || bytes == 0 || limit > u64::from(layout.pages) << 16 {
        return None;
    }
    Some((offset >> 16) as u32..(limit >> 16) as u32)
}

/// 1402BDFD0. No explicit bounds, one eligible descriptor, class 40h
/// alignment. A staged address on exhaustion or recovery is never committed.
pub fn place(
    owner: &mut impl LocalHeap,
    p: Placement,
    addresses: &mut [[u8; 8]],
    reply: &mut Reply,
) -> Result<NvStatus, Boundary> {
    let contiguous = p.flags & 64 != 0;
    let count = u64::from(p.pages);
    if count == 0 || !valid_size(p.page_bytes) {
        return Ok(NvStatus(31));
    }
    if p.flags & !(1 | 0x40 | 0x80 | 0x400) != 0x202 {
        return Err(Boundary::Unsupported);
    }
    if addresses.len() != if contiguous { 1 } else { p.pages as usize } {
        return Err(Boundary::Geometry);
    }
    reply.managed = 0;
    let alignment = p.page_bytes.max(p.alignment);
    if (p.alignment != 0 && (p.alignment & 65535 != 0 || !p.alignment.is_power_of_two()))
        || (!contiguous && alignment > p.page_bytes)
    {
        return Ok(NvStatus(31));
    }
    if !owner.eligible() {
        return Ok(NO_MEMORY);
    }
    let q = Search {
        minimum: 0,
        maximum: 0,
        count,
        page_bytes: p.page_bytes,
        alignment,
        upper_half: None,
        reverse: false,
        suppress_fallback: p.flags & 1 != 0,
    };
    owner.with_primary(|heap, sink| {
        let layout = heap
            .layout(0)
            .filter(|l| !l.mirrored)
            .ok_or(Boundary::Registration)?;
        if !capacity(heap.counters(), p) && q.suppress_fallback {
            return Ok(NO_MEMORY);
        }
        let mut candidate = Candidate::default();
        let status = if contiguous {
            let status = heap
                .contiguous(0, q, &mut candidate)
                .ok_or(Boundary::Geometry)?;
            if matches!(status.0, 0 | 0x17) {
                addresses[0] = candidate.address.to_le_bytes();
            }
            status
        } else {
            heap.scattered(0, q, addresses, &mut candidate.completed)
                .ok_or(Boundary::Geometry)?
        };
        match status.0 {
            0 if candidate.completed == count => {}
            0 => return Err(Boundary::Geometry),
            0x17 => return Err(Boundary::NeedsRecovery),
            _ => return Ok(status),
        }
        let bytes = if contiguous {
            p.page_bytes * count
        } else {
            p.page_bytes
        };
        reply.committed = count;
        let state = if p.flags & 0x80 != 0 { 0x12 } else { 2 };
        for &address in addresses.iter() {
            // Search verified every returned extent against this layout.
            let pages = extent(layout, address, bytes).ok_or(Boundary::Geometry)?;
            heap.update(0, pages, state, 127)
                .ok_or(Boundary::Registration)?;
        }
        sink.publish(heap.counters()[1]);
        Ok(NvStatus::OK)
    })
}

/// 1402BF180. The special flag suppresses managed preparation, which
/// this allocator never requires. Only the owner of the final reference
/// may submit these extents. Validate all of them before the first write.
pub fn release(
    owner: &mut impl LocalHeap,
    addresses: &[[u8; 8]],
    bytes: u64,
    _special: bool,
) -> Result<(), Boundary> {
    if addresses.is_empty() || (addresses.len() > 1 && !valid_size(bytes)) {
        return Err(Boundary::Geometry);
    }
    owner.with_primary(|heap, sink| {
        let layout = heap
            .layout(0)
            .filter(|l| !l.mirrored)
            .ok_or(Boundary::Registration)?;
        let indices = |a| extent(layout, a, bytes).ok_or(Boundary::Geometry);
        for &address in addresses {
            indices(address)?;
        }
        for &address in addresses {
            for i in indices(address)? {
                heap.update(0, i..i + 1, 0, 0xffff_ffbb)
                    .ok_or(Boundary::Registration)?;
            }
        }
        // All units are clear before revisiting each supplied origin.
        for &address in addresses {
            let i = indices(address)?.start;
            let state = heap.group_state(0, i).ok_or(Boundary::Registration)?;
            if state & 1 != 0 && state >> 16 == 0 {
                heap.set_group_flags(0, i, 0, 1)
                    .ok_or(Boundary::Registration)?;
            }
        }
        sink.publish(heap.counters()[1]);
        Ok(())
    })
}
