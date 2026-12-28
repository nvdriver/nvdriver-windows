//! The process callback against synthetic adapters and process IDs.
use super::*;
use core::ptr::{from_mut, null_mut};
use nv_win_core::rmapi::rm_class::NV01_ROOT_CLIENT;
use nv_win_core::rmapi::RmServer;

/// The callback only looks at whether the creation info is null.
const CREATED: Pvoid = core::ptr::dangling_mut::<u64>().cast();

/// The host spinlock does not raise the simulated IRQL, which the nested one checks.
fn notify(pid: u64, create_info: Pvoid) {
    crate::host::set_irql(2);
    unsafe { on_process_notify(null_mut(), pid as usize as Handle, create_info) };
    crate::host::set_irql(0);
}

/// Allocates a root client through the NVOS21 escape and returns its status.
fn root(server: &mut RmServer, pid: u64) -> u32 {
    let mut packet = root_request();
    server
        .with_caller(pid, |s| s.dispatch_nvl_escape(None, &mut packet))
        .unwrap();
    u32::from_le_bytes(packet[0x48..0x4c].try_into().unwrap())
}

pub(crate) fn root_request() -> [u8; 0x50] {
    let mut packet = [0; 0x50];
    for (at, value) in [
        (0x00, nv_win_abi::wddm::NVL_ESC_SIGNATURE),
        (0x04, nv_win_abi::wddm::NVL_ESC_VERSION_1_2),
        (0x08, 0x50),
        (0x0c, nv_win_abi::wddm::NVL_ESC_CLIENT_SIGNATURE),
        (0x10, nv_win_abi::wddm::esc_id::RM_ALLOC_NVOS21),
        (0x3c, NV01_ROOT_CLIENT),
    ] {
        packet[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
    }
    packet
}

/// How many clients `pid` still has. Releases them.
fn left(server: &mut RmServer, pid: u64) -> usize {
    core::iter::from_fn(|| server.release_process_client(pid).then_some(())).count()
}

#[test]
fn exit_releases_the_clients_of_that_process_on_a_started_adapter() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        const GONE: u64 = 0x1_0000_0001;
        const ALIVE: u64 = 0x1_0000_0002;
        let p = from_mut(ctx);
        let server = unsafe { &raw mut (*p).rm_server };
        for pid in [GONE, GONE, ALIVE] {
            assert_eq!(root(unsafe { &mut *server }, pid), 0);
        }
        // Not started yet, then a process creation with the same ID.
        notify(GONE, null_mut());
        add_adapter(p);
        add_adapter(p);
        notify(GONE, CREATED);
        assert!(unsafe { (*server).release_process_client(GONE) });

        notify(GONE, null_mut());
        assert_eq!(left(unsafe { &mut *server }, GONE), 0);

        // One removal is enough after the repeated add, and stops all access.
        unsafe { remove_adapter(p) };
        notify(ALIVE, null_mut());
        assert_eq!(left(unsafe { &mut *server }, ALIVE), 1);
    });
}

#[test]
fn a_thousand_exits_never_fill_the_client_table() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        let p = from_mut(ctx);
        let server = unsafe { &raw mut (*p).rm_server };
        add_adapter(p);
        for pid in 0x2_0000_0000..0x2_0000_03e8 {
            assert_eq!(root(unsafe { &mut *server }, pid), 0);
            notify(pid, null_mut());
        }
        unsafe { remove_adapter(p) };
    });
}

#[test]
fn registration_is_idempotent() {
    use crate::host::PROCESS_CALLBACKS;
    unsafe {
        assert!(register().is_success() && register().is_success());
        assert_eq!(PROCESS_CALLBACKS.load(Ordering::Acquire), 1);
        unregister();
        unregister();
        assert_eq!(PROCESS_CALLBACKS.load(Ordering::Acquire), 0);
        assert!(register().is_success());
        unregister();
    }
}

#[test]
fn exit_synchronously_drains_cuda_limit_disable_on_exiting_thread() {
    use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
    use crate::gsp_session::GspRuntimeSession;
    use crate::pci::MappedBar0;
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, PciResourceBar, RmAlloc21, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::{NvStatus, Wire};
    use nv_win_core::gpu::cuda_limit::{
        CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
        NV_ERR_BUSY_RETRY,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, unpack_message_620, RmControlHeader, RpcHeader, MSG_PAGE_BYTES,
        NVDM_TYPE_RM_RPC, NV_PGSP_QUEUE_TAIL_0, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::MmioAccess;
    use nv_win_core::rmapi::rm_class::NV01_DEVICE_0;

    let push_reply = |gsp: &mut GspRuntimeSession, slot: u32, seq: u32, cmd: u32, status: u32| {
        let mut body = [0u8; RM_CONTROL_HEADER_BYTES];
        RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0080_0001,
            cmd,
            status,
            params_size: 0,
            flags: 0,
            metadata: [0, 0],
        }
        .encode(&[], &mut body)
        .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        let off = gsp.queues.msgq_entry(slot) as usize;
        let mem = unsafe { gsp.shm_dma.as_mut().unwrap().as_bytes_mut() };
        mem[off..off + MSG_PAGE_BYTES].copy_from_slice(&page);
    };

    WddmAdapterContext::with_test_adapter(|ctx| {
        const CUDA_PID: u64 = 0x3_0000_0042;
        ctx.bar0_map = unsafe {
            MappedBar0::map(PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0x1000,
                size: 0x112000,
            })
        }
        .unwrap();
        ctx.gsp_session = unsafe { GspRuntimeSession::alloc_uninit() };
        let gsp = unsafe { &mut *ctx.gsp_session };
        gsp.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(gsp.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        gsp.ready = true;
        gsp.static_info.internal_client = 0xc1d0_0001;
        gsp.static_info.internal_device = 0x0080_0001;
        push_reply(gsp, 0, 0, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL, 0);
        // First disable attempt returns NV_ERR_BUSY_RETRY; retry attempt succeeds.
        push_reply(
            gsp,
            1,
            1,
            CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
            NV_ERR_BUSY_RETRY.0,
        );
        push_reply(gsp, 2, 2, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, 0);
        ctx.bar0_map.write32(NV_PGSP_QUEUE_TAIL_0, 3);

        // Allocate client + NV01_DEVICE_0 under CUDA_PID and enable the P2 limit.
        let mut h_client = 0u32;
        ctx.rm_server.with_caller_priv(CUDA_PID, false, |srv| {
            let mut pkt = root_request();
            srv.dispatch_nvl_escape(None, &mut pkt).unwrap();
            let r = RmAlloc21::decode(&pkt[NVL_ESC_HEADER_BYTES..]).unwrap();
            assert_eq!(r.status, NvStatus::OK.0);
            h_client = r.h_new;

            let mut dev_pkt = [0u8; NVL_ESC_HEADER_BYTES + RmAlloc21::SIZE];
            NvlEscapeHeader {
                signature: NVL_ESC_SIGNATURE,
                version: NVL_ESC_VERSION_1_2,
                size: dev_pkt.len() as u32,
                client_signature: NVL_ESC_CLIENT_SIGNATURE,
                escape_id: esc_id::RM_ALLOC_NVOS21,
                reserved0: [0; 3],
                context_id: 0,
                reserved1: [0; 3],
            }
            .encode(&mut dev_pkt[..NVL_ESC_HEADER_BYTES])
            .unwrap();
            RmAlloc21 {
                h_root: h_client,
                h_parent: h_client,
                h_new: 0x0080_0042,
                class: NV01_DEVICE_0,
                params: 0,
                status: 0,
                _pad: 0,
            }
            .encode(&mut dev_pkt[NVL_ESC_HEADER_BYTES..])
            .unwrap();
            srv.dispatch_nvl_escape(None, &mut dev_pkt).unwrap();
            let d = RmAlloc21::decode(&dev_pkt[NVL_ESC_HEADER_BYTES..]).unwrap();
            assert_eq!(d.status, NvStatus::OK.0);
        });
        assert_eq!(
            gsp.set_cuda_limit_for_caller(
                &mut ctx.bar0_map,
                &mut ctx.rm_server,
                h_client,
                0x0080_0042,
                &[1],
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(gsp.rpc_seq, 1);

        let p = from_mut(ctx);
        add_adapter(p);
        notify(CUDA_PID, null_mut());
        assert_eq!(ctx.cuda_limit_drain_users.load(Ordering::SeqCst), 0);
        assert!(!ctx.rm_server.has_pending_cuda_limit_disables());
        assert!(!ctx.rm_server.has_active_cuda_limit());
        assert!(!ctx.cuda_limit_disable_pending.load(Ordering::Acquire));
        assert_eq!(gsp.rpc_seq, 3);

        let mem = unsafe { gsp.shm_dma.as_ref().unwrap().as_bytes() };
        for slot in [1usize, 2usize] {
            let off = gsp.queues.cmdq_entry(slot as u32) as usize;
            let (_, _, body) = unpack_message_620(&mem[off..off + MSG_PAGE_BYTES], false).unwrap();
            let (hdr, params) = RmControlHeader::decode(body).unwrap();
            assert_eq!(hdr.cmd, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE);
            assert!(params.is_empty());
        }

        unsafe { remove_adapter(p) };
        assert_eq!(unsafe { crate::dxgk::stop_cuda_limit_retry_worker(p) }, 0);
        unsafe {
            GspRuntimeSession::destroy(ctx.gsp_session);
            ctx.gsp_session = null_mut();
            ctx.bar0_map.unmap();
        }
    });
}

#[test]
fn exit_fallback_retry_worker_finishes_after_immediate_limit_exhausted() {
    use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
    use crate::gsp_session::GspRuntimeSession;
    use crate::pci::MappedBar0;
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, PciResourceBar, RmAlloc21, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::{NvStatus, Wire};
    use nv_win_core::gpu::cuda_limit::{
        CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
        NV_ERR_BUSY_RETRY,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, MSG_PAGE_BYTES, NVDM_TYPE_RM_RPC,
        NV_PGSP_QUEUE_TAIL_0, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::MmioAccess;
    use nv_win_core::rmapi::rm_class::NV01_DEVICE_0;

    let push_reply = |gsp: &mut GspRuntimeSession, slot: u32, seq: u32, cmd: u32, status: u32| {
        let mut body = [0u8; RM_CONTROL_HEADER_BYTES];
        RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0080_0001,
            cmd,
            status,
            params_size: 0,
            flags: 0,
            metadata: [0, 0],
        }
        .encode(&[], &mut body)
        .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        let off = gsp.queues.msgq_entry(slot) as usize;
        let mem = unsafe { gsp.shm_dma.as_mut().unwrap().as_bytes_mut() };
        mem[off..off + MSG_PAGE_BYTES].copy_from_slice(&page);
    };

    WddmAdapterContext::with_test_adapter(|ctx| {
        const CUDA_PID: u64 = 0x3_0000_0099;
        let _ = crate::host::worker::calls();
        ctx.bar0_map = unsafe {
            MappedBar0::map(PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0x1000,
                size: 0x112000,
            })
        }
        .unwrap();
        ctx.gsp_session = unsafe { GspRuntimeSession::alloc_uninit() };
        let gsp = unsafe { &mut *ctx.gsp_session };
        gsp.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(gsp.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        gsp.ready = true;
        gsp.static_info.internal_client = 0xc1d0_0001;
        gsp.static_info.internal_device = 0x0080_0001;

        // Slot 0: enable [1].
        push_reply(gsp, 0, 0, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL, 0);
        // Slots 1..=10: 10 consecutive NV_ERR_BUSY_RETRY replies (exhausting all 9 immediate
        // attempts on the exiting thread plus 1 fallback retry), then slot 11 succeeds.
        for s in 1u32..=10 {
            push_reply(
                gsp,
                s,
                s,
                CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
                NV_ERR_BUSY_RETRY.0,
            );
        }
        push_reply(gsp, 11, 11, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, 0);
        ctx.bar0_map.write32(NV_PGSP_QUEUE_TAIL_0, 12);

        let mut h_client = 0u32;
        ctx.rm_server.with_caller_priv(CUDA_PID, false, |srv| {
            let mut pkt = root_request();
            srv.dispatch_nvl_escape(None, &mut pkt).unwrap();
            let r = RmAlloc21::decode(&pkt[NVL_ESC_HEADER_BYTES..]).unwrap();
            h_client = r.h_new;

            let mut dev_pkt = [0u8; NVL_ESC_HEADER_BYTES + RmAlloc21::SIZE];
            NvlEscapeHeader {
                signature: NVL_ESC_SIGNATURE,
                version: NVL_ESC_VERSION_1_2,
                size: dev_pkt.len() as u32,
                client_signature: NVL_ESC_CLIENT_SIGNATURE,
                escape_id: esc_id::RM_ALLOC_NVOS21,
                reserved0: [0; 3],
                context_id: 0,
                reserved1: [0; 3],
            }
            .encode(&mut dev_pkt[..NVL_ESC_HEADER_BYTES])
            .unwrap();
            RmAlloc21 {
                h_root: h_client,
                h_parent: h_client,
                h_new: 0x0080_0099,
                class: NV01_DEVICE_0,
                params: 0,
                status: 0,
                _pad: 0,
            }
            .encode(&mut dev_pkt[NVL_ESC_HEADER_BYTES..])
            .unwrap();
            srv.dispatch_nvl_escape(None, &mut dev_pkt).unwrap();
        });
        assert_eq!(
            gsp.set_cuda_limit_for_caller(
                &mut ctx.bar0_map,
                &mut ctx.rm_server,
                h_client,
                0x0080_0099,
                &[1],
            ),
            Ok(NvStatus::OK)
        );

        let p = from_mut(ctx);
        add_adapter(p);
        notify(CUDA_PID, null_mut());
        assert_eq!(ctx.cuda_limit_drain_users.load(Ordering::SeqCst), 0);

        // Wait for the real background retry worker thread to finish draining slot 11.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while ctx.cuda_limit_disable_pending.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "fallback CUDA-limit retry worker did not finish draining"
            );
            std::thread::yield_now();
        }
        assert!(!ctx.rm_server.has_pending_cuda_limit_disables());
        assert!(!ctx.rm_server.has_active_cuda_limit());
        assert_eq!(gsp.rpc_seq, 12);

        // Stop joins the executive thread object BEFORE closing its handle (no unload race).
        unsafe { remove_adapter(p) };
        assert_eq!(unsafe { crate::dxgk::stop_cuda_limit_retry_worker(p) }, 0);
        assert_eq!(
            crate::host::worker::calls(),
            ["create", "wait", "ready", "join", "close"]
        );
        unsafe {
            GspRuntimeSession::destroy(ctx.gsp_session);
            ctx.gsp_session = null_mut();
            ctx.bar0_map.unmap();
        }
    });
}

#[test]
fn remove_adapter_waits_only_for_its_own_drain_users() {
    WddmAdapterContext::with_test_adapter(|ctx_a| {
        let addr_a = from_mut(ctx_a) as usize;
        WddmAdapterContext::with_test_adapter(move |ctx_b| {
            let ptr_a = addr_a as *mut WddmAdapterContext;
            let ptr_b = from_mut(ctx_b);
            add_adapter(ptr_a);
            add_adapter(ptr_b);

            // Simulate an in-flight PASSIVE_LEVEL drain pinned on adapter B.
            unsafe { pin_drain_user(ptr_b) };
            assert_eq!(
                unsafe { (*ptr_a).cuda_limit_drain_users.load(Ordering::SeqCst) },
                0
            );
            assert_eq!(ctx_b.cuda_limit_drain_users.load(Ordering::SeqCst), 1);

            // Stopping adapter A must return immediately without waiting on adapter B.
            unsafe { remove_adapter(ptr_a) };
            assert!(unsafe { (*ptr_a).cuda_limit_retry_stop.load(Ordering::SeqCst) });
            assert!(!ctx_b.cuda_limit_retry_stop.load(Ordering::SeqCst));
            assert_eq!(ctx_b.cuda_limit_drain_users.load(Ordering::SeqCst), 1);

            unsafe { unpin_drain_user(ptr_b) };
            unsafe { remove_adapter(ptr_b) };
            assert_eq!(ctx_b.cuda_limit_drain_users.load(Ordering::SeqCst), 0);
        });
    });
}

// Issue #385: the CUDA library sends inline control 0x0080_1909 on client
// 0xFF02_8010 / device 0xFF02_0010, handles it never allocated. Stock 621.47 and
// build 2626 answer 0 for value 1 at context creation and value 0 at teardown.
#[test]
fn inline_cuda_limit_on_kernel_issued_handles_is_answered_like_stock() {
    use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
    use crate::gsp_session::GspRuntimeSession;
    use crate::pci::MappedBar0;
    use nv_win_abi::wddm::{
        esc_id, NvAdminIoctlHeader, NvlEscapeHeader, PciResourceBar, RmControlInlineHeader,
        NVL_ESC_CLIENT_SIGNATURE, NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::{NvStatus, RmControl, Wire};
    use nv_win_core::gpu::cuda_limit::{
        CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
        CMD_PERF_CUDA_LIMIT_SET_CONTROL,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, MSG_PAGE_BYTES, NVDM_TYPE_RM_RPC,
        NV_PGSP_QUEUE_TAIL_0, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::MmioAccess;

    const CLIENT: u32 = 0xff02_8010;
    const DEVICE: u32 = 0xff02_0010;

    let push_reply = |gsp: &mut GspRuntimeSession, slot: u32, seq: u32, cmd: u32| {
        let mut body = [0u8; RM_CONTROL_HEADER_BYTES];
        RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0080_0001,
            cmd,
            status: 0,
            params_size: 0,
            flags: 0,
            metadata: [0, 0],
        }
        .encode(&[], &mut body)
        .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        let off = gsp.queues.msgq_entry(slot) as usize;
        let mem = unsafe { gsp.shm_dma.as_mut().unwrap().as_bytes_mut() };
        mem[off..off + MSG_PAGE_BYTES].copy_from_slice(&page);
    };
    let request = |h_object: u32, cmd: u32, value: u8| {
        const TOTAL: usize = NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 1;
        let total = TOTAL;
        let mut pkt = [0u8; TOTAL];
        NvlEscapeHeader {
            signature: NVL_ESC_SIGNATURE,
            version: NVL_ESC_VERSION_1_2,
            size: total as u32,
            client_signature: NVL_ESC_CLIENT_SIGNATURE,
            escape_id: esc_id::RM_CONTROL_INLINE,
            reserved0: [0; 3],
            context_id: 0,
            reserved1: [0; 3],
        }
        .encode(&mut pkt[..NVL_ESC_HEADER_BYTES])
        .unwrap();
        RmControlInlineHeader {
            h_client: CLIENT,
            h_object,
            cmd,
            params_size: 1,
            status: 0xffff_ffff,
        }
        .encode(&mut pkt[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE])
        .unwrap();
        pkt[total - 1] = value;
        pkt
    };
    let status = |pkt: &[u8]| {
        RmControlInlineHeader::decode(
            &pkt[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
        )
        .unwrap()
        .status
    };

    WddmAdapterContext::with_test_adapter(|ctx| {
        const CUDA_PID: u64 = 0x3_0000_0385;
        ctx.bar0_map = unsafe {
            MappedBar0::map(PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0x1000,
                size: 0x112000,
            })
        }
        .unwrap();
        ctx.gsp_session = unsafe { GspRuntimeSession::alloc_uninit() };
        let gsp = unsafe { &mut *ctx.gsp_session };
        gsp.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(gsp.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        gsp.ready = true;
        gsp.static_info.internal_client = 0xc1d0_0001;
        gsp.static_info.internal_device = 0x0080_0001;
        push_reply(gsp, 0, 0, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL);
        push_reply(gsp, 1, 1, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL);
        push_reply(gsp, 2, 2, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL);
        push_reply(gsp, 3, 3, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE);
        ctx.bar0_map.write32(NV_PGSP_QUEUE_TAIL_0, 4);

        let send = |ctx: &mut WddmAdapterContext, pkt: &mut [u8]| {
            let gsp = unsafe { &mut *ctx.gsp_session };
            let bar0 = &mut ctx.bar0_map;
            ctx.rm_server
                .with_caller_priv(CUDA_PID, false, |srv| unsafe {
                    gsp.dispatch_escape(bar0, srv, None, pkt)
                })
                .unwrap();
        };

        // Context creation: value 1 -> status 0, one firmware request.
        let mut on = request(DEVICE, CMD_PERF_CUDA_LIMIT_SET_CONTROL, 1);
        send(ctx, &mut on);
        assert_eq!(status(&on), NvStatus::OK.0);
        assert_eq!(gsp.rpc_seq, 1);
        assert!(ctx.rm_server.has_active_cuda_limit());

        // Teardown: value 0 -> status 0, one firmware request, nothing held.
        let mut off = request(DEVICE, CMD_PERF_CUDA_LIMIT_SET_CONTROL, 0);
        send(ctx, &mut off);
        assert_eq!(status(&off), NvStatus::OK.0);
        assert_eq!(gsp.rpc_seq, 2);
        assert!(!ctx.rm_server.has_active_cuda_limit());

        // A client that is neither in the table nor kernel-issued stays refused (#313).
        let mut foreign = request(DEVICE, CMD_PERF_CUDA_LIMIT_SET_CONTROL, 1);
        foreign[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + 4]
            .copy_from_slice(&0xc1d0_7777u32.to_le_bytes());
        send(ctx, &mut foreign);
        assert_eq!(status(&foreign), NvStatus::INVALID_CLIENT.0);
        assert_eq!(gsp.rpc_seq, 2);

        // The pointer form through the control device counts for the requesting
        // process too: status 0, one firmware request, and the count is that
        // process's own, so its exit sends the disable.
        const ESC_LEN: usize = NVL_ESC_HEADER_BYTES + RmControl::SIZE;
        const PAYLOAD_OFF: usize = NvAdminIoctlHeader::SIZE + NVL_ESC_HEADER_BYTES;
        const ADMIN_TOTAL: usize = NvAdminIoctlHeader::SIZE + ESC_LEN;
        let mut value = std::boxed::Box::new([1u8; 1]);
        let mut admin = [0u8; ADMIN_TOTAL];
        NvAdminIoctlHeader {
            adapter_id: 0,
            flags: 0,
            escape_size: ESC_LEN as u32,
        }
        .encode(&mut admin[..NvAdminIoctlHeader::SIZE])
        .unwrap();
        NvlEscapeHeader {
            signature: NVL_ESC_SIGNATURE,
            version: NVL_ESC_VERSION_1_2,
            size: ESC_LEN as u32,
            client_signature: NVL_ESC_CLIENT_SIGNATURE,
            escape_id: esc_id::RM_CONTROL,
            reserved0: [0; 3],
            context_id: 0,
            reserved1: [0; 3],
        }
        .encode(&mut admin[NvAdminIoctlHeader::SIZE..PAYLOAD_OFF])
        .unwrap();
        RmControl {
            h_client: CLIENT,
            h_object: DEVICE,
            cmd: CMD_PERF_CUDA_LIMIT_SET_CONTROL,
            flags: 0,
            params: value.as_mut_ptr() as u64,
            params_size: 1,
            status: 0x1234_5678,
        }
        .encode(&mut admin[PAYLOAD_OFF..PAYLOAD_OFF + RmControl::SIZE])
        .unwrap();
        let ctx_ptr = from_mut(ctx);
        assert_eq!(
            unsafe { crate::admin::handle_admin_rm_control_nvos54(ctx_ptr, &mut admin) },
            Ok(ADMIN_TOTAL)
        );
        let reply = RmControl::decode(&admin[PAYLOAD_OFF..PAYLOAD_OFF + RmControl::SIZE]).unwrap();
        assert_eq!(reply.status, NvStatus::OK.0);
        assert_eq!(gsp.rpc_seq, 3);
        assert!(ctx.rm_server.has_active_cuda_limit());
        // Another process's exit leaves it; the requester's exit gives it back.
        let p = from_mut(ctx);
        add_adapter(p);
        notify(CUDA_PID, null_mut());
        assert!(ctx.rm_server.has_active_cuda_limit());
        assert_eq!(gsp.rpc_seq, 3);
        notify(u64::from(std::process::id()), null_mut());
        assert!(!ctx.rm_server.has_pending_cuda_limit_disables());
        assert!(!ctx.rm_server.has_active_cuda_limit());
        assert_eq!(gsp.rpc_seq, 4);

        unsafe { remove_adapter(p) };
        assert_eq!(unsafe { crate::dxgk::stop_cuda_limit_retry_worker(p) }, 0);
        unsafe {
            GspRuntimeSession::destroy(ctx.gsp_session);
            ctx.gsp_session = null_mut();
            ctx.bar0_map.unmap();
        }
    });
}

#[test]
fn unrelated_process_exit_does_not_drain_pending_cuda_limit_disable() {
    use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
    use crate::gsp_session::GspRuntimeSession;
    use crate::pci::MappedBar0;
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, PciResourceBar, RmAlloc21, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::{NvStatus, Wire};
    use nv_win_core::gpu::cuda_limit::{
        CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, MSG_PAGE_BYTES, NVDM_TYPE_RM_RPC,
        NV_PGSP_QUEUE_TAIL_0, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::MmioAccess;
    use nv_win_core::rmapi::rm_class::NV01_DEVICE_0;

    let push_reply = |gsp: &mut GspRuntimeSession, slot: u32, seq: u32, cmd: u32, status: u32| {
        let mut body = [0u8; RM_CONTROL_HEADER_BYTES];
        RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0080_0001,
            cmd,
            status,
            params_size: 0,
            flags: 0,
            metadata: [0, 0],
        }
        .encode(&[], &mut body)
        .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        let off = gsp.queues.msgq_entry(slot) as usize;
        let mem = unsafe { gsp.shm_dma.as_mut().unwrap().as_bytes_mut() };
        mem[off..off + MSG_PAGE_BYTES].copy_from_slice(&page);
    };

    WddmAdapterContext::with_test_adapter(|ctx| {
        const CUDA_PID: u64 = 0x4_0000_0001;
        const NO_CLIENT_PID: u64 = 0x4_0000_0002;
        const NON_CUDA_PID: u64 = 0x4_0000_0003;
        let _ = crate::host::worker::calls();
        ctx.bar0_map = unsafe {
            MappedBar0::map(PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0x1000,
                size: 0x112000,
            })
        }
        .unwrap();
        ctx.gsp_session = unsafe { GspRuntimeSession::alloc_uninit() };
        let gsp = unsafe { &mut *ctx.gsp_session };
        gsp.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(gsp.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        gsp.ready = true;
        gsp.static_info.internal_client = 0xc1d0_0001;
        gsp.static_info.internal_device = 0x0080_0001;
        push_reply(gsp, 0, 0, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL, 0);
        push_reply(gsp, 1, 1, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, 0);
        ctx.bar0_map.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        let mut h_client = 0u32;
        ctx.rm_server.with_caller_priv(CUDA_PID, false, |srv| {
            let mut pkt = root_request();
            srv.dispatch_nvl_escape(None, &mut pkt).unwrap();
            let r = RmAlloc21::decode(&pkt[NVL_ESC_HEADER_BYTES..]).unwrap();
            h_client = r.h_new;

            let mut dev_pkt = [0u8; NVL_ESC_HEADER_BYTES + RmAlloc21::SIZE];
            NvlEscapeHeader {
                signature: NVL_ESC_SIGNATURE,
                version: NVL_ESC_VERSION_1_2,
                size: dev_pkt.len() as u32,
                client_signature: NVL_ESC_CLIENT_SIGNATURE,
                escape_id: esc_id::RM_ALLOC_NVOS21,
                reserved0: [0; 3],
                context_id: 0,
                reserved1: [0; 3],
            }
            .encode(&mut dev_pkt[..NVL_ESC_HEADER_BYTES])
            .unwrap();
            RmAlloc21 {
                h_root: h_client,
                h_parent: h_client,
                h_new: 0x0080_00a1,
                class: NV01_DEVICE_0,
                params: 0,
                status: 0,
                _pad: 0,
            }
            .encode(&mut dev_pkt[NVL_ESC_HEADER_BYTES..])
            .unwrap();
            srv.dispatch_nvl_escape(None, &mut dev_pkt).unwrap();
        });
        assert_eq!(
            gsp.set_cuda_limit_for_caller(
                &mut ctx.bar0_map,
                &mut ctx.rm_server,
                h_client,
                0x0080_00a1,
                &[1],
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(gsp.rpc_seq, 1);

        // Queue a pending CUDA-limit disable without draining it yet, and allocate an unrelated
        // non-CUDA client for NON_CUDA_PID on the same adapter.
        assert!(ctx.rm_server.release_process_client(CUDA_PID));
        assert_eq!(ctx.rm_server.pending_cuda_limit_disable_count(), 1);
        assert_eq!(root(&mut ctx.rm_server, NON_CUDA_PID), 0);

        let p = from_mut(ctx);
        add_adapter(p);

        // Neither a process with no RM clients nor a process releasing only a non-CUDA client
        // may hijack the pending CUDA-limit disable drain on this adapter.
        notify(NO_CLIENT_PID, null_mut());
        assert_eq!(gsp.rpc_seq, 1);
        assert_eq!(ctx.rm_server.pending_cuda_limit_disable_count(), 1);
        assert!(!ctx.cuda_limit_disable_pending.load(Ordering::Acquire));

        notify(NON_CUDA_PID, null_mut());
        assert_eq!(left(&mut ctx.rm_server, NON_CUDA_PID), 0);
        assert_eq!(gsp.rpc_seq, 1);
        assert_eq!(ctx.rm_server.pending_cuda_limit_disable_count(), 1);
        assert!(!ctx.cuda_limit_disable_pending.load(Ordering::Acquire));
        assert!(crate::host::worker::calls().is_empty());

        unsafe { remove_adapter(p) };
        assert_eq!(unsafe { crate::dxgk::stop_cuda_limit_retry_worker(p) }, 0);
        unsafe {
            GspRuntimeSession::destroy(ctx.gsp_session);
            ctx.gsp_session = null_mut();
            ctx.bar0_map.unmap();
        }
    });
}
