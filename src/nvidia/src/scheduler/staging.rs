//! GP range staging. The GPU writes the destination entries. The CPU
//! publishes descriptors for the copy and accounts for the reserved
//! region without synthesizing any of the copied entries.
pub mod auxiliary;
mod nested;
pub use nested::Inline;

use super::{
    push::{self, Buffer, Writer},
    ring::{Ring, RingError},
};
use crate::{channels::GpEntry, paging::table::Tracking};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Route {
    Address,
    Nested(u32),
}

impl Route {
    /// E4D120. Supply the shared D98 value only if E28 bit 4 is set.
    pub fn select(channel: u32, flags_3b6c: u8, shared: Option<u32>, n: u32) -> Self {
        if channel & 0x20_0000 != 0 || flags_3b6c & 0x20 == 0 {
            Self::Nested(n)
        } else if let Some(value) = shared {
            Self::Nested(value)
        } else {
            Self::Address
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Range {
    pub first: u32,
    pub count: u32,
}

/// Backing for the source list, destination ring and padding must
/// remain mapped until the transfer has retired.
pub struct Request<'a> {
    pub source: u64,
    pub ranges: &'a [Range],
    pub padding: u64,
    pub reserve: u32,
    pub descriptor_flags: u32,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Failure {
    Admission,
    PrivateAddress(u64),
    AddressLimit(u64),
    Packed { address: u64, bytes: u32 },
    ChangedLimit { requested: u32, current: u32 },
    Range { index: u32, count: u32, total: u32 },
    Capacity { available: u32, required: u32 },
    Incomplete,
    EmptySegment,
    MissingTracking,
    Start,
    End,
}

pub trait Report {
    /// E0DA90, event 2000020F with C000000D, before E1AF40.
    fn invalid(&mut self, reason: Failure);
    fn diagnostic(&mut self);
}

#[derive(Clone, Copy)]
enum Phase<'a> {
    Nested(nested::State<'a>),
    Setup,
    Reserve,
    Credit,
    Release,
    Wait(u64),
    Stage,
    Sentinel,
    Pad,
    Account,
    Done(Option<u32>),
}

#[must_use]
pub struct Operation<'a> {
    request: Request<'a>,
    destination: u64,
    total: u32,
    required: u32,
    start: u32,
    end: u32,
    phase: Phase<'a>,
    check_end: bool,
}

impl<'a> Request<'a> {
    pub fn address(self, destination: u64) -> Result<Operation<'a>, RingError> {
        let total = self
            .ranges
            .iter()
            .try_fold(0u32, |n, r| n.checked_add(r.count))
            .ok_or(RingError::InvalidCount)?;
        let required = total
            .checked_add(self.reserve)
            .and_then(|n| n.checked_add(2))
            .ok_or(RingError::InvalidCount)?;
        Ok(Operation {
            check_end: true,
            request: self,
            destination,
            total,
            required,
            start: 0,
            end: 0,
            phase: Phase::Setup,
        })
    }
}

impl Operation<'_> {
    fn reject(&mut self, io: &mut impl Report, reason: Failure) {
        io.invalid(reason);
        io.diagnostic();
        self.phase = Phase::Done(None);
    }

    // The second reservation covers every range and at most one
    // extra segment at the physical end of the ring.
    fn segments(
        &mut self,
        b: &mut Buffer,
        r: &Ring,
        io: &mut impl Writer,
    ) -> Result<bool, RingError> {
        let k = r.capacity();
        self.start = r.staged().wrapping_add(self.request.reserve + 2) % k;
        self.end = self.start;
        let mut left = self.total;
        for range in self.request.ranges {
            if left == 0 {
                return Ok(false);
            }
            let mut offset = 0;
            loop {
                let length = (range.count - offset).min(k - self.end);
                let from = self
                    .request
                    .source
                    .wrapping_add(u64::from(range.first.wrapping_add(offset)) * 8);
                let to = self.destination.wrapping_add(u64::from(self.end) * 8);
                b.commit(
                    io,
                    &[
                        0x2001_8106,
                        length,
                        0x2002_8100,
                        (from >> 32) as u32,
                        from as u32,
                        0x2002_8102,
                        (to >> 32) as u32,
                        to as u32,
                        0x2001_80c0,
                        0x586,
                    ],
                )?;
                self.end = (self.end + length) % k;
                left -= length;
                offset += length;
                if offset == range.count {
                    break;
                }
            }
        }
        Ok(left == 0)
    }

    /// Retry Pending on this same producer. None means the stock
    /// operation rejected the request and left the output untouched.
    /// A successful index identifies the last slot, never completion.
    pub fn advance(
        &mut self,
        b: &mut Buffer,
        r: &mut Ring,
        tracking: &mut Tracking,
        io: &mut (impl Writer + Report),
    ) -> Result<Option<u32>, RingError> {
        use Phase::*;
        let publish = self.request.descriptor_flags & 0x0208_0000 == 0;
        loop {
            self.phase = match self.phase {
                Nested(state) => self.nested_step(state, b, r, tracking, io)?,
                Setup => {
                    let bytes = self.total.wrapping_mul(8);
                    b.append(
                        r,
                        io,
                        13,
                        &[
                            0x2001_8104,
                            bytes,
                            0x2001_8105,
                            bytes,
                            0x2001_8107,
                            1,
                            0x2002_81c0,
                            0,
                            0,
                            0x2001_81c2,
                            0x0113_5410,
                            0x2001_8097,
                            1,
                        ],
                    )?;
                    if self.required > r.capacity() {
                        self.reject(
                            io,
                            Failure::Capacity {
                                available: r.capacity(),
                                required: self.required,
                            },
                        );
                        return Ok(None);
                    }
                    Reserve
                }
                Reserve => {
                    let words = u32::try_from(self.request.ranges.len())
                        .ok()
                        .and_then(|n| n.checked_mul(10))
                        .and_then(|n| n.checked_add(26))
                        .ok_or(RingError::InvalidCount)?;
                    b.reserve(r, io, words)?;
                    Credit
                }
                Credit => {
                    r.ensure(io, self.required)?;
                    if !self.segments(b, r, io)? {
                        self.reject(io, Failure::Incomplete);
                        return Ok(None);
                    }
                    Release
                }
                Release if r.flags() & 0x80 != 0 => {
                    let a = tracking.target().map_err(|_| RingError::InvalidInterval)?;
                    let next = tracking.next.wrapping_add(1);
                    let (words, n) = push::extended_release(4, a, next);
                    b.append_with(r, io, 8, &words[..n], || tracking.next = next)?;
                    Wait(a)
                }
                Release => {
                    let (words, n) = push::release(r.flags() & 0x40 != 0, 0x8000);
                    b.append(r, io, n as u32, &words[..n])?;
                    Stage
                }
                Wait(a) => {
                    let wide = r.flags() & 4 != 0;
                    let (words, n) =
                        push::semaphore(wide, 0x8000, a, tracking.next, u32::from(!wide));
                    b.append(r, io, 6, &words[..n])?;
                    Stage
                }
                Stage => {
                    b.stage(r, io, publish)?;
                    Sentinel
                }
                Sentinel => {
                    r.append(io, GpEntry(1 << 63))?;
                    Pad
                }
                Pad => {
                    r.pad(io, self.request.padding, self.request.reserve)?;
                    if r.staged() != self.start {
                        self.reject(io, Failure::Start);
                        return Ok(None);
                    }
                    Account
                }
                Account => {
                    r.advance_device(io, self.total)?;
                    if self.check_end && self.end != r.staged() {
                        self.reject(io, Failure::End);
                        return Ok(None);
                    }
                    if publish {
                        r.publish(io);
                    }
                    Done(Some(r.staged().wrapping_sub(1) % r.capacity()))
                }
                Done(out) => return Ok(out),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Route;
    use super::Route::*;
    #[test]
    fn shared_override_only_applies_after_both_initial_selectors() {
        assert_eq!(Route::select(0x1826, 0x20, None, 7), Address);
        assert_eq!(Route::select(0x1826, 0x20, Some(0), 7), Nested(0));
        assert_eq!(Route::select(0x1826, 0, Some(9), 7), Nested(7));
        assert_eq!(Route::select(0x201826, 0x20, Some(9), 7), Nested(7));
    }
}
