//! Deadline dispatch for an initialized R620 wait descriptor (621.01,
//! 140119C80). Clock selection, context ownership and report delivery
//! belong to the caller. No fixed spin count represents this deadline.

use nv_win_abi::NvStatus;

mod thread;
pub use thread::{Budget, Evaluation, ThreadTimer, TimerPolicy};

const SKIP_LOCAL: u32 = 2;
const SKIP_EXTERNAL: u32 = 4;
const QUIET: u32 = 0x40;
const SKIP_AUXILIARY: u32 = 0x100;
const LOCAL_EXPIRED: u32 = 0x4000_0000;
const EXTERNAL_EXPIRED: u32 = 0x8000_0000;

/// One context for the whole wait. The owner keeps the local clock or
/// countdown and external state alive across successive checks.
pub trait Providers {
    /// Check A52, A53, A54 and A65 again at checker entry. Absent device
    /// context skips this test. The outer loop has its own earlier gate.
    fn stopped(&self) -> bool;
    /// 1401323C0, independent of the local and external expiration checks.
    fn auxiliary(&mut self, quiet: bool);
    /// 140119A20, including any changes to the local countdown.
    fn local(&mut self) -> NvStatus;
    /// 140131260 with its second argument zero.
    fn external(&mut self) -> NvStatus;
    /// 1401594A0, after dispatch and before conditional reporting.
    fn finish(&mut self);
    /// 140131FE0, with the caller's original site identifier.
    fn report(&mut self, site: u32);
}

/// Flags from offset 8 of the wait descriptor. Timeout markers accumulate
/// until the owner initializes a new descriptor.
#[derive(Debug, PartialEq, Eq)]
pub struct Deadline {
    flags: u32,
}

impl Deadline {
    pub const fn new(flags: u32) -> Self {
        Self { flags }
    }

    pub const fn flags(&self) -> u32 {
        self.flags
    }

    #[must_use]
    pub fn check(&mut self, site: u32, providers: &mut impl Providers) -> NvStatus {
        if providers.stopped() {
            return NvStatus::TIMEOUT;
        }
        let quiet = self.flags & QUIET != 0;
        if self.flags & SKIP_AUXILIARY == 0 {
            providers.auxiliary(quiet);
        }
        let skip_local = self.flags & SKIP_LOCAL != 0;
        let mut status = NvStatus::OK;
        if !skip_local {
            status = self.check_local(providers);
        }
        if status != NvStatus::TIMEOUT && self.flags & SKIP_EXTERNAL == 0 {
            // The external result replaces even a nonzero local result.
            status = providers.external();
            if status == NvStatus::TIMEOUT {
                self.flags |= EXTERNAL_EXPIRED;
            } else if status != NvStatus::OK && skip_local {
                status = self.check_local(providers);
            }
        }
        providers.finish();
        if status == NvStatus::TIMEOUT && !quiet {
            providers.report(site);
        }
        status
    }

    fn check_local(&mut self, providers: &mut impl Providers) -> NvStatus {
        let status = providers.local();
        if status == NvStatus::TIMEOUT {
            self.flags |= LOCAL_EXPIRED;
        }
        status
    }
}

/// 1400FB770 and 14026BDC0, in nanoseconds. The time comes from ticks,
/// so its granularity can be much coarser than the returned unit.
pub trait TickClock {
    fn increment_ns(&mut self) -> u64;
    fn now_ns(&mut self) -> u64;
}

/// Inputs for 14011A3B0 when duration and flags are both supplied as
/// zero. The owner must confirm the associated device before sampling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TickDefaults {
    /// Timer context +4.
    pub duration_us: u32,
    /// Timer context +14h.
    pub flags: u32,
    /// Associated device bytes at F81h and 5470h.
    pub f81: bool,
    pub flag_5470: bool,
}

impl TickDefaults {
    /// Start once per outer operation. Retain both values across all
    /// selector calls. Non-tick modes require a different initializer.
    pub fn start(self, clock: &mut impl TickClock) -> Option<(Deadline, TickLimit)> {
        if self.flags & 8 == 0 {
            return None;
        }
        let mut flags = self.flags;
        if flags & SKIP_EXTERNAL == 0 {
            flags |= SKIP_LOCAL;
        }
        let limit = TickLimit::start(clock, self.duration_us, self.f81 && self.flag_5470);
        Some((Deadline::new(flags), limit))
    }
}

/// Local clock branch used by [Providers::local] when mode 08h is set.
#[derive(Debug, Eq, PartialEq)]
pub struct TickLimit {
    expires_ns: u64,
}

impl TickLimit {
    /// Common tick-mode arm for both default and explicit durations.
    /// The caller resolves inherited flags before starting the clock.
    pub fn start(clock: &mut impl TickClock, duration_us: u32, slow: bool) -> Self {
        let duration_ns = u64::from(duration_us) * if slow { 10_000 } else { 1000 };
        let increment_ns = clock.increment_ns();
        let expires_ns = clock
            .now_ns()
            .wrapping_add(increment_ns)
            .wrapping_add(duration_ns);
        Self { expires_ns }
    }

    pub const fn expires_ns(&self) -> u64 {
        self.expires_ns
    }

    /// 140119A52. Unsigned comparison even if initialization wrapped.
    #[must_use]
    pub const fn check(&self, now_ns: u64) -> NvStatus {
        if now_ns >= self.expires_ns {
            NvStatus::TIMEOUT
        } else {
            NvStatus::OK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mmu::progress::{Decision, Progress};

    struct Clock {
        now: u64,
        phase: u8,
    }

    impl TickClock for Clock {
        fn increment_ns(&mut self) -> u64 {
            assert_eq!(self.phase, 0);
            self.phase = 1;
            15_625_000
        }
        fn now_ns(&mut self) -> u64 {
            assert_eq!(self.phase, 1);
            self.phase = 2;
            self.now
        }
    }

    #[test]
    fn sampled_defaults_and_tick_boundaries() {
        let mut defaults = TickDefaults {
            duration_us: 1_800_000,
            flags: 8,
            f81: false,
            flag_5470: false,
        };
        for pair in 0..4 {
            defaults.f81 = pair & 1 != 0;
            defaults.flag_5470 = pair & 2 != 0;
            let mut clock = Clock { now: 23, phase: 0 };
            let (deadline, limit) = defaults.start(&mut clock).unwrap();
            assert_eq!(deadline.flags(), 0xa);
            let duration = if pair == 3 {
                18_000_000_000
            } else {
                1_800_000_000
            };
            let end = duration + 15_625_023;
            assert_eq!(limit.expires_ns(), end);
            assert_eq!(limit.check(end - 1), NvStatus::OK);
            assert_eq!(limit.check(end), NvStatus::TIMEOUT);
            assert_eq!(limit.check(end + 1), NvStatus::TIMEOUT);
        }
    }

    #[test]
    fn tick_precedence_and_other_modes() {
        let mut clock = Clock {
            now: u64::MAX,
            phase: 0,
        };
        let mut defaults = TickDefaults {
            duration_us: 1,
            flags: 0xb0,
            f81: false,
            flag_5470: false,
        };
        assert!(defaults.start(&mut clock).is_none());
        assert_eq!(clock.phase, 0);
        defaults.flags |= 8 | SKIP_EXTERNAL;
        let (deadline, limit) = defaults.start(&mut clock).unwrap();
        assert_eq!(deadline.flags(), 0xbc);
        assert_eq!(limit.expires_ns(), 15_625_999);
        assert_eq!(limit.check(u64::MAX), NvStatus::TIMEOUT);
        assert_eq!(limit.check(0), NvStatus::OK);
    }

    struct Script {
        stopped: bool,
        local: NvStatus,
        external: NvStatus,
        calls: u32,
    }

    impl Providers for Script {
        fn stopped(&self) -> bool {
            self.stopped
        }
        fn auxiliary(&mut self, quiet: bool) {
            self.calls = self.calls * 10 + if quiet { 2 } else { 1 };
        }
        fn local(&mut self) -> NvStatus {
            self.calls = self.calls * 10 + 3;
            self.local
        }
        fn external(&mut self) -> NvStatus {
            self.calls = self.calls * 10 + 4;
            self.external
        }
        fn finish(&mut self) {
            self.calls = self.calls * 10 + 5;
        }
        fn report(&mut self, site: u32) {
            assert_eq!(site, 0xce);
            self.calls = self.calls * 10 + 6;
        }
    }

    #[test]
    fn shared_descriptor_and_fresh_selector_progress() {
        let defaults = TickDefaults {
            duration_us: 1_800_000,
            flags: 8,
            f81: false,
            flag_5470: false,
        };
        let mut clock = Clock { now: 700, phase: 0 };
        let (mut deadline, limit) = defaults.start(&mut clock).unwrap();
        let mut script = Script {
            stopped: false,
            local: limit.check(limit.expires_ns()),
            external: NvStatus(0x40),
            calls: 0,
        };
        let mut first = Progress::new(1);
        assert_eq!(
            first.observe(0x8000_0001, || true, || deadline.check(0xce, &mut script)),
            Decision::Poll
        );
        assert_eq!(script.calls, 14356);
        assert_eq!(
            first.observe(0x8000_0001, || unreachable!(), || unreachable!()),
            Decision::Timeout
        );
        assert_eq!(deadline.flags(), 0x4000_000a);

        // 1409F702F starts a new poll even when 1409F6FF8 timed out.
        // The external success skips the already expired local clock.
        let mut second = Progress::new(2);
        script.calls = 0;
        script.external = NvStatus::OK;
        assert_eq!(
            second.observe(0x8000_0002, || true, || deadline.check(0xce, &mut script)),
            Decision::Poll
        );
        assert_eq!(script.calls, 145);
        assert_eq!(
            second.observe(2, || unreachable!(), || unreachable!()),
            Decision::Exit
        );
        assert_eq!(deadline.flags(), 0x4000_000a);
    }

    #[test]
    fn dispatch_status_markers_and_call_order() {
        // 1/2 auxiliary (normal/quiet), 3 local, 4 external, 5 finish, 6 report.
        for (flags, local, external, expected, added, calls) in [
            (0, 0x65, 0x65, 0x65, LOCAL_EXPIRED, 1356),
            (0, 0x40, 0, 0, 0, 1345),
            (0, 0, 0x40, 0x40, 0, 1345),
            (0, 0x10065, 0x65, 0x65, EXTERNAL_EXPIRED, 13456),
            (2, 0x65, 0x40, 0x65, LOCAL_EXPIRED, 14356),
            (2, 0x65, 0x65, 0x65, EXTERNAL_EXPIRED, 1456),
            (2, 0x65, 0, 0, 0, 145),
            (4, 0x40, 0x65, 0x40, 0, 135),
            (6, 0x65, 0x65, 0, 0, 15),
            (0x40, 0x65, 0, 0x65, LOCAL_EXPIRED, 235),
            (0x142, 0, 0x65, 0x65, EXTERNAL_EXPIRED, 45),
            (0x8000_0100, 0x65, 0, 0x65, LOCAL_EXPIRED, 356),
        ] {
            let mut script = Script {
                stopped: false,
                local: NvStatus(local),
                external: NvStatus(external),
                calls: 0,
            };
            let mut deadline = Deadline::new(flags);
            assert_eq!(deadline.check(0xce, &mut script), NvStatus(expected));
            assert_eq!((deadline.flags(), script.calls), (flags | added, calls));
        }
    }

    #[test]
    fn device_stop_between_outer_gate_and_checker_preserves_flags() {
        let mut script = Script {
            stopped: true,
            local: NvStatus::OK,
            external: NvStatus::OK,
            calls: 0,
        };
        let mut deadline = Deadline::new(8);
        let mut wait = Progress::new(12);
        let busy = 0x8000_000c;
        assert_eq!(
            wait.observe(busy, || true, || deadline.check(0xdb0, &mut script)),
            Decision::Poll
        );
        assert_eq!((deadline.flags(), script.calls), (8, 0));
        assert_eq!(
            wait.observe(busy, || unreachable!(), || unreachable!()),
            Decision::Timeout
        );
    }
}
