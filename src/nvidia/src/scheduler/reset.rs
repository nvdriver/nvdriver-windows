//! Synchronized ResetEngine record processing. The 621.01 adapter
//! performs group recovery *after* this callback. Neither a transition
//! here nor LastAbortedFenceId proves that a GPU semaphore advanced.
use super::{SubmissionRecord, ABORTED, REJECTED};

pub const UNSUPPORTED: u32 = 0xc000_00bb;
pub const FAILED: u32 = 0xc000_0001;
pub const MAX_ABORTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worker {
    /// 140e36d00, selected with capability bit 2dh clear.
    Sequence,
    /// 140e37340, selected with capability bit 2dh set.
    Fence,
}

#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub adapter_flags: u8,
    pub enable_kernel_reset: u8,
    pub descriptor_flags: u32,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct State {
    pub submitted: u32,
    pub processed: u32,
    pub cleaned: u32,
    pub last_sequence: u32,
    pub issued_fence: u32,
    pub fence: u32,
    pub cleanup_fence: u32,
    pub first_sequence: u32,
    pub alternate_fence: u32,
    pub alternate_pending: bool,
    pub outstanding: u32,
}

/// Events for the real manager predicates and the optional +d0 dispatch.
/// The caller owns the ring and any channel lifetime guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Channel,
    Exclusion,
    ClearAlternate,
    Cancel {
        sequence: u32,
        range: bool,
        endpoint: bool,
    },
}

/// Scratch belonging to one 140df5550 invocation. Aborted sequence IDs
/// are written during the scan. Only the published prefix is valid for
/// subsequent cleanup.
#[derive(Default)]
pub struct Outcome {
    pub status: u32,
    pub post_failure: bool,
    pub aborted: u32,
    pub selected: Option<u32>,
    pub channel: u32,
    pub count: usize,
    pub sequences: [u32; MAX_ABORTS],
}

impl Outcome {
    /// 140e56275..56427. Entry failure, callback failure and a
    /// post-callback failure have different mutation boundaries.
    pub fn dispatch_status(&self, sync: i32, callback: bool) -> u32 {
        if sync < 0 {
            FAILED
        } else if !callback {
            self.status
        } else if self.post_failure {
            FAILED
        } else {
            0
        }
    }
}

impl State {
    pub const EMPTY: Self = Self {
        submitted: 0,
        processed: 0,
        cleaned: 0,
        last_sequence: 0,
        issued_fence: 0,
        fence: 0,
        cleanup_fence: 0,
        first_sequence: 0,
        alternate_fence: 0,
        alternate_pending: false,
        outstanding: 0,
    };

    pub fn idle(&self, worker: Worker) -> bool {
        match worker {
            Worker::Sequence => self.processed == self.submitted,
            Worker::Fence => self.fence == self.issued_fence,
        }
    }

    /// Execute the selected synchronized operation. The caller serializes
    /// state and record storage and applies the request acknowledgement
    /// only on a true return. No synthetic device writes.
    pub fn reset(
        &mut self,
        worker: Worker,
        policy: Policy,
        records: &mut [SubmissionRecord],
        out: &mut Outcome,
        mut event: impl FnMut(Event),
    ) -> bool {
        out.status = FAILED;
        out.post_failure = false;
        out.count = 0;
        out.selected = None;
        out.channel = 0;
        let depth = records.len();
        if depth == 0 {
            return false;
        }
        // When every pending record was rejected before issue (no channel),
        // the fence worker selects nothing and the outcome would carry the
        // previous `fence` as the last aborted fence. dxgkrnl rejects that
        // value (bugcheck 0x119, subtype 0xA, invalid aborted fence). This
        // must precede the fence-idle shortcut: rejected work never issues,
        // so `fence == issued_fence` holds on a fresh or drained lane. Leave
        // the records untouched and report the engine reset as unsupported,
        // so the adapter-wide reset handles them.
        if worker == Worker::Fence {
            let first = self.processed.wrapping_add(1);
            let pending = self.submitted.wrapping_sub(self.processed) as usize;
            if pending != 0
                && pending <= depth
                && (0..pending).all(|delta| {
                    let seq = first.wrapping_add(delta as u32);
                    records[seq as usize % depth].flags & REJECTED != 0
                })
            {
                out.status = UNSUPPORTED;
                return false;
            }
        }
        if !self.idle(worker) {
            let first = self.processed.wrapping_add(1);
            let start = match worker {
                Worker::Sequence => first,
                Worker::Fence => {
                    let next = self.last_sequence.wrapping_add(1);
                    if (next.wrapping_sub(self.first_sequence) as i32) >= 0 {
                        next
                    } else {
                        self.first_sequence
                    }
                }
            };
            let pending = self.submitted.wrapping_sub(self.processed) as usize;
            let span = (self.submitted.wrapping_sub(start) as i32 as i64 + 1).max(0) as usize;
            // The caller owns 32 output slots. Do not mutate records if
            // the interval could alias live storage or overrun the list.
            if pending > depth
                || span > depth
                || span > MAX_ABORTS
                || (worker == Worker::Sequence && pending == 0)
            {
                return false;
            }
            for delta in 0..pending {
                let seq = first.wrapping_add(delta as u32);
                let r = &records[seq as usize % depth];
                if r.issue_ticks == 0 && r.flags & REJECTED == 0 {
                    out.status = UNSUPPORTED;
                    return false;
                }
                if delta == 0 && (r.ordinary_channel() || (r.context != 0 && r.context_mode == 0)) {
                    out.post_failure = r.private_kind == 0;
                    if policy.adapter_flags & 0x80 == 0 && policy.enable_kernel_reset == 0 {
                        out.status = UNSUPPORTED;
                        return false;
                    }
                }
            }
            let mut chosen = self.last_sequence;
            let mut count = 0;
            for delta in 0..span {
                let seq = start.wrapping_add(delta as u32);
                let r = &mut records[seq as usize % depth];
                if worker == Worker::Fence && r.sequence != seq {
                    continue;
                }
                r.flags |= ABORTED;
                let mut selected = false;
                let mut cancel = false;
                let mut append = true;
                if worker == Worker::Fence
                    && self.alternate_pending
                    && r.flags & 1 != 0
                    && r.fence == self.alternate_fence
                {
                    self.alternate_pending = false;
                    event(Event::ClearAlternate);
                    selected = true;
                } else {
                    event(Event::Channel);
                    if r.channel != 0 && r.flags & REJECTED == 0 {
                        event(Event::Exclusion);
                        if r.ordinary_channel() && r.flags & 0x40 == 0 {
                            append = worker == Worker::Fence;
                        } else if seq == first || (worker == Worker::Fence && r.flags & 0x200 != 0)
                        {
                            selected = true;
                        } else {
                            cancel =
                                worker == Worker::Sequence || (seq.wrapping_sub(first) as i32) >= 0;
                        }
                    }
                }
                if append {
                    out.sequences[count] = seq;
                    count += 1;
                }
                if selected {
                    out.selected = Some(seq);
                    out.channel = r.channel;
                    if r.flags & REJECTED == 0 {
                        chosen = seq;
                    }
                } else if cancel {
                    let endpoint = r.flags & 4 != 0;
                    event(Event::Cancel {
                        sequence: seq,
                        range: policy.descriptor_flags & 4 != 0 || !endpoint,
                        endpoint,
                    });
                }
            }
            match worker {
                Worker::Sequence => {
                    let r = &records[first as usize % depth];
                    if r.flags & 0x204 != 4 {
                        self.fence = r.fence;
                        self.cleanup_fence = r.fence;
                    }
                    out.count = count;
                    self.processed = self.submitted;
                }
                Worker::Fence => {
                    let r = &records[chosen as usize % depth];
                    if chosen != self.last_sequence && r.sequence == chosen {
                        self.fence = r.fence;
                        self.cleanup_fence = r.fence;
                        self.last_sequence = chosen;
                        out.count = count;
                        self.processed = self.submitted;
                    }
                }
            }
        }
        self.cleaned = self.submitted;
        self.outstanding = 0;
        out.aborted = self.fence;
        out.status = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Ring = [SubmissionRecord; 32];
    fn fixture(start: u32, count: u32) -> (State, Ring, Outcome) {
        let mut records = [SubmissionRecord::new(0, 0, 0, false); 32];
        for j in 0..=count.min(31) {
            let seq = start.wrapping_add(j);
            let mut r = SubmissionRecord::new(seq, 48 + j, 3, true);
            r.channel = 7;
            r.channel_flags = 4;
            r.context_mode = 1;
            r.issue_ticks = 8;
            records[seq as usize % 32] = r;
        }
        (
            State {
                submitted: start.wrapping_add(count),
                processed: start,
                cleaned: start.wrapping_sub(1),
                last_sequence: start,
                issued_fence: 48 + count,
                fence: 48,
                cleanup_fence: 47,
                first_sequence: start.wrapping_add(1),
                outstanding: count,
                ..Default::default()
            },
            records,
            Outcome {
                aborted: 0xa5a5a5a5,
                ..Default::default()
            },
        )
    }
    #[test]
    fn unissued_packet_has_different_early_exits() {
        let (mut s, mut r, mut o) = fixture(0, 1);
        s.issued_fence = 48;
        r[1].issue_ticks = 0;
        let before = s;
        let reject = |_| panic!("no record dispatch expected");
        assert!(!s.reset(Worker::Sequence, Policy::default(), &mut r, &mut o, reject));
        assert_eq!((o.status, o.aborted, s), (UNSUPPORTED, 0xa5a5a5a5, before));
        assert_eq!(o.dispatch_status(0, false), UNSUPPORTED);
        assert_eq!(o.dispatch_status(-1, false), FAILED);
        assert!(s.reset(Worker::Fence, Policy::default(), &mut r, &mut o, reject));
        assert_eq!(
            (o.status, o.aborted, s.processed, s.cleaned, s.outstanding),
            (0, 48, 0, 1, 0)
        );
        assert_eq!(r[1].flags, 0);
    }
    #[test]
    fn rejected_only_work_refuses_even_when_the_fence_looks_idle() {
        // Rejected submissions never call begin_issue, so issued_fence
        // stays at fence and the fence-idle shortcut would report success
        // with the previous fence as the last aborted one.
        let (mut s, mut r, mut o) = fixture(0, 2);
        for rec in &mut r[1..=2] {
            rec.flags = REJECTED;
            rec.issue_ticks = 0;
        }
        s.issued_fence = s.fence;
        assert!(s.idle(Worker::Fence));
        let before = s;
        let reject = |_| panic!("no record dispatch expected");
        assert!(!s.reset(Worker::Fence, Policy::default(), &mut r, &mut o, reject));
        assert_eq!((o.status, s), (UNSUPPORTED, before));
        // Nothing pending: the idle shortcut still succeeds.
        let (mut idle, mut r2, mut o2) = fixture(0, 0);
        idle.issued_fence = idle.fence;
        assert!(idle.reset(Worker::Fence, Policy::default(), &mut r2, &mut o2, |_| {}));
        assert_eq!((o2.status, o2.aborted), (0, idle.fence));
    }
    #[test]
    fn fence_worker_refuses_when_every_pending_record_was_rejected() {
        let (mut s, mut r, mut o) = fixture(0, 2);
        for rec in &mut r[1..=2] {
            rec.flags = REJECTED;
            rec.issue_ticks = 0;
        }
        let before = s;
        let snapshot = r;
        let reject = |_| panic!("no record dispatch expected");
        assert!(!s.reset(Worker::Fence, Policy::default(), &mut r, &mut o, reject));
        assert_eq!((o.status, s), (UNSUPPORTED, before));
        assert_eq!(o.dispatch_status(0, false), UNSUPPORTED);
        assert!(r
            .iter()
            .zip(snapshot.iter())
            .all(|(a, b)| a.flags == b.flags));
        // One issued record among them keeps the existing behaviour.
        r[2].flags = 0;
        r[2].issue_ticks = 8;
        assert!(s.reset(Worker::Fence, Policy::default(), &mut r, &mut o, |_| {}));
        assert_eq!(o.status, 0);
    }
    #[test]
    fn preflight_must_finish_before_abort_mutations() {
        for worker in [Worker::Sequence, Worker::Fence] {
            let (mut s, mut r, mut o) = fixture(u32::MAX - 1, 3);
            r[1].issue_ticks = 0;
            let before = s;
            assert!(!s.reset(worker, Policy::default(), &mut r, &mut o, |_| panic!()));
            assert_eq!(
                (s, o.status, r[31].flags, r[0].flags, r[1].flags),
                (before, UNSUPPORTED, 0, 0, 0)
            );
            r[1].flags = REJECTED;
            assert!(s.reset(worker, Policy::default(), &mut r, &mut o, |_| {}));
            assert_eq!((o.count, o.aborted, s.processed, s.cleaned), (3, 49, 1, 1));
            assert_eq!(&o.sequences[..3], &[u32::MAX, 0, 1]);
            assert_eq!(r[1].flags, REJECTED | ABORTED);
        }
    }
    #[test]
    fn configuration_gates_and_late_failure_have_distinct_effects() {
        for worker in [Worker::Sequence, Worker::Fence] {
            for (adapter_flags, enable_kernel_reset) in [(0, 0), (0x80, 0), (0, 3)] {
                let (mut s, mut r, mut o) = fixture(0, 1);
                r[1].channel_flags = 0;
                r[1].private_kind = 0;
                let policy = Policy {
                    adapter_flags,
                    enable_kernel_reset,
                    ..Default::default()
                };
                let ok = s.reset(worker, policy, &mut r, &mut o, |_| {});
                if adapter_flags == 0 && enable_kernel_reset == 0 {
                    assert!(!ok);
                    assert_eq!(
                        (s.processed, r[1].flags, o.dispatch_status(0, ok)),
                        (0, 0, UNSUPPORTED)
                    );
                } else {
                    assert!(ok);
                    assert_eq!(
                        (o.count, r[1].flags, o.dispatch_status(0, ok)),
                        (0, ABORTED, FAILED)
                    );
                    assert_eq!(
                        (o.aborted, s.processed),
                        if worker == Worker::Sequence {
                            (49, 1)
                        } else {
                            (48, 0)
                        }
                    );
                }
            }
        }
    }
    #[test]
    fn later_channel_cancellation_preserves_the_dispatch_order() {
        let (mut s, mut r, mut o) = fixture(0, 3);
        r[2].flags = 4;
        let mut events = [Event::Channel; 8];
        let mut i = 0;
        assert!(
            s.reset(Worker::Sequence, Policy::default(), &mut r, &mut o, |e| {
                events[i] = e;
                i += 1;
            })
        );
        assert_eq!((i, o.selected), (8, Some(1)));
        assert_eq!(
            events,
            [
                Event::Channel,
                Event::Exclusion,
                Event::Channel,
                Event::Exclusion,
                Event::Cancel {
                    sequence: 2,
                    range: false,
                    endpoint: true
                },
                Event::Channel,
                Event::Exclusion,
                Event::Cancel {
                    sequence: 3,
                    range: true,
                    endpoint: false
                },
            ]
        );
    }
    #[test]
    fn alternate_selection_skips_reused_slots_and_clears_only_the_matched_request() {
        let (mut s, mut r, mut o) = fixture(0, 3);
        s.alternate_fence = 51;
        s.alternate_pending = true;
        r[2].sequence = 34;
        r[3].flags = 1;
        let mut cleared = 0;
        assert!(
            s.reset(Worker::Fence, Policy::default(), &mut r, &mut o, |e| {
                cleared += u32::from(e == Event::ClearAlternate)
            })
        );
        assert_eq!(
            (o.selected, o.aborted, o.count, s.last_sequence, cleared),
            (Some(3), 51, 2, 3, 1)
        );
        assert_eq!((&o.sequences[..2], r[2].flags), (&[1, 3][..], 0));
        assert!(!s.alternate_pending);
    }
    #[test]
    fn malformed_spans_fail_without_reusing_live_records() {
        for worker in [Worker::Sequence, Worker::Fence] {
            let (mut s, mut r, mut o) = fixture(0, 33);
            let before = s;
            assert!(!s.reset(worker, Policy::default(), &mut r, &mut o, |_| panic!()));
            assert_eq!((s, r[1].flags, o.status), (before, 0, FAILED));
        }
    }
}
