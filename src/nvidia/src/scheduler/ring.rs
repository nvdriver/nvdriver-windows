//! WDDM GP staging and publication. The controller owns the mappings and
//! supplies volatile access and ordering. A staged cursor is distinct
//! from the published cursor and neither is a completion observation.
use crate::channels::GpEntry;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RingError {
    InvalidInterval,
    InvalidCursor,
    InvalidCount,
    /// Retry only this operation, retaining all earlier side effects.
    Pending,
}

pub(super) const ADDRESS_MASK: u64 = 0xff_ffff_ffff;

/// Packed ranges in E37C80 and E38120 use DWORD counts. The two tag
/// bits are independent of both the address and the count.
pub(super) fn decode(word: u64) -> (u64, u32) {
    (word & ADDRESS_MASK, ((word >> 42) as u32) * 4)
}

/// 140e2ff30 and 140e30840. The WDDM writer packs all 22 length bits.
/// This is the wire calculation following range selection and validation.
/// It does not validate addresses, grant access or accept a WAIT flag.
pub(super) fn pack(address: u64, bytes: u32) -> GpEntry {
    GpEntry((address & 0xff_ffff_fffc) | (u64::from(bytes & 0xff_fffc) << 40))
}

/// 140e2fe60, 140e301a0 and 140e30a90. A zero byte interval emits no
/// descriptor. The final addresses and lengths lose their low two bits
/// independently in the encoder.
pub struct Interval {
    start: u64,
    end: u64,
}

impl Interval {
    pub const CHUNK: u32 = 0xff_fffc;
    pub fn new(start: u64, end: u64) -> Result<Self, RingError> {
        if start > end {
            return Err(RingError::InvalidInterval);
        }
        Ok(Self { start, end })
    }
}

impl Iterator for Interval {
    type Item = GpEntry;
    fn next(&mut self) -> Option<Self::Item> {
        let left = self.end - self.start;
        if left == 0 {
            return None;
        }
        let bytes = if left >= 0x100_0000 {
            Self::CHUNK
        } else {
            left as u32
        };
        let entry = pack(self.start, bytes);
        self.start += u64::from(bytes);
        Some(entry)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Get {
    Userd,
    Tracking,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Event {
    Sample(Get),
    Slot(u32, GpEntry),
    Fence,
    Put(u32),
    ReadBack,
    Doorbell,
}

/// The caller resolves the tracking row, USERD and doorbell token using
/// the channel bindings before starting a group. Sample reads one DWORD.
pub trait Controller {
    fn sample(&mut self, source: Get) -> u32;
    fn issue(&mut self, event: Event);
}

pub(crate) fn credits(cap: u32, put: u32, get: u32) -> Option<u32> {
    if put >= cap || get >= cap {
        return None;
    }
    Some(if get > put {
        get - put
    } else {
        cap - put + get
    })
}

pub struct Ring {
    flags: u32,
    capacity: u32,
    staged: u32,
    published: u32,
    free: u32,
    sampled: Option<u32>,
    doorbell_bound: bool,
}

impl Ring {
    pub fn new(
        flags: u32,
        capacity: u32,
        staged: u32,
        published: u32,
        free: u32,
        doorbell_bound: bool,
    ) -> Result<Self, RingError> {
        if staged >= capacity || published >= capacity || free > capacity {
            return Err(RingError::InvalidCursor);
        }
        Ok(Self {
            flags,
            capacity,
            staged,
            published,
            free,
            sampled: None,
            doorbell_bound,
        })
    }

    pub(super) fn flags(&self) -> u32 {
        self.flags
    }
    pub(super) fn capacity(&self) -> u32 {
        self.capacity
    }
    pub fn staged(&self) -> u32 {
        self.staged
    }
    pub fn published(&self) -> u32 {
        self.published
    }
    pub fn free(&self) -> u32 {
        self.free
    }
    pub fn sampled(&self) -> Option<u32> {
        self.sampled
    }

    // One observation per attempt. The scheduler can retain its current
    // operation across Pending without spinning at elevated IRQL.
    pub(super) fn refresh(&mut self, io: &mut impl Controller, need: u32) -> Result<(), RingError> {
        let get = if self.flags & 0x40 == 0 {
            io.sample(Get::Userd)
        } else if io.sample(Get::Tracking) == u32::MAX {
            self.staged
        } else {
            io.sample(Get::Tracking)
        };
        self.sampled = Some(get);
        self.free = credits(self.capacity, self.staged, get).ok_or(RingError::InvalidCursor)?;
        if self.free < need {
            return Err(RingError::Pending);
        }
        Ok(())
    }

    fn insert(&mut self, io: &mut impl Controller, entry: GpEntry) {
        io.issue(Event::Slot(self.staged, entry));
        self.free -= 1;
        self.staged += 1;
        if self.staged == self.capacity {
            self.staged = 0;
        }
    }

    /// Ordinary entry, including the standalone control at 140e30070.
    pub fn append(&mut self, io: &mut impl Controller, entry: GpEntry) -> Result<(), RingError> {
        if self.flags & 2 != 0 {
            return Ok(());
        }
        if self.free < 2 {
            self.refresh(io, 2)?;
        }
        self.insert(io, entry);
        Ok(())
    }

    /// E30BF0 after the caller's initial free-space check.
    pub(super) fn ensure(&mut self, io: &mut impl Controller, need: u32) -> Result<(), RingError> {
        if need > self.capacity {
            return Err(RingError::InvalidCount);
        }
        if self.free < need {
            self.refresh(io, need)?;
        }
        Ok(())
    }

    /// E303B0. Account for device-written slots without touching the
    /// entries. Equality forces a sample, then permits an exact fit.
    pub(super) fn advance_device(
        &mut self,
        io: &mut impl Controller,
        count: u32,
    ) -> Result<(), RingError> {
        if count > self.capacity {
            return Err(RingError::InvalidCount);
        }
        if self.free <= count {
            self.refresh(io, count)?;
        }
        self.free -= count;
        self.staged = self.staged.wrapping_add(count) % self.capacity;
        Ok(())
    }

    /// E30840 at the staged cursor followed by the caller's accounting.
    /// Unlike ordinary GP insertion, padding is unconditional.
    pub(super) fn pad(
        &mut self,
        io: &mut impl Controller,
        target: u64,
        count: u32,
    ) -> Result<(), RingError> {
        if count > self.free {
            return Err(RingError::InvalidCount);
        }
        let entry = pack(target, 4);
        for _ in 0..count {
            self.insert(io, entry);
        }
        Ok(())
    }

    /// 140e4bbc6 refreshes even for zero entries. No spare slot is
    /// required by this bulk operation and bit 1 does not suppress it.
    pub fn reserve(
        &mut self,
        io: &mut impl Controller,
        target: u64,
        count: u32,
    ) -> Result<(), RingError> {
        if count > self.capacity {
            return Err(RingError::InvalidCount);
        }
        self.refresh(io, count)?;
        self.pad(io, target, count)
    }

    /// One E2FE60 publication boundary. A changed PUT may expose
    /// previously staged entries even when this entry was suppressed.
    pub fn publish(&mut self, io: &mut impl Controller) {
        io.issue(Event::Fence);
        if self.staged != self.published {
            io.issue(Event::Put(self.staged));
            self.published = self.staged;
            if self.flags & 0x20 != 0 && self.doorbell_bound {
                if self.flags & 0x110 == 0x110 {
                    io.issue(Event::ReadBack);
                }
                io.issue(Event::Doorbell);
            }
        }
    }
}
