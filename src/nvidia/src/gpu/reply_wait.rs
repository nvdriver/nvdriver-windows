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

/// Microseconds for a count of a counter running at `hz`. Zero for an
/// unknown frequency, which ends any polling at once.
pub const fn counter_us(count: u64, hz: u64) -> u64 {
    if hz == 0 {
        return 0;
    }
    (count / hz)
        .saturating_mul(1_000_000)
        .saturating_add((count % hz).saturating_mul(1_000_000) / hz)
}

/// When the polling for a request sent at `now_us` ends.
pub const fn spin_until(now_us: u64, spin_us: u32) -> u64 {
    now_us.saturating_add(spin_us as u64)
}

/// How long after GPU work was last seen a reply wait still counts as
/// taken during rendering. The completion thread's own "recently active"
/// window.
pub const BUSY_WINDOW_US: u64 = 250_000;
/// Polls between two reads of the polling clock. The performance counter
/// can be an emulated timer in a guest, where each read leaves the
/// processor; the queue check itself does not.
pub const SPIN_CLOCK_EVERY: u32 = 8;

/// How one wait for a reply spends its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// As before issue #279: 2 ms of short stalls, then 1 ms sleeps.
    Legacy,
    /// Poll as stock does for the polling time, then sleep.
    Poll,
}

/// The mode of a wait that starts at `now_us`.
///
/// Measured on the RTX 5090 (20.0.16.2608): polling for 6 ms in every
/// wait made Cyberpunk 3 to 5 % slower with frame hitches (p99.9 30 to
/// 47 ms against 18 to 19 ms), while a queue created on an idle system
/// gained 8 to 14 ms. So a wait polls only while no GPU work was seen for
/// `BUSY_WINDOW_US`: creation at idle keeps the gain, and a request sent
/// while frames are rendered waits as it did before.
/// `legacy`: the switch for the old waits everywhere. `poll_when_busy`:
/// the switch that polls during rendering too, for a paired measurement.
pub const fn mode(now_us: u64, last_work_us: u64, legacy: bool, poll_when_busy: bool) -> Mode {
    if legacy {
        return Mode::Legacy;
    }
    let busy = last_work_us != 0 && now_us.saturating_sub(last_work_us) < BUSY_WINDOW_US;
    if busy && !poll_when_busy {
        Mode::Legacy
    } else {
        Mode::Poll
    }
}

/// Whether poll number `polls` (from 0) reads the polling clock.
pub const fn reads_spin_clock(polls: u32) -> bool {
    polls.is_multiple_of(SPIN_CLOCK_EVERY)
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
    fn a_wait_during_rendering_does_not_poll() {
        let now = 10_000_000;
        // Idle: nothing seen yet, or long ago.
        assert_eq!(mode(now, 0, false, false), Mode::Poll);
        assert_eq!(mode(now, now - BUSY_WINDOW_US, false, false), Mode::Poll);
        // Work seen inside the window: the old wait.
        assert_eq!(
            mode(now, now - BUSY_WINDOW_US + 1, false, false),
            Mode::Legacy
        );
        assert_eq!(mode(now, now, false, false), Mode::Legacy);
        // A stamp ahead of the reader's clock still counts as busy.
        assert_eq!(mode(now, now + 5, false, false), Mode::Legacy);
    }

    #[test]
    fn each_switch_selects_its_mode() {
        let now = 10_000_000;
        // Old waits everywhere, whatever else is set.
        assert_eq!(mode(now, 0, true, false), Mode::Legacy);
        assert_eq!(mode(now, 0, true, true), Mode::Legacy);
        assert_eq!(mode(now, now, true, true), Mode::Legacy);
        // Polling during rendering only with its own switch.
        assert_eq!(mode(now, now, false, true), Mode::Poll);
        assert_eq!(mode(now, 0, false, true), Mode::Poll);
    }

    #[test]
    fn the_polling_clock_is_read_on_the_first_poll_and_every_eighth() {
        assert!(reads_spin_clock(0));
        assert!((1..SPIN_CLOCK_EVERY).all(|n| !reads_spin_clock(n)));
        assert!(reads_spin_clock(SPIN_CLOCK_EVERY));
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
        let until = spin_until(0, REPLY_SPIN_US);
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
        let until = spin_until(0, spin_bound(Some(u32::MAX)));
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
        assert_eq!(counter_us(10_000_000, 10_000_000), 1_000_000);
        assert_eq!(counter_us(15, 10_000_000), 1);
        assert_eq!(counter_us(u64::MAX, 3), u64::MAX);
        assert_eq!(counter_us(5, 0), 0);
    }

    #[test]
    fn time_near_the_end_of_the_range_does_not_wrap() {
        let w = ReplyWait::new(u64::MAX - 5, 500_000, REPLY_SPIN_US);
        assert_eq!(w.step(u64::MAX - 1), Step::Spin);
    }
}
