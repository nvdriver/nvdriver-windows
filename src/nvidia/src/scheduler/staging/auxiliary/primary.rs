//! Admitted E38120 work. Processing owns the producer until either a
//! terminal status or a handoff to the secondary controllers.
use super::{Channel, Context, Failure, Range, Report, Selection, INVALID_PARAMETER};
use crate::{
    paging::table::Tracking,
    scheduler::{
        push::{self, Buffer, Writer},
        ring::{self, Ring, RingError},
        staging::Operation,
    },
};

/// An E4D120 call may need fresh ring credit during a retry. Hold the
/// chosen operation and its source mapping across these retries.
pub trait Transfer {
    fn advance(
        &mut self,
        b: &mut Buffer,
        r: &mut Ring,
        tracking: &mut Tracking,
        io: &mut (impl Writer + Report),
    ) -> Result<Option<u32>, RingError>;
}
impl Transfer for Operation<'_> {
    fn advance(
        &mut self,
        b: &mut Buffer,
        r: &mut Ring,
        tracking: &mut Tracking,
        io: &mut (impl Writer + Report),
    ) -> Result<Option<u32>, RingError> {
        Operation::advance(self, b, r, tracking, io)
    }
}

/// The request and the process are pinned for the submission. The
/// implementation must bounds-check all packed reads against its mapping.
pub trait Device<'a>: Context + Writer {
    type Transfer: Transfer;
    /// BE150 reads mode first and only checks member zero for modes 0 or 4.
    fn mode(&mut self) -> u32;
    fn member_zero(&mut self) -> bool;
    fn context_count(&mut self) -> u32;
    fn stream_count(&mut self) -> u32;
    fn exclusion_word(&mut self) -> u64;
    fn saved(&mut self) -> u32;
    fn save(&mut self, value: u32);
    fn cap66(&mut self) -> bool;
    /// Resolve the process anew for each endpoint. Read extent from
    /// that same process only on or above the base.
    fn process_base(&mut self) -> u64;
    fn process_extent(&mut self) -> u64;
    fn raw(&mut self) -> u64;
    fn stride(&mut self) -> u32;
    fn packed(&mut self, index: u32) -> Result<u64, RingError>;
    /// Store only if the caller supplied an output.
    fn cursor(&mut self, value: u32);
    /// Select the channel's address or nested operation with n = 0.
    fn prepare(&mut self, source: u64, ranges: &'a [Range]) -> Result<Self::Transfer, RingError>;
}

fn enabled<'a>(io: &mut impl Device<'a>) -> bool {
    io.mode() & !4 == 0 && io.member_zero()
}
fn streams<'a>(io: &mut impl Device<'a>) -> bool {
    io.stream_count() != 0 && io.exclusion_word() == 0
}
fn report(io: &mut impl Report, why: Failure) {
    io.invalid(why);
    io.diagnostic();
}

/// E0DD70 is a source check. The driver's own GP and PB storage may
/// be inside the excluded interval.
fn valid<'a>(io: &mut impl Device<'a>, address: u64) -> bool {
    let base = io.process_base();
    let why =
        if address >= base && address <= base.wrapping_sub(1).wrapping_add(io.process_extent()) {
            Failure::PrivateAddress(address)
        } else if address > ring::ADDRESS_MASK {
            Failure::AddressLimit(address)
        } else {
            return true;
        };
    io.load_fence();
    report(io, why);
    false
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[must_use]
pub enum Outcome {
    Status(u32),
    Secondary {
        tracking: u64,
        sequence: u32,
        complete: bool,
    },
}

pub(super) fn finish(io: &mut impl Report, complete: bool) -> u32 {
    if complete {
        0
    } else {
        report(io, Failure::Admission);
        INVALID_PARAMETER
    }
}

#[derive(Clone, Copy)]
enum Step {
    Start,
    Signal(u32),
    Flush,
    Source,
    Stage,
    Read,
    Insert(u64, u32),
    Publish,
    Done(Outcome),
}
const REJECT: Step = Step::Done(Outcome::Status(INVALID_PARAMETER));

#[must_use]
pub struct Primary<'a, T> {
    selection: &'a Selection,
    reuse: bool,
    sequence: u32,
    tracking: u64,
    range: usize,
    offset: u32,
    complete: bool,
    transfer: Option<T>,
    step: Step,
}

impl Selection {
    pub fn primary<T: Transfer>(
        &self,
        reuse: bool,
        sequence: u32,
        tracking: &Tracking,
    ) -> Primary<'_, T> {
        Primary {
            selection: self,
            reuse,
            sequence,
            tracking: if tracking.base != 0 && tracking.rows > 1 {
                tracking.base.wrapping_add(32)
            } else {
                0
            },
            range: 0,
            offset: 0,
            complete: false,
            transfer: None,
            step: Step::Start,
        }
    }
}

impl<'a, T: Transfer> Primary<'a, T> {
    fn source(
        &mut self,
        channel: &impl Channel,
        io: &mut impl Device<'a, Transfer = T>,
    ) -> Result<Step, RingError> {
        let raw = io.raw();
        if raw == 0 {
            return Ok(Step::Read);
        }
        if !valid(io, raw) {
            return Ok(REJECT);
        }
        if self.selection.ranges().is_empty() {
            self.complete = true;
            return Ok(Step::Publish);
        }
        if !channel.descriptor_bit(7) {
            report(io, Failure::Admission);
            return Ok(REJECT);
        }
        let source = io
            .raw()
            .wrapping_add(8 * u64::from(self.selection.member().wrapping_mul(io.stride())));
        self.transfer = Some(io.prepare(source, self.selection.ranges())?);
        Ok(Step::Stage)
    }

    fn read(&mut self, r: &Ring, io: &mut impl Device<'a>) -> Result<Step, RingError> {
        let ranges = self.selection.ranges();
        let Some(segment) = ranges.get(self.range) else {
            return Ok(Step::Publish);
        };
        if self.offset == segment.count {
            self.range += 1;
            self.offset = 0;
            return Ok(Step::Read);
        }
        let (address, bytes) = ring::decode(io.packed(segment.first.wrapping_add(self.offset))?);
        if !valid(io, address) || (bytes != 0 && !valid(io, address + u64::from(bytes) - 1)) {
            report(io, Failure::Packed { address, bytes });
            return Ok(REJECT);
        }
        self.offset += 1;
        if self.range + 1 == ranges.len() && self.offset == segment.count {
            self.complete = true;
            io.cursor(r.staged());
        }
        Ok(Step::Insert(address, bytes))
    }

    /// On Pending retain this operation, both cursors and the same
    /// bindings. A reported status describes submission, never retirement.
    pub fn advance(
        &mut self,
        channel: &impl Channel,
        b: &mut Buffer,
        r: &mut Ring,
        tracking: &mut Tracking,
        io: &mut impl Device<'a, Transfer = T>,
    ) -> Result<Outcome, RingError> {
        use Step::*;
        loop {
            self.step = match self.step {
                Start if enabled(io) && streams(io) => {
                    if self.reuse {
                        self.sequence = io.saved()
                    } else {
                        io.save(self.sequence)
                    }
                    Signal(if io.cap66() { 0x10_0001 } else { 0x100_0002 })
                }
                Start => Source,
                Signal(control) => {
                    let (words, n) = push::semaphore(
                        r.flags() & 4 != 0,
                        0,
                        self.tracking,
                        self.sequence,
                        control,
                    );
                    b.append(r, io, 6, &words[..n])?;
                    Flush
                }
                Flush => {
                    b.publish(r, io)?;
                    Source
                }
                Source => self.source(channel, io)?,
                Stage => {
                    let op = self.transfer.as_mut().ok_or(RingError::InvalidInterval)?;
                    if let Some(cursor) = op.advance(b, r, tracking, io)? {
                        io.cursor(cursor);
                        self.complete = true;
                        Publish
                    } else {
                        report(io, Failure::Admission);
                        REJECT
                    }
                }
                Read => self.read(r, io)?,
                Insert(address, bytes) => {
                    if bytes != 0 {
                        r.append(io, ring::pack(address, bytes))?;
                    }
                    Read
                }
                Publish => {
                    io.load_fence();
                    r.publish(io);
                    let secondary = if enabled(io) && !self.reuse {
                        if io.context_count() != 0 {
                            io.diagnostic()
                        }
                        streams(io)
                    } else {
                        false
                    };
                    Done(if secondary {
                        Outcome::Secondary {
                            tracking: self.tracking,
                            sequence: self.sequence,
                            complete: self.complete,
                        }
                    } else {
                        Outcome::Status(finish(io, self.complete))
                    })
                }
                Done(out) => return Ok(out),
            };
        }
    }
}
