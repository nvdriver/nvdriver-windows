//! R620 cache progress after selector admission. An exit from this
//! loop alone cannot establish GPU quiescence or authorize DMA reuse.

use nv_win_abi::NvStatus;

/// One admitted wait, with the original request and the last checker
/// result. Both stay local to the polling operation.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    request: u32,
    previous: Option<NvStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Decision {
    /// The hardware progress predicate no longer requests another read.
    Exit,
    /// Stop because the device no longer permits polling.
    Disabled,
    /// A fresh read still indicates pending after a previous timeout.
    Timeout,
    /// Delay, then read the progress register again, even on a new timeout.
    Poll,
}

impl Progress {
    pub const fn new(request: u32) -> Self {
        Self {
            request,
            previous: None,
        }
    }

    /// 621.01 1409F733E and 140A1EED5. The high bit belongs to the
    /// current sample only. Equal counters are inside the busy window.
    pub const fn pending(&self, sample: u32) -> bool {
        let distance = self.request.wrapping_sub(sample) & 0x7fff_ffff;
        sample & 0x8000_0000 != 0 && distance <= 0x8c
    }

    /// 1409F7366–73C5 and 140A1EEF3–EF52. Evaluate the state and
    /// deadline providers lazily. The checker takes effect only on
    /// the following observation. Stop after any terminal decision.
    pub fn observe(
        &mut self,
        sample: u32,
        enabled: impl FnOnce() -> bool,
        check: impl FnOnce() -> NvStatus,
    ) -> Decision {
        if !self.pending(sample) {
            Decision::Exit
        } else if self.previous == Some(NvStatus::TIMEOUT) {
            Decision::Timeout
        } else if !enabled() {
            Decision::Disabled
        } else {
            self.previous = Some(check());
            Decision::Poll
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Decision::*, Progress};
    use nv_win_abi::NvStatus;

    #[test]
    fn timeout_requires_a_fresh_pending_sample() {
        let mut wait = Progress::new(7);
        let mut checks = 0;
        for _ in 0..2 {
            assert_eq!(
                wait.observe(
                    0x8000_0007,
                    || true,
                    || {
                        checks += 1;
                        if checks == 1 {
                            NvStatus(0x10065)
                        } else {
                            NvStatus::TIMEOUT
                        }
                    }
                ),
                Poll
            );
        }
        // A late completion wins, but an equally late still-busy
        // sample must fail before another device or deadline check.
        let mut late = wait;
        assert_eq!(late.observe(7, || unreachable!(), || unreachable!()), Exit);
        assert_eq!(
            wait.observe(0x8000_0007, || unreachable!(), || unreachable!()),
            Timeout
        );
        assert_eq!(checks, 2);
    }

    #[test]
    fn no_deadline_or_state_reads_after_window_exit() {
        for progress in [0x8000_0001, 0xffff_ff73, 0] {
            let mut wait = Progress::new(0);
            assert_eq!(
                wait.observe(progress, || unreachable!(), || unreachable!()),
                Exit
            );
        }
        let mut wait = Progress::new(0);
        assert_eq!(
            wait.observe(0xffff_ff74, || false, || unreachable!()),
            Disabled
        );
    }
}
