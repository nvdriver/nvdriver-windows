//! Lifecycle of the admitted legacy PMU INIT callback (_nv051847rm).
use super::{bringup::ExecutedStatus, pmu_init::Init, pmu_wait::Lifecycle};
use nv_win_abi::NvStatus;

const INVALID_STATE: NvStatus = NvStatus(0x40);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Awaiting,
    Processing,
    Initialized,
    Complete,
    Failed(NvStatus),
}

#[derive(Clone, Copy)]
pub enum PowerReady {
    Host,
    Gsp,
}

pub trait Services {
    fn refresh_metadata(&mut self) -> Result<(), NvStatus>;
    fn uses_firmware_timer_config(&mut self) -> Result<bool, NvStatus>;
    /// Supplies the retained timer owner on the same GPU.
    fn publish_timer_config(&mut self, config: [u8; 20]) -> Result<(), NvStatus>;
    fn report_invalid_timer_config(&mut self);
    /// Uses the decoded CPU state to install the real queue/allocator owner.
    fn install_queues(&mut self, init: &mut Init) -> Result<ExecutedStatus, NvStatus>;
    fn update_falcon_value(&mut self, value: u16) -> Result<(), NvStatus>;
    /// Must implement all of the original GSP handoff predicates and update
    /// the GSP-handled marker on the selected branch.
    fn delegate_client_notification(&mut self) -> Result<bool, NvStatus>;
    /// Original _nv051824rm notification of the actual registered clients.
    fn notify_clients(&mut self) -> Result<ExecutedStatus, NvStatus>;
    fn publish_power_ready(&mut self, route: PowerReady) -> Result<(), NvStatus>;
}

pub struct Boot {
    phase: Phase,
    falcon_initialized: bool,
    init: Option<Init>,
}

impl Default for Boot {
    fn default() -> Self {
        Self {
            phase: Phase::Awaiting,
            falcon_initialized: false,
            init: None,
        }
    }
}

impl Boot {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn lifecycle(&self, command_provider_faulted: bool) -> Lifecycle {
        Lifecycle {
            falcon_initialized: self.falcon_initialized,
            command_provider_faulted,
        }
    }

    pub fn runtime_state(&mut self) -> Result<Option<&mut Init>, NvStatus> {
        match self.phase {
            Phase::Awaiting => Ok(None),
            Phase::Complete => Ok(self.init.as_mut()),
            Phase::Failed(status) => Err(status),
            _ => Err(INVALID_STATE),
        }
    }

    /// Preserve ownership after the IRQ has advanced the firmware tail.
    /// A later failure must not turn the same frame into a fresh INIT.
    pub fn accept(
        &mut self,
        init: Init,
        power: PowerReady,
        ops: &mut (impl Services + ?Sized),
    ) -> Result<ExecutedStatus, NvStatus> {
        if self.phase != Phase::Awaiting {
            return Err(INVALID_STATE);
        }
        self.init = Some(init);
        self.phase = Phase::Processing;
        let result = self.complete(power, ops);
        self.phase = match result {
            Ok(status) if status.status() == NvStatus::OK => Phase::Complete,
            Ok(status) => Phase::Failed(status.status()),
            Err(status) => Phase::Failed(status),
        };
        result
    }

    fn complete(
        &mut self,
        power: PowerReady,
        ops: &mut (impl Services + ?Sized),
    ) -> Result<ExecutedStatus, NvStatus> {
        let init = self.init.as_mut().ok_or(INVALID_STATE)?;
        ops.refresh_metadata()?;
        let mut timer = if ops.uses_firmware_timer_config()? {
            init.timer_config.ok_or(NvStatus::INVALID_ARGUMENT)?
        } else {
            [0; 20]
        };
        let invalid_timer = timer[0] != 0 && timer[0xa] & 0xfd != 0;
        if invalid_timer {
            timer[0] = 0;
            timer[0xa] = 0;
        }
        ops.publish_timer_config(timer)?;
        if invalid_timer {
            ops.report_invalid_timer_config();
        }
        let status = ops.install_queues(init)?;
        if status.status() != NvStatus::OK {
            return Ok(status);
        }
        ops.update_falcon_value(init.falcon_value)?;
        self.phase = Phase::Initialized;
        self.falcon_initialized = true;
        if !matches!(power, PowerReady::Gsp) || !ops.delegate_client_notification()? {
            let status = ops.notify_clients()?;
            if status.status() != NvStatus::OK {
                return Ok(status);
            }
        }
        ops.publish_power_ready(power)?;
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
}

#[cfg(test)]
#[path = "pmu_post_init_tests.rs"]
mod tests;
