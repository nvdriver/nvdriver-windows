//! `Trial\HwQueues`: the queue DDIs on a fixture without a GPU.
use super::*;
use crate::dxgk::{
    dxgk_ddi_create_hw_queue, dxgk_ddi_destroy_hw_queue, dxgk_ddi_get_node_metadata,
    dxgk_ddi_submit_command_to_hw_queue, DxgkArgCreateHwQueue, DxgkArgSubmitCommandToHwQueue,
    WddmAdapterContext, WddmContextWrapper, WddmHwQueueWrapper,
};
use crate::dxgk::{dxgk_ddi_reset_engine, dxgk_ddi_reset_from_timeout, Pvoid};
use core::ptr::from_mut;
use nv_win_core::scheduler::hw_queue::State;
use std::boxed::Box;

#[path = "hwq_channel.rs"]
mod channel;

const NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;

fn with_adapter(mode: Option<u32>, f: impl FnOnce(&mut WddmAdapterContext)) {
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
    configure(mode);
    f(&mut ctx);
    configure(None);
}

fn context(ctx: &mut WddmAdapterContext, handle: u32, node: u32) -> Box<WddmContextWrapper> {
    let mut c: Box<WddmContextWrapper> = unsafe { Box::new(core::mem::zeroed()) };
    c.adapter = from_mut(ctx);
    c.handle = handle;
    c.node_ordinal = node;
    c
}

fn create(c: &mut WddmContextWrapper) -> *mut WddmHwQueueWrapper {
    let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
    a.hw_queue_progress_fence_gpu_va = 0x20000;
    assert_eq!(
        unsafe { dxgk_ddi_create_hw_queue(from_mut(c).cast(), &mut a) },
        0
    );
    assert!(!a.h_hw_queue.is_null());
    a.h_hw_queue.cast()
}

fn submit(ctx: &mut WddmAdapterContext, queue: *mut WddmHwQueueWrapper, progress: u64) -> i32 {
    let mut private = [0u64; 0x80];
    let mut a: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
    a.h_hw_queue = queue.cast();
    a.hw_queue_progress_fence_id = progress;
    a.dma_buffer_virtual_address = 0x10_0000;
    a.dma_buffer_size = 0x100;
    a.dma_buffer_private_data = from_mut(&mut private).cast();
    a.dma_buffer_private_data_size = 0x400;
    unsafe { dxgk_ddi_submit_command_to_hw_queue(from_mut(ctx).cast(), &a) }
}

#[test]
fn queue_tracking_is_local_to_the_test_fixture() {
    with_adapter(Some(TRACK), |_| {
        assert!(!std::thread::spawn(tracking).join().unwrap());
        assert!(tracking());
    });
}

#[test]
fn mode_keeps_only_its_bits_and_advertises_only_with_both() {
    assert_eq!(configure(None), 0);
    assert!(!tracking());
    assert_eq!(configure(Some(0xffff_fff0)), 0);
    assert_eq!(configure(Some(0xffff_ffff)), TRACK | ADVERTISE);
    assert!(tracking());
    // Trial bits cannot bypass registration or reset/quarantine readiness.
    CALLBACKS_READY.store(true, Ordering::Release);
    for node in 0..8 {
        assert!(!advertised(node));
    }
    CALLBACKS_READY.store(false, Ordering::Release);
    configure(None);
    // The rule itself.
    assert!(advertised_in(TRACK | ADVERTISE, true, NODE));
    assert!(!advertised_in(ADVERTISE, true, NODE));
    assert!(!advertised_in(TRACK, true, NODE));
    assert!(!advertised_in(TRACK | ADVERTISE, true, NODE + 1));
    assert!(!advertised_in(TRACK | ADVERTISE, false, NODE));
}

#[test]
fn callback_gate_requires_27_and_every_scheduler_slot() {
    let mut slots = [core::ptr::dangling_mut(); 15];
    assert!(!callbacks_present(0xb004, true, &slots));
    assert!(!callbacks_present(0xc004, false, &slots));
    assert!(callbacks_present(0xc004, true, &slots));
    for i in [3, 4, 5, 6, 7, 8, 14] {
        slots[i] = core::ptr::null_mut();
        assert!(!callbacks_present(0xc004, true, &slots));
        slots[i] = core::ptr::dangling_mut();
    }
}

#[test]
fn switch_off_uses_the_old_model_and_leaves_the_table_empty() {
    with_adapter(None, |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let q = create(&mut c);
        assert!(!unsafe { &*q }.tracked);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
        assert_eq!(ctx.wddm_state.hwq.created, 0);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
}

#[test]
fn node_metadata_is_unchanged_in_every_mode_without_a_vector() {
    let mut off = [0u8; 0x4a];
    with_adapter(None, |ctx| {
        assert_eq!(
            unsafe { dxgk_ddi_get_node_metadata(from_mut(ctx).cast(), 0, off.as_mut_ptr().cast()) },
            0
        );
    });
    assert_eq!(off[0x44..0x48], [0; 4]);
    for mode in [TRACK, ADVERTISE, TRACK | ADVERTISE] {
        let mut on = [0xffu8; 0x4a];
        with_adapter(Some(mode), |ctx| {
            assert_eq!(
                unsafe {
                    dxgk_ddi_get_node_metadata(from_mut(ctx).cast(), 0, on.as_mut_ptr().cast())
                },
                0
            );
        });
        assert_eq!(on[..], off[..], "mode {mode:#x}");
    }
}

#[test]
fn tracked_queue_is_created_on_its_context_node_and_destroyed() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 3);
        let a = create(&mut c);
        let b = create(&mut c);
        let (ha, hb) = unsafe { ((*a).handle, (*b).handle) };
        assert!(unsafe { (*a).tracked && (*b).tracked });
        assert_ne!(ha, hb);
        assert_eq!(ctx.wddm_state.hwq.state(ha), State::Live);
        assert_eq!(ctx.wddm_state.hwq.nodes(), 1 << 3);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 2);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(a.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.state(ha), State::Free);
        assert_eq!(ctx.wddm_state.hwq.state(hb), State::Live);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(b.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
}

#[test]
fn submission_to_an_unbound_queue_is_refused_and_claims_nothing() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let q = create(&mut c);
        let h = unsafe { (*q).handle };
        // The fixture's BAR is unmapped: a register write would fault here.
        assert_eq!(submit(ctx, q, 1), NOT_SUPPORTED);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 0);
        assert_eq!(ctx.wddm_state.hwq.submissions, 0);
        assert_eq!(ctx.wddm_state.hw_queue_submissions, 0);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
    });
}

#[test]
fn a_bound_queue_with_unknown_private_data_starts_no_work() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let q = create(&mut c);
        let h = unsafe { (*q).handle };
        // A submission whose private data is not admitted: the accepted
        // value is taken back, in order, so a later value is still valid.
        ctx.wddm_state.hwq.bind(h, 0x55);
        assert_eq!(submit(ctx, q, 7), NOT_SUPPORTED);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 0);
        // An older value than one really in flight is refused by the table.
        assert_eq!(ctx.wddm_state.hwq.accept(h, 9), Ok(0x55));
        assert_ne!(submit(ctx, q, 9), 0);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 9);
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 1);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
}

#[test]
fn a_held_queue_refuses_work_and_survives_its_destroy_until_the_release() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 4);
        let q = create(&mut c);
        let h = unsafe { (*q).handle };
        ctx.wddm_state.hwq.bind(h, 0x21);
        ctx.wddm_state.hwq.accept(h, 1).unwrap();
        // What the timeout path does with a channel it cannot release (#286).
        assert!(ctx.wddm_state.hwq.hold(0x21));
        assert_ne!(submit(ctx, q, 2), 0);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 1);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 1);
        assert!(ctx.wddm_state.hwq.release_held(0x21));
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
}

#[test]
fn engine_reset_reports_the_lost_work_of_that_node_once() {
    use nv_win_core::scheduler::hw_queue::Progress;
    with_adapter(Some(TRACK), |ctx| {
        let mut c3 = context(ctx, 0xc000_0001, 3);
        let mut c4 = context(ctx, 0xc000_0002, 4);
        let (a, b) = (create(&mut c3), create(&mut c4));
        let (ha, hb) = unsafe { ((*a).handle, (*b).handle) };
        let t = &mut ctx.wddm_state.hwq;
        t.bind(ha, 1);
        t.bind(hb, 2);
        t.accept(ha, 5).unwrap();
        t.accept(hb, 6).unwrap();
        let mut out = [Progress {
            handle: 0,
            node: 0,
            value: 0,
        }; 2];
        assert_eq!(t.engine_reset(3, &mut out), 1);
        assert_eq!((out[0].handle, out[0].value), (ha, 5));
        assert_eq!(t.engine_reset(3, &mut out), 0);
        assert_eq!(t.in_flight(hb), 1);
        for q in [a, b] {
            assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        }
    });
}

#[test]
fn destroying_a_context_drops_the_queues_dxgkrnl_left() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let mut other = context(ctx, 0xc000_0002, 0);
        let q = create(&mut c);
        let keep = create(&mut other);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 2);
        // What `DxgkDdiDestroyContext` does for the context's handle.
        ctx.wddm_state.hwq.drop_context(0xc000_0001, |_, _| {});
        assert_eq!(ctx.wddm_state.hwq.in_use(), 1);
        // The stale queue handle is destroyed without touching the other.
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        assert_eq!(ctx.wddm_state.hwq.in_use(), 1);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(keep.cast()) }, 0);
    });
}

/// A node reports hardware queues only if the interrupt routine can
/// announce their completions.
#[test]
fn a_node_takes_hardware_queues_only_with_a_vector() {
    let mut vectors = [0; nv_win_core::gpu::intr_table::VECTORS];
    let asked = advertised_in(TRACK | ADVERTISE, true, NODE);
    with_adapter(None, |ctx| {
        let state = &ctx.gsp_lock.intr;
        // No table (`Trial\IntrCompletion` off or a refused read).
        assert!(!opt_in(asked, state));
        assert!(!reported(asked, state, NODE));
        // Another node's vector does not do.
        vectors[1] = 1 << (NODE + 1);
        state.map_vectors(&vectors);
        assert!(!opt_in(asked, state));
        vectors[0] = 1 << NODE;
        state.map_vectors(&vectors);
        // Not asked for: a reachable node stays unmarked.
        assert!(!opt_in(false, state));
        assert!(!state.has_hw_node(NODE));
        assert!(opt_in(asked, state));
        assert!(reported(asked, state, NODE));
        assert!(!reported(asked, state, NODE + 1));
        assert!(!reported(asked, state, u32::MAX));
        assert!(!reported(false, state, NODE));
    });
}

unsafe extern "system" fn run_at_once(
    _device: Pvoid,
    routine: unsafe extern "system" fn(Pvoid) -> u8,
    context: Pvoid,
    _message: u32,
    returned: *mut u8,
) -> i32 {
    unsafe { *returned = routine(context) };
    0
}

/// A queue on `node` with one submission in flight.
fn busy_queue(ctx: &mut WddmAdapterContext, node: u32) -> u32 {
    let handle = ctx.wddm_state.hwq.create(7, node).unwrap();
    ctx.wddm_state.hwq.bind(handle, handle);
    ctx.wddm_state.hwq.accept(handle, 1).unwrap();
    handle
}

/// Until invalidation and release are proved, resets must preserve the work.
#[test]
fn resets_refuse_while_hardware_queues_exist() {
    with_adapter(Some(TRACK), |ctx| {
        ctx.adapter.lifecycle = nv_win_core::gpu::AdapterLifecycle::Started;
        ctx.access.bind();
        ctx.dxgk_interface.dxgk_cb_synchronize_execution = Some(run_at_once);
        let (a, b) = (busy_queue(ctx, NODE), busy_queue(ctx, 1));
        let mut arg = [NODE, 0, 0];
        let status =
            unsafe { dxgk_ddi_reset_engine(from_mut(ctx).cast(), arg.as_mut_ptr().cast()) };
        assert_ne!(status, 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(a), 1);
        assert_eq!(ctx.wddm_state.hwq.in_flight(b), 1);
        assert_ne!(
            unsafe { dxgk_ddi_reset_from_timeout(from_mut(ctx).cast()) },
            0
        );
        assert_eq!(ctx.wddm_state.hwq.in_flight(a), 1);
        assert_eq!(ctx.wddm_state.hwq.in_flight(b), 1);
    });
}

#[test]
fn a_queue_channel_key_is_no_context_handle() {
    assert_eq!(channel_key(1), 0x4000_0001);
    assert_eq!(channel_key(u32::MAX), 0x7fff_ffff);
}

/// Channels that finish what `reached` says and take `room` submissions.
struct Fake {
    reached: u32,
    room: usize,
    gone: bool,
    sent: std::vec::Vec<(u32, usize, u32)>,
}

impl run::Channels for Fake {
    fn completed(&mut self, _key: u32) -> Option<u32> {
        (!self.gone).then_some(self.reached)
    }

    fn submit(&mut self, key: u32, entries: &[u64], fence: u32) -> run::Sent {
        if self.gone {
            return run::Sent::Gone;
        }
        if self.room == 0 {
            return run::Sent::Busy;
        }
        self.room -= 1;
        self.sent.push((key, entries.len(), fence));
        run::Sent::Yes
    }
}

fn queued(table: &mut Table, ring: &mut run::Run, handle: u32, progress: u64) {
    let key = table.accept(handle, progress).unwrap();
    assert!(ring.push(handle, key, progress, 0x1_0000, 0x100));
}

#[test]
fn submissions_leave_in_order_and_retire_at_the_semaphore() {
    let mut table = Table::new();
    let mut ring = unsafe { Box::<run::Run>::new_zeroed().assume_init() };
    let a = table.create(1, 0).unwrap();
    let b = table.create(1, 0).unwrap();
    assert_eq!(table.bind(a, 7), nv_win_abi::NvStatus::OK);
    assert_eq!(table.bind(b, 8), nv_win_abi::NvStatus::OK);
    queued(&mut table, &mut ring, a, 1);
    queued(&mut table, &mut ring, a, 2);
    queued(&mut table, &mut ring, b, 5);
    let mut gpu = Fake {
        reached: 0,
        room: 1,
        gone: false,
        sent: std::vec::Vec::new(),
    };
    // No room: the second of `a` and, in the same pass, `b` wait.
    assert_eq!(ring.drain(&mut table, &mut gpu), 2);
    assert_eq!(gpu.sent, [(7, 1, 1)]);
    gpu.room = 2;
    assert_eq!(ring.drain(&mut table, &mut gpu), 0);
    assert_eq!(gpu.sent, [(7, 1, 1), (7, 1, 2), (8, 1, 1)]);
    assert_eq!((table.in_flight(a), table.in_flight(b)), (2, 1));
    gpu.reached = 1;
    ring.drain(&mut table, &mut gpu);
    assert_eq!((table.in_flight(a), table.in_flight(b)), (1, 0));
    // A channel that went away takes its work with it, without a result.
    gpu.gone = true;
    ring.drain(&mut table, &mut gpu);
    assert_eq!(table.in_flight(a), 1);
    ring.forget(a);
}

#[test]
fn a_range_is_split_into_gp_entries() {
    assert_eq!(run::entries(0x1_0000, 0x100).map(|e| e.1), Some(1));
    assert_eq!(run::entries(0x1_0000, 0x100_0000).map(|e| e.1), Some(3));
    assert!(run::entries(0x1_0000, 0).is_none());
    assert!(run::entries(0x1_0002, 0x100).is_none());
    assert!(run::entries(0x1_0000, 0xffff_fffc).is_none());
}

#[test]
fn private_data_with_its_own_ring_is_refused() {
    let mut p = [0u8; 0x180];
    assert!(!run::admits(&p));
    p[..4].copy_from_slice(&nv_win_abi::wddm::NVL_ESC_SIGNATURE.to_le_bytes());
    p[6] = 1;
    p[0xc] = 0x10;
    assert!(run::admits(&p[..0x10]));
    p[0xc] = 0x30;
    assert!(run::admits(&p));
    assert!(!run::admits(&p[..0x100]));
    p[0x178] = 4;
    assert!(!run::admits(&p));
}

#[test]
fn a_reset_takes_the_channel_and_the_queue_refuses_work_after_it() {
    with_adapter(Some(TRACK), |ctx| {
        // No channel is live: only the bookkeeping is under test.
        let mut hw = unsafe { Box::<crate::hw_exec::HwExecManager>::new_zeroed().assume_init() };
        ctx.hw_exec = &raw mut *hw;
        let busy = ctx.wddm_state.hwq.create(1, 0).unwrap();
        let idle = ctx.wddm_state.hwq.create(1, 0).unwrap();
        ctx.wddm_state.hwq.bind(busy, channel_key(busy));
        ctx.wddm_state.hwq.bind(idle, channel_key(idle));
        ctx.wddm_state.hwq.accept(busy, 1).unwrap();
        unsafe { crate::dxgk::reset_queue_channels(ctx, Some(0)) };
        assert_eq!(ctx.wddm_state.hwq.state(busy), State::Held);
        assert_eq!(ctx.wddm_state.hwq.state(idle), State::Live);
        assert!(ctx.wddm_state.hwq.accept(busy, 2).is_err());
        unsafe { crate::dxgk::reset_queue_channels(ctx, None) };
        assert_eq!(ctx.wddm_state.hwq.state(idle), State::Held);
        ctx.hw_exec = core::ptr::null_mut();
    });
}

#[test]
fn present_refuses_a_call_without_a_copy_in_both_queue_models() {
    for mode in [None, Some(TRACK)] {
        with_adapter(mode, |ctx| {
            let mut c = context(ctx, 1, 0);
            let queue = create(&mut c);
            // x64 DXGKARG_PRESENT through pPrivateDriverData.
            let mut args = [0u64; 0xa8 / 8];
            args[0] = 0x1234_0000;
            args[1] = 0x1000;
            let before = args;
            let status = unsafe {
                crate::dxgk::dxgk_ddi_present_to_hw_queue(queue.cast(), args.as_mut_ptr().cast())
            };
            assert_eq!(status, NOT_SUPPORTED, "mode {mode:?}");
            assert_eq!(args, before);
            assert_eq!(
                unsafe {
                    crate::dxgk::dxgk_ddi_present_to_hw_queue(queue.cast(), core::ptr::null_mut())
                },
                0xc000_000du32 as i32
            );
            assert_eq!(
                unsafe {
                    crate::dxgk::dxgk_ddi_present_to_hw_queue(
                        core::ptr::null_mut(),
                        args.as_mut_ptr().cast(),
                    )
                },
                0xc000_0008u32 as i32
            );
            let owner = unsafe { core::mem::take(&mut (*queue).owner) };
            let status = unsafe {
                crate::dxgk::dxgk_ddi_present_to_hw_queue(queue.cast(), args.as_mut_ptr().cast())
            };
            unsafe { (*queue).owner = owner };
            assert_eq!(status, 0xc000_0008u32 as i32);
            assert_eq!(args, before);
            assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) }, 0);
        });
    }
}

#[test]
fn queue_present_checks_the_optional_driver_header_before_dma() {
    const ILLEGAL: i32 = 0xc000_001du32 as i32;
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 1, 0);
        let queue = create(&mut c);
        let check = |size: u32, data: *const u8, expected| {
            let mut args = [0u64; 0xa8 / 8];
            args[0x68 / 8] = 1 << 32; // Blt
            args[0] = 0x1000; // Without allocations nothing is written there.
            args[0x98 / 8] = u64::from(size);
            args[0xa0 / 8] = data as u64;
            let before = args;
            let result = unsafe {
                crate::dxgk::dxgk_ddi_present_to_hw_queue(queue.cast(), args.as_mut_ptr().cast())
            };
            assert_eq!(result, expected);
            assert_eq!(args, before);
        };
        check(1, core::ptr::null(), NOT_SUPPORTED);
        let mut data = [0u8; 0xc8];
        let data = &mut data[1..];
        for size in [0, 1, 0x10, 0x1b, 0x1d, 0xc6] {
            check(
                size,
                data.as_ptr(),
                if size == 0 { NOT_SUPPORTED } else { ILLEGAL },
            );
        }
        for size in [0x1cu32, 0xc7] {
            for (i, word) in [0x4e56_4441, 0x0001_ffff, size, 1].into_iter().enumerate() {
                data[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            check(size, data.as_ptr(), NOT_SUPPORTED);
            for at in [0, 6, 8, 12] {
                data[at] ^= 1;
                check(size, data.as_ptr(), ILLEGAL);
                data[at] ^= 1;
            }
        }
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) }, 0);
    });
}

/// The path of a present: `DxgkDdiSignalMonitoredFence` writes the record and
/// the release into the buffer, and the queue submission takes that record.
#[test]
fn a_present_buffer_with_the_signal_record_is_admitted() {
    let mut private = [0xffu8; nv_win_core::scheduler::monitored_fence::PRIVATE_BYTES];
    assert!(!run::admits_kernel(&private));
    nv_win_core::scheduler::monitored_fence::initialize_private(&mut private, 0x1000, 0x2000, 1, 2);
    assert!(run::admits_kernel(&private));
    // As a user-mode record it has no header.
    assert!(!run::admits(&private));
}

#[test]
fn waiting_work_of_a_queue_can_be_dropped_and_is_not_finished() {
    let mut table = Table::new();
    let mut ring = unsafe { Box::<run::Run>::new_zeroed().assume_init() };
    let a = table.create(1, 0).unwrap();
    table.bind(a, 7);
    queued(&mut table, &mut ring, a, 1);
    ring.drop_waiting(a);
    let mut gpu = Fake {
        reached: u32::MAX / 4,
        room: 1,
        gone: false,
        sent: std::vec::Vec::new(),
    };
    assert_eq!(ring.drain(&mut table, &mut gpu), 0);
    assert!(gpu.sent.is_empty());
    assert_eq!(table.in_flight(a), 1);
}

/// A signal record cannot bypass the hardware-queue readiness guard.
#[test]
fn a_signalled_present_buffer_is_refused_until_queues_are_ready() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 1, 0);
        let queue = create(&mut c);
        let h = unsafe { (*queue).handle };
        ctx.wddm_state.hwq.bind(h, channel_key(h));
        let mut dma = Box::new(Page([0; 0x1000]));
        let mut private = [0u64; 0x100];
        let mut signal: crate::dxgk::DxgkArgSignalMonitoredFence = unsafe { core::mem::zeroed() };
        signal.kernel_submission_type = 1;
        signal.p_dma_buffer = dma.0.as_mut_ptr().cast();
        signal.dma_buffer_gpu_va = 0x10_0000;
        signal.dma_size = 0x1000;
        signal.p_dma_buffer_private_data = private.as_mut_ptr().cast();
        signal.dma_buffer_private_data_size = 0x800;
        signal.monitored_fence_gpu_va = 0x20000;
        signal.monitored_fence_value = 1;
        signal.h_hw_queue = queue.cast();
        let status = unsafe {
            crate::dxgk::dxgk_ddi_signal_monitored_fence(from_mut(&mut *c).cast(), &mut signal)
        };
        assert_eq!(status, 0);
        let written = 0x1000 - signal.dma_size;
        assert_ne!(written, 0);
        let mut a: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
        a.h_hw_queue = queue.cast();
        a.hw_queue_progress_fence_id = 1;
        a.dma_buffer_virtual_address = 0x10_0000;
        a.dma_buffer_size = written;
        a.dma_buffer_private_data = private.as_mut_ptr().cast();
        a.dma_buffer_private_data_size = 0x800;
        let adapter: Pvoid = from_mut(ctx).cast();
        // Without the flag it is read as user-mode data, which it is not.
        assert_eq!(
            unsafe { dxgk_ddi_submit_command_to_hw_queue(adapter, &a) },
            NOT_SUPPORTED
        );
        a.flags = 2;
        assert_eq!(
            unsafe { dxgk_ddi_submit_command_to_hw_queue(adapter, &a) },
            NOT_SUPPORTED
        );
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 0);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
    });
}

#[repr(C, align(4096))]
struct Page([u8; 0x1000]);

#[test]
fn a_full_ring_refuses_and_takes_the_value_back() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let q = create(&mut c);
        let h = unsafe { (*q).handle };
        ctx.wddm_state.hwq.bind(h, 0x55);
        for i in 0..run::RING as u64 {
            assert!(ctx.hwq_run.push(u32::MAX, 0x55, i, 0x1_0000, 0x100));
        }
        let mut private = [0u8; 0x400];
        private[..4].copy_from_slice(&nv_win_abi::wddm::NVL_ESC_SIGNATURE.to_le_bytes());
        private[6] = 1;
        private[0xc] = 0x10;
        let mut a: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
        a.h_hw_queue = q.cast();
        a.hw_queue_progress_fence_id = 7;
        a.dma_buffer_virtual_address = 0x10_0000;
        a.dma_buffer_size = 0x100;
        a.dma_buffer_private_data = private.as_mut_ptr().cast();
        a.dma_buffer_private_data_size = 0x400;
        let submit = |ctx: &mut WddmAdapterContext| unsafe {
            crate::dxgk::submit_to_tracked_queue_inner(ctx, h, &a)
        };
        assert_ne!(submit(ctx), 0);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 0);
        // With room again the same value is taken.
        ctx.hwq_run.forget(u32::MAX);
        assert_eq!(submit(ctx), 0);
        assert_eq!(ctx.wddm_state.hwq.submitted(h), 7);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
    });
}
