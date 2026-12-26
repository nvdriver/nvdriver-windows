use super::*;
extern crate std;
use std::{string::String, vec::Vec};

struct Fixture {
    enabled: bool,
    mode: bool,
    scenario: u32,
    trace: Vec<String>,
}

impl Operations for Fixture {
    fn engine_enabled(&mut self, _: u8) -> Result<bool, NvStatus> {
        Ok(self.enabled)
    }
    fn alternate_mode(&mut self) -> Result<bool, NvStatus> {
        Ok(self.mode)
    }
    fn admitted(&mut self) -> Result<bool, NvStatus> {
        Ok(true)
    }
    fn prepare_disallow(&mut self, _: u8) -> Result<Prepared, NvStatus> {
        self.trace.push("prepare".into());
        Ok(Prepared {
            status: ExecutedStatus::completed(NvStatus(if self.scenario == 4 { 0x11 } else { 0 })),
            restore_context: true,
        })
    }
    fn restore_context(&mut self) -> Result<(), NvStatus> {
        self.trace.push("restore".into());
        Ok(())
    }
    fn post_disallow(&mut self, packet: &[u8; 0x14]) -> Result<ExecutedStatus, NvStatus> {
        use std::fmt::Write;
        let mut log = String::from("post:");
        for byte in packet {
            write!(log, "{byte:02x}").unwrap();
        }
        self.trace.push(log);
        if self.scenario == 10 {
            return Err(NvStatus(0x55));
        }
        Ok(ExecutedStatus::completed(NvStatus(if self.scenario == 3 {
            0x11
        } else {
            0
        })))
    }
    fn begin_wait(&mut self) -> Result<NonZeroU32, NvStatus> {
        self.trace.push("begin".into());
        Ok(NonZeroU32::new(3).unwrap())
    }
    fn service_messages(&mut self, _: u8, state: &mut u32) -> Result<(), NvStatus> {
        self.trace.push("service".into());
        *state = 2;
        Ok(())
    }
    fn check_wait(&mut self, line: u32) -> Result<ExecutedStatus, NvStatus> {
        assert_eq!(line, 0x950);
        self.trace.push("check".into());
        Ok(ExecutedStatus::completed(if self.scenario == 5 {
            TIMEOUT
        } else {
            NvStatus::OK
        }))
    }
    fn disallow_alternate(&mut self, _: u8) -> Result<ExecutedStatus, NvStatus> {
        self.trace.push("alternate".into());
        Ok(ExecutedStatus::completed(NvStatus(0x11)))
    }
    fn first_hold(&mut self, _: u8) -> Result<(), NvStatus> {
        // The modeled original domain has its watcher-enable byte clear.
        Ok(())
    }
    fn flush_deferred_event(&mut self) -> Result<(), NvStatus> {
        self.trace.push("flush".into());
        if self.scenario == 8 {
            self.enabled = false;
        }
        Ok(())
    }
    fn allow_hal(&mut self, _: u8) -> Result<ExecutedStatus, NvStatus> {
        self.trace.push("allow".into());
        Ok(ExecutedStatus::completed(NvStatus(0x11)))
    }
    fn diagnostic(&mut self, event: Diagnostic) {
        self.trace.push(
            match event {
                Diagnostic::WaitTimeout => "timeout",
                Diagnostic::ReleaseWithoutHold { .. } => "underflow",
            }
            .into(),
        );
    }
}

#[test]
fn unavailable_firmware_post_restores_context_and_prevents_replay() {
    let mut engine = Engine {
        ready_e9: true,
        ..Engine::default()
    };
    let mut owner = Fixture {
        enabled: true,
        mode: false,
        scenario: 10,
        trace: Vec::new(),
    };
    assert_eq!(disable(&mut engine, 2, &mut owner), Err(NvStatus(0x55)));
    assert_eq!(engine.unavailable(), Some(NvStatus(0x55)));
    assert_eq!(engine.firmware_state_10c, 0);
    assert_eq!(engine.count_104, 0);
    assert_eq!(disable(&mut engine, 2, &mut owner), Err(NvStatus(0x55)));
    assert_eq!(
        owner.trace,
        [
            "prepare",
            "post:0203050000000000000000000000000002000000",
            "restore"
        ]
    );
}

#[test]
#[ignore = "requires original LPWR engine fallback instructions"]
fn compare_original_fifo_lpwr_engine() {
    let path = std::env::var_os("NV_RS_GV100_LPWR_ENGINE_ORACLE").unwrap();
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for row in oracle.lines() {
        let (input, trace) = row.split_once(';').unwrap();
        let values: Vec<_> = input
            .split_whitespace()
            .map(|n| u32::from_str_radix(n, 16).unwrap())
            .collect();
        let [engine, mode, scenario, enabled, ready, count, requests, firmware, count104, requests108, ack, count110, requests114, pending, hold] =
            values.as_slice()
        else {
            panic!("invalid LPWR engine case");
        };
        let mut state = Engine {
            ready_e9: *ready != 0,
            count_104: *count as i32,
            requests_108: *requests,
            firmware_state_10c: *firmware,
            count_110: *count as i32,
            requests_114: *requests,
            ..Engine::default()
        };
        let mut owner = Fixture {
            enabled: *enabled != 0,
            mode: *mode != 0,
            scenario: *scenario,
            trace: Vec::new(),
        };
        assert_eq!(disable(&mut state, *engine as u8, &mut owner), Ok(()));
        let observed = [
            state.count_104 as u32,
            state.requests_108,
            state.firmware_state_10c,
            state.count_110 as u32,
            state.requests_114,
            u32::from(state.pending_118),
            state.hold_reasons_154,
        ];
        assert_eq!(
            observed,
            [
                *count104,
                *requests108,
                *ack,
                *count110,
                *requests114,
                *pending,
                *hold
            ],
            "{row}"
        );
        assert_eq!(owner.trace.join(" "), trace, "{row}");
        cases += 1;
    }
    assert_eq!(cases, 80);
}
