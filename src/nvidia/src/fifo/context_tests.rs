use super::*;
extern crate std;
use std::{cell::RefCell, format, string::String, vec::Vec};

struct Registers<'a> {
    trace: &'a RefCell<Vec<String>>,
    fail: Option<u32>,
}

impl RegisterIo for Registers<'_> {
    fn read32(&mut self, _: u32) -> Result<u32, NvStatus> {
        panic!("context submission writes a register pair");
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.trace
            .borrow_mut()
            .push(format!("w:{offset:x}:{value:x}"));
        if self.fail == Some(offset) {
            return Err(NvStatus(0xffff));
        }
        Ok(())
    }
}

fn policy(enabled: bool) -> preempt::Policy {
    preempt::Policy {
        blocked_917: 0,
        lost_or_disabled_918: 0,
        blocked_926: 0,
        restriction_enabled_52f3: enabled,
        restriction_disabled_52f2: false,
    }
}

#[test]
fn both_partial_write_failures_preserve_phase_and_block_retry() {
    let descriptor = Descriptor {
        address: 0xabc000,
        address_space_70: 2,
        coherency_7c: 0,
    };
    for (register, phase, expected_writes) in [
        (INSTANCE, Phase::PointerWriteUncertain, 1),
        (COMMAND, Phase::CommandWriteUncertain, 2),
    ] {
        let trace = RefCell::new(Vec::new());
        let mut io = Registers {
            trace: &trace,
            fail: Some(register),
        };
        let mut command = Command::new(&descriptor, 4, 16, 0x10000).ok().unwrap();
        assert_eq!(
            command.submit_locked(&mut io, &policy(false), |_| Ok(false)),
            Err(NvStatus(0xffff))
        );
        assert_eq!(command.phase(), phase);
        assert_eq!(
            command.submit_locked(&mut io, &policy(false), |_| Ok(false)),
            Err(NvStatus(0x40))
        );
        assert_eq!(trace.borrow().len(), expected_writes);
    }
}

#[test]
fn invalid_descriptor_cannot_alias_the_hardware_pointer() {
    for address in [0x1001, 1 << 40, u64::MAX] {
        let descriptor = Descriptor {
            address,
            address_space_70: 1,
            coherency_7c: 0,
        };
        assert_eq!(
            Command::new(&descriptor, 0, 16, 0).err(),
            Some(NvStatus::INVALID_ARGUMENT)
        );
    }
    let descriptor = Descriptor {
        address: 0x1000,
        address_space_70: 4,
        coherency_7c: 0,
    };
    assert_eq!(
        Command::new(&descriptor, 0, 16, 0).err(),
        Some(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(
        Command::new(&descriptor, 3, 3, 0).err(),
        Some(NvStatus::INVALID_ARGUMENT)
    );
}

#[test]
#[ignore = "requires original GV100 context command oracle"]
fn compare_original_fifo_context() {
    let path = std::env::var_os("NV_RS_GV100_CONTEXT_ORACLE").unwrap();
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in oracle.lines() {
        let (inputs, expected) = row.split_once(';').unwrap();
        let inputs: Vec<_> = inputs
            .split_whitespace()
            .map(|n| u64::from_str_radix(n, 16).unwrap())
            .collect();
        let [runlist, space, coherency, address, kind, restricted, enabled, status] =
            inputs.as_slice()
        else {
            panic!("invalid context command vector");
        };
        let descriptor = Descriptor {
            address: *address,
            address_space_70: *space as u32,
            coherency_7c: *coherency as u32,
        };
        let mut command = Command::new(&descriptor, *runlist as u8, 16, *kind as u32)
            .ok()
            .unwrap();
        let trace = RefCell::new(Vec::new());
        let mut io = Registers {
            trace: &trace,
            fail: None,
        };
        let result = command
            .submit_locked(&mut io, &policy(*enabled != 0), |index| {
                assert_eq!(index, *runlist as u8);
                trace.borrow_mut().push("lookup".into());
                Ok(*restricted != 0)
            })
            .unwrap();
        assert_eq!(u64::from(result.status().0), *status, "{row}");
        assert_eq!(
            trace.into_inner().join(" "),
            expected.strip_prefix("sfence").unwrap().trim(),
            "{row}"
        );
        assert_eq!(
            command.phase(),
            if *status == 0 {
                Phase::Submitted
            } else {
                Phase::Restricted
            }
        );
        count += 1;
    }
    assert_eq!(count, 162);
}

struct DispatchFixture<'a> {
    trace: &'a RefCell<Vec<String>>,
    restriction_enabled: bool,
    restriction_results: [bool; 2],
    lookups: usize,
    owns_lpwr: bool,
    release_failures: u8,
}

impl DispatchPolicy for DispatchFixture<'_> {
    fn restriction_policy(&mut self) -> preempt::Policy {
        policy(self.restriction_enabled)
    }
    fn restricted(&mut self, _: u8) -> Result<bool, NvStatus> {
        self.trace.borrow_mut().push("lookup".into());
        let result = self.restriction_results[self.lookups];
        self.lookups += 1;
        Ok(result)
    }
    fn runlist_count(&mut self) -> Result<u32, NvStatus> {
        Ok(16)
    }
    fn diagnostic(&mut self, event: DispatchDiagnostic) {
        self.trace.borrow_mut().push(
            match event {
                DispatchDiagnostic::Restricted(_) => "outer:restricted",
                DispatchDiagnostic::MissingDescriptorOrRunlist(_) => "outer:invalid",
            }
            .into(),
        );
    }
}

impl DispatchServices for DispatchFixture<'_> {
    fn acquire_lpwr(&mut self) -> Result<bool, NvStatus> {
        self.trace.borrow_mut().push("lpwr:get".into());
        Ok(self.owns_lpwr)
    }
    fn release_lpwr(&mut self) -> Result<(), NvStatus> {
        self.trace.borrow_mut().push("lpwr:put".into());
        if self.release_failures != 0 {
            self.release_failures -= 1;
            return Err(NvStatus(0x55));
        }
        Ok(())
    }
}

#[test]
fn uncertain_command_and_failed_lpwr_release_cannot_replay_submission() {
    let trace = RefCell::new(Vec::new());
    let mut owner = DispatchFixture {
        trace: &trace,
        restriction_enabled: false,
        restriction_results: [false, false],
        lookups: 0,
        owns_lpwr: true,
        release_failures: 1,
    };
    let desc = Descriptor {
        address: 0x12345000,
        address_space_70: 2,
        coherency_7c: 0,
    };
    let mut request = Dispatch::default();
    let input = || DispatchInput {
        descriptor: Some(&desc),
        runlist: 4,
        control: 0x5678,
        thread_flags_48: 0,
    };
    let mut registers = Registers {
        trace: &trace,
        fail: Some(COMMAND),
    };
    assert_eq!(
        request.run(input(), &mut owner, |command, _owner| {
            command.submit_locked(&mut registers, &policy(false), |_| Ok(false))
        }),
        Err(NvStatus(0xffff))
    );
    assert!(request.power_reference_held());
    assert_eq!(request.command_phase(), Some(Phase::CommandWriteUncertain));
    assert_eq!(
        request.run(input(), &mut owner, |_, _| panic!("must not replay")),
        Err(NvStatus(0x40))
    );
    assert_eq!(request.release_power(&mut owner), Ok(()));
    assert!(!request.power_reference_held());
    assert_eq!(
        trace.into_inner().join(" "),
        "lpwr:get w:2270:12345 w:2274:405678 lpwr:put lpwr:put"
    );
}

#[test]
#[ignore = "requires original context wrapper instructions"]
fn compare_original_fifo_context_wrapper() {
    let path = std::env::var_os("NV_RS_GV100_CONTEXT_WRAPPER_ORACLE").unwrap();
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in oracle.lines() {
        let (input, expected) = row.split_once(';').unwrap();
        let input: Vec<_> = input
            .split_whitespace()
            .map(|n| u32::from_str_radix(n, 16).unwrap())
            .collect();
        let [enabled, outer, inner, runlist, descriptor, thread_has_lpwr, owns_lpwr, status] =
            input.as_slice()
        else {
            panic!("malformed wrapper case");
        };
        let trace = RefCell::new(Vec::new());
        let mut owner = DispatchFixture {
            trace: &trace,
            restriction_enabled: *enabled != 0,
            restriction_results: [*outer != 0, *inner != 0],
            lookups: 0,
            owns_lpwr: *owns_lpwr != 0,
            release_failures: 0,
        };
        let desc = Descriptor {
            address: 0x12345000,
            address_space_70: 2,
            coherency_7c: 0,
        };
        let mut request = Dispatch::default();
        let result = request
            .run(
                DispatchInput {
                    descriptor: (*descriptor != 0).then_some(&desc),
                    runlist: *runlist as u8,
                    control: 0x12345678,
                    thread_flags_48: (*thread_has_lpwr as u8) << 3,
                },
                &mut owner,
                |command, owner| {
                    trace.borrow_mut().push("sfence".into());
                    let policy = owner.restriction_policy();
                    command.submit_locked(
                        &mut Registers {
                            trace: &trace,
                            fail: None,
                        },
                        &policy,
                        |runlist| owner.restricted(runlist),
                    )
                },
            )
            .unwrap();
        assert_eq!(result.status().0, *status, "{row}");
        assert_eq!(trace.into_inner().join(" "), expected, "{row}");
        assert!(!request.power_reference_held());
        if *status == 0 {
            let child_status = if *enabled != 0 && *inner != 0 {
                0x40
            } else {
                0
            };
            assert_eq!(
                request.child_status().unwrap().status(),
                NvStatus(child_status)
            );
        } else {
            assert_eq!(request.child_status(), None);
        }
        count += 1;
    }
    assert_eq!(count, 48);
}
