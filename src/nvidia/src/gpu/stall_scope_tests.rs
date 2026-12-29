use super::*;
use core::cell::RefCell;

extern crate std;
use std::{format, string::String, vec::Vec};

struct Registers<'a> {
    events: &'a RefCell<Vec<String>>,
    pending: u32,
}

impl RegisterIo for Registers<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.events.borrow_mut().push(format!("r:{offset:x}"));
        Ok(match offset {
            0 => 0x1400_00a1,
            0x100 => self.pending,
            _ => panic!("unexpected register {offset:x}"),
        })
    }

    fn write32(&mut self, _: u32, _: u32) -> Result<(), NvStatus> {
        panic!("scope sampling does not write registers");
    }
}

struct Fixture<'a> {
    events: &'a RefCell<Vec<String>>,
    live: bool,
    disconnect: bool,
    augmented: u32,
}

impl Owner for Fixture<'_> {
    type Context = usize;

    fn thermal_poll(&mut self) -> Result<(), NvStatus> {
        self.events.borrow_mut().push("thermal".into());
        Ok(())
    }
    fn connected(&mut self) -> Result<bool, NvStatus> {
        Ok(self.live)
    }
    fn enter_interrupt_context(&mut self) -> Result<Self::Context, NvStatus> {
        self.events.borrow_mut().push("enter".into());
        Ok(0x12345)
    }
    fn augment(&mut self, pending: &mut Engines) -> Result<(), NvStatus> {
        self.events.borrow_mut().push("augment".into());
        for n in [1, 2] {
            if self.augmented & (1 << n) != 0 {
                pending.insert(Engine::new(n)?);
            }
        }
        Ok(())
    }
    fn dispatch_other(&mut self, engine: Engine) -> Result<ExecutedStatus, NvStatus> {
        let index = engine.index();
        self.events.borrow_mut().push(format!("source:{index:x}"));
        self.live &= !self.disconnect;
        Ok(ExecutedStatus::completed(NvStatus(if index == 1 {
            0x55
        } else {
            0
        })))
    }
    fn finish_thermal(&mut self) -> Result<(), NvStatus> {
        self.events.borrow_mut().push("finish".into());
        Ok(())
    }
    fn expire_source_diagnostics(&mut self) -> Result<(), NvStatus> {
        self.events.borrow_mut().push("expire".into());
        Ok(())
    }
    fn leave_interrupt_context(&mut self, context: Self::Context) -> Result<(), NvStatus> {
        assert_eq!(context, 0x12345);
        self.events.borrow_mut().push("leave".into());
        Ok(())
    }
}

#[test]
#[ignore = "requires the original GV100 scoped stall instruction transcript"]
fn compare_original_scoped_pmu_dispatch() {
    let path = std::env::var_os("NV_RS_GV100_PMU_SCOPE_ORACLE").unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    let routes = StallRoutes::new(&[]);
    let registered = [
        4, 3, 1, 8, 0xe, 0x2b, 2, 7, 0xb, 0xd, 0x2d, 0x2e, 0x31, 0x9c, 0x32,
    ]
    .map(|id| Engine::new(id).unwrap());
    for row in data.lines() {
        let (input, expected) = row.split_once(';').unwrap();
        let mut fields = input
            .split_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap());
        let events = RefCell::new(Vec::new());
        let mut owner = Fixture {
            events: &events,
            live: fields.next().unwrap() != 0,
            disconnect: fields.next().unwrap() != 0,
            augmented: 0,
        };
        let mut io = Registers {
            events: &events,
            pending: fields.next().unwrap(),
        };
        owner.augmented = fields.next().unwrap();
        assert_eq!(
            pmu_wait_pass(&mut io, &routes, &registered, &mut owner, |owner| {
                owner.dispatch_other(Engine::new(0xe)?)
            }),
            Ok(()),
            "{row}"
        );
        assert_eq!(events.borrow().join(" "), expected, "{row}");
    }
    assert_eq!(data.lines().count(), 56);
}

#[test]
fn failed_pmu_provider_still_expires_diagnostics_and_restores_context() {
    let events = RefCell::new(Vec::new());
    let mut owner = Fixture {
        events: &events,
        live: true,
        disconnect: false,
        augmented: 0,
    };
    let mut registers = Registers {
        events: &events,
        pending: 1 << 24,
    };
    let result = pmu_wait_pass(
        &mut registers,
        &StallRoutes::new(&[]),
        &[Engine::new(0xe).unwrap()],
        &mut owner,
        |_| Err(NvStatus(0x55)),
    );
    assert_eq!(result, Err(NvStatus(0x55)));
    assert_eq!(
        events.borrow().join(" "),
        "thermal r:0 enter r:100 augment expire leave"
    );
}
