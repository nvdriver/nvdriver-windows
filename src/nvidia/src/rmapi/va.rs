//! Device and FERMI_VASPACE_A address-space references on R620.
//!
//! A Device caches a reference on first use. A VA allocation can either
//! create a distinct space or hold an independent reference to an existing
//! one. Object handles, reference indices and the reported VA ID are distinct.
use super::{dma::GB202_BIG_PAGE, rm_class, RmObjectEntry, RmServer, MAX_OBJECTS};
use crate::mmu::{Architecture, K128, K64};
use core::num::NonZeroU16;
use nv_win_abi::NvStatus;

const INVALID_STATE: NvStatus = NvStatus(0x40);
const MIN_VA: u64 = 0x1_0000;
const VA_BITS: u8 = Architecture::Blackwell.capability().va_bits;
const MAX_VA: u64 = (1u64 << VA_BITS) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Space {
    pub low: u64,
    high: u64,
    pub page: u64,
}

impl Space {
    pub const DEFAULT: Self = Self {
        low: MIN_VA,
        high: MAX_VA,
        page: GB202_BIG_PAGE,
    };

    // 14055b9df..bb39 resolves the upper bound independently of the
    // lower default. 14055e4ac..501 performs the final ordering checks.
    fn new(
        base: u64,
        limit: u64,
        page: u32,
        allow_zero: bool,
        round: bool,
        inner: Option<(u64, u64)>,
    ) -> Result<Self, NvStatus> {
        let page = match u64::from(page) {
            0 => GB202_BIG_PAGE,
            K64 | K128 => u64::from(page),
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        };
        let mut high = if limit == 0 { MAX_VA } else { limit };
        if high > MAX_VA {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let inner_high = if let Some((lo, hi)) = inner {
            if lo < MIN_VA || hi < lo || hi > MAX_VA {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            hi
        } else {
            high
        };
        if round {
            let quantum = 1u64 << (VA_BITS - 1);
            high = ((high + quantum) & !(quantum - 1)) - 1;
        }
        let low = if base == 0 && !allow_zero {
            MIN_VA
        } else {
            base
        };
        if low > high || inner_high > high {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(Self { low, high, page })
    }

    fn explicit(p: &[u8]) -> Result<Self, NvStatus> {
        let flags = read32(p, 4);
        let base = read64(p, 40);
        let span = read64(p, 8);
        // 140566090 computes inclusive high before substituting the low.
        let limit = if span == 0 {
            0
        } else {
            base.checked_add(span - 1)
                .ok_or(NvStatus::INVALID_ARGUMENT)?
        };
        let inner = (flags & (1 << 7) != 0).then_some((0x1_0000_0000, 0x1_1fff_ffff));
        Self::new(
            base,
            limit,
            read32(p, 32),
            flags & (1 << 8) != 0,
            flags & 4 != 0,
            inner,
        )
    }

    fn write(self, p: &mut [u8]) {
        p[40..48].copy_from_slice(&self.low.to_le_bytes());
        p[8..16].copy_from_slice(&(self.high - self.low + 1).to_le_bytes());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Device {
    index: u32,
    share: u32,
    flags: u32,
    mode: u32,
    span: u64,
    inner_low: u64,
    inner_high: u64,
}
impl Device {
    pub const EMPTY: Self = Self {
        index: 0,
        share: 0,
        flags: 0,
        mode: 0,
        span: 0,
        inner_low: 0,
        inner_high: 0,
    };
    fn decode(p: &[u8]) -> Result<Self, NvStatus> {
        if p.is_empty() {
            return Ok(Self::EMPTY);
        }
        if p.len() != 56 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let d = Self {
            index: read32(p, 0),
            share: read32(p, 4),
            flags: read32(p, 16),
            span: read64(p, 24),
            inner_low: read64(p, 32),
            inner_high: read64(p, 40),
            mode: read32(p, 48),
        };
        if d.flags & 0x800 != 0 && (d.inner_high == 0 || d.inner_low > d.inner_high)
            || d.flags & 8 != 0 && d.span == 0
            || d.flags & 0x6000 == 0x4000
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(d)
    }
    fn private_space(self) -> Result<Space, NvStatus> {
        let page = match (self.flags >> 9) & 3 {
            0 => 0,
            1 => K64 as u32,
            2 => K128 as u32,
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        };
        let inner = (self.flags & 0x800 != 0).then_some((self.inner_low, self.inner_high));
        let limit = if self.flags & 8 != 0 {
            self.span - 1
        } else {
            0
        };
        Space::new(0, limit, page, false, self.flags & 0x100 != 0, inner)
    }
}

fn read32(bytes: &[u8], offset: usize) -> u32 {
    let mut v = [0; 4];
    v.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(v)
}
fn read64(bytes: &[u8], offset: usize) -> u64 {
    let mut v = [0; 8];
    v.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(v)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reference(NonZeroU16);
impl Reference {
    pub(super) fn index(self) -> usize {
        usize::from(self.0.get()) - 1
    }
}

#[derive(Clone, Copy)]
struct Slot {
    users: u32,
    global: bool,
    space: Space,
}

// One space at most per owning object. The RM server lock serializes
// updates. A zeroed server has no users, including after pool allocation.
pub(super) struct Spaces {
    slots: [Slot; MAX_OBJECTS],
}
impl Spaces {
    const EMPTY: Slot = Slot {
        users: 0,
        global: false,
        space: Space {
            low: 0,
            high: 0,
            page: 0,
        },
    };
    pub const fn new() -> Self {
        Self {
            slots: [Self::EMPTY; MAX_OBJECTS],
        }
    }
    fn create(&mut self, space: Space, global: bool) -> Result<Reference, NvStatus> {
        const {
            assert!(MAX_OBJECTS <= u16::MAX as usize);
        }
        let i = self
            .slots
            .iter()
            .position(|s| s.users == 0)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        let key = NonZeroU16::new((i + 1) as u16).ok_or(INVALID_STATE)?;
        self.slots[i] = Slot {
            users: 1,
            space,
            global,
        };
        Ok(Reference(key))
    }
    fn global(&mut self) -> Result<Reference, NvStatus> {
        if let Some(i) = self.slots.iter().position(|s| s.global && s.users != 0) {
            return self.retain(Reference(
                NonZeroU16::new((i + 1) as u16).ok_or(INVALID_STATE)?,
            ));
        }
        self.create(Space::DEFAULT, true)
    }
    pub fn retain(&mut self, r: Reference) -> Result<Reference, NvStatus> {
        let slot = &mut self.slots[r.index()];
        if slot.users == 0 {
            return Err(INVALID_STATE);
        }
        slot.users = slot
            .users
            .checked_add(1)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        Ok(r)
    }
    pub fn release(&mut self, r: Reference) {
        let slot = &mut self.slots[r.index()];
        debug_assert_ne!(slot.users, 0);
        if slot.users <= 1 {
            *slot = Self::EMPTY;
        } else {
            slot.users -= 1;
        }
    }
    pub(super) fn borrowed(&self, r: Reference) -> &Space {
        &self.slots[r.index()].space
    }
    fn space(&self, r: Reference) -> Space {
        self.slots[r.index()].space
    }
}

impl RmServer {
    pub(super) fn object_index(&self, client: u32, handle: u32) -> Result<usize, NvStatus> {
        if client == handle {
            return Err(NvStatus::INVALID_OBJECT_HANDLE);
        }
        self.objects
            .iter()
            .position(|o| o.in_use && o.h_client == client && o.h_object == handle)
            .ok_or(NvStatus::OBJECT_NOT_FOUND)
    }
    pub(super) fn device_index(&self, client: u32, handle: u32) -> Result<usize, NvStatus> {
        let mut index = self.object_index(client, handle)?;
        let candidate = self.objects[index];
        if candidate.class_id == rm_class::NV20_SUBDEVICE_0 {
            index = self.object_index(client, candidate.h_parent)?;
        }
        if self.objects[index].class_id != rm_class::NV01_DEVICE_0 {
            return Err(NvStatus::INVALID_OBJECT_HANDLE);
        }
        Ok(index)
    }

    // 140848d80 caches only successful acquisitions. A borrowed Device
    // lookup does not itself retain. A second owner's reference does.
    fn device_va(&mut self, i: usize) -> Result<Reference, NvStatus> {
        if let Some(r) = self.objects[i].va {
            return Ok(r);
        }
        let o = self.objects[i];
        let r = if o.device.share == 0 || o.device.share == o.h_client {
            self.acquire_local(o)?
        } else {
            if !self.has_client(o.device.share) {
                return Err(NvStatus::INVALID_OBJECT_HANDLE);
            }
            let j = self
                .objects
                .iter()
                .position(|p| {
                    p.in_use
                        && p.h_client == o.device.share
                        && p.class_id == rm_class::NV01_DEVICE_0
                        && p.device.index == o.device.index
                })
                .ok_or(NvStatus::OBJECT_NOT_FOUND)?;
            let peer = if let Some(r) = self.objects[j].va {
                r
            } else {
                let p = self.objects[j];
                if p.device.share != 0 && p.device.share != p.h_client {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                let r = self.acquire_local(p)?;
                self.objects[j].va = Some(r);
                r
            };
            self.spaces.retain(peer)?
        };
        self.objects[i].va = Some(r);
        Ok(r)
    }

    fn acquire_local(&mut self, o: RmObjectEntry) -> Result<Reference, NvStatus> {
        if o.device.share == 0 {
            self.spaces.global()
        } else {
            self.spaces.create(o.device.private_space()?, false)
        }
    }

    // 1403D6DC8 and selector 3 via 140565EAD. This restriction
    // applies to implicit lookup only, including an already bound VA.
    fn implicit_va(&mut self, i: usize) -> Result<Reference, NvStatus> {
        if self.objects[i].device.mode == 2 {
            return Err(INVALID_STATE);
        }
        self.device_va(i)
    }

    // 1405524A6. The explicit selector is a direct reference to a
    // FERMI_VASPACE_A. There is no implicit Device lookup on this path.
    pub(super) fn virtual_limit(&self, client: u32, h: u32) -> Result<u64, NvStatus> {
        let i = self.object_index(client, h)?;
        let object = &self.objects[i];
        if object.class_id != rm_class::FERMI_VASPACE_A {
            return Err(NvStatus::INVALID_OBJECT_HANDLE);
        }
        let r = object.va.ok_or(NvStatus::INVALID_OBJECT_HANDLE)?;
        Ok(self.spaces.space(r).high)
    }

    pub(super) fn resolve_va(
        &mut self,
        client: u32,
        device: u32,
        handle: u32,
    ) -> Result<Space, NvStatus> {
        let r = self.resolve_reference(client, device, handle)?;
        Ok(self.spaces.space(r))
    }

    pub(super) fn resolve_reference(
        &mut self,
        client: u32,
        device: u32,
        handle: u32,
    ) -> Result<Reference, NvStatus> {
        if handle == 0 {
            if device == 0 {
                return Err(NvStatus::INVALID_OBJECT_HANDLE);
            }
            let i = self.device_index(client, device)?;
            self.implicit_va(i)
        } else {
            let o = self.objects[self.object_index(client, handle)?];
            if o.class_id != rm_class::FERMI_VASPACE_A {
                return Err(NvStatus::INVALID_OBJECT_HANDLE);
            }
            let parent = self.device_index(client, o.h_parent)?;
            if self.objects[parent].device.mode == 1 {
                return Err(INVALID_STATE);
            }
            o.va.ok_or(INVALID_STATE)
        }
    }

    pub(super) fn alloc_va_object(
        &mut self,
        client: u32,
        parent: u32,
        handle: u32,
        class: u32,
        params: &mut [u8],
    ) -> Result<u32, NvStatus> {
        self.check_class(client, parent, handle, class)?;
        let index = self.insert_object(client, parent, handle, class)?;
        if let Err(error) = self.bind_va(index, params) {
            self.release_object(index);
            return Err(error);
        }
        self.finish_object(index)
    }

    fn bind_va(&mut self, i: usize, params: &mut [u8]) -> Result<(), NvStatus> {
        let client = self.objects[i].h_client;
        let o = self.objects[i];
        if o.class_id == rm_class::NV01_DEVICE_0 {
            self.objects[i].device = Device::decode(params)?;
            return Ok(());
        }
        if params.len() != 56 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        // 140565ae7..b2e ordinary (unprivileged) flag checks.
        let flags = read32(params, 4);
        if flags & 8 == 0 && flags & 0x50 != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let parent = self.device_index(client, o.h_parent)?;
        if self.objects[parent].device.mode == 1 {
            return Err(INVALID_STATE);
        }
        let r = match read32(params, 0) {
            0 => self.spaces.create(Space::explicit(params)?, false)?,
            2 => self.spaces.global()?,
            3 => {
                let d = self.implicit_va(parent).map_err(|_| INVALID_STATE)?;
                self.spaces.retain(d)?
            }
            1 => return Err(NvStatus::NOT_SUPPORTED),
            _ => return Err(INVALID_STATE),
        };
        self.objects[i].va = Some(r);
        self.spaces.space(r).write(params);
        Ok(())
    }
}
