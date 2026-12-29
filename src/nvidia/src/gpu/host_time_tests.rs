extern crate std;
use super::*;
use std::vec::Vec;
#[derive(Default)]
struct Backend {
    flags: u32,
    calls: Vec<(u8, u32)>,
    fail: Option<u8>,
}
impl Backend {
    fn call(&mut self, kind: u8, value: u32) -> Result<(), NvStatus> {
        self.calls.push((kind, value));
        if self.fail == Some(kind) {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(())
        }
    }
}
impl Io for Backend {
    fn context(&mut self) -> Result<u32, NvStatus> {
        if self.fail == Some(0) {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(self.flags)
        }
    }
    fn busy_ms(&mut self, ms: u32) -> Result<(), NvStatus> {
        self.call(1, ms)
    }
    fn busy_us(&mut self, us: u32) -> Result<(), NvStatus> {
        self.call(2, us)
    }
    fn schedule_tick(&mut self) -> Result<(), NvStatus> {
        self.call(3, 1)
    }
    fn illegal_yield_diagnostic(&mut self) -> Result<(), NvStatus> {
        self.call(4, 0)
    }
}
#[test]
fn unavailable_services_are_not_executed_success_or_context_rejection() {
    for failed in [0, 1, 2] {
        let mut b = Backend {
            fail: Some(failed),
            ..Default::default()
        };
        assert_eq!(delay_us(&mut b, 1001), Err(NvStatus::NOT_SUPPORTED));
        assert!(!b.calls.iter().any(|(kind, _)| *kind == 3));
    }
    for (flags, fail) in [(0, 3), (INTERRUPT, 4)] {
        let mut b = Backend {
            flags,
            fail: Some(fail),
            ..Default::default()
        };
        assert_eq!(schedule(&mut b), Err(NvStatus::NOT_SUPPORTED));
    }
}

include!("host_time_oracle_vectors.rs");
#[test]
fn unchanged_original_linux_source_vectors_match_status_and_primitive_calls() {
    for &(operation, flags, duration, status, ms, us, ticks, diagnostics) in VECTORS {
        let mut backend = Backend {
            flags,
            ..Default::default()
        };
        let actual = match operation {
            0 => delay_us(&mut backend, duration),
            1 => schedule(&mut backend),
            2 => delay_ns_wrapper(&mut backend, duration),
            _ => panic!("operation"),
        };
        assert_eq!(actual, Ok(NvStatus(status)));
        let mut expected = Vec::new();
        if ms != 0 {
            expected.push((1, ms));
        }
        if us != 0 {
            expected.push((2, us));
        }
        if ticks != 0 {
            assert_eq!(ticks, 1);
            expected.push((3, 1));
        }
        if diagnostics != 0 {
            assert_eq!(diagnostics, 1);
            expected.push((4, 0));
        }
        assert_eq!(backend.calls, expected);
    }
}
