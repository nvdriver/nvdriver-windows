//! Hardware queues (`DxgkDdiCreateHwQueue`, `DxgkDdiSubmitCommandToHwQueue`,
//! `DxgkDdiDestroyHwQueue`): the bookkeeping of the mode Dxgkrnl calls
//! hardware scheduling, issue #153.
//!
//! What is from the WDK contract (`d3dkmddi.h`, WDDM 2.4 and later):
//! a queue belongs to one context; every submission carries the queue's
//! progress fence value, which only grows; the driver reports progress by
//! making the fence hold the value of the last finished submission and
//! then raising `DXGK_INTERRUPT_MONITORED_FENCE_SIGNALED` for the node.
//!
//! What is this driver's own: the states that tie a queue to the engine
//! recovery of this driver. A queue whose channel cannot be released after
//! a hang is held (`Held`) until the firmware's recovery lets the channel
//! go, as a channel of the software path is; submissions to it are refused.
//!
//! NOT here, because the stock facts are not read yet (see the list in the
//! pull request of this module): which RM objects a queue owns, how the
//! progress fence is written, and the node list under hardware scheduling.
//! This module holds no channel identifier it could have invented: the
//! binding is an opaque value given by the caller.

use super::{hw_queue_wire::QueueRequest, monitored_fence::Mode};
use crate::rmapi;
use nv_win_abi::NvStatus;

/// Queues of all contexts of one adapter.
pub const CAPACITY: usize = 64;

/// Submissions of one queue that may be unfinished at a time. A further
/// one is refused until progress is reported.
pub const DEPTH: usize = 32;

/// A node ordinal that fits the mask of [`Table::nodes`].
pub const NODES: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Free = 0,
    /// Accepts submissions.
    Live = 1,
    /// Its channel could not be released after a hang. No submission is
    /// accepted; the entry stays until [`Table::release_held`].
    Held = 2,
    /// Destroyed by Dxgkrnl while `Held`: the handle is gone, the entry
    /// keeps the binding so that nothing reuses the channel behind it.
    Orphan = 3,
}

#[derive(Clone, Copy, Debug)]
struct Queue {
    state: State,
    direct: bool,
    handle: u32,
    context: u32,
    node: u32,
    /// What the caller bound the queue to (a channel of the context's
    /// group, when that part exists). Zero: not bound.
    binding: u32,
    /// Progress fence value of the last accepted submission.
    submitted: u64,
    /// Progress fence value reported as finished.
    completed: u64,
    /// Progress values of the accepted submissions not yet reported, in
    /// the order accepted (so ascending), in `pending[..in_flight]`.
    pending: [u64; DEPTH],
    in_flight: u32,
}

impl Queue {
    const EMPTY: Self = Self {
        state: State::Free,
        direct: false,
        handle: 0,
        context: 0,
        node: 0,
        binding: 0,
        submitted: 0,
        completed: 0,
        pending: [0; DEPTH],
        in_flight: 0,
    };
}

/// What the caller has to do after [`Table::destroy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destroyed {
    /// Nothing was pending; `binding` may be released.
    Idle { binding: u32 },
    /// Work was pending: stop `binding` before releasing it. The fence is
    /// not advanced (Dxgkrnl destroys the fence with the queue).
    Pending { binding: u32, unfinished: u32 },
    /// The queue was held and its channel is not released yet: the entry
    /// stays as an orphan and the binding must NOT be released now.
    Kept,
}

/// A value to store in a queue's progress fence, and the node to announce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub handle: u32,
    pub node: u32,
    pub value: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Table {
    queues: [Queue; CAPACITY],
    next_handle: u32,
    /// Counters for the admin report.
    pub created: u32,
    pub submissions: u64,
    pub refused: u32,
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    pub const fn new() -> Self {
        Self {
            queues: [Queue::EMPTY; CAPACITY],
            next_handle: 0,
            created: 0,
            submissions: 0,
            refused: 0,
        }
    }

    fn find(&mut self, handle: u32) -> Option<&mut Queue> {
        self.queues
            .iter_mut()
            .find(|q| matches!(q.state, State::Live | State::Held) && q.handle == handle)
    }

    /// `DxgkDdiCreateHwQueue`. Handles are never zero and are not reused
    /// while an entry with the same value exists.
    pub fn create(&mut self, context: u32, node: u32) -> Result<u32, NvStatus> {
        self.create_with_record(context, node, 0, None).map(|v| v.0)
    }

    /// 621.47 14191a3b0, queue +e24. The bit-8 list check and publication
    /// share the caller's state lock. An implicit mode-1 queue counts when
    /// checking a later bit-8 request but does not itself ask for the check.
    pub fn create_with_record(
        &mut self,
        context: u32,
        node: u32,
        class: u32,
        request: Option<&QueueRequest>,
    ) -> Result<(u32, Mode), NvStatus> {
        if node >= NODES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mode = match request {
            Some(r) if r.flags & 0x100 != 0 => {
                if rmapi::channel_engine(node, None) == Some(rmapi::ChannelEngine::Graphics)
                    && self.queues.iter().any(|q| {
                        q.context == context
                            && q.direct
                            && matches!(q.state, State::Live | State::Held)
                    })
                {
                    return Err(NvStatus::INSUFFICIENT_RESOURCES);
                }
                Mode::Graphics3D
            }
            Some(r) if r.flags & 0x200 != 0 => Mode::Compute,
            Some(_) => match rmapi::monitored_fence_mode(node) {
                Mode::Copy | Mode::Paging => Mode::Paging,
                _ => Mode::Unset,
            },
            None if class == 1 => Mode::Graphics3D,
            None => Mode::Unset,
        };
        let mut handle = self.next_handle;
        loop {
            handle = handle.wrapping_add(1);
            if handle != 0
                && !self
                    .queues
                    .iter()
                    .any(|q| q.state != State::Free && q.handle == handle)
            {
                break;
            }
        }
        let slot = self
            .queues
            .iter_mut()
            .find(|q| q.state == State::Free)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        *slot = Queue {
            state: State::Live,
            direct: mode == Mode::Graphics3D,
            handle,
            context,
            node,
            ..Queue::EMPTY
        };
        self.next_handle = handle;
        self.created = self.created.wrapping_add(1);
        Ok((handle, mode))
    }

    /// Ties a live queue to the caller's channel. Once only.
    pub fn bind(&mut self, handle: u32, binding: u32) -> NvStatus {
        if binding == 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        match self.find(handle) {
            Some(q) if q.state == State::Live && q.binding == 0 => {
                q.binding = binding;
                NvStatus::OK
            }
            Some(_) => NvStatus::STATE_IN_USE,
            None => NvStatus::OBJECT_NOT_FOUND,
        }
    }

    pub fn binding(&self, handle: u32) -> Option<u32> {
        self.queues
            .iter()
            .find(|q| matches!(q.state, State::Live | State::Held) && q.handle == handle)
            .map(|q| q.binding)
            .filter(|&b| b != 0)
    }

    pub fn state(&self, handle: u32) -> State {
        self.queues
            .iter()
            .find(|q| q.state != State::Free && q.state != State::Orphan && q.handle == handle)
            .map_or(State::Free, |q| q.state)
    }

    /// `DxgkDdiSubmitCommandToHwQueue`, before anything reaches the GPU.
    /// The progress value has to grow: an equal or smaller one would make
    /// the fence move backwards for Dxgkrnl. Returns the binding to submit
    /// on.
    pub fn accept(&mut self, handle: u32, progress: u64) -> Result<u32, NvStatus> {
        let refused = &mut self.refused;
        let Some(q) = self
            .queues
            .iter_mut()
            .find(|q| matches!(q.state, State::Live | State::Held) && q.handle == handle)
        else {
            *refused = refused.wrapping_add(1);
            return Err(NvStatus::OBJECT_NOT_FOUND);
        };
        let status = if q.state == State::Held {
            NvStatus::GPU_IS_LOST
        } else if q.binding == 0 {
            NvStatus::NOT_SUPPORTED
        } else if progress <= q.submitted {
            NvStatus::INVALID_ARGUMENT
        } else if q.in_flight as usize >= DEPTH {
            NvStatus::INSUFFICIENT_RESOURCES
        } else {
            q.submitted = progress;
            q.pending[q.in_flight as usize] = progress;
            q.in_flight += 1;
            self.submissions = self.submissions.wrapping_add(1);
            return Ok(q.binding);
        };
        *refused = refused.wrapping_add(1);
        Err(status)
    }

    /// The submission accepted with `progress` did not reach the GPU (the
    /// caller's submit failed after [`Table::accept`]). Only the newest one
    /// can be taken back; `previous` is the value before it.
    pub fn retract(&mut self, handle: u32, progress: u64, previous: u64) {
        if let Some(q) = self.find(handle)
            && q.submitted == progress
            && previous < progress
            && previous >= q.completed
            && q.in_flight != 0
            && q.pending[q.in_flight as usize - 1] == progress
        {
            q.submitted = previous;
            q.in_flight -= 1;
        }
    }

    pub fn submitted(&self, handle: u32) -> u64 {
        self.queues
            .iter()
            .find(|q| matches!(q.state, State::Live | State::Held) && q.handle == handle)
            .map_or(0, |q| q.submitted)
    }

    /// The GPU finished the submission accepted with `progress` on this
    /// queue, and with it every earlier one of the queue. The result is
    /// what to publish, or `None` when it tells Dxgkrnl nothing new: a
    /// value that is not one of the unfinished submissions (repeated,
    /// older, never submitted, or between two submitted values), or a
    /// queue that is gone.
    pub fn finished(&mut self, handle: u32, progress: u64) -> Option<Progress> {
        let q = self.find(handle)?;
        let live = q.in_flight as usize;
        let at = q.pending[..live].iter().position(|&v| v == progress)?;
        q.pending.copy_within(at + 1..live, 0);
        q.in_flight = (live - at - 1) as u32;
        q.completed = progress;
        Some(Progress {
            handle,
            node: q.node,
            value: progress,
        })
    }

    /// The value read at the queue's progress fence. With hardware
    /// queues the user-mode driver releases the fence itself, also with
    /// values between two submissions, so everything accepted up to
    /// `value` is finished. Returns how many submissions that settled.
    pub fn observed(&mut self, handle: u32, value: u64) -> u32 {
        let Some(q) = self.find(handle) else { return 0 };
        let live = q.in_flight as usize;
        let done = q.pending[..live]
            .iter()
            .take_while(|&&v| v <= value)
            .count();
        if done != 0 {
            q.completed = q.pending[done - 1];
            q.pending.copy_within(done..live, 0);
            q.in_flight = (live - done) as u32;
        }
        done as u32
    }

    pub fn in_flight(&self, handle: u32) -> u32 {
        self.queues
            .iter()
            .find(|q| matches!(q.state, State::Live | State::Held) && q.handle == handle)
            .map_or(0, |q| q.in_flight)
    }

    /// `DxgkDdiDestroyHwQueue`.
    pub fn destroy(&mut self, handle: u32) -> Result<Destroyed, NvStatus> {
        let q = self.find(handle).ok_or(NvStatus::OBJECT_NOT_FOUND)?;
        if q.state == State::Held && q.binding != 0 {
            q.state = State::Orphan;
            return Ok(Destroyed::Kept);
        }
        let (binding, unfinished) = (q.binding, q.in_flight);
        *q = Queue::EMPTY;
        Ok(if unfinished == 0 {
            Destroyed::Idle { binding }
        } else {
            Destroyed::Pending {
                binding,
                unfinished,
            }
        })
    }

    /// The engine of `node` was reset. Every queue of the node with work in
    /// flight loses it: the result lists, queue by queue, the last value
    /// submitted, which the caller reports as faulted. The queues stay
    /// live. Returns the number of entries written to `out`; a queue is
    /// only cleared when its entry fits, so a result equal to `out.len()`
    /// means: report these and call again.
    pub fn engine_reset(&mut self, node: u32, out: &mut [Progress]) -> usize {
        let mut n = 0;
        for q in &mut self.queues {
            if q.state == State::Live && q.node == node && q.in_flight != 0 {
                let Some(slot) = out.get_mut(n) else {
                    break;
                };
                *slot = Progress {
                    handle: q.handle,
                    node,
                    value: q.submitted,
                };
                n += 1;
                q.completed = q.submitted;
                q.in_flight = 0;
            }
        }
        n
    }

    /// The channel behind `binding` could not be released after a hang.
    /// The queue takes no more work and keeps its entry.
    pub fn hold(&mut self, binding: u32) -> bool {
        if binding == 0 {
            return false;
        }
        match self
            .queues
            .iter_mut()
            .find(|q| q.state == State::Live && q.binding == binding)
        {
            Some(q) => {
                q.state = State::Held;
                q.completed = q.submitted;
                q.in_flight = 0;
                true
            }
            None => false,
        }
    }

    /// The channel behind `binding` was released at last. A queue that
    /// Dxgkrnl still owns stays unusable (its channel is gone) until it is
    /// destroyed; an orphan's entry is freed. Returns whether an entry
    /// with this binding was held.
    pub fn release_held(&mut self, binding: u32) -> bool {
        if binding == 0 {
            return false;
        }
        match self
            .queues
            .iter_mut()
            .find(|q| matches!(q.state, State::Held | State::Orphan) && q.binding == binding)
        {
            Some(q) if q.state == State::Orphan => {
                *q = Queue::EMPTY;
                true
            }
            Some(q) => {
                // Still held for submissions, but nothing is kept alive.
                q.binding = 0;
                true
            }
            None => false,
        }
    }

    /// Every queue of a context that is being destroyed, as `destroy` would
    /// report them one by one. Dxgkrnl destroys the queues first; this is
    /// for the paths where it cannot (process termination, device removal).
    pub fn drop_context(&mut self, context: u32, mut each: impl FnMut(u32, Destroyed)) {
        for i in 0..CAPACITY {
            let q = self.queues[i];
            if matches!(q.state, State::Live | State::Held) && q.context == context {
                if let Ok(result) = self.destroy(q.handle) {
                    each(q.handle, result);
                }
            }
        }
    }

    /// Bit `n`: node `n` has a queue Dxgkrnl can submit to.
    pub fn nodes(&self) -> u32 {
        self.queues
            .iter()
            .filter(|q| q.state == State::Live)
            .fold(0, |mask, q| mask | 1 << q.node)
    }

    /// Entries in use, orphans included.
    pub fn in_use(&self) -> usize {
        self.queues
            .iter()
            .filter(|q| q.state != State::Free)
            .count()
    }
}

/// `DXGK_NODEMETADATA_FLAGS` bit 0, `ContextSchedulingSupported`
/// (`d3dkmddi.h`, WDDM 2.4): the node takes hardware queues.
pub const NODE_CONTEXT_SCHEDULING: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_nonzero_and_unique_across_wrap() {
        let mut t = Table::new();
        t.next_handle = u32::MAX - 1;
        let a = t.create(1, 0).unwrap();
        let b = t.create(1, 0).unwrap();
        let c = t.create(1, 0).unwrap();
        assert_eq!((a, b), (u32::MAX, 1));
        assert_eq!(c, 2);
        t.next_handle = u32::MAX - 1;
        // MAX and 1 are taken: the next ones skip them and zero.
        assert_eq!(t.create(1, 0).unwrap(), 3);
    }

    #[test]
    fn full_table_and_bad_node_are_refused() {
        let mut t = Table::new();
        assert_eq!(t.create(1, NODES), Err(NvStatus::INVALID_ARGUMENT));
        for _ in 0..CAPACITY {
            t.create(1, 3).unwrap();
        }
        assert_eq!(t.create(1, 3), Err(NvStatus::INSUFFICIENT_RESOURCES));
        assert_eq!(t.in_use(), CAPACITY);
    }

    #[test]
    fn a_fence_value_settles_everything_up_to_it() {
        let mut t = Table::new();
        let q = t.create(1, 0).unwrap();
        assert_eq!(t.bind(q, 5), NvStatus::OK);
        for v in [9, 11, 15] {
            t.accept(q, v).unwrap();
        }
        assert_eq!(t.observed(q, 8), 0);
        // 12 lies between two submissions: 9 and 11 are finished.
        assert_eq!(t.observed(q, 12), 2);
        assert_eq!(t.in_flight(q), 1);
        assert_eq!(t.observed(q, 12), 0);
        assert_eq!(t.observed(q, u64::MAX), 1);
        assert_eq!(t.in_flight(q), 0);
        assert_eq!(t.observed(77, 1), 0);
    }

    #[test]
    fn unbound_queue_takes_no_work() {
        let mut t = Table::new();
        let q = t.create(7, 0).unwrap();
        assert_eq!(t.accept(q, 1), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(t.bind(q, 0), NvStatus::INVALID_ARGUMENT);
        assert_eq!(t.bind(q, 0x44), NvStatus::OK);
        assert_eq!(t.bind(q, 0x45), NvStatus::STATE_IN_USE);
        assert_eq!(t.binding(q), Some(0x44));
        assert_eq!(t.accept(q, 1), Ok(0x44));
        assert_eq!(t.refused, 1);
    }

    #[test]
    fn progress_only_grows_and_reports_once() {
        let mut t = Table::new();
        let q = t.create(7, 3).unwrap();
        t.bind(q, 9);
        assert_eq!(t.accept(q, 0), Err(NvStatus::INVALID_ARGUMENT));
        for v in [5u64, 6, 9] {
            assert_eq!(t.accept(q, v), Ok(9));
        }
        assert_eq!(t.accept(q, 9), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(t.accept(q, 8), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(t.in_flight(q), 3);
        // A value never submitted, then real ones out of order.
        assert_eq!(t.finished(q, 10), None);
        // A value between two submitted ones was never submitted either.
        assert_eq!(t.finished(q, 7), None);
        assert_eq!(t.finished(q, 8), None);
        assert_eq!(t.in_flight(q), 3);
        assert_eq!(
            t.finished(q, 6),
            Some(Progress {
                handle: q,
                node: 3,
                value: 6
            })
        );
        assert_eq!(t.in_flight(q), 1);
        assert_eq!(t.finished(q, 5), None);
        assert_eq!(t.finished(q, 6), None);
        assert_eq!(t.finished(q, 9).unwrap().value, 9);
        assert_eq!(t.in_flight(q), 0);
        assert_eq!(t.submissions, 3);
    }

    #[test]
    fn depth_bounds_the_unfinished_work_of_a_queue() {
        let mut t = Table::new();
        let q = t.create(1, 0).unwrap();
        t.bind(q, 1);
        for v in 1..=DEPTH as u64 {
            assert_eq!(t.accept(q, v), Ok(1));
        }
        assert_eq!(
            t.accept(q, DEPTH as u64 + 1),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );
        assert_eq!(t.submitted(q), DEPTH as u64);
        // One report for the first half makes room for as many again.
        assert_eq!(t.finished(q, DEPTH as u64 / 2).unwrap().value, 16);
        assert_eq!(t.in_flight(q), DEPTH as u32 / 2);
        for v in 0..DEPTH as u64 / 2 {
            assert_eq!(t.accept(q, 100 + v), Ok(1));
        }
        assert_eq!(t.accept(q, 200), Err(NvStatus::INSUFFICIENT_RESOURCES));
        assert_eq!(
            t.finished(q, 100 + DEPTH as u64 / 2 - 1).unwrap().value,
            115
        );
        assert_eq!(t.in_flight(q), 0);
    }

    #[test]
    fn failed_submit_is_taken_back() {
        let mut t = Table::new();
        let q = t.create(1, 0).unwrap();
        t.bind(q, 1);
        t.accept(q, 4).unwrap();
        t.accept(q, 8).unwrap();
        t.retract(q, 4, 0); // not the newest
        assert_eq!(t.submitted(q), 8);
        t.retract(q, 8, 4);
        assert_eq!((t.submitted(q), t.in_flight(q)), (4, 1));
        assert_eq!(t.accept(q, 8), Ok(1));
    }

    #[test]
    fn destroy_reports_pending_work() {
        let mut t = Table::new();
        let a = t.create(1, 0).unwrap();
        let b = t.create(1, 0).unwrap();
        t.bind(a, 0x10);
        t.bind(b, 0x11);
        t.accept(b, 1).unwrap();
        t.accept(b, 2).unwrap();
        assert_eq!(t.destroy(a), Ok(Destroyed::Idle { binding: 0x10 }));
        assert_eq!(
            t.destroy(b),
            Ok(Destroyed::Pending {
                binding: 0x11,
                unfinished: 2
            })
        );
        assert_eq!(t.destroy(b), Err(NvStatus::OBJECT_NOT_FOUND));
        assert_eq!(t.finished(b, 1), None);
        assert_eq!(t.in_use(), 0);
        assert_eq!(t.nodes(), 0);
    }

    #[test]
    fn engine_reset_faults_only_that_node() {
        let mut t = Table::new();
        let a = t.create(1, 3).unwrap();
        let b = t.create(1, 4).unwrap();
        let idle = t.create(2, 3).unwrap();
        for (q, bind) in [(a, 1), (b, 2), (idle, 3)] {
            t.bind(q, bind);
        }
        t.accept(a, 11).unwrap();
        t.accept(a, 12).unwrap();
        t.accept(b, 21).unwrap();
        let mut out = [Progress {
            handle: 0,
            node: 0,
            value: 0,
        }; 4];
        assert_eq!(t.engine_reset(3, &mut out), 1);
        assert_eq!(
            out[0],
            Progress {
                handle: a,
                node: 3,
                value: 12
            }
        );
        assert_eq!(t.in_flight(a), 0);
        assert_eq!(t.in_flight(b), 1);
        // The queue goes on after the reset, above the faulted value.
        assert_eq!(t.accept(a, 12), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(t.accept(a, 13), Ok(1));
        // A late completion of faulted work is not reported twice.
        assert_eq!(t.finished(a, 11), None);
    }

    #[test]
    fn engine_reset_keeps_what_does_not_fit_for_the_next_call() {
        let mut t = Table::new();
        let a = t.create(1, 3).unwrap();
        let b = t.create(1, 3).unwrap();
        t.bind(a, 1);
        t.bind(b, 2);
        t.accept(a, 4).unwrap();
        t.accept(b, 7).unwrap();
        let mut one = [Progress {
            handle: 0,
            node: 0,
            value: 0,
        }];
        assert_eq!(t.engine_reset(3, &mut []), 0);
        assert_eq!((t.in_flight(a), t.in_flight(b)), (1, 1));
        assert_eq!(t.engine_reset(3, &mut one), 1);
        assert_eq!((one[0].handle, one[0].value), (a, 4));
        assert_eq!(t.in_flight(b), 1);
        assert_eq!(t.engine_reset(3, &mut one), 1);
        assert_eq!((one[0].handle, one[0].value), (b, 7));
        assert_eq!(t.engine_reset(3, &mut one), 0);
    }

    #[test]
    fn held_queue_refuses_work_and_outlives_destroy() {
        let mut t = Table::new();
        let q = t.create(1, 4).unwrap();
        t.bind(q, 0x30);
        t.accept(q, 1).unwrap();
        assert!(!t.hold(0x31));
        assert!(t.hold(0x30));
        assert_eq!(t.state(q), State::Held);
        assert_eq!(t.accept(q, 2), Err(NvStatus::GPU_IS_LOST));
        assert_eq!(t.nodes(), 0);
        assert_eq!(t.destroy(q), Ok(Destroyed::Kept));
        assert_eq!(t.state(q), State::Free);
        assert_eq!(t.in_use(), 1);
        // The entry is still there: a new queue cannot take the binding's slot
        // identity, and the release frees it.
        assert!(t.release_held(0x30));
        assert!(!t.release_held(0x30));
        assert_eq!(t.in_use(), 0);
    }

    #[test]
    fn released_before_destroy_stays_unusable_until_destroyed() {
        let mut t = Table::new();
        let q = t.create(1, 4).unwrap();
        t.bind(q, 0x30);
        t.hold(0x30);
        assert!(t.release_held(0x30));
        assert_eq!(t.state(q), State::Held);
        assert_eq!(t.accept(q, 5), Err(NvStatus::GPU_IS_LOST));
        // Nothing is bound any more, so nothing has to be kept.
        assert_eq!(t.destroy(q), Ok(Destroyed::Idle { binding: 0 }));
        assert_eq!(t.in_use(), 0);
    }

    #[test]
    fn dropping_a_context_destroys_its_queues_only() {
        let mut t = Table::new();
        let a = t.create(1, 0).unwrap();
        let b = t.create(1, 0).unwrap();
        let c = t.create(2, 0).unwrap();
        t.bind(a, 1);
        t.bind(b, 2);
        t.accept(b, 1).unwrap();
        t.hold(1);
        let mut seen = [(0u32, Destroyed::Kept); 2];
        let mut n = 0;
        t.drop_context(1, |h, d| {
            seen[n] = (h, d);
            n += 1;
        });
        assert_eq!(n, 2);
        assert_eq!(seen[0], (a, Destroyed::Kept));
        assert_eq!(
            seen[1],
            (
                b,
                Destroyed::Pending {
                    binding: 2,
                    unfinished: 1
                }
            )
        );
        assert_eq!(t.state(c), State::Live);
        assert_eq!(t.nodes(), 1);
    }
}
