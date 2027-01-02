//! 621.01, 140956fa0. GB202 role 1 with the FSP dependency enabled,
//! alternate launch disabled and no intervening reset. The transport,
//! error collector and next initialization phase belong to the caller.
use super::{
    FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN, NV_PGSP_FALCON_HWCFG2, NV_PGSP_FALCON_MAILBOX0,
    NV_PGSP_FALCON_MAILBOX1, NV_PGSP_FALCON_OS, NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_ACTIVE,
};
use crate::gpu::{fsp, MmioAccess};
use core::sync::atomic::{AtomicBool, Ordering};
use nv_win_abi::NvStatus;

pub const FMC_ERROR: u32 = 0x14dc;
const BOOT_FAILED: NvStatus = NvStatus(0x55);

/// 1400fbbd0, native path (G+AA2 clear). Both inputs are optional.
/// The unsigned cap and multiplication have DWORD width.
pub fn native_interval(ddi_delay: Option<u32>, delay: Option<u32>) -> u32 {
    let cap = ddi_delay.map_or(4, |d| d.wrapping_sub(1));
    delay.map_or(1_800_000, |d| d.min(cap).max(2).wrapping_mul(1_000_000))
}

/// At 14011a100. The raw interval remains available after the one-time
/// scaling. The role can override the mode independently of that scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerConfig {
    pub raw_us: u32,
    pub scaled_us: u32,
    pub mode: u32,
    pub scale: u32,
}

impl TimerConfig {
    pub fn new(raw_us: u32, slow_platform: bool, force_tick_clock: bool) -> Self {
        let scale = if slow_platform { 60 } else { 1 };
        let mode = if slow_platform && !force_tick_clock {
            16
        } else {
            8
        };
        Self {
            raw_us,
            scaled_us: raw_us.wrapping_mul(scale),
            scale,
            mode,
        }
    }
    pub fn tick_interval_ns(self, extended_boot: bool) -> Option<u64> {
        (self.mode == 8)
            .then_some(u64::from(self.scaled_us) * if extended_boot { 10_000 } else { 1000 })
    }
}

/// Services for the mode-8 timer. A device abort or expired supervisor
/// gets a final sample. An active supervisor can own the deadline.
pub trait Clock {
    fn increment_ns(&mut self) -> u64;
    fn now_ns(&mut self) -> u64;
    fn pause(&mut self) {
        for _ in 0..20 {
            core::hint::spin_loop();
        }
    }
    /// A52/A53/A54/A65 bypass service and timeout reporting.
    fn aborted(&mut self) -> bool {
        false
    }
    fn service(&mut self) {}
    fn check(&mut self) -> Check;
    fn record(&mut self, _outcome: PollOutcome) {}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// No armed supervisor. Only implicit deadlines fall back to local time.
    Unavailable(NvStatus),
    Supervised,
    Expired,
}

/// Distinguish local (bit 30) and supervisory (bit 31) expiration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Running,
    LocalTimeout,
    SupervisorTimeout,
    Failed(NvStatus),
}

/// A pending FSP submission carries its original deadline in D+248.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(u64);

impl Deadline {
    pub fn start(clock: &mut impl Clock, interval_ns: u64) -> Self {
        let delta = interval_ns.wrapping_add(clock.increment_ns());
        Self(clock.now_ns().wrapping_add(delta))
    }

    /// 140119de0 and 140944610. Observe immediately and once more
    /// on timeout. A pending request reuses the stored deadline.
    pub fn poll(
        self,
        clock: &mut impl Clock,
        sample: impl FnMut() -> bool,
    ) -> Result<(), NvStatus> {
        self.run(clock, false, sample)
    }

    /// 14011A402. An explicit interval keeps mode 8 without bit 1.
    /// Check local time first. A missing supervisor now ends the wait.
    pub fn poll_explicit(
        self,
        clock: &mut impl Clock,
        sample: impl FnMut() -> bool,
    ) -> Result<(), NvStatus> {
        self.run(clock, true, sample)
    }

    fn run(
        self,
        clock: &mut impl Clock,
        explicit: bool,
        mut sample: impl FnMut() -> bool,
    ) -> Result<(), NvStatus> {
        loop {
            if sample() {
                return Ok(());
            }
            clock.pause();
            if !clock.aborted() {
                clock.service();
                let outcome = if explicit && clock.now_ns() >= self.0 {
                    PollOutcome::LocalTimeout
                } else {
                    match clock.check() {
                        Check::Unavailable(status) if explicit => PollOutcome::Failed(status),
                        Check::Unavailable(_) if clock.now_ns() >= self.0 => {
                            PollOutcome::LocalTimeout
                        }
                        Check::Unavailable(_) | Check::Supervised => PollOutcome::Running,
                        Check::Expired => PollOutcome::SupervisorTimeout,
                    }
                };
                clock.record(outcome);
                match outcome {
                    PollOutcome::Running => continue,
                    PollOutcome::Failed(status) => return Err(status),
                    PollOutcome::LocalTimeout | PollOutcome::SupervisorTimeout => {}
                }
            }
            return if sample() {
                Ok(())
            } else {
                Err(NvStatus::TIMEOUT)
            };
        }
    }
}

pub fn wait(
    clock: &mut impl Clock,
    interval_ns: u64,
    sample: impl FnMut() -> bool,
) -> Result<(), NvStatus> {
    Deadline::start(clock, interval_ns).poll(clock, sample)
}

/// At 140956b90. A nonzero mailbox triggers translation. A changed pair
/// ends this wait even during lockdown. The caller samples mailbox0
/// again after checking scratch. Neither sample can replace the other.
pub fn handoff_observed(io: &impl MmioAccess, translate: impl FnOnce() -> u64) -> bool {
    let low = io.read32(NV_PGSP_FALCON_MAILBOX0);
    if low != 0 {
        let addr = translate();
        if low == addr as u32 && io.read32(NV_PGSP_FALCON_MAILBOX1) == (addr >> 32) as u32 {
            return false;
        }
    }
    let hw = io.read32(NV_PGSP_FALCON_HWCFG2);
    hw & FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN == 0 || low != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Scratch(u32),
    Mailbox(u32),
    TimedOut { low: u32, high: u32 },
}

/// Callback boundaries at 14095719f, 1409572bb/40a, and 1409574f9.
/// The caller owns the actual packet and the active session's DMA.
pub trait Services<I: MmioAccess> {
    fn submit(&mut self, io: &mut I) -> Result<(), NvStatus>;
    fn translate_arguments(&self) -> u64;
    fn observe(&mut self, event: Observation);
    fn collect_error(&mut self, io: &mut I);
}

/// Inputs for the FSP route. Each wait acquires its own deadline.
/// The diagnostic latch is shared across sessions (14140ca10).
pub struct Launch<'a> {
    pub os_word: u32,
    pub interval_ns: u64,
    pub collect_on_timeout: bool,
    pub reported: &'a AtomicBool,
}

impl Launch<'_> {
    /// 1406875c0 consumes a fresh scratch sample, including on timeout.
    fn scratch<I: MmioAccess>(io: &I, services: &mut impl Services<I>) {
        services.observe(Observation::Scratch(io.read32(FMC_ERROR)));
    }

    /// At 140957144..1409574f9. Return only after the engine reports ACTIVE.
    /// The caller must still do the queue handshake and bind the reply.
    pub fn execute<I: MmioAccess>(
        &self,
        io: &mut I,
        clock: &mut impl Clock,
        services: &mut impl Services<I>,
    ) -> Result<(), NvStatus> {
        io.write32(FMC_ERROR, 0);
        services.submit(io)?;
        // 140bb5340 and 140bb3250. Reporting is once per driver
        // lifetime, but scratch must still be read on every iteration.
        let mut release_err = None;
        let release = wait(clock, self.interval_ns, || {
            if io.read32(FMC_ERROR) != 0 && !self.reported.swap(true, Ordering::Relaxed) {
                Self::scratch(io, services);
            }
            match fsp::gsp_released(io) {
                Ok(done) => done,
                Err(status) => {
                    release_err = Some(status);
                    true
                }
            }
        });
        let release = match release_err {
            Some(status) => Err(status),
            None => release,
        };
        if let Err(status) = release {
            Self::scratch(io, services);
            if self.collect_on_timeout {
                services.collect_error(io);
            }
            return Err(status);
        }
        let observed = wait(clock, self.interval_ns, || {
            handoff_observed(io, || services.translate_arguments())
        });
        if let Err(status) = observed {
            Self::scratch(io, services);
            if self.collect_on_timeout {
                services.collect_error(io);
            }
            let low = io.read32(NV_PGSP_FALCON_MAILBOX0);
            let high = io.read32(NV_PGSP_FALCON_MAILBOX1);
            services.observe(Observation::TimedOut { low, high });
            return Err(status);
        }
        if io.read32(FMC_ERROR) != 0 {
            Self::scratch(io, services);
            return Err(BOOT_FAILED);
        }
        let low = io.read32(NV_PGSP_FALCON_MAILBOX0);
        if low != 0 {
            services.observe(Observation::Mailbox(low));
            return Err(BOOT_FAILED);
        }
        io.write32(NV_PGSP_FALCON_OS, self.os_word);
        let cpuctl = io.read32(NV_PGSP_RISCV_CPUCTL);
        if cpuctl == u32::MAX || (cpuctl & RISCV_CPUCTL_ACTIVE) == 0 {
            Self::scratch(io, services);
            return Err(BOOT_FAILED);
        }
        Ok(())
    }
}
