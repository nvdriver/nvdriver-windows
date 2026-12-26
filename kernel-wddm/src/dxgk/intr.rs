//! Non-stall interrupt service for completion (issue #153), behind
//! `Trial\IntrCompletion` until proven.
//!
//! Registers, 621.47 (read, static): the CPU interrupt tree of the VF block
//! at `B80000h`. `LEAF(i)` `+1000h+4i` (write 1 to clear, 1403384d0 /
//! 140338630), `LEAF_EN_SET(i)` `+1200h+4i` (1403385f0), `LEAF_EN_CLEAR(i)`
//! `+1400h+4i` (1403385b0), `TOP` `+1600h` (140338560), `TOP_EN_SET`
//! `+1608h` (1403386c0), `TOP_EN_CLEAR` `+1610h` (140338670). Subtree 0
//! (top bit 0, leaves 0 and 1) carries the non-stall vectors.
//!
//! Stock's cycle for that subtree (1400f1280 -> 140172480 -> 140171e40, then
//! 140138470 -> 140137870; measured in the BAR0 trace of 2026-12-24): read
//! `TOP`; pending = `LEAF(0) & LEAF_EN_SET(0)`; write the pending bits back
//! to `LEAF(0)` before any notification; notify; then `TOP_EN_CLEAR` and
//! `TOP_EN_SET` with the subtree mask as the last writes of the routine.
//! Stock's start (140137990) clears every leaf enable and sets one bit per
//! vector of the table; its measured `LEAF_EN_SET(0)` is `0000FFFFh` and
//! `LEAF_EN_SET(1)` is 0.
//!
//! Not as stock: stock clears one vector per write and calls the Dxgkrnl
//! notification from the interrupt routine with a node and an engine (its
//! hardware queues). This driver does the same for the nodes in `hw_nodes`,
//! which is empty until a node has hardware queues. For every other node it
//! reports a fence per submission, so the interrupt wakes the completion
//! thread, which reads the channel semaphores as before. Stall subtrees and
//! leaves 2..15 stay disabled: nothing here services them.
//!
//! The switch (`MODE`) and the diagnostic counters belong to the driver:
//! one registry value, one report. Everything an interrupt, a wake or a
//! stop acts on is a `State` in the adapter context, so one adapter's
//! stop cannot silence another adapter's interrupt routine and a wake
//! reaches only that adapter's completion thread.
//!
//! Stock's stop (read, static): the interrupt object's unload slot
//! 140137d60, reached from `DxgkDdiStopDevice` through the state unload
//! 14012b0f0, writes `TOP_EN_CLEAR` words 0 and 1 with `FFFFFFFFh` and then
//! `LEAF_EN_CLEAR(i)` with `FFFFFFFFh` for all 10h leaves; it acknowledges
//! nothing. It runs under the RM locks after the adapter's DPC was removed
//! from its queue; no interrupt lock was seen on that path. Not as stock:
//! this driver withdraws only what it set (subtree 0 and leaf 0, the leaf
//! last as in stock) and does take the interrupt lock.
//!
//! Enable, re-arm and mask are run by the adapter under the interrupt
//! lock (`DxgkCbSynchronizeExecution`): the interrupt routine ends with
//! `TOP_EN_SET`, so a mask that is not serialized with it can be undone.
use crate::nt::{
    KEvent, KeInitializeEvent, KeQueryPerformanceCounter, KeReadStateEvent, KeSetEvent,
    KeWaitForSingleObject,
};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use nv_win_core::gpu::intr_table::{VectorNodes, VECTORS};
use nv_win_core::gpu::MmioAccess;

const LEAF: u32 = 0x00b8_1000;
const LEAF_EN_SET: u32 = 0x00b8_1200;
const LEAF_EN_CLEAR: u32 = 0x00b8_1400;
const TOP: u32 = 0x00b8_1600;
const TOP_EN_SET: u32 = 0x00b8_1608;
const TOP_EN_CLEAR: u32 = 0x00b8_1610;
/// 14001bb20 (interrupt object slot +1F0h): the tree has 10h leaves on this chip.
const LEAVES: u32 = 16;
/// Stock's measured enable of leaf 0: non-stall vectors 0..15.
const NONSTALL_VECTORS: u32 = (1 << VECTORS) - 1;
const NONSTALL_SUBTREE: u32 = 1;

/// `Trial\IntrCompletion` at device start. Bit 0: the completion thread
/// waits for the interrupt instead of polling. Bit 1: it also waits while
/// the paging channel has work outstanding (the copy engine's launch asks
/// for a non-blocking interrupt, `LAUNCH_DMA` 4Ch). Bit 3 (experiment): the
/// thread runs at priority 16 while it waits. Bits 8..15 (experiment): the
/// thread polls for that many units of 10 us before each wait.
pub(crate) static MODE: AtomicU32 = AtomicU32::new(0);

/// Diagnostic counters, read by `IOCTL_NV_ADMIN_TRIAL`.
pub(crate) const COUNTERS: usize = 36;
pub(crate) static COUNT: [AtomicU32; COUNTERS] = [const { AtomicU32::new(0) }; COUNTERS];
/// Interrupts taken with a pending enabled non-stall vector.
pub(crate) const C_ISR: usize = 0;
/// Deferred calls that woke the thread.
pub(crate) const C_DPC: usize = 1;
/// Waits of the thread that ended with the event.
pub(crate) const C_WOKEN: usize = 2;
/// Waits that ended with the timeout.
pub(crate) const C_TIMEOUT: usize = 3;
/// Timeouts after which a fence was found complete: a completion that no
/// interrupt announced in time.
pub(crate) const C_LATE: usize = 4;
/// Enables found cleared and written again.
pub(crate) const C_REENABLE: usize = 5;
/// Passes that polled instead of waiting.
pub(crate) const C_POLLED: usize = 6;
/// Interrupts whose top bit was set with no enabled vector pending.
pub(crate) const C_EMPTY: usize = 7;
/// Why a pass asked for another poll (`need_poll`), one counter each.
pub(crate) const C_WHY: usize = 8;
/// The channel scan found the device guard held.
pub(crate) const WHY_SCAN_GUARD: usize = 0;
/// The dispatch mutex was held.
pub(crate) const WHY_DISPATCH: usize = 1;
/// The paging channel has a record outstanding.
pub(crate) const WHY_PAGING: usize = 2;
/// Retirement found the device guard held.
pub(crate) const WHY_RETIRE_GUARD: usize = 3;
/// The submission queue was not empty after the pass.
pub(crate) const WHY_QUEUE: usize = 4;
/// Dispatch of a queued submission found the device guard held.
pub(crate) const WHY_QUEUE_GUARD: usize = 7;
/// Releases of the device guard that woke the thread.
pub(crate) const C_GUARD_WAKE: usize = 13;
/// Passes that waited for the guard instead of polling.
pub(crate) const C_GUARD_WAIT: usize = 14;

/// Wake latency probes, in 100 ns units (performance-counter ticks
/// converted with the counter's frequency): for the deferred call and for the return of a submission routine, the
/// number of wakes, the sum and the largest time from the request to the
/// start of the thread's next pass.
pub(crate) const C_LAT_DPC: usize = 16;
pub(crate) const C_LAT_SUBMIT: usize = 19;
/// Waits that the poll window (mode bits 8..15) made unnecessary.
pub(crate) const C_SPIN_HIT: usize = 22;
/// Late completions (`C_LATE`) by the node of each channel whose fence the
/// pass after the timeout found advanced: eight counters, nodes 0..7.
pub(crate) const C_LATE_NODE: usize = 24;
/// Time the waits that ended late really took, 100 ns units: sum, largest.
pub(crate) const C_LATE_WAIT: usize = 32;
/// The performance counter's frequency in Hz as the kernel reports it
/// (low word; 0 until the first reading), then the high word.
pub(crate) const C_FREQUENCY: usize = 34;

const HZ_100NS: u64 = 10_000_000;
/// The counter's frequency; constant from boot. 0 until first read.
static FREQUENCY: AtomicU64 = AtomicU64::new(0);

/// The performance counter and its frequency.
fn ticks() -> (u64, u64) {
    let mut hz = FREQUENCY.load(Ordering::Relaxed);
    if hz != 0 {
        // SAFETY: callable at any IRQL; no frequency requested.
        return (
            unsafe { KeQueryPerformanceCounter(core::ptr::null_mut()) as u64 },
            hz,
        );
    }
    let mut reported = 0i64;
    // SAFETY: callable at any IRQL; `reported` is a resident local.
    let now = unsafe { KeQueryPerformanceCounter(&mut reported) as u64 };
    hz = reported.max(0) as u64;
    FREQUENCY.store(hz, Ordering::Relaxed);
    COUNT[C_FREQUENCY].store(hz as u32, Ordering::Relaxed);
    COUNT[C_FREQUENCY + 1].store((hz >> 32) as u32, Ordering::Relaxed);
    (now, hz)
}

/// Counter ticks at `hz` as 100 ns units, rounded down. A frequency of 0
/// (not reported) is taken as 10 MHz.
pub(crate) fn to_100ns(ticks: u64, hz: u64) -> u64 {
    if hz == 0 || hz == HZ_100NS {
        return ticks;
    }
    (ticks / hz)
        .saturating_mul(HZ_100NS)
        .saturating_add((ticks % hz).saturating_mul(HZ_100NS) / hz)
}

/// 100 ns units as counter ticks at `hz`, rounded up.
pub(crate) fn from_100ns(units: u64, hz: u64) -> u64 {
    if hz == 0 || hz == HZ_100NS {
        return units;
    }
    (units / HZ_100NS)
        .saturating_mul(hz)
        .saturating_add((units % HZ_100NS).saturating_mul(hz).div_ceil(HZ_100NS))
}

fn elapsed_100ns(from: u64, to: u64, hz: u64) -> u32 {
    to_100ns(to.saturating_sub(from), hz).min(u64::from(u32::MAX)) as u32
}

pub(crate) fn high_priority() -> bool {
    MODE.load(Ordering::Relaxed) & 9 == 9
}

pub(crate) fn on() -> bool {
    MODE.load(Ordering::Relaxed) & 1 != 0
}

pub(crate) fn paging_waits() -> bool {
    MODE.load(Ordering::Relaxed) & 2 != 0
}

#[inline]
pub(crate) fn count(i: usize) {
    COUNT[i].fetch_add(1, Ordering::Relaxed);
}

/// One adapter's interrupt state. Zero-valid in the cleared adapter
/// allocation; the event must not move once initialized.
pub(crate) struct State {
    /// The enables of the non-stall subtree are written. Changes only in
    /// `enable` and `mask`, which the adapter runs under the interrupt lock.
    live: AtomicBool,
    /// The device is stopping: no `enable` or `rearm` writes an enable
    /// until the next start.
    closed: AtomicBool,
    /// The completion thread has asked for the enables in this start, so
    /// the interrupt is connected and a stop has a tree to mask.
    armed: AtomicBool,
    fired: AtomicU32,
    poll: AtomicBool,
    /// The completion thread found the device guard held and will wait
    /// for its release instead of spinning.
    guard_wanted: AtomicBool,
    wake: UnsafeCell<KEvent>,
    wake_ready: AtomicBool,
    advanced_nodes: AtomicU32,
    /// Length of the thread's last wait, 100 ns units.
    waited: AtomicU32,
    asked_dpc: AtomicU64,
    asked_submit: AtomicU64,
    /// The completion thread is in, or about to enter, its idle wait
    /// while completion is by polling.
    idle: AtomicBool,
    /// Submission routines that have returned. The completion thread
    /// reads it before a pass and again after it raised `idle`, so work
    /// issued directly (not through the queue) between its fence scan and
    /// its wait is not slept through.
    submits: AtomicU32,
    /// The nodes behind each enabled vector, from GSP-RM's table. Written
    /// at device start, before the enables.
    vector_nodes: [AtomicU32; VECTORS],
    /// Nodes with hardware queues: their completions are announced from
    /// the interrupt routine.
    hw_nodes: AtomicU32,
}

// SAFETY: atomics, and a dispatcher object whose users the kernel
// serializes.
unsafe impl Sync for State {}

impl State {
    #[cfg(test)]
    pub(crate) const fn new() -> Self {
        Self {
            live: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            armed: AtomicBool::new(false),
            fired: AtomicU32::new(0),
            poll: AtomicBool::new(false),
            guard_wanted: AtomicBool::new(false),
            wake: UnsafeCell::new(KEvent::zeroed()),
            wake_ready: AtomicBool::new(false),
            advanced_nodes: AtomicU32::new(0),
            waited: AtomicU32::new(0),
            asked_dpc: AtomicU64::new(0),
            asked_submit: AtomicU64::new(0),
            idle: AtomicBool::new(false),
            submits: AtomicU32::new(0),
            vector_nodes: [const { AtomicU32::new(0) }; VECTORS],
            hw_nodes: AtomicU32::new(0),
        }
    }

    /// Device start, before the completion thread exists.
    ///
    /// # Safety
    /// PASSIVE_LEVEL; `self` stays where it is until the adapter is freed.
    pub(crate) unsafe fn open(&self) {
        if !self.wake_ready.load(Ordering::Acquire) {
            // SynchronizationEvent, not signalled. Once per adapter: a
            // thread of an earlier start that could not be joined may
            // still wait on it.
            unsafe { KeInitializeEvent(self.wake.get(), 1, 0) };
            self.wake_ready.store(true, Ordering::Release);
        }
        self.fired.store(0, Ordering::Relaxed);
        self.poll.store(false, Ordering::Relaxed);
        self.guard_wanted.store(false, Ordering::Relaxed);
        // The table and the queues belong to one start of GSP-RM.
        self.hw_nodes.store(0, Ordering::Release);
        self.map_vectors(&[0; VECTORS]);
        self.armed.store(false, Ordering::SeqCst);
        self.closed.store(false, Ordering::SeqCst);
    }

    /// Device start, after `open` and before the completion thread exists.
    pub(crate) fn map_vectors(&self, nodes: &VectorNodes) {
        for (slot, &mask) in self.vector_nodes.iter().zip(nodes) {
            slot.store(mask, Ordering::Release);
        }
    }

    /// The nodes in `nodes` have hardware queues from here on, the others
    /// have none. Refused as a whole when one of them has no enabled vector:
    /// Dxgkrnl would wait for a notification that cannot come.
    /// Before opting in, verify job completion actually raises the vector on
    /// this GPU. The table alone cannot rule out a silent engine.
    pub(crate) fn set_hw_nodes(&self, nodes: u32) -> bool {
        let reachable = self
            .vector_nodes
            .iter()
            .fold(0, |all, slot| all | slot.load(Ordering::Acquire));
        if nodes & !reachable != 0 {
            return false;
        }
        self.hw_nodes.store(nodes, Ordering::Release);
        true
    }

    /// Some node has hardware queues. Their completion is announced only by
    /// the interrupt, so it then stays in use whatever `Trial\IntrCompletion`
    /// is changed to while the adapter runs.
    pub(crate) fn has_hw_queues(&self) -> bool {
        self.hw_nodes.load(Ordering::Acquire) != 0
    }

    /// Whether `set_hw_nodes` marked `node` since the last `open`.
    pub(crate) fn has_hw_node(&self, node: u32) -> bool {
        let bit = 1u32.checked_shl(node).unwrap_or(0);
        self.hw_nodes.load(Ordering::Acquire) & bit != 0
    }

    /// The nodes to announce for the pending vectors.
    fn announced(&self, pending: u32) -> u32 {
        let hw = self.hw_nodes.load(Ordering::Acquire);
        if hw == 0 {
            return 0;
        }
        self.vector_nodes
            .iter()
            .enumerate()
            .filter(|&(vector, _)| pending & (1 << vector) != 0)
            .fold(0, |all, (_, slot)| all | slot.load(Ordering::Acquire))
            & hw
    }

    /// The completion thread is about to ask for the enables. Published
    /// before `enable` reads `closed`, as `close` publishes `closed` before
    /// the stop reads this: one of the two sees the other, so either the
    /// stop masks after the enable or the enable is refused.
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    /// Device stop: no enable from here on. Returns whether a tree may be
    /// enabled, in which case the caller runs `mask` under the interrupt
    /// lock and then `disarm`.
    pub(crate) fn close(&self) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        self.armed.load(Ordering::SeqCst)
    }

    pub(crate) fn disarm(&self) {
        self.armed.store(false, Ordering::SeqCst);
    }

    pub(crate) fn live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Start of the tree as 140137990 orders it, for the non-stall subtree
    /// only. Refused once the device is stopping. Under the interrupt lock.
    pub(crate) fn enable(&self, bar: &mut impl MmioAccess) -> bool {
        if self.closed() {
            return false;
        }
        for i in 0..LEAVES {
            bar.write32(LEAF_EN_CLEAR + 4 * i, u32::MAX);
        }
        bar.write32(LEAF_EN_SET, NONSTALL_VECTORS);
        self.live.store(true, Ordering::Release);
        bar.write32(TOP_EN_SET, NONSTALL_SUBTREE);
        true
    }

    /// Withdraws the enables. Under the interrupt lock: the interrupt
    /// routine has either finished its `TOP_EN_SET` before this runs or
    /// finds the state not live.
    pub(crate) fn mask(&self, bar: &mut impl MmioAccess) {
        if self.live.swap(false, Ordering::AcqRel) {
            bar.write32(TOP_EN_CLEAR, NONSTALL_SUBTREE);
            bar.write32(LEAF_EN_CLEAR, u32::MAX);
        }
    }

    /// After a timeout with work outstanding: the enables as `enable` left
    /// them, and one more edge if something is pending. Under the
    /// interrupt lock.
    pub(crate) fn rearm(&self, bar: &mut impl MmioAccess) {
        if !self.live() || self.closed() {
            return;
        }
        if bar.read32(LEAF_EN_SET) & NONSTALL_VECTORS != NONSTALL_VECTORS
            || bar.read32(TOP_EN_SET) & NONSTALL_SUBTREE == 0
        {
            count(C_REENABLE);
            bar.write32(LEAF_EN_SET, NONSTALL_VECTORS);
        }
        bar.write32(TOP_EN_CLEAR, NONSTALL_SUBTREE);
        bar.write32(TOP_EN_SET, NONSTALL_SUBTREE);
    }

    /// The interrupt routine's part. DIRQL: registers and atomics only.
    /// Runs `notify` once for each node with hardware queues behind a pending
    /// vector: after the acknowledge, so that work which ends during the
    /// notification raises the vector again, and before the re-arm, as stock.
    /// Returns whether a deferred call is wanted.
    pub(crate) fn service(&self, bar: &mut impl MmioAccess, mut notify: impl FnMut(u32)) -> bool {
        if !self.live() {
            return false;
        }
        let top = bar.read32(TOP);
        if top == u32::MAX || top & NONSTALL_SUBTREE == 0 {
            return false;
        }
        let pending = bar.read32(LEAF) & bar.read32(LEAF_EN_SET);
        if pending != 0 {
            bar.write32(LEAF, pending);
            count(C_ISR);
            self.fired.store(1, Ordering::Release);
            let mut nodes = self.announced(pending);
            while nodes != 0 {
                notify(nodes.trailing_zeros());
                nodes &= nodes - 1;
            }
        } else {
            count(C_EMPTY);
        }
        bar.write32(TOP_EN_CLEAR, NONSTALL_SUBTREE);
        bar.write32(TOP_EN_SET, NONSTALL_SUBTREE);
        pending != 0
    }

    /// The deferred call's part. DISPATCH_LEVEL.
    pub(crate) fn deferred(&self) {
        if self.fired.swap(0, Ordering::AcqRel) != 0 {
            count(C_DPC);
            ask(&self.asked_dpc);
            self.wake();
        }
    }

    /// IRQL <= DISPATCH_LEVEL.
    pub(crate) fn wake(&self) {
        if self.wake_ready.load(Ordering::Acquire) {
            // SAFETY: initialized, resident in the adapter context.
            unsafe { KeSetEvent(self.wake.get(), 0, 0) };
        }
    }

    /// The fence scan saw a channel of `node` advance in this pass.
    pub(crate) fn advanced_on(&self, node: u32) {
        self.advanced_nodes
            .fetch_or(1 << (node & 7), Ordering::Relaxed);
    }

    /// End of a fence scan: the nodes that advanced are charged as late
    /// when the pass followed a timeout.
    pub(crate) fn late_nodes(&self, late: bool) {
        let nodes = self.advanced_nodes.swap(0, Ordering::Relaxed);
        if !late {
            return;
        }
        for node in 0..8 {
            if nodes & (1 << node) != 0 {
                count(C_LATE_NODE + node);
            }
        }
        let waited = self.waited.load(Ordering::Relaxed);
        COUNT[C_LATE_WAIT].fetch_add(waited, Ordering::Relaxed);
        COUNT[C_LATE_WAIT + 1].fetch_max(waited, Ordering::Relaxed);
    }

    /// The thread starts a pass: close the open latency probes.
    pub(crate) fn settle(&self) {
        if self.asked_dpc.load(Ordering::Relaxed) | self.asked_submit.load(Ordering::Relaxed) != 0 {
            let (now, hz) = ticks();
            settle_one(&self.asked_dpc, C_LAT_DPC, now, hz);
            settle_one(&self.asked_submit, C_LAT_SUBMIT, now, hz);
        }
    }

    /// Polls the event for the window of mode bits 8..15 (units of 10 us).
    /// Returns whether the event was found set (the wait that follows
    /// returns at once).
    ///
    /// # Safety
    /// PASSIVE_LEVEL, after `open`.
    pub(crate) unsafe fn poll_window(&self) -> bool {
        let window = u64::from((MODE.load(Ordering::Relaxed) >> 8) & 0xff) * 100;
        if window == 0 {
            return false;
        }
        let (start, hz) = ticks();
        let end = start.saturating_add(from_100ns(window, hz));
        loop {
            if unsafe { KeReadStateEvent(self.wake.get()) } != 0 {
                count(C_SPIN_HIT);
                return true;
            }
            if ticks().0 >= end {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    /// A pass could not take the device guard.
    pub(crate) fn guard_busy(&self, why: usize) {
        if on() {
            count(C_WHY + why);
            self.guard_wanted.store(true, Ordering::SeqCst);
        } else {
            self.poll.store(true, Ordering::Release);
        }
    }

    /// Whether the thread may wait for the release of the guard whose word
    /// is `lock`. The request is published before the word is read and the
    /// owner clears the word before it reads the request, so one of the
    /// two sees the other.
    pub(crate) fn guard_wait(&self, lock: &AtomicU32) -> bool {
        if !self.guard_wanted.load(Ordering::SeqCst) {
            return false;
        }
        if lock.load(Ordering::SeqCst) != 0 {
            return true;
        }
        self.guard_wanted.store(false, Ordering::SeqCst);
        false
    }

    /// The device guard was released. IRQL <= DISPATCH_LEVEL.
    #[inline]
    pub(crate) fn guard_released(&self) {
        if self.guard_wanted.load(Ordering::SeqCst) {
            self.guard_wanted.store(false, Ordering::SeqCst);
            count(C_GUARD_WAKE);
            self.wake();
        }
    }

    /// A pass could not look at everything it had to (a lock was held, or
    /// work that no interrupt announces is outstanding): poll once more.
    pub(crate) fn need_poll(&self, why: usize) {
        if on() {
            count(C_WHY + why);
        }
        self.poll.store(true, Ordering::Release);
    }

    pub(crate) fn take_poll(&self) -> bool {
        self.poll.swap(false, Ordering::AcqRel)
    }

    /// The polling thread found nothing to do and is about to wait.
    /// Published before it reads the queue once more, as a submission
    /// publishes its queue entry before it reads this: one of the two
    /// sees the other.
    pub(crate) fn idle_enter(&self) {
        self.idle.store(true, Ordering::SeqCst);
    }

    pub(crate) fn idle_leave(&self) {
        self.idle.store(false, Ordering::SeqCst);
    }

    /// The count of returned submission routines, read before a pass.
    pub(crate) fn submit_mark(&self) -> u32 {
        self.submits.load(Ordering::SeqCst)
    }

    /// A submission routine returns: counted before `idle` is read, as the
    /// thread raises `idle` before it reads the count, so one of the two
    /// sees the other. Returns whether the thread has to be woken.
    pub(crate) fn submit_returned(&self) -> bool {
        self.submits.fetch_add(1, Ordering::SeqCst);
        self.idle_waiting()
    }

    /// Whether the idle wait may start: `idle` is raised and no submission
    /// routine returned since `mark` was read.
    pub(crate) fn idle_may_wait(&self, mark: u32) -> bool {
        self.submits.load(Ordering::SeqCst) == mark
    }

    /// Whether a returning submission routine has to end an idle wait.
    pub(crate) fn idle_waiting(&self) -> bool {
        self.idle.load(Ordering::SeqCst)
    }

    /// The idle wait of the polling thread: ends on a submission or after
    /// `timeout_100ns`. Not counted with the interrupt mode's waits.
    ///
    /// # Safety
    /// PASSIVE_LEVEL, after `open`.
    pub(crate) unsafe fn idle_wait(&self, timeout_100ns: i64) -> bool {
        let timeout = -timeout_100ns;
        // The host fixture's wait models a mutex and takes no timeout.
        if cfg!(test) || !self.wake_ready.load(Ordering::Acquire) {
            unsafe { crate::nt::KeDelayExecutionThread(0, 0, &timeout) };
            return false;
        }
        // Executive, KernelMode, not alertable.
        unsafe { KeWaitForSingleObject(self.wake.get().cast(), 0, 0, 0, &timeout) == 0 }
    }

    /// Waits for the interrupt or a new submission. Returns whether the
    /// event ended the wait.
    ///
    /// # Safety
    /// PASSIVE_LEVEL, after `open`.
    pub(crate) unsafe fn wait(&self, timeout_100ns: i64) -> bool {
        let timeout = -timeout_100ns;
        let (start, hz) = ticks();
        // Executive, KernelMode, not alertable.
        let status = unsafe { KeWaitForSingleObject(self.wake.get().cast(), 0, 0, 0, &timeout) };
        let woken = status == 0;
        self.waited
            .store(elapsed_100ns(start, ticks().0, hz), Ordering::Relaxed);
        count(if woken { C_WOKEN } else { C_TIMEOUT });
        woken
    }
}

fn ask(slot: &AtomicU64) {
    if slot.load(Ordering::Relaxed) == 0 {
        let _ = slot.compare_exchange(0, ticks().0.max(1), Ordering::AcqRel, Ordering::Relaxed);
    }
}

fn settle_one(slot: &AtomicU64, base: usize, now: u64, hz: u64) {
    let asked = slot.swap(0, Ordering::AcqRel);
    if asked != 0 {
        let d = elapsed_100ns(asked, now, hz);
        count(base);
        COUNT[base + 1].fetch_add(d, Ordering::Relaxed);
        COUNT[base + 2].fetch_max(d, Ordering::Relaxed);
    }
}

/// Wakes the adapter's completion thread when a submission routine
/// returns, after its queue and fence updates are visible. Null: nothing.
pub(crate) struct WakeAtExit(pub(crate) *const State);
impl Drop for WakeAtExit {
    fn drop(&mut self) {
        // SAFETY: the state of the adapter whose DDI call is returning;
        // Dxgkrnl keeps the adapter for the duration of the call.
        let irq = on() || unsafe { self.0.as_ref() }.is_some_and(State::has_hw_queues);
        if self.0.is_null() || (!irq && !crate::hw_exec::wait_trial(crate::hw_exec::EXP_IDLE_WAKE))
        {
            return;
        }
        // SAFETY: the state of the adapter whose DDI call is returning;
        // Dxgkrnl keeps the adapter for the duration of the call.
        let state = unsafe { &*self.0 };
        if irq {
            ask(&state.asked_submit);
            state.wake();
        } else if state.submit_returned() {
            state.wake();
        }
    }
}

#[cfg(test)]
#[path = "intr/tests.rs"]
mod tests;
