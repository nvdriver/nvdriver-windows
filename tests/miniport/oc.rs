//! The safety watchdog on a fixture without a GPU: no firmware session, no channels.
use super::*;
use crate::dxgk::WddmAdapterContext;
use nv_win_core::gpu::oc_watchdog::{Reason, State};
use std::boxed::Box;

fn with_adapter(f: impl FnOnce(&mut WddmAdapterContext)) {
    use crate::dxgk::{
        rm_pool, DisplayEngine, DxgkInterface, GpuAdapter, MappedBar0, RmServer, SpinLock,
        WddmState,
    };
    let mut storage = Box::<WddmAdapterContext>::new_zeroed();
    let p = storage.as_mut_ptr();
    // SAFETY: the typed objects are written before a reference is made, as in AddDevice
    // and in the fixture of `contracts.rs`; the rest is zero-valid.
    let mut ctx = unsafe {
        (&raw mut (*p).dxgk_interface).write(DxgkInterface::empty());
        (&raw mut (*p).state_lock).write(SpinLock::uninit());
        (&raw mut (*p).bar0_map).write(MappedBar0::unmapped());
        (&raw mut (*p).adapter).write(GpuAdapter::new_added());
        (&raw mut (*p).rm_server).write(RmServer::new());
        (&raw mut (*p).device_group).write(rm_pool::DeviceGroup::default());
        (&raw mut (*p).wddm_state).write(WddmState::new());
        (&raw mut (*p).display).write(DisplayEngine::new());
        storage.assume_init()
    };
    unsafe { ctx.dispatch_mutex.init() };
    f(&mut ctx);
}

fn report(ctx: &WddmAdapterContext) -> [u32; STATE_WORDS] {
    let mut bytes = [0u8; STATE_WORDS * 4];
    assert_eq!(ctx.oc.report(&mut bytes), Some(STATE_WORDS * 4));
    core::array::from_fn(|i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()))
}

fn test_arming(force: u32) -> Arming {
    Arming {
        armed: true,
        limits: Limits::stricter(Some(40), Some(45)),
        force,
    }
}

#[test]
fn report_needs_the_whole_buffer_and_starts_idle() {
    with_adapter(|ctx| {
        assert_eq!(ctx.oc.report(&mut [0u8; STATE_WORDS * 4 - 1]), None);
        let words = report(ctx);
        assert_eq!(words[W_VERSION], 2);
        assert_eq!(words[W_STATE], State::Idle as u32);
        assert_eq!(words[W_BLOCKED], 0);
        assert!(!ctx.oc.blocked());
    });
}

#[test]
fn unarmed_poll_does_nothing_and_allocates_nothing() {
    with_adapter(|ctx| {
        let mut rt = Runtime::new();
        // The test bit is clear in this process unless a test of the switch sets it; the
        // period check alone keeps this call from doing anything.
        unsafe { rt.poll(ctx, 50_000) };
        assert!(rt.buf.is_null());
        assert!(!rt.active());
        assert_eq!(report(ctx)[W_TICKS], 0);
    });
}

/// Without a firmware session there is no reading: the sensor is lost after 500 ms, the
/// restore cannot be done, and the stop runs its steps. Nothing owns work, so step 2 ends it.
#[test]
fn lost_sensor_without_firmware_backs_off_then_stops_and_stays_stopped() {
    with_adapter(|ctx| {
        let mut rt = Runtime::new();
        let arming = test_arming(0);
        let mut t = 1000;
        unsafe { rt.tick(ctx, t, &arming) };
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Watching as u32);
        assert_eq!(words[W_ARMED], 3);
        assert_eq!((words[W_BACK_OFF_MC], words[W_STOP_MC]), (40_000, 45_000));
        assert_eq!(words[W_GPU_MC], NO_READING);
        assert_eq!(words[W_SOURCE], 0);
        for _ in 0..4 {
            t += 100;
            unsafe { rt.tick(ctx, t, &arming) };
            assert_eq!(report(ctx)[W_STATE], State::Watching as u32);
        }
        // 500 ms without a reading: back off; the restore fails without firmware, which
        // starts the stop.
        t += 100;
        unsafe { rt.tick(ctx, t, &arming) };
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Blocking as u32);
        assert_eq!(words[W_REASON], Reason::RestoreFailed as u32);
        assert_eq!(
            words[W_LAST_ACTION],
            Action::RestoreDefaults as u32 | 2 << 8
        );
        assert_eq!((words[W_BACK_OFFS], words[W_STOPS]), (1, 1));
        assert!(!ctx.oc.blocked());
        // Step 1.
        t += 100;
        unsafe { rt.tick(ctx, t, &arming) };
        assert!(ctx.oc.blocked());
        assert_eq!(report(ctx)[W_STATE], State::Preempting as u32);
        // Step 2: no channel owns work.
        t += 100;
        unsafe { rt.tick(ctx, t, &arming) };
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Stopped as u32);
        assert_eq!(words[W_DEEPEST_STEP], 2);
        assert_eq!(words[W_LAST_ACTION], Action::PreemptChannels as u32);
        // Five seconds later there is still no reading: step 5, and it stays.
        for _ in 0..60 {
            t += 100;
            unsafe { rt.tick(ctx, t, &arming) };
        }
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Unknown as u32);
        assert_eq!(words[W_REASON], Reason::StillHot as u32);
        assert_eq!(words[W_DEEPEST_STEP], 5);
        assert_eq!(words[W_BLOCKED], 1);
        assert_eq!(words[W_FLAGS] & 2, 2);
        assert_eq!(words[W_TICKS], words[W_MISSED]);
        assert!(rt.active());
        unsafe { rt.release() };
        assert!(rt.buf.is_null());
    });
}

/// With step 2 forced to fail, the two resets the driver does not have are asked for in
/// order and the watchdog ends in step 5 with submissions refused.
#[test]
fn forced_step_two_failure_walks_steps_three_and_four_to_five() {
    with_adapter(|ctx| {
        let mut rt = Runtime::new();
        let arming = test_arming(FORCE_SENSOR_LOST | FORCE_STEP2_FAILS);
        let mut seen = std::vec::Vec::new();
        let mut t = 1000;
        for _ in 0..16 {
            unsafe { rt.tick(ctx, t, &arming) };
            let words = report(ctx);
            if seen.last() != Some(&words[W_LAST_ACTION]) {
                seen.push(words[W_LAST_ACTION]);
            }
            t += 100;
        }
        assert_eq!(
            seen,
            [
                0,
                Action::RestoreDefaults as u32 | 2 << 8,
                Action::BlockSubmissions as u32,
                Action::PreemptChannels as u32 | 2 << 8,
                Action::AdapterReset as u32 | 3 << 8,
                Action::BusReset as u32 | 3 << 8,
                Action::DeclareUnknown as u32,
            ]
        );
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Unknown as u32);
        assert_eq!(words[W_REASON], Reason::ResetFailed as u32);
        assert_eq!(words[W_DEEPEST_STEP], 5);
        assert!(ctx.oc.blocked());
        // A restart of the device is what clears it.
        ctx.oc.reset();
        assert!(!ctx.oc.blocked());
        assert_eq!(report(ctx)[W_STATE], State::Idle as u32);
        unsafe { rt.release() };
    });
}

/// The test value that delays step 1: nothing is refused when step 1 is reported, and the
/// refusal is in place once step 2 has run, also when step 2 is forced to fail.
#[test]
fn delayed_block_refuses_only_after_step_two() {
    for extra in [0, FORCE_STEP2_FAILS] {
        with_adapter(|ctx| {
            let mut rt = Runtime::new();
            let arming = test_arming(FORCE_SENSOR_LOST | FORCE_BLOCK_AFTER_STEP2 | extra);
            let mut t = 1000;
            // Watching, lost after 500 ms, the failed restore starts the stop.
            for _ in 0..6 {
                unsafe { rt.tick(ctx, t, &arming) };
                t += 100;
            }
            assert_eq!(report(ctx)[W_STATE], State::Blocking as u32);
            // Step 1 reported done, nothing refused.
            unsafe { rt.tick(ctx, t, &arming) };
            t += 100;
            let words = report(ctx);
            assert_eq!(words[W_STATE], State::Preempting as u32);
            assert_eq!(words[W_LAST_ACTION], Action::BlockSubmissions as u32);
            assert!(!ctx.oc.blocked());
            // Step 2 has run: refused from here on.
            unsafe { rt.tick(ctx, t, &arming) };
            let words = report(ctx);
            assert_eq!(words[W_LAST_ACTION] & 0xff, Action::PreemptChannels as u32);
            assert!(ctx.oc.blocked());
            let expected = if extra == 0 {
                State::Stopped
            } else {
                State::AdapterReset
            };
            assert_eq!(words[W_STATE], expected as u32);
            unsafe { rt.release() };
        });
    }
}

/// Step 2 pending until its bound under the delayed refusal: nothing was refused while it
/// was asked again, and submissions are refused from the next step on.
#[test]
fn delayed_block_refuses_when_step_two_runs_out_of_time() {
    with_adapter(|ctx| {
        let mut rt = Runtime::new();
        let arming = test_arming(FORCE_SENSOR_LOST | FORCE_BLOCK_AFTER_STEP2);
        let mut t = 1000;
        for _ in 0..7 {
            unsafe { rt.tick(ctx, t, &arming) };
            t += 100;
        }
        assert_eq!(report(ctx)[W_STATE], State::Preempting as u32);
        // SAFETY: the mutex is resident in the fixture for the whole closure.
        let held =
            unsafe { crate::sync::DispatchMutex::acquire_resident(&raw const ctx.dispatch_mutex) };
        assert!(held.is_some());
        let mut pending = 0;
        for _ in 0..20 {
            unsafe { rt.tick(ctx, t, &arming) };
            t += 100;
            let words = report(ctx);
            if words[W_STATE] != State::Preempting as u32 {
                break;
            }
            assert_eq!(
                words[W_LAST_ACTION],
                Action::PreemptChannels as u32 | 1 << 8
            );
            assert!(!ctx.oc.blocked());
            pending += 1;
        }
        assert!(pending >= 1);
        assert_eq!(report(ctx)[W_STATE], State::AdapterReset as u32);
        // The step after the one that ran out of time begins the refusal.
        unsafe { rt.tick(ctx, t, &arming) };
        assert!(ctx.oc.blocked());
        for _ in 0..4 {
            t += 100;
            unsafe { rt.tick(ctx, t, &arming) };
        }
        let words = report(ctx);
        assert_eq!(words[W_STATE], State::Unknown as u32);
        assert_eq!(words[W_BLOCKED], 1);
        drop(held);
        unsafe { rt.release() };
    });
}

/// `Trial\OcHoldMs` replaces the hold of a back off inside its bounds, with the test bit only.
#[test]
fn test_hold_reaches_the_limits_only_with_the_test_bit() {
    use crate::hw_exec::{EXP_GIVEN, EXP_OC_WATCHDOG_TEST};
    use nv_win_core::gpu::oc_watchdog::{HOLD_MAX_MS, MIN_BACK_OFF_MS};
    configure(Some(40), Some(45), None, Some(u32::MAX));
    EXP_GIVEN.set(Some(0));
    let arming = Arming::current();
    assert!(!arming.armed);
    assert_eq!(arming.limits, Limits::DEFAULT);
    EXP_GIVEN.set(Some(EXP_OC_WATCHDOG_TEST));
    let arming = Arming::current();
    assert!(arming.armed);
    assert_eq!(arming.limits.hold_ms, HOLD_MAX_MS);
    configure(Some(40), Some(45), None, None);
    assert_eq!(Arming::current().limits.hold_ms, MIN_BACK_OFF_MS);
    configure(None, None, None, None);
    EXP_GIVEN.set(None);
}

#[test]
fn refused_submissions_are_counted() {
    with_adapter(|ctx| {
        assert_eq!(ctx.oc.count_refused(), 1);
        assert_eq!(ctx.oc.count_refused(), 2);
        assert_eq!(report(ctx)[W_REFUSED], 2);
    });
}

#[test]
fn forced_fault_backs_off_once_per_excursion() {
    with_adapter(|ctx| {
        let mut rt = Runtime::new();
        // A fault with no reading yet: the restore fails without firmware, as above.
        let arming = test_arming(FORCE_FAULT);
        unsafe { rt.tick(ctx, 1000, &arming) };
        assert_eq!(report(ctx)[W_STATE], State::Watching as u32);
        unsafe { rt.tick(ctx, 1100, &arming) };
        let words = report(ctx);
        assert_eq!(words[W_REASON], Reason::RestoreFailed as u32);
        assert_eq!(words[W_BACK_OFFS], 1);
        unsafe { rt.release() };
    });
}

#[test]
fn nothing_owns_work_without_a_channel_manager() {
    assert_eq!(work_pending(None), (false, false));
}

#[test]
fn a_deadline_is_passed_at_its_time_and_never_without_one() {
    assert!(!deadline_passed(None, u64::MAX));
    assert!(!deadline_passed(Some(1000), 999));
    assert!(deadline_passed(Some(1000), 1000));
}

#[test]
fn stop_channels_does_not_wait_for_a_held_dispatch_mutex() {
    with_adapter(|ctx| {
        // SAFETY: the mutex is resident in the fixture for the whole closure.
        let held =
            unsafe { crate::sync::DispatchMutex::acquire_resident(&raw const ctx.dispatch_mutex) };
        assert!(held.is_some());
        // The timed wait gives up: the watchdog asks again inside the step's bound.
        assert_eq!(unsafe { stop_channels(ctx) }, StepResult::Pending);
        drop(held);
        assert_eq!(unsafe { stop_channels(ctx) }, StepResult::Done);
    });
}

#[test]
fn stop_channels_past_its_deadline_fails_the_step_and_touches_no_channel() {
    use crate::dxgk::HwExecManager;
    use core::sync::atomic::Ordering;
    with_adapter(|ctx| {
        ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
        assert!(!ctx.hw_exec.is_null());
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        ch.in_use = true;
        ch.context_handle = 0xc000_0002;
        ch.node_ordinal = 0;
        ch.submitted_fence.store(7, Ordering::Release);
        ch.notified_fence.store(6, Ordering::Release);
        // A deadline that is already over when the locks are held.
        assert_eq!(unsafe { stop_channels_until(ctx, 0) }, StepResult::Failed);
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        assert!(ch.in_use);
        assert_eq!(
            (
                ch.submitted_fence.load(Ordering::Acquire),
                ch.notified_fence.load(Ordering::Acquire)
            ),
            (Some(7), Some(6))
        );
        // Both locks were given back.
        assert!(unsafe { ctx.dispatch_mutex.acquire() }.is_some());
        assert!(crate::dxgk::GspLockGuard::try_acquire(&ctx.gsp_lock).is_some());
    });
}

#[test]
fn a_quarantined_channel_is_not_a_confirmed_stop() {
    use crate::dxgk::HwExecManager;
    assert_eq!(stop_verdict(true, 0), (1, StepResult::Done));
    assert_eq!(stop_verdict(true, 1), (5, StepResult::Failed));
    assert_eq!(stop_verdict(false, 0), (2, StepResult::Failed));
    assert_eq!(stop_verdict(false, 2), (2, StepResult::Failed));
    with_adapter(|ctx| {
        ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
        assert!(!ctx.hw_exec.is_null());
        // No channel owns work: done.
        assert_eq!(unsafe { stop_channels(ctx) }, StepResult::Done);
        // A channel whose release got no reply: it owns no work any more, but its
        // stop was never confirmed, so the step fails and the watchdog goes on.
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        ch.in_use = true;
        ch.stuck = true;
        ch.node_ordinal = 4;
        assert_eq!(
            work_pending(unsafe { ctx.hw_exec.as_ref() }),
            (false, false)
        );
        assert_eq!(unsafe { stop_channels(ctx) }, StepResult::Failed);
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        ch.in_use = false;
        ch.stuck = false;
        assert_eq!(unsafe { stop_channels(ctx) }, StepResult::Done);
        unsafe { crate::nt::ExFreePoolWithTag(ctx.hw_exec.cast(), crate::nt::NVWIN_POOL_TAG) };
        ctx.hw_exec = core::ptr::null_mut();
    });
}
