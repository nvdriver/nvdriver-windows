//! Ordinary WDDM copy-engine scheduling in 621.01. This builds the
//! command stream from the selected engine, mappings and private record.
//! It does not impersonate an executing GPU or acknowledge a fence.
use super::{
    ring::{decode, pack, Controller, Event, Interval, Ring, RingError},
    semaphore::Layout,
};
use crate::channels::GpEntry;

pub mod ordinary;
pub mod primary;

#[derive(Clone, Copy)]
pub struct Engine {
    pub role: u32,
    pub class: u32,
    pub flags: u32,
    pub preferred: bool,
    /// Bits 0 through 63 of the adapter capabilities.
    pub bits: u64,
    pub cap66: bool,
}

impl Engine {
    // 140e4ba51..bad4 selects mode four. 140e58af0 and 140e548dd
    // independently select the completion by descriptor bit 1 and class.
    fn ordinary_copy(self) -> bool {
        super::prepare::copy_channel(self.role, self.preferred, self.bits & (1 << 25) != 0)
            && self.flags & 2 != 0
            && matches!(
                self.class,
                0xc5b5 | 0xc6b5 | 0xc7b5 | 0xc8b5 | 0xc9b5 | 0xcab5 | 0xcbb5
            )
    }
    fn tracked(self) -> bool {
        self.bits & (1 << 45) != 0 && self.flags & 0x4000 != 0
    }
}

#[derive(Clone, Copy)]
pub struct Channel {
    pub node: u32,
    pub member: u32,
    /// Controller flags B+0, distinct from the enclosing channel flags.
    pub flags: u32,
    /// Channel-visible mapping H+1a0. The allocation's original GPU
    /// address can differ when the same storage has another registration.
    pub registered_base: u64,
    pub mapped_bytes: u64,
    pub reserved_target: u64,
    pub reserved_count: u32,
    /// B+78 when mapped and B+4 is nonzero.
    pub tracking_base: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct Dispatch {
    /// Record +2c. The WDDM fence at +30 has a separate lifetime.
    pub sequence: u32,
    /// Private +1a8 for this member. Absence suppresses both optional writes.
    pub private_count: Option<u32>,
    pub preamble_enabled: bool,
    /// Address and post-increment value from the independent capability
    /// 61 counter. The caller owns the single atomic increment.
    pub counter: Option<(u64, u32)>,
    /// Number of trailing method pairs from scheduler virtual +110.
    pub padding: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Route,
    Mapping,
    Counter,
    Capacity,
}

pub struct Messages {
    flags: u32,
    prefix: u32,
    suffix: u32,
    preamble: Option<GpEntry>,
    target: u64,
    count: u32,
}

impl Channel {
    /// Build a contiguous group after PB reservation and before its
    /// first publication. No output is changed if a binding is absent.
    pub fn encode(
        self,
        engine: Engine,
        layout: &Layout,
        dispatch: Dispatch,
        out: &mut [u32],
    ) -> Result<Messages, Error> {
        if !engine.ordinary_copy() {
            return Err(Error::Route);
        }
        if dispatch.counter.is_some() != (engine.bits & (1 << 61) != 0) {
            return Err(Error::Counter);
        }
        let offsets = layout
            .offsets(self.node, self.member, self.member, self.mapped_bytes)
            .ok_or(Error::Mapping)?;
        let va = |offset: u64| {
            self.registered_base
                .checked_add(offset)
                .filter(|v| *v & 3 == 0 && self.registered_base != 0)
                .ok_or(Error::Mapping)
        };
        let completion = va(offsets.completion)?;
        let early = va(offsets.early)?;
        let gate = va(offsets.gate)?;
        let tracked = engine.tracked();
        let extra = tracked && dispatch.private_count == Some(0);
        let mirror = self.tracking_base.filter(|_| extra);
        let preamble = if extra && dispatch.preamble_enabled {
            let addr = self
                .reserved_target
                .checked_add(0x1f60)
                .ok_or(Error::Mapping)?;
            addr.checked_add(160).ok_or(Error::Mapping)?;
            Some(pack(addr, 160))
        } else {
            None
        };
        if (self.reserved_count > 0 || preamble.is_some())
            && (self.reserved_target == 0
                || self.reserved_target & 3 != 0
                || self.reserved_target.checked_add(4).is_none())
        {
            return Err(Error::Mapping);
        }
        if mirror.is_some_and(|v| v == 0 || v & 3 != 0)
            || dispatch.counter.is_some_and(|(v, _)| v == 0 || v & 3 != 0)
        {
            return Err(Error::Mapping);
        }
        let six = self.flags & 4 != 0;
        let stride = if six { 6 } else { 5 };
        let prefix =
            3 * stride + if tracked { 5 } else { 0 } + if self.flags & 0x40 != 0 { 4 } else { 2 };
        let tail = 6
            + 6 * u32::from(dispatch.counter.is_some())
            + (6 + stride) * u32::from(mirror.is_some());
        let padding = if tracked { dispatch.padding } else { 0 };
        let suffix = padding
            .checked_mul(2)
            .and_then(|n| n.checked_add(tail))
            .ok_or(Error::Capacity)?;
        if suffix > Interval::CHUNK / 4 || (prefix + suffix) as usize > out.len() {
            return Err(Error::Capacity);
        }
        let mut at = 0;
        let mut emit = |words: &[u32]| {
            out[at..at + words.len()].copy_from_slice(words);
            at += words.len();
        };
        let generic = |emit: &mut dyn FnMut(&[u32]), a: u64, s: u32, c: u32| {
            let (w, n) = super::push::semaphore(six, 0, a, s, c);
            emit(&w[..n]);
        };
        let seq = dispatch.sequence;
        let acquire = if engine.cap66 { 0x1000 } else { 0x1001 };
        let release = match (tracked, engine.cap66) {
            (true, true) => 0x0010_0001,
            (true, false) => 0x0100_0002,
            (false, true) => 1,
            (false, false) => 0x0110_0002,
        };
        // 140e57f37..58408. The first wait observes the previous
        // completion. The early release goes to a different table.
        generic(&mut emit, completion, seq.wrapping_sub(1), acquire + 3);
        generic(&mut emit, early, seq, release);
        if tracked {
            emit(&[0x2004_000a, 0, 0, 1, 0x2800_0000]);
        }
        generic(&mut emit, gate, 0xfeed, acquire);
        let (words, n) = super::push::release(self.flags & 0x40 != 0, 0x8000);
        emit(&words[..n]);

        // 140e548dd..54ac3. CE consumes high then low address words.
        emit(&[
            0x2003_8090,
            (completion >> 32) as u32,
            completion as u32,
            seq,
        ]);
        if let Some((addr, value)) = dispatch.counter {
            emit(&[
                0x2001_80c0,
                12,
                0x2003_8090,
                (addr >> 32) as u32,
                addr as u32,
                value,
            ]);
        }
        emit(&[0x2001_80c0, 0x4c]);
        if let Some(a) = mirror {
            emit(&[
                0x2003_8090,
                (a >> 32) as u32,
                a as u32,
                seq,
                0x2001_80c0,
                12,
            ]);
            generic(&mut emit, a, seq, acquire);
        }
        for _ in 0..padding {
            emit(&[0x2001_0002, 0]);
        }
        Ok(Messages {
            flags: self.flags,
            prefix,
            suffix,
            preamble,
            target: self.reserved_target,
            count: self.reserved_count,
        })
    }
}

#[derive(Clone, Copy)]
pub enum Work<'a> {
    /// Ordinary filtered type-zero GP entries (140e37c80).
    Descriptors(&'a [GpEntry]),
    /// Direct chunks from E58977 via E2FE60, each published immediately.
    Direct(&'a [GpEntry]),
}

impl Messages {
    /// Sizes in DWORDs.
    pub fn lengths(&self) -> (u32, u32) {
        (self.prefix, self.suffix)
    }

    pub fn issue<'a>(&'a self, pb: u64, work: Work<'a>) -> Result<Issue<'a>, Error> {
        if pb == 0 || pb & 3 != 0 {
            return Err(Error::Mapping);
        }
        let end = pb
            .checked_add(u64::from(self.prefix) * 4)
            .ok_or(Error::Mapping)?;
        end.checked_add(u64::from(self.suffix) * 4)
            .ok_or(Error::Mapping)?;
        Ok(Issue {
            messages: self,
            work,
            stage: Stage::Preamble,
            body: Body::new(),
            prefix: pack(pb, self.prefix * 4),
            suffix: pack(end, self.suffix * 4),
        })
    }
}

enum Stage {
    Preamble,
    Prefix,
    Body,
    Suffix,
    Done,
}

pub struct Issue<'a> {
    messages: &'a Messages,
    work: Work<'a>,
    stage: Stage,
    body: Body,
    prefix: GpEntry,
    suffix: GpEntry,
}

impl Issue<'_> {
    /// Drive the ordinary success route only. Return the first work slot
    /// and the slot before appending completion. A credit stall leaves
    /// this object positioned at the unexecuted operation.
    pub fn advance(
        &mut self,
        ring: &mut Ring,
        io: &mut impl Controller,
    ) -> Result<(u32, u32), RingError> {
        let m = self.messages;
        if ring.flags() != m.flags || m.count > ring.capacity() {
            return Err(RingError::InvalidCount);
        }
        loop {
            match self.stage {
                Stage::Preamble => {
                    if let Some(v) = m.preamble {
                        ring.append(io, v)?;
                    }
                    self.stage = Stage::Prefix;
                }
                Stage::Prefix => {
                    ring.append(io, self.prefix)?;
                    ring.publish(io);
                    self.stage = Stage::Body;
                }
                Stage::Body => {
                    let (list, direct) = match self.work {
                        Work::Descriptors(gp) => (gp, false),
                        Work::Direct(gp) => (gp, true),
                    };
                    self.body.transfer(
                        m,
                        ring,
                        io,
                        direct,
                        |_, i| list.get(i).copied(),
                        |_| true,
                    )?;
                    // E30A90 before translating the pending CE packet.
                    io.issue(Event::Fence);
                    self.stage = Stage::Suffix;
                }
                Stage::Suffix => {
                    ring.append(io, self.suffix)?;
                    ring.publish(io);
                    self.stage = Stage::Done;
                }
                Stage::Done => return Ok(self.body.bounds()),
            }
        }
    }
}

// Both the contiguous-interval comparator and the live PB producer
// stage these entries in place. Preserve the exact next operation
// after an unavailable credit, including during a wrapped reserve.
enum Next {
    Control,
    Reserve,
    Work,
    Insert(GpEntry),
}

struct Body {
    next: Next,
    index: usize,
    first: u32,
    last: u32,
}
impl Body {
    const fn new() -> Self {
        Self {
            next: Next::Control,
            index: 0,
            first: 0,
            last: 0,
        }
    }
    fn bounds(&self) -> (u32, u32) {
        (self.first, self.last)
    }

    fn transfer<C: Controller>(
        &mut self,
        m: &Messages,
        ring: &mut Ring,
        io: &mut C,
        direct: bool,
        mut read: impl FnMut(&mut C, usize) -> Option<GpEntry>,
        mut record: impl FnMut(primary::Write) -> bool,
    ) -> Result<(), RingError> {
        if matches!(self.next, Next::Control) {
            ring.append(io, GpEntry(1 << 63))?;
            self.next = Next::Reserve;
        }
        if matches!(self.next, Next::Reserve) {
            ring.reserve(io, m.target, m.count)?;
            self.first = ring.staged();
            // E5884B samples the cursor after E30130. The counted
            // E37C80 path samples again before the first descriptor.
            if !record(primary::Write::First(self.first))
                || (!direct && !record(primary::Write::First(self.first)))
            {
                return Err(RingError::InvalidCursor);
            }
            self.next = Next::Work;
        }
        loop {
            // E2FF30 samples GET after packing. A retry inside this
            // loop must not read the mapped descriptor or fence again.
            let entry = if let Next::Insert(entry) = self.next {
                entry
            } else {
                let Some(raw) = read(io, self.index) else {
                    break;
                };
                let entry = if direct {
                    raw // E2FE60 chunks were already encoded by Interval.
                } else {
                    let (address, bytes) = decode(raw.0);
                    if !record(primary::Write::Last(ring.staged())) {
                        return Err(RingError::InvalidCursor);
                    }
                    if bytes == 0 {
                        self.index += 1;
                        continue;
                    }
                    pack(address, bytes)
                };
                self.next = Next::Insert(entry);
                entry
            };
            ring.append(io, entry)?;
            if direct {
                ring.publish(io);
            }
            self.index += 1;
            self.next = Next::Work;
        }
        self.last = ring.staged();
        Ok(())
    }
}
