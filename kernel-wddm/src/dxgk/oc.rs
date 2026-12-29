//! The safety watchdog on the completion thread (`docs/OVERCLOCK_DESIGN.md` 4.1).
//!
//! The decisions are `nv_win_core::gpu::oc_watchdog`; this file samples the temperature every
//! 100 ms on the adapter's existing completion thread and carries the actions out. It runs
//! only while a setting is away from its default. No interface of this build can move a
//! setting above its default, so today that is the test bit alone: `Trial\Exp` bit
//! [`crate::hw_exec::EXP_OC_WATCHDOG_TEST`], with thresholds from `Trial\OcBackOffC` and
//! `Trial\OcStopC` (whole degrees, lowering only), the hold of a back off from `Trial\OcHoldMs`
//! (2 to 60 s) and fault injection from `Trial\OcForce`.
//!
//! What each stop load step does here:
//!
//! 1. Refuse: a queued submission of a client context is reported to Windows as faulted, in
//!    order, and its context takes no more work (the existing path of a submission whose
//!    channel is gone). Paging work is not refused.
//! 2. Stop the channels: every client channel that owns work is torn down in GSP-RM by the
//!    routine of the timeout reset. Windows is expected to follow with its own timeout reset
//!    for the work that was in flight. Bounded by one second.
//! 3. Adapter-wide reset: NOT AVAILABLE. The driver's only such reset is the one Windows
//!    starts (`DxgkDdiResetFromTimeout`); it discards scheduler state in step with Dxgkrnl
//!    and cannot be started from here.
//! 4. Bus-level reset: NOT AVAILABLE. The driver has none.
//! 5. State unknown: submissions stay refused until the device restarts; the firmware's own
//!    thermal protection, which nothing here touches, is what remains.
//!
//! The firmware's thermal shutdown is never read, written or disabled by this file.

use super::{
    deadline_passed, klog, recover_hung_channels_until, GspLockGuard, GspRuntimeSession,
    HwExecManager, MappedBar0, WddmAdapterContext, NVWIN_POOL_TAG,
};
use crate::gsp_session::{ThermalSample, ThermalSource};
use crate::nt::{
    ExAllocatePool2, ExFreePoolWithTag, KeQueryUnbiasedInterruptTime, KeStallExecutionProcessor,
    POOL_FLAG_NON_PAGED,
};
use core::sync::atomic::{AtomicU32, Ordering};
use nv_win_core::gpu::oc_watchdog::{
    restore_defaults, Action, Control, Input, Limits, Restored, StepResult, Watchdog, PERIOD_MS,
    STEP_BOUND_MS,
};

/// `Trial\OcForce`, honoured only with the test bit: what the hardware test makes fail.
/// The sensor reading is dropped.
pub(crate) const FORCE_SENSOR_LOST: u32 = 1;
/// A fault is reported on every tick.
pub(crate) const FORCE_FAULT: u32 = 2;
/// Step 2 is carried out and then reported as failed, so that steps 3 to 5 follow.
pub(crate) const FORCE_STEP2_FAILS: u32 = 4;
/// Step 1 leaves submissions unblocked until step 2 begins so that step 2
/// (`stop_channels`) finds live pending client work on hardware (#347).
pub(crate) const FORCE_SKIP_STEP1_BLOCK: u32 = 8;

static TEST_BACK_OFF_C: AtomicU32 = AtomicU32::new(0);
static TEST_STOP_C: AtomicU32 = AtomicU32::new(0);
static TEST_FORCE: AtomicU32 = AtomicU32::new(0);
static TEST_HOLD_MS: AtomicU32 = AtomicU32::new(0);

/// Words of the state report (`IOCTL_NV_ADMIN_OC_STATE`), all `u32`, little endian.
pub(crate) const STATE_WORDS: usize = 21;
/// Version of the report.
const W_VERSION: usize = 0;
/// `oc_watchdog::State`.
const W_STATE: usize = 1;
/// Bit 0: a setting is away from its default (today: the test bit). Bit 1: test thresholds.
const W_ARMED: usize = 2;
const W_BACK_OFF_MC: usize = 3;
const W_STOP_MC: usize = 4;
/// Temperatures in millidegrees; [`NO_READING`] when there is none.
const W_GPU_MC: usize = 5;
const W_HOTSPOT_MC: usize = 6;
const W_MEMORY_MC: usize = 7;
/// 0 none, 1 thermal channels, 2 single read.
const W_SOURCE: usize = 8;
/// `oc_watchdog::Reason` of the last back off, stop or step 5.
const W_REASON: usize = 9;
const W_BACK_OFFS: usize = 10;
const W_STOPS: usize = 11;
/// `oc_watchdog::Action` last carried out, and its result in bits 8..16
/// (0 done, 1 pending, 2 failed, 3 not available).
const W_LAST_ACTION: usize = 12;
/// Deepest step of the last stop, 1 to 5.
const W_DEEPEST_STEP: usize = 13;
/// 1 while submissions are refused.
const W_BLOCKED: usize = 14;
/// Submissions refused since the device started.
const W_REFUSED: usize = 15;
const W_TICKS: usize = 16;
/// Ticks without a reading.
const W_MISSED: usize = 17;
/// Default power limit of this firmware session in milliwatts, 0 when not read yet.
const W_POWER_DEFAULT_MW: usize = 18;
/// Bit 0: a power limit set was forwarded since the firmware started. Bit 1: the last
/// restore failed. Bit 2: a power limit above the default was set since the last restore.
const W_FLAGS: usize = 19;
/// Longest time one thermal poll took since the firmware started, in microseconds
/// (budget: `ThermalSource::POLL_BUDGET_US`).
const W_POLL_MAX_US: usize = 20;

/// 2: `W_POLL_MAX_US` added, `W_FLAGS` bit 2 added and bit 0 no longer cleared by a restore.
const VERSION: u32 = 2;
pub(crate) const NO_READING: u32 = 0x8000_0000;

/// Per-adapter state other threads read. Zero-valid.
pub struct Shared {
    blocked: AtomicU32,
    refused: AtomicU32,
    words: [AtomicU32; STATE_WORDS],
}

impl Shared {
    /// Whether submissions of client contexts are refused (stop load step 1).
    #[inline]
    pub(crate) fn blocked(&self) -> bool {
        self.blocked.load(Ordering::Acquire) != 0
    }

    /// Counts a refused submission; returns how many there have been.
    pub(crate) fn count_refused(&self) -> u32 {
        self.refused.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    /// StartDevice: a restart is what ends step 5.
    pub(super) fn reset(&self) {
        self.blocked.store(0, Ordering::Release);
        self.refused.store(0, Ordering::Relaxed);
        for word in &self.words {
            word.store(0, Ordering::Relaxed);
        }
    }

    /// Writes the state report. `None` when `out` is too small.
    pub(crate) fn report(&self, out: &mut [u8]) -> Option<usize> {
        let out = out.get_mut(..STATE_WORDS * 4)?;
        for (i, (bytes, word)) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&self.words)
            .enumerate()
        {
            let value = match i {
                W_VERSION => VERSION,
                W_BLOCKED => self.blocked.load(Ordering::Acquire),
                W_REFUSED => self.refused.load(Ordering::Relaxed),
                _ => word.load(Ordering::Relaxed),
            };
            *bytes = value.to_le_bytes();
        }
        Some(STATE_WORDS * 4)
    }
}

/// StartDevice: the test thresholds and the fault injection of this start.
pub(super) fn configure(
    back_off_c: Option<u32>,
    stop_c: Option<u32>,
    force: Option<u32>,
    hold_ms: Option<u32>,
) {
    TEST_HOLD_MS.store(hold_ms.unwrap_or(0), Ordering::Relaxed);
    TEST_BACK_OFF_C.store(back_off_c.unwrap_or(0), Ordering::Relaxed);
    TEST_STOP_C.store(stop_c.unwrap_or(0), Ordering::Relaxed);
    TEST_FORCE.store(force.unwrap_or(0), Ordering::Relaxed);
    klog::record(
        b"TrialOc",
        u64::from(back_off_c.unwrap_or(0)),
        u64::from(stop_c.unwrap_or(0)),
        u64::from(force.unwrap_or(0)),
        u64::from(hold_ms.unwrap_or(0)),
    );
}

/// What makes the watchdog run. Until an interface can move a setting, only the test.
pub(super) struct Arming {
    pub(super) armed: bool,
    pub(super) limits: Limits,
    pub(super) force: u32,
}

impl Arming {
    fn current() -> Self {
        if !crate::hw_exec::exp(crate::hw_exec::EXP_OC_WATCHDOG_TEST) {
            return Self {
                armed: false,
                limits: Limits::DEFAULT,
                force: 0,
            };
        }
        let degrees = |word: &AtomicU32| Some(word.load(Ordering::Relaxed)).filter(|&c| c != 0);
        Self {
            armed: true,
            limits: Limits::stricter(degrees(&TEST_BACK_OFF_C), degrees(&TEST_STOP_C))
                .with_hold_ms(degrees(&TEST_HOLD_MS)),
            force: TEST_FORCE.load(Ordering::Relaxed),
        }
    }
}

/// The watchdog of one run of the completion thread. Lives on that thread's stack.
pub(super) struct Runtime {
    watchdog: Watchdog,
    last_tick_us: u64,
    /// Non-paged request buffer of [`ThermalSource::BUFFER`] bytes, allocated at the first tick.
    buf: *mut u8,
    ticks: u32,
    missed: u32,
    last_action: u32,
    power_default_mw: u32,
    power_set_seen: bool,
    power_raised: bool,
    poll_max_us: u32,
}

impl Runtime {
    pub(super) const fn new() -> Self {
        Self {
            watchdog: Watchdog::new(Limits::DEFAULT),
            last_tick_us: 0,
            buf: core::ptr::null_mut(),
            ticks: 0,
            missed: 0,
            last_action: 0,
            power_default_mw: 0,
            power_set_seen: false,
            power_raised: false,
            poll_max_us: 0,
        }
    }

    /// Whether the thread has to wake every period.
    pub(super) fn active(&self) -> bool {
        self.watchdog.active()
    }

    /// Called on every pass of the completion thread; does nothing but compare two numbers
    /// unless a setting is away from its default and a period has passed.
    ///
    /// # Safety
    /// PASSIVE_LEVEL on the completion thread of `ctx`, holding no lock. `ctx` must remain
    /// valid for the duration of the call.
    #[inline]
    pub(super) unsafe fn poll(&mut self, ctx: *mut WddmAdapterContext, now_us: u64) {
        if now_us.saturating_sub(self.last_tick_us) < PERIOD_MS * 1000 {
            return;
        }
        let arming = Arming::current();
        if !arming.armed && !self.watchdog.active() {
            return;
        }
        self.last_tick_us = now_us;
        unsafe { self.tick(ctx, now_us / 1000, &arming) };
    }

    /// One period: sample, decide, act, publish.
    ///
    /// # Safety
    /// As [`Self::poll`].
    #[inline(never)]
    pub(super) unsafe fn tick(
        &mut self,
        ctx: *mut WddmAdapterContext,
        now_ms: u64,
        arming: &Arming,
    ) {
        if !self.watchdog.active() {
            // A new watch starts with the thresholds in force now.
            self.watchdog = Watchdog::new(arming.limits);
            klog::record(
                b"OcWdArm",
                arming.limits.back_off_mc as u64,
                arming.limits.stop_mc as u64,
                u64::from(arming.force),
                now_ms,
            );
        }
        if self.buf.is_null() {
            // SAFETY: plain non-paged allocation, freed in `release`.
            self.buf = unsafe {
                ExAllocatePool2(POOL_FLAG_NON_PAGED, ThermalSource::BUFFER, NVWIN_POOL_TAG)
            }
            .cast();
        }
        let sample = if arming.force & FORCE_SENSOR_LOST != 0 {
            ThermalSample::default()
        } else {
            unsafe { self.sample(ctx) }
        };
        self.ticks = self.ticks.wrapping_add(1);
        if sample.reading.gpu_mc.is_none() {
            self.missed = self.missed.wrapping_add(1);
        }
        let before = self.watchdog.state();
        let action = self.watchdog.tick(&Input {
            now_ms,
            armed: arming.armed,
            temp_mc: sample.reading.gpu_mc,
            // Not measured yet: the power draw and the fan are not read by this driver.
            power: None,
            fan: None,
            fault: arming.force & FORCE_FAULT != 0,
        });
        let mut result = StepResult::Done;
        if action != Action::None {
            // SAFETY: callable at any IRQL.
            let before_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 };
            result = unsafe { self.perform(ctx, action, arming.force) };
            // The step's completion time, not the tick's start: a channel shutdown can
            // take a second, and the cool-down and the minimum stop count from its end.
            let spent_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 }.saturating_sub(before_us);
            self.watchdog
                .result(action, result, now_ms.saturating_add(spent_us / 1000));
            self.last_action = action as u32 | (result_code(result) << 8);
        }
        let after = self.watchdog.state();
        if before != after || action != Action::None {
            // klog `OcWd`: state before, after and reason; action and result; GPU
            // temperature in millidegrees (`NO_READING` when missing); time in ms.
            klog::record(
                b"OcWd",
                u64::from(before as u8)
                    | u64::from(after as u8) << 8
                    | u64::from(self.watchdog.reason() as u8) << 16,
                u64::from(action as u8) | u64::from(result_code(result)) << 8,
                u64::from(millidegrees(sample.reading.gpu_mc)),
                now_ms,
            );
        }
        // SAFETY: `oc` is atomic shared state living for the adapter's lifetime.
        let oc_shared = unsafe { &*(&raw const (*ctx).oc) };
        self.publish(oc_shared, arming, &sample);
    }

    /// # Safety
    /// As [`Self::poll`].
    #[inline(never)]
    unsafe fn sample(&mut self, ctx: *mut WddmAdapterContext) -> ThermalSample {
        // SAFETY: `gsp_session` is written only before the poller starts and after it is joined.
        let gsp_ptr = unsafe { (&raw const (*ctx).gsp_session).read() };
        if self.buf.is_null() || gsp_ptr.is_null() {
            return ThermalSample::default();
        }
        // SAFETY: `gsp_lock` is interior-mutable shared state living for the adapter's lifetime.
        let Some(_owner) = owner(unsafe { &*(&raw const (*ctx).gsp_lock) }) else {
            return ThermalSample::default();
        };
        // SAFETY: the buffer is `BUFFER` bytes and only this thread uses it; the session and
        // the mapping live until this thread is joined; the GSP owner is held.
        unsafe {
            let buf = core::slice::from_raw_parts_mut(self.buf, ThermalSource::BUFFER);
            let mut bar0 = MappedBar0::registers(&raw const (*ctx).bar0_map);
            let gsp: &mut GspRuntimeSession = &mut *gsp_ptr;
            let sample = gsp.poll_thermal(&mut bar0, buf);
            let (default_mw, set_seen, raised) = gsp.power_default();
            self.power_default_mw = default_mw.unwrap_or(0);
            self.power_set_seen = set_seen;
            self.power_raised = raised;
            self.poll_max_us = gsp.thermal_poll_max_us();
            sample
        }
    }

    /// # Safety
    /// As [`Self::poll`].
    #[inline(never)]
    unsafe fn perform(
        &mut self,
        ctx: *mut WddmAdapterContext,
        action: Action,
        force: u32,
    ) -> StepResult {
        // SAFETY: `oc` is atomic shared state living for the adapter's lifetime.
        let oc_shared = unsafe { &*(&raw const (*ctx).oc) };
        match action {
            Action::None => StepResult::Done,
            Action::RestoreDefaults => unsafe { restore(ctx) },
            Action::BlockSubmissions => {
                if force & FORCE_SKIP_STEP1_BLOCK == 0 {
                    oc_shared.blocked.store(1, Ordering::Release);
                }
                StepResult::Done
            }
            Action::PreemptChannels => {
                // Ensure submissions are blocked before tearing down channels, including
                // when step 1 deferred blocking under `FORCE_SKIP_STEP1_BLOCK` (even if
                // `Trial\OcForce` changed between step 1 and step 2).
                oc_shared.blocked.store(1, Ordering::Release);
                let stopped = unsafe { stop_channels(ctx) };
                if stopped == StepResult::Done && force & FORCE_STEP2_FAILS != 0 {
                    StepResult::Failed
                } else {
                    stopped
                }
            }
            // NOT AVAILABLE, see the head of this file. The state machine goes on to the
            // next step, and from step 4 to step 5.
            Action::AdapterReset | Action::BusReset => {
                // Submissions are refused since step 2 at the latest; kept here so that these
                // states never depend on an earlier step having run.
                oc_shared.blocked.store(1, Ordering::Release);
                StepResult::NotAvailable
            }
            Action::DeclareUnknown => {
                oc_shared.blocked.store(1, Ordering::Release);
                klog::record(
                    b"OcUnknown",
                    u64::from(self.watchdog.reason() as u8),
                    0,
                    0,
                    0,
                );
                // SAFETY: PASSIVE_LEVEL, no lock held.
                unsafe { klog::flush_to_file() };
                StepResult::Done
            }
            Action::Resume => {
                oc_shared.blocked.store(0, Ordering::Release);
                StepResult::Done
            }
        }
    }

    fn publish(&self, shared: &Shared, arming: &Arming, sample: &ThermalSample) {
        let limits = self.watchdog.limits();
        let words: [(usize, u32); 17] = [
            (W_STATE, self.watchdog.state() as u32),
            (
                W_ARMED,
                u32::from(arming.armed) | u32::from(limits != Limits::DEFAULT) << 1,
            ),
            (W_BACK_OFF_MC, limits.back_off_mc as u32),
            (W_STOP_MC, limits.stop_mc as u32),
            (W_GPU_MC, millidegrees(sample.reading.gpu_mc)),
            (W_HOTSPOT_MC, millidegrees(sample.reading.hotspot_mc)),
            (W_MEMORY_MC, millidegrees(sample.reading.memory_mc)),
            (W_SOURCE, u32::from(sample.source)),
            (W_REASON, self.watchdog.reason() as u32),
            (W_BACK_OFFS, self.watchdog.back_offs()),
            (W_STOPS, self.watchdog.stops()),
            (W_LAST_ACTION, self.last_action),
            (W_DEEPEST_STEP, u32::from(self.watchdog.deepest_step())),
            (W_TICKS, self.ticks),
            (W_MISSED, self.missed),
            (W_POWER_DEFAULT_MW, self.power_default_mw),
            (W_POLL_MAX_US, self.poll_max_us),
        ];
        for (index, value) in words {
            shared.words[index].store(value, Ordering::Relaxed);
        }
        shared.words[W_FLAGS].store(
            u32::from(self.power_set_seen)
                | u32::from(self.watchdog.restore_failed()) << 1
                | u32::from(self.power_raised) << 2,
            Ordering::Relaxed,
        );
    }

    /// Thread exit.
    ///
    /// # Safety
    /// PASSIVE_LEVEL; no further call of [`Self::poll`].
    pub(super) unsafe fn release(&mut self) {
        if !self.buf.is_null() {
            // SAFETY: allocated in `tick` with the same tag; no slice of it is alive.
            unsafe { ExFreePoolWithTag(self.buf.cast(), NVWIN_POOL_TAG) };
            self.buf = core::ptr::null_mut();
        }
    }
}

fn millidegrees(mc: Option<i32>) -> u32 {
    mc.map_or(NO_READING, |mc| mc as u32)
}

fn result_code(result: StepResult) -> u32 {
    match result {
        StepResult::Done => 0,
        StepResult::Pending => 1,
        StepResult::Failed => 2,
        StepResult::NotAvailable => 3,
    }
}

/// The GSP owner without waiting for it: teardown paths that hold it wait for this thread.
/// A few short tries, so that one busy instant does not cost a whole period.
fn owner(lock: &super::GspLock) -> Option<GspLockGuard<'_>> {
    for _ in 0..50 {
        if let Some(guard) = GspLockGuard::try_acquire(lock) {
            return Some(guard);
        }
        // SAFETY: a stall of 5 us is allowed at any IRQL.
        unsafe { KeStallExecutionProcessor(5) };
    }
    None
}

/// Restores every control to its default, in the order of the design. `Pending` when the
/// GSP owner is busy; the watchdog asks again.
///
/// klog `OcRestore`: outcome per control (clocks, voltage, power limit, fan in bits 0, 8, 16
/// and 24: 0 nothing to restore, 1 restored, 2 failed), result.
///
/// # Safety
/// PASSIVE_LEVEL on the completion thread, holding no lock.
#[inline(never)]
unsafe fn restore(ctx: *mut WddmAdapterContext) -> StepResult {
    // SAFETY: `gsp_session` is written only before the poller starts and after it is joined.
    let gsp_ptr = unsafe { (&raw const (*ctx).gsp_session).read() };
    if gsp_ptr.is_null() {
        // Nothing can have been set without the firmware, and nothing can be restored.
        klog::record(
            b"OcRestore",
            0,
            u64::from(result_code(StepResult::Failed)),
            1,
            0,
        );
        return StepResult::Failed;
    }
    // SAFETY: `gsp_lock` is interior-mutable shared state living for the adapter's lifetime.
    let Some(_owner) = owner(unsafe { &*(&raw const (*ctx).gsp_lock) }) else {
        return StepResult::Pending;
    };
    // SAFETY: as in `Runtime::sample`.
    let (outcome, result) = unsafe {
        let mut bar0 = MappedBar0::registers(&raw const (*ctx).bar0_map);
        let gsp: &mut GspRuntimeSession = &mut *gsp_ptr;
        restore_defaults(|control| match control {
            Control::Clocks => gsp.restore_clocks_default(&mut bar0),
            Control::Voltage => restore_voltage(),
            Control::PowerLimit => gsp.restore_power_default(&mut bar0),
            Control::Fan => restore_fan(),
        })
    };
    let packed = outcome
        .iter()
        .enumerate()
        .fold(0u64, |acc, (i, &r)| acc | u64::from(r as u8) << (8 * i));
    klog::record(b"OcRestore", packed, u64::from(result_code(result)), 0, 0);
    result
}

/// STUB. This driver cannot move a voltage, so there is none to restore (design step 5).
fn restore_voltage() -> Restored {
    Restored::NothingToRestore
}

/// STUB. This driver cannot command the fan, so it is under the firmware's own control
/// (design step 5).
fn restore_fan() -> Restored {
    Restored::NothingToRestore
}

/// Whether a client channel, and whether the paging channel, owns work the GPU has not
/// finished.
fn work_pending(hw: Option<&HwExecManager>) -> (bool, bool) {
    let (mut client, mut paging) = (false, false);
    for ch in hw.map_or(&[][..], |hw| &hw.channels[..]) {
        // `unfinished` and not the two fences alone: a holder that could not be stopped
        // has no fences left and still owns work, and so does a busy sibling.
        if ch.unfinished() {
            if ch.node_ordinal == nv_win_core::wddm_state::PAGING_NODE {
                paging = true;
            } else {
                client = true;
            }
        }
    }
    (client, paging)
}

/// Stop load step 2. `Done` when no client channel owns work afterwards. `Pending` when a
/// lock was busy or the paging channel had work in flight (the routine below refuses then),
/// so that the watchdog asks again inside the step's bound. `Failed` when GSP-RM did not
/// release a channel, or when the step's deadline passed with work still owned.
///
/// One deadline of [`STEP_BOUND_MS`] from entry covers the wait for the dispatch mutex,
/// the GSP owner and the channel shutdown: the mutex wait is timed, and the shutdown
/// checks the deadline before each channel. A single channel's teardown is not
/// interrupted, so the overrun is at most one channel's firmware waits.
///
/// Work is judged by `HwChannel::unfinished`, which also counts a holder that could not be
/// stopped and a busy sibling. The shared routine tears down the channels whose fences
/// differ or that are such holders; if only other work is left, it releases nothing and
/// the step fails, so the watchdog goes on to the next step instead of calling the load
/// stopped. Only the client lanes' records are dropped: the paging lanes keep theirs.
///
/// klog `OcStopCh`: 0 nothing owned work, 1 channels released, 2 not all released, 3 paging
/// work in flight, 4 deadline passed before the shutdown began, 5 a channel is quarantined
/// (its stop was not confirmed; b = how many); and the records of the
/// routine it shares with the timeout reset (`TdrHung`, `TdrRebld`, `TdrPost`, `TdrDeadl`).
///
/// # Safety
/// PASSIVE_LEVEL on the completion thread, holding no lock.
#[inline(never)]
unsafe fn stop_channels(ctx: *mut WddmAdapterContext) -> StepResult {
    let deadline_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 } + STEP_BOUND_MS * 1000;
    unsafe { stop_channels_until(ctx, deadline_us) }
}

/// [`stop_channels`] with its deadline in microseconds of unbiased interrupt time.
///
/// # Safety
/// As [`stop_channels`].
#[inline(never)]
unsafe fn stop_channels_until(ctx: *mut WddmAdapterContext, deadline_us: u64) -> StepResult {
    let now_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 };
    let left_ms = deadline_us.saturating_sub(now_us) / 1000;
    // The order of the timeout reset: dispatch mutex, then the GSP owner.
    let Some(_dispatch) =
        (unsafe { (&*(&raw const (*ctx).dispatch_mutex)).acquire_within(left_ms as u32) })
    else {
        return StepResult::Pending;
    };
    let Some(_owner) = GspLockGuard::try_acquire(unsafe { &*(&raw const (*ctx).gsp_lock) }) else {
        return StepResult::Pending;
    };
    let hw_ptr = unsafe { (&raw const (*ctx).hw_exec).read() };
    let gsp_ptr = unsafe { (&raw const (*ctx).gsp_session).read() };
    // SAFETY: the channel table changes only under the GSP owner, which is held.
    let (client, paging) = work_pending(unsafe { hw_ptr.as_ref() });
    if !client {
        // A quarantined channel is one whose stop was never confirmed: it owns no
        // work as far as Windows is concerned, and may still run on the engine.
        let unconfirmed = quarantined(unsafe { hw_ptr.as_ref() });
        if unconfirmed != 0 {
            klog::record(b"OcStopCh", 5, unconfirmed as u64, 0, 0);
            return StepResult::Failed;
        }
        klog::record(b"OcStopCh", 0, 0, 0, 0);
        return StepResult::Done;
    }
    if paging {
        klog::record(b"OcStopCh", 3, 0, 0, 0);
        return StepResult::Pending;
    }
    if deadline_passed(Some(deadline_us), unsafe {
        KeQueryUnbiasedInterruptTime() / 10
    }) {
        // The locks took the whole step: nothing was stopped, the next step is due.
        klog::record(b"OcStopCh", 4, 0, 0, 0);
        return StepResult::Failed;
    }
    // SAFETY: PASSIVE_LEVEL with the dispatch mutex and the GSP owner held, as the
    // routine requires; this thread is the completion scan, so no scan runs beside it.
    let mut bar0 = unsafe { MappedBar0::registers(&raw const (*ctx).bar0_map) };
    let released = unsafe {
        recover_hung_channels_until(
            hw_ptr,
            gsp_ptr,
            &mut bar0,
            &*(&raw const (*ctx).state_lock),
            &raw mut (*ctx).tracking,
            &raw const (*ctx).paging_batches,
            Some(deadline_us),
            // Client channels only: queued paging work keeps its records.
            true,
        )
    };
    // The shared routine counts a quarantined channel as released, which is right for
    // the timeout reset (Windows must be able to go on) and wrong here: its stop got
    // no reply, so the load is not known to have stopped and the next step is due.
    let unconfirmed = quarantined(unsafe { hw_ptr.as_ref() });
    let (code, result) = stop_verdict(released, unconfirmed);
    klog::record(b"OcStopCh", code, unconfirmed as u64, 0, 0);
    result
}

/// Channels whose release did not finish (`HwStuck`).
fn quarantined(hw: Option<&HwExecManager>) -> usize {
    hw.map_or(0, HwExecManager::stuck_channels)
}

/// The `OcStopCh` code and the result of step 2 after the channel shutdown: done only
/// when every channel was released and none is quarantined.
fn stop_verdict(released: bool, quarantined: usize) -> (u64, StepResult) {
    match (released, quarantined) {
        (true, 0) => (1, StepResult::Done),
        (true, _) => (5, StepResult::Failed),
        (false, _) => (2, StepResult::Failed),
    }
}

#[cfg(test)]
#[path = "../../../tests/miniport/oc.rs"]
mod tests;
