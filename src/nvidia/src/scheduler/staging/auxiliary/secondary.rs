//! E38984 secondary streams. Each stream has its own controller.
//! All waits reference the primary tracking row and sequence.
use super::{
    primary::{self, Outcome},
    Report,
};
use crate::scheduler::{
    push::{self, Buffer, Writer},
    ring::{self, Ring, RingError},
};

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Snapshot {
    Before,
    After,
}

/// Pin the selected member and source table until that member finishes.
/// Implementations check the mapping bounds on every lookup. With no Y
/// output, mark and snapshot do nothing. A table may contain more
/// members than there are slots in Y.
pub trait Streams: Report {
    type Bus: Writer;
    /// OR bit 3 into the caller's flags.
    fn mark(&mut self);
    fn count(&mut self) -> u32;
    /// BE0D0. Select the member even for a zero-length stream.
    fn select(&mut self, index: u32) -> Result<bool, RingError>;
    fn entries(&mut self, index: u32) -> u32;
    fn byte_offset(&mut self, index: u32) -> u32;
    /// Resolve F.100 once for this nonempty stream.
    fn open(&mut self) -> Result<(), RingError>;
    fn read(&mut self, word: u64) -> Result<u64, RingError>;
    fn snapshot(&mut self, index: u32, which: Snapshot, cursor: u32);
    fn cap66(&mut self) -> bool;
    fn controller(&mut self) -> (&mut Buffer, &mut Ring, &mut Self::Bus);
    fn tracking_base(&mut self) -> u64;
    fn tracking_rows(&mut self) -> u32;
}

#[derive(Clone, Copy)]
enum Step {
    Start,
    Select,
    Signal(u32),
    Flush,
    Read,
    Insert(u64, u32),
    Tail,
    Completion(u64),
    Publish,
    Next,
    Done(u32),
}

#[must_use]
pub struct Secondary {
    tracking: u64,
    sequence: u32,
    complete: bool,
    member: u32,
    first: u64,
    index: u32,
    step: Step,
}

impl Outcome {
    pub fn secondary(self) -> Option<Secondary> {
        match self {
            Outcome::Status(_) => None,
            Outcome::Secondary {
                tracking,
                sequence,
                complete,
            } => Some(Secondary {
                tracking,
                sequence,
                complete,
                member: 0,
                first: 0,
                index: 0,
                step: Step::Start,
            }),
        }
    }
}

impl Secondary {
    fn snapshot(&self, io: &mut impl Streams, which: Snapshot) {
        if self.member < 18 {
            let cursor = io.controller().1.staged();
            io.snapshot(self.member, which, cursor);
        }
    }

    fn select(&mut self, io: &mut impl Streams) -> Result<Step, RingError> {
        if self.member >= io.count() {
            return Ok(Step::Done(primary::finish(io, self.complete)));
        }
        let present = io.select(self.member)?;
        if !present {
            io.diagnostic()
        }
        if io.entries(self.member) == 0 {
            return Ok(Step::Next);
        }
        // A missing nonempty controller has no valid storage to access.
        if !present {
            return Err(RingError::InvalidCursor);
        }
        self.first = u64::from(io.byte_offset(self.member) >> 3);
        self.index = 0;
        io.open()?;
        self.snapshot(io, Snapshot::Before);
        if self.tracking == 0 {
            io.diagnostic()
        }
        Ok(Step::Signal(if io.cap66() { 0x1003 } else { 0x1004 }))
    }

    fn tail(&self, io: &mut impl Streams) -> Step {
        self.snapshot(io, Snapshot::After);
        let flags = io.controller().1.flags();
        if flags & 0x40 == 0 {
            return Step::Publish;
        }
        if flags & 4 == 0 {
            io.diagnostic()
        }
        let base = io.tracking_base();
        Step::Completion(if base != 0 && io.tracking_rows() > 2 {
            base.wrapping_add(64)
        } else {
            0
        })
    }

    /// Retain this producer and the selected mappings on Pending.
    /// Only the primary result determines the final submission status.
    pub fn advance(&mut self, io: &mut impl Streams) -> Result<u32, RingError> {
        use Step::*;
        loop {
            self.step = match self.step {
                Start => {
                    io.mark();
                    Select
                }
                Select => self.select(io)?,
                Signal(control) => {
                    let (b, r, bus) = io.controller();
                    let (words, n) = push::semaphore(
                        r.flags() & 4 != 0,
                        0,
                        self.tracking,
                        self.sequence,
                        control,
                    );
                    b.append(r, bus, 6, &words[..n])?;
                    Flush
                }
                Flush => {
                    let (b, r, bus) = io.controller();
                    b.publish(r, bus)?;
                    Read
                }
                Read if self.index >= io.entries(self.member) => Tail,
                Read => {
                    let (address, bytes) =
                        ring::decode(io.read(self.first + u64::from(self.index))?);
                    Insert(address, bytes)
                }
                Insert(address, bytes) => {
                    if bytes != 0 {
                        let (_, r, bus) = io.controller();
                        r.append(bus, ring::pack(address, bytes))?;
                    }
                    self.index += 1;
                    Read
                }
                Tail => self.tail(io),
                Completion(address) => {
                    let (b, r, bus) = io.controller();
                    // Reservation may flush a wrapped interval and change
                    // the staged cursor after the caller's snapshot.
                    b.reserve(r, bus, 6)?;
                    let (words, _) = push::semaphore(true, 0, address, r.staged(), 1);
                    b.commit(bus, &words)?;
                    Publish
                }
                Publish => {
                    let (b, r, bus) = io.controller();
                    b.publish(r, bus)?;
                    r.publish(bus);
                    Next
                }
                Next => {
                    self.member += 1;
                    Select
                }
                Done(status) => return Ok(status),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::{
        ring::{Controller, Event, Get},
        staging::{auxiliary::INVALID_PARAMETER, Failure},
    };

    #[derive(Default)]
    struct Bus {
        get: u32,
        writes: usize,
        packets: [[u32; 6]; 2],
        slots: u32,
    }
    impl Controller for Bus {
        fn sample(&mut self, src: Get) -> u32 {
            assert_eq!(src, Get::Tracking);
            self.get
        }
        fn issue(&mut self, e: Event) {
            if let Event::Slot(_, _) = e {
                self.slots += 1
            }
        }
    }
    impl Writer for Bus {
        fn reservation_warning(&mut self) {
            panic!()
        }
        fn write(&mut self, _: u32, words: &[u32]) {
            self.packets[self.writes][..words.len()].copy_from_slice(words);
            self.writes += 1;
        }
    }
    struct Port {
        b: Buffer,
        r: Ring,
        bus: Bus,
        flags: u32,
        selected: u32,
        reads: u32,
        snapshots: [Option<u32>; 2],
        diagnostics: u32,
        absent: bool,
        entries: u32,
    }
    fn port() -> Port {
        Port {
            b: Buffer::new(0x2000, 512, 0, 0, 0).unwrap(),
            r: Ring::new(0x44, 16, 13, 13, 2, false).unwrap(),
            bus: Bus {
                get: 15,
                ..Bus::default()
            },
            flags: 0x100,
            selected: 0,
            reads: 0,
            snapshots: [None; 2],
            diagnostics: 0,
            absent: false,
            entries: 1,
        }
    }
    impl Report for Port {
        fn invalid(&mut self, f: Failure) {
            assert_eq!(f, Failure::Admission)
        }
        fn diagnostic(&mut self) {
            self.diagnostics += 1
        }
    }
    impl Streams for Port {
        type Bus = Bus;
        fn mark(&mut self) {
            assert_eq!(self.flags, 0x100);
            self.flags |= 8
        }
        fn count(&mut self) -> u32 {
            1
        }
        fn select(&mut self, index: u32) -> Result<bool, RingError> {
            assert_eq!(index, 0);
            self.selected += 1;
            Ok(!self.absent)
        }
        fn entries(&mut self, _: u32) -> u32 {
            self.entries
        }
        fn byte_offset(&mut self, _: u32) -> u32 {
            15
        }
        fn open(&mut self) -> Result<(), RingError> {
            Ok(())
        }
        fn read(&mut self, i: u64) -> Result<u64, RingError> {
            assert_eq!(i, 1);
            self.reads += 1;
            Ok((4 << 42) | 0xff_ffff_ffff)
        }
        fn snapshot(&mut self, _: u32, s: Snapshot, n: u32) {
            assert!(self.snapshots[usize::from(s == Snapshot::After)]
                .replace(n)
                .is_none())
        }
        fn cap66(&mut self) -> bool {
            true
        }
        fn controller(&mut self) -> (&mut Buffer, &mut Ring, &mut Bus) {
            (&mut self.b, &mut self.r, &mut self.bus)
        }
        fn tracking_base(&mut self) -> u64 {
            0x1_ffff_fff0
        }
        fn tracking_rows(&mut self) -> u32 {
            3
        }
    }
    fn work(complete: bool) -> Secondary {
        Outcome::Secondary {
            tracking: 0x3_0000_0020,
            sequence: 73,
            complete,
        }
        .secondary()
        .unwrap()
    }

    #[test]
    fn pending_data_does_not_reissue_the_wait_or_reread_the_source() {
        let mut io = port();
        let mut op = work(false);
        assert_eq!(op.advance(&mut io), Err(RingError::Pending));
        assert_eq!(io.snapshots, [Some(13), None]);
        assert_eq!(io.bus.packets[0], [0x20050017, 32, 3, 73, 0, 0x1003]);
        assert_eq!((io.flags, io.bus.slots, io.r.published()), (0x108, 1, 14));
        io.bus.get = 1;
        for _ in 0..2 {
            assert_eq!(op.advance(&mut io), Ok(INVALID_PARAMETER));
        }
        assert_eq!((io.selected, io.reads, io.diagnostics), (1, 1, 1));
        assert_eq!(io.snapshots, [Some(13), Some(15)]);
        assert_eq!(io.bus.packets[1], [0x20050017, 48, 2, 15, 0, 1]);
        assert_eq!((io.bus.slots, io.r.published()), (3, 0));
    }
    #[test]
    fn resolves_missing_member_even_with_zero_count() {
        let mut io = port();
        io.entries = 0;
        io.absent = true;
        assert_eq!(work(true).advance(&mut io), Ok(0));
        assert_eq!((io.selected, io.diagnostics, io.reads), (1, 1, 0));
        assert_eq!((io.bus.writes, io.snapshots), (0, [None; 2]));
    }
    #[test]
    fn missing_nonempty_controller_cannot_report_success() {
        let mut io = port();
        io.absent = true;
        assert_eq!(work(true).advance(&mut io), Err(RingError::InvalidCursor));
        assert_eq!((io.diagnostics, io.reads, io.bus.writes), (1, 0, 0));
    }
}
