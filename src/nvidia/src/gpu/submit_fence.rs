//! When a WDDM submission fence may be reported to `dxgkrnl`. Pure logic: the kernel driver keeps
//! the per-node atomics (submitted, returned and notified fences, deferred completions, pending
//! preemptions) and asks these functions what to do with them.
//!
//! Background: `dxgkrnl` puts a DMA packet on a node's hardware queue only after
//! `DxgkDdiSubmitCommand*` returns. A `DMA_COMPLETED` interrupt that names a fence above the queue
//! (raised from inside the submit DDI, or by the completion poller while the DDI has not returned
//! yet) or a `DMA_PREEMPTED` reported while earlier packets are still running ends in
//! `BUGCHECK 0x119` (`VIDEO_SCHEDULER_INTERNAL_ERROR`) Arg1 = 1.
//!
//! Fence ids are 32-bit and wrap: `a` is "after" `b` when `a - b` (mod 2^32) is in `1..2^31`.

/// A completion recorded inside a submit DDI is reported only after it is this old (us), so the
/// DDI has certainly returned.
pub const DEFERRED_DONE_MIN_AGE_US: u64 = 100;
/// Grace period (us) after the submit DDI returned before its own fence may be reported.
pub const RETURNED_GRACE_US: u64 = 50;
/// A preemption waiting for in-flight work is reported anyway after this long (us), rather than
/// letting the TDR timer fire.
pub const PREEMPT_MAX_WAIT_US: u64 = 500_000;

/// Largest granted clock tick (100 ns units, 1 ms) at which the completion poller sleeps one tick
/// instead of spinning while work is in flight.
pub const POLLER_FINE_TICK_MAX_100NS: u32 = 10_000;

/// True when the clock tick granted by `ExSetTimerResolution` (100 ns units, 0 = not granted) is
/// fine enough for the poller to sleep instead of spin. Spinning keeps one CPU core busy (the spin
/// deadline only advances once per tick); a sleep costs at most one tick of completion latency,
/// which is only acceptable at 1 ms or less, not at the default 15.6 ms.
#[inline]
pub fn poller_can_sleep(granted_tick_100ns: u32) -> bool {
    granted_tick_100ns != 0 && granted_tick_100ns <= POLLER_FINE_TICK_MAX_100NS
}

/// True when fence `a` comes after fence `b` (wrap-around aware). Equal fences are not "after".
#[inline]
pub fn fence_after(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 0x8000_0000
}

/// New value for a per-node "highest fence" watermark when `fence` is observed, or `None` when
/// the watermark must stay (it is already at or after `fence`). 0 means "nothing recorded yet".
#[inline]
pub fn raise_watermark(current: u32, fence: u32) -> Option<u32> {
    if current == 0 || fence_after(fence, current) {
        Some(fence)
    } else {
        None
    }
}

/// True while the node has submitted work that has not been reported complete.
#[inline]
pub fn work_in_flight(last_submitted: u32, last_notified: u32) -> bool {
    last_submitted != 0 && fence_after(last_submitted, last_notified)
}

/// Highest fence `<= fence` that may be reported as completed right now, or 0 if none.
///
/// `returned` is the highest fence whose submit DDI has returned (0 = none yet) and `returned_us`
/// when that happened. The returned fence itself becomes reportable `RETURNED_GRACE_US` later;
/// until then only the fences before it are.
#[inline]
pub fn reportable_fence(returned: u32, returned_us: u64, now_us: u64, fence: u32) -> u32 {
    if returned == 0 {
        return 0;
    }
    let limit = if now_us.saturating_sub(returned_us) >= RETURNED_GRACE_US {
        returned
    } else {
        returned.wrapping_sub(1)
    };
    if fence_after(fence, limit) {
        limit
    } else {
        fence
    }
}

/// What to do with a completion that a submit DDI recorded instead of reporting it itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferredCompletion {
    /// Nothing recorded, or already covered by an earlier report.
    Nothing,
    /// Not yet: too recent, or not reportable yet. Poll again.
    Wait,
    /// Report `fence` now; `more` is true when only part of the recorded fence was reportable.
    Report { fence: u32, more: bool },
}

/// Decides on a deferred completion of `fence` (recorded at `recorded_us`, 0 = none) given the
/// last fence reported on the node and the reportable limit from [`reportable_fence`].
pub fn deferred_completion(
    fence: u32,
    recorded_us: u64,
    last_notified: u32,
    reportable: u32,
    now_us: u64,
) -> DeferredCompletion {
    if fence == 0 || !fence_after(fence, last_notified) {
        return DeferredCompletion::Nothing;
    }
    if now_us.saturating_sub(recorded_us) < DEFERRED_DONE_MIN_AGE_US
        || !fence_after(reportable, last_notified)
    {
        return DeferredCompletion::Wait;
    }
    DeferredCompletion::Report {
        fence: reportable,
        more: reportable != fence,
    }
}

/// What to do with a preemption request that `DxgkDdiPreemptCommand` left pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingPreemption {
    /// No preemption pending.
    Nothing,
    /// The node still has work in flight: poll again.
    Wait,
    /// Report `DMA_PREEMPTED` now; `timed_out` when the work did not drain within
    /// `PREEMPT_MAX_WAIT_US`.
    Report { timed_out: bool },
}

/// Decides on a pending preemption (`preempt_fence` 0 = none, requested at `requested_us`).
pub fn pending_preemption(
    preempt_fence: u32,
    requested_us: u64,
    in_flight: bool,
    now_us: u64,
) -> PendingPreemption {
    if preempt_fence == 0 {
        return PendingPreemption::Nothing;
    }
    let timed_out = now_us.saturating_sub(requested_us) >= PREEMPT_MAX_WAIT_US;
    if in_flight && !timed_out {
        return PendingPreemption::Wait;
    }
    PendingPreemption::Report { timed_out }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The poller sleeps one tick instead of spinning, but only when the granted tick is fine.
    #[test]
    fn poller_sleeps_only_with_a_fine_clock_tick() {
        assert!(poller_can_sleep(5_000)); // 0.5 ms, what the poller requests
        assert!(poller_can_sleep(POLLER_FINE_TICK_MAX_100NS)); // 1 ms
        assert!(!poller_can_sleep(POLLER_FINE_TICK_MAX_100NS + 1));
        assert!(!poller_can_sleep(156_250)); // default 15.625 ms tick
        assert!(!poller_can_sleep(0)); // not granted
    }

    #[test]
    fn fence_order_wraps_around() {
        assert!(fence_after(2, 1));
        assert!(!fence_after(1, 2));
        assert!(!fence_after(7, 7));
        assert!(fence_after(0, u32::MAX));
        assert!(fence_after(3, 0xFFFF_FFF0));
        assert!(!fence_after(0xFFFF_FFF0, 3));
        // Half the range apart is never "after".
        assert!(!fence_after(0x8000_0000, 0));
    }

    #[test]
    fn watermark_only_moves_forward() {
        assert_eq!(raise_watermark(0, 5), Some(5));
        assert_eq!(raise_watermark(5, 6), Some(6));
        assert_eq!(raise_watermark(6, 5), None);
        assert_eq!(raise_watermark(6, 6), None);
        assert_eq!(raise_watermark(u32::MAX, 1), Some(1));
    }

    #[test]
    fn work_in_flight_follows_submitted_and_notified() {
        assert!(!work_in_flight(0, 0));
        assert!(work_in_flight(10, 9));
        assert!(!work_in_flight(10, 10));
        assert!(work_in_flight(1, u32::MAX));
    }

    /// The fix in `dbb2c4d`: the poller saw the GPU semaphore at 0x33 while the submit DDI for
    /// 0x33 had not returned (watermark 0x32). Reporting 0x33 caused BUGCHECK 0x119 Arg1 = 1.
    #[test]
    fn never_reports_a_fence_whose_submit_has_not_returned() {
        let now = 1_000_000;
        assert_eq!(reportable_fence(0x32, now - 1_000, now, 0x33), 0x32);
        assert_eq!(reportable_fence(0x32, now - 1_000, now, 0x31), 0x31);
        // Nothing returned yet: nothing reportable.
        assert_eq!(reportable_fence(0, 0, now, 0x33), 0);
    }

    #[test]
    fn returned_fence_is_reportable_after_the_grace_period() {
        let t = 1_000_000;
        assert_eq!(reportable_fence(0x33, t, t, 0x33), 0x32);
        assert_eq!(
            reportable_fence(0x33, t, t + RETURNED_GRACE_US - 1, 0x33),
            0x32
        );
        assert_eq!(reportable_fence(0x33, t, t + RETURNED_GRACE_US, 0x33), 0x33);
        // Across the wrap: fence 0 just returned, so only u32::MAX is reportable yet.
        assert_eq!(reportable_fence(0, t, t, 0), 0);
        assert_eq!(reportable_fence(1, t, t, 1), 0);
        assert_eq!(reportable_fence(1, t, t, u32::MAX), u32::MAX);
    }

    /// The fix in `50b7d40`: a paging fence completed inside `DxgkDdiSubmitCommand` must wait
    /// until the DDI has returned instead of being reported from inside it.
    #[test]
    fn deferred_completion_waits_until_old_enough() {
        let t = 5_000;
        assert_eq!(
            deferred_completion(0x10, t, 0x0f, 0x10, t),
            DeferredCompletion::Wait
        );
        assert_eq!(
            deferred_completion(0x10, t, 0x0f, 0x10, t + DEFERRED_DONE_MIN_AGE_US - 1),
            DeferredCompletion::Wait
        );
        assert_eq!(
            deferred_completion(0x10, t, 0x0f, 0x10, t + DEFERRED_DONE_MIN_AGE_US),
            DeferredCompletion::Report {
                fence: 0x10,
                more: false
            }
        );
    }

    #[test]
    fn deferred_completion_is_capped_by_the_reportable_fence() {
        let now = 1_000_000;
        // Only part reportable: report that part and keep polling.
        assert_eq!(
            deferred_completion(0x20, 0, 0x10, 0x1e, now),
            DeferredCompletion::Report {
                fence: 0x1e,
                more: true
            }
        );
        // Nothing new reportable yet.
        assert_eq!(
            deferred_completion(0x20, 0, 0x10, 0x10, now),
            DeferredCompletion::Wait
        );
        assert_eq!(
            deferred_completion(0x20, 0, 0x10, 0, now),
            DeferredCompletion::Wait
        );
    }

    #[test]
    fn deferred_completion_ignores_empty_or_already_reported() {
        assert_eq!(
            deferred_completion(0, 0, 5, 5, 1_000_000),
            DeferredCompletion::Nothing
        );
        assert_eq!(
            deferred_completion(5, 0, 5, 5, 1_000_000),
            DeferredCompletion::Nothing
        );
        assert_eq!(
            deferred_completion(4, 0, 5, 5, 1_000_000),
            DeferredCompletion::Nothing
        );
    }

    /// The fix in `4e4d50d`: `DMA_PREEMPTED` reported while earlier packets were still running
    /// caused BUGCHECK 0x119 Arg1 = 1 (Arg2 = reported fence, Arg3 = dxgkrnl's queue head).
    #[test]
    fn preemption_waits_for_in_flight_work() {
        let t = 2_000_000;
        assert_eq!(
            pending_preemption(0, t, true, t),
            PendingPreemption::Nothing
        );
        assert_eq!(pending_preemption(7, t, true, t), PendingPreemption::Wait);
        assert_eq!(
            pending_preemption(7, t, true, t + PREEMPT_MAX_WAIT_US - 1),
            PendingPreemption::Wait
        );
        assert_eq!(
            pending_preemption(7, t, false, t + 10),
            PendingPreemption::Report { timed_out: false }
        );
    }

    #[test]
    fn preemption_is_reported_anyway_after_the_maximum_wait() {
        let t = 2_000_000;
        assert_eq!(
            pending_preemption(7, t, true, t + PREEMPT_MAX_WAIT_US),
            PendingPreemption::Report { timed_out: true }
        );
    }
}
