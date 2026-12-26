//! Deferred message admission and the single queued PMU worker credential.
use super::{bringup::ExecutedStatus, registers::RegisterIo};
use nv_win_abi::NvStatus;

pub const WORK_FLAGS: u32 = 0x5101;

#[derive(Clone, Copy)]
pub struct Policy {
    pub defer_enabled: bool,
    pub may_sleep: bool,
    pub gpu_power_state: u32,
    pub defer_suppressed: bool,
}

impl Policy {
    pub fn selects_worker(self) -> bool {
        self.defer_enabled && !self.may_sleep && self.gpu_power_state == 0 && !self.defer_suppressed
    }
}

pub struct Cursors {
    pub head_register: u32,
    pub tail_register: u32,
}

pub trait Services {
    fn dispatch(&mut self, reason: u32) -> Result<ExecutedStatus, NvStatus>;
    /// Enqueue an owned worker. It acquires the same owner serialization
    /// before touching the deferred state and cannot run inline here.
    fn enqueue(&mut self, reason: u32, flags: u32) -> Result<ExecutedStatus, NvStatus>;
    fn invalid_cursor(&mut self, register: u32, value: u32);
}

#[derive(Default)]
pub struct Deferred {
    awaiting: Option<u32>,
    failed: Option<NvStatus>,
}

impl Deferred {
    /// Original _nv052479rm. Cursors are resolved from the live fixed-slot
    /// descriptor; the legacy DMEM path does not construct such a descriptor.
    pub fn deliver(
        &mut self,
        policy: Policy,
        cursors: Option<&Cursors>,
        reason: u32,
        io: &mut impl RegisterIo,
        services: &mut (impl Services + ?Sized),
    ) -> Result<ExecutedStatus, NvStatus> {
        if let Some(status) = self.failed {
            return Err(status);
        }
        if !policy.selects_worker() {
            return services.dispatch(reason);
        }
        let cursors = cursors.ok_or(NvStatus::NOT_SUPPORTED)?;
        let head = read_cursor(io, services, cursors.head_register)?;
        let tail = read_cursor(io, services, cursors.tail_register)?;
        if head == tail || self.awaiting.is_some() {
            return Ok(ExecutedStatus::completed(NvStatus::OK));
        }
        self.awaiting = Some(reason);
        let result = services.enqueue(reason, WORK_FLAGS);
        // The original sets the queued flag before enqueue and keeps it on
        // failure. Preserve ownership and require explicit recovery.
        match result {
            Ok(status) if status.status() != NvStatus::OK => self.failed = Some(status.status()),
            Err(status) => self.failed = Some(status),
            _ => {}
        }
        result
    }

    /// _nv015279rm clears the flag before dispatching with the saved reason.
    /// The worker enters with the original GPU/command owner already pinned.
    pub fn dispatch_worker(
        &mut self,
        services: &mut (impl Services + ?Sized),
    ) -> Result<ExecutedStatus, NvStatus> {
        let reason = self.awaiting.take().ok_or(NvStatus(0x40))?;
        // An uncertain enqueue may still have produced a real callback.
        // The actual worker, arriving under the owner lock, settles it.
        self.failed = None;
        match services.dispatch(reason) {
            Ok(status) => Ok(status),
            Err(status) => {
                self.failed = Some(status);
                Err(status)
            }
        }
    }
}

fn read_cursor(
    io: &mut impl RegisterIo,
    services: &mut (impl Services + ?Sized),
    register: u32,
) -> Result<u32, NvStatus> {
    let value = io.read32(register)?;
    if value < 16 {
        return Ok(value);
    }
    services.invalid_cursor(register, value);
    Ok(u32::MAX)
}

#[cfg(test)]
#[path = "pmu_deferred_tests.rs"]
mod tests;
