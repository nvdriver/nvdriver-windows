//! 621.01 14197D210, 1418B47F0 and 141934510. Stop and retry on the
//! same physical-device context, before any privileged instruction. Only
//! the GTX 1080 test runs the whole start, with a fixed CR4 value.
use super::*;
use crate::host::{fail_allocation, pool_balance};
use core::ptr::null;

fn params() -> (DxgkStartInfo, DxgkInterface) {
    let si = DxgkStartInfo {
        required_dma_queue_entry: 0,
        adapter_guid: [0; 16],
        adapter_luid_low: 7,
        adapter_luid_high: -1,
    };
    let mut os = DxgkInterface::empty();
    os.size = size_of::<DxgkInterface>() as u32;
    (si, os)
}

fn begin(ctx: &mut WddmAdapterContext) -> Result<bool, i32> {
    let (si, os) = params();
    let mut sources = 0;
    let mut children = 0;
    unsafe { admit_start(from_mut(ctx).cast(), &si, &os, &mut sources, &mut children) }
}

#[test]
fn start_requires_all_pointers_before_duplicate_check() {
    with_adapter(|ctx| {
        let (si, os) = params();
        let mut sources = 91;
        let mut children = 29;
        ctx.access.bind();
        ctx.adapter_luid = 300;
        let balance = pool_balance();
        for missing in 0..5 {
            let result = unsafe {
                admit_start(
                    if missing == 0 {
                        null_mut()
                    } else {
                        from_mut(ctx).cast()
                    },
                    if missing == 1 { null() } else { &si },
                    if missing == 2 { null() } else { &os },
                    if missing == 3 {
                        null_mut()
                    } else {
                        &mut sources
                    },
                    if missing == 4 {
                        null_mut()
                    } else {
                        &mut children
                    },
                )
            };
            assert_eq!(
                result,
                Err(NtStatus::INVALID_PARAMETER.raw()),
                "argument {missing}"
            );
        }
        assert_eq!((sources, children, ctx.adapter_luid), (91, 29, 300));
        assert_eq!(pool_balance(), balance);
        assert!(ctx.access.bound());
    });
}

#[test]
fn duplicate_start_leaves_interface_outputs_and_scheduler_intact() {
    with_adapter(|ctx| {
        let (si, os) = params();
        let mut sources = 91;
        let mut children = 29;
        ctx.access.bind();
        ctx.gp_sequences[0] = 100;
        ctx.adapter_luid = 300;
        let previous = ctx.dxgk_interface.size;
        let balance = pool_balance();
        assert_eq!(
            unsafe { admit_start(from_mut(ctx).cast(), &si, &os, &mut sources, &mut children) },
            Ok(false)
        );
        assert_eq!((sources, children, ctx.adapter_luid), (91, 29, 300));
        assert_eq!(ctx.gp_sequences[0], 100);
        assert_eq!(ctx.dxgk_interface.size, previous);
        assert!(ctx.access.bound());
        assert_eq!(pool_balance(), balance);
    });
}

#[test]
fn failed_construction_blocks_publication_and_can_retry() {
    for fail in [1, 2] {
        with_adapter(move |ctx| {
            let initial = pool_balance();
            fail_allocation(fail);
            assert_eq!(begin(ctx), Err(NtStatus::NO_MEMORY.raw()));
            assert!(ctx.hw_exec.is_null() && !ctx.access.bound());
            assert_eq!(pool_balance(), initial);
            assert_eq!(begin(ctx), Ok(true));
            assert_eq!(pool_balance(), initial + 2);
            assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
            unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
            assert_eq!(pool_balance(), initial);
        });
    }
}

#[test]
fn same_pdo_restart_restores_execution_and_preserves_session() {
    with_adapter(|ctx| {
        let initial = pool_balance();
        // Simulate the old AddDevice ownership, then the first StopDevice.
        ctx.gsp_session = unsafe { GspRuntimeSession::alloc_uninit() };
        ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
        let session = ctx.gsp_session;
        assert_eq!(pool_balance(), initial + 2);
        for _ in 0..2 {
            ctx.access.bind();
            assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
            assert!(ctx.hw_exec.is_null() && !ctx.access.bound());
            assert_eq!(pool_balance(), initial + 1);
            ctx.gp_sequences[0] = 777;
            assert_eq!(begin(ctx), Ok(true));
            assert_eq!(ctx.gsp_session, session);
            assert!(!ctx.hw_exec.is_null());
            assert!(!ctx.access.bound());
            assert_eq!(ctx.adapter_luid, 0xffff_ffff_0000_0007);
            assert_eq!(ctx.gp_sequences[0], 0);
            assert_eq!(pool_balance(), initial + 2);
        }
        assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn stop_with_no_register_mapping_cannot_revoke_firmware_dma() {
    with_adapter(|ctx| {
        let initial = pool_balance();
        let session = unsafe { GspRuntimeSession::alloc_uninit() };
        ctx.gsp_session = session;
        assert!(!session.is_null());
        unsafe {
            (*session).shm_dma = crate::dma::DmaAllocation::alloc_coherent(4096, u64::MAX);
            (*session).fsp_sent = true;
        }
        assert_eq!(pool_balance(), initial + 2);
        for _ in 0..2 {
            assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
            assert!(unsafe { (*session).fsp_sent && (*session).shm_dma.is_some() });
            assert_eq!(pool_balance(), initial + 2);
            assert_eq!(begin(ctx), Err(NtStatus::INSUFFICIENT_RESOURCES.raw()));
            assert!(!ctx.access.bound() && ctx.hw_exec.is_null());
        }
        // No device in this fixture. Explicitly withdraw mock ownership.
        unsafe {
            (*session).fsp_sent = false;
            GspRuntimeSession::destroy(session);
        }
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn worker_creation_error_reaches_startup() {
    with_adapter(|ctx| {
        let status = NtStatus::NO_MEMORY.raw();
        crate::host::worker::fail_create(status);
        assert_eq!(unsafe { start_hw_completion_poller(ctx) }, status);
        assert!(!ctx.access.bound());
    });
}

#[test]
fn real_worker_entry_starts_stops_and_rearms_on_same_adapter() {
    use crate::host::worker::calls;
    with_adapter(|ctx| {
        let initial = pool_balance();
        for _ in 0..3 {
            assert_eq!(begin(ctx), Ok(true));
            let status = unsafe { start_hw_completion_poller(ctx) };
            let start = calls();
            // No adapter users are published before entry has signaled.
            let before = ctx.access.bound();
            let stop = unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) };
            assert_eq!((status, before, stop), (0, false, 0));
            assert_eq!(start, ["create", "wait", "ready"]);
            assert_eq!(calls(), ["join", "close"]);
            assert_eq!(pool_balance(), initial + 1);
            assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
            assert!(calls().is_empty());
        }
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        assert_eq!(pool_balance(), initial);
    });
}

/// `DxgkCbSynchronizeExecution` of the host: runs the routine and records
/// whether the completion thread was still owned when it ran.
unsafe extern "system" fn record_synchronized(
    device: Handle,
    routine: unsafe extern "system" fn(Pvoid) -> u8,
    context: Pvoid,
    message: u32,
    returned: *mut u8,
) -> NtStatusRaw {
    let ctx = device.cast::<WddmAdapterContext>();
    SYNCHRONIZED.with_borrow_mut(|v| v.push((unsafe { (*ctx).poller.owned() }, message)));
    unsafe { *returned = routine(context) };
    0
}

std::thread_local! {
    static SYNCHRONIZED: core::cell::RefCell<std::vec::Vec<(bool, u32)>> =
        const { core::cell::RefCell::new(std::vec::Vec::new()) };
}

#[test]
fn stop_masks_the_interrupt_tree_after_the_join_under_the_interrupt_lock() {
    use crate::host::worker::calls;
    with_adapter(|ctx| {
        let device: *mut WddmAdapterContext = from_mut(ctx);
        // Polling (the default): the thread never asked for the enables,
        // so the stop issues no synchronized call at all.
        assert_eq!(begin(ctx), Ok(true));
        ctx.dxgk_interface.device_handle = device.cast();
        ctx.dxgk_interface.dxgk_cb_synchronize_execution = Some(record_synchronized);
        assert_eq!(unsafe { start_hw_completion_poller(ctx) }, 0);
        assert_eq!(unsafe { dxgk_ddi_stop_device(device.cast()) }, 0);
        assert!(SYNCHRONIZED.with_borrow(|v| v.is_empty()));
        let _ = calls();

        // The thread enabled the tree after the adapter was withdrawn (it
        // had passed the publication check): the state the old order left
        // enabled through teardown.
        assert_eq!(begin(ctx), Ok(true));
        ctx.dxgk_interface.device_handle = device.cast();
        ctx.dxgk_interface.dxgk_cb_synchronize_execution = Some(record_synchronized);
        assert_eq!(unsafe { start_hw_completion_poller(ctx) }, 0);
        let state = &ctx.gsp_lock.intr;
        state.arm();
        assert!(state.enable(&mut unsafe { crate::pci::RawBar0::of(&raw const ctx.bar0_map) }));
        assert!(state.live());
        assert_eq!(unsafe { dxgk_ddi_stop_device(device.cast()) }, 0);
        // One synchronized mask on message 0, with the thread joined and
        // its handle closed.
        assert_eq!(SYNCHRONIZED.take(), [(false, 0)]);
        assert_eq!(calls(), ["create", "wait", "ready", "join", "close"]);
        let state = &ctx.gsp_lock.intr;
        assert!(!state.live() && state.closed());
        // Nothing enables it again before the next start.
        assert!(!state.enable(&mut unsafe { crate::pci::RawBar0::of(&raw const ctx.bar0_map) }));
        // RemoveDevice after StopDevice: the interrupt is disconnected and
        // no further synchronized call is made.
        assert_eq!(unsafe { stop_runtime(device) }, 0);
        assert!(SYNCHRONIZED.with_borrow(|v| v.is_empty()));
        // The next start opens the state again.
        assert_eq!(begin(ctx), Ok(true));
        assert!(!ctx.gsp_lock.intr.closed());
        assert_eq!(unsafe { stop_runtime(device) }, 0);
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
    });
}

#[test]
fn worker_initialization_failure_is_joined_before_cleanup() {
    use crate::host::worker::calls;
    with_adapter(|ctx| {
        // No execution manager, so entry signals the second notification.
        let status = unsafe { start_hw_completion_poller(ctx) };
        let cleanup = unsafe { stop_runtime(from_mut(ctx)) };
        assert_eq!(status, NtStatus::INSUFFICIENT_RESOURCES.raw());
        assert_eq!(cleanup, 0);
        assert_eq!(calls(), ["create", "wait", "stop", "join", "close"]);
        assert!(!ctx.access.bound() && !ctx.poller.owned());
    });
}

#[test]
fn failed_handshake_before_entry_still_requires_join() {
    use crate::host::worker::{calls, fail_once};
    with_adapter(|ctx| {
        let initial = pool_balance();
        assert_eq!(begin(ctx), Ok(true));
        let failure = NtStatus::UNSUCCESSFUL.raw();
        fail_once(failure, 0, 0);
        let status = unsafe { start_hw_completion_poller(ctx) };
        let cleanup = unsafe { stop_runtime(from_mut(ctx)) };
        assert_eq!((status, cleanup), (failure, 0));
        assert_eq!(
            calls(),
            ["create", "wait", "wait", "ready", "join", "close"]
        );
        assert!(!ctx.poller.owned() && !ctx.access.bound());
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn failed_join_or_close_holds_all_owners_until_retry() {
    use crate::host::worker::{calls, fail_once};
    for fail_join in [true, false] {
        with_adapter(move |ctx| {
            let initial = pool_balance();
            assert_eq!(begin(ctx), Ok(true));
            let failure = NtStatus::INVALID_PARAMETER.raw();
            if fail_join {
                fail_once(0, failure, 0);
            } else {
                fail_once(0, 0, failure);
            }
            let manager = ctx.hw_exec;
            let session = ctx.gsp_session;
            let status = unsafe { start_hw_completion_poller(ctx) };
            let first = unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) };
            let first_calls = calls();
            let retained = ctx.poller.owned()
                && ctx.hw_exec == manager
                && ctx.gsp_session == session
                && pool_balance() == initial + 2;
            let rejected = begin(ctx);
            let second = unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) };
            assert_eq!((status, first, second), (0, failure, 0));
            assert!(retained);
            assert_eq!(rejected, Err(NtStatus::INSUFFICIENT_RESOURCES.raw()));
            if fail_join {
                assert_eq!(first_calls, ["create", "wait", "ready", "join"]);
            } else {
                assert_eq!(first_calls, ["create", "wait", "ready", "join", "close"]);
            }
            assert_eq!(calls(), ["join", "close"]);
            assert!(!ctx.poller.owned() && !ctx.access.bound());
            assert!(ctx.hw_exec.is_null());
            unsafe { GspRuntimeSession::destroy(session) };
            assert_eq!(pool_balance(), initial);
        });
    }
}

#[test]
fn worker_failure_unwinds_registration_before_output_publication() {
    use crate::host::worker::{calls, fail_create};
    with_adapter(|ctx| {
        let initial = pool_balance();
        for marked in [0, 1] {
            assert_eq!(begin(ctx), Ok(true));
            let session = ctx.gsp_session;
            ctx.marked_objects.store(marked, Ordering::Release);
            ctx.rm_server.register_gpu(0x600, 0x9000_0000).unwrap();
            ctx.rm_server.attach_gpu();
            let mut sources = 13;
            let mut children = 29;
            let failure = NtStatus::NO_MEMORY.raw();
            fail_create(failure);
            let status = {
                let _active = crate::host::lock_active_adapter_ctx();
                unsafe { finish_start(from_mut(ctx), 0, &mut sources, &mut children) }
            };
            assert_eq!(calls(), ["create"]);
            assert_eq!(
                status,
                if marked == 0 {
                    failure
                } else {
                    NtStatus::UNSUCCESSFUL.raw()
                }
            );
            assert_eq!((sources, children), (13, 29));
            assert_eq!(ctx.gsp_session, session);
            assert!(ctx.hw_exec.is_null());
            assert!(!ctx.access.bound() && !ctx.poller.owned());
            assert_eq!(ctx.rm_server.gpu_id(), u32::MAX);
            assert_eq!(pool_balance(), initial + 1);
        }
        let retained = ctx.gsp_session;
        fail_allocation(1);
        assert_eq!(begin(ctx), Err(NtStatus::NO_MEMORY.raw()));
        assert_eq!(ctx.gsp_session, retained);
        assert_eq!(pool_balance(), initial + 1);
        unsafe { GspRuntimeSession::destroy(retained) };
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn startup_transaction_distinguishes_setup_failure_from_worker_readiness() {
    use crate::host::worker::calls;
    with_adapter(|ctx| {
        let initial = pool_balance();
        let mut sources = 42;
        let mut children = 100;
        assert_eq!(begin(ctx), Ok(true));
        let failure = NtStatus::REVISION_MISMATCH.raw();
        let fail_status = {
            let _active = crate::host::lock_active_adapter_ctx();
            unsafe { finish_start(from_mut(ctx), failure, &mut sources, &mut children) }
        };
        assert_eq!(fail_status, failure);
        assert!(calls().is_empty());
        assert_eq!((sources, children), (42, 100));
        assert_eq!(pool_balance(), initial + 1);
        assert_eq!(begin(ctx), Ok(true));
        let ptr = from_mut(ctx);
        let (status, bound, stop) = {
            let _active = crate::host::lock_active_adapter_ctx();
            let status = unsafe { finish_start(ptr, 0, &mut sources, &mut children) };
            let bound = unsafe { (*ptr).access.bound() };
            let stop = unsafe { dxgk_ddi_stop_device(ptr.cast()) };
            (status, bound, stop)
        };
        assert_eq!((status, bound, stop), (0, true, 0));
        assert_eq!((sources, children), (1, 1));
        assert_eq!(calls(), ["create", "wait", "ready", "join", "close"]);
        assert!(!ctx.access.bound() && !ctx.poller.owned());
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn stop_preserves_the_adapter_when_a_directory_cannot_be_released() {
    with_adapter(|ctx| {
        let initial = pool_balance();
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        ctx.hw_exec = manager;
        unsafe {
            (*manager).vaspaces[0].in_use = true;
            (*manager).vaspaces[0].gsp_vaspace_handle = 345;
            (*manager).vaspaces[0].kmd_pd0_dma =
                crate::dma::DmaAllocation::alloc_coherent(4096, u64::MAX);
        }
        assert_eq!(pool_balance(), initial + 2);
        let result = unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) };
        assert_eq!(pool_balance(), initial + 2, "Stop released a live VA");
        assert_eq!(ctx.hw_exec, manager);
        assert!(result < 0 && !ctx.access.bound());
        assert_eq!(begin(ctx), Err(NtStatus::INSUFFICIENT_RESOURCES.raw()));
        // Remove the mock RM reference. No GPU uses these host allocations.
        unsafe {
            (*manager).vaspaces[0].gsp_vaspace_handle = 0;
        }
        assert_eq!(unsafe { dxgk_ddi_stop_device(from_mut(ctx).cast()) }, 0);
        assert!(ctx.hw_exec.is_null());
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn completion_scan_requires_the_same_guard_as_withdrawal() {
    with_adapter(|ctx| {
        let initial = pool_balance();
        let ptr = from_mut(ctx);
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        ctx.hw_exec = manager;
        let value = 7u64;
        let ch = unsafe { &(*manager).channels[0] };
        ch.sem_cpu_va
            .store((&raw const value) as u64, Ordering::Release);
        ch.submitted_fence.store(7, Ordering::Release);
        let guard = GspLockGuard::acquire(&ctx.gsp_lock);
        assert!(!unsafe { scan_channel_fences(ptr) });
        assert_eq!(ch.notified_fence.load(Ordering::Acquire), None);
        drop(guard);
        assert!(unsafe { scan_channel_fences(ptr) });
        assert_eq!(ch.notified_fence.load(Ordering::Acquire), Some(7));
        let guard = GspLockGuard::acquire(&ctx.gsp_lock);
        ch.sem_cpu_va.store(0, Ordering::Release);
        drop(guard);
        assert!(!unsafe { scan_channel_fences(ptr) });
        assert_eq!(unsafe { dxgk_ddi_stop_device(ptr.cast()) }, 0);
        assert_eq!(pool_balance(), initial);
    });
}

#[test]
fn physical_heap_preserves_sibling_and_rolls_back_each_nonpaged_failure() {
    use super::rm_pool::Buffer;
    use nv_win_core::rmapi::framebuffer::{Field, Heap};
    let before = pool_balance();
    let mut heap: Heap<Buffer, 2> = Heap::EMPTY;
    assert_eq!(heap.register(0, 65, false, Buffer::nonpaged), Some(0));
    let first = *heap.counters();
    assert_eq!(first, [2, 65, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let existing = pool_balance();
    assert_eq!(existing, before + 8);
    for k in 1..=9 {
        fail_allocation(k);
        assert_eq!(heap.register(1 << 26, 2048, true, Buffer::nonpaged), None);
        assert_eq!(heap.layout(1), None);
        assert_eq!(*heap.counters(), first);
        assert_eq!(heap.ordinary_kib(Field::Available), Some(65 * 64));
        assert_eq!(pool_balance(), existing);
    }
    assert_eq!(
        heap.register(1 << 26, 2048, true, Buffer::nonpaged),
        Some(1)
    );
    assert_eq!(pool_balance(), existing + 9);
    assert_eq!(
        *heap.counters(),
        [66, 2113, 66, 64, 2048, 64, 32, 32, 1024, 1024, 32, 32]
    );
    assert_eq!(heap.ordinary_kib(Field::Length), Some(2048 * 64));
    assert_eq!(heap.ordinary_kib(Field::Base), Some(1 << 16));
    assert_eq!(heap.ordinary_kib(Field::Capacity), Some(2113 * 64));
    assert_eq!(heap.register(1 << 28, 10, true, Buffer::nonpaged), None);
    assert!(heap.release_last());
    assert_eq!(*heap.counters(), first);
    assert_eq!(pool_balance(), existing);
    assert!(heap.release_last());
    assert!(!heap.release_last());
    assert_eq!(heap.ordinary_kib(Field::Capacity), None);
    assert_eq!(*heap.counters(), [0; 12]);
    assert_eq!(pool_balance(), before);
}

#[test]
fn startup_uses_the_advertised_paging_ordinal_for_all_its_members() {
    use nv_win_core::{scheduler::TrackingConfig, wddm_state::PAGING_NODE};
    with_adapter(|ctx| {
        let cfg = TrackingConfig::resolve(32, 1, Some(3), Some(37));
        assert!(configure_tracking(ctx, cfg));
        for (i, records) in ctx.tracking.iter().enumerate() {
            let selected = (i / 8) as u32 == PAGING_NODE;
            assert_eq!(records.capacity(), if selected { 64 } else { 37 });
        }
        assert!(configure_tracking(
            ctx,
            TrackingConfig::resolve(32, 0, None, None)
        ));
        assert!(ctx.tracking.iter().all(|lane| lane.capacity() == 32));
        assert!(!configure_tracking(
            ctx,
            TrackingConfig::resolve(0, 0, None, None)
        ));
    });
}

/// D3 for a shutdown, restart or power-off unloads GSP-RM; D3 for sleep or
/// hibernate, and every other state, only records. The DDI succeeds either
/// way, and StopDevice still completes afterwards.
#[test]
fn only_a_shutdown_d3_on_the_adapter_ends_the_session() {
    const ADAPTER: u32 = 0xffff_ffff;
    for action in 0..=7u32 {
        with_adapter(|ctx| {
            let device: *mut WddmAdapterContext = from_mut(ctx);
            assert_eq!(begin(ctx), Ok(true));
            assert!(!ctx.gsp_session.is_null());
            let ready = |ctx: &WddmAdapterContext| unsafe { (*ctx.gsp_session).ready };
            unsafe { (*ctx.gsp_session).ready = true };
            // A child device, and D0..D2 on the adapter, change nothing.
            assert_eq!(
                unsafe { dxgk_ddi_set_power_state(device.cast(), 0x100, 4, action) },
                0
            );
            for state in 1..=3 {
                assert_eq!(
                    unsafe { dxgk_ddi_set_power_state(device.cast(), ADAPTER, state, action) },
                    0
                );
            }
            assert!(ready(ctx), "action {action}");
            assert_eq!(
                unsafe { dxgk_ddi_set_power_state(device.cast(), ADAPTER, 4, action) },
                0
            );
            assert_eq!(ready(ctx), !(4..=6).contains(&action), "action {action}");
            // D0 afterwards uses no dead session and does not revive it.
            assert_eq!(
                unsafe { dxgk_ddi_set_power_state(device.cast(), ADAPTER, 1, 0) },
                0
            );
            assert_eq!(ready(ctx), !(4..=6).contains(&action));
            unsafe { (*ctx.gsp_session).ready = false };
            assert_eq!(unsafe { dxgk_ddi_stop_device(device.cast()) }, 0);
            assert_eq!(unsafe { stop_runtime(device) }, 0);
            unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        });
    }
}

/// GTX 1080 (GP104, PCI `10de:1b80`) through `dxgk_ddi_start_device`, twice: STATUS_NOT_SUPPORTED,
/// no BAR0 write, everything unwound, no output set and the adapter not published. The reason and
/// the read-only probe of each start reach the kernel log. Register values are constructed, not
/// recorded.
#[test]
fn gtx_1080_start_is_refused_without_bar0_writes_and_unwinds() {
    const LOG: [&str; 5] = [
        "StartUnsup a=0x00000134 b=0x00000002 c=0x00000001 d=0xc00000bb\n",
        "StartUnsup Pascal GP104 (chip_id 0x134) not yet supported: \
no pre-GSP StartDevice path; failing StartDevice\n",
        "PreGspProbe card: boot0=0x134000a1 post=0x00000002 posted=yes",
        "fb=0x00000208 vram=8192MiB",
        "(read-only, no index writes)\n",
    ];
    struct Info {
        list: [u32; 10],
        path: [u16; 1],
    }
    unsafe extern "system" fn provide(handle: Handle, out: *mut DxgkDeviceInfo) -> i32 {
        let info = unsafe { &mut *handle.cast::<Info>() };
        let out = unsafe { &mut *out };
        out.translated_resource_list = info.list.as_ptr().cast();
        out.device_registry_path = UnicodeString {
            length: 2,
            maximum_length: 2,
            buffer: info.path.as_mut_ptr(),
        };
        0
    }
    let _switches = crate::host::trial_switches();
    let _active = crate::host::lock_active_adapter_ctx();
    with_adapter(|ctx| {
        let _registers = crate::host::script_registers(&[
            (0, 0x1340_00a1),
            (0xa00, 0x134a_1000),
            (0x2240c, 2),
            (0x100ce0, 0x208),
        ]);
        let mut header = [0; 256];
        header[..4].copy_from_slice(&0x1b80_10deu32.to_le_bytes());
        header[4] = 7; // Command: I/O space, memory space, bus master
        ctx.physical_device_object = crate::pci::bus::tests::device(header);
        // One memory range: BAR0, 16 MiB as on the card.
        let mut info = Info {
            list: [1, 5, 0, 1, 1, 3, 0xf600_0000, 0, 0x100_0000, 0],
            path: [65],
        };
        let (si, mut os) = params();
        os.device_handle = from_mut(&mut info).cast();
        os.dxgk_cb_get_device_information = Some(provide);
        let (mut sources, mut children) = (77, 88);
        let device = from_mut(ctx);
        let initial = pool_balance();
        let mut log = std::vec![0; 1 << 14];
        let mut logged = 0;
        // Two starts whose records are read back. The log is shared: if other tests pushed the
        // marker of a start out of it before the read, that start does not count and another one
        // follows (see `the_fault_notice_is_recorded_and_changes_nothing`).
        for round in 0..200 {
            if logged == 2 {
                break;
            }
            let start = std::format!("start {round}");
            crate::klog::record_str(b"Gtx1080Test", start.as_bytes());
            let status = unsafe {
                dxgk_ddi_start_device(device.cast(), &si, &os, &mut sources, &mut children)
            };
            let n = crate::klog::read_into(&mut log);
            let text = std::string::String::from_utf8_lossy(&log[..n]);
            let published = crate::admin::active_adapter_ctx() == device;
            if status >= 0 || published {
                // Withdraw a wrongly started adapter before the test fails.
                unsafe { dxgk_ddi_stop_device(device.cast()) };
            }
            assert_eq!(status, NtStatus::NOT_SUPPORTED.raw());
            assert_eq!(crate::host::register_writes(), 0);
            assert_eq!((sources, children, published), (77, 88, false));
            let ctx = unsafe { &*device };
            assert!(!ctx.access.bound() && !ctx.bar0_map.contains32(0));
            // Only the session object stays, for the next start.
            assert_eq!(pool_balance(), initial + 1);
            if let Some(at) = text.rfind(&std::format!("Gtx1080Test {start}\n")) {
                for line in LOG {
                    assert!(text[at..].contains(line), "{start} did not log {line:?}");
                }
                logged += 1;
            }
        }
        assert_eq!(
            logged, 2,
            "the shared log never kept the records of two starts"
        );
        unsafe { GspRuntimeSession::destroy((*device).gsp_session) };
        assert_eq!(pool_balance(), initial);
    });
}
