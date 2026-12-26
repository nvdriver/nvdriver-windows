//! Local framebuffer preallocation for the ordinary class 40h path.
//! The caller establishes eligibility, supplies a selected heap and
//! retains the reservation until attachment or constructor rollback.
pub mod adjustment;
pub mod attachment;
pub mod constructor;
pub mod descriptor;
pub mod physical;
pub mod validation;
use super::{put, word};
use crate::surface::layout::{Attributes, Geometry, Policy, Request};
use nv_win_abi::NvStatus;

const NO_MEMORY: NvStatus = NvStatus(0x51);
const PLACEMENT: u32 = 0x1800_0000;
const SCATTERED: u32 = 0x0800_0000;
const CONTIGUOUS: u32 = 0x1000_0000;

/// 14054C26A. Addresses are outputs of the physical allocator. This
/// stage never guesses one from heap size, a VA or a handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placement {
    pub pages: u32,
    pub page_bytes: u64,
    pub flags: u32,
    pub minimum: u64,
    pub maximum: u64,
    pub alignment: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Owner {
    pub layout: Policy,
    /// W+34, a page selection input.
    pub client_value: u32,
    /// Whether 1402C0410 retained mask 04h.
    pub alternate: bool,
    /// The selected heap's +50 byte.
    pub allow_fallback: bool,
}

fn wide(p: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(p[off..off + 8].try_into().unwrap())
}

fn options(p: &[u8; 128], page: u64, mut geometry: Geometry) -> Result<Placement, NvStatus> {
    let f = word(p, 8);
    let y = word(p, 28);
    let alignment = geometry.alignment.wrapping_add(1).max(page);
    let mut flags = 0x202;
    for (set, bit) in [
        (y & 0x80000 != 0, 0x800),
        (f & 0x10000 != 0, 0x80),
        (f & 0x1000000 != 0, 0x100),
        (f & 0x800 != 0, 0x2000),
        (word(p, 0x70) & 4 != 0, 0x400),
    ] {
        if set {
            flags |= bit;
        }
    }
    flags |= match y & 0x6000_0000 {
        0x2000_0000 => 0x4000,
        0x4000_0000 => 0x8000,
        _ => 0,
    };
    let (mut minimum, mut maximum) = (0, 0);
    if f & 0x10 != 0 {
        flags |= 8;
        let mask = alignment - 1;
        minimum = wide(p, 0x50) & !mask;
        let end = minimum.wrapping_add(geometry.size).wrapping_add(mask) & !mask;
        maximum = end.wrapping_sub(1);
        geometry.size = end.wrapping_sub(minimum);
    }
    if f & 0x20000 != 0 {
        flags |= 8;
        let mask = page - 1;
        minimum = wide(p, 0x30).wrapping_add(mask) & !mask;
        maximum = (wide(p, 0x38) & !mask).saturating_sub(1);
        if minimum > maximum {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
    }
    let pages =
        u32::try_from(geometry.size.wrapping_add(page - 1) / page).map_err(|_| NO_MEMORY)?;
    Ok(Placement {
        pages,
        page_bytes: page,
        flags,
        minimum,
        maximum,
        alignment,
    })
}

impl Owner {
    // 140938A50 normalizes local attributes. 14054BF02 repeats
    // selection from the original parameters for the alignment call.
    #[inline(never)]
    fn plan(&self, p: &[u8; 128]) -> Result<Placement, NvStatus> {
        let r = Request {
            size: wide(p, 0x40),
            flags: word(p, 8),
            attributes: Attributes {
                primary: word(p, 24),
                secondary: word(p, 28),
            },
        };
        let normalize = |req: &mut Request| {
            self.layout
                .normalize(req, self.client_value, word(p, 32))
                .ok_or(NvStatus(0x40))
        };
        let mut local = r;
        let page = match normalize(&mut local)? {
            4096 => 65536,
            v => v,
        };
        let mut normalized = r;
        normalize(&mut normalized)?;
        let mut geometry = Geometry {
            size: r.size,
            alignment: if r.flags & 0x180 != 0 {
                wide(p, 0x48)
            } else {
                4096
            },
        };
        let status = self.layout.align(&normalized, &mut geometry, 0, 0);
        if status != NvStatus::OK {
            return Err(status);
        }
        options(p, page, geometry)
    }

    /// 14054BE00. Each attempt owns one fresh pool record. The provider
    /// must unwind its own partial page changes on failure and populate
    /// all address entries on success.
    #[inline(never)]
    pub fn reserve<B: AsRef<[u8]> + AsMut<[u8]>>(
        &self,
        p: &mut [u8; 128],
        pool: impl FnMut(usize) -> Option<B>,
        mut allocate: impl FnMut(Placement, &mut [[u8; 8]]) -> NvStatus,
    ) -> Result<Reservation<B>, NvStatus> {
        self.reserve_with(p, pool, |request, words| Ok(allocate(request, words)))
    }

    /// Feed the class 40h transaction directly into the physical allocator.
    /// A missing owner capability must escape the entire transaction before
    /// the ordinary RM retry logic can consume it as a placement failure.
    pub fn reserve_local<B: AsRef<[u8]> + AsMut<[u8]>>(
        &self,
        p: &mut [u8; 128],
        pool: impl FnMut(usize) -> Option<B>,
        owner: &mut impl physical::LocalHeap,
    ) -> Result<Reservation<B>, physical::Error> {
        self.reserve_with(p, pool, |plan, entries| {
            physical::place(owner, plan, entries, &mut physical::Reply::default())
                .map_err(physical::Error::Boundary)
        })
    }

    fn reserve_with<B: AsRef<[u8]> + AsMut<[u8]>, E: From<NvStatus>>(
        &self,
        p: &mut [u8; 128],
        mut pool: impl FnMut(usize) -> Option<B>,
        mut allocate: impl FnMut(Placement, &mut [[u8; 8]]) -> Result<NvStatus, E>,
    ) -> Result<Reservation<B>, E> {
        let mut request = self.plan(p)?;
        let original = word(p, 24);
        let mode = original & PLACEMENT;
        let fallback = mode == PLACEMENT || (mode == 0 && self.allow_fallback);
        if mode != SCATTERED && !(self.alternate && mode == PLACEMENT) {
            request.flags |= 0x40;
        }
        loop {
            let contiguous = request.flags & 0x40 != 0;
            let entries = if contiguous { 1 } else { request.pages };
            let bytes = entries
                .checked_sub(1)
                .and_then(|n| n.checked_mul(8))
                .and_then(|n| n.checked_add(48))
                .ok_or(NO_MEMORY)?;
            let mut record = pool(bytes as usize).ok_or(NO_MEMORY)?;
            let b = record.as_mut();
            if b.len() != bytes as usize {
                return Err(NO_MEMORY.into());
            }
            b.fill(0);
            b[0] = u8::from(contiguous);
            put(b, 4, request.pages);
            b[8..16].copy_from_slice(&request.page_bytes.to_le_bytes());
            put(b, 16, 1);
            let extent = request.page_bytes.wrapping_mul(u64::from(request.pages));
            b[24..32].copy_from_slice(&extent.to_le_bytes());
            put(b, 32, request.flags);
            let status = allocate(request, b[40..].as_chunks_mut::<8>().0)?;
            if status == NvStatus::OK {
                put(
                    p,
                    24,
                    (original & !PLACEMENT) | if contiguous { CONTIGUOUS } else { SCATTERED },
                );
                return Ok(Reservation { record });
            }
            drop(record);
            if !contiguous || !fallback {
                return Err(status.into());
            }
            request.flags &= !0x40;
        }
    }
}

/// The unique pre-attachment reference created by 14054BE00.
/// Rollback releases the physical extents before the pool record.
#[must_use]
pub struct Reservation<B> {
    record: B,
}
impl<B: AsRef<[u8]> + AsMut<[u8]>> Reservation<B> {
    pub fn extent(&self) -> u64 {
        wide(self.record.as_ref(), 24)
    }
    pub fn contiguous(&self) -> bool {
        self.record.as_ref()[0] != 0
    }
    pub fn addresses(&self) -> &[[u8; 8]] {
        self.record.as_ref()[40..].as_chunks::<8>().0
    }
    /// 14054D833, sole reference. A contiguous reservation is one
    /// extent. Scattered reservations release a list of page extents.
    pub fn rollback(mut self, free: impl FnOnce(&[[u8; 8]], u64, bool)) {
        put(self.record.as_mut(), 16, 0);
        let b = self.record.as_ref();
        let bytes = if self.contiguous() {
            self.extent()
        } else {
            wide(b, 8)
        };
        free(self.addresses(), bytes, word(b, 32) & 0x400 != 0);
    }
}
