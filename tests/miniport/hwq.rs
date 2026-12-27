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
fn mode_keeps_only_its_bits_and_advertising_needs_all_three() {
    assert_eq!(configure(None), 0);
    assert!(!tracking() && !binding_enabled());
    assert_eq!(configure(Some(0xffff_fff8)), 0);
    assert_eq!(configure(Some(0xffff_ffff)), TRACK | ADVERTISE | BIND);
    assert!(tracking() && binding_enabled());
    for node in 0..8 {
        assert_eq!(advertised(node), node == NODE);
    }
    // Every smaller set of bits advertises nothing.
    for mode in 0..(TRACK | ADVERTISE | BIND) {
        configure(Some(mode));
        assert_eq!(binding_enabled(), mode == TRACK | BIND, "mode {mode}");
        for node in 0..8 {
            assert!(!advertised(node), "mode {mode} node {node}");
        }
    }
    configure(None);
    assert!(!advertised_in(TRACK | ADVERTISE | BIND, false, NODE));
    assert!(!advertised_in(TRACK | ADVERTISE | BIND, true, NODE + 1));
    // The binding names the context's channel slot and the member.
    assert_eq!(binding_parts(binding(63, 14)), (63, 14));
    assert_ne!(binding(0, 0), 0);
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
fn node_metadata_changes_only_with_all_three_bits() {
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
        if mode == TRACK | ADVERTISE | BIND {
            // Stock's word for its 3D node: bit 0 and 12 in flight.
            assert_eq!(on[0x44..0x48], 0x000C_0001u32.to_le_bytes());
            on[0x44..0x48].fill(0);
        }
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
fn a_bound_queue_without_a_live_channel_takes_the_submission_back() {
    with_adapter(Some(TRACK | BIND), |ctx| {
        let mut c = context(ctx, 7, 0);
        let q = create(&mut c);
        let handle = unsafe { (*q).handle };
        // A binding with no executor behind it (no GPU in the fixture).
        assert_eq!(
            ctx.wddm_state.hwq.bind(handle, binding(0, 3)),
            nv_win_abi::NvStatus::OK
        );
        let mut fence = 0u64;
        unsafe { (*q).progress_cpu_va = core::ptr::from_mut(&mut fence) as usize };
        let mut private = [0u8; 0x180];
        private[0..4].copy_from_slice(b"ADVN");
        private[6] = 1;
        private[0x0C..0x10].copy_from_slice(&0x180u32.to_le_bytes());
        private[0x78] = 5;
        private[0x90..0x94].copy_from_slice(&0x2000u32.to_le_bytes());
        private[0x178] = 0x10;
        let mut s: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
        s.h_hw_queue = q.cast();
        s.hw_queue_progress_fence_id = 9;
        s.dma_buffer_private_data = private.as_mut_ptr().cast();
        s.dma_buffer_private_data_size = 0x180;
        // Nothing can be kicked: the call fails and nothing stays accepted.
        assert_ne!(
            unsafe { dxgk_ddi_submit_command_to_hw_queue(from_mut(ctx).cast(), &s) },
            0
        );
        assert_eq!(ctx.wddm_state.hwq.submitted(handle), 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(handle), 0);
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
    d
}

#[test]
fn a_tracked_queue_validates_the_user_mode_record_as_stock_does() {
    const INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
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
        // A malformed record is refused before a queue exists.
        for bad in [
            {
                let mut d = queue_record(0x900);
                d[0] = b'X';
                d
            },
            queue_record(0x841),
            queue_record(0xB00),
        ] {
            let mut bad = bad;
            let mut a: DxgkArgCreateHwQueue = unsafe { core::mem::zeroed() };
            a.private_driver_data_size = 0xB4;
            a.p_private_driver_data = bad.as_mut_ptr().cast();
            assert_eq!(
                unsafe { dxgk_ddi_create_hw_queue(from_mut(&mut *c).cast(), &mut a) },
                INVALID_PARAMETER
            );
            assert!(a.h_hw_queue.is_null());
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
