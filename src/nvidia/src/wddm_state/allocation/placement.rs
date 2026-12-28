//! Ordinary WDDM allocation placement, NVIDIA 621.01. The RM placement
//! identifier, the handle reported to WDDM, and the Open token have
//! independent lifetimes. The caller supplies actual provider operations.

use super::{AllocationInput, Metadata};
use nv_win_abi::NtStatus;

const MASK: u32 = 0x3c00;
const COMPRESSED: u32 = 0x3000;

/// Adapter and allocation inputs at 1418cabb0, after the layout queries.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub adapter: [u32; 2],
    pub cap0: bool,
    pub cap16: bool,
    pub cap55: bool,
    pub cap88: bool,
    pub linked: bool,
    pub check_range: bool,
    /// Virtual +1b0. This may be zero even when the pitch is nonzero.
    pub padding: u32,
    /// Opaque identity used by the provider. Never dereferenced here.
    pub owner: u64,
    pub route: Route,
}

impl Context {
    // 140dfc830
    fn gpu(self) -> bool {
        matches!(self.adapter, [1 | 4, 1])
    }

    fn mask(self) -> u32 {
        if self.linked && self.cap16 {
            0x3f
        } else {
            0xf
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub broadcast: bool,
    pub index: u32,
}

/// One of 256 entries owned by the adapter, indexed by the primary kind.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub attributes: u32,
}

impl Entry {
    /// At 141994550 a lookup with zero is unconditional. An occupied
    /// entry with different attributes stays resident.
    pub fn resolve(&mut self, id: u32, attributes: u32) -> u32 {
        if id == 0 {
            return self.id;
        }
        if self.id == 0 {
            self.id = id;
            self.attributes = attributes;
        }
        if attributes == self.attributes {
            self.id
        } else {
            id
        }
    }
}

/// 0xb8-byte layout or placement packet before route-specific headers.
pub type Packet = [u32; 0xb8 / 4];

/// Storage and control boundary. Cache access must be serialized by the
/// owner. No cache borrow spans an RM call. A metadata handle is consumed
/// exactly once, including on placement fallback.
pub trait Provider {
    type Handle;
    fn submit(&mut self, route: Route, packet: &mut Packet) -> bool;
    fn release(&mut self, route: Route, id: u32);
    fn entry(&mut self, kind: u8) -> Option<&mut Entry>;
    fn reserve(&mut self, words: [u32; 6]) -> Option<Self::Handle>;
    fn free(&mut self, handle: Self::Handle);
    fn retain_special(&mut self);
    fn release_special(&mut self);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    InvalidParameters,
    Provider,
}

/// Keep this with the backing allocation until final teardown. A rejected
/// allocation can still own metadata even when the placement ID is zero.
#[must_use]
pub struct Resident<H> {
    context: Context,
    kinds: [u8; 3],
    id: u32,
    active: bool,
    flags: u32,
    attributes: u32,
    packing: [u32; 2],
    metadata: Option<H>,
    failure: Option<Failure>,
}

impl<H> Resident<H> {
    /// 1418d0de4..e1a tests the effective ID, independently of the
    /// diagnostic outcome of the request.
    pub fn status(&self) -> Result<(), NtStatus> {
        if self.id == 0 {
            Err(NtStatus::NO_MEMORY)
        } else {
            Ok(())
        }
    }

    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn kinds(&self) -> [u8; 3] {
        self.kinds
    }
    pub fn packing(&self) -> [u32; 2] {
        self.packing
    }
    pub fn metadata(&self) -> Option<&H> {
        self.metadata.as_ref()
    }

    /// 1400a6080, V288
    pub fn alternate(&self) -> bool {
        self.active && self.flags & COMPRESSED != 0
    }

    fn special(&self) -> bool {
        self.alternate() && self.attributes & (1 << 17) == 0 && self.attributes & 3 != 1
    }

    // 1418cd9a0. Only 1 is the non-releasable sentinel.
    fn release(&self, p: &mut impl Provider<Handle = H>, id: u32) {
        if id != 1 && self.context.gpu() {
            p.release(self.context.route, id);
        }
    }

    /// 1418cda20. A cached placement is owned by the adapter. Recheck
    /// the entry on teardown, even on an uncached construction path.
    pub fn retire(&mut self, p: &mut impl Provider<Handle = H>) {
        if self.id != 0 {
            if self.context.gpu() {
                if self.context.cap55 && self.special() {
                    p.release_special();
                }
                let retained = p.entry(self.kinds[0]).is_some_and(|e| e.id == self.id);
                if !retained {
                    self.release(p, self.id);
                }
            }
            self.id = 0;
            self.active = false;
        }
        if let Some(handle) = self.metadata.take() {
            p.free(handle);
        }
    }

    fn bypass(&mut self, p: &mut impl Provider<Handle = H>, packing: [u32; 2]) {
        self.active = true;
        self.id = 1;
        self.packing = packing;
        if self.alternate() && self.attributes & 3 == 0 {
            self.attributes |= 2;
        }
        if self.context.gpu() && self.special() {
            p.retain_special();
        }
    }

    fn apply(&mut self, p: &mut impl Provider<Handle = H>, m: &mut Metadata, q: &Packet) {
        let c = self.context;
        crate::le::idx::fill(&mut self.kinds[1..], q[0xb0 / 4] as u8);
        let mask = c.mask();
        let flags = q[0x74 / 4] & MASK;
        let attrs = q[0x8c / 4] & mask;
        self.flags = (self.flags & !MASK) | flags;
        self.attributes = (self.attributes & !mask) | attrs;
        let requested = q[0x70 / 4];
        let cached = if flags == 0 && self.attributes & 3 != 2 && c.gpu() && !c.linked {
            p.entry(self.kinds[0])
                .map(|e| e.resolve(requested, self.attributes))
        } else {
            None
        };
        self.id = match cached {
            Some(effective) => {
                if effective != requested {
                    self.release(p, requested);
                }
                effective
            }
            None => {
                m.record[0x28..0x2c].copy_from_slice(&requested.to_le_bytes());
                requested
            }
        };
        self.packing = [
            (m.packing[0] & !MASK) | flags,
            (m.packing[1] & !mask) | attrs,
        ];
        self.active = true;
        if !self.alternate() {
            return;
        }

        // 1418cb0c8..11d. B+7d changes before the optional allocation.
        let shift = q[0x98 / 4];
        let alt = q[0x9c / 4];
        let tag = q[0xa0 / 4];
        let first = q[0xa4 / 4];
        let last = q[0xa8 / 4];
        self.kinds[1] = alt as u8;
        self.metadata = p.reserve([shift, alt, first, last, tag, q[0xac / 4]]);
        if self.metadata.is_none() || !c.check_range {
            return;
        }

        let size = u64::from(q[0x40 / 4]) | (u64::from(q[0x44 / 4]) << 32);
        let count = last.wrapping_sub(first).wrapping_add(1);
        if u64::from(count) < size.wrapping_shr(shift) || last == 0 && tag == 0 {
            // 1418cb16d. Keep the published ID, but retire the backing
            // and downgrade to a noncompressed sentinel placement.
            self.retire(p);
            self.id = 1;
            self.active = true;
            self.packing[0] &= !COMPRESSED;
            self.flags &= !COMPRESSED;
            self.kinds = [self.kinds[2]; 3];
        }
    }
}

impl Metadata {
    fn request(&self, input: &AllocationInput, c: Context, kind: u8, q: &mut Packet) {
        let page = if self.providers.page == 4096 {
            0x800000
        } else {
            0x1000000
        };
        q[8 / 4] = 0x13;
        q[0x34 / 4] = self.record_word(0);
        q[0x38 / 4] = (self.record_word(0x24) & !0x1800000) | page;
        q[0x3c / 4] = self.record_word(4);
        q[0x40 / 4] = input.size as u32;
        q[0x44 / 4] = (input.size >> 32) as u32;
        let rows = c.padding.checked_div(input.pitch).unwrap_or(0);
        q[0x48 / 4] = self.record_word(12).wrapping_add(rows.wrapping_mul(2));
        q[0x4c / 4] = self.record_word(8);
        q[0x50 / 4] = input.pitch;
        q[0x58 / 4] = self.record_word(0x38);
        q[0x5c / 4] = self.record_word(0x44);
        q[0x68 / 4] = c.owner as u32;
        q[0x6c / 4] = (c.owner >> 32) as u32;
        q[0x78 / 4] = u32::from(kind);
        q[0x80 / 4] = self.record_word(0x48);
        q[0x84 / 4] = self.record_word(0x4c);
        q[0x88 / 4] = self.record_word(0x50);
    }

    /// 1418cabb0. The three seeds are the results of the preceding
    /// primary and alternate layout queries, never caller output bytes.
    pub fn place<P: Provider>(
        &mut self,
        input: &AllocationInput,
        c: Context,
        kinds: [u8; 3],
        p: &mut P,
    ) -> Resident<P::Handle> {
        self.providers.extended_mask = c.linked && c.cap16;
        let mut r = Resident {
            context: c,
            kinds,
            id: 0,
            active: false,
            flags: self.record_word(0x24),
            attributes: self.record_word(0x50),
            packing: [0; 2],
            metadata: None,
            failure: None,
        };
        if c.cap88 || c.cap55 || c.adapter == [5, 2] {
            r.bypass(p, self.packing);
        } else if r.attributes & 0x30 == 0x30
            || self.restrict_compression(input, c.cap0) && r.flags & COMPRESSED != 0
        {
            r.failure = Some(Failure::InvalidParameters);
        } else {
            let mut q = [0; 0xb8 / 4];
            self.request(input, c, kinds[0], &mut q);
            if c.gpu() && !p.submit(c.route, &mut q) {
                r.failure = Some(Failure::Provider);
            } else {
                r.apply(p, self, &q);
            }
        }
        self.providers.planes = [r.kinds[0], r.kinds[2]];
        self.record[0x24..0x28].copy_from_slice(&r.flags.to_le_bytes());
        self.record[0x50..0x54].copy_from_slice(&r.attributes.to_le_bytes());
        r
    }
}
