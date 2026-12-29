//! `Trial\HwQueues`: the queue DDIs on a fixture without a GPU.
use super::*;
use crate::dxgk::{
    dxgk_ddi_create_hw_queue, dxgk_ddi_destroy_hw_queue, dxgk_ddi_get_node_metadata,
    dxgk_ddi_submit_command_to_hw_queue, DxgkArgCreateHwQueue, DxgkArgSubmitCommandToHwQueue,
    WddmAdapterContext, WddmContextWrapper, WddmHwQueueWrapper,
};
use core::ptr::from_mut;
use nv_win_core::scheduler::hw_queue::State;
use std::boxed::Box;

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
    ctx.hwq_mode = unsafe {
        Mode::start(
            &ctx.dxgk_interface,
            mode.unwrap_or(0),
            SUBMIT_READY,
            &ctx.gsp_lock.intr,
        )
    };
    f(&mut ctx);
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
fn trial_bits_cannot_override_readiness() {
    for mask in (0..=7).chain([0xffff_fff8, u32::MAX]) {
        with_adapter(Some(mask), |ctx| {
            assert_eq!(ctx.hwq_mode.tracking, mask & TRACK != 0);
            assert!(!ctx.hwq_mode.enabled, "mask {mask}");
        });
    }
    // The binding names the context's channel slot and the member.
    assert_eq!(binding_parts(binding(63, 14)), (63, 14));
    assert_ne!(binding(0, 0), 0);
}

#[test]
fn feature_zero_requires_the_complete_interface_and_explicit_permission() {
    use crate::dxgk::{contracts, intr};
    use nv_win_core::gpu::intr_table::VECTORS;

    #[repr(C)]
    #[derive(Default)]
    struct Reply {
        trace: contracts::InterruptTrace,
        calls: u32,
        status: i32,
        enabled: u8,
        clean: bool,
    }
    unsafe extern "system" fn query(p: *mut Feature) -> i32 {
        let arg = unsafe { &mut *p };
        let r = unsafe { &mut *arg.device.cast::<Reply>() };
        r.calls += 1;
        r.clean = arg.id == 0 && arg.enabled == 0 && arg.reserved == [0; 3];
        arg.enabled = r.enabled;
        r.status
    }
    let mut reply = Reply::default();
    let mut table: Interface26 = unsafe { core::mem::zeroed() };
    table.prefix.size = size_of::<Interface26>() as u32;
    table.prefix.version = DXGKDDI_INTERFACE_VERSION_WDDM2_6;
    let interrupts = intr::State::new();
    let start = |table: &Interface26, mask, ready| unsafe {
        Mode::start(core::ptr::from_ref(table).cast(), mask, ready, &interrupts)
    };
    table.prefix.device_handle = (&raw mut reply).cast();
    contracts::set_interrupt_callbacks(&mut table.prefix);
    table.is_feature_enabled = Some(query);
    table.prefix.dxgk_cb_notify_dpc = Some(contracts::dpc_notify);
    let mut vectors = [0; VECTORS];
    vectors[2] = 1 << (NODE + 1);
    interrupts.map_vectors(&vectors);
    assert!(!start(&table, 7, true).enabled);
    vectors[2] |= 1 << NODE;
    interrupts.map_vectors(&vectors);
    let complete = table.prefix;
    table.prefix.dxgk_cb_notify_dpc = None;
    assert!(!start(&table, 7, true).enabled);
    table.prefix = complete;
    table.is_feature_enabled = None;
    assert!(!start(&table, 7, true).enabled);
    table.is_feature_enabled = Some(query);
    table.prefix.device_handle = core::ptr::null_mut();
    assert!(!start(&table, 7, true).enabled);
    table.prefix.device_handle = (&raw mut reply).cast();
    for mask in 0..=7 {
        assert!(!start(&table, mask, SUBMIT_READY).enabled);
        if mask != 7 {
            assert!(!start(&table, mask, true).enabled);
        }
    }
    table.prefix.size -= 1;
    assert!(!start(&table, 7, true).enabled);
    table.prefix.size += 1;
    table.prefix.version = nv_win_abi::wddm::DXGKDDI_INTERFACE_VERSION_WDDM2_5;
    assert!(!start(&table, 7, true).enabled);
    assert_eq!(reply.calls, 0);
    table.prefix.version = DXGKDDI_INTERFACE_VERSION_WDDM2_6;
    for (status, enabled, expected) in [(0, 0, false), (-1, 1, false), (0, 2, false), (1, 1, true)]
    {
        reply.status = status;
        reply.enabled = enabled;
        reply.clean = false;
        let mode = start(&table, 7, true);
        assert!(reply.clean && mode.tracking);
        assert_eq!(mode.advertised(NODE), expected);
        assert!(!mode.advertised(NODE + 1));
        assert_eq!(interrupts.wants_interrupts(), expected);
    }
    assert_eq!(reply.calls, 4);
    unsafe { interrupts.open() };
    assert!(!interrupts.wants_interrupts());
    assert!(!interrupts.covers(1 << NODE));
}

#[test]
fn queue_present_checks_the_owner_and_optional_header_before_dma() {
    use crate::dxgk::dxgk_ddi_present_to_hw_queue as present;
    const INVALID_HANDLE: i32 = 0xc000_0008u32 as i32;
    const ILLEGAL: i32 = 0xc000_001du32 as i32;
    let null = core::ptr::null_mut();
    assert_eq!(unsafe { present(null, null) }, INVALID_HANDLE);
    for mode in [None, Some(TRACK)] {
        with_adapter(mode, |ctx| {
            let mut c = context(ctx, 0xc000_0001, 0);
            let q = create(&mut c);
            let check = move |size: u32, data: *const u8, expected| {
                let mut args = [0u64; 0xa8 / 8];
                args[0x68 / 8] = 1 << 32; // Blt
                args[0x98 / 8] = u64::from(size);
                args[0xa0 / 8] = data as u64;
                let before = args;
                let status = unsafe { present(q.cast(), args.as_mut_ptr().cast()) };
                assert_eq!(status, expected);
                assert_eq!(args, before);
            };
            let owner = unsafe { core::mem::take(&mut (*q).owner) };
            check(0, core::ptr::null(), INVALID_HANDLE);
            unsafe { (*q).owner = owner };
            assert_eq!(unsafe { present(q.cast(), null) }, 0xc000_000du32 as i32);
            check(1, core::ptr::null(), NOT_SUPPORTED);
            let mut bytes = [0u8; 0xc8];
            let data = &mut bytes[1..];
            check(0, data.as_ptr(), NOT_SUPPORTED);
            check(0xc6, data.as_ptr(), ILLEGAL);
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
            assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        });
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
fn another_adapter_cannot_change_tracking_on_the_first() {
    with_adapter(Some(TRACK), |first| {
        with_adapter(None, |second| {
            for (ctx, expected) in [(first, true), (second, false)] {
                let mut c = context(ctx, 0xc000_0001, 0);
                let q = create(&mut c);
                let tracked = unsafe { (*q).tracked };
                assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
                assert_eq!(tracked, expected);
            }
        });
    });
}

#[test]
fn trial_mode_keeps_node_metadata_unchanged() {
    let mut off = [0u8; 0x4a];
    with_adapter(None, |ctx| {
        assert_eq!(
            unsafe { dxgk_ddi_get_node_metadata(from_mut(ctx).cast(), 0, off.as_mut_ptr().cast()) },
            0
        );
    });
    assert_eq!(off[0x44..0x48], [0; 4]);
    for mode in 0..=(TRACK | ADVERTISE | BIND) {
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
fn a_queue_that_gets_no_channel_stays_refused_and_its_record_untouched() {
    // The fixture has no GPU session: the bind bit cannot give a channel.
    with_adapter(Some(TRACK | BIND), |ctx| {
        let mut c = context(ctx, 7, 0);
        let mut record = queue_record(0x1900);
        let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
        a.private_driver_data_size = 0xB4;
        a.p_private_driver_data = record.as_mut_ptr().cast();
        assert_eq!(
            unsafe { dxgk_ddi_create_hw_queue(from_mut(&mut *c).cast(), &mut a) },
            0
        );
        assert_eq!(record, queue_record(0x1900));
        let q = a.h_hw_queue.cast::<WddmHwQueueWrapper>();
        let handle = unsafe { (*q).handle };
        assert_eq!(ctx.wddm_state.hwq.binding(handle), None);
        assert_eq!(submit(ctx, q, 1), NOT_SUPPORTED);
        assert_eq!(ctx.wddm_state.hwq.submitted(handle), 0);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
    });
}

#[test]
fn tracked_submit_settles_only_the_observed_prefix_before_refusal() {
    use nv_win_abi::NvStatus;
    use nv_win_core::scheduler::{hw_queue::DEPTH, hw_queue_wire::SUBMIT_HEADER_SIZE};

    with_adapter(None, |ctx| {
        let table = &mut ctx.wddm_state.hwq;
        let handle = table.create(7, 0).unwrap();
        let key = binding(0, 3);
        assert_eq!(table.bind(handle, key), NvStatus::OK);
        // Fill the queue across the low-word wrap. The sample falls between IDs.
        let first = u64::from(u32::MAX);
        for i in 0..DEPTH as u64 {
            assert_eq!(table.accept(handle, first + 2 * i), Ok(key));
        }
        let next = first + 2 * DEPTH as u64;
        assert_eq!(
            table.accept(handle, next),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );

        // A complete GP list parses, but the tracked user-ring path refuses it.
        let mut data = [0u8; SUBMIT_HEADER_SIZE + 8];
        data[..4].copy_from_slice(b"ADVN");
        data[6] = 1;
        data[12..16].copy_from_slice(&(SUBMIT_HEADER_SIZE as u32).to_le_bytes());
        data[0x14] = 1;
        data[0x178] = 0x10;
        let mut arg: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
        arg.dma_buffer_private_data = data.as_mut_ptr().cast();
        arg.dma_buffer_private_data_size = data.len() as u32;
        arg.hw_queue_progress_fence_id = next;
        let fence = first + 1;
        let va = core::ptr::from_ref(&fence) as usize;
        // Exercise the inner submit with a live CPU sample, without discovery or MMIO.
        for expected in [NOT_SUPPORTED, 0xC000_000Du32 as i32] {
            assert_eq!(
                unsafe { crate::dxgk::submit_to_tracked_queue(ctx, handle, va, &arg) },
                expected
            );
            assert_eq!(fence, first + 1);
            assert_eq!(ctx.wddm_state.hwq.submitted(handle), next - 2);
            assert_eq!(ctx.wddm_state.hwq.in_flight(handle), DEPTH as u32 - 1);
            arg.dma_buffer_private_data_size -= 1;
        }
        let table = &mut ctx.wddm_state.hwq;
        assert_eq!(table.accept(handle, next), Ok(key));
        assert_eq!(table.observed(handle, next - 1), DEPTH as u32 - 1);
        assert_eq!(table.observed(handle, next), 1);
        assert_eq!(table.observed(handle, next), 0);
    });
}

#[test]
fn a_bound_queue_is_refused_before_observing_the_fence() {
    with_adapter(Some(TRACK | ADVERTISE | BIND), |ctx| {
        let mut c = context(ctx, 7, 0);
        let q = create(&mut c);
        let handle = unsafe { (*q).handle };
        // A binding with no executor behind it (no GPU in the fixture).
        assert_eq!(
            ctx.wddm_state.hwq.bind(handle, binding(0, 3)),
            nv_win_abi::NvStatus::OK
        );
        assert_eq!(ctx.wddm_state.hwq.accept(handle, 8), Ok(binding(0, 3)));
        let mut fence = 8u64;
        unsafe { (*q).progress_cpu_va = core::ptr::from_mut(&mut fence) as usize };
        let mut private = [0u8; 0x180];
        private[0..4].copy_from_slice(b"ADVN");
        private[6] = 1;
        private[0x0C..0x10].copy_from_slice(&0x180u32.to_le_bytes());
        private[0x78] = 5;
        private[0x90] = 3;
        private[0x178] = 0x10;
        let mut s: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
        s.h_hw_queue = q.cast();
        s.dma_buffer_virtual_address = 0x1000;
        s.dma_buffer_size = 8;
        s.hw_queue_progress_fence_id = 9;
        s.dma_buffer_private_data = private.as_mut_ptr().cast();
        s.dma_buffer_private_data_size = 0x180;
        assert_eq!(
            unsafe { dxgk_ddi_submit_command_to_hw_queue(from_mut(ctx).cast(), &s) },
            NOT_SUPPORTED
        );
        assert_eq!(ctx.wddm_state.hwq.submitted(handle), 8);
        assert_eq!(ctx.wddm_state.hwq.in_flight(handle), 1);
        assert_eq!(ctx.wddm_state.hwq.observed(handle, 8), 1);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
    });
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
fn a_bound_queue_without_a_channel_starts_no_work() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 0xc000_0001, 0);
        let q = create(&mut c);
        let h = unsafe { (*q).handle };
        // A binding with no channel behind it (no GPU in the fixture):
        // nothing is kicked, and the accepted value is taken back, in
        // order, so a later value is still valid.
        ctx.wddm_state.hwq.bind(h, 0x55);
        assert_ne!(submit(ctx, q, 7), 0);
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

fn queue_record(flags: u32) -> [u8; 0xB4] {
    let mut d = [0u8; 0xB4];
    d[0..4].copy_from_slice(b"ADVN");
    d[4..8].copy_from_slice(&0x1_0000u32.to_le_bytes());
    d[8..12].copy_from_slice(&0xB4u32.to_le_bytes());
    d[12..16].copy_from_slice(b"XDVN");
    d[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
    d[0x18..0x20].copy_from_slice(&0x0400_0000u64.to_le_bytes());
    d[0x20..0x24].copy_from_slice(&0x1_0000u32.to_le_bytes());
    d[0x24..0x2c].copy_from_slice(&0x4000_0123u64.to_le_bytes());
    d
}

fn create_record(
    c: &mut WddmContextWrapper,
    mut record: [u8; 0xB4],
) -> Result<*mut WddmHwQueueWrapper, i32> {
    let original = record;
    let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
    a.private_driver_data_size = record.len() as u32;
    a.p_private_driver_data = record.as_mut_ptr().cast();
    a.h_hw_queue = from_mut(c).cast();
    let status = unsafe { dxgk_ddi_create_hw_queue(from_mut(c).cast(), &mut a) };
    assert_eq!(record, original);
    if status == 0 {
        assert!(!a.h_hw_queue.is_null());
        Ok(a.h_hw_queue.cast())
    } else {
        assert!(a.h_hw_queue.is_null());
        Err(status)
    }
}

#[test]
fn user_ring_cannot_overlap_the_private_directories() {
    use crate::hw_exec::{KMD_GFXP_VA_BASE, KMD_GR_VA_BASE};
    use nv_win_abi::NtStatus;
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 7, 0);
        let end = KMD_GFXP_VA_BASE;
        let bad = NtStatus::INSUFFICIENT_RESOURCES.raw();
        for (flags, base, expected) in [
            (0x900, end - 0x1_0000, 0),
            (0x900, end - 0xf000, bad),
            (0x900, end, bad),
            (0x900, KMD_GR_VA_BASE, bad),
            (0x900, 0xff_ffff_f000, bad),
            (0x100, KMD_GR_VA_BASE, 0),
        ] {
            let mut record = queue_record(flags);
            record[0x18..0x20].copy_from_slice(&base.to_le_bytes());
            match create_record(&mut c, record) {
                Ok(q) => {
                    assert_eq!(expected, 0);
                    assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
                }
                Err(status) => assert_eq!(status, expected),
            }
            assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
        }
    });
}

#[test]
fn tracked_fence_mode_uses_the_queue_record_and_context_class() {
    use nv_win_core::rmapi::role_ordinal;
    use nv_win_core::scheduler::monitored_fence::Mode;
    with_adapter(Some(TRACK), |ctx| {
        for (role, class, flags, expected) in [
            (1, 1, None, Mode::Graphics3D),
            (1, 2, None, Mode::Unset),
            (1, 1, Some(0), Mode::Unset),
            (1, 2, Some(0x1900), Mode::Graphics3D),
            (1, 2, Some(0xa00), Mode::Compute),
            (0x18, 2, Some(0), Mode::Unset),
            (0xb, 2, Some(0), Mode::Paging),
            (0x1d, 2, Some(0), Mode::Paging),
            (0xe, 2, Some(0x200), Mode::Compute),
        ] {
            let mut c = context(ctx, 7, role_ordinal(role).unwrap());
            c.policy.class = class;
            let q = match flags {
                Some(f) => create_record(&mut c, queue_record(f)).unwrap(),
                None => create(&mut c),
            };
            assert_eq!(unsafe { (*q).fence_mode }, expected);
            assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        }
    });
}

#[test]
fn explicit_direct_queue_checks_only_its_graphics_context() {
    use nv_win_abi::NtStatus;
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 7, 0);
        c.policy.class = 1;
        let first = create(&mut c);
        let direct = queue_record(0x100);
        let bad = Err(NtStatus::INSUFFICIENT_RESOURCES.raw());
        assert_eq!(create_record(&mut c, direct), bad);
        let mut other = context(ctx, 8, 0);
        let second = create_record(&mut other, direct).unwrap();
        let compute = create_record(&mut c, queue_record(0x200)).unwrap();
        assert_eq!(ctx.wddm_state.hwq.in_use(), 3);
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(first.cast()) }, 0);
        let third = create_record(&mut c, direct).unwrap();
        assert_eq!(create_record(&mut c, direct), bad);
        for q in [second, compute, third] {
            assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        }
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
}

#[test]
fn a_tracked_queue_validates_the_user_mode_record_as_stock_does() {
    with_adapter(Some(TRACK), |ctx| {
        let mut c = context(ctx, 7, 0);
        // The record a D3D12 direct queue sends on stock is accepted.
        let mut good = queue_record(0x1900);
        let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
        a.private_driver_data_size = 0xB4;
        a.p_private_driver_data = good.as_mut_ptr().cast();
        assert_eq!(
            unsafe { dxgk_ddi_create_hw_queue(from_mut(&mut *c).cast(), &mut a) },
            0
        );
        let q = a.h_hw_queue.cast::<WddmHwQueueWrapper>();
        assert!(!q.is_null());
        // Nothing is written back while the queue has no channel.
        assert_eq!(good, queue_record(0x1900));
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(q.cast()) }, 0);
        a.private_driver_data_size = 0;
        assert_eq!(
            unsafe { dxgk_ddi_create_hw_queue(from_mut(&mut *c).cast(), &mut a) },
            nv_win_abi::NtStatus::INSUFFICIENT_RESOURCES.raw()
        );
        assert!(a.h_hw_queue.is_null());
        // A malformed record is refused before a queue exists.
        for bad in [
            {
                let mut d = queue_record(0x900);
                d[0] = b'X';
                d
            },
            queue_record(0x841),
            queue_record(0xB00),
            queue_record(0x840),
            {
                let mut d = queue_record(0x1900);
                d[0x24..0x2c].fill(0);
                d
            },
        ] {
            assert_eq!(
                create_record(&mut c, bad),
                Err(nv_win_abi::NtStatus::INSUFFICIENT_RESOURCES.raw())
            );
        }
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
    });
    // With the switch absent the record is not looked at.
    with_adapter(None, |ctx| {
        let mut c = context(ctx, 7, 0);
        let mut bad = queue_record(0x841);
        let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
        a.hw_queue_progress_fence_gpu_va = 0x20000;
        a.private_driver_data_size = 0xB4;
        a.p_private_driver_data = bad.as_mut_ptr().cast();
        assert_eq!(
            unsafe { dxgk_ddi_create_hw_queue(from_mut(&mut *c).cast(), &mut a) },
            0
        );
        assert_eq!(unsafe { dxgk_ddi_destroy_hw_queue(a.h_hw_queue) }, 0);
    });
}
