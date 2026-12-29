use super::*;
extern crate std;
use std::{cell::RefCell, format, string::String, vec::Vec};

struct Case {
    operation: u8,
    value: u32,
    initial: u8,
    result: u32,
    final_marker: u8,
    events: &'static [(u8, u32, u32)],
}
include!("interrupt_vectors.rs");
struct Io {
    value: u32,
    events: Vec<(u8, u32, u32)>,
    fail_at: Option<usize>,
}
impl RegisterIo for Io {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.events.push((0, offset, self.value));
        if self.fail_at == Some(self.events.len()) {
            Err(NvStatus(0x40))
        } else {
            Ok(self.value)
        }
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.events.push((1, offset, value));
        if self.fail_at == Some(self.events.len()) {
            Err(NvStatus(0x40))
        } else {
            Ok(())
        }
    }
}
#[test]
fn actual_original_bodies_preserve_enable_bits_and_raw_timer_marker() {
    for case in CASES {
        let mut io = Io {
            value: case.value,
            events: Vec::new(),
            fail_at: None,
        };
        let mut state = State::from_owner(case.initial);
        let kind = if case.operation & 1 == 0 {
            Kind::Alarm
        } else {
            Kind::Countdown
        };
        let result = if case.operation < 2 {
            u32::from(pending(&mut io, kind).unwrap())
        } else {
            enable(&mut io, &mut state, kind).unwrap().status().0
        };
        assert_eq!(result, case.result);
        assert_eq!(state.alarm_enabled_byte(), case.final_marker);
        assert_eq!(io.events, case.events);
    }
}
#[test]
fn unavailable_read_or_write_does_not_mark_alarm_enabled() {
    for fail_at in [1, 2] {
        for kind in [Kind::Alarm, Kind::Countdown] {
            let mut io = Io {
                value: 0x80,
                events: Vec::new(),
                fail_at: Some(fail_at),
            };
            let mut state = State::from_owner(0xa5);
            assert_eq!(enable(&mut io, &mut state, kind), Err(NvStatus(0x40)));
            assert_eq!(state.alarm_enabled_byte(), 0xa5);
            assert_eq!(io.events.len(), fail_at);
        }
    }
}

#[test]
fn acknowledge_writes_only_the_pending_kind_and_stops_after_transport_error() {
    for (kind, bit) in [(Kind::Alarm, 1), (Kind::Countdown, 2)] {
        let mut io = Io {
            value: !bit,
            events: Vec::new(),
            fail_at: None,
        };
        assert_eq!(acknowledge_pending(&mut io, kind), Ok(false));
        assert_eq!(io.events, [(0, PENDING, !bit)]);
        io.events.clear();
        io.value = u32::MAX;
        assert_eq!(acknowledge_pending(&mut io, kind), Ok(true));
        assert_eq!(io.events, [(0, PENDING, u32::MAX), (1, PENDING, bit)]);
        io.events.clear();
        io.fail_at = Some(2);
        assert_eq!(acknowledge_pending(&mut io, kind), Err(NvStatus(0x40)));
        assert_eq!(io.events, [(0, PENDING, u32::MAX), (1, PENDING, bit)]);
    }
}

#[test]
#[ignore = "requires the original PTIMER acknowledgment oracle"]
fn compare_original_ptimer_ack() {
    use std::{fmt::Write, string::String};

    let path = std::env::var_os("NV_RS_GV100_PTIMER_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in fixture.lines() {
        let (input, expected) = row.split_once(';').unwrap();
        let words: Vec<u32> = input
            .split_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap())
            .collect();
        let [kind, value, matched] = words.as_slice() else {
            panic!("malformed timer oracle");
        };
        let kind = [Kind::Alarm, Kind::Countdown][*kind as usize];
        let mut io = Io {
            value: *value,
            events: Vec::new(),
            fail_at: None,
        };
        assert_eq!(acknowledge_pending(&mut io, kind), Ok(*matched != 0));
        let mut actual = String::new();
        for (operation, offset, value) in io.events {
            match operation {
                0 => write!(actual, "r:{offset:x} ").unwrap(),
                1 => write!(actual, "w:{offset:x}:{value:x} ").unwrap(),
                _ => unreachable!(),
            }
        }
        assert_eq!(actual.trim(), expected.trim());
        count += 1;
    }
    assert_eq!(count, 8);
}

struct ServiceIo<'a> {
    trace: &'a RefCell<Vec<String>>,
    pending: u32,
    fail_at: Option<u8>,
}

impl RegisterIo for ServiceIo<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.trace.borrow_mut().push(format!("r:{offset:x}"));
        if self.fail_at == Some(0) {
            return Err(NvStatus(0xffff));
        }
        Ok(self.pending)
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.trace
            .borrow_mut()
            .push(format!("w:{offset:x}:{value:x}"));
        if self.fail_at == Some(1) {
            return Err(NvStatus(0xffff));
        }
        Ok(())
    }
}

impl IrqLock for ServiceIo<'_> {
    type Registers = Self;

    fn with_lock<T>(&mut self, operation: impl FnOnce(&mut Self::Registers) -> T) -> T {
        self.trace.borrow_mut().push("lock".into());
        let result = operation(self);
        self.trace.borrow_mut().push("unlock".into());
        result
    }
}

#[test]
fn service_unlocks_on_transport_failure_without_dispatching() {
    for (fail_at, expected) in [
        (0, "lock r:9100 unlock"),
        (1, "lock r:9100 w:9100:1 unlock"),
    ] {
        let trace = RefCell::new(Vec::new());
        let mut timer = ServiceIo {
            trace: &trace,
            pending: 1,
            fail_at: Some(fail_at),
        };
        let callback = || panic!("a failed acknowledgment must not dispatch");
        assert_eq!(
            service_legacy(&mut timer, Kind::Alarm, Some(callback)),
            Err(NvStatus(0xffff))
        );
        assert_eq!(trace.into_inner().join(" "), expected);
    }
}

#[test]
#[ignore = "requires the original PTIMER service oracle"]
fn compare_original_ptimer_service() {
    let path =
        std::env::var_os("NV_RS_GV100_PTIMER_SERVICE_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in fixture.lines() {
        let (input, expected) = row.split_once(';').unwrap();
        let words: Vec<u32> = input
            .split_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap())
            .collect();
        let [kind, value, registered, handled] = words.as_slice() else {
            panic!("malformed timer service oracle");
        };
        let trace = RefCell::new(Vec::new());
        let mut timer = ServiceIo {
            trace: &trace,
            pending: *value,
            fail_at: None,
        };
        let kind = [Kind::Alarm, Kind::Countdown][*kind as usize];
        let callback = || trace.borrow_mut().push("callback".into());
        let callback = (*registered == 1).then_some(callback);
        assert_eq!(
            service_legacy(&mut timer, kind, callback),
            Ok(*handled == 1)
        );
        assert_eq!(trace.into_inner().join(" "), expected);
        count += 1;
    }
    assert_eq!(count, 20);
}
