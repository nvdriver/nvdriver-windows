use nv_win_core::{
    channels::GpEntry,
    scheduler::{
        copy::{Channel, Dispatch, Engine, Work},
        ring::{Controller, Event, Get, Ring, RingError},
        semaphore::{Layout, Topology},
    },
};

fn setup() -> (Engine, Channel, Dispatch, Layout) {
    // Captured geometry, synthetic registered VA aliases. Nothing in
    // this fixture advances either progress semaphore.
    let engine = Engine {
        role: 0x1d,
        class: 0xcab5,
        flags: 0x1020e,
        preferred: true,
        bits: (1 << 19) | (1 << 25) | (1 << 45),
        cap66: true,
    };
    let channel = Channel {
        node: 12,
        member: 0,
        flags: 0xed,
        registered_base: 0x1234abc000,
        mapped_bytes: 65536,
        reserved_target: 0x7699234000,
        reserved_count: 96,
        tracking_base: Some(0x12d0000080),
    };
    let dispatch = Dispatch {
        sequence: 1,
        private_count: Some(0),
        preamble_enabled: true,
        counter: None,
        padding: 0,
    };
    let mut layout = Layout::default();
    layout
        .initialize(
            Topology {
                nodes: 17,
                engines: 1,
                members: 1,
            },
            16384,
            engine.bits,
            None,
        )
        .unwrap();
    (engine, channel, dispatch, layout)
}
#[derive(Default)]
struct Sink {
    operations: Vec<Event>,
    polls: Vec<u32>,
}
impl Controller for Sink {
    fn sample(&mut self, g: Get) -> u32 {
        self.operations.push(Event::Sample(g));
        self.polls.pop().unwrap_or(u32::MAX)
    }
    fn issue(&mut self, v: Event) {
        self.operations.push(v);
    }
}
#[test]
fn one_descriptor_621_profile() {
    let (e, c, d, t) = setup();
    let mut words = [0xaaaabbbb; 32];
    let messages = c.encode(e, &t, d, &mut words).unwrap();
    assert_eq!(messages.lengths(), (22, 6));
    assert_eq!(
        words,
        [
            0x20050017, 0x34abc180, 0x12, 0, 0, 0x1003, 0x20050017, 0x34abc500, 0x12, 1, 0, 1,
            0x20050017, 0x34abc3f0, 0x12, 0xfeed, 0, 0x1000, 0x2001801e, 1, 0x2001800d, 0x28000000,
            0x20038090, 0x12, 0x34abc180, 1, 0x200180c0, 0x4c, 0xaaaabbbb, 0xaaaabbbb, 0xaaaabbbb,
            0xaaaabbbb,
        ]
    );
    for direct in [true, false] {
        let mut ring = Ring::new(c.flags, 16384, 0, 0, 16384, true).unwrap();
        let mut io = Sink::default();
        let gp = [GpEntry((84 << 40) | 0x400000)];
        let w = if direct {
            Work::Direct(&gp)
        } else {
            Work::Descriptors(&gp)
        };
        let mut issue = messages.issue(0x20000000, w).unwrap();
        assert_eq!(issue.advance(&mut ring, &mut io), Ok((98, 99)));
        assert_eq!((ring.staged(), ring.published()), (100, 100));
        let mut slots = vec![];
        let mut puts = vec![];
        for event in &io.operations {
            match *event {
                Event::Put(p) => puts.push(p),
                Event::Slot(i, GpEntry(v)) => {
                    assert_eq!(i as usize, slots.len());
                    slots.push(v);
                }
                _ => {}
            }
        }
        assert_eq!(
            puts,
            if direct {
                vec![1, 99, 100]
            } else {
                vec![1, 100]
            }
        );
        assert_eq!(slots.len(), 100);
        assert_eq!(slots[..2], [0x580020000000, 1 << 63]);
        assert_eq!(slots[2..98], [0x47699234000; 96]);
        assert_eq!(slots[98..], [0x540000400000, 0x180020000058]);
        let n = io.operations.len();
        assert_eq!(issue.advance(&mut ring, &mut io), Ok((98, 99)));
        assert_eq!(io.operations.len(), n);
    }
}

#[test]
fn pause_after_prefix_preserves_ownership_across_wrap() {
    let (e, c, d, t) = setup();
    let mut words = [0; 28];
    let m = c.encode(e, &t, d, &mut words).unwrap();
    let mut issue = m.issue(0x100000, Work::Descriptors(&[])).unwrap();
    let mut q = Ring::new(c.flags, 128, 126, 126, 128, true).unwrap();
    let mut io = Sink {
        polls: vec![85, 85],
        ..Sink::default()
    };
    assert_eq!(issue.advance(&mut q, &mut io), Err(RingError::Pending));
    assert_eq!((q.staged(), q.published()), (0, 127));
    assert_eq!(issue.advance(&mut q, &mut io), Ok((96, 96)));
    assert_eq!(q.published(), 97);
    assert_eq!(
        io.operations
            .iter()
            .filter(|e| matches!(e, Event::Doorbell))
            .count(),
        2
    );
    assert_eq!(
        io.operations
            .iter()
            .filter(|e| matches!(e, Event::Slot(..)))
            .count(),
        99
    );
}

#[test]
fn route_and_capacity_rejections_do_not_issue_prefix() {
    let (e, c, d, t) = setup();
    let mut words = [0x555; 28];
    for wrong in [
        Engine {
            preferred: false,
            ..e
        },
        Engine { class: 0xce97, ..e },
        Engine { flags: 0, ..e },
        Engine { bits: 1 << 61, ..e },
    ] {
        assert!(c.encode(wrong, &t, d, &mut words).is_err());
    }
    assert!(c.encode(e, &t, d, &mut words[..27]).is_err());
    assert!(Channel { member: 1, ..c }
        .encode(e, &t, d, &mut words)
        .is_err());
    assert!(Channel {
        registered_base: u64::MAX - 20,
        ..c
    }
    .encode(e, &t, d, &mut words)
    .is_err());
    assert_eq!(words, [0x555; 28]);
}

mod primary {
    use super::*;
    use nv_win_core::scheduler::{
        copy::primary::{Binding, Device, Failure, Position, Producer, Request},
        push::Writer,
    };
    #[derive(Default)]
    struct Memory {
        sink: Sink,
        pb: Vec<(u32, Vec<u32>, usize)>,
        loads: Vec<u64>,
        warnings: Vec<usize>,
    }
    impl Controller for Memory {
        fn sample(&mut self, g: Get) -> u32 {
            self.sink.sample(g)
        }
        fn issue(&mut self, v: Event) {
            self.sink.issue(v);
        }
    }
    impl Writer for Memory {
        fn reservation_warning(&mut self) {
            self.warnings.push(self.sink.operations.len());
        }
        fn write(&mut self, offset: u32, words: &[u32]) {
            self.pb
                .push((offset, words.to_vec(), self.sink.operations.len()));
        }
    }
    impl Device for Memory {
        fn descriptor(&mut self, entry: &u64) -> u64 {
            self.loads.push(*entry);
            *entry
        }
    }
    fn bind() -> (Binding, Layout) {
        let (engine, channel, _, layout) = setup();
        (
            Binding {
                engine,
                channel,
                capacity: 16384,
                pb_base: 0x20000000,
                usable: 10176,
            },
            layout,
        )
    }
    const WORK: [u64; 3] = [0x400000400080, 0x5800004000c0, 0x540000400118];
    const REQ: Request<'static> = Request {
        ticket: 29,
        sequence: 1,
        descriptors: &WORK,
    };
    #[test]
    fn record_writes_survive_each_credit_stall_once() {
        use nv_win_core::scheduler::copy::primary::Write::*;
        for get in [1, 2, 3, 97, 99, 100, 101, 102] {
            let (b, l) = bind();
            let mut q = Producer::new(b, 0, 0, 0).unwrap();
            let mut io = Memory::default();
            io.sink.polls = vec![get; 8];
            let mut writes = Vec::new();
            assert_eq!(
                q.submit_recorded(&l, REQ, &mut io, |w| {
                    writes.push(w);
                    true
                }),
                Err(Failure::Ring(RingError::Pending))
            );
            if get == 99 {
                assert_eq!(writes, [PushStart(0), First(98), First(98), Last(98)]);
            }
            io.sink.polls.clear();
            assert_eq!(
                q.submit_recorded(&l, REQ, &mut io, |w| {
                    writes.push(w);
                    true
                }),
                Ok((98, 101))
            );
            assert_eq!(
                writes,
                [
                    PushStart(0),
                    First(98),
                    First(98),
                    Last(98),
                    Last(99),
                    Last(100),
                    PushEnd(22),
                    Last(101)
                ],
                "GET {get}"
            );
        }
    }

    #[test]
    fn physical_fit_and_reservation_warning_are_independent() {
        for usable in [119, 120, 121, 295, 296] {
            let (mut b, l) = bind();
            b.usable = usable;
            let mut io = Memory::default();
            let result = Producer::new(b, 0, 16384, 0);
            if usable < 120 {
                assert!(matches!(result, Err(Failure::Mapping)));
                continue;
            }
            let mut q = result.unwrap();
            assert!(q.submit(&l, REQ, &mut io, || true).is_ok());
            assert_eq!(io.warnings.len(), usize::from(usable < 296));
        }
    }

    #[test]
    fn warning_precedes_cached_credit_and_preserves_the_backing_limit() {
        use nv_win_core::scheduler::{push::Buffer, ring::Ring};
        let mut io = Memory::default();
        let mut ring = Ring::new(0x40, 8, 0, 0, 8, false).unwrap();
        let mut b = Buffer::new(0x2000, 120, 0, 0, 120).unwrap();
        b.append(&mut ring, &mut io, 120, &[1, 2]).unwrap();
        assert_eq!((b.cursor(), b.credit()), (2, 118));
        assert_eq!(io.warnings, [0]);
        assert_eq!(
            b.append(&mut ring, &mut io, 121, &[3]),
            Err(RingError::InvalidCount)
        );
        assert_eq!(io.warnings, [0, 0]);
        assert_eq!((b.cursor(), b.credit()), (2, 118));
        assert_eq!(io.pb.len(), 1);
    }

    #[test]
    fn wrap_retry_does_not_repeat_the_warning_or_initial_fence() {
        use nv_win_core::scheduler::{push::Buffer, ring::Ring};
        let mut io = Memory::default();
        let mut ring = Ring::new(0x40, 8, 0, 0, 0, false).unwrap();
        let mut b = Buffer::new(0x2000, 120, 4, 0, 0).unwrap();
        io.sink.polls = vec![1, 1];
        assert_eq!(
            b.append(&mut ring, &mut io, 120, &[3]),
            Err(RingError::Pending)
        );
        assert_eq!(io.warnings, [0]);
        b.append(&mut ring, &mut io, 120, &[3]).unwrap();
        assert_eq!(io.warnings, [0]);
        assert_eq!(
            io.sink
                .operations
                .iter()
                .filter(|e| **e == Event::Fence)
                .count(),
            2
        );
        assert_eq!((b.cursor(), b.credit(), b.pending()), (1, 119, 0));
        assert_eq!(io.pb.len(), 1);
    }

    #[test]
    fn publication_order_and_both_wraps() {
        use Event::*;
        let (b, l) = bind();
        let mut q = Producer::new(b, 16382, 16384, 10056).unwrap();
        let mut io = Memory::default();
        assert_eq!(q.submit(&l, REQ, &mut io, || true), Ok((96, 99)));
        let mut expected = vec![
            Slot(16382, GpEntry(0x580020000000)),
            Fence,
            Put(16383),
            Doorbell,
            Slot(16383, GpEntry(1 << 63)),
            Sample(Get::Tracking),
        ];
        for i in 0..96 {
            expected.push(Slot(i, GpEntry(0x47699234000)));
        }
        for (i, d) in WORK.iter().enumerate() {
            expected.push(Slot(96 + i as u32, GpEntry(*d)));
        }
        assert_eq!(
            io.pb,
            [
                (
                    0,
                    vec![
                        0x20050017, 0x34abc180, 0x12, 0, 0, 0x1003, 0x20050017, 0x34abc500, 0x12,
                        1, 0, 1, 0x20050017, 0x34abc3f0, 0x12, 0xfeed, 0, 0x1000, 0x2001801e, 1,
                        0x2001800d, 0x28000000
                    ],
                    0
                ),
                (
                    22,
                    vec![0x20038090, 0x12, 0x34abc180, 1, 0x200180c0, 0x4c],
                    expected.len()
                ),
            ]
        );
        expected.extend([
            Fence,
            Slot(99, GpEntry(0x180020000058)),
            Fence,
            Put(100),
            Doorbell,
        ]);
        assert_eq!(io.loads, WORK);
        assert_eq!(io.sink.operations, expected);
        assert_eq!(
            q.position(),
            Position {
                published: 100,
                staged: 100,
                cursor: 28
            }
        );
        assert!(!q.busy());
    }
    #[test]
    fn pending_never_reissues_the_record_or_the_prefix() {
        for get in [1, 2, 3, 97, 99, 100, 101, 102] {
            let (b, l) = bind();
            let mut q = Producer::new(b, 0, 0, 0).unwrap();
            let mut io = Memory::default();
            io.sink.polls = vec![get; 8];
            assert_eq!(
                q.submit(&l, REQ, &mut io, || true),
                Err(Failure::Ring(RingError::Pending))
            );
            assert!(q.busy());
            let pos = q.position();
            assert_eq!(
                q.submit(&l, Request { ticket: 30, ..REQ }, &mut io, || panic!()),
                Err(Failure::Ownership)
            );
            assert_eq!(pos, q.position());
            io.sink.polls.clear();
            assert_eq!(q.submit(&l, REQ, &mut io, || panic!()), Ok((98, 101)));
            assert_eq!(
                q.position(),
                Position {
                    published: 102,
                    staged: 102,
                    cursor: 28
                }
            );
            assert_eq!(io.loads, WORK, "GET {get}");
            assert_eq!(io.pb.len(), 2);
            let count = |f: fn(&Event) -> bool| io.sink.operations.iter().filter(|e| f(e)).count();
            assert_eq!(count(|e| matches!(e, Event::Slot(..))), 102);
            assert_eq!(count(|e| matches!(e, Event::Doorbell)), 2);
            assert_eq!(count(|e| matches!(e, Event::Fence)), 3);
        }
    }
    #[test]
    fn stalled_insert_keeps_the_first_loaded_word() {
        let (b, l) = bind();
        let mut q = Producer::new(b, 0, 16384, 0).unwrap();
        let mut io = Memory::default();
        // The reserve leaves only one free slot. E2FF30 must wait.
        io.sink.polls = vec![99; 4];
        let request = Request {
            descriptors: &[0x540000400003],
            ..REQ
        };
        assert_eq!(
            q.submit(&l, request, &mut io, || true),
            Err(Failure::Ring(RingError::Pending))
        );
        assert_eq!(q.position().staged, 98);
        assert_eq!(io.loads, request.descriptors);
        io.sink.polls.clear();
        // Model a changed backing word on the same owned queue record.
        let changed = Request {
            descriptors: &[0x540000408803],
            ..request
        };
        assert_eq!(q.submit(&l, changed, &mut io, || panic!()), Ok((98, 99)));
        assert_eq!(io.loads, request.descriptors);
        assert!(io
            .sink
            .operations
            .contains(&Event::Slot(98, GpEntry(0x540000400000))));
    }

    #[test]
    fn selected_zero_length_does_not_consume_a_slot() {
        let (b, l) = bind();
        let mut q = Producer::new(b, 0, 16384, 0).unwrap();
        let mut io = Memory::default();
        let request = Request {
            descriptors: &[0x400003, 0x540000400003],
            ..REQ
        };
        assert_eq!(q.submit(&l, request, &mut io, || true), Ok((98, 99)));
        assert_eq!(io.loads, request.descriptors);
        assert!(io
            .sink
            .operations
            .contains(&Event::Slot(98, GpEntry(0x540000400000))));
    }

    #[test]
    fn bad_mapping_or_missing_owner_cannot_publish() {
        let (mut b, l) = bind();
        let mut io = Memory::default();
        let mut q = Producer::new(b, 2, 127, 10055).unwrap();
        assert_eq!(
            q.submit(&l, REQ, &mut io, || false),
            Err(Failure::Ownership)
        );
        assert_eq!(
            q.position(),
            Position {
                staged: 2,
                published: 2,
                cursor: 10055
            }
        );
        assert!(!q.busy());
        b.channel.mapped_bytes = 4;
        let mut q = Producer::new(b, 2, 127, 10055).unwrap();
        assert_eq!(
            q.submit(&l, REQ, &mut io, || panic!()),
            Err(Failure::Mapping)
        );
        assert!(io.sink.operations.is_empty() && io.pb.is_empty());
        b.engine.flags |= 0x4000;
        assert!(matches!(
            Producer::new(b, 2, 127, 10055),
            Err(Failure::Unsupported)
        ));
    }
}
