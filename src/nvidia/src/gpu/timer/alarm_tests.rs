//! Offline `[V]` unit tests for `gpu::timer::alarm` (`program_alarm`,
//! `program_countdown`, and `schedule`).
use super::*;
extern crate std;
use std::collections::VecDeque;
use std::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    Disabled,
    Countdown,
    AccessState,
    Write(u32, u32, u64),
    ReadTime,
    AlarmPending,
    Diagnostic(Diagnostic),
}

struct MockIo {
    disabled: Result<u8, NvStatus>,
    countdown: Result<u8, NvStatus>,
    access_state: Result<u32, NvStatus>,
    writes: VecDeque<Result<(), NvStatus>>,
    times: VecDeque<Result<TimeRead, NvStatus>>,
    pendings: VecDeque<Result<u8, NvStatus>>,
    diagnostics: VecDeque<Result<(), NvStatus>>,
    default_time: u64,
    default_pending: u8,
    ops: Vec<Op>,
}

impl MockIo {
    fn new() -> Self {
        Self {
            disabled: Ok(0),
            countdown: Ok(0),
            access_state: Ok(0),
            writes: VecDeque::new(),
            times: VecDeque::new(),
            pendings: VecDeque::new(),
            diagnostics: VecDeque::new(),
            default_time: 0,
            default_pending: 0,
            ops: Vec::new(),
        }
    }
}

impl Io for MockIo {
    fn disabled_24c(&mut self) -> Result<u8, NvStatus> {
        self.ops.push(Op::Disabled);
        self.disabled
    }

    fn countdown_248(&mut self) -> Result<u8, NvStatus> {
        self.ops.push(Op::Countdown);
        self.countdown
    }

    fn gpu_access_state_908(&mut self) -> Result<u32, NvStatus> {
        self.ops.push(Op::AccessState);
        self.access_state
    }

    fn write_timer(&mut self, offset: u32, value: u32, flags: u64) -> Result<(), NvStatus> {
        self.ops.push(Op::Write(offset, value, flags));
        self.writes.pop_front().unwrap_or(Ok(()))
    }

    fn read_time_flags0(&mut self) -> Result<TimeRead, NvStatus> {
        self.ops.push(Op::ReadTime);
        self.times.pop_front().unwrap_or(Ok(TimeRead {
            value: self.default_time,
            status: ExecutedStatus::completed(NvStatus::OK),
        }))
    }

    fn alarm_pending_flags0(&mut self) -> Result<u8, NvStatus> {
        self.ops.push(Op::AlarmPending);
        self.pendings
            .pop_front()
            .unwrap_or(Ok(self.default_pending))
    }

    fn diagnostic(&mut self, diagnostic: Diagnostic) -> Result<(), NvStatus> {
        self.ops.push(Op::Diagnostic(diagnostic));
        self.diagnostics.pop_front().unwrap_or(Ok(()))
    }
}

#[test]
fn program_alarm_stops_future_and_forwards_write_flags() {
    let mut io = MockIo::new();
    // Low byte and high byte bits outside 0x00ff_ff00 must NOT trigger rejection.
    io.access_state = Ok(0xff00_00ff);
    io.times.push_back(Ok(TimeRead {
        value: 0x0000_0001_0000_0900,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));

    let mut state = State::from_owner();
    let deadline = 0x0000_0001_0000_1000u64;
    let flags = 0xdead_beef_0000_0007u64;
    let receipt = program_alarm(&mut io, &mut state, deadline, flags).unwrap();

    assert_eq!(receipt.executed.status(), NvStatus::OK);
    assert_eq!(receipt.stop, AlarmStop::Future);
    assert_eq!(receipt.attempts, 1);
    assert_eq!(state.unavailable(), None);
    assert_eq!(
        state.progress(),
        Progress {
            write_attempts: 1,
            writes_completed: 1,
            time_attempts: 1,
            time_reads_completed: 1,
            pending_attempts: 0,
            pending_reads_completed: 0,
            executed_time_errors: 0,
            last_time_status: Some(NvStatus::OK),
            current_deadline: deadline,
            last_write: Some((ALARM, 0x0000_1000, flags)),
        }
    );
    assert_eq!(
        io.ops,
        std::vec![
            Op::AccessState,
            Op::Write(ALARM, 0x0000_1000, flags),
            Op::ReadTime,
        ]
    );
}

#[test]
fn program_alarm_rejects_access_state_mask_with_diagnostic_and_status_0x11() {
    let mut io = MockIo::new();
    io.access_state = Ok(0x0000_0100);

    let mut state = State::from_owner();
    let receipt = program_alarm(&mut io, &mut state, 5_000, 0x1234).unwrap();

    assert_eq!(receipt.executed.status(), NvStatus(0x11));
    assert_eq!(receipt.stop, AlarmStop::AccessRejected);
    assert_eq!(receipt.attempts, 0);
    assert_eq!(state.progress().write_attempts, 0);
    assert_eq!(state.progress().writes_completed, 0);
    assert_eq!(state.progress().current_deadline, 5_000);
    assert_eq!(
        io.ops,
        std::vec![
            Op::AccessState,
            Op::Diagnostic(Diagnostic::AccessStateRejected8d),
        ]
    );
}

#[test]
fn program_alarm_updates_deadline_with_backoff_and_stops_when_pending() {
    let mut io = MockIo::new();
    // Attempt 1: deadline = 1_000, now = 1_100 (>= 1_000), pending = 0 -> new deadline = 1_100 + 250 = 1_350
    // Attempt 2: deadline = 1_350, now = 1_400 (>= 1_350), pending = 0 -> new deadline = 1_400 + 500 = 1_900
    // Attempt 3: deadline = 1_900, now = 1_900 (>= 1_900), pending = 1 -> stops Pending
    io.times.push_back(Ok(TimeRead {
        value: 1_100,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io.times.push_back(Ok(TimeRead {
        value: 1_400,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io.times.push_back(Ok(TimeRead {
        value: 1_900,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io.pendings.push_back(Ok(0));
    io.pendings.push_back(Ok(0));
    io.pendings.push_back(Ok(0x80));

    let mut state = State::from_owner();
    let flags = 0x55aa;
    let receipt = program_alarm(&mut io, &mut state, 1_000, flags).unwrap();

    assert_eq!(receipt.executed.status(), NvStatus::OK);
    assert_eq!(receipt.stop, AlarmStop::Pending);
    assert_eq!(receipt.attempts, 3);
    assert_eq!(state.progress().write_attempts, 3);
    assert_eq!(state.progress().writes_completed, 3);
    assert_eq!(state.progress().time_attempts, 3);
    assert_eq!(state.progress().time_reads_completed, 3);
    assert_eq!(state.progress().pending_attempts, 3);
    assert_eq!(state.progress().pending_reads_completed, 3);
    assert_eq!(state.progress().current_deadline, 1_900);
    assert_eq!(state.progress().last_write, Some((ALARM, 1_900, flags)));
    assert_eq!(
        io.ops,
        std::vec![
            Op::AccessState,
            Op::Write(ALARM, 1_000, flags),
            Op::ReadTime,
            Op::AlarmPending,
            Op::Write(ALARM, 1_350, flags),
            Op::ReadTime,
            Op::AlarmPending,
            Op::Write(ALARM, 1_900, flags),
            Op::ReadTime,
            Op::AlarmPending,
        ]
    );
}

#[test]
fn program_alarm_exhausts_24_retries_tracks_executed_time_errors_and_returns_ok() {
    let mut io = MockIo::new();
    // Simulate an executed time read error returning u64::MAX on every attempt so
    // `now < deadline` is always false and wrapping_add exercises wrap-around.
    for _ in 0..ALARM_ATTEMPTS {
        io.times.push_back(Ok(TimeRead {
            value: u64::MAX,
            status: ExecutedStatus::completed(NvStatus::INVALID_DATA),
        }));
        io.pendings.push_back(Ok(0));
    }

    let mut state = State::from_owner();
    let flags = 0x99;
    let receipt = program_alarm(&mut io, &mut state, 0x100, flags).unwrap();

    assert_eq!(receipt.executed.status(), NvStatus::OK);
    assert_eq!(receipt.stop, AlarmStop::RetryLimit);
    assert_eq!(receipt.attempts, ALARM_ATTEMPTS);
    assert_eq!(state.unavailable(), None);
    assert_eq!(state.progress().write_attempts, ALARM_ATTEMPTS);
    assert_eq!(state.progress().writes_completed, ALARM_ATTEMPTS);
    assert_eq!(state.progress().time_attempts, ALARM_ATTEMPTS);
    assert_eq!(state.progress().time_reads_completed, ALARM_ATTEMPTS);
    assert_eq!(state.progress().pending_attempts, ALARM_ATTEMPTS);
    assert_eq!(state.progress().pending_reads_completed, ALARM_ATTEMPTS);
    assert_eq!(state.progress().executed_time_errors, ALARM_ATTEMPTS);
    assert_eq!(
        state.progress().last_time_status,
        Some(NvStatus::INVALID_DATA)
    );

    // Check every written deadline value: attempt 1 writes 0x100; attempt k>1 writes
    // u64::MAX.wrapping_add(250 << (k - 2)) as u32.
    let writes: Vec<(u32, u32, u64)> = io
        .ops
        .iter()
        .filter_map(|op| match *op {
            Op::Write(off, val, f) => Some((off, val, f)),
            _ => None,
        })
        .collect();
    assert_eq!(writes.len(), usize::from(ALARM_ATTEMPTS));
    assert_eq!(writes[0], (ALARM, 0x100, flags));
    for (idx, &(off, val, f)) in writes.iter().enumerate().skip(1) {
        let lateness = 250u64 << (idx - 1);
        let expected_deadline = u64::MAX.wrapping_add(lateness);
        assert_eq!((off, val, f), (ALARM, expected_deadline as u32, flags));
    }
    let expected_final_deadline = u64::MAX.wrapping_add(250u64 << (ALARM_ATTEMPTS - 1));
    assert_eq!(state.progress().current_deadline, expected_final_deadline);
    assert_eq!(
        io.ops.last(),
        Some(&Op::Diagnostic(Diagnostic::RetryLimitAf))
    );
}

#[test]
fn program_countdown_ignores_access_state_and_forwards_flags() {
    let mut io = MockIo::new();
    // Countdown must never query gpu_access_state_908.
    io.access_state = Err(NvStatus::INVALID_DATA);

    let mut state = State::from_owner();
    let flags = 0xfeed_face_0000_0003u64;
    let status = program_countdown(&mut io, &mut state, 0x1234_5678, flags).unwrap();

    assert_eq!(status.status(), NvStatus::OK);
    assert_eq!(state.unavailable(), None);
    assert_eq!(
        state.progress(),
        Progress {
            write_attempts: 1,
            writes_completed: 1,
            time_attempts: 0,
            time_reads_completed: 0,
            pending_attempts: 0,
            pending_reads_completed: 0,
            executed_time_errors: 0,
            last_time_status: None,
            current_deadline: 0x1234_5678,
            last_write: Some((COUNTDOWN, 0x1234_5678, flags)),
        }
    );
    assert_eq!(io.ops, std::vec![Op::Write(COUNTDOWN, 0x1234_5678, flags)]);
}

#[test]
fn schedule_disabled_branch_stops_before_countdown_or_writes() {
    let mut io = MockIo::new();
    io.disabled = Ok(1);
    io.countdown = Err(NvStatus::INVALID_DATA);

    let mut state = State::from_owner();
    let receipt = schedule(&mut io, &mut state, 0xabcd).unwrap();

    assert_eq!(receipt.branch, Branch::Disabled);
    assert_eq!(receipt.ignored_dispatch_status, None);
    assert_eq!(receipt.ignored_time_status, None);
    assert_eq!(state.progress().write_attempts, 0);
    assert_eq!(state.progress().current_deadline, 0xabcd);
    assert_eq!(io.ops, std::vec![Op::Disabled]);
}

#[test]
fn schedule_alarm_branch_uses_zero_flags_and_records_ignored_statuses() {
    // Success path
    let mut io = MockIo::new();
    io.disabled = Ok(0);
    io.countdown = Ok(0);
    io.times.push_back(Ok(TimeRead {
        value: 500,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));

    let mut state = State::from_owner();
    let receipt = schedule(&mut io, &mut state, 1_000).unwrap();
    assert_eq!(receipt.branch, Branch::Alarm);
    assert_eq!(receipt.ignored_dispatch_status, Some(NvStatus::OK));
    assert_eq!(receipt.ignored_time_status, Some(NvStatus::OK));
    assert_eq!(
        io.ops,
        std::vec![
            Op::Disabled,
            Op::Countdown,
            Op::AccessState,
            Op::Write(ALARM, 1_000, 0),
            Op::ReadTime,
        ]
    );

    // Executed access-state rejection is preserved in ignored_dispatch_status, not outer Err.
    let mut io_rej = MockIo::new();
    io_rej.disabled = Ok(0);
    io_rej.countdown = Ok(0);
    io_rej.access_state = Ok(0x0001_0000);

    let mut state_rej = State::from_owner();
    let receipt_rej = schedule(&mut io_rej, &mut state_rej, 2_000).unwrap();
    assert_eq!(receipt_rej.branch, Branch::Alarm);
    assert_eq!(receipt_rej.ignored_dispatch_status, Some(NvStatus(0x11)));
    assert_eq!(receipt_rej.ignored_time_status, None);
    assert_eq!(state_rej.unavailable(), None);
}

#[test]
fn schedule_countdown_branch_computes_wrapping_delta_and_clamps_past_to_zero() {
    // Future deadline crossing a 32-bit boundary:
    // sample = 0x0000_0000_ffff_ff00, deadline = 0x0000_0001_0000_0050 -> delta = 0x150
    let mut io = MockIo::new();
    io.disabled = Ok(0);
    io.countdown = Ok(1);
    io.times.push_back(Ok(TimeRead {
        value: 0x0000_0000_ffff_ff00,
        status: ExecutedStatus::completed(NvStatus::STATE_IN_USE),
    }));

    let mut state = State::from_owner();
    let receipt = schedule(&mut io, &mut state, 0x0000_0001_0000_0050).unwrap();

    assert_eq!(receipt.branch, Branch::Countdown);
    assert_eq!(receipt.ignored_dispatch_status, Some(NvStatus::OK));
    assert_eq!(receipt.ignored_time_status, Some(NvStatus::STATE_IN_USE));
    assert_eq!(state.progress().executed_time_errors, 1);
    assert_eq!(state.progress().last_write, Some((COUNTDOWN, 0x150, 0)));
    assert_eq!(
        io.ops,
        std::vec![
            Op::Disabled,
            Op::Countdown,
            Op::ReadTime,
            Op::Write(COUNTDOWN, 0x150, 0),
        ]
    );

    // Past or equal deadline clamps delta to 0.
    let mut io_past = MockIo::new();
    io_past.disabled = Ok(0);
    io_past.countdown = Ok(1);
    io_past.times.push_back(Ok(TimeRead {
        value: 2_000,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    let receipt_past = schedule(&mut io_past, &mut state, 2_000).unwrap();
    assert_eq!(receipt_past.branch, Branch::Countdown);
    assert_eq!(state.progress().last_write, Some((COUNTDOWN, 0, 0)));
    assert_eq!(
        io_past.ops,
        std::vec![
            Op::Disabled,
            Op::Countdown,
            Op::ReadTime,
            Op::Write(COUNTDOWN, 0, 0),
        ]
    );
}

#[test]
fn failure_after_completed_write_preserves_progress_and_quarantines_state() {
    let mut io = MockIo::new();
    io.writes.push_back(Ok(()));
    io.times.push_back(Err(NvStatus::GPU_IS_LOST));

    let mut state = State::from_owner();
    let err = program_alarm(&mut io, &mut state, 0x2000, 0x77)
        .err()
        .expect("read_time_flags0 failure must propagate");
    assert_eq!(err, NvStatus::GPU_IS_LOST);
    assert_eq!(state.unavailable(), Some(NvStatus::GPU_IS_LOST));
    let snapshot = state.progress();
    assert_eq!(snapshot.write_attempts, 1);
    assert_eq!(snapshot.writes_completed, 1);
    assert_eq!(snapshot.time_attempts, 1);
    assert_eq!(snapshot.time_reads_completed, 0);
    assert_eq!(snapshot.last_write, Some((ALARM, 0x2000, 0x77)));

    // Quarantined state rejects every subsequent entry point without issuing any new IO.
    let ops_before = io.ops.len();
    assert_eq!(
        program_alarm(&mut io, &mut state, 0x3000, 0).err(),
        Some(NvStatus::GPU_IS_LOST)
    );
    assert_eq!(
        program_countdown(&mut io, &mut state, 100, 0).err(),
        Some(NvStatus::GPU_IS_LOST)
    );
    assert_eq!(
        schedule(&mut io, &mut state, 0x4000).err(),
        Some(NvStatus::GPU_IS_LOST)
    );
    assert_eq!(io.ops.len(), ops_before);
    assert_eq!(state.progress(), snapshot);
}

#[test]
fn failure_on_pending_or_retry_write_or_diagnostic_preserves_completed_writes() {
    // 1) Failure in alarm_pending_flags0 after write + time completed.
    let mut io = MockIo::new();
    io.times.push_back(Ok(TimeRead {
        value: 5_000,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io.pendings.push_back(Err(NvStatus::RESET_REQUIRED));

    let mut state = State::from_owner();
    assert_eq!(
        program_alarm(&mut io, &mut state, 4_000, 0x10).err(),
        Some(NvStatus::RESET_REQUIRED)
    );
    assert_eq!(state.unavailable(), Some(NvStatus::RESET_REQUIRED));
    assert_eq!(state.progress().writes_completed, 1);
    assert_eq!(state.progress().time_reads_completed, 1);
    assert_eq!(state.progress().pending_attempts, 1);
    assert_eq!(state.progress().pending_reads_completed, 0);

    // 2) Failure on second write_timer after first attempt completed cleanly.
    let mut io2 = MockIo::new();
    io2.writes.push_back(Ok(()));
    io2.writes.push_back(Err(NvStatus::TIMEOUT));
    io2.times.push_back(Ok(TimeRead {
        value: 1_000,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io2.pendings.push_back(Ok(0));

    let mut state2 = State::from_owner();
    assert_eq!(
        program_alarm(&mut io2, &mut state2, 1_000, 0x20).err(),
        Some(NvStatus::TIMEOUT)
    );
    assert_eq!(state2.unavailable(), Some(NvStatus::TIMEOUT));
    assert_eq!(state2.progress().write_attempts, 2);
    assert_eq!(state2.progress().writes_completed, 1);
    assert_eq!(state2.progress().current_deadline, 1_250);
    assert_eq!(state2.progress().last_write, Some((ALARM, 1_250, 0x20)));

    // 3) Failure in RetryLimitAf diagnostic after all 24 writes completed.
    let mut io3 = MockIo::new();
    io3.default_time = u64::MAX;
    io3.default_pending = 0;
    io3.diagnostics.push_back(Err(NvStatus::NOT_SUPPORTED));

    let mut state3 = State::from_owner();
    assert_eq!(
        program_alarm(&mut io3, &mut state3, 1_000, 0).err(),
        Some(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(state3.unavailable(), Some(NvStatus::NOT_SUPPORTED));
    assert_eq!(state3.progress().writes_completed, ALARM_ATTEMPTS);
    assert_eq!(state3.progress().pending_reads_completed, ALARM_ATTEMPTS);
}

#[test]
fn schedule_countdown_write_failure_after_time_read_quarantines_state() {
    let mut io = MockIo::new();
    io.disabled = Ok(0);
    io.countdown = Ok(1);
    io.times.push_back(Ok(TimeRead {
        value: 100,
        status: ExecutedStatus::completed(NvStatus::OK),
    }));
    io.writes.push_back(Err(NvStatus::TIMEOUT));

    let mut state = State::from_owner();
    assert_eq!(
        schedule(&mut io, &mut state, 300).err(),
        Some(NvStatus::TIMEOUT)
    );
    assert_eq!(state.unavailable(), Some(NvStatus::TIMEOUT));
    assert_eq!(state.progress().time_reads_completed, 1);
    assert_eq!(state.progress().write_attempts, 1);
    assert_eq!(state.progress().writes_completed, 0);
    assert_eq!(state.progress().last_write, Some((COUNTDOWN, 200, 0)));
}
