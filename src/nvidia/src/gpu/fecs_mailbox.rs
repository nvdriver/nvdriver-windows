//! Selected GR mailbox primitives from original033685/031747/055403.
//! Providers must own operational FECS, serialized GPU access, real timeout,
//! scheduling and failure-reporting services. Completion is not GR readiness.
use super::registers::RegisterIo;
use nv_win_abi::NvStatus;
pub const PENDING: NvStatus = NvStatus(0x10005);
pub const FAILED: NvStatus = NvStatus(0xffff);
pub const TIMEOUT: NvStatus = NvStatus(0x65);
const MAILBOX_BASE: u32 = 0x409800;
const MAILBOX_COUNT: u32 = 16; // selected032892, not a universal GPU limit
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    pub operation: u32,
    pub value: u32,
}
impl Condition {
    fn matches(self, value: u32) -> Option<bool> {
        Some(match self.operation {
            0 => value == self.value,
            1 => value != self.value,
            2 => value & self.value != 0,
            3 => value < self.value,
            4 => value <= self.value,
            5 => false,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Success,
    Failure,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evaluation {
    pub status: NvStatus,
    pub invalid: Option<(Side, u32)>,
}
/// Success is tested first: an invalid failure operator is not examined once
/// success matches. Preserve this original ordering for malformed conditions.
pub fn evaluate(value: u32, success: Condition, failure: Condition) -> Evaluation {
    let mut result = Evaluation {
        status: PENDING,
        invalid: None,
    };
    for (side, condition) in [(Side::Success, success), (Side::Failure, failure)] {
        match condition.matches(value) {
            Some(false) => (),
            Some(true) => {
                result.status = if side == Side::Success {
                    NvStatus::OK
                } else {
                    FAILED
                };
                return result;
            }
            None => {
                result.status = FAILED;
                result.invalid = Some((side, condition.operation));
                return result;
            }
        }
    }
    result
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Mailbox,
    Register(NvStatus),
    Unavailable(E),
}
pub struct Submission {
    pub method: u32,
    pub data: u32,
    /// Original zero means skip this clear, not clear mailbox0.
    pub clear_index: u32,
    pub clear_value: u32,
}
pub trait SubmitIo: RegisterIo {
    type Unavailable;
    /// Actual033685 power/cache preparation, including the method6/8 special
    /// case and live Lpwr/context providers. Missing is not absent hardware.
    fn prepare_submit(&mut self, raw_method: u32) -> Result<(), Self::Unavailable>;
}
pub fn submit<I: SubmitIo>(io: &mut I, command: Submission) -> Result<(), Error<I::Unavailable>> {
    if command.clear_index >= MAILBOX_COUNT {
        return Err(Error::Mailbox);
    }
    io.prepare_submit(command.method)
        .map_err(Error::Unavailable)?;
    if command.clear_index != 0 {
        io.write32(MAILBOX_BASE + command.clear_index * 4, command.clear_value)
            .map_err(Error::Register)?;
    }
    io.write32(0x409500, command.data)
        .map_err(Error::Register)?;
    io.write32(0x409504, command.method & 0xfff)
        .map_err(Error::Register)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub interval: u32,
    pub flags: u32,
}
pub struct Timing {
    pub field_1e18: u32,
    pub field_90e: bool,
    pub field_4de2: bool,
}
impl Timing {
    pub fn window(&self) -> Window {
        Window {
            interval: self
                .field_1e18
                .wrapping_mul(if self.field_90e || self.field_4de2 {
                    5_000_000
                } else {
                    500_000
                }),
            flags: if self.field_4de2 { 4 } else { 0 },
        }
    }
}
pub struct Request {
    pub index: u32,
    pub success: Condition,
    pub failure: Condition,
    pub extra_work: bool,
    pub timing: Timing,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Timeout,
    Rejected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub status: NvStatus,
    pub value: u32,
}
pub trait WaitIo: RegisterIo {
    type Unavailable;
    /// Original059492 executed status is ignored, but unavailable execution is
    /// an outer failure. This requires the real owned thread-timeout entry.
    fn reset_timeout(&mut self) -> Result<NvStatus, Self::Unavailable>;
    fn start_timer(&mut self, window: Window) -> Result<(), Self::Unavailable>;
    fn check_timeout(&mut self) -> Result<NvStatus, Self::Unavailable>;
    fn invalid_condition(&mut self, side: Side, operation: u32) -> Result<(), Self::Unavailable>;
    fn extra_work_033180(&mut self) -> Result<(), Self::Unavailable>;
    fn yield_049819(&mut self) -> Result<(), Self::Unavailable>;
    /// Actual027616 flags3000000/4000000, GR530 and047869 reporting in order.
    fn report_failure(
        &mut self,
        kind: FailureKind,
        tag: u32,
        index: u32,
        value: u32,
    ) -> Result<(), Self::Unavailable>;
}
pub fn wait<I: WaitIo>(io: &mut I, request: Request) -> Result<Completion, Error<I::Unavailable>> {
    if request.index >= MAILBOX_COUNT {
        return Err(Error::Mailbox);
    }
    let _executed_reset_status = io.reset_timeout().map_err(Error::Unavailable)?;
    io.start_timer(request.timing.window())
        .map_err(Error::Unavailable)?;
    let mut timeout = NvStatus::OK;
    loop {
        let value = io
            .read32(MAILBOX_BASE + request.index * 4)
            .map_err(Error::Register)?;
        let evaluation = evaluate(value, request.success, request.failure);
        if let Some((side, operation)) = evaluation.invalid {
            io.invalid_condition(side, operation)
                .map_err(Error::Unavailable)?;
        }
        // An expired timer does not override a successful final mailbox read.
        let status = if evaluation.status != PENDING {
            evaluation.status
        } else if timeout == TIMEOUT {
            TIMEOUT
        } else {
            timeout = io.check_timeout().map_err(Error::Unavailable)?;
            if request.extra_work {
                io.extra_work_033180().map_err(Error::Unavailable)?;
            }
            io.yield_049819().map_err(Error::Unavailable)?;
            continue;
        };
        if status != NvStatus::OK {
            let kind = if status == TIMEOUT {
                FailureKind::Timeout
            } else {
                FailureKind::Rejected
            };
            // Original uses argument8 as both the failure threshold and tag.
            io.report_failure(kind, request.failure.value, request.index, value)
                .map_err(Error::Unavailable)?;
        }
        return Ok(Completion { status, value });
    }
}
