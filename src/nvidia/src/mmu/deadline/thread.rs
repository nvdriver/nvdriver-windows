//! Arithmetic on the timer record after the owner has resolved the
//! calling thread. See 621.01 1401317E0, 140130DB0 and 140130AD0.
//! The provider retains ownership, performs lookup and handles reporting
//! and any fresh lookup for rearming after expiry.

use nv_win_abi::NvStatus;

const UNAVAILABLE: NvStatus = NvStatus(0x40);
const TICKS: u32 = 8;
const COUNTDOWN: u32 = 0x10;

/// Global settings, sampled separately for initialization and evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerPolicy {
    pub durations_ms: [u64; 2],
    pub mode: u32,
}

/// The caller selects a budget using the GPU instance bit in 14140D650.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budget {
    Primary,
    Secondary,
    /// A4F clear or A53 set after the earlier device checks.
    Stopped,
}

/// An early device stop and an expired timer both return TIMEOUT.
/// Only the latter enters the expiry path.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct Evaluation {
    pub status: NvStatus,
    pub elapsed_us: Option<u64>,
    pub expired: bool,
}

/// Mutable fields of one thread's record, independent of the local
/// selector deadline. This projection has no pointers or ABI layout.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ThreadTimer {
    pub start_ns: u64,
    /// Absolute nanoseconds in tick mode, remaining microseconds otherwise.
    pub limits: [u64; 2],
    pub diagnostic_ns: u64,
    pub override_ms: u64,
    pub flags: u32,
}

impl ThreadTimer {
    /// 140130DB0. The outer caller (140132290 or the rearm path)
    /// sets flag 20h only after success. Failure keeps prior limits.
    #[must_use]
    pub fn initialize(&mut self, policy: TimerPolicy, mut now_ns: impl FnMut() -> u64) -> NvStatus {
        let mut ms = if self.flags & 0xf != 0 {
            [500; 2]
        } else {
            policy.durations_ms
        };
        let first = now_ns();
        if self.start_ns == 0 {
            self.start_ns = first;
        }
        if self.override_ms != 0 {
            ms = [self.override_ms; 2];
        }
        if self.flags & 0x80 != 0 {
            ms = ms.map(|v| v.max(60_000));
        }
        self.diagnostic_ns = now_ns().wrapping_add(2_000_000_000);
        self.limits = if policy.mode & TICKS != 0 {
            ms.map(|v| first.wrapping_add(v.wrapping_mul(1_000_000)))
        } else if policy.mode & COUNTDOWN != 0 {
            ms.map(|v| v.wrapping_mul(1_000))
        } else {
            return UNAVAILABLE;
        };
        NvStatus::OK
    }

    /// 140130AD0 through the expiration decision. Requires an already
    /// armed record. None denotes an absent GPU. The optional elapsed
    /// output remains untouched on the three early exits.
    pub fn evaluate(
        &mut self,
        policy: TimerPolicy,
        gpu: Option<Budget>,
        now_ns: impl FnOnce() -> u64,
        delay_us: impl FnOnce(u32),
    ) -> Evaluation {
        let early = |status| Evaluation {
            status,
            elapsed_us: None,
            expired: false,
        };
        let index = match gpu {
            None => return early(UNAVAILABLE),
            Some(Budget::Stopped) => return early(NvStatus::TIMEOUT),
            Some(Budget::Primary) => 0,
            Some(Budget::Secondary) => 1,
        };
        if policy.durations_ms == [0; 2] {
            return early(UNAVAILABLE);
        }
        let now = now_ns();
        let elapsed_us = Some(now.wrapping_sub(self.start_ns) / 1_000);
        let limit = &mut self.limits[index];
        let expired = if policy.mode & TICKS != 0 {
            now >= *limit
        } else if policy.mode & COUNTDOWN != 0 {
            delay_us(100);
            *limit = limit.saturating_sub(100);
            *limit == 0
        } else {
            return Evaluation {
                status: UNAVAILABLE,
                elapsed_us,
                expired: false,
            };
        };
        Evaluation {
            status: if expired {
                NvStatus::TIMEOUT
            } else {
                NvStatus::OK
            },
            elapsed_us,
            expired,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinitialization_keeps_origin_but_uses_two_new_clock_samples() {
        let policy = TimerPolicy {
            durations_ms: [1800, 1800],
            mode: TICKS,
        };
        let mut t = ThreadTimer::default();
        let mut samples = [400, 900, 1100, 1500].into_iter();
        for expected in [1_800_000_400, 1_800_001_100] {
            assert_eq!(
                t.initialize(policy, || samples.next().unwrap()),
                NvStatus::OK
            );
            assert_eq!(t.start_ns, 400);
            assert_eq!(t.limits, [expected; 2]);
        }
        assert_eq!(t.diagnostic_ns, 2_000_001_500);
        let r = t.evaluate(
            policy,
            Some(Budget::Secondary),
            || 1_800_001_100,
            |_| unreachable!(),
        );
        assert_eq!(r.elapsed_us, Some(1_800_000));
        assert!(r.expired);
        assert_eq!(r.status, NvStatus::TIMEOUT);
    }

    #[test]
    fn override_and_minimum_precede_scaling_and_failure_preserves_limits() {
        let mut t = ThreadTimer {
            flags: 0x81,
            override_ms: 2,
            ..ThreadTimer::default()
        };
        let mut policy = TimerPolicy {
            durations_ms: [12, 99999],
            mode: TICKS | COUNTDOWN,
        };
        assert_eq!(t.initialize(policy, || u64::MAX), NvStatus::OK);
        assert_eq!(t.limits, [59_999_999_999; 2]);
        t.flags = 1;
        t.override_ms = 0;
        policy.mode = COUNTDOWN;
        assert_eq!(t.initialize(policy, || 10), NvStatus::OK);
        assert_eq!(t.limits, [500_000; 2]);
        policy.mode = 0;
        assert_eq!(t.initialize(policy, || 30), UNAVAILABLE);
        assert_eq!(t.limits, [500_000; 2]);
        assert_eq!(t.start_ns, u64::MAX);
        assert_eq!(t.diagnostic_ns, 2_000_000_030);
    }

    #[test]
    fn countdown_updates_only_the_selected_budget() {
        let mut t = ThreadTimer {
            limits: [101, 99],
            ..ThreadTimer::default()
        };
        let policy = TimerPolicy {
            mode: COUNTDOWN,
            durations_ms: [1, 0],
        };
        for (which, expired) in [(Budget::Primary, false), (Budget::Secondary, true)] {
            let mut delayed = 0;
            let result = t.evaluate(policy, Some(which), || 1200, |n| delayed = n);
            assert_eq!(delayed, 100);
            assert_eq!(result.expired, expired);
        }
        assert_eq!(t.limits, [1, 0]);
        let r = t.evaluate(
            policy,
            Some(Budget::Stopped),
            || unreachable!(),
            |_| unreachable!(),
        );
        assert_eq!(r.status, NvStatus::TIMEOUT);
        assert!(!r.expired);
        assert_eq!(r.elapsed_us, None);
    }
}
