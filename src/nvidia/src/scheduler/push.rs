//! CPU producer for an R620 channel push buffer. The owner must keep the
//! CPU and GPU mappings live and serialize reservations and publication.
//! A reservation may publish older bytes before the next method is written.

use super::ring::{pack, Controller, Event, Interval, Ring, RingError};

/// The caller validates the mapped extent before constructing Buffer.
/// The word offset is relative to the payload, excluding tracking rows.
pub trait Writer: Controller {
    /// E306C0 diagnoses a large request before inspecting cached credit.
    fn reservation_warning(&mut self);
    fn write(&mut self, offset: u32, words: &[u32]);
}

/// 140010EA0. The subchannel is already in header bits 13..15.
/// The narrow form still reserves six DWORDs before writing five.
pub(crate) fn semaphore(
    wide: bool,
    sub: u32,
    address: u64,
    value: u32,
    control: u32,
) -> ([u32; 6], usize) {
    let (lo, hi) = (address as u32, (address >> 32) as u32);
    if wide {
        ([0x2005_0017 | sub, lo, hi, value, 0, control], 6)
    } else {
        ([0x2004_0004 | sub, hi, lo, value, control, 0], 5)
    }
}

/// Short E30C80 release for a subchannel already shifted into place.
pub(super) fn release(tracked: bool, sub: u32) -> ([u32; 4], usize) {
    if tracked {
        ([0x2001_001e | sub, 1, 0x2001_000d | sub, 0x2800_0000], 4)
    } else {
        ([0x2001_0014 | sub, 0, 0, 0], 2)
    }
}

pub struct Buffer {
    gpu: u64,
    usable: u32,
    cursor: u32,
    pending: u32,
    credit: u32,
    flushing: bool,
}

impl Buffer {
    /// A controller with a 64-DWORD tail reservation. The usable limit
    /// is exclusive. Pending is the first unsubmitted DWORD.
    pub fn new(
        gpu: u64,
        usable: u32,
        cursor: u32,
        pending: u32,
        credit: u32,
    ) -> Result<Self, RingError> {
        if gpu == 0
            || gpu & 3 != 0
            || !(9..=u32::MAX / 4 - 64).contains(&usable)
            || gpu.checked_add(4 * u64::from(usable)).is_none()
            || pending > cursor
            || cursor > usable
            || credit > usable - cursor
        {
            return Err(RingError::InvalidCursor);
        }
        Ok(Self {
            gpu,
            usable,
            cursor,
            pending,
            credit,
            flushing: false,
        })
    }

    pub fn cursor(&self) -> u32 {
        self.cursor
    }
    pub fn pending(&self) -> u32 {
        self.pending
    }
    pub fn credit(&self) -> u32 {
        self.credit
    }

    /// 140e306c0, 140e30b90. Some commands reserve more words than
    /// they consume. A cached reservation bypasses the wrap test.
    /// On Pending, retry the same write after the scheduler resamples.
    pub fn append(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Writer,
        reserve: u32,
        words: &[u32],
    ) -> Result<(), RingError> {
        self.append_with(ring, io, reserve, words, || {})
    }

    pub(super) fn append_with(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Writer,
        reserve: u32,
        words: &[u32],
        before: impl FnOnce(),
    ) -> Result<(), RingError> {
        if words.is_empty() || words.len() > reserve as usize {
            return Err(RingError::InvalidCount);
        }
        self.reserve(ring, io, reserve)?;
        before();
        self.commit(io, words)
    }

    /// E30B90 after a successful reservation. Some commands sample
    /// their encoding after reserve has published the prior interval.
    pub(super) fn commit(&mut self, io: &mut impl Writer, words: &[u32]) -> Result<(), RingError> {
        if words.is_empty() || words.len() > self.credit as usize {
            return Err(RingError::InvalidCount);
        }
        io.write(self.cursor, words);
        self.cursor += words.len() as u32;
        self.credit -= words.len() as u32;
        Ok(())
    }

    /// Some producers reserve before testing their optional object slots.
    pub(super) fn reserve(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Writer,
        reserve: u32,
    ) -> Result<(), RingError> {
        // A pending wrap resumes inside this reservation, after the
        // warning. A returning diagnostic still allows an exact fit.
        if !self.flushing && reserve > (self.usable + 64) / 3 {
            io.reservation_warning();
        }
        if reserve == 0 || reserve > self.usable {
            return Err(RingError::InvalidCount);
        }
        if reserve > self.credit {
            if reserve >= self.usable - self.cursor {
                self.flush(ring, io)?;
                self.cursor = 0;
                self.pending = 0;
            }
            self.credit = reserve;
        }
        Ok(())
    }

    /// 140e30a90. Fence once before reading out the interval and once
    /// per GP slot before a changed PUT. Keep progress if credits run
    /// out between chunks. An empty interval has no side effects.
    pub fn flush(&mut self, ring: &mut Ring, io: &mut impl Controller) -> Result<(), RingError> {
        self.publish_interval(ring, io, true, true)
    }

    /// 140E30130 with its second argument set goes straight to
    /// 140E2FE60. Only the per-chunk store fences apply here.
    pub(super) fn publish(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Controller,
    ) -> Result<(), RingError> {
        self.stage(ring, io, true)
    }

    /// E30130. A deferred interval advances the GP producer without
    /// publishing PUT. Both routes consume the same pending bytes.
    pub(super) fn stage(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Controller,
        publish: bool,
    ) -> Result<(), RingError> {
        self.publish_interval(ring, io, false, publish)
    }

    fn publish_interval(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Controller,
        initial_fence: bool,
        publish: bool,
    ) -> Result<(), RingError> {
        if self.pending == self.cursor {
            return Ok(());
        }
        if initial_fence && !self.flushing {
            io.issue(Event::Fence);
            self.flushing = true;
        }
        while self.pending != self.cursor {
            let bytes = (4 * (self.cursor - self.pending)).min(Interval::CHUNK);
            let addr = self.gpu + 4 * u64::from(self.pending);
            ring.append(io, pack(addr, bytes))?;
            if publish {
                ring.publish(io);
            }
            self.pending += bytes / 4;
        }
        self.flushing = false;
        Ok(())
    }
}

/// E30C80 reserves eight words before committing a selector-dependent
/// prefix. The final wait always uses the original subchannel.
pub(super) fn extended_release(selector: u32, address: u64, next: u32) -> ([u32; 8], usize) {
    let (hi, lo) = ((address >> 32) as u32, address as u32);
    match selector {
        0 | 1 => {
            let control = if selector == 0 {
                0x1000_f010
            } else {
                0x1000_0000
            };
            (
                [
                    0x2004_06c0 | (selector << 13),
                    hi,
                    lo,
                    next,
                    control,
                    0,
                    0,
                    0,
                ],
                5,
            )
        }
        5 => (
            [
                0x2003_8090,
                hi,
                lo,
                next,
                0x2001_80c1,
                0,
                0x2001_80c1,
                0x30000,
            ],
            8,
        ),
        _ => ([0x2003_8090, hi, lo, next, 0x2001_80c0, 12, 0, 0], 6),
    }
}
