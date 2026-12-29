//! Selected580 timer scheduling016384 and alarm/countdown059642/059655.
//! The caller retains the real timer/GPU/lock/register/time owners. Scheduling
//! completion is not alarm delivery, callback completion, or GPU readiness.
use crate::gpu::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

pub const ALARM: u32 = 0x9420;
pub const COUNTDOWN: u32 = 0x9428;
pub const ALARM_ATTEMPTS: u8 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    AccessStateRejected8d,
    RetryLimitAf,
}
/// Output AND executed status of original059578 (059579 supplies flags0).
/// Original writes u64::MAX on its executed GPU-state errors. Providers must
/// supply that actual output, rather than converting an executed error to an
/// unavailable primitive or silently replacing the timestamp.
pub struct TimeRead {
    pub value: u64,
    pub status: ExecutedStatus,
}
pub trait Io {
    /// Live timer fields, read at the original decision points. No defaults.
    fn disabled_24c(&mut self) -> Result<u8, NvStatus>;
    fn countdown_248(&mut self) -> Result<u8, NvStatus>;
    /// Actual GPU software field, NOT an MMIO offset or RM-lock predicate.
    fn gpu_access_state_908(&mut self) -> Result<u32, NvStatus>;
    /// Actual053912 timer register write, preserving its forwarded flags.
    fn write_timer(&mut self, offset: u32, value: u32, flags: u64) -> Result<(), NvStatus>;
    fn read_time_flags0(&mut self) -> Result<TimeRead, NvStatus>;
    /// Actual selected timer+1e8 invocation with original flags0. Low byte is
    /// significant in the original caller; no implicit successful fallback.
    fn alarm_pending_flags0(&mut self) -> Result<u8, NvStatus>;
    fn diagnostic(&mut self, diagnostic: Diagnostic) -> Result<(), NvStatus>;
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub write_attempts: u8,
    pub writes_completed: u8,
    pub time_attempts: u8,
    pub time_reads_completed: u8,
    pub pending_attempts: u8,
    pub pending_reads_completed: u8,
    pub executed_time_errors: u8,
    pub last_time_status: Option<NvStatus>,
    pub current_deadline: u64,
    pub last_write: Option<(u32, u32, u64)>,
}
/// Replacement-side retained progress/quarantine, not an original timer-ready
/// field. Keep this with the same actual owner across calls. An unavailable
/// operation preserves all completed effects and forbids a successful retry;
/// actual owner recovery must create a new scheduling state explicitly.
pub struct State {
    progress: Progress,
    unavailable: Option<NvStatus>,
}
impl State {
    pub fn from_owner() -> Self {
        Self {
            progress: Progress::default(),
            unavailable: None,
        }
    }
    pub fn progress(&self) -> Progress {
        self.progress
    }
    pub fn unavailable(&self) -> Option<NvStatus> {
        self.unavailable
    }
    fn begin(&mut self, deadline: u64) -> Result<(), NvStatus> {
        if let Some(error) = self.unavailable {
            return Err(error);
        }
        self.progress = Progress {
            current_deadline: deadline,
            ..Progress::default()
        };
        Ok(())
    }
    fn retain<T>(&mut self, result: Result<T, NvStatus>) -> Result<T, NvStatus> {
        if let Err(error) = result {
            self.unavailable = Some(error);
        }
        result
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlarmStop {
    Future,
    Pending,
    RetryLimit,
    AccessRejected,
}
pub struct AlarmReceipt {
    pub executed: ExecutedStatus,
    pub stop: AlarmStop,
    pub attempts: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    Disabled,
    Alarm,
    Countdown,
}
pub struct ScheduleReceipt {
    pub branch: Branch,
    /// Original016384 returns void and ignores the actual chosen child status.
    /// This records that executed result without giving it outer-error meaning.
    pub ignored_dispatch_status: Option<NvStatus>,
    pub ignored_time_status: Option<NvStatus>,
}
fn write<I: Io>(
    io: &mut I,
    state: &mut State,
    offset: u32,
    value: u32,
    flags: u64,
) -> Result<(), NvStatus> {
    state.progress.write_attempts += 1;
    state.progress.last_write = Some((offset, value, flags));
    state.retain(io.write_timer(offset, value, flags))?;
    state.progress.writes_completed += 1;
    Ok(())
}
fn time<I: Io>(io: &mut I, state: &mut State) -> Result<TimeRead, NvStatus> {
    state.progress.time_attempts += 1;
    let sample = state.retain(io.read_time_flags0())?;
    state.progress.time_reads_completed += 1;
    let status = sample.status.status();
    state.progress.last_time_status = Some(status);
    if status != NvStatus::OK {
        state.progress.executed_time_errors += 1;
    }
    Ok(sample)
}
fn alarm<I: Io>(
    io: &mut I,
    state: &mut State,
    mut deadline: u64,
    flags: u64,
) -> Result<AlarmReceipt, NvStatus> {
    if state.retain(io.gpu_access_state_908())? & 0x00ff_ff00 != 0 {
        state.retain(io.diagnostic(Diagnostic::AccessStateRejected8d))?;
        return Ok(AlarmReceipt {
            executed: ExecutedStatus::completed(NvStatus(0x11)),
            stop: AlarmStop::AccessRejected,
            attempts: 0,
        });
    }
    let mut lateness = 250u64;
    for attempts in 1..=ALARM_ATTEMPTS {
        write(io, state, ALARM, deadline as u32, flags)?;
        let now = time(io, state)?.value;
        if now < deadline {
            return Ok(AlarmReceipt {
                executed: ExecutedStatus::completed(NvStatus::OK),
                stop: AlarmStop::Future,
                attempts,
            });
        }
        state.progress.pending_attempts += 1;
        let pending = state.retain(io.alarm_pending_flags0())?;
        state.progress.pending_reads_completed += 1;
        if pending != 0 {
            return Ok(AlarmReceipt {
                executed: ExecutedStatus::completed(NvStatus::OK),
                stop: AlarmStop::Pending,
                attempts,
            });
        }
        deadline = now.wrapping_add(lateness);
        state.progress.current_deadline = deadline;
        lateness *= 2;
    }
    state.retain(io.diagnostic(Diagnostic::RetryLimitAf))?;
    Ok(AlarmReceipt {
        executed: ExecutedStatus::completed(NvStatus::OK),
        stop: AlarmStop::RetryLimit,
        attempts: ALARM_ATTEMPTS,
    })
}
/// Actual059642: up to24 complete write/time/pending attempts. The original
/// retry-limit diagnostic still returns executed NV_OK, never a timeout status.
pub fn program_alarm<I: Io>(
    io: &mut I,
    state: &mut State,
    deadline: u64,
    write_flags: u64,
) -> Result<AlarmReceipt, NvStatus> {
    state.begin(deadline)?;
    alarm(io, state, deadline, write_flags)
}
/// Actual059655 ignores the GPU908 access-state predicate and writes COUNTDOWN
/// once. The caller still needs real access ownership independently.
pub fn program_countdown<I: Io>(
    io: &mut I,
    state: &mut State,
    delta: u32,
    write_flags: u64,
) -> Result<ExecutedStatus, NvStatus> {
    state.begin(u64::from(delta))?;
    write(io, state, COUNTDOWN, delta, write_flags)?;
    Ok(ExecutedStatus::completed(NvStatus::OK))
}
/// Actual016384. Re-read live24c/248 on each call, use original unsigned64
/// time comparison and wrapping32-bit countdown subtraction. Executed time and
/// selected child errors are ignored; unavailable primitives remain outerErr.
pub fn schedule<I: Io>(
    io: &mut I,
    state: &mut State,
    deadline: u64,
) -> Result<ScheduleReceipt, NvStatus> {
    state.begin(deadline)?;
    if state.retain(io.disabled_24c())? != 0 {
        return Ok(ScheduleReceipt {
            branch: Branch::Disabled,
            ignored_dispatch_status: None,
            ignored_time_status: None,
        });
    }
    if state.retain(io.countdown_248())? == 0 {
        let result = alarm(io, state, deadline, 0)?;
        return Ok(ScheduleReceipt {
            branch: Branch::Alarm,
            ignored_dispatch_status: Some(result.executed.status()),
            ignored_time_status: state.progress.last_time_status,
        });
    }
    let sample = time(io, state)?;
    let delta = if sample.value < deadline {
        (deadline as u32).wrapping_sub(sample.value as u32)
    } else {
        0
    };
    write(io, state, COUNTDOWN, delta, 0)?;
    Ok(ScheduleReceipt {
        branch: Branch::Countdown,
        ignored_dispatch_status: Some(NvStatus::OK),
        ignored_time_status: Some(sample.status.status()),
    })
}

#[cfg(test)]
#[path = "alarm_tests.rs"]
mod tests;
