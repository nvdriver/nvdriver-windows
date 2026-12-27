use super::timeout;
use nv_win_abi::NvStatus;
/// Explicit oracle policy104 has no supported local clock and returnsNV40;
/// original000306 ignores that status. Reset instead returns real earlyNV65.
/// Production callers must supply their actual GPU1e08 policy/services.
pub struct NoClockPolicy {
    pub reset: bool,
}
impl timeout::Io for NoClockPolicy {
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus> {
        panic!("104 does not read time")
    }
    fn tick_resolution_ns(&mut self) -> Result<u64, NvStatus> {
        panic!("104 does not read resolution")
    }
    fn gpu_state(&mut self, _: timeout::GpuId) -> Result<timeout::GpuState, NvStatus> {
        Ok(timeout::GpuState {
            attached_915: false,
            reset_917: self.reset,
            reset_918: 0,
            reset_926: false,
            emulation_90e: false,
            timer_present: false,
        })
    }
    fn timer_candidates(
        &mut self,
        _: timeout::GpuId,
    ) -> Result<timeout::TimerCandidates, NvStatus> {
        panic!("104 does not select timer")
    }
    fn gpu_time_ns(&mut self, _: timeout::GpuId) -> Result<u64, NvStatus> {
        panic!("104 does not read GPUtimer")
    }
    fn gpu_delay_ns(&mut self, _: timeout::GpuId, _: u64) -> Result<(), NvStatus> {
        panic!("104 does not delay GPU")
    }
    fn os_delay_us(&mut self, _: u32) -> Result<(), NvStatus> {
        panic!("104 does not delay OS")
    }
    fn yield_cpu(&mut self, _: Option<timeout::GpuId>, _: bool) -> Result<(), NvStatus> {
        panic!("104 bypasses yield")
    }
    fn thread_timeout(&mut self, _: Option<timeout::GpuId>) -> Result<NvStatus, NvStatus> {
        panic!("104 bypasses thread check")
    }
    fn journal_timeout(&mut self, _: Option<timeout::GpuId>, _: u32) -> Result<(), NvStatus> {
        panic!("reset early exit does not journal")
    }
    fn log_gpu_deadline(&mut self, _: u64, _: u64) -> Result<(), NvStatus> {
        panic!("104 has no deadline")
    }
}
pub fn session(reset: bool) -> timeout::Session {
    timeout::Session::new(
        timeout::Data {
            default_us: 1000,
            default_flags: 0x104,
            gpu: reset.then_some(timeout::GpuId(1)),
        },
        core::num::NonZeroU32::new(16).unwrap(),
    )
}
