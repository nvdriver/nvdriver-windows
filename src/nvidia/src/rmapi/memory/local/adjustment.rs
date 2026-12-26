//! Ordinary single-device adjustment between physical reservation and
//! descriptor construction. Both workspace records are caller-owned pool
//! allocations. Shallow copies share one auxiliary record.
use super::{descriptor::Contiguous, physical::Boundary, put, wide, word, Reservation, NO_MEMORY};
use crate::surface::layout::{Attributes, Geometry, Kinds, Policy, Request, QUERY};
use nv_win_abi::NvStatus;

const WORK: usize = 0xc0;
const AUX: usize = 20;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub layout: Policy,
    pub kinds: Kinds,
    /// G+A89 set and 1401AA340 clear. Query-mode work bypasses it.
    pub preserve_kind: bool,
    /// System +E0, bytes. Zero selects the 4 KiB default.
    pub global_alignment: u64,
}

pub struct Adjustment<B> {
    sidecar: B,
    data: B,
    prepared: bool,
}
fn set(b: &mut [u8], off: usize, value: u64) {
    b[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Adjustment<B> {
    /// 14054D247 and 14064E6D0. The reference at +90 is represented
    /// by ownership of sidecar, never by a pointer in the scalar data.
    pub fn begin(
        p: &[u8; 128],
        client: u32,
        ancestor_handle: u32,
        mut pool: impl FnMut(usize) -> Option<B>,
    ) -> Result<Self, NvStatus> {
        let mut take = |n| {
            let mut b = pool(n)?;
            if b.as_mut().len() != n {
                return None;
            }
            b.as_mut().fill(0);
            Some(b)
        };
        let mut data = take(WORK).ok_or(NO_MEMORY)?;
        let mut sidecar = take(AUX).ok_or(NO_MEMORY)?;
        let d = data.as_mut();
        let a = sidecar.as_mut();
        for (to, from) in [
            (0, 0),
            (8, 16),
            (12, 12),
            (16, 20),
            (0x44, 24),
            (0x48, 28),
            (0x4c, 32),
            (0x50, 36),
            (0xa4, 104),
        ] {
            put(d, to, word(p, from));
        }
        for (to, from) in [(0, 24), (4, 28), (8, 8), (16, 4)] {
            put(a, to, word(p, from));
        }
        for offset in [0x18, 0x78, 0x80] {
            set(d, offset, wide(p, 64));
        }
        put(d, 0x98, client);
        put(d, 0x9c, ancestor_handle);
        let flags = word(p, 8);
        set(
            d,
            32,
            if flags & 0x180 != 0 {
                wide(p, 72)
            } else {
                4096
            },
        );
        if flags & 16 != 0 {
            set(d, 0x38, wide(p, 80));
            set(d, 0x88, wide(p, 80));
        } else {
            set(d, 0x38, u64::MAX);
        }
        Ok(Self {
            data,
            sidecar,
            prepared: false,
        })
    }
    pub fn data(&self) -> &[u8] {
        self.data.as_ref()
    }
    pub fn sidecar(&self) -> &[u8] {
        self.sidecar.as_ref()
    }

    /// 14064EBF0, uncompressed local allocation with the ordinary page
    /// callbacks and a zero-returning +1F8. The caller must keep the
    /// device and policy stable and release the reservation on failure.
    #[inline(never)]
    pub fn adjust(
        &mut self,
        p: &mut [u8; 128],
        config: &Config,
        mut pool: impl FnMut(usize) -> Option<B>,
        mut diagnostic: impl FnMut(u32),
    ) -> Result<NvStatus, Boundary> {
        self.prepared = false;
        let d = self.data.as_mut();
        let a = self.sidecar.as_mut();
        let ty = word(a, 16);
        if wide(p, 64) == 0 || ty > 17 {
            return Ok(NvStatus::INVALID_ARGUMENT);
        }
        let mut req = Request {
            size: wide(d, 24),
            flags: word(a, 8),
            attributes: Attributes {
                primary: word(d, 0x44),
                secondary: word(d, 0x48),
            },
        };
        if req.flags & 0x80010 != 0
            || req.attributes.primary & 0x3400 != 0
            || req.attributes.secondary & 0x2000c != 8
        {
            return Err(Boundary::Unsupported);
        }
        // 140305BC0 and 14064EC6B. Class bits 01 and 11 are
        // reclassified before selecting the page encoding.
        let class = req.attributes.primary & 0x0600_0000;
        let local = class == 0 || req.flags & (1 << 24) != 0;
        if class & 0x0200_0000 != 0 {
            req.attributes.primary &= !0x0600_0000;
            if !local {
                req.attributes.primary |= 0x0200_0000;
            }
            put(d, 0x44, req.attributes.primary);
        }
        if config
            .layout
            .normalize(&mut req, word(d, 0x98), word(d, 0x4c))
            .is_none()
        {
            return Ok(NvStatus(0x40));
        }
        put(d, 0x44, req.attributes.primary);
        put(d, 0x48, req.attributes.secondary);
        let mut geom = Geometry {
            size: req.size,
            alignment: wide(d, 32),
        };
        let st = config.layout.align(&req, &mut geom, 0, 0);
        set(d, 24, geom.size);
        set(d, 32, geom.alignment);
        if st != NvStatus::OK {
            return Ok(st);
        }
        // 140305BF0 and 1406E31F0. A fresh sidecar starts with kind
        // zero. All uncompressed type-table entries resolve below 8.
        let mut scratch = || pool(WORK).filter(|b| b.as_ref().len() == WORK);
        let prepared = if let Some(mut tmp) = scratch() {
            let work = tmp.as_mut();
            work.copy_from_slice(d);
            let kind = if config.preserve_kind && req.flags & QUERY == 0 {
                word(a, 12)
            } else {
                config.kinds.select(ty, 0)
            };
            put(a, 12, kind);
            put(work, 0x4c, kind);
            put(work, 0x48, (req.attributes.secondary & !3) | 1);
            d.copy_from_slice(work);
            true
        } else {
            diagnostic(0x749);
            false
        };
        p[24..44].copy_from_slice(&d[0x44..0x58]);
        if !prepared {
            self.cancel(pool, diagnostic)?;
            return Ok(NO_MEMORY);
        }
        set(d, 0x80, geom.size);
        put(p, 16, word(d, 8));
        put(p, 20, word(d, 16));
        let mut align = geom.alignment.wrapping_add(1);
        if req.flags & 8 != 0 && local {
            let unit = if config.global_alignment == 0 {
                4096
            } else {
                config.global_alignment
            };
            // 14064EEE0. Divide before multiplying. A nonrepresentable
            // common unit uses the all-ones sentinel and a diagnostic.
            let (mut x, mut y) = (align, unit);
            while y != 0 {
                (x, y) = (y, x % y);
            }
            align = if align == 0 {
                unit
            } else if let Some(bytes) = (align / x).checked_mul(unit) {
                bytes
            } else {
                diagnostic(0x3d9);
                u64::MAX
            };
        }
        set(p, 72, align);
        set(d, 32, align.wrapping_sub(1));
        self.prepared = true;
        Ok(NvStatus::OK)
    }

    /// 1403075E0 takes a shallow copy even on an earlier pool failure.
    /// The ordinary uncompressed path owns no compression reference.
    pub(super) fn cancel(
        &mut self,
        mut pool: impl FnMut(usize) -> Option<B>,
        mut diagnostic: impl FnMut(u32),
    ) -> Result<(), Boundary> {
        self.prepared = false;
        if let Some(mut tmp) = pool(WORK).filter(|b| b.as_ref().len() == WORK) {
            tmp.as_mut().copy_from_slice(self.data());
            if word(self.sidecar(), 8) & QUERY == 0 && (8..=14).contains(&word(self.data(), 0x4c)) {
                return Err(Boundary::NeedsRecovery);
            }
        } else {
            diagnostic(0x780);
        }
        Ok(())
    }

    /// 14054C380, ordinary preallocated contiguous case. Only a
    /// successful adjustment produces a usable logical extent.
    pub fn bind<D: AsRef<[u8]> + AsMut<[u8]>, R: AsRef<[u8]> + AsMut<[u8]>>(
        &mut self,
        reservation: Reservation<R>,
        pool: impl FnOnce(usize) -> Option<D>,
    ) -> Result<Contiguous<D, R>, (NvStatus, Reservation<R>)> {
        if !self.prepared {
            return Err((NvStatus::INVALID_ARGUMENT, reservation));
        }
        self.prepared = false;
        let d = self.data();
        Contiguous::bind(reservation, wide(d, 0x80), word(d, 0x4c), word(d, 4), pool)
    }
}
