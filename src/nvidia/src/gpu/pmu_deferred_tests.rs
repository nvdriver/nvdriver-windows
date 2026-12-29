use super::*;
use core::cell::RefCell;

extern crate std;
use std::{format, string::String, vec::Vec};

const REASON: u32 = 0x1020_3040;
const CURSORS: Cursors = Cursors {
    head_register: 0x10a4c8,
    tail_register: 0x10a4cc,
};

struct Registers<'a> {
    trace: &'a RefCell<Vec<String>>,
    head: u32,
    tail: u32,
}

impl RegisterIo for Registers<'_> {
    fn read32(&mut self, register: u32) -> Result<u32, NvStatus> {
        let cursor = match register {
            0x10a4c8 => self.head,
            0x10a4cc => self.tail,
            _ => panic!("unexpected register"),
        };
        self.trace
            .borrow_mut()
            .push(format!("r:{register:x}:{cursor:x}"));
        Ok(cursor)
    }

    fn write32(&mut self, _: u32, _: u32) -> Result<(), NvStatus> {
        panic!("cursor check is read only");
    }
}

struct Owner<'a> {
    trace: &'a RefCell<Vec<String>>,
    enqueue_status: u32,
}

impl Services for Owner<'_> {
    fn dispatch(&mut self, reason: u32) -> Result<ExecutedStatus, NvStatus> {
        self.trace.borrow_mut().push(format!("dispatch:{reason:x}"));
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }

    fn enqueue(&mut self, reason: u32, flags: u32) -> Result<ExecutedStatus, NvStatus> {
        self.trace
            .borrow_mut()
            .push(format!("enqueue:{reason:x}:{flags:x}"));
        Ok(ExecutedStatus::completed(NvStatus(self.enqueue_status)))
    }

    fn invalid_cursor(&mut self, register: u32, value: u32) {
        self.trace
            .borrow_mut()
            .push(format!("invalid:{register:x}:{value:x}"));
    }
}

#[test]
fn absent_fixed_slot_descriptor_and_failed_enqueue_preserve_ownership() {
    let trace = RefCell::new(Vec::new());
    let mut io = Registers {
        trace: &trace,
        head: 2,
        tail: 1,
    };
    let mut owner = Owner {
        trace: &trace,
        enqueue_status: 0x51,
    };
    let mut state = Deferred::default();
    let policy = Policy {
        defer_enabled: true,
        may_sleep: false,
        gpu_power_state: 0,
        defer_suppressed: false,
    };
    assert_eq!(
        state
            .deliver(policy, None, REASON, &mut io, &mut owner)
            .err(),
        Some(NvStatus::NOT_SUPPORTED)
    );
    assert!(trace.borrow().is_empty());
    assert_eq!(
        state
            .deliver(policy, Some(&CURSORS), REASON, &mut io, &mut owner)
            .unwrap()
            .status(),
        NvStatus(0x51)
    );
    let effects = trace.borrow().len();
    assert_eq!(
        state
            .deliver(policy, Some(&CURSORS), REASON, &mut io, &mut owner)
            .err(),
        Some(NvStatus(0x51))
    );
    assert_eq!(trace.borrow().len(), effects);
    assert_eq!(state.awaiting, Some(REASON));
}

#[test]
#[ignore = "requires the original PMU deferral instruction transcript"]
fn compare_original_pmu_deferred_delivery() {
    let path = std::env::var_os("NV_RS_PMU_DEFERRED_ORACLE").unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for row in data.lines() {
        let (input, expected) = row.split_once(';').unwrap();
        let values: Vec<_> = input
            .split_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap())
            .collect();
        let [enabled, sleepable, power, suppressed, head, tail, prequeued, enqueue_status, status, worker] =
            values.as_slice()
        else {
            panic!("invalid PMU deferred transcript");
        };
        let trace = RefCell::new(Vec::new());
        let mut io = Registers {
            trace: &trace,
            head: *head,
            tail: *tail,
        };
        let mut owner = Owner {
            trace: &trace,
            enqueue_status: *enqueue_status,
        };
        let mut state = Deferred {
            awaiting: (*prequeued != 0).then_some(REASON),
            failed: None,
        };
        let policy = Policy {
            defer_enabled: *enabled != 0,
            may_sleep: *sleepable != 0,
            gpu_power_state: *power,
            defer_suppressed: *suppressed != 0,
        };
        let result = state.deliver(policy, Some(&CURSORS), REASON, &mut io, &mut owner);
        assert_eq!(result.unwrap().status().0, *status, "{row}");
        if *worker != 0 {
            assert_eq!(
                state.dispatch_worker(&mut owner).unwrap().status(),
                NvStatus::OK
            );
            assert!(state.awaiting.is_none());
        }
        assert_eq!(trace.borrow().join(" "), expected, "{row}");
        cases += 1;
    }
    assert_eq!(cases, 97);
}
