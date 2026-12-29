//! How a wait for a firmware reply spends its time.
//!
//! Stock 621.47 never sleeps while it waits for a GSP-RM reply: its wait
//! is poll, twenty PAUSE instructions, timeout check, repeat (1401b9f40).
//! A 1 ms sleep costs a timer tick here, measured at 5 to 6 ms on the
//! RTX 5090 guest, so a reply that arrives 3 ms after the request is seen
//! 5 ms late. This wait polls as stock does for a bounded time and only
//! then falls back to sleeping, so a firmware that has stopped answering
//! does not hold a processor for the whole timeout.

/// Polling time before the first sleep, in microseconds. Measured round
/// trips on GB202 (620 firmware): most controls under 1 ms, a context
/// promote 1 to 2 ms, a channel allocation 2.9 ms, the promote after the
/// engine objects 4.5 ms. 6 ms covers the slowest of these with margin.
pub const REPLY_SPIN_US: u32 = 6_000;
/// Upper bound for an override of the polling time. Below the 25 ms slice
/// in which callers split a wait, so no single slice is all polling.
pub const REPLY_SPIN_MAX_US: u32 = 20_000;
/// PAUSE instructions between two polls (stock's pause thunk).
pub const REPLY_PAUSES: u32 = 20;

/// The polling time to use for a requested value.
pub const fn spin_bound(requested_us: Option<u32>) -> u32 {
    match requested_us {
        None => REPLY_SPIN_US,
        Some(us) if us > REPLY_SPIN_MAX_US => REPLY_SPIN_MAX_US,
        Some(us) => us,
    }
}

/// A counter at tick zero is valid; a missing frequency disables polling.
pub const fn counter_us(count: u64, hz: u64) -> Option<u64> {
    if hz == 0 {
        return None;
    }
    Some(
        (count / hz)
            .saturating_mul(1_000_000)
            .saturating_add((count % hz).saturating_mul(1_000_000) / hz),
    )
}

/// When the polling for a request sent at `now_us` ends.
pub const fn spin_until(now_us: Option<u64>, spin_us: u32) -> u64 {
    match now_us {
        Some(now) => now.saturating_add(spin_us as u64),
        None => 0,
    }
}

/// What the waiter does before it looks at the queue again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Pause briefly on the processor and poll again.
    Spin,
    /// Give the processor away for about a millisecond.
    Sleep,
    /// The timeout of the request has passed.
    Expired,
}

/// One wait for one message. The timeout is the caller's and is never
/// lengthened or shortened by the polling time.
#[derive(Clone, Copy, Debug)]
pub struct ReplyWait {
    deadline_us: u64,
    spin_until_us: u64,
}

impl ReplyWait {
    pub const fn new(now_us: u64, timeout_us: u64, spin_us: u32) -> Self {
        Self {
            deadline_us: now_us.saturating_add(timeout_us),
            spin_until_us: now_us.saturating_add(spin_us as u64),
        }
    }

    /// One slice of the wait for a request whose polling time ends at
    /// `spin_until_us`. Callers split one request into several waits; the
    /// polling time is the request's, so a later slice only sleeps.
    pub const fn slice(now_us: u64, timeout_us: u64, spin_until_us: u64) -> Self {
        Self {
            deadline_us: now_us.saturating_add(timeout_us),
            spin_until_us,
        }
    }

    pub const fn expired(&self, now_us: u64) -> bool {
        now_us >= self.deadline_us
    }

    pub const fn step(&self, now_us: u64) -> Step {
        self.step_at(now_us, now_us)
    }

    /// As `step`, with the polling time measured on its own clock. The
    /// caller's timeout clock may advance only at timer ticks (the
    /// interrupt time does); a polling time of a few milliseconds needs a
    /// counter with finer steps, or it ends a tick early or late.
    pub const fn step_at(&self, now_us: u64, spin_clock_us: u64) -> Step {
        if now_us >= self.deadline_us {
            Step::Expired
        } else if spin_clock_us < self.spin_until_us {
            Step::Spin
        } else {
            Step::Sleep
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_for_the_bound_and_then_sleeps() {
        let w = ReplyWait::new(1_000, 500_000, REPLY_SPIN_US);
        assert_eq!(w.step(1_000), Step::Spin);
        assert_eq!(w.step(1_000 + 5_999), Step::Spin);
        assert_eq!(w.step(1_000 + 6_000), Step::Sleep);
        assert_eq!(w.step(1_000 + 499_999), Step::Sleep);
    }

    #[test]
    fn the_timeout_is_the_callers_whatever_the_polling_time() {
        for spin in [0, 2_000, REPLY_SPIN_US, REPLY_SPIN_MAX_US] {
            let w = ReplyWait::new(10, 25_000, spin);
            assert_ne!(w.step(10 + 24_999), Step::Expired);
            assert_eq!(w.step(10 + 25_000), Step::Expired);
            assert!(w.expired(10 + 25_000) && !w.expired(10 + 24_999));
        }
    }

    #[test]
    fn a_zero_timeout_never_polls() {
        // An event drain asks for what is already in the queue.
        let w = ReplyWait::new(77, 0, REPLY_SPIN_US);
        assert_eq!(w.step(77), Step::Expired);
    }

    #[test]
    fn a_timeout_shorter_than_the_bound_ends_the_polling() {
        let w = ReplyWait::new(0, 1_000, REPLY_SPIN_US);
        assert_eq!(w.step(999), Step::Spin);
        assert_eq!(w.step(1_000), Step::Expired);
    }

    #[test]
    fn an_override_is_bounded() {
        assert_eq!(spin_bound(None), REPLY_SPIN_US);
        assert_eq!(spin_bound(Some(0)), 0);
        assert_eq!(spin_bound(Some(9_000)), 9_000);
        assert_eq!(spin_bound(Some(u32::MAX)), REPLY_SPIN_MAX_US);
    }

    #[test]
    fn later_slices_of_one_request_only_sleep() {
        // A request sent at t = 0 and waited for in 25 ms slices, with a
        // firmware that never answers: 6 ms of polling in 500 ms, not 6 ms
        // in each of the 20 slices.
        let until = spin_until(Some(0), REPLY_SPIN_US);
        let mut polled = 0u64;
        let mut t = 0u64;
        while t < 500_000 {
            let w = ReplyWait::slice(t, 25_000, until);
            let mut now = t;
            while w.step(now) != Step::Expired {
                if w.step(now) == Step::Spin {
                    polled += 100;
                }
                now += 100;
            }
            t = now;
        }
        assert_eq!(polled, REPLY_SPIN_US as u64);
        // The largest override stays inside the first slice.
        let until = spin_until(Some(0), spin_bound(Some(u32::MAX)));
        assert_eq!(
            ReplyWait::slice(25_000, 25_000, until).step(25_000),
            Step::Sleep
        );
        // A wait with no request before it (an event drain) never polls.
        assert_eq!(ReplyWait::slice(9_000, 1_000, 0).step(9_000), Step::Sleep);
    }

    #[test]
    fn the_polling_time_does_not_follow_the_ticks_of_the_timeout_clock() {
        // The timeout clock stands at 0 for a 15.6 ms tick; the counter
        // runs. Polling ends after 6 ms of the counter, not at the tick.
        let until = spin_until(counter_us(0, 10_000_000), REPLY_SPIN_US);
        let w = ReplyWait::slice(0, 25_000, until);
        assert_eq!(w.step_at(0, 5_999), Step::Spin);
        assert_eq!(w.step_at(0, 6_000), Step::Sleep);
        // A tick right after the request does not erase the polling time.
        assert_eq!(w.step_at(15_600, 200), Step::Spin);
        // The timeout stays on the caller's clock.
        assert_eq!(w.step_at(25_000, 200), Step::Expired);
        assert_eq!(counter_us(10_000_000, 10_000_000), Some(1_000_000));
        assert_eq!(counter_us(15, 10_000_000), Some(1));
        assert_eq!(counter_us(u64::MAX, 3), Some(u64::MAX));
    }

    #[test]
    fn missing_frequency_cannot_arm_polling_even_if_the_next_read_succeeds() {
        let until = spin_until(counter_us(5, 0), REPLY_SPIN_US);
        assert_eq!(ReplyWait::slice(0, 100, until).step_at(0, 0), Step::Sleep);
        assert_eq!(counter_us(0, 10_000_000), Some(0));
    }

    #[test]
    fn time_near_the_end_of_the_range_does_not_wrap() {
        let w = ReplyWait::new(u64::MAX - 5, 500_000, REPLY_SPIN_US);
        assert_eq!(w.step(u64::MAX - 1), Step::Spin);
    }
}
