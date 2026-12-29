//! The original legacy PMU readiness wait over the active boot epoch.
use super::{bringup::ExecutedStatus, pmu_sequence, timeout};
use nv_win_abi::NvStatus;

const TIMEOUT_LINE: u32 = 0x74b;
const INVALID_PATH: NvStatus = NvStatus(0x3f);
pub const DMEM_WAIT_LINE: u32 = 0xc3;
pub const QUEUE_WAIT_LINE: u32 = 0x203;
pub const REPLY_WAIT_LINE: u32 = 0x3d7;
/// Original _nv052478rm interrupt source mask members, before the dispatcher
/// intersects them with the actual pending GPU interrupt state.
pub const WAIT_SOURCES: [u8; 4] = [0xe, 2, 1, 7];

#[derive(Clone, Copy)]
pub enum Mode {
    Deadline,
    Emulation,
}

/// The command wrapper passes one timeout token through all three predicates.
pub fn command<S: Services + ?Sized, T>(
    services: &mut S,
    io: &mut (impl timeout::Io + ?Sized),
    data: &timeout::Data,
    deadline: &mut timeout::Token,
    source_line: u32,
    mut poll: impl FnMut(&mut S) -> Result<Option<T>, pmu_sequence::Error>,
) -> Result<T, pmu_sequence::Error> {
    use pmu_sequence::Error::Rejected;

    if let Some(result) = poll(services)? {
        return Ok(result);
    }
    let start = io.monotonic_ns().map_err(Rejected)?;
    loop {
        services
            .service_interrupts(&WAIT_SOURCES)
            .map_err(Rejected)?;
        if let Some(result) = poll(services)? {
            return Ok(result);
        }
        let status = deadline.check(io, data, source_line).map_err(Rejected)?;
        if status == timeout::EXPIRED {
            services
                .service_interrupts(&WAIT_SOURCES)
                .map_err(Rejected)?;
            if let Some(result) = poll(services)? {
                return Ok(result);
            }
            let elapsed = if start == 0 {
                None
            } else {
                Some(io.monotonic_ns().map_err(Rejected)?.wrapping_sub(start))
            };
            services.report_poll_expiry(elapsed);
            return Err(pmu_sequence::Error::DeadlineExpired);
        }
        if status != NvStatus::OK {
            return Err(Rejected(status));
        }
    }
}

#[derive(Clone, Copy)]
pub struct Lifecycle {
    pub falcon_initialized: bool,
    pub command_provider_faulted: bool,
}

pub trait Services {
    /// Resolve the actual Falcon and command provider on every check.
    fn lifecycle(&mut self) -> Result<Option<Lifecycle>, NvStatus>;
    /// The admitted GPU has the original 0x4de2 or 0x90e condition.
    fn emulation_wait_allowed(&mut self) -> Result<bool, NvStatus>;
    /// Service the actual scoped sources, with the startup locks/IRQL.
    fn service_interrupts(&mut self, sources: &[u8; 4]) -> Result<(), NvStatus>;
    fn report_poll_expiry(&mut self, elapsed_ns: Option<u64>);
    fn report_wait_expiry(&mut self, elapsed_ns: u64);
}

fn ready(services: &mut (impl Services + ?Sized)) -> Result<bool, NvStatus> {
    Ok(services
        .lifecycle()?
        .is_some_and(|state| state.falcon_initialized && !state.command_provider_faulted))
}

/// _nv051854rm/_nv052635rm. The owner supplies the persisted timeout defaults
/// for the same GPU and the interrupt dispatcher that can progress its PMU.
pub fn wait(
    services: &mut (impl Services + ?Sized),
    io: &mut (impl timeout::Io + ?Sized),
    data: &timeout::Data,
    mode: Mode,
) -> Result<ExecutedStatus, NvStatus> {
    let finite = matches!(mode, Mode::Deadline);
    let start = if finite { io.monotonic_ns()? } else { 0 };
    if ready(services)? {
        return Ok(ExecutedStatus::completed(NvStatus::OK));
    }
    let mut deadline = if finite {
        Some(timeout::Token::start(io, data, 0, 0)?)
    } else {
        if !services.emulation_wait_allowed()? {
            return Ok(ExecutedStatus::completed(INVALID_PATH));
        }
        None
    };
    let poll_start = io.monotonic_ns()?;

    loop {
        services.service_interrupts(&WAIT_SOURCES)?;
        if ready(services)? {
            return Ok(ExecutedStatus::completed(NvStatus::OK));
        }
        if let Some(deadline) = &mut deadline {
            let status = deadline.check(io, data, TIMEOUT_LINE)?;
            if status == timeout::EXPIRED {
                // The original always services the sources once more before
                // reporting expiry, accepting an INIT seen on that last pass.
                services.service_interrupts(&WAIT_SOURCES)?;
                if ready(services)? {
                    return Ok(ExecutedStatus::completed(NvStatus::OK));
                }
                let poll_elapsed = if poll_start == 0 {
                    None
                } else {
                    Some(io.monotonic_ns()?.wrapping_sub(poll_start))
                };
                services.report_poll_expiry(poll_elapsed);
                services.report_wait_expiry(io.monotonic_ns()?.wrapping_sub(start));
            }
            if status != NvStatus::OK {
                return Ok(ExecutedStatus::completed(status));
            }
        }
    }
}

#[cfg(test)]
#[path = "pmu_wait_tests.rs"]
mod tests;
