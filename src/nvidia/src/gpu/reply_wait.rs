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
/// Upper bound for an override of the polling time.
pub const REPLY_SPIN_MAX_US: u32 = 50_000;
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

    pub const fn expired(&self, now_us: u64) -> bool {
        now_us >= self.deadline_us
    }

    pub const fn step(&self, now_us: u64) -> Step {
        if now_us >= self.deadline_us {
            Step::Expired
        } else if now_us < self.spin_until_us {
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
    fn time_near_the_end_of_the_range_does_not_wrap() {
        let w = ReplyWait::new(u64::MAX - 5, 500_000, REPLY_SPIN_US);
        assert_eq!(w.step(u64::MAX - 1), Step::Spin);
    }
}
