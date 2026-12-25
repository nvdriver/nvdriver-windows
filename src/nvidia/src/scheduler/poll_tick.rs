//! When the completion poller may sleep instead of spin.

/// Largest granted clock tick (100 ns units, 1 ms) at which the completion poller sleeps one
/// tick instead of spinning while work is in flight.
pub const POLLER_FINE_TICK_MAX_100NS: u32 = 10_000;

/// True when the clock tick granted by `ExSetTimerResolution` (100 ns units, 0 = not granted) is
/// fine enough for the poller to sleep instead of spin. Spinning keeps one CPU core busy; a sleep
/// costs at most one tick of completion latency, which is only acceptable at 1 ms or less, not at
/// the default 15.6 ms.
#[inline]
pub const fn poller_can_sleep(granted_tick_100ns: u32) -> bool {
    granted_tick_100ns != 0 && granted_tick_100ns <= POLLER_FINE_TICK_MAX_100NS
}

/// After a completion or a submission, the poller keeps polling back to back for this long
/// (microseconds) before it sleeps a clock tick: dependent work often completes in bursts.
pub const POLLER_BUSY_WINDOW_US: i64 = 200;

/// True while `now` is within [`POLLER_BUSY_WINDOW_US`] after `last_progress` (performance
/// counter ticks at `freq` per second). False without a usable frequency or before any progress.
#[inline]
pub const fn in_busy_window(now: i64, last_progress: i64, freq: i64) -> bool {
    if freq <= 0 || last_progress <= 0 || now < last_progress {
        return false;
    }
    (now - last_progress) as i128 * 1_000_000 < POLLER_BUSY_WINDOW_US as i128 * freq as i128
}

/// Progress seen by the completion poller: the last fence advance or new submission, timed with
/// the performance counter. Queue occupancy is not progress: an item that waits for GPU space
/// must not keep the busy window open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BurstWindow {
    seen_submit_seq: u32,
    last_progress: i64,
}

impl BurstWindow {
    pub const fn new() -> Self {
        Self {
            seen_submit_seq: 0,
            last_progress: 0,
        }
    }

    /// Records this pass: `fences_advanced`, and the submission counter bumped by every
    /// `DxgkDdiSubmitCommand` / `DxgkDdiSubmitCommandVirtual`. Returns whether the poller is
    /// within the busy window after the last progress.
    pub fn observe(&mut self, now: i64, freq: i64, fences_advanced: bool, submit_seq: u32) -> bool {
        if fences_advanced || submit_seq != self.seen_submit_seq {
            self.seen_submit_seq = submit_seq;
            self.last_progress = now;
        }
        in_busy_window(now, self.last_progress, freq)
    }
}

/// What the completion poller does before its next pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollStep {
    /// Next pass right away.
    Spin,
    /// Sleep one clock tick.
    SleepTick,
    /// None of the above applies; the caller's coarse paths (pending work without a fine tick,
    /// the idle spin and the idle sleep) decide.
    Other,
}

/// The fine-tick part of the poller's decision. Within the busy window it polls back to back
/// whether or not work is pending (a dependent submission often follows a completion within
/// microseconds); after the window it sleeps one tick, also while work is pending.
pub const fn fine_step(recently_active: bool, fine_tick: bool, in_burst: bool) -> PollStep {
    if recently_active && fine_tick {
        if in_burst {
            PollStep::Spin
        } else {
            PollStep::SleepTick
        }
    } else {
        PollStep::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: i64 = 10_000_000; // 10 MHz QPC: 10 ticks per microsecond

    #[test]
    fn a_blocked_queue_does_not_keep_the_poller_spinning() {
        // One submission, then the queue stays blocked: no fence advances and the submission
        // counter does not change. Past 200 us the poller sleeps a tick although work is pending.
        let mut w = BurstWindow::new();
        assert!(w.observe(1_000, F, false, 1));
        let step = |w: &mut BurstWindow, t| fine_step(true, true, w.observe(t, F, false, 1));
        assert_eq!(step(&mut w, 1_000 + 1_000), PollStep::Spin); // 100 us
        assert_eq!(step(&mut w, 1_000 + 2_000), PollStep::SleepTick); // 200 us
        assert_eq!(step(&mut w, 1_000 + 50_000), PollStep::SleepTick); // 5 ms, still blocked
    }

    #[test]
    fn the_gap_after_the_last_completion_keeps_polling() {
        // The last fence retired: nothing is pending, but a dependent submission may follow
        // within microseconds, so the poller keeps polling for the rest of the window.
        let mut w = BurstWindow::new();
        assert!(w.observe(5_000, F, true, 0));
        assert_eq!(
            fine_step(true, true, w.observe(5_000 + 1_500, F, false, 0)),
            PollStep::Spin
        );
        // A new submission inside the gap restarts the window.
        assert!(w.observe(5_000 + 1_800, F, false, 1));
        assert_eq!(
            fine_step(true, true, w.observe(5_000 + 3_700, F, false, 1)),
            PollStep::Spin
        );
        assert_eq!(
            fine_step(true, true, w.observe(5_000 + 3_900, F, false, 1)),
            PollStep::SleepTick
        );
    }

    #[test]
    fn without_a_fine_tick_or_activity_the_coarse_paths_decide() {
        assert_eq!(fine_step(true, false, true), PollStep::Other);
        assert_eq!(fine_step(true, false, false), PollStep::Other);
        assert_eq!(fine_step(false, true, true), PollStep::Other);
    }

    #[test]
    fn busy_window_is_timed_with_the_performance_counter() {
        let f = 10_000_000; // 10 MHz QPC
        assert!(in_busy_window(1_000 + 1_999, 1_000, f)); // 199.9 us
        assert!(!in_busy_window(1_000 + 2_000, 1_000, f)); // 200 us
        assert!(!in_busy_window(1_000, 0, f)); // no progress yet
        assert!(!in_busy_window(500, 1_000, f)); // counter went backwards
        assert!(!in_busy_window(1_001, 1_000, 0)); // no frequency
    }

    #[test]
    fn poller_sleeps_only_with_a_fine_clock_tick() {
        assert!(poller_can_sleep(5_000)); // 0.5 ms, what the poller requests
        assert!(poller_can_sleep(POLLER_FINE_TICK_MAX_100NS)); // 1 ms
        assert!(!poller_can_sleep(POLLER_FINE_TICK_MAX_100NS + 1));
        assert!(!poller_can_sleep(156_250)); // default 15.625 ms tick
        assert!(!poller_can_sleep(0)); // not granted
    }
}
