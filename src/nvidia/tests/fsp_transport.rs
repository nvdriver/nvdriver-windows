//! Ordered synthetic MMIO, heap and callback tests for the 621.01 FSP HAL.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::{
    fsp::{transport::*, *},
    gsp_boot::launch::{Check, Clock, Deadline},
    MmioAccess,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    R(u32),
    W(u32, u32),
    Alloc(usize),
    Free,
    Prior(NvStatus),
    Fault(u32),
    Drift(u32, u32),
}
use Event::*;
#[derive(Default, Clone)]
struct Trace(Rc<RefCell<Vec<Event>>>);
impl Trace {
    fn push(&self, e: Event) {
        self.0.borrow_mut().push(e)
    }
    fn events(&self) -> Vec<Event> {
        self.0.borrow().clone()
    }
}
#[derive(Default)]
struct Port {
    trace: Trace,
    pos: Cell<usize>,
    busy: bool,
    drift: bool,
    inbox: VecDeque<Vec<u8>>,
    after_send: VecDeque<Vec<u8>>,
    selector: u32,
}
impl MmioAccess for Port {
    fn read32(&self, r: u32) -> u32 {
        self.trace.push(R(r));
        let i = self.pos.get();
        match r {
            FSP_QUEUE_HEAD => 0x100,
            FSP_QUEUE_TAIL => {
                if self.busy {
                    0x108
                } else {
                    0x100
                }
            }
            FSP_MSGQ_HEAD => 8,
            FSP_MSGQ_TAIL => self.inbox.front().map_or(8, |v| 4 + v.len() as u32),
            FSP_EMEMC => 4 * (i as u32 + u32::from(i != 0 && self.drift)),
            FSP_EMEMD => {
                self.pos.set(i + 1);
                u32::from_le_bytes(self.inbox[0][4 * i..4 * i + 4].try_into().unwrap())
            }
            0x8aa378 => self.selector + 0x100,
            0x8f0334 | 0x8f0320..=0x8f032c | 0x110040 | 0x110044 | 0x14dc | 0x110804..=0x110810 => {
                r ^ 0x8877
            }
            _ => panic!("unexpected read at {r:x}"),
        }
    }
    fn write32(&mut self, r: u32, v: u32) {
        self.trace.push(W(r, v));
        match r {
            FSP_EMEMC => self.pos.set(0),
            FSP_EMEMD => self.pos.set(self.pos.get() + 1),
            FSP_QUEUE_HEAD => {
                if let Some(v) = self.after_send.pop_front() {
                    self.inbox.push_back(v)
                }
            }
            FSP_MSGQ_HEAD => {
                self.inbox.pop_front().unwrap();
            }
            FSP_QUEUE_TAIL | FSP_MSGQ_TAIL => (),
            0x8aa374 => self.selector = v,
            _ => panic!("unexpected write at {r:x}"),
        }
    }
}

struct Scratch(Trace, Vec<u8>);
impl AsMut<[u8]> for Scratch {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.1
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        self.0.push(Free)
    }
}
#[derive(Default)]
struct Pool {
    trace: Trace,
    fail: bool,
}
impl Storage<Port> for Pool {
    type Buffer = Scratch;
    fn allocate(&mut self, n: usize) -> Option<Scratch> {
        self.trace.push(Alloc(n));
        (!self.fail).then(|| Scratch(self.trace.clone(), vec![0x99; n]))
    }
    fn collect_error(&mut self, _: &mut Port, reply: FspReply) {
        self.trace.push(Fault(reply.error))
    }
    fn position_error(&mut self, want: u32, got: u32) {
        self.trace.push(Drift(want, got))
    }
}

#[derive(Default)]
struct Ticks(u64);
impl Clock for Ticks {
    fn increment_ns(&mut self) -> u64 {
        0
    }
    fn now_ns(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
    fn pause(&mut self) {}
    fn check(&mut self) -> Check {
        Check::Unavailable(NvStatus(0x40))
    }
}
#[derive(Default)]
struct Fixture {
    port: Port,
    clock: Ticks,
    pool: Pool,
}
impl Fixture {
    fn channel(&mut self) -> Transport<'_, Port, Ticks, Pool> {
        self.pool.trace = self.port.trace.clone();
        Transport {
            io: &mut self.port,
            clock: &mut self.clock,
            storage: &mut self.pool,
            interval_ns: 1,
        }
    }
    fn events(&self) -> Vec<Event> {
        self.port.trace.events()
    }
}
fn packet(kind: u8, error: u32) -> Vec<u8> {
    [
        0xd100_0001u32,
        0x0010_defe | (u32::from(kind) << 24),
        0x1111,
        0x2222,
        error,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}
const OK_REPLY: FspReply = FspReply {
    task_id: 0x1111,
    command: 0x2222,
    error: 0,
};

#[test]
fn idle_samples_four_registers_and_send_checks_position() {
    let mut f = Fixture::default();
    f.port.busy = true;
    assert_eq!(
        f.channel().send(0x17, &[0]),
        Err(NvStatus::INSUFFICIENT_RESOURCES)
    );
    let sample = [
        R(FSP_QUEUE_HEAD),
        R(FSP_QUEUE_TAIL),
        R(FSP_MSGQ_HEAD),
        R(FSP_MSGQ_TAIL),
    ];
    assert_eq!(
        f.events(),
        [&[Alloc(9)][..], &sample, &sample, &[Free]].concat()
    );
    let mut f = Fixture::default();
    f.port.drift = true;
    f.channel().send(0x17, &[0xaa, 0xbb, 0xcc]).unwrap();
    assert_eq!(
        f.events(),
        [
            &[Alloc(11)][..],
            &sample,
            &[
                W(FSP_EMEMC, 1 << 24),
                R(FSP_EMEMC),
                W(FSP_EMEMD, 0xc001_0001),
                W(FSP_EMEMD, 0x1710_de7e),
                W(FSP_EMEMD, 0x00cc_bbaa),
                R(FSP_EMEMC),
                Drift(3, 4),
                W(FSP_QUEUE_TAIL, 8),
                W(FSP_QUEUE_HEAD, 0),
                Free
            ]
        ]
        .concat()
    );
}

#[test]
fn fragmentation_preserves_payload_wraps_sequence_and_pads_only_final_word() {
    let mut f = Fixture::default();
    let data: Vec<_> = (0..(1016 + 3 * 1020 + 3)).map(|i| i as u8).collect();
    f.channel().send(0x14, &data).unwrap();
    let mut chunks = vec![];
    let mut buf = vec![];
    for event in f.events() {
        match event {
            W(FSP_EMEMD, x) => buf.extend(x.to_le_bytes()),
            W(FSP_QUEUE_TAIL, length) => {
                assert_eq!(length + 4, buf.len() as u32);
                chunks.push(std::mem::take(&mut buf))
            }
            _ => (),
        }
    }
    assert_eq!(chunks.len(), 5);
    let mut body = vec![];
    for (i, (chunk, h)) in chunks
        .iter()
        .zip([
            0x8000_0001u32,
            0x1000_0001,
            0x2000_0001,
            0x3000_0001,
            0x4000_0001,
        ])
        .enumerate()
    {
        assert_eq!(&chunk[..4], &h.to_le_bytes());
        body.extend_from_slice(&chunk[if i == 0 { 8 } else { 4 }..]);
    }
    assert_eq!(body.pop(), Some(0));
    assert_eq!(body, data);
    assert_eq!(f.events().iter().filter(|e| **e == Free).count(), 1);
}

#[test]
fn classify_after_ack_and_preserve_diagnostic_selection() {
    for (kind, raw, status, collect) in [
        (0x15, 0, Ok(Some(OK_REPLY)), false),
        (0x18, 0, Ok(Some(OK_REPLY)), false),
        (0x17, 0, Err(NvStatus::NOT_SUPPORTED), false),
        (0x15, 0x9e, Err(NvStatus::INVALID_DATA), true),
        (0x15, 0xa1, Err(NvStatus::INVALID_DATA), true),
        (0x18, 0x1e3, Err(NvStatus::INVALID_ARGUMENT), false),
        (0x15, 0x9f, Err(NvStatus::OBJECT_NOT_FOUND), false),
        (0x15, 1, Err(NvStatus(0xffff)), true),
    ] {
        let mut f = Fixture::default();
        f.port.inbox.push_back(packet(kind, raw));
        assert_eq!(f.channel().receive(None), status);
        let mut expected = vec![
            R(FSP_MSGQ_HEAD),
            R(FSP_MSGQ_TAIL),
            Alloc(1024),
            R(FSP_MSGQ_HEAD),
            R(FSP_MSGQ_TAIL),
            R(FSP_MSGQ_HEAD),
            R(FSP_MSGQ_TAIL),
            W(FSP_EMEMC, 1 << 25),
        ];
        expected.extend([R(FSP_EMEMD); 5]);
        expected.extend([R(FSP_EMEMC), W(FSP_MSGQ_TAIL, 8), W(FSP_MSGQ_HEAD, 8)]);
        if collect {
            expected.push(Fault(raw))
        }
        expected.push(Free);
        assert_eq!(f.events(), expected);
    }
}

#[test]
fn early_failure_does_not_consume_reply_but_position_failure_does() {
    let mut f = Fixture::default();
    assert_eq!(f.channel().receive(None), Ok(None));
    f.port.inbox.push_back(vec![0; 1025]);
    f.pool.fail = true;
    assert_eq!(f.channel().receive(None), Err(NvStatus(0x51)));
    assert_eq!(f.events().last(), Some(&Alloc(1024)));
    f.pool.fail = false;
    assert_eq!(f.channel().receive(None), Err(NvStatus::INVALID_DATA));
    assert!(!f.events().iter().any(|e| matches!(e, W(_, _))));
    assert_eq!(f.events().last(), Some(&Free));
    f.port.inbox[0] = packet(0x15, 0x9e);
    f.port.drift = true;
    assert_eq!(f.channel().receive(None), Err(NvStatus(0x40)));
    assert!(f
        .events()
        .ends_with(&[W(FSP_MSGQ_TAIL, 8), W(FSP_MSGQ_HEAD, 8), Free]));
}

#[test]
fn fragmented_response_keeps_earlier_output_on_overflow() {
    let mut start = packet(0x15, 0);
    let mut end = start.split_off(12);
    start[3] = 0x80;
    end.splice(0..0, [0, 0, 0, 0x70]);
    for (size, expected) in [
        (0, Err(NvStatus::INSUFFICIENT_RESOURCES)),
        (12, Err(NvStatus::INSUFFICIENT_RESOURCES)),
        (13, Ok(Some(OK_REPLY))),
    ] {
        let mut f = Fixture::default();
        f.port.inbox.extend([start.clone(), end.clone()]);
        let mut output = [0xee; 14];
        assert_eq!(
            f.channel()
                .receive((size != 0).then_some(&mut output[..size])),
            expected
        );
        let copied = match size {
            0 => 0,
            12 => 5,
            _ => 13,
        };
        assert_eq!(&output[..copied], &packet(0x15, 0)[7..7 + copied]);
        assert!(output[copied..].iter().all(|x| *x == 0xee));
        assert_eq!(f.port.inbox.len(), usize::from(size == 0));
    }
}

#[test]
fn prior_request_finishes_before_allocating_new_message() {
    let mut f = Fixture::default();
    let trace = f.port.trace.clone();
    let mut cb = |st| trace.push(Prior(st));
    let mut old = Some(Pending {
        deadline: Deadline::start(&mut f.clock, 20),
        output: None,
        completion: Some(&mut cb),
    });
    f.port.inbox.push_back(packet(0x15, 0x9f));
    f.port.after_send.push_back(packet(0x18, 0));
    assert_eq!(
        f.channel().request(&mut old, 0x14, &[1, 2, 3], None),
        Ok(Some(OK_REPLY))
    );
    assert!(old.is_none());
    assert!(f
        .events()
        .windows(3)
        .any(|s| s == [Free, Prior(NvStatus::OBJECT_NOT_FOUND), Alloc(11)]));
    assert_eq!(f.events().last(), Some(&Free));
}

#[test]
fn elapsed_pending_deadline_uses_final_sample_and_reports_before_new_failure() {
    let mut f = Fixture::default();
    let trace = f.port.trace.clone();
    let mut cb = |st| trace.push(Prior(st));
    let mut old = Some(Pending {
        deadline: Deadline::start(&mut f.clock, 2),
        output: None,
        completion: Some(&mut cb),
    });
    f.clock.0 = 10;
    f.pool.fail = true;
    assert_eq!(
        f.channel().request(&mut old, 0x14, &[], None),
        Err(NvStatus(0x51))
    );
    assert!(old.is_none());
    assert_eq!(
        f.events(),
        [
            R(FSP_MSGQ_HEAD),
            R(FSP_MSGQ_TAIL),
            R(FSP_MSGQ_HEAD),
            R(FSP_MSGQ_TAIL),
            Prior(NvStatus::TIMEOUT),
            Alloc(8)
        ]
    );
}

#[derive(Default)]
struct Report {
    offsets: Vec<u32>,
    words: Vec<u32>,
    firmware: Option<Vec<u8>>,
}
impl diagnostics::Sink for Report {
    fn register(&mut self, offset: u32, value: u32) {
        self.offsets.push(offset);
        assert_eq!(value, offset ^ 0x8877);
    }
    fn selectors(&mut self, bytes: &[u8]) {
        self.words = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect();
    }
    fn firmware(&mut self, bytes: &[u8]) {
        self.firmware = Some(bytes.to_vec())
    }
}

fn diagnostic_reply(token: u8, n: u8, word: u32) -> Vec<u8> {
    let mut bytes = vec![0; 16];
    bytes[14] = token;
    bytes[15] = n;
    bytes.extend(word.to_le_bytes());
    bytes
}

#[test]
fn diagnostic_scope_is_bounded_and_reuses_the_first_firmware_token() {
    let mut f = Fixture::default();
    f.port.after_send.extend([
        diagnostic_reply(0x57, 2, 0x04030201),
        diagnostic_reply(0x73, 4, 0x08070605),
        diagnostic_reply(1, 0, 0),
    ]);
    let mut report = Report::default();
    f.channel().capture(&mut report, false);
    assert_eq!(
        report.offsets,
        [
            0x8f0334, 0x8f0320, 0x8f0324, 0x8f0328, 0x8f032c, 0x110040, 0x110044, 0x14dc, 0x110804,
            0x110808, 0x11080c, 0x110810
        ]
    );
    assert_eq!(report.words, (0x150..=0x17f).collect::<Vec<_>>());
    assert_eq!(report.firmware, Some(vec![1, 2, 5, 6, 7, 8]));
    let events = f.events();
    assert_eq!(events[12], Alloc(4096));
    for i in 0..48 {
        assert_eq!(events[13 + 2 * i], W(0x8aa374, 0x50 + i as u32));
        assert_eq!(events[14 + 2 * i], R(0x8aa378));
    }
    let tx: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let W(FSP_EMEMD, v) = e {
                Some(*v)
            } else {
                None
            }
        })
        .collect();
    let expected: Vec<_> = [0xff01, 0x5701, 0x5701]
        .into_iter()
        .flat_map(|token| [0xc100_0000, 0x0016_477f, 0x0601_8000, token])
        .collect();
    assert_eq!(tx, expected);
    assert_eq!(events.last(), Some(&Free));
}

#[test]
fn diagnostic_failure_preserves_allocations_and_publication_order() {
    let mut f = Fixture::default();
    let mut report = Report::default();
    f.pool.fail = true;
    f.channel().capture(&mut report, false);
    assert_eq!(f.events().len(), 13);
    assert_eq!(f.events().last(), Some(&Alloc(4096)));
    f.pool.fail = false;
    f.port.after_send.push_back(diagnostic_reply(1, 53, 3));
    f.channel().capture(&mut report, false);
    assert_eq!(report.words.len(), 48);
    assert_eq!(report.firmware, None);
    assert_eq!(f.events().last(), Some(&Free));
}

#[test]
fn diagnostic_capacity_guard_is_strict_and_faults_retain_previous_bytes() {
    let mut f = Fixture::default();
    let mut bytes = [0xf7; 104];
    assert_eq!(
        f.channel().diagnostic_chunks(&mut bytes[..52], false),
        Ok(0)
    );
    assert!(f.events().is_empty());
    f.port
        .after_send
        .extend([diagnostic_reply(1, 4, 42), vec![0; 12]]);
    assert_eq!(
        f.channel().diagnostic_chunks(&mut bytes, false),
        Err(NvStatus(0x40))
    );
    assert_eq!(&bytes[..4], &42u32.to_le_bytes());
    assert!(bytes[4..].iter().all(|b| *b == 0xf7));
    assert_eq!(
        f.channel().diagnostic_chunks(&mut bytes, false),
        Err(NvStatus::NOT_SUPPORTED)
    );
    let mut last_valid = diagnostic_reply(4, 52, 0);
    last_valid.resize(68, 0);
    f.port.after_send.push_back(last_valid);
    assert_eq!(f.channel().diagnostic_chunks(&mut bytes, false), Ok(52));
}
