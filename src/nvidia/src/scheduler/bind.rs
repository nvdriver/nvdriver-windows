//! 621.01 physical channel startup (140e4c840). Object words come from
//! successful 906f0101 lookups on this channel. The owner holds those
//! objects and the mapped scheduler view until the work retires.

use super::{
    push::{Buffer, Writer},
    ring::{Ring, RingError},
};

/// A successfully queried record can carry a zero DWORD. Presence
/// follows the wrapper pointer independently of the binding value.
#[derive(Clone, Copy, Default)]
pub struct Bindings {
    pub inline: Option<u32>,
    pub twod: Option<u32>,
    pub compute: Option<u32>,
    pub copy: Option<u32>,
    pub graphics: Option<u32>,
    pub software: Option<u32>,
}

/// Object slots in the order visited by 140e42f70. Each channel only
/// populates the slots for its engine. C+310 precedes C+9f0 in this walk.
#[derive(Default)]
pub struct Delegated {
    pub adapter_flags: u32,
    pub timed: [Option<u32>; 9],
    pub special: Option<u32>,
    pub plain: [Option<u32>; 11],
    pub fixed: [Option<u32>; 2],
}

pub struct Channel {
    pub role: u32,
    pub descriptor_flags: u32,
    pub engine: u32,
    pub flags: u32,
    pub skip_compute_bind: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    UnsupportedRole,
    MissingBinding,
    MissingView,
    ReservationExceeded,
}

#[derive(PartialEq, Eq)]
enum Phase {
    Main,
    Software,
    Publish,
    Done,
}

/// CPU-side plan only. No writes occur until issue. Keep the same plan
/// and exclusive channel ownership on RingError::Pending.
#[must_use]
pub struct Program {
    words: [u32; 41],
    used: usize,
    reserve: u32,
    software: Option<u32>,
    phase: Phase,
}

impl Channel {
    pub fn prepare(
        &self,
        caller_flags: u32,
        objects: Bindings,
        notify: Option<u64>,
    ) -> Result<Program, Error> {
        self.prepare_inner(caller_flags, objects, notify, None)
    }

    pub fn prepare_delegated(
        &self,
        caller_flags: u32,
        objects: &Delegated,
        software: Option<u32>,
    ) -> Result<Program, Error> {
        self.prepare_inner(
            caller_flags,
            Bindings {
                software,
                ..Default::default()
            },
            None,
            Some(objects),
        )
    }

    fn prepare_inner(
        &self,
        caller_flags: u32,
        objects: Bindings,
        notify: Option<u64>,
        delegated: Option<&Delegated>,
    ) -> Result<Program, Error> {
        let mut p = Program::empty();
        if (self.descriptor_flags & 0x0208_0000 != 0 && self.flags & 0x0100_0000 != 0)
            || self.engine == 0
            || (self.flags & 0x40 != 0 && caller_flags & 8 == 0)
        {
            return Ok(p);
        }
        if self.flags & 0x400 == 0 {
            if objects.software.is_none() {
                return Err(Error::MissingBinding);
            }
            p.software = objects.software;
        }
        p.phase = Phase::Main;
        match self.role {
            1 | 0x16..=0x18 | 0x24 => {
                p.reserve = 45;
                let va = notify.filter(|n| *n != 0).ok_or(Error::MissingView)?;
                if objects.compute.is_none() {
                    return Err(Error::MissingBinding);
                }
                p.bind(2, objects.inline)?;
                if objects.twod.is_some() {
                    p.bind(3, objects.twod)?;
                    p.extend(&[
                        0x2001_6222,
                        1,
                        0x2001_60a4,
                        0,
                        0x2001_60a7,
                        0,
                        0x2001_60ab,
                        3,
                        0x2001_6201,
                        0xcf,
                        0x2004_6210,
                        0,
                        1,
                        0,
                        1,
                        0x2004_6214,
                        0,
                        0,
                        0,
                        0,
                        0x2004_6230,
                        0,
                        1,
                        0,
                        1,
                    ])?;
                }
                p.bind(4, objects.copy)?;
                if objects.graphics.is_some() {
                    p.bind(0, objects.graphics)?;
                    p.address(0, va)?;
                }
                if !self.skip_compute_bind {
                    p.bind(1, objects.compute)?;
                }
                p.address(1, va)?;
            }
            0xb..=0x10 | 0x1d => {
                p.reserve = 2;
                if objects.copy.is_none() {
                    return Err(Error::MissingBinding);
                }
                p.bind(4, objects.copy)?;
            }
            2 | 0xa | 0x13..=0x15 | 0x1a | 0x1e..=0x23 | 0x25..=0x2e | 0x35..=0x3b => {
                p.reserve = 14;
                let slots = delegated.ok_or(Error::MissingBinding)?;
                let value = if slots.adapter_flags & 0xf8_0000 == 0 {
                    0x5fff_fffe
                } else {
                    0x18_6a00
                };
                for word in slots.timed {
                    p.timed(word, value)?;
                }
                p.timed(slots.special, 0x0fff_ffff)?;
                for word in slots.plain {
                    p.bind(4, word)?;
                }
                for word in slots.fixed {
                    p.timed(word, 0x18_6a00)?;
                }
            }
            _ => return Err(Error::UnsupportedRole),
        }
        Ok(p)
    }
}

impl Program {
    fn empty() -> Self {
        Self {
            words: [0; 41],
            used: 0,
            reserve: 0,
            software: None,
            phase: Phase::Done,
        }
    }

    fn extend(&mut self, words: &[u32]) -> Result<(), Error> {
        let end = self.used + words.len();
        if end > self.reserve as usize || end > self.words.len() {
            return Err(Error::ReservationExceeded);
        }
        self.words[self.used..end].copy_from_slice(words);
        self.used = end;
        Ok(())
    }

    fn bind(&mut self, subchannel: u32, word: Option<u32>) -> Result<(), Error> {
        if let Some(word) = word {
            self.extend(&[0x2001_0000 | subchannel << 13, word])?;
        }
        Ok(())
    }

    fn timed(&mut self, word: Option<u32>, value: u32) -> Result<(), Error> {
        if word.is_some() {
            self.bind(4, word)?;
            self.extend(&[0x2001_8081, value])?;
        }
        Ok(())
    }

    fn address(&mut self, subchannel: u32, va: u64) -> Result<(), Error> {
        self.extend(&[0x2002_0041 | subchannel << 13, (va >> 32) as u32, va as u32])
    }

    pub fn done(&self) -> bool {
        self.phase == Phase::Done
    }

    pub fn issue(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        io: &mut impl Writer,
    ) -> Result<(), RingError> {
        if self.phase == Phase::Main {
            if self.used == 0 {
                buffer.reserve(ring, io, self.reserve)?;
            } else {
                buffer.append(ring, io, self.reserve, &self.words[..self.used])?;
            }
            self.phase = Phase::Software;
        }
        if self.phase == Phase::Software {
            if let Some(token) = self.software {
                buffer.append(ring, io, 2, &[0x2001_a000, token])?;
            }
            self.phase = Phase::Publish;
        }
        if self.phase == Phase::Publish {
            buffer.flush(ring, io)?;
            self.phase = Phase::Done;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "bind_tests.rs"]
mod tests;
