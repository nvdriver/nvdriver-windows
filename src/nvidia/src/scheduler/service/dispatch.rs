//! E50A00. The ordinary list delegates extended type 8 to a separate
//! controller. Selection and object resolution precede serialization.
//! Only the token fields are fetched under that serialization.
use super::{Bank, Binding, Buffer, Issue, Mapping, Request, Ring, RingError, Tracking, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub member: u32,
    pub sequence: u32,
    pub bank: Bank,
    pub tokens: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alternate {
    pub member: u32,
    pub sequence: u32,
    pub argument: u64,
}

/// The provider pins the selected controller, record, object and resolved
/// target. An absent handle still permits the observed diagnostic paths.
/// Index accesses require an independently checked backing extent.
pub trait Provider {
    fn read(&mut self, index: u32) -> Result<u64, RingError>;
    fn count(&mut self) -> u32;
    fn load_fence(&mut self);
    fn diagnostic(&mut self);
    fn members(&mut self) -> u32;
    fn select(&mut self, member: u32) -> bool;
    fn sequence(&mut self, key: u32) -> u32;
    fn object(&mut self, key: u32) -> bool;
    /// DFC680 tests C8. Save the target via C8.v58 or B8 respectively.
    fn delegated(&mut self) -> bool;
    fn indirect(&mut self) -> bool;
    fn direct(&mut self) -> bool;
    fn enabled(&mut self) -> bool;
    /// Own the controller through the last publication. A scheduler
    /// yielding on Pending must preserve exclusive ownership without
    /// carrying a stack lock handle across calls.
    fn acquire(&mut self);
    fn release(&mut self);
    fn token(&mut self, key: u32, high: bool) -> u32;
    fn target_flags(&mut self) -> u8;
    fn set_target_flags(&mut self, value: u8);
    /// Operation 4 extracts the byte from a DWORD. Operation 5 reads it directly.
    fn object_bits(&mut self, wide: bool) -> u8;
    fn set_object_bits(&mut self, value: u8);
    fn alternate_members(&mut self) -> u32;
    fn argument(&mut self, key: u32) -> u64;
    fn select_alternate(&mut self, member: u32);
}

/// A Pending operation resumes without repeating completed packets.
/// Errors here report local mapping or transport failures. The dispatcher
/// does not use an inner driver return value as its own status.
pub trait Delivery {
    fn emit(&mut self, packet: Packet) -> Result<(), RingError>;
    fn flush(&mut self) -> Result<(), RingError>;
    fn alternate(&mut self, packet: Alternate) -> Result<(), RingError>;
}

pub struct Channel<'a, W> {
    pub buffer: &'a mut Buffer,
    pub ring: &'a mut Ring,
    pub tracking: &'a mut Tracking,
    pub writer: &'a mut W,
}

/// Adapter for the mapped paired producer. The selected owner retains
/// its partial E542D0 until it has staged all words.
pub trait Owner {
    type Writer: Writer;
    fn binding(&mut self, member: u32) -> Result<(Mapping, Binding, bool), RingError>;
    fn pending(&mut self) -> &mut Option<Issue>;
    fn channel(&mut self) -> Channel<'_, Self::Writer>;
    fn issue_alternate(&mut self, packet: Alternate) -> Result<(), RingError>;
}
impl<T: Owner> Delivery for T {
    fn emit(&mut self, p: Packet) -> Result<(), RingError> {
        let mut issue = if let Some(issue) = self.pending().take() {
            issue
        } else {
            let (mapping, binding, cap66) = self.binding(p.member)?;
            Request {
                mapping,
                bank: p.bank,
                sequence: p.sequence,
                tokens: p.tokens,
                binding,
                cap66,
            }
            .begin()?
        };
        let ch = self.channel();
        let result = issue.stage(ch.buffer, ch.ring, ch.tracking, ch.writer);
        if result == Err(RingError::Pending) {
            *self.pending() = Some(issue)
        }
        result
    }
    fn flush(&mut self) -> Result<(), RingError> {
        let ch = self.channel();
        ch.buffer.flush(ch.ring, ch.writer)
    }
    fn alternate(&mut self, p: Alternate) -> Result<(), RingError> {
        self.issue_alternate(p)
    }
}

#[derive(Clone, Copy)]
enum Step {
    Read,
    Pair(Packet, Option<bool>),
    Other(Alternate),
    Flush,
    Release,
    Done(Result<(), RingError>),
}

#[must_use]
pub struct Operation {
    index: u32,
    member: u32,
    step: Step,
}

impl Operation {
    pub const fn new(index: u32, member: u32) -> Self {
        Self {
            index,
            member,
            step: Step::Read,
        }
    }

    fn select(&self, io: &mut impl Provider) -> Result<Step, RingError> {
        let raw = io.read(self.index)?;
        let op = (raw >> 42) as u32;
        let key = raw as u32;
        if matches!(op, 0 | 8) {
            io.diagnostic()
        }
        if key >= io.count() {
            return Ok(Step::Done(Ok(())));
        }
        io.load_fence();
        let member = self.member;
        if member >= io.members() {
            io.diagnostic()
        }
        let channel = io.select(member);
        let sequence = io.sequence(key);
        let object = io.object(key);
        let target = op != 6
            && object
            && if io.delegated() {
                io.indirect()
            } else {
                io.direct()
            };
        if !channel || !io.enabled() {
            return Ok(Step::Done(Ok(())));
        }
        io.acquire();
        if !object {
            io.diagnostic();
            // No valid backing for the byte access in these two arms.
            if matches!(op, 4 | 5) {
                io.release();
                return Ok(Step::Done(Err(RingError::InvalidInterval)));
            }
        }
        let pair = |bank, tokens, change| {
            Step::Pair(
                Packet {
                    sequence,
                    member,
                    bank,
                    tokens,
                },
                change,
            )
        };
        Ok(match op {
            1..=3 => {
                let high = if op == 1 { io.token(key, true) } else { 0 };
                let low = io.token(key, false);
                let bank = if op == 3 {
                    Bank::Release
                } else {
                    Bank::Register
                };
                pair(bank, [low, high], target.then_some(op != 3))
            }
            4..=6 => {
                if op != 6 {
                    if member >= 8 {
                        io.diagnostic()
                    }
                    let mask = 1u32.rotate_left(member) as u8;
                    let old = io.object_bits(op == 4);
                    if op == 5 {
                        io.set_object_bits(old | mask);
                        return Ok(Step::Release);
                    }
                    io.set_object_bits(old & !mask);
                }
                pair(Bank::Release, [0, 0], None)
            }
            7 => {
                if member >= io.alternate_members() {
                    io.diagnostic()
                }
                let argument = io.argument(key);
                io.select_alternate(member);
                Step::Other(Alternate {
                    member,
                    sequence,
                    argument,
                })
            }
            _ => Step::Flush,
        })
    }

    /// Retain the operation and the same owner on Pending. A terminal
    /// local error releases ownership and cannot replay earlier work.
    pub fn advance(&mut self, io: &mut (impl Provider + Delivery)) -> Result<(), RingError> {
        use Step::*;
        loop {
            let result = match self.step {
                Read => self.select(io),
                Pair(p, change) => io.emit(p).map(|()| {
                    if let Some(set) = change {
                        let flags = io.target_flags();
                        io.set_target_flags(if set { flags | 0x20 } else { flags & !0x20 });
                    }
                    Flush
                }),
                Other(p) => io.alternate(p).map(|()| Release),
                Flush => io.flush().map(|()| Release),
                Release => {
                    io.release();
                    Ok(Done(Ok(())))
                }
                Done(status) => return status,
            };
            self.step = match result {
                Ok(step) => step,
                Err(RingError::Pending) => return Err(RingError::Pending),
                Err(e) => {
                    if !matches!(self.step, Read) {
                        io.release()
                    }
                    Done(Err(e))
                }
            }
        }
    }
}

/// Run from ordinary::Device::operate with the pending slot owned by
/// that traversal. A different record cannot take over a stalled call.
pub fn operate(
    pending: &mut Option<Operation>,
    index: u32,
    member: u32,
    io: &mut (impl Provider + Delivery),
) -> Result<(), RingError> {
    let op = pending.get_or_insert_with(|| Operation::new(index, member));
    if op.index != index || op.member != member {
        return Err(RingError::InvalidCursor);
    }
    let status = op.advance(io);
    if status != Err(RingError::Pending) {
        *pending = None;
    }
    status
}
