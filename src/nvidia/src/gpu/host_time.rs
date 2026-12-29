//! Exact580 Linux os_delay_us/os_schedule policy and RM nanosecond wrapper.
//! OS primitives must really execute. Outer errors are unavailable services;
//! an executed context rejection is an NV status inside Ok.
use nv_win_abi::NvStatus;
pub const HARD_IRQ: u32 = 1;
pub const INTERRUPT: u32 = 2;
pub const IRQS_DISABLED: u32 = 4;
pub const ATOMIC: u32 = 8;
pub const ILLEGAL_ACTION: NvStatus = NvStatus(0x16);
pub const GENERIC: NvStatus = NvStatus(0xffff);
pub trait Io {
    fn context(&mut self) -> Result<u32, NvStatus>;
    fn busy_ms(&mut self, ms: u32) -> Result<(), NvStatus>;
    fn busy_us(&mut self, us: u32) -> Result<(), NvStatus>;
    /// Actual set_current_state(TASK_INTERRUPTIBLE), schedule_timeout(1).
    /// Original success does not promise a full tick elapsed after a signal.
    fn schedule_tick(&mut self) -> Result<(), NvStatus>;
    fn illegal_yield_diagnostic(&mut self) -> Result<(), NvStatus>;
}
pub fn delay_us<I: Io>(io: &mut I, microseconds: u32) -> Result<NvStatus, NvStatus> {
    if io.context()? & HARD_IRQ != 0 && microseconds > 20_000 {
        return Ok(GENERIC);
    }
    let ms = microseconds / 1000;
    if ms != 0 {
        io.busy_ms(ms)?;
    }
    let us = microseconds % 1000;
    if us != 0 {
        io.busy_us(us)?;
    }
    Ok(NvStatus::OK)
}
/// Original _nv049597 accepts u32 nanoseconds, floors to microseconds and
/// enforces a minimum of one microsecond even for zero. Do not pass us as ns.
pub fn delay_ns_wrapper<I: Io>(io: &mut I, nanoseconds: u32) -> Result<NvStatus, NvStatus> {
    delay_us(io, (nanoseconds / 1000).max(1))
}
pub fn schedule<I: Io>(io: &mut I) -> Result<NvStatus, NvStatus> {
    if io.context()? & (INTERRUPT | IRQS_DISABLED | ATOMIC) != 0 {
        io.illegal_yield_diagnostic()?;
        return Ok(ILLEGAL_ACTION);
    }
    io.schedule_tick()?;
    Ok(NvStatus::OK)
}
#[cfg(test)]
#[path = "host_time_tests.rs"]
mod tests;
