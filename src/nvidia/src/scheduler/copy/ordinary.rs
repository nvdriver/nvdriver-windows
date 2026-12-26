//! E37C80, after the caller has selected a class-zero private list.
//! The list, context, resource owners and mappings must stay pinned
//! until both PB boundaries and all descriptor edits have completed.
//! This traversal does not confer ownership on an arbitrary address.
use crate::{
    channels::GpEntry,
    scheduler::{
        push::Buffer,
        ring::{decode, pack, Controller, Event, Ring, RingError},
    },
};

pub struct Slot {
    pub mode: u32,
    pub owned: bool,
}

/// 87660 result and the selected member's mapping after the operation.
pub struct Resolution {
    pub status: u32,
    pub offset: u64,
    pub bytes: u64,
    pub base: u64,
    pub extent: u64,
}

pub trait Device: Controller {
    fn member(&mut self) -> u32;
    /// Resolve v48 then v278 for the current context node, returning
    /// byte 6 of the engine when present.
    fn engine(&mut self) -> Option<u8>;
    fn enabled(&mut self) -> bool;
    fn base(&mut self) -> u64;
    fn start(&mut self) -> u32;
    fn end(&mut self) -> u32;
    fn count(&mut self) -> u32;
    /// Reload the table mapping and bounds-check each access. A write
    /// immediately following a read uses that same checked slot.
    fn read(&mut self, index: u32) -> Result<u64, RingError>;
    fn write(&mut self, index: u32, value: u64);
    /// The two outputs are independently optional. Leave absent ones alone.
    fn initial(&mut self, put: u32);
    fn cursor(&mut self, put: u32);
    fn load_fence(&mut self);
    fn diagnostic(&mut self);
    fn absolute_flag(&mut self) -> bool;

    /// Select and retain the manager before sampling either feature.
    fn manager(&mut self) -> bool;
    fn cap51(&mut self) -> bool;
    fn global(&mut self) -> bool;
    /// Resolve a backed slot in the retained manager. A missing mapping
    /// is different from an owner mismatch on a mapped slot.
    fn slot(&mut self, index: u32, member: u32) -> Result<Slot, RingError>;
    fn ready(&mut self, index: u32) -> bool;
    fn resolve(&mut self, index: u32, member: u32) -> Resolution;
    /// Clear the owner, then atomically decrement the manager count.
    fn release(&mut self, index: u32);

    /// E50A00 runs on the selected device controller. The provider owns
    /// its sub-operation across Pending, including any prior emission.
    fn operate(&mut self, index: u32, member: u32) -> Result<(), RingError>;
}

fn absolute(io: &mut impl Device) -> bool {
    io.engine().is_some_and(|flags| flags & 1 != 0) && io.enabled()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Resolved {
    pub address: u64,
    pub bytes: u64,
    pub status: u32,
}

/// E2CBF0 consumes a slot even when the operation fails or its mode
/// is inactive. The zero-length status adjustment follows the release.
pub fn consume(io: &mut impl Device, index: u32, member: u32) -> Result<Resolved, RingError> {
    let slot = io.slot(index, member)?;
    let mut result = Resolved {
        address: 0,
        bytes: 0,
        status: 0,
    };
    if !slot.owned {
        io.diagnostic();
    } else if slot.mode == 4 {
        if !io.ready(index) {
            io.diagnostic();
        }
        let r = io.resolve(index, member);
        result.address = r.base.wrapping_add(r.offset);
        result.bytes = r.bytes;
        result.status = r.status;
        if result.address.wrapping_add(r.bytes) > r.base.wrapping_add(r.extent) {
            io.diagnostic();
        }
    }
    io.release(index);
    if result.bytes == 0 {
        result.status = 0xc000_0001;
    }
    Ok(result)
}

#[derive(Clone, Copy)]
enum After {
    Next,
    Relative(u64),
    Mark,
}

#[derive(Clone, Copy)]
enum Step {
    Prefix,
    Read,
    Operate,
    Mark(u32),
    Insert(GpEntry, After),
    Advance(After),
    Finish,
    Done,
}

#[must_use]
pub struct Walk {
    member: u32,
    base: u64,
    count: u32,
    index: u32,
    step: Step,
}

impl Walk {
    pub fn begin(io: &mut impl Device) -> Self {
        let member = io.member();
        if !absolute(io) {
            io.diagnostic();
        }
        Self {
            member,
            base: 0,
            count: 0,
            index: 0,
            step: Step::Prefix,
        }
    }

    fn select(&self, word: u64, r: &Ring, io: &mut impl Device) -> Result<Step, RingError> {
        let (x, bytes) = decode(word);
        let tag = (word >> 40) & 3;
        let kind = if tag == 3 { (word >> 32) & 0xff } else { tag };
        let skip = Step::Advance(After::Next);
        match kind {
            8 if bytes != 8 * 4 => Ok(Step::Operate),
            7 if bytes == 0 => {
                let manager = io.manager();
                if io.cap51() && io.global() && manager {
                    let range = consume(io, word as u32, self.member)?;
                    if range.status as i32 >= 0 {
                        return Ok(Self::emit(range.address, range.bytes, After::Mark, r, io));
                    }
                }
                Ok(Step::Mark(1))
            }
            0 if absolute(io) => {
                if x < self.base && bytes != 0 {
                    return Ok(skip);
                }
                if x >= self.base.wrapping_add(u64::from(io.end())) {
                    return Ok(Step::Finish);
                }
                io.load_fence();
                if !io.absolute_flag() {
                    io.diagnostic();
                }
                Ok(Self::emit(x, u64::from(bytes), After::Next, r, io))
            }
            0 => {
                let next = After::Relative(x);
                if x >= u64::from(io.start())
                    && x + u64::from(bytes) <= u64::from(io.end())
                    && bytes != 0
                {
                    io.load_fence();
                    Ok(Self::emit(
                        self.base.wrapping_add(x),
                        u64::from(bytes),
                        next,
                        r,
                        io,
                    ))
                } else {
                    Ok(Step::Advance(next))
                }
            }
            _ => Ok(skip),
        }
    }

    fn emit(address: u64, bytes: u64, after: After, r: &Ring, io: &mut impl Device) -> Step {
        io.cursor(r.staged());
        if address.wrapping_add(bytes) < address {
            io.diagnostic();
        }
        if bytes == 0 {
            return Step::Advance(after);
        }
        if bytes >= 0x100_0000 {
            io.diagnostic();
        }
        Step::Insert(pack(address, bytes as u32), after)
    }

    /// Resume on the same controller, never repeating a cursor write,
    /// consumed slot, mapped read or completed type 8 operation.
    pub fn advance(
        &mut self,
        b: &mut Buffer,
        r: &mut Ring,
        io: &mut impl Device,
    ) -> Result<(), RingError> {
        use Step::*;
        loop {
            self.step = match self.step {
                Prefix => {
                    b.publish(r, io)?;
                    io.initial(r.staged());
                    self.base = io.base();
                    self.count = io.count();
                    Read
                }
                Read if self.index == self.count => Finish,
                Read => {
                    let word = io.read(self.index)?;
                    self.select(word, r, io)?
                }
                Operate => {
                    io.operate(self.index, self.member)?;
                    Mark(8)
                }
                Mark(count) => {
                    let current = io.read(self.index)?;
                    io.write(
                        self.index,
                        (current & ((1 << 42) - 1)) | (u64::from(count) << 42),
                    );
                    io.issue(Event::Fence);
                    Advance(After::Next)
                }
                Insert(entry, after) => {
                    r.append(io, entry)?;
                    Advance(after)
                }
                Advance(After::Mark) => Mark(1),
                Advance(After::Relative(x)) if x >= u64::from(io.end()) => Finish,
                Advance(_) => {
                    self.index += 1;
                    Read
                }
                Finish => {
                    b.publish(r, io)?;
                    Done
                }
                Done => return Ok(()),
            };
        }
    }
}
