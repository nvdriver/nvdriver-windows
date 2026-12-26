//! E4D860. Headers live in the PB. The data following each inline
//! header is supplied by a separate GP descriptor into the source list.
use super::{
    Buffer, Failure, Operation, Phase, Report, Request, Ring, RingError, Tracking, Writer,
};
use crate::scheduler::{push, ring::pack};

const CHUNK: u32 = 2047;

/// Hold the channel's +2F0 record and its capability owner through
/// staging. The binding value is independent of record presence.
#[derive(Clone, Copy)]
pub struct Inline<'a> {
    pub binding: u32,
    pub sequence: u32,
    pub cap66: &'a dyn Fn() -> bool,
}

#[derive(Clone, Copy)]
enum Step {
    Setup(u32),
    Credit,
    Segment,
    Header,
    Publish,
    Source,
    Complete,
    Wait(u64, u32),
}

#[derive(Clone, Copy)]
pub(super) struct State<'a> {
    inline: Inline<'a>,
    step: Step,
    index: usize,
    offset: u32,
    left: u32,
    segment: u32,
    source: u64,
}

impl<'a> Request<'a> {
    pub fn nested(self, destination: u64, inline: Inline<'a>) -> Result<Operation<'a>, RingError> {
        let mut op = self.address(destination)?;
        let n = u32::try_from(op.request.ranges.len()).map_err(|_| RingError::InvalidCount)?;
        let estimate = n.max(op.total.div_ceil(CHUNK));
        let extra = estimate
            .checked_mul(2)
            .and_then(|x| x.checked_add(2))
            .ok_or(RingError::InvalidCount)?;
        let words = extra
            .checked_mul(10)
            .and_then(|x| x.checked_add(26))
            .ok_or(RingError::InvalidCount)?;
        op.required = op
            .required
            .checked_add(extra)
            .ok_or(RingError::InvalidCount)?;
        op.request.reserve += extra;
        op.check_end = false;
        op.phase = Phase::Nested(State {
            inline,
            step: Step::Setup(words),
            index: 0,
            offset: 0,
            left: op.total,
            segment: 0,
            source: 0,
        });
        Ok(op)
    }
}

impl<'a> Operation<'a> {
    // Each step has at most one operation which can return Pending.
    // A pending attempt leaves the previous phase and source intact.
    pub(super) fn nested_step(
        &mut self,
        mut s: State<'a>,
        b: &mut Buffer,
        r: &mut Ring,
        t: &Tracking,
        io: &mut (impl Writer + Report),
    ) -> Result<Phase<'a>, RingError> {
        use Step::*;
        let req = &self.request;
        let k = r.capacity();
        s.step = match s.step {
            Setup(words) => {
                b.append(
                    r,
                    io,
                    words,
                    &[
                        0x2001_2000,
                        s.inline.binding,
                        0x2001_2651,
                        1,
                        0x2001_2061,
                        1,
                        0x2001_2064,
                        0,
                    ],
                )?;
                if self.required > k {
                    self.reject(
                        io,
                        Failure::Capacity {
                            available: k,
                            required: self.required,
                        },
                    );
                    return Ok(self.phase);
                }
                Credit
            }
            Credit => {
                r.ensure(io, self.required)?;
                self.start = r.staged().wrapping_add(req.reserve + 2) % k;
                // The estimate uses the aggregate length. Check actual
                // chunk pairs, including a physical split, before any
                // source descriptor can be published.
                let mut budget = req.reserve;
                let mut at = self.start;
                for range in req.ranges {
                    if range.count == 0 {
                        break;
                    }
                    let first = range.count.min(k - at);
                    let second = range.count - first;
                    let pairs = first.div_ceil(CHUNK) + second.div_ceil(CHUNK);
                    budget = budget
                        .checked_sub(2 * pairs)
                        .ok_or(RingError::InvalidCount)?;
                    at = if second != 0 {
                        second
                    } else {
                        (at + first) % k
                    };
                }
                self.end = self.start;
                Segment
            }
            Segment if s.left == 0 => {
                if s.index != req.ranges.len() {
                    self.reject(io, Failure::Incomplete);
                    return Ok(self.phase);
                }
                Complete
            }
            Segment => {
                let range = req.ranges.get(s.index).ok_or(RingError::InvalidCount)?;
                let n = (range.count - s.offset).min(k - self.end);
                if n == 0 {
                    self.reject(io, Failure::EmptySegment);
                    return Ok(self.phase);
                }
                let to = self.destination.wrapping_add(u64::from(self.end) * 8);
                s.source = req
                    .source
                    .wrapping_add(u64::from(range.first.wrapping_add(s.offset)) * 8);
                b.commit(
                    io,
                    &[
                        0x2001_2060,
                        n.wrapping_mul(8),
                        0x2002_2062,
                        (to >> 32) as u32,
                        to as u32,
                        0x2001_206c,
                        0x41,
                    ],
                )?;
                self.end = (self.end + n) % k;
                s.segment = n;
                s.left -= n;
                s.offset += n;
                if s.offset == range.count {
                    s.offset = 0;
                    s.index += 1;
                }
                Header
            }
            Header => {
                // Per-range chunking may consume more pairs than the
                // estimate based on the total. Never wrap a fill count.
                if req.reserve < 2 {
                    return Err(RingError::InvalidCount);
                }
                let words = 2 * s.segment.min(CHUNK);
                b.commit(io, &[0x6000_206d | (words << 16)])?;
                Publish
            }
            Publish => {
                b.stage(r, io, req.descriptor_flags & 0x0208_0000 == 0)?;
                Source
            }
            Source => {
                let n = s.segment.min(CHUNK);
                r.append(io, pack(s.source, n * 8))?;
                self.request.reserve -= 2;
                s.source = s.source.wrapping_add(u64::from(n) * 8);
                s.segment -= n;
                if s.segment == 0 {
                    Segment
                } else {
                    Header
                }
            }
            Complete => {
                let a = t.base.wrapping_add(32);
                if t.base == 0 || t.rows <= 1 || a == 0 {
                    self.reject(io, Failure::MissingTracking);
                    return Ok(self.phase);
                }
                b.commit(
                    io,
                    &[
                        0x2003_2077,
                        (a >> 32) as u32,
                        a as u32,
                        s.inline.sequence,
                        0x2001_2060,
                        0,
                        0x2001_206c,
                        0x1021,
                        0x2001_2651,
                        0,
                    ],
                )?;
                Wait(a, u32::from(!(s.inline.cap66)()))
            }
            Wait(address, control) => {
                let (words, n) = push::semaphore(
                    r.flags() & 4 != 0,
                    0x2000,
                    address,
                    s.inline.sequence,
                    control,
                );
                b.append(r, io, 6, &words[..n])?;
                return Ok(Phase::Stage);
            }
        };
        Ok(Phase::Nested(s))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::scheduler::{
        ring::{Controller, Event, Get},
        staging::Range,
    };
    use std::vec::Vec;

    #[derive(Default)]
    struct Io {
        ops: Vec<Event>,
        words: Vec<u32>,
        failure: Option<Failure>,
        diagnostics: u32,
        get: u32,
    }
    impl Controller for Io {
        fn sample(&mut self, _: Get) -> u32 {
            self.get
        }
        fn issue(&mut self, e: Event) {
            self.ops.push(e)
        }
    }
    impl Writer for Io {
        fn reservation_warning(&mut self) {
            panic!()
        }
        fn write(&mut self, offset: u32, words: &[u32]) {
            assert_eq!(offset as usize, self.words.len());
            self.words.extend_from_slice(words);
        }
    }
    impl Report for Io {
        fn diagnostic(&mut self) {
            assert!(self.failure.is_some());
            self.diagnostics += 1
        }
        fn invalid(&mut self, reason: Failure) {
            self.failure = Some(reason);
        }
    }
    fn operation(ranges: &[Range], reserve: u32) -> Operation<'_> {
        Request {
            source: 0x10_0000_0000,
            ranges,
            padding: 0x22_0000_1000,
            reserve,
            descriptor_flags: 0,
        }
        .nested(
            0x23_ffff_ffc0,
            Inline {
                binding: 0,
                sequence: 55,
                cap66: &|| true,
            },
        )
        .unwrap()
    }
    fn run(op: &mut Operation<'_>, ring: &mut Ring, io: &mut Io) -> Result<Option<u32>, RingError> {
        let mut t = Tracking {
            rows: 4,
            base: 0x1200_0000,
            next: u32::MAX,
        };
        let mut b = Buffer::new(0x1_0000_0000, 512, 0, 0, 0)?;
        op.advance(&mut b, ring, &mut t, io)
    }
    #[test]
    fn wrapping_transfer_uses_one_source_per_segment() {
        let mut io = Io::default();
        let mut r = Ring::new(4, 32, 22, 22, 32, false).unwrap();
        let mut op = operation(
            &[Range {
                first: u32::MAX,
                count: 4,
            }],
            2,
        );
        assert_eq!(run(&mut op, &mut r, &mut io), Ok(Some(1)));
        assert_eq!((r.published(), r.free()), (2, 20));
        let slots: Vec<_> = io
            .ops
            .iter()
            .filter_map(|e| match e {
                Event::Slot(i, q) => Some((*i, *q)),
                _ => None,
            })
            .collect();
        assert_eq!(slots.len(), 8);
        assert_eq!(slots[1], (23, pack(0x17_ffff_fff8, 16)));
        assert_eq!(slots[3], (25, pack(0x10_0000_0008, 16)));
        assert_eq!(
            &io.words[io.words.len() - 6..],
            &[0x2005_2017, 0x1200_0020, 0, 55, 0, 0]
        );
    }

    #[test]
    fn retained_credit_wait_does_not_replay_setup() {
        let mut io = Io {
            get: 1,
            ..Io::default()
        };
        let mut r = Ring::new(0, 64, 0, 0, 0, false).unwrap();
        let mut op = operation(&[Range { first: 3, count: 4 }], 2);
        let mut t = Tracking {
            rows: 4,
            base: 0x1200_0000,
            next: 99,
        };
        let mut b = Buffer::new(0x1000_0000, 512, 0, 0, 0).unwrap();
        assert_eq!(
            op.advance(&mut b, &mut r, &mut t, &mut io),
            Err(RingError::Pending)
        );
        assert_eq!(io.words.len(), 8);
        io.get = 0;
        assert_eq!(op.advance(&mut b, &mut r, &mut t, &mut io), Ok(Some(11)));
        assert_eq!(io.words.iter().filter(|&&w| w == 0x20012000).count(), 1);
        assert_eq!(
            &io.words[io.words.len() - 5..],
            &[0x2004_2004, 0, 0x1200_0020, 55, 0]
        );
    }

    #[test]
    fn zero_count_and_no_ranges_have_different_results() {
        for (ranges, expect) in [
            (&[][..], Some(5)),
            (&[Range { first: 0, count: 0 }][..], None),
        ] {
            let mut io = Io::default();
            let mut r = Ring::new(4, 64, 0, 0, 64, false).unwrap();
            assert_eq!(run(&mut operation(ranges, 2), &mut r, &mut io), Ok(expect));
            assert_eq!(io.diagnostics, u32::from(expect.is_none()));
        }
    }

    #[test]
    fn actual_chunk_count_can_exceed_the_estimate() {
        let ranges = [Range {
            first: 0,
            count: 2048,
        }; 3];
        for reserve in 0..=6 {
            let mut io = Io::default();
            let mut r = Ring::new(4, 8192, 0, 0, 8192, false).unwrap();
            let result = run(&mut operation(&ranges, reserve), &mut r, &mut io);
            if reserve < 2 {
                assert_eq!(result, Err(RingError::InvalidCount));
                assert!(io.ops.is_empty());
                assert_eq!(io.words.len(), 8);
            } else {
                assert_eq!(result, Ok(Some(6155 + reserve)));
                assert_eq!(io.words.iter().filter(|&&w| w == 0x6ffe206d).count(), 3);
                assert_eq!(io.words.iter().filter(|&&w| w == 0x6002206d).count(), 3);
            }
        }
    }
}
