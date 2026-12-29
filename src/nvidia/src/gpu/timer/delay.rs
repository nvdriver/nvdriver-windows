//! Original _nv059553 PTIMER delay policy, with required owning GPU/time services.
use super::{Error as TimerError, LowSample, Sample};
use core::num::NonZeroU32;
use nv_win_abi::NvStatus;

#[derive(Clone, Copy)]
pub struct GpuState {
    pub attached_915: bool,
    pub reset_917: bool,
    pub reset_918: u16,
    pub reset_926: bool,
    pub trace_4de0: bool,
    pub simulation_4de2: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    Enter(u32),
    TooLong,
    Exit,
}
pub trait Io {
    /// Resolve the original timer's GPU through its actual owner. None means
    /// lookup executed and found no GPU; an unavailable lookup is outer Err.
    fn gpu_state(&mut self) -> Result<Option<GpuState>, NvStatus>;
    /// Live attached sanity: GPU915 nonzero AND LOW BYTE of GPU918 zero.
    /// The same resolved GPU storage is retained through the full delay call.
    fn attached_now(&mut self) -> Result<bool, NvStatus>;
    fn trace_enabled_now(&mut self) -> Result<bool, NvStatus>;
    fn time_lo_ns(&mut self) -> Result<LowSample, TimerError>;
    fn time_ns(&mut self) -> Result<Sample, TimerError>;
    fn diagnostic(&mut self, event: Diagnostic);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable(NvStatus),
    Timer(TimerError),
    /// Independent caller limit, never original NV_OK or elapsed timeout.
    SafetyLimit,
}

/// Services supplied by the retained GPU/timer owner. Register reads, recovery,
/// these live state queries and diagnostics must refer to the same owned GPU.
pub trait OwnerIo: super::Io {
    fn delay_gpu_state(&mut self) -> Result<Option<GpuState>, NvStatus>;
    fn delay_attached_now(&mut self) -> Result<bool, NvStatus>;
    fn delay_trace_enabled_now(&mut self) -> Result<bool, NvStatus>;
    fn delay_diagnostic(&mut self, event: Diagnostic);
}

/// Concrete composition with the verified low/full timer sampling algorithms.
/// Borrows preserve the owner's exclusive timer state for the whole delay.
pub struct Service<'a, B: OwnerIo> {
    backend: &'a mut B,
    state: &'a mut super::State,
    register_read_limit: NonZeroU32,
}
impl<'a, B: OwnerIo> Service<'a, B> {
    pub fn new(
        backend: &'a mut B,
        state: &'a mut super::State,
        register_read_limit: NonZeroU32,
    ) -> Result<Self, NvStatus> {
        if state.runtime != super::RuntimeVariant::PfMonolithic {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(Self {
            backend,
            state,
            register_read_limit,
        })
    }
    pub fn delay_ns(
        &mut self,
        requested_ns: u32,
        poll_limit: NonZeroU32,
    ) -> Result<NvStatus, Error> {
        delay_ns(self, requested_ns, poll_limit)
    }
}
impl<B: OwnerIo> Io for Service<'_, B> {
    fn gpu_state(&mut self) -> Result<Option<GpuState>, NvStatus> {
        self.backend.delay_gpu_state()
    }
    fn attached_now(&mut self) -> Result<bool, NvStatus> {
        self.backend.delay_attached_now()
    }
    fn trace_enabled_now(&mut self) -> Result<bool, NvStatus> {
        self.backend.delay_trace_enabled_now()
    }
    fn time_lo_ns(&mut self) -> Result<LowSample, TimerError> {
        super::read_time_lo_ns(self.backend, self.state, self.register_read_limit)
    }
    fn time_ns(&mut self) -> Result<Sample, TimerError> {
        super::read_time_ns(self.backend, self.state, self.register_read_limit)
    }
    fn diagnostic(&mut self, event: Diagnostic) {
        self.backend.delay_diagnostic(event)
    }
}

/// Original accepts a u32 nanosecond request. Io retains the actual GPU and
/// timer, their access/lock ownership, and the required register-read bounds.
/// An NVstatus inside Ok is an executed original policy result. No host sleep,
/// guessed timer source, or assumed completed delay substitutes for GPU time.
pub fn delay_ns<I: Io>(
    io: &mut I,
    requested_ns: u32,
    poll_limit: NonZeroU32,
) -> Result<NvStatus, Error> {
    let Some(gpu) = io.gpu_state().map_err(Error::Unavailable)? else {
        return Ok(NvStatus(0xf));
    };
    if !gpu.attached_915 || gpu.reset_918 as u8 != 0 {
        return Ok(NvStatus(0xf));
    }
    if gpu.reset_917 || gpu.reset_918 != 0 || gpu.reset_926 {
        return Ok(NvStatus(0x10));
    }
    if gpu.trace_4de0 {
        io.diagnostic(Diagnostic::Enter(requested_ns));
    }
    let duration = if gpu.simulation_4de2 && requested_ns > 100_000 {
        100_000
    } else {
        requested_ns
    };
    // Original zero path returns before exit tracing.
    if duration == 0 {
        return Ok(NvStatus::OK);
    }
    if duration > 50_000_000 {
        io.diagnostic(Diagnostic::TooLong);
    }
    let microseconds = duration.wrapping_add(999) / 1000;
    let short = duration < 12_000;
    let start = if short {
        u64::from(io.time_lo_ns().map_err(Error::Timer)?.original_value())
    } else {
        io.time_ns().map_err(Error::Timer)?.original_value()
    };
    let deadline = start.wrapping_add(u64::from(duration));
    let mut count = 0u32;
    for _ in 0..poll_limit.get() {
        let pending = if short {
            io.time_lo_ns()
                .map_err(Error::Timer)?
                .original_value()
                .wrapping_sub(start as u32)
                < duration
        } else {
            io.time_ns().map_err(Error::Timer)?.original_value() < deadline
        };
        if !pending {
            if io.trace_enabled_now().map_err(Error::Unavailable)? {
                io.diagnostic(Diagnostic::Exit);
            }
            return Ok(NvStatus::OK);
        }
        // This is the original predicate, including its eventual cessation of
        // attached checks/counter increments. The independent cap still stops
        // a stuck timer. _nv049819 is selected return-only, no yield is invented.
        if count >> (if short { 4 } else { 3 }) <= microseconds {
            if !io.attached_now().map_err(Error::Unavailable)? {
                return Ok(NvStatus(0xf));
            }
            count = count.wrapping_add(1);
        }
    }
    Err(Error::SafetyLimit)
}

#[cfg(test)]
#[path = "delay_tests.rs"]
mod tests;
