//! Paired paging service on the separate channel selected through
//! A+5df8[member]. 140e50a00 holds that channel's synchronization across
//! emission and publication. The scheduler must retain ownership across
//! Pending. Neither a marker rewrite nor PUT establishes GPU completion.

pub mod dispatch;

use super::{
    push::{Buffer, Writer},
    ring::{Ring, RingError},
};
use crate::paging::{
    paired::{Bank, Mapping},
    table::Tracking,
};

/// 1400a43f0. The input is the old value of the adapter's DWORD.
/// Callers serialize the update or use atomic fetch_add.
pub fn control_token(previous: u32) -> u32 {
    0x4000_0000 | (previous.wrapping_add(1) % 0x3fff_ffff + 1)
}

/// Object handle on the service channel. The release subchannel and
/// control differ even though both branches use subchannel 5 for tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// A+3b6c bit 5 set, object at R+2e0.
    Subchannel2(u32),
    /// Bit 5 clear, object at R+2f0.
    Subchannel1(u32),
}

pub struct Request {
    pub mapping: Mapping,
    pub bank: Bank,
    pub sequence: u32,
    pub tokens: [u32; 2],
    pub binding: Binding,
    pub cap66: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Acquire,
    Bind,
    Before(usize),
    Wait(usize),
    Token(usize),
    Release,
    Publish,
    Done,
}

/// One resumable 140e542d0 followed by 140e30a90. The caller resolves
/// the attachment and mapping while the allocation and objects are held.
#[must_use]
pub struct Issue {
    targets: [u64; 2],
    seq: u32,
    tokens: [u32; 2],
    binding: Binding,
    cap66: bool,
    phase: Phase,
}

impl Request {
    pub fn begin(self) -> Result<Issue, RingError> {
        let targets = self
            .mapping
            .targets(self.bank)
            .map_err(|_| RingError::InvalidInterval)?;
        if matches!(
            self.binding,
            Binding::Subchannel1(0) | Binding::Subchannel2(0)
        ) {
            return Err(RingError::InvalidInterval);
        }
        Ok(Issue {
            targets,
            seq: self.sequence,
            tokens: self.tokens,
            binding: self.binding,
            cap66: self.cap66,
            phase: Phase::Acquire,
        })
    }
}

impl Issue {
    /// 140e30c80 reserves eight DWORDs but advances by five for the
    /// extended release. Only then is the new tracking value consumed.
    /// A retry never replays a completed write or a counter increment.
    pub fn advance(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        tracking: &mut Tracking,
        io: &mut impl Writer,
    ) -> Result<(), RingError> {
        self.stage(buffer, ring, tracking, io)?;
        if self.phase == Phase::Publish {
            buffer.flush(ring, io)?;
            self.phase = Phase::Done;
        }
        Ok(())
    }

    /// E542D0 ends at the release method. The dispatcher may update
    /// the resolved object's flags before it publishes this interval.
    fn stage(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        tracking: &mut Tracking,
        io: &mut impl Writer,
    ) -> Result<(), RingError> {
        use Phase::*;
        if matches!(self.phase, Publish | Done) {
            return Ok(());
        }
        let (bind, handle, sub, release_control) = match self.binding {
            Binding::Subchannel2(h) => (0x2001_4000, h, 0, 0x1000_f010),
            Binding::Subchannel1(h) => (0x2001_2000, h, 0x2000, 0x1000_0000),
        };
        let flags = ring.flags();
        let wide = flags & 4 != 0;
        let address = if flags & 0x80 != 0 && self.tokens != [0; 2] {
            tracking.target().map_err(|_| RingError::InvalidInterval)?
        } else {
            0
        };
        let release = |a: u64, s| {
            [
                0x2004_06c0 | sub,
                (a >> 32) as u32,
                a as u32,
                s,
                release_control,
            ]
        };
        loop {
            self.phase = match self.phase {
                Acquire => {
                    let control = if self.cap66 { 0x1000 } else { 0x1001 };
                    let (w, n) =
                        super::push::semaphore(wide, 0, self.targets[0], self.seq, control);
                    buffer.append(ring, io, 6, &w[..n])?;
                    Bind
                }
                Bind => {
                    buffer.append(ring, io, 2, &[bind, handle])?;
                    Before(0)
                }
                Before(2) => Release,
                Before(i) if self.tokens[i] == 0 => Before(i + 1),
                Before(i) if flags & 0x80 != 0 => {
                    let next = tracking.next.wrapping_add(1);
                    let (words, n) = super::push::extended_release(sub >> 13, address, next);
                    buffer.append_with(ring, io, 8, &words[..n], || tracking.next = next)?;
                    Wait(i)
                }
                Before(i) => {
                    let (w, n) = super::push::release(flags & 0x40 != 0, sub);
                    buffer.append(ring, io, n as u32, &w[..n])?;
                    Token(i)
                }
                Wait(i) => {
                    let (w, n) =
                        super::push::semaphore(wide, sub, address, tracking.next, u32::from(!wide));
                    buffer.append(ring, io, 6, &w[..n])?;
                    Token(i)
                }
                Token(i) => {
                    buffer.append(ring, io, 2, &[0x2001_a080, self.tokens[i]])?;
                    Before(i + 1)
                }
                Release => {
                    buffer.append(
                        ring,
                        io,
                        5,
                        &release(self.targets[1], self.seq.wrapping_add(1)),
                    )?;
                    Publish
                }
                Publish | Done => return Ok(()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    mod dispatch_tests;
    extern crate std;
    use super::*;
    use crate::scheduler::{
        ring::{Controller, Event, Get},
        semaphore::Descriptor,
    };
    use std::vec::Vec;

    #[derive(Default)]
    struct TestIo {
        sample: u32,
        log: Vec<Event>,
        words: Vec<u32>,
        offsets: Vec<u32>,
    }

    impl Controller for TestIo {
        fn sample(&mut self, source: Get) -> u32 {
            assert_eq!(source, Get::Tracking);
            self.sample
        }
        fn issue(&mut self, e: Event) {
            self.log.push(e);
        }
    }
    impl Writer for TestIo {
        fn reservation_warning(&mut self) {
            panic!("unexpected reservation warning");
        }
        fn write(&mut self, at: u32, data: &[u32]) {
            self.offsets.push(at);
            self.words.extend_from_slice(data);
        }
    }

    fn response() -> Request {
        Request {
            mapping: Mapping {
                descriptor: Descriptor {
                    base_words: 592,
                    count: 4,
                    stride_bytes: 32,
                },
                engines: 1,
                engine: 0,
                base: 0x0012_3456_7000,
                mapped_bytes: 65536,
            },
            bank: Bank::Register,
            sequence: u32::MAX,
            tokens: [0x4000_0010, 0x4000_0012],
            binding: Binding::Subchannel2(0x5e0001),
            cap66: true,
        }
    }
    fn track() -> Tracking {
        Tracking {
            base: 0x0044_3210_0000,
            rows: 4,
            next: u32::MAX,
        }
    }

    #[test]
    fn tokens_use_the_post_increment_remainder() {
        assert_eq!(control_token(u32::MAX), 0x4000_0001);
        assert_eq!(control_token(0), 0x4000_0002);
        for i in 1..=4 {
            let n = 0x3fff_ffff * i;
            assert_eq!(control_token(n - 2), 0x7fff_ffff);
            assert_eq!(control_token(n - 1), 0x4000_0001);
        }
    }

    #[test]
    fn pending_at_wrap_and_final_put_does_not_duplicate_work() {
        let mut ring = Ring::new(0xed, 16, 15, 15, 1, true).unwrap();
        let mut b = Buffer::new(0x0040_0000, 96, 68, 68, 0).unwrap();
        let mut t = track();
        let mut work = response().begin().unwrap();
        let mut io = TestIo::default();
        assert_eq!(
            work.advance(&mut b, &mut ring, &mut t, &mut io),
            Err(RingError::Pending)
        );
        assert_eq!(
            (t.next, io.words.len(), b.pending(), b.cursor()),
            (0, 21, 68, 89)
        );
        assert_eq!(io.log, [Event::Fence]);
        io.sample = 1;
        assert_eq!(
            work.advance(&mut b, &mut ring, &mut t, &mut io),
            Err(RingError::Pending)
        );
        assert_eq!(
            (t.next, io.words.len(), b.pending(), b.cursor()),
            (1, 39, 0, 18)
        );
        io.sample = u32::MAX;
        for _ in 0..2 {
            work.advance(&mut b, &mut ring, &mut t, &mut io).unwrap();
        }
        assert_eq!(
            (t.next, b.pending(), b.cursor(), ring.published()),
            (1, 18, 18, 1)
        );
        assert_eq!(
            io.log,
            [
                Event::Fence,
                Event::Slot(15, crate::channels::GpEntry(0x5400_0040_0110)),
                Event::Fence,
                Event::Put(0),
                Event::Doorbell,
                Event::Fence,
                Event::Slot(0, crate::channels::GpEntry(0x4800_0040_0000)),
                Event::Fence,
                Event::Put(1),
                Event::Doorbell,
            ]
        );
        assert_eq!(io.offsets, [68, 74, 76, 81, 87, 0, 5, 11, 13]);
        assert_eq!(io.words[3], u32::MAX);
        assert_eq!(
            (io.words[11], io.words[16], io.words[24], io.words[29]),
            (0, 0, 1, 1)
        );
        assert_eq!(io.words[37], 0);
        assert_eq!(io.words.len(), 39);
    }

    #[test]
    fn pending_before_first_token_and_exact_end_do_not_consume_a_counter() {
        let mut ring = Ring::new(0xed, 16, 15, 15, 1, true).unwrap();
        let mut b = Buffer::new(0x0040_0000, 96, 80, 80, 0).unwrap();
        let mut work = response().begin().unwrap();
        let mut io = TestIo::default();
        let mut t = track();
        for _ in 0..2 {
            assert_eq!(
                work.advance(&mut b, &mut ring, &mut t, &mut io),
                Err(RingError::Pending)
            );
            assert_eq!((io.words.len(), t.next), (8, u32::MAX));
        }
        io.sample = u32::MAX;
        work.advance(&mut b, &mut ring, &mut t, &mut io).unwrap();
        assert_eq!(
            (t.next, b.cursor(), ring.published(), io.words.len()),
            (1, 31, 1, 39)
        );
    }

    #[test]
    fn narrow_fallback_and_empty_tokens_keep_credit_and_selector_separate() {
        let mut req = response();
        req.binding = Binding::Subchannel1(7);
        req.cap66 = false;
        req.bank = Bank::Release;
        req.tokens = [0, 0x4000_0022];
        let mut ring = Ring::new(0x40, 16, 0, 0, 16, true).unwrap();
        let mut b = Buffer::new(0x0040_0000, 96, 0, 0, 0).unwrap();
        let mut io = TestIo::default();
        let mut t = track();
        req.begin()
            .unwrap()
            .advance(&mut b, &mut ring, &mut t, &mut io)
            .unwrap();
        assert_eq!(t.next, u32::MAX);
        assert_eq!(
            io.words,
            [
                0x2004_0004,
                0x12,
                0x3456_7980,
                u32::MAX,
                0x1001,
                0x2001_2000,
                7,
                0x2001_201e,
                1,
                0x2001_200d,
                0x2800_0000,
                0x2001_a080,
                0x4000_0022,
                0x2004_26c0,
                0x12,
                0x3456_79a0,
                0,
                0x1000_0000,
            ]
        );
        assert_eq!(b.credit(), 0);
        assert_eq!(ring.published(), 1);
    }

    #[test]
    fn cached_credit_and_chunk_retry() {
        let mut ring = Ring::new(0xed, 16, 15, 15, 2, true).unwrap();
        let mut io = TestIo {
            sample: 1,
            ..TestIo::default()
        };
        let mut b = Buffer::new(0x4000, 0x400000, 0x3ffffe, 0, 2).unwrap();
        b.append(&mut ring, &mut io, 2, &[44, 22]).unwrap();
        assert_eq!(b.cursor(), 0x400000);
        assert_eq!(b.flush(&mut ring, &mut io), Err(RingError::Pending));
        assert_eq!(b.pending(), 0x3fffff);
        assert_eq!(ring.published(), 0);
        io.sample = u32::MAX;
        b.flush(&mut ring, &mut io).unwrap();
        let old = io.log.len();
        b.flush(&mut ring, &mut io).unwrap();
        assert_eq!(io.log.len(), old);
        assert_eq!(b.pending(), 0x400000);
        assert_eq!(ring.published(), 1);
        assert_eq!(io.log.iter().filter(|&&e| e == Event::Fence).count(), 3);
    }
}
