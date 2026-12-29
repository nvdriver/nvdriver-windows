//! The selected GV100 PF physical context command (_nv028190rm/_nv028203rm).
use super::preempt;
use crate::gpu::{bringup::ExecutedStatus, registers::RegisterIo};
use nv_win_abi::NvStatus;

pub const INSTANCE: u32 = 0x2270;
pub const COMMAND: u32 = 0x2274;

/// Resolved address of the live memory descriptor for this FIFO, using the
/// route selected by the descriptor. The caller retains its backing ownership.
pub struct Descriptor {
    pub address: u64,
    pub address_space_70: u32,
    pub coherency_7c: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    Restricted,
    PointerWriteUncertain,
    CommandWriteUncertain,
    Submitted,
}

pub struct Command {
    runlist: u8,
    instance_word: u32,
    command_word: u32,
    phase: Phase,
}

impl Command {
    /// _nv040404rm selects a 12-bit page shift. Reject descriptors outside
    /// the aligned representable pointer field before any MMIO.
    /// Control is _nv028190rm's seventh argument. The selected register
    /// writer ignores the earlier resume argument.
    pub fn new(
        descriptor: &Descriptor,
        runlist: u8,
        runlist_count: u32,
        control: u32,
    ) -> Result<Self, NvStatus> {
        if runlist >= 16
            || u32::from(runlist) >= runlist_count
            || descriptor.address & 0xfff != 0
            || descriptor.address >= 1 << 40
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let aperture = match descriptor.address_space_70 {
            1 if descriptor.coherency_7c == 0 => 2,
            1 => 3,
            2 => 0,
            6..=8 => 1,
            _ => return Err(NvStatus::NOT_SUPPORTED),
        };
        Ok(Self {
            runlist,
            instance_word: (descriptor.address >> 12) as u32 | (aperture << 28),
            command_word: (control & 0xffff) | (u32::from(runlist) << 20),
            phase: Phase::New,
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Caller drains WC writes before taking the context register-pair lock.
    /// The restriction lookup executes under that lock. Keep the entire
    /// backing alive after any possible register write, even on failure.
    pub fn submit_locked(
        &mut self,
        io: &mut impl RegisterIo,
        policy: &preempt::Policy,
        mut restricted: impl FnMut(u8) -> Result<bool, NvStatus>,
    ) -> Result<ExecutedStatus, NvStatus> {
        if self.phase != Phase::New {
            return Err(NvStatus(0x40));
        }
        if policy.restriction_applies() && restricted(self.runlist)? {
            self.phase = Phase::Restricted;
            return Ok(ExecutedStatus::completed(NvStatus(0x40)));
        }

        self.phase = Phase::PointerWriteUncertain;
        io.write32(INSTANCE, self.instance_word)?;
        self.phase = Phase::CommandWriteUncertain;
        io.write32(COMMAND, self.command_word)?;
        self.phase = Phase::Submitted;
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
}

/// Live entry inputs to _nv028192rm. A supplied descriptor retains its
/// GPU backing and its resolved address-space mapping across submission.
pub struct DispatchInput<'a> {
    pub descriptor: Option<&'a Descriptor>,
    pub runlist: u8,
    pub control: u32,
    pub thread_flags_48: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchDiagnostic {
    Restricted(u8),
    MissingDescriptorOrRunlist(u8),
}

pub trait DispatchPolicy {
    fn restriction_policy(&mut self) -> preempt::Policy;
    fn restricted(&mut self, runlist: u8) -> Result<bool, NvStatus>;
    fn runlist_count(&mut self) -> Result<u32, NvStatus>;
    fn diagnostic(&mut self, event: DispatchDiagnostic);
}

pub trait DispatchServices: DispatchPolicy {
    /// Actual _nv027655rm ownership result. True pins the selected LPWR
    /// reference until release. An unavailable provider returns outer Err.
    fn acquire_lpwr(&mut self) -> Result<bool, NvStatus>;
    /// Retryable release of the same reference. Failure retains that token.
    fn release_lpwr(&mut self) -> Result<(), NvStatus>;
}

/// One invocation of the selected outer command. A completed child status
/// is retained even when the original wrapper returns success.
#[derive(Default)]
pub struct Dispatch {
    attempted: bool,
    command: Option<Command>,
    child_status: Option<ExecutedStatus>,
    power_reference: bool,
}

impl Dispatch {
    pub fn command_phase(&self) -> Option<Phase> {
        self.command.as_ref().map(Command::phase)
    }

    pub fn child_status(&self) -> Option<ExecutedStatus> {
        self.child_status
    }

    pub fn power_reference_held(&self) -> bool {
        self.power_reference
    }

    /// Releases an owned LPWR reference after submission and can retry
    /// that cleanup alone. Reuse the same real power service owner.
    pub fn release_power(
        &mut self,
        owner: &mut (impl DispatchServices + ?Sized),
    ) -> Result<(), NvStatus> {
        if self.power_reference {
            owner.release_lpwr()?;
            self.power_reference = false;
        }
        Ok(())
    }

    pub fn run<S: DispatchServices + ?Sized>(
        &mut self,
        input: DispatchInput<'_>,
        owner: &mut S,
        submit: impl FnOnce(&mut Command, &mut S) -> Result<ExecutedStatus, NvStatus>,
    ) -> Result<ExecutedStatus, NvStatus> {
        if self.attempted {
            return Err(NvStatus(0x40));
        }
        self.attempted = true;

        if owner.restriction_policy().restriction_applies() && owner.restricted(input.runlist)? {
            owner.diagnostic(DispatchDiagnostic::Restricted(input.runlist));
            return Ok(ExecutedStatus::completed(NvStatus(0x40)));
        }
        let count = owner.runlist_count()?;
        let Some(descriptor) = input
            .descriptor
            .filter(|_| u32::from(input.runlist) < count)
        else {
            owner.diagnostic(DispatchDiagnostic::MissingDescriptorOrRunlist(
                input.runlist,
            ));
            return Ok(ExecutedStatus::completed(NvStatus(0x65)));
        };
        let command = self.command.insert(Command::new(
            descriptor,
            input.runlist,
            count,
            input.control,
        )?);
        if input.thread_flags_48 & 8 == 0 {
            self.power_reference = owner.acquire_lpwr()?;
        }
        let child = submit(command, owner);
        self.child_status = child.as_ref().ok().copied();
        let released = self.release_power(owner);
        child?;
        released?;
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
