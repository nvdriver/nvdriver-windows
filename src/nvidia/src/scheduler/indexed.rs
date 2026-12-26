//! 140E58BD0. The selected indexed producer publishes its semaphore
//! methods before staging the inline list. Eligible destinations wait on
//! that producer using their own controllers and independent cursors.
pub mod dispatch;
pub mod inspection;

use super::{
    publication::{Cache, Source},
    push::{semaphore, Buffer, Writer},
    ring::{Ring, RingError},
    semaphore::Layout,
};
use crate::{
    channels::GpEntry,
    wddm_state::{GpSync, GP_PREFIX_CAPACITY},
};

/// The owner pins the producer's semaphore mapping and tracking rows.
/// Node and member come from the effective context's selectors.
pub struct Binding<'a> {
    pub layout: &'a Layout,
    pub node: u32,
    pub member: u32,
    pub base: u64,
    pub mapped_bytes: u64,
    pub tracking_base: u64,
    pub source: Source,
}

/// After the T.478, controller and replay admission checks. The list
/// contains the inclusive last entry, so one entry is a valid prefix.
pub struct Request<'a> {
    pub sequence: u32,
    pub cap66: bool,
    pub descriptor_flags: u32,
    pub flags_3b6c: u8,
    /// Entry byte from the original private object's 38C column.
    pub processed: bool,
    /// Independent 394 byte from the current record's private object.
    pub skip_prefix: bool,
    pub entries: &'a [u64],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Previous,
    Early,
    Gate,
    Release,
    Publish,
    Prepare,
    Capture,
    Entry(usize),
    Done,
}

/// The owner retains this state and all three object lifetimes across
/// a credit stall. Completion and the outer flush belong to the caller.
#[must_use]
pub struct Prefix<'a> {
    phase: Phase,
    sync: GpSync,
    request: Request<'a>,
    previous: u64,
    early: u64,
    gate: u64,
    start: Option<u32>,
}

impl<'a> Request<'a> {
    pub fn begin(
        self,
        binding: Binding<'_>,
        row: &Cache,
        diagnostic: impl FnMut(&Cache),
    ) -> Result<Prefix<'a>, RingError> {
        if !self.skip_prefix && !(1..=GP_PREFIX_CAPACITY).contains(&self.entries.len()) {
            return Err(RingError::InvalidCount);
        }
        if binding.source.channel == 0
            || binding.base == 0
            || binding.base & 3 != 0
            || binding.tracking_base == 0
            || binding.tracking_base & 3 != 0
        {
            return Err(RingError::InvalidInterval);
        }
        let offsets = binding
            .layout
            .offsets(
                binding.node,
                binding.member,
                binding.member,
                binding.mapped_bytes,
            )
            .ok_or(RingError::InvalidInterval)?;
        let address = |offset| {
            binding
                .base
                .checked_add(offset)
                .ok_or(RingError::InvalidInterval)
        };
        let previous = address(offsets.completion)?;
        let early = address(offsets.early)?;
        let gate = address(offsets.gate)?;
        let sync = GpSync {
            address: binding
                .tracking_base
                .checked_add(0x20)
                .ok_or(RingError::InvalidInterval)?,
            value: self.sequence,
            acquire: !row.matches(binding.source, diagnostic),
        };
        let phase = if self.skip_prefix {
            Phase::Done
        } else if sync.acquire || self.tracked() {
            Phase::Previous
        } else {
            Phase::Release
        };
        Ok(Prefix {
            phase,
            sync,
            request: self,
            previous,
            early,
            gate,
            start: None,
        })
    }

    fn tracked(&self) -> bool {
        self.descriptor_flags & 0x4000 != 0
    }
}

/// E4BA20 depends on the selected engine's objects. The provider must
/// preserve partial progress on Pending, including its bulk reservation.
pub trait Preparation: Writer {
    fn prepare(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        enabled: bool,
    ) -> Result<(), RingError>;
}

impl Prefix<'_> {
    /// Q.58 and Q.A8 are refreshed together, before the first list
    /// entry. A bypass leaves both existing values untouched.
    pub fn list_start(&self) -> Option<u32> {
        self.start
    }

    pub fn advance(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        io: &mut impl Preparation,
    ) -> Result<(), RingError> {
        self.advance_with(buffer, ring, io, |_| {})
    }

    fn advance_with(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        io: &mut impl Preparation,
        mut capture: impl FnMut(u32),
    ) -> Result<(), RingError> {
        use Phase::*;
        let wide = ring.flags() & 4 != 0;
        let cap = self.request.cap66;
        let seq = self.sync.value;
        let tracked = self.request.tracked();
        loop {
            self.phase = match self.phase {
                Previous | Early | Gate | Release => {
                    let (words, n, next) = match self.phase {
                        Previous => {
                            let (w, n) = semaphore(
                                wide,
                                0,
                                self.previous,
                                seq.wrapping_sub(1),
                                if cap { 0x1003 } else { 0x1004 },
                            );
                            (w, n, if tracked { Early } else { Release })
                        }
                        Early => {
                            let (w, n) = semaphore(
                                wide,
                                0,
                                self.early,
                                seq,
                                if cap { 0x101001 } else { 0x1002 },
                            );
                            (w, n, Gate)
                        }
                        Gate => {
                            let (w, n) = semaphore(
                                wide,
                                0,
                                self.gate,
                                0xfeed,
                                if cap { 0x1000 } else { 0x1001 },
                            );
                            (w, n, Release)
                        }
                        _ => {
                            let (w, n) = self.sync.method(wide, cap, false);
                            (w, n, Publish)
                        }
                    };
                    buffer.append(ring, io, 6, &words[..n])?;
                    next
                }
                Publish => {
                    buffer.publish(ring, io)?;
                    if tracked {
                        Prepare
                    } else {
                        Capture
                    }
                }
                Prepare => {
                    io.prepare(buffer, ring, self.request.flags_3b6c & 8 == 0)?;
                    Capture
                }
                Capture => {
                    self.start = Some(ring.staged());
                    capture(ring.staged());
                    Entry(0)
                }
                Entry(i) => {
                    ring.append(io, GpEntry(self.request.entries[i]))?;
                    if i + 1 == self.request.entries.len() {
                        Done
                    } else {
                        Entry(i + 1)
                    }
                }
                Done => return Ok(()),
            };
        }
    }

    /// Start one wait per eligible member or primary, after its own
    /// selection checks. A hit suppresses only the wait at that site.
    pub fn consumer(&self) -> Result<Wait, RingError> {
        if self.phase != Phase::Done {
            return Err(RingError::Pending);
        }
        Ok(Wait {
            sync: self.sync,
            cap66: self.request.cap66,
            phase: if self.sync.acquire && !self.request.processed {
                WaitPhase::Append
            } else {
                WaitPhase::Done
            },
        })
    }
}

enum WaitPhase {
    Append,
    Publish,
    Done,
}

#[must_use]
pub struct Wait {
    sync: GpSync,
    cap66: bool,
    phase: WaitPhase,
}

impl Wait {
    pub fn advance(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        io: &mut impl Writer,
    ) -> Result<(), RingError> {
        if matches!(self.phase, WaitPhase::Append) {
            let (words, n) = self.sync.method(ring.flags() & 4 != 0, self.cap66, true);
            buffer.append(ring, io, 6, &words[..n])?;
            self.phase = WaitPhase::Publish;
        }
        if matches!(self.phase, WaitPhase::Publish) {
            buffer.publish(ring, io)?;
            self.phase = WaitPhase::Done;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::scheduler::{
        ring::{Controller, Event, Get},
        semaphore::Topology,
    };
    use std::vec::Vec;

    #[derive(Default)]
    struct Bus {
        dependency: Option<dependencies::Fixture>,
        sample: u32,
        words: Vec<u32>,
        slots: Vec<u64>,
        fences: usize,
        preparation: usize,
        primary_calls: usize,
        reports: Vec<u32>,
        finishes: usize,
        diagnostics: usize,
        inspections: usize,
        auxiliary: bool,
        steps: Vec<u32>,
        timed: usize,
    }

    impl Controller for Bus {
        fn sample(&mut self, _: Get) -> u32 {
            self.sample
        }
        fn issue(&mut self, event: Event) {
            match event {
                Event::Fence => self.fences += 1,
                Event::Slot(_, e) => self.slots.push(e.0),
                _ => {}
            }
        }
    }

    impl Writer for Bus {
        fn reservation_warning(&mut self) {
            panic!("unexpected reservation warning");
        }
        fn write(&mut self, _: u32, words: &[u32]) {
            self.words.extend_from_slice(words);
        }
    }

    impl Preparation for Bus {
        fn prepare(
            &mut self,
            _: &mut Buffer,
            _: &mut Ring,
            enabled: bool,
        ) -> Result<(), RingError> {
            assert!(enabled);
            self.preparation += 1;
            Ok(())
        }
    }

    fn layout() -> Layout {
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 17,
                    engines: 1,
                    members: 1,
                },
                16384,
                1 << 45,
                None,
            )
            .unwrap();
        layout
    }

    fn binding(layout: &Layout) -> Binding<'_> {
        Binding {
            layout,
            node: 12,
            member: 0,
            base: 0x200000,
            mapped_bytes: 65536,
            tracking_base: 0x10300000,
            source: Source {
                has_clients: true,
                client: 5,
                channel: 7,
            },
        }
    }

    #[test]
    fn a_hit_still_observes_the_descriptor_gate_and_retries_only_the_pending_entry() {
        let map = layout();
        let mut row = Cache::default();
        row.publish(1, 2, binding(&map).source, |_| panic!());
        let mut req = Request {
            sequence: 0,
            cap66: false,
            descriptor_flags: 0x4000,
            flags_3b6c: 0,
            processed: false,
            skip_prefix: false,
            entries: &[0, 42],
        }
        .begin(binding(&map), &row, |_| panic!())
        .unwrap();
        let mut ring = Ring::new(0, 8, 7, 7, 3, false).unwrap();
        let mut buffer = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
        let mut bus = Bus {
            sample: 2,
            ..Default::default()
        };
        assert_eq!(
            req.advance(&mut buffer, &mut ring, &mut bus),
            Err(RingError::Pending)
        );
        assert!(matches!(req.consumer(), Err(RingError::Pending)));
        assert_eq!(req.list_start(), Some(0));
        assert_eq!((ring.staged(), ring.published(), bus.fences), (1, 0, 1));
        assert_eq!(&bus.slots[1..], &[0]);
        assert_eq!(bus.words.len(), 20);
        assert_eq!(bus.words[0], 0x2004_0004);
        assert_eq!((bus.words[3], bus.words[4]), (u32::MAX, 0x1004));
        assert_eq!((bus.words[8], bus.words[9]), (0, 0x1002));
        assert_eq!((bus.words[13], bus.words[14]), (0xfeed, 0x1001));
        assert_eq!((bus.words[17], bus.words[19]), (0x10300020, 0x101002));
        assert_eq!(buffer.credit(), 1);
        bus.sample = 6;
        req.advance(&mut buffer, &mut ring, &mut bus).unwrap();
        req.consumer()
            .unwrap()
            .advance(&mut buffer, &mut ring, &mut bus)
            .unwrap();
        assert_eq!(&bus.slots[1..], &[0, 42]);
        assert_eq!((bus.preparation, bus.words.len(), bus.fences), (1, 20, 1));
    }

    #[test]
    fn a_bypassed_producer_preserves_an_independent_wait_and_its_flush() {
        for processed in [false, true] {
            let map = layout();
            let mut req = Request {
                sequence: 37,
                cap66: true,
                descriptor_flags: 0x4000,
                flags_3b6c: 0,
                processed,
                skip_prefix: true,
                entries: &[],
            }
            .begin(binding(&map), &Cache::default(), |_| panic!())
            .unwrap();
            let mut ring = Ring::new(4, 8, 0, 0, 1, false).unwrap();
            let mut buffer = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
            let mut bus = Bus {
                sample: 1,
                ..Default::default()
            };
            req.advance(&mut buffer, &mut ring, &mut bus).unwrap();
            assert_eq!(req.list_start(), None);
            assert_eq!(bus.preparation, 0);
            let mut wait = req.consumer().unwrap();
            let result = wait.advance(&mut buffer, &mut ring, &mut bus);
            if processed {
                assert_eq!(result, Ok(()));
                assert!(bus.words.is_empty());
            } else {
                assert_eq!(result, Err(RingError::Pending));
                assert_eq!(bus.fences, 0);
                bus.sample = 7;
                wait.advance(&mut buffer, &mut ring, &mut bus).unwrap();
                wait.advance(&mut buffer, &mut ring, &mut bus).unwrap();
                assert_eq!(&bus.words, &[0x2005_0017, 0x10300020, 0, 37, 0, 0x1003]);
                assert_eq!((bus.fences, ring.published()), (1, 1));
            }
        }
    }
    mod dependencies;
    use super::dispatch::*;
    use crate::scheduler::SubmissionRecord;

    impl inspection::Inspection for Bus {
        fn inspect(&mut self, _: Option<&Private>) -> bool {
            self.inspections += 1;
            true
        }
        fn notify(&mut self, _: &mut Private, m: u32, h: u64) -> Result<(), RingError> {
            assert_eq!((m, h), (0, 10));
            self.steps.push(2);
            Err(RingError::Pending)
        }
        fn resume_notification(&mut self, _: &mut Private) -> Result<(), RingError> {
            self.steps.push(4);
            Ok(())
        }
    }
    impl Service for Bus {
        fn primary(&mut self) -> u64 {
            self.primary_calls += 1;
            if self.auxiliary && self.primary_calls > 1 {
                10
            } else {
                0
            }
        }
        fn descriptor_flags(&mut self, n: u32) -> u32 {
            assert_eq!(n, 12);
            0
        }
        fn report(&mut self, id: u32, reason: u32, seq: u32) {
            assert_eq!((reason, seq), (0x65e1000, 99));
            self.reports.push(id);
        }
        fn skip(&self, p: &Private, m: usize) -> bool {
            p.skip[m] != 0
        }
        fn members(
            &mut self,
            _: &mut Private,
            _: Coordinates,
            _: &Prefix<'_>,
            _: &mut SubmissionRecord,
        ) -> Result<Result<(), u32>, RingError> {
            panic!()
        }
        fn start_auxiliary(
            &mut self,
            _: Coordinates,
            h: u64,
            _: &mut SubmissionRecord,
        ) -> Result<(), RingError> {
            assert_eq!(h, 10);
            self.steps.push(1);
            Ok(())
        }
        fn auxiliary(
            &mut self,
            _: &mut Private,
            _: Coordinates,
            _: u64,
            _: &Prefix<'_>,
            _: &mut SubmissionRecord,
        ) -> Result<u32, RingError> {
            self.steps.push(3);
            if self.steps.iter().filter(|n| **n == 3).count() == 1 {
                Err(RingError::Pending)
            } else {
                Ok(0)
            }
        }
        fn dependency(
            &mut self,
            c: Coordinates,
            _: &SubmissionRecord,
        ) -> Result<Option<&mut dyn crate::scheduler::dependency::Access>, RingError> {
            assert!(c.inspect);
            Ok(self
                .dependency
                .as_mut()
                .map(|d| d as &mut dyn crate::scheduler::dependency::Access))
        }
        fn finish(
            &mut self,
            c: Coordinates,
            p: &Private,
            s: &Cursors,
            b: &mut Buffer,
            r: &mut Ring,
        ) -> Result<(), RingError> {
            assert_eq!(p.processed[c.member as usize], 1);
            assert_eq!((s.first, s.first_copy), (1, 1));
            self.finishes += 1;
            b.append(r, self, 2, &[7, 8])
        }
    }
    use crate::rmapi::runlist::continuation::{Continuation, Selection, Selectors};
    impl Selectors for Bus {
        fn node(&self) -> u32 {
            12
        }
        fn member(&mut self) -> u32 {
            0
        }
        fn diagnostic(&mut self) {
            self.diagnostics += 1;
        }
        fn load_fence(&mut self) {}
    }
    impl Continuation for Bus {
        fn mismatch(&mut self, s: Selection) -> bool {
            let (n, m, h) = (s.node, s.member, s.channel);
            assert_eq!((n, m, h), (12, 0, 9));
            true
        }
        fn timing(&mut self) {
            self.timed += 1;
        }
    }

    #[test]
    fn primary_notification_survives_an_auxiliary_stall_without_repetition() {
        let map = layout();
        for count in [0, 1] {
            let mut bus = Bus {
                sample: 6,
                auxiliary: true,
                ..Default::default()
            };
            let mut r = Ring::new(4, 8, 0, 0, 3, false).unwrap();
            let mut b = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
            let mut record = SubmissionRecord::new(99, 5, 2, true);
            let mut f = Private {
                kind: 1,
                flags: 64,
                count,
                ..Default::default()
            };
            let mut s = Cursors::default();
            let setup = Initial {
                binding: binding(&map),
                cache: &Cache::default(),
                buffer: &b,
                ring: &r,
            };
            let Route::Indexed(mut d) = input(true)
                .route(&mut bus, setup, &mut record, Some(&mut f), &mut s)
                .unwrap()
            else {
                panic!()
            };
            if count != 0 {
                assert_eq!(d.advance(&mut b, &mut r, &mut bus), Err(RingError::Pending));
            }
            assert_eq!(d.advance(&mut b, &mut r, &mut bus), Err(RingError::Pending));
            assert_eq!(d.advance(&mut b, &mut r, &mut bus), Ok(0));
            assert_eq!(d.advance(&mut b, &mut r, &mut bus), Ok(0));
            assert_eq!((bus.primary_calls, bus.inspections), (2, 1));
            if count == 0 {
                assert_eq!(bus.steps, [1, 3, 3]);
            } else {
                assert_eq!(bus.steps, [1, 2, 4, 3, 3]);
            }
        }
    }

    #[test]
    fn late_missing_primary_retains_the_prefix_and_final_put_but_suppresses_timing() {
        let map = layout();
        for count in [0, 1] {
            let mut bus = Bus {
                sample: 3,
                ..Default::default()
            };
            let mut r = Ring::new(4, 8, 0, 0, 3, false).unwrap();
            let mut b = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
            let mut record = SubmissionRecord::new(99, 5, 2, true);
            let mut f = Private {
                kind: 1,
                flags: 64,
                count,
                ..Default::default()
            };
            let mut s = Cursors::default();
            let setup = Initial {
                binding: binding(&map),
                cache: &Cache::default(),
                buffer: &b,
                ring: &r,
            };
            let Route::Indexed(mut d) = input(true)
                .route(&mut bus, setup, &mut record, Some(&mut f), &mut s)
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(d.advance(&mut b, &mut r, &mut bus), Err(RingError::Pending));
            assert_eq!((r.staged(), r.published(), bus.finishes), (2, 1, 1));
            bus.sample = 6;
            let status = d.advance(&mut b, &mut r, &mut bus).unwrap();
            assert_eq!(d.advance(&mut b, &mut r, &mut bus), Ok(status));
            assert_eq!(
                (bus.primary_calls, bus.finishes, bus.inspections),
                (2, 1, 1)
            );
            assert_eq!(
                status,
                if count == 0 {
                    0
                } else {
                    INSUFFICIENT_RESOURCES
                }
            );
            assert_eq!(bus.timed, usize::from(count == 0));
            assert_eq!(bus.diagnostics, count as usize);
            if count != 0 {
                assert_eq!(bus.reports, [0x407df502, 0x387df502]);
            }
            assert_eq!((s.before, s.after), (0x500000, 0x500030));
            assert_eq!((s.last, s.last_copy, r.published()), (2, 2, 3));
            assert_eq!(f.processed[0], 1);
        }
    }

    fn input(cap49: bool) -> Input<'static> {
        Input {
            context: Some(Context {
                mode: 1,
                direct: 10,
                indexed: 9,
                pool: true,
            }),
            selected: 9,
            submit_flags: 0,
            cap49,
            cap66: true,
            flags_3b6c: 0,
            entries: &[77],
            rows: 4,
            pb_cpu: 0x500000,
        }
    }

    #[test]
    fn unsupported_replay_diagnoses_before_any_controller_mutation() {
        let map = layout();
        let r = Ring::new(4, 8, 0, 0, 8, false).unwrap();
        let b = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
        let setup = Initial {
            binding: binding(&map),
            cache: &Cache::default(),
            buffer: &b,
            ring: &r,
        };
        let mut record = SubmissionRecord::new(99, 5, 2, true);
        let mut f = Private {
            kind: 1,
            flags: 64,
            ..Default::default()
        };
        f.processed[0] = 1;
        let mut s = Cursors::default();
        let mut bus = Bus::default();
        assert!(matches!(
            input(false).route(&mut bus, setup, &mut record, Some(&mut f), &mut s),
            Ok(Route::Rejected(UNSUPPORTED))
        ));
        assert_eq!(
            (bus.diagnostics, bus.inspections, bus.primary_calls),
            (2, 0, 1)
        );
        assert_eq!(s, Cursors::default());
        assert_eq!(record.flags, 0);
    }
}
