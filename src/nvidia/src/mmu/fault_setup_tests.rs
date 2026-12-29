use super::*;
extern crate std;
use std::{vec, vec::Vec};
#[derive(Default)]
struct Io {
    reads: Vec<u32>,
    events: Vec<(bool, u32, u32)>,
    next: usize,
    fail: Option<usize>,
}
impl RegisterIo for Io {
    fn read32(&mut self, o: u32) -> Result<u32, NvStatus> {
        self.events.push((false, o, 0));
        if self.fail == Some(self.events.len()) {
            return Err(NvStatus(0x55));
        }
        let v = self.reads[self.next];
        self.next += 1;
        Ok(v)
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<(), NvStatus> {
        self.events.push((true, o, v));
        if self.fail == Some(self.events.len()) {
            Err(NvStatus(0x55))
        } else {
            Ok(())
        }
    }
}
#[test]
fn exact_default_selection_and_capacity_are_observed_not_assumed() {
    let mut state =
        DefaultSize::new(SizePolicy::HardwareDefault, RuntimeVariant::PfMonolithic).unwrap();
    let mut io = Io {
        reads: vec![0x20000001, 0x60000100],
        ..Io::default()
    };
    assert_eq!(state.issue(&mut io), Ok(256));
    assert_eq!(
        io.events,
        [(false, SIZE, 0), (true, SIZE, 0x60000001), (false, SIZE, 0)]
    );
    assert_eq!(state.entries(), Some(256));
    assert_eq!(state.completed_writes(), 1);
    assert_eq!(state.issue(&mut io), Err(Error::State));
    let mut custom =
        DefaultSize::new(SizePolicy::Platform10240, RuntimeVariant::PfMonolithic).unwrap();
    let mut io = Io {
        reads: vec![0x60000001, 0x20000100, 0x20002800],
        ..Io::default()
    };
    assert_eq!(custom.issue(&mut io), Ok(10240));
    assert_eq!(
        io.events,
        [
            (false, SIZE, 0),
            (true, SIZE, 0x20000001),
            (false, SIZE, 0),
            (true, SIZE, 0x20002800),
            (false, SIZE, 0)
        ]
    );
    assert!(!custom.custom_count_mismatch());
}
#[test]
fn every_bus_failure_retains_attempted_progress_and_prevents_replay() {
    for policy in [SizePolicy::HardwareDefault, SizePolicy::Platform10240] {
        let count = if policy == SizePolicy::HardwareDefault {
            3
        } else {
            5
        };
        for failed in 1..=count {
            let mut state = DefaultSize::new(policy, RuntimeVariant::PfMonolithic).unwrap();
            let mut io = Io {
                reads: vec![1, 256, 10240],
                fail: Some(failed),
                ..Io::default()
            };
            assert_eq!(state.issue(&mut io), Err(Error::Backend(NvStatus(0x55))));
            assert_eq!(state.phase(), Phase::Failed);
            assert_eq!(
                state.failed_at(),
                Some(
                    [
                        Phase::ReadInitial,
                        Phase::SelectDefault,
                        Phase::ReadDefault,
                        Phase::SetCount,
                        Phase::ReadCount
                    ][failed - 1]
                )
            );
            assert_eq!(io.events.len(), failed);
            let attempted = io.events.iter().filter(|e| e.0).count() as u8;
            assert_eq!(state.attempted_writes(), attempted);
            assert_eq!(
                state.completed_writes(),
                attempted - u8::from(io.events.last().unwrap().0)
            );
            assert_eq!(state.issue(&mut io), Err(Error::State));
            assert_eq!(io.events.len(), failed);
        }
    }
}
#[test]
fn unavailable_live_or_zero_capacity_and_custom_assertion_are_distinct() {
    for flags in 0..8 {
        assert_eq!(
            SizePolicy::from_original_flags(flags & 1 != 0, flags & 2 != 0, flags & 4 != 0),
            if flags & 3 == 3 || flags & 4 != 0 {
                SizePolicy::Platform10240
            } else {
                SizePolicy::HardwareDefault
            }
        );
    }
    assert_eq!(
        DefaultSize::new(SizePolicy::HardwareDefault, RuntimeVariant::PfKernelOnly),
        Err(Error::Unsupported)
    );
    let mut live =
        DefaultSize::new(SizePolicy::HardwareDefault, RuntimeVariant::PfMonolithic).unwrap();
    let mut io = Io {
        reads: vec![0x80000000],
        ..Io::default()
    };
    assert_eq!(live.issue(&mut io), Err(Error::Busy));
    assert_eq!(live.attempted_writes(), 0);
    let mut zero =
        DefaultSize::new(SizePolicy::HardwareDefault, RuntimeVariant::PfMonolithic).unwrap();
    let mut io = Io {
        reads: vec![0, 0x40000000],
        ..Io::default()
    };
    assert_eq!(zero.issue(&mut io), Err(Error::InvalidCount));
    let mut mismatch =
        DefaultSize::new(SizePolicy::Platform10240, RuntimeVariant::PfMonolithic).unwrap();
    let mut io = Io {
        reads: vec![0, 0, 0x10],
        ..Io::default()
    };
    assert_eq!(mismatch.issue(&mut io), Ok(16));
    assert!(mismatch.custom_count_mismatch());
}
#[path = "fault_setup_vectors.rs"]
mod original;
#[test]
fn every_original_policy_and_register_trace_matches_native_default_getter() {
    for row in original::VECTORS {
        let policy = SizePolicy::from_original_flags(
            row.flags & 1 != 0,
            row.flags & 2 != 0,
            row.flags & 4 != 0,
        );
        assert_eq!(policy == SizePolicy::Platform10240, row.custom);
        let mut state = DefaultSize::new(policy, RuntimeVariant::PfMonolithic).unwrap();
        let mut io = Io {
            reads: row.reads[..if row.custom { 3 } else { 2 }].to_vec(),
            ..Io::default()
        };
        assert_eq!(state.issue(&mut io), Ok(row.count));
        assert_eq!(state.entries(), Some(row.count));
        let expected = if row.custom {
            vec![
                (false, SIZE, 0),
                (true, SIZE, row.writes[0]),
                (false, SIZE, 0),
                (true, SIZE, row.writes[1]),
                (false, SIZE, 0),
            ]
        } else {
            vec![
                (false, SIZE, 0),
                (true, SIZE, row.writes[0]),
                (false, SIZE, 0),
            ]
        };
        assert_eq!(io.events, expected);
    }
}
