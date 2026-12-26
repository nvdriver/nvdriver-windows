use super::*;
extern crate std;
use std::{cell::Cell, rc::Rc, vec::Vec};
struct LoadCase {
    spec: [u32; 2],
    ops: &'static [(u64, u64, u64)],
    after: [u64; 9],
}
struct HelperCase {
    spec: [u64; 4],
    status: u32,
    ops: &'static [(u64, u64, u64)],
    after: [u64; 9],
}
include!("load_vectors.rs");
struct Token {
    id: usize,
    pins: Rc<[Cell<usize>; 3]>,
}
impl Drop for Token {
    fn drop(&mut self) {
        let cell = &self.pins[self.id - 1];
        cell.set(cell.get() - 1);
    }
}
struct Gpu;
struct Handle(usize);
struct Alarm(usize);
#[derive(Clone, Copy)]
struct Node {
    handle: bool,
    flags: u32,
    period: u64,
    start: u64,
    next: usize,
}
struct Backend {
    variant: u32,
    linux: bool,
    status: u32,
    kind: u8,
    alarm: usize,
    head: usize,
    nodes: [Node; 3],
    ops: Vec<(u64, u64, u64)>,
    now: u64,
    pins: Rc<[Cell<usize>; 3]>,
    attempts: usize,
    fail: Option<usize>,
    partial_start: bool,
}
impl Backend {
    fn new(variant: u32, linux: bool, status: u32) -> Self {
        let periods = [0, 1, 0x8000000000000000, u64::MAX];
        Self {
            variant,
            linux,
            status,
            kind: if variant & 8 != 0 { 255 } else { 0 },
            alarm: usize::from(variant & 1 != 0),
            head: usize::from(!(variant >> 1).is_multiple_of(3)),
            nodes: core::array::from_fn(|i| Node {
                handle: !(variant + i as u32 + 1).is_multiple_of(5),
                flags: 0x100 * (i as u32 + 1) + 0x21,
                period: periods[(variant as usize + i + 1) % 4],
                start: 0xdead0000 + i as u64 + 1,
                next: if i == 0 && (variant >> 1) % 3 == 2 {
                    2
                } else {
                    0
                },
            }),
            ops: Vec::new(),
            now: 0,
            pins: Rc::new(core::array::from_fn(|_| Cell::new(0))),
            attempts: 0,
            fail: None,
            partial_start: false,
        }
    }
    fn pin(&self, id: usize) -> Token {
        self.pins[id - 1].set(self.pins[id - 1].get() + 1);
        Token {
            id,
            pins: self.pins.clone(),
        }
    }
    fn check(&self, event: &Token) {
        assert!(Rc::ptr_eq(&self.pins, &event.pins));
        assert_ne!(event.pins[event.id - 1].get(), 0);
    }
    fn tick(&mut self) -> Result<(), NvStatus> {
        let index = self.attempts;
        self.attempts += 1;
        if self.fail == Some(index) {
            Err(NvStatus(0x1e))
        } else {
            Ok(())
        }
    }
    fn output(&self) -> [u64; 9] {
        core::array::from_fn(|i| {
            let n = self.nodes[i / 3];
            match i % 3 {
                0 => u64::from(n.flags),
                1 => n.start,
                _ => n.next as u64,
            }
        })
    }
    fn start(&mut self, id: usize, delay: u64) {
        assert!(self.pins[id - 1].get() > 0);
        self.ops.push((9, id as u64, delay));
        self.nodes[id - 1].flags = 0x5a5a0 + id as u32;
        if id == 1 {
            match (self.variant >> 2) % 3 {
                1 => self.nodes[0].next = 0,
                2 => self.nodes[0].next = 3,
                _ => (),
            }
            if self.variant & 64 != 0 {
                self.nodes[1].handle = false;
            }
        }
    }
}
impl OsRelative for Backend {
    type Event = Token;
    type Gpu = Gpu;
    type Handle = Handle;
    fn resolve_timer_gpu(&mut self) -> Result<Gpu, NvStatus> {
        self.tick()?;
        self.ops.push((7, 0, 0));
        Ok(Gpu)
    }
    fn os_handle(&mut self, event: &Token) -> Result<Option<Handle>, NvStatus> {
        self.check(event);
        self.tick()?;
        let yes = self.nodes[event.id - 1].handle;
        self.ops.push((8, event.id as u64, u64::from(yes)));
        Ok(yes.then_some(Handle(event.id)))
    }
    fn start_nano_timer(
        &mut self,
        _: &Gpu,
        handle: &Handle,
        delay: NonZeroU64,
    ) -> Result<ExecutedStatus, NvStatus> {
        let result = self.tick();
        if result.is_err() {
            if self.partial_start {
                self.start(handle.0, delay.get());
            }
            return Err(NvStatus(0x1e));
        }
        self.start(handle.0, delay.get());
        Ok(ExecutedStatus::completed(NvStatus(if self.linux {
            0
        } else {
            self.status
        })))
    }
    fn event_flags(&mut self, event: &Token) -> Result<u32, NvStatus> {
        self.check(event);
        self.tick()?;
        let flags = self.nodes[event.id - 1].flags;
        self.ops.push((10, event.id as u64, u64::from(flags)));
        Ok(flags)
    }
    fn set_event_flags(&mut self, event: &Token, flags: u32) -> Result<(), NvStatus> {
        self.check(event);
        self.tick()?;
        self.ops.push((11, event.id as u64, u64::from(flags)));
        self.nodes[event.id - 1].flags = flags;
        Ok(())
    }
    fn diagnostic(&mut self, event: Diagnostic) -> Result<(), NvStatus> {
        self.tick()?;
        let (kind, status) = match event {
            Diagnostic::MissingOsHandle => (0, 0),
            Diagnostic::StartRejected(s) => (1, s.0),
        };
        self.ops.push((12, kind, u64::from(status)));
        Ok(())
    }
}
impl StateLoad for Backend {
    type Alarm = Alarm;
    fn os_active_head(&mut self) -> Result<Option<Token>, NvStatus> {
        self.tick()?;
        self.ops.push((1, 0, self.head as u64));
        Ok((self.head != 0).then(|| self.pin(self.head)))
    }
    fn alarm_active_head(&mut self) -> Result<Option<Alarm>, NvStatus> {
        self.tick()?;
        self.ops.push((0, 0, self.alarm as u64));
        Ok((self.alarm != 0).then_some(Alarm(self.alarm)))
    }
    fn callback_kind(&mut self) -> Result<Kind, NvStatus> {
        self.tick()?;
        self.ops.push((3, 0, u64::from(self.kind)));
        Ok(if self.kind == 0 {
            Kind::Alarm
        } else {
            Kind::Countdown
        })
    }
    fn callback_pending(&mut self, kind: Kind) -> Result<u32, NvStatus> {
        self.tick()?;
        let pending = [0, 1, 0x100, 0x101, 0x80000000, 0xff][self.variant as usize % 6];
        self.ops
            .push((2, u64::from(kind == Kind::Countdown), pending));
        match (self.variant >> 4) % 3 {
            1 => self.alarm = 0,
            2 => self.alarm = 2,
            _ => (),
        }
        if self.variant & 32 != 0 {
            self.head = 3;
        }
        if self.variant & 64 != 0 {
            self.kind = u8::from(self.kind == 0);
        }
        Ok(pending as u32)
    }
    fn alarm_deadline_ns(&mut self, event: &Alarm) -> Result<u64, NvStatus> {
        self.tick()?;
        let deadline = if event.0 == 1 {
            0x123400001234
        } else {
            0x987600009876
        };
        self.ops.push((13, event.0 as u64, deadline));
        Ok(deadline)
    }
    fn rearm_alarm(&mut self, deadline: u64) -> Result<(), NvStatus> {
        self.tick()?;
        self.ops.push((4, 0, deadline));
        if self.variant & 128 != 0 {
            self.kind = u8::from(self.kind == 0);
        }
        Ok(())
    }
    fn enable_callback(&mut self, kind: Kind) -> Result<ExecutedStatus, NvStatus> {
        self.tick()?;
        self.ops.push((6, u64::from(kind == Kind::Countdown), 0));
        Ok(ExecutedStatus::completed(NvStatus(0x65)))
    }
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus> {
        self.tick()?;
        let now = 0x1234567800000000 + self.now * 1000;
        self.now += 1;
        self.ops.push((5, 0, now));
        Ok(now)
    }
    fn set_os_start_ns(&mut self, event: &Token, start: u64) -> Result<(), NvStatus> {
        self.check(event);
        self.tick()?;
        self.ops.push((16, event.id as u64, start));
        self.nodes[event.id - 1].start = start;
        Ok(())
    }
    fn os_period_ns(&mut self, event: &Token) -> Result<u64, NvStatus> {
        self.check(event);
        self.tick()?;
        let period = self.nodes[event.id - 1].period;
        self.ops.push((14, event.id as u64, period));
        Ok(period)
    }
    fn next_os_event(&mut self, event: &Token) -> Result<Option<Token>, NvStatus> {
        self.check(event);
        self.tick()?;
        let next = self.nodes[event.id - 1].next;
        self.ops.push((15, event.id as u64, next as u64));
        Ok((next != 0).then(|| self.pin(next)))
    }
}
#[test]
fn whole_original_state_load_snapshots_rereads_low_byte_and_callback_mutation_match() {
    for case in LOAD_CASES {
        let mut b = Backend::new(case.spec[0], case.spec[1] != 0, 0x65);
        let receipt = state_load(&mut b, 0xa5a5a5a5, NonZeroU32::new(16).unwrap())
            .unwrap_or_else(|_| panic!("available backend"));
        assert_eq!(b.ops, case.ops, "spec{:?}", case.spec);
        assert_eq!(b.output(), case.after, "spec{:?}", case.spec);
        let visited = b.ops.iter().filter(|x| x.0 == 7).count() as u32;
        assert_eq!(receipt.os_events_visited, visited);
        assert_eq!(
            receipt.ignored_os_failures,
            b.ops.iter().filter(|x| x.0 == 12).count() as u32
        );
        assert!(b.pins.iter().all(|pin| pin.get() == 0));
    }
}
#[test]
fn whole_original_os_relative_helper_and_linux_wrapper_match() {
    for case in HELPER_CASES {
        let mut b = Backend::new(0, case.spec[3] != 0, case.spec[2] as u32);
        b.nodes[0].handle = case.spec[0] != 0;
        let event = b.pin(1);
        let executed = schedule_os_relative(&mut b, &event, case.spec[1]).unwrap();
        assert_eq!(executed.status().0, case.status);
        assert_eq!(b.ops, case.ops);
        assert_eq!(b.output(), case.after);
        drop(event);
        assert!(b.pins.iter().all(|p| p.get() == 0));
    }
}
#[test]
fn every_unavailable_load_service_retains_cursor_and_stops_following_operations() {
    for variant in [7, 19, 69, 151, 255] {
        let mut good = Backend::new(variant, false, 0x65);
        state_load(&mut good, 0, NonZeroU32::new(16).unwrap())
            .unwrap_or_else(|_| panic!("available"));
        for index in 0..good.attempts {
            let mut b = Backend::new(variant, false, 0x65);
            b.fail = Some(index);
            let failed = state_load(&mut b, 0, NonZeroU32::new(16).unwrap())
                .err()
                .unwrap();
            assert_eq!(failed.reason, FailureReason::Unavailable(NvStatus(0x1e)));
            assert_eq!(b.ops, &good.ops[..index]);
            assert_eq!(b.attempts, index + 1);
            if let Some(event) = failed.cursor.as_ref() {
                assert!(b.pins[event.id - 1].get() > 0);
            }
            drop(failed);
            assert!(b.pins.iter().all(|p| p.get() == 0));
        }
    }
}
#[test]
fn unavailable_start_after_callback_mutation_keeps_event_without_inventing_queued_flag() {
    let mut b = Backend::new(7, true, 0);
    b.nodes[0].handle = true;
    b.nodes[0].flags = 0;
    b.partial_start = true;
    // helper resolve and handle reads execute, start reaches callback then fails.
    let event = b.pin(1);
    b.fail = Some(2);
    assert_eq!(schedule_os_relative(&mut b, &event, 0), Err(NvStatus(0x1e)));
    assert_eq!(b.nodes[0].flags, 0x5a5a1);
    assert_eq!(b.ops.last(), Some(&(9, 1, 1)));
    assert_eq!(b.pins[0].get(), 1);
}
#[test]
fn cycle_bound_is_distinct_from_an_original_success_status_and_retains_next_cursor() {
    let mut b = Backend::new(0, true, 0);
    b.head = 1;
    b.nodes[0].handle = false;
    b.nodes[0].next = 1;
    let failed = state_load(&mut b, u32::MAX, NonZeroU32::new(2).unwrap())
        .err()
        .unwrap();
    assert_eq!(failed.reason, FailureReason::SafetyLimit);
    assert_eq!(failed.receipt.os_events_visited, 2);
    assert_eq!(failed.cursor.as_ref().map(|x| x.id), Some(1));
    assert_eq!(b.pins[0].get(), 1);
}
