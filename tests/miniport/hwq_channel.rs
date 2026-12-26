//! The channel of a hardware queue against the firmware of `gsp.rs`.
use super::*;
use crate::dxgk::{
    bind_hw_queue, bind_hw_queue_inner, drain_hw_queues, drain_hw_queues_inner,
    reset_queue_channels, submit_to_tracked_queue_inner,
};
use crate::gsp_session::tests::{gr_replies, gr_setup, graphics_group, Fixture, ENABLE};
use crate::gsp_session::GspRuntimeSession;
use crate::hw_exec::{HwExecManager, EXP_GIVEN};
use crate::nt::{ExFreePoolWithTag, NVWIN_POOL_TAG};
use nv_win_core::gpu::gsp_rpc::{unpack_message_620, RmControlHeader, NV_PGSP_QUEUE_HEAD_0};
use nv_win_core::gpu::MmioAccess;

/// The hardware context that owns the queues, and its node.
const CONTEXT: u32 = 11;
const GR_NODE: u32 = 3;

struct Gsp {
    session: *mut GspRuntimeSession,
    hw: *mut HwExecManager,
    /// Commands the channel construction sends when nothing fails.
    construction: u32,
}

/// An adapter whose context has a channel, with firmware that builds one
/// more and refuses its request `fail`. Nothing answers after that.
fn with_firmware(fail: Option<usize>, run: impl FnOnce(&mut WddmAdapterContext, &Gsp)) {
    with_adapter(Some(TRACK), |ctx| {
        let mut f = Fixture::with_bar(0x100_0000);
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        gr_setup(unsafe { &mut *f.session }, hw);
        let parent = &mut hw.channels[10];
        parent.in_use = true;
        parent.ready = true;
        parent.context_handle = CONTEXT;
        parent.va_slot = 5;
        parent.owner_pid = 42;
        let g = hw.next_rm_handle;
        let mut packets = graphics_group(g, g + 2);
        packets.push((ENABLE, g, 0));
        gr_replies(&mut f, g, &packets, fail, true);
        let old = EXP_GIVEN.replace(Some(0));
        crate::host::script_reply_tail(Some(packets.len() as u32));
        ctx.hw_exec = manager;
        ctx.gsp_session = f.session;
        core::mem::swap(&mut ctx.bar0_map, &mut f.bar);
        let gsp = Gsp {
            session: f.session,
            hw: manager,
            construction: packets.len() as u32,
        };
        run(ctx, &gsp);
        core::mem::swap(&mut ctx.bar0_map, &mut f.bar);
        ctx.hw_exec = core::ptr::null_mut();
        ctx.gsp_session = core::ptr::null_mut();
        crate::host::script_reply_tail(None);
        EXP_GIVEN.set(old);
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
    });
}

fn sent(ctx: &WddmAdapterContext) -> u32 {
    ctx.bar0_map.read32(NV_PGSP_QUEUE_HEAD_0)
}

/// Whether `key` still has a channel that nothing released or quarantined.
fn owns_channel(hw: &HwExecManager, key: u32) -> bool {
    hw.channels
        .iter()
        .any(|c| c.in_use && !c.stuck && c.context_handle == key)
}

fn gr_queue(ctx: &mut WddmAdapterContext) -> (*mut WddmHwQueueWrapper, u32) {
    let mut c = context(ctx, CONTEXT, GR_NODE);
    let queue = create(&mut c);
    let handle = unsafe { (*queue).handle };
    unsafe { bind_hw_queue_inner(ctx, handle, CONTEXT, GR_NODE) };
    (queue, handle)
}

/// A submission whose private data is admitted.
fn send(ctx: &mut WddmAdapterContext, queue: *mut WddmHwQueueWrapper, progress: u64) -> i32 {
    let mut private = [0u8; 0x400];
    private[..4].copy_from_slice(&nv_win_abi::wddm::NVL_ESC_SIGNATURE.to_le_bytes());
    private[6] = 1;
    private[0xc] = 0x10;
    let mut a: DxgkArgSubmitCommandToHwQueue = unsafe { core::mem::zeroed() };
    a.h_hw_queue = queue.cast();
    a.hw_queue_progress_fence_id = progress;
    a.dma_buffer_virtual_address = 0x10_0000;
    a.dma_buffer_size = 0x100;
    a.dma_buffer_private_data = private.as_mut_ptr().cast();
    a.dma_buffer_private_data_size = 0x400;
    unsafe { submit_to_tracked_queue_inner(ctx, (*queue).handle, &a) }
}

#[test]
fn a_queue_gets_a_channel_of_its_own_once() {
    with_firmware(None, |ctx, gsp| {
        let (queue, h) = gr_queue(ctx);
        let key = channel_key(h);
        assert_eq!(ctx.wddm_state.hwq.binding(h), Some(key));
        let i = unsafe { &*gsp.hw }
            .find_channel(key)
            .expect("queue channel");
        assert_ne!(i, 10);
        assert_eq!(unsafe { (*gsp.hw).channels[i].owner_pid }, 42);
        assert_eq!(sent(ctx), gsp.construction);
        // `DxgkDdiSetRootPageTable` coming second leaves it alone.
        unsafe { bind_hw_queue_inner(ctx, h, CONTEXT, GR_NODE) };
        assert_eq!(unsafe { &*gsp.hw }.find_channel(key), Some(i));
        assert_eq!(sent(ctx), gsp.construction);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
        assert!(!owns_channel(unsafe { &*gsp.hw }, key));
    });
}

#[test]
fn a_channel_setup_that_fails_half_way_is_released() {
    // The submit token of the channel is refused: the slot, the group and
    // the channel exist by then.
    let mut token = 0;
    with_firmware(None, |_, gsp| token = gsp.construction as usize - 2);
    with_firmware(Some(token), |ctx, gsp| {
        let (queue, h) = gr_queue(ctx);
        let hw = unsafe { &*gsp.hw };
        assert_eq!(ctx.wddm_state.hwq.binding(h), None);
        assert!(!owns_channel(hw, channel_key(h)));
        // A release was asked of the firmware, which no longer answers.
        assert!(sent(ctx) > token as u32 + 1);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
    });
}

#[test]
fn a_channel_that_the_table_does_not_take_is_released() {
    with_firmware(None, |ctx, gsp| {
        // A queue that was destroyed while its channel was built.
        unsafe { bind_hw_queue_inner(ctx, 999, CONTEXT, GR_NODE) };
        let hw = unsafe { &*gsp.hw };
        assert!(sent(ctx) > gsp.construction);
        assert!(!owns_channel(hw, channel_key(999)));
    });
}

#[test]
fn a_stop_request_holds_the_work_and_still_retires_it() {
    with_firmware(None, |ctx, gsp| {
        let (queue, h) = gr_queue(ctx);
        let i = unsafe { &*gsp.hw }.find_channel(channel_key(h)).unwrap();
        let before = unsafe { (*gsp.hw).channels[i].gp_put };
        assert_eq!(send(ctx, queue, 1), 0);
        assert!(!drain_hw_queues_inner(ctx));
        let after_first = unsafe { (*gsp.hw).channels[i].gp_put };
        assert_ne!(after_first, before);
        ctx.oc.set_blocked(true);
        assert_eq!(send(ctx, queue, 2), 0);
        assert_eq!(unsafe { (*gsp.hw).channels[i].gp_put }, after_first);
        // The GPU finishes the first: semaphore value 1.
        let semaphore = unsafe { &*gsp.hw }.channels[i]
            .sem_cpu_va
            .load(Ordering::Acquire) as *mut u64;
        unsafe { core::ptr::write_volatile(semaphore, 1) };
        assert!(drain_hw_queues_inner(ctx));
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 1);
        assert_eq!(unsafe { (*gsp.hw).channels[i].gp_put }, after_first);
        ctx.oc.set_blocked(false);
        assert!(!drain_hw_queues_inner(ctx));
        assert_ne!(unsafe { (*gsp.hw).channels[i].gp_put }, after_first);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
    });
}

#[test]
fn a_reset_stops_a_queue_channel_without_waiting_for_it() {
    with_firmware(None, |ctx, gsp| {
        let (queue, h) = gr_queue(ctx);
        assert_eq!(send(ctx, queue, 1), 0);
        assert!(!drain_hw_queues_inner(ctx));
        let i = unsafe { &*gsp.hw }.find_channel(channel_key(h)).unwrap();
        let sem = unsafe { &*gsp.hw }.channels[i]
            .sem_dma
            .as_ref()
            .unwrap()
            .as_ptr();
        let first = sent(ctx);
        // No reply to the release: it does not finish.
        unsafe { reset_queue_channels(ctx, Some(GR_NODE)) };
        assert!(sent(ctx) > first);
        let s = unsafe { &*gsp.session };
        let memory = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let at = s.queues.cmdq_entry(first) as usize;
        let (_, _, body) = unpack_message_620(&memory[at..at + 0x1000], false).unwrap();
        let (header, params) = RmControlHeader::decode(body).unwrap();
        // `STOP_CHANNEL` with `bImmediate` = 1.
        assert_eq!((header.cmd, params[0]), (0xa06f_0112, 1));
        assert_eq!(ctx.wddm_state.hwq.state(h), State::Held);
        let channel = &unsafe { &*gsp.hw }.channels[i];
        assert!(channel.in_use && channel.stuck);
        assert!(channel.sem_dma.is_some() && channel.gpfifo_dma.is_some());
        assert_eq!(channel.sem_dma.as_ref().unwrap().as_ptr(), sem);
        assert_eq!(channel.sem_cpu_va.load(Ordering::Acquire), 0);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
        let channel = &unsafe { &*gsp.hw }.channels[i];
        assert!(channel.in_use && channel.stuck && channel.sem_dma.is_some());
        assert_eq!(channel.sem_dma.as_ref().unwrap().as_ptr(), sem);
    });
}

#[test]
fn timeout_reset_refuses_a_previously_unreleased_queue_channel() {
    with_firmware(None, |ctx, gsp| {
        let (queue, h) = gr_queue(ctx);
        assert_eq!(send(ctx, queue, 1), 0);
        assert!(!drain_hw_queues_inner(ctx));
        let i = unsafe { &*gsp.hw }.find_channel(channel_key(h)).unwrap();
        unsafe { reset_queue_channels(ctx, None) };
        let channel = &unsafe { &*gsp.hw }.channels[i];
        assert!(channel.in_use && channel.stuck && channel.sem_dma.is_some());
        let sem = channel.sem_dma.as_ref().unwrap().as_ptr();
        assert_ne!(
            unsafe { dxgk_ddi_reset_from_timeout(from_mut(ctx).cast()) },
            0
        );
        let channel = &unsafe { &*gsp.hw }.channels[i];
        assert!(channel.in_use && channel.stuck);
        assert_eq!(channel.sem_dma.as_ref().unwrap().as_ptr(), sem);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
        assert_eq!(ctx.wddm_state.hwq.in_use(), 0);
        assert_ne!(
            unsafe { dxgk_ddi_reset_from_timeout(from_mut(ctx).cast()) },
            0
        );
        assert_eq!(
            unsafe { &*gsp.hw }.channels[i]
                .sem_dma
                .as_ref()
                .unwrap()
                .as_ptr(),
            sem
        );
    });
}

#[test]
fn engine_reset_refuses_before_touching_sibling_queues_of_a_context() {
    with_firmware(None, |ctx, gsp| {
        ctx.adapter.lifecycle = nv_win_core::gpu::AdapterLifecycle::Started;
        ctx.access.bind();
        ctx.dxgk_interface.dxgk_cb_synchronize_execution = Some(run_at_once);
        let (queue, h) = gr_queue(ctx);
        let mut c = context(ctx, CONTEXT, GR_NODE + 1);
        let sibling = create(&mut c);
        let sibling_handle = unsafe { (*sibling).handle };
        assert_eq!(send(ctx, queue, 1), 0);
        assert!(!drain_hw_queues_inner(ctx));
        let i = unsafe { &*gsp.hw }.find_channel(channel_key(h)).unwrap();
        let hw = unsafe { &mut *gsp.hw };
        let j = hw.channels.iter().position(|ch| !ch.in_use).unwrap();
        hw.channels[j].in_use = true;
        hw.channels[j].ready = true;
        hw.channels[j].context_handle = channel_key(sibling_handle);
        ctx.wddm_state
            .hwq
            .bind(sibling_handle, channel_key(sibling_handle));
        assert_eq!(
            ctx.wddm_state.hwq.binding(sibling_handle),
            Some(channel_key(sibling_handle))
        );
        let first = sent(ctx);
        let mut args = [GR_NODE, 0, 0];
        assert_ne!(
            unsafe { dxgk_ddi_reset_engine(from_mut(ctx).cast(), args.as_mut_ptr().cast()) },
            0
        );
        assert_eq!(sent(ctx), first);
        assert!(unsafe { &*gsp.hw }.channels[i].ready);
        assert!(unsafe { &*gsp.hw }.channels[j].ready);
        assert_eq!(ctx.wddm_state.hwq.in_flight(h), 1);
        assert_eq!(ctx.wddm_state.hwq.state(sibling_handle), State::Live);
        unsafe {
            dxgk_ddi_destroy_hw_queue(queue.cast());
            dxgk_ddi_destroy_hw_queue(sibling.cast());
        }
    });
}

#[test]
fn guarded_access_never_binds_submits_or_drains() {
    with_firmware(None, |ctx, gsp| {
        let mut c = context(ctx, CONTEXT, GR_NODE);
        let queue = create(&mut c);
        let handle = unsafe { (*queue).handle };
        assert_eq!(ctx.wddm_state.hwq.binding(handle), None);
        unsafe { bind_hw_queue(ctx, handle, CONTEXT, GR_NODE) };
        assert_eq!(sent(ctx), 0);
        assert_eq!(ctx.wddm_state.hwq.binding(handle), None);
        assert!(!owns_channel(unsafe { &*gsp.hw }, channel_key(handle)));
        // Exercise the remaining guards with a channel and runnable work;
        // the production entry points still use the unchanged readiness gate.
        unsafe { bind_hw_queue_inner(ctx, handle, CONTEXT, GR_NODE) };
        let i = unsafe { &*gsp.hw }
            .find_channel(channel_key(handle))
            .unwrap();
        let before = unsafe { (*gsp.hw).channels[i].gp_put };
        assert_eq!(super::submit(ctx, queue, 1), NOT_SUPPORTED);
        assert_eq!(ctx.wddm_state.hwq.submitted(handle), 0);
        assert_eq!(ctx.wddm_state.hwq.in_flight(handle), 0);
        assert_eq!(send(ctx, queue, 1), 0);
        assert!(!drain_hw_queues(ctx));
        assert_eq!(unsafe { (*gsp.hw).channels[i].gp_put }, before);
        assert!(!drain_hw_queues_inner(ctx));
        assert_ne!(unsafe { (*gsp.hw).channels[i].gp_put }, before);
        unsafe { dxgk_ddi_destroy_hw_queue(queue.cast()) };
    });
}
