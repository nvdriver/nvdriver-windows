use super::*;
extern crate std;
use std::{cell::RefCell, format, string::String, vec::Vec};

struct Registers<'a>(&'a RefCell<Vec<String>>, bool);
impl RegisterIo for Registers<'_> {
    fn read32(&mut self, _: u32) -> Result<u32, NvStatus> {
        panic!("expiry issues the runlist command without polling")
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.0.borrow_mut().push(format!("w:{offset:x}:{value:x}"));
        if self.1 {
            Err(NvStatus(0xffff))
        } else {
            Ok(())
        }
    }
}

struct Fixture<'a> {
    trace: &'a RefCell<Vec<String>>,
    presence: u32,
    before: bool,
    admitted: bool,
    blocked: u8,
    restricted: bool,
    outgoing: NvStatus,
    incoming: NvStatus,
}

impl preempt::Services for Fixture<'_> {
    fn restricted(&mut self, runlist: u8) -> Result<bool, NvStatus> {
        assert_eq!(runlist, 4);
        self.trace.borrow_mut().push("lookup".into());
        Ok(self.restricted)
    }
    fn check_timeout(&mut self, _: u32) -> Result<ExecutedStatus, NvStatus> {
        panic!("expiry request must not wait")
    }
    fn service_recovery(&mut self, _: &mut dyn RegisterIo) -> Result<(), NvStatus> {
        panic!("expiry request must not wait")
    }
    fn diagnostic(&mut self, event: preempt::Diagnostic) {
        assert_eq!(event, preempt::Diagnostic::Restricted(4));
        self.trace.borrow_mut().push("restricted".into());
    }
}

impl Operations for Fixture<'_> {
    fn has_context(&mut self, member: u32) -> Result<bool, NvStatus> {
        assert!(member < 3);
        Ok(self.presence & (1 << member) != 0)
    }
    fn begin_timeout(&mut self, interval: u32) -> Result<(), NvStatus> {
        self.trace.borrow_mut().push(format!("begin:{interval:x}"));
        Ok(())
    }
    fn unload(&mut self, _: &mut dyn RegisterIo, member: u32) -> Result<ExecutedStatus, NvStatus> {
        self.trace.borrow_mut().push(format!("unload:{member}"));
        Ok(ExecutedStatus::completed(self.outgoing))
    }
    fn load(&mut self, _: &mut dyn RegisterIo, member: u32) -> Result<ExecutedStatus, NvStatus> {
        self.trace.borrow_mut().push(format!("load:{member}"));
        Ok(ExecutedStatus::completed(self.incoming))
    }
    fn hardware_state(&mut self) -> HardwareState {
        HardwareState {
            preempt_before_load: self.before,
            policy: preempt::Policy {
                blocked_917: self.blocked,
                lost_or_disabled_918: 0,
                blocked_926: 0,
                restriction_enabled_52f3: true,
                restriction_disabled_52f2: false,
            },
        }
    }
    fn incoming_allowed(&mut self) -> Result<bool, NvStatus> {
        Ok(self.admitted)
    }
    fn switch_diagnostic(&mut self, event: Diagnostic) {
        let mut trace = self.trace.borrow_mut();
        match event {
            Diagnostic::Outgoing(status) => trace.push(format!("outgoing:{:x}", status.0)),
            Diagnostic::Preempt {
                before_load,
                current,
            } => {
                let phase = if before_load { "before" } else { "after" };
                trace.push(format!("preempt:{phase}:{:x}", current.0));
            }
            Diagnostic::Incoming(status) => {
                trace.push(format!("incoming:{:x}", status.0));
                trace.push(format!("incoming:record:{:x}", status.0));
            }
            Diagnostic::Selection(_) => panic!("fixed mode emits no selection diagnostics"),
        }
    }
}

#[test]
#[ignore = "requires original FIFO context-switch oracle"]
fn compare_original_fifo_switch() {
    let path = std::env::var_os("NV_RS_GV100_SWITCH_ORACLE").unwrap();
    let vectors = std::fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for row in vectors.lines() {
        let (inputs, expected) = row.split_once(';').unwrap();
        let inputs: Vec<_> = inputs
            .split_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap())
            .collect();
        let [previous, selected, presence, selected_flag, current_flag, force, before, admitted, blocked, restricted, fallback_enabled, outgoing, incoming, status, final_force, expired, rearm] =
            inputs.as_slice()
        else {
            panic!("malformed switch test case");
        };
        let mut group = Group {
            selection: timeslice::Selection {
                current: 0,
                fixed: *selected,
                elapsed: 0,
                charge: 57,
                usage_limit: 0,
                use_usage_scan: false,
                use_fallback: *fallback_enabled != 0,
                fallback_cursor: 0,
            },
            policy: 4,
            previous: *previous,
            runlist: 4,
            expired: false,
            unavailable: None,
        };
        let mut members: [timeslice::Member; 3] = core::array::from_fn(|i| timeslice::Member {
            eligible: false,
            remaining: 0,
            threshold: 0,
            limit: 0,
            runtime: 0,
            usage: 0,
            debt: 0,
            selected_flag: i == *selected as usize && *selected_flag != 0,
            current_flag: i == *selected as usize && *current_flag != 0,
            force_switch: i == *selected as usize && *force != 0,
        });
        let (fallback, members) = members.split_last_mut().unwrap();
        let trace = RefCell::new(Vec::new());
        let mut ops = Fixture {
            trace: &trace,
            presence: *presence,
            before: *before != 0,
            admitted: *admitted != 0,
            blocked: *blocked as u8,
            restricted: *restricted != 0,
            outgoing: NvStatus(*outgoing),
            incoming: NvStatus(*incoming),
        };
        let result = expire(
            &mut Registers(&trace, false),
            &mut ops,
            &mut group,
            members,
            fallback,
        );
        let expected_result = if *rearm != 0 {
            Outcome::Rearm
        } else {
            Outcome::Complete(ExecutedStatus::completed(NvStatus(*status)))
        };
        assert_eq!(result, Ok(expected_result), "{row}");
        assert_eq!(group.selection.current, *selected, "{row}");
        assert_eq!(u32::from(group.expired), *expired, "{row}");
        assert_eq!(
            u32::from(
                member_at(*selected, members, fallback)
                    .unwrap()
                    .force_switch
            ),
            *final_force,
            "{row}"
        );
        assert_eq!(trace.into_inner().join(" "), expected, "{row}");
        cases += 1;
    }
    assert_eq!(cases, 189);
}

#[test]
fn uncertain_preempt_write_quarantines_the_group_before_load() {
    let trace = RefCell::new(Vec::new());
    let mut ops = Fixture {
        trace: &trace,
        presence: 3,
        before: true,
        admitted: true,
        blocked: 0,
        restricted: false,
        outgoing: NvStatus::OK,
        incoming: NvStatus::OK,
    };
    let mut group = Group::from_owner(
        timeslice::Selection {
            current: 0,
            fixed: 1,
            elapsed: 0,
            charge: 57,
            usage_limit: 0,
            use_usage_scan: false,
            use_fallback: false,
            fallback_cursor: 0,
        },
        4,
        0,
        4,
        false,
    );
    let mut storage: [timeslice::Member; 2] = core::array::from_fn(|_| timeslice::Member {
        eligible: true,
        remaining: 0,
        threshold: 0,
        limit: 0,
        selected_flag: false,
        current_flag: false,
        force_switch: true,
        runtime: 0,
        usage: 0,
        debt: 0,
    });
    let (fallback, members) = storage.split_last_mut().unwrap();
    let mut io = Registers(&trace, true);
    assert_eq!(
        expire(&mut io, &mut ops, &mut group, members, fallback),
        Err(NvStatus(0xffff))
    );
    assert_eq!(group.unavailable(), Some(NvStatus(0xffff)));
    assert!(group.expired && fallback.force_switch);
    assert_eq!(
        expire(&mut io, &mut ops, &mut group, members, fallback),
        Err(NvStatus(0xffff))
    );
    assert_eq!(
        trace.into_inner().join(" "),
        "begin:39 unload:0 lookup w:2638:10"
    );
}
