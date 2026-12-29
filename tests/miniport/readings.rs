//! Section and requestor fixtures for the passive part of the NV00DE map.
use super::*;
use crate::dxgk::{dxgk_ddi_escape, DxgkArgEscape};
use crate::gsp_session::GspRuntimeSession;
use core::cell::Cell;
use nv_win_core::rmapi::rm_class;

const SLOTS: usize = 2;
const SECTION: usize = 0x15310;
const OBJECT: usize = 0x15320;
const USER: usize = 0x1530_0000;

#[repr(align(4096))]
struct Page([u8; PAGE]);

std::thread_local! {
    static DATA: UnsafeCell<[Page; SLOTS]> = const {
        UnsafeCell::new([Page([0; PAGE]), Page([0; PAGE])])
    };
    static FAIL: Cell<u8> = const { Cell::new(0) };
    static LIVE: Cell<[u8; SLOTS]> = const { Cell::new([0; SLOTS]) };
    static FOREIGN: Cell<bool> = const { Cell::new(false) };
}

fn section_handle(slot: usize) -> Handle {
    (SECTION + slot) as Handle
}

fn section_slot(handle: Handle) -> Option<usize> {
    let slot = (handle as usize).checked_sub(SECTION)?;
    (slot < SLOTS).then_some(slot)
}

fn object_ptr(slot: usize) -> Pvoid {
    (OBJECT + slot) as Pvoid
}

fn object_slot(object: Pvoid) -> Option<usize> {
    let slot = (object as usize).checked_sub(OBJECT)?;
    (slot < SLOTS).then_some(slot)
}

fn user_addr(slot: usize) -> usize {
    USER + slot * PAGE
}

fn user_slot(base: Pvoid) -> Option<usize> {
    let off = (base as usize).checked_sub(USER)?;
    (off % PAGE == 0 && off / PAGE < SLOTS).then_some(off / PAGE)
}

fn system_slot(slot: usize) -> Pvoid {
    DATA.with(|pages| unsafe { (*pages.get()).as_mut_ptr().add(slot).cast() })
}

fn system_slot_of(base: Pvoid) -> Option<usize> {
    (0..SLOTS).find(|&slot| system_slot(slot) == base)
}

fn live_slot(slot: usize) -> u8 {
    LIVE.get()[slot]
}

fn note_slot(slot: usize, before: u8, after: u8) {
    assert_eq!(SpinLock::current_irql(), nt::PASSIVE_LEVEL);
    let mut state = LIVE.get();
    assert_eq!(state[slot], before);
    state[slot] = after;
    LIVE.set(state);
}

fn clear_live_slot(slot: usize) -> u8 {
    let mut state = LIVE.get();
    let prev = state[slot];
    state[slot] = 0;
    LIVE.set(state);
    prev
}

pub(crate) fn close_section(handle: Handle) -> bool {
    let Some(slot) = section_slot(handle) else {
        return false;
    };
    let bits = live_slot(slot);
    assert_ne!(bits & 1, 0);
    note_slot(slot, bits, bits & !1);
    true
}

pub(crate) fn release_section(object: Pvoid) -> bool {
    let Some(slot) = object_slot(object) else {
        return false;
    };
    let bits = live_slot(slot);
    assert_ne!(bits & 2, 0);
    note_slot(slot, bits, bits & !2);
    true
}

#[unsafe(no_mangle)]
extern "system" fn IoGetRequestorProcess(_: *mut nt::Irp) -> Pvoid {
    unsafe { nt::IoGetCurrentProcess() }
}

#[unsafe(no_mangle)]
extern "system" fn PsGetProcessId(p: Pvoid) -> Handle {
    assert_eq!(p, unsafe { nt::IoGetCurrentProcess() });
    (std::process::id() as usize + usize::from(FOREIGN.get())) as Handle
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ZwCreateSection(
    out: *mut Handle,
    rights: u32,
    attrs: *const nt::ObjectAttributes,
    size: *const i64,
    protection: u32,
    allocation: u32,
    file: Handle,
) -> i32 {
    let a = unsafe { &*attrs };
    assert_eq!(a.attributes, nt::OBJ_KERNEL_HANDLE);
    assert!(a.object_name.is_null() && a.root_directory.is_null() && file.is_null());
    assert_eq!(
        (rights, unsafe { *size }, protection, allocation),
        (6, 4096, 4, 0x0800_0000)
    );
    if FAIL.get() == 1 {
        return -1;
    }
    let slot = (0..SLOTS)
        .find(|&i| live_slot(i) == 0)
        .expect("free mock section slot");
    note_slot(slot, 0, 1);
    unsafe { out.write(section_handle(slot)) };
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ObReferenceObjectByHandle(
    handle: Handle,
    access: u32,
    ty: Pvoid,
    mode: i8,
    out: *mut Pvoid,
    info: Pvoid,
) -> i32 {
    let slot = section_slot(handle).expect("mock section handle");
    assert_eq!((access, mode), (0, 0));
    assert!(ty.is_null() && info.is_null());
    if FAIL.get() == 2 {
        return -1;
    }
    note_slot(slot, 1, 3);
    unsafe { out.write(object_ptr(slot)) };
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn MmMapViewInSystemSpace(
    object: Pvoid,
    base: *mut Pvoid,
    size: *mut usize,
) -> i32 {
    let slot = object_slot(object).expect("mock section object");
    assert_eq!(unsafe { *size }, PAGE);
    if FAIL.get() == 3 {
        return -1;
    }
    note_slot(slot, 3, 7);
    unsafe { base.write(system_slot(slot)) };
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ZwMapViewOfSection(
    section: Handle,
    process: Handle,
    base: *mut Pvoid,
    zero_bits: usize,
    commit: usize,
    offset: *mut i64,
    size: *mut usize,
    inherit: u32,
    allocation: u32,
    protection: u32,
) -> i32 {
    let slot = section_slot(section).expect("mock section handle");
    assert_eq!((process, unsafe { *size }), (CURRENT, PAGE));
    assert!(offset.is_null() && unsafe { *base }.is_null());
    assert_eq!(
        (zero_bits, commit, inherit, allocation, protection),
        (0, 0, 2, 0, 2)
    );
    if FAIL.get() == 4 {
        return -1;
    }
    note_slot(slot, 5, 13);
    unsafe { base.write(user_addr(slot) as Pvoid) };
    0
}

#[unsafe(no_mangle)]
extern "system" fn ZwUnmapViewOfSection(process: Handle, base: Pvoid) -> i32 {
    let slot = user_slot(base).expect("mock user view address");
    assert_eq!(process, CURRENT);
    note_slot(slot, 12, 4);
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn MmUnmapViewInSystemSpace(base: Pvoid) -> i32 {
    let slot = system_slot_of(base).expect("mock system view address");
    assert!(unsafe { (*base.cast::<Page>()).0.iter().all(|b| *b == 0) });
    let bits = live_slot(slot);
    assert_ne!(bits & 4, 0);
    note_slot(slot, bits, bits & !4);
    0
}

fn alloc(s: &mut RmServer, pid: u64, root: u32, parent: u32, handle: u32, class: u32) -> u32 {
    let mut packet = crate::process_exit::tests::root_request();
    for (i, v) in [root, parent, handle, class].into_iter().enumerate() {
        idx::put_u32(&mut packet, 0x30 + 4 * i, v);
    }
    s.with_caller(pid, |s| s.dispatch_nvl_escape(None, &mut packet))
        .unwrap();
    assert_eq!(idx::u32(&packet, 0x48), 0);
    idx::u32(&packet, 0x38)
}

fn objects(s: &mut RmServer, pid: u64, requested: u32) -> u32 {
    let c = alloc(s, pid, 0, 0, requested, rm_class::NV01_ROOT_CLIENT);
    alloc(s, pid, c, c, 11, rm_class::NV01_DEVICE_0);
    alloc(s, pid, c, 11, 12, rm_class::NV20_SUBDEVICE_0);
    alloc(s, pid, c, 12, 13, rusd::CLASS);
    c
}

static ACTIVE_CTX_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ActiveCtxGuard<'a> {
    ctx: *mut WddmAdapterContext,
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl Drop for ActiveCtxGuard<'_> {
    fn drop(&mut self) {
        unsafe { crate::admin::clear_active_adapter_ctx(self.ctx) };
    }
}

fn escape<T: Wire>(ctx: &mut WddmAdapterContext, id: u32, p: T) -> T {
    let mut b = [0; 0x60];
    let n = 0x30 + T::SIZE;
    b[..0x30].copy_from_slice(&crate::process_exit::tests::root_request()[..0x30]);
    idx::put_u32(&mut b, 8, n as u32);
    idx::put_u32(&mut b, 0x10, id);
    p.encode(&mut b[0x30..n]).unwrap();
    let mut args: DxgkArgEscape = unsafe { core::mem::zeroed() };
    args.private_driver_data = b.as_mut_ptr().cast();
    args.private_driver_data_size = n as u32;
    let ptr = core::ptr::from_mut(ctx);
    let st = {
        let lock = ACTIVE_CTX_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::admin::set_active_adapter_ctx(ptr);
        let _active = ActiveCtxGuard {
            ctx: ptr,
            _lock: lock,
        };
        unsafe { dxgk_ddi_escape(ptr.cast(), &args) }
    };
    assert_eq!((st, idx::u32(&b, 0x2c)), (0, NVL_ESC_STATUS_SUCCESS));
    T::decode(&b[0x30..n]).unwrap()
}

#[test]
fn passive_map_rolls_back_failures_and_only_unmaps_the_matching_view() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        let pid = crate::process_exit::current_process();
        let client = objects(&mut ctx.rm_server, pid, 0);
        let map = RmMapMemory {
            h_client: client,
            h_device: 11,
            h_memory: 13,
            flags: 1,
            length: 0xc70,
            ..Default::default()
        };
        let session = unsafe { GspRuntimeSession::alloc_uninit() };
        ctx.gsp_session = session;
        unsafe {
            ctx.views.init();
            (*session).mock_subscription();
            (*session).mock_shared_readings(42);
        }
        ctx.access.bind();
        let poll = |s: &mut RmServer, owner, mask: u64| {
            s.with_caller(owner, |s| {
                s.dispatch_control_params(
                    None,
                    client,
                    13,
                    rusd::CMD_REQUEST_DATA_POLL,
                    &mut mask.to_le_bytes(),
                )
            })
        };
        assert_eq!(poll(&mut ctx.rm_server, pid, 2), status::NOT_SUPPORTED);
        let pending = ctx.rm_server.begin_readings_map(pid, &map).unwrap();
        assert!(ctx.rm_server.release_process_client(pid));
        assert_eq!(objects(&mut ctx.rm_server, pid, client), client);
        assert!(!ctx.rm_server.finish_readings_map(pending, true));
        let get = |c: &mut WddmAdapterContext| escape(c, esc_id::RM_MAP_MEMORY, map);
        crate::host::set_irql(2);
        assert_eq!(get(ctx).status, status::NOT_SUPPORTED.0);
        crate::host::set_irql(0);
        FOREIGN.set(true);
        assert_eq!(get(ctx).status, status::NOT_SUPPORTED.0);
        FOREIGN.set(false);
        for fault in 1..=4 {
            FAIL.set(fault);
            let p = get(ctx);
            assert_eq!(
                (p.status, p.linear_address, live_slot(0)),
                (status::NO_MEMORY.0, 0, 0)
            );
        }
        FAIL.set(0);
        let p = get(ctx);
        assert_eq!(
            (p.status, p.linear_address, live_slot(0)),
            (0, user_addr(0) as u64, 12)
        );
        assert_eq!(get(ctx).status, status::NOT_SUPPORTED.0);
        assert_eq!(poll(&mut ctx.rm_server, pid, 0x1f), status::OK);
        assert_eq!(poll(&mut ctx.rm_server, pid, 0x20), status::NOT_SUPPORTED);
        assert_eq!(poll(&mut ctx.rm_server, pid + 1, 2), status::NOT_SUPPORTED);
        let word = |off| unsafe { system_slot(0).byte_add(off).cast::<u64>().read() };
        assert_eq!(word(0x908), 42);
        assert_eq!(word(0x58) >> 32, 405_000);
        assert_eq!(word(0xc70), 0);
        unsafe { (*session).mock_shared_readings(44) };
        let lock = unsafe { ctx.views.mutex.acquire() }.unwrap();
        unsafe { refresh(core::ptr::from_ref(ctx).cast_mut()) };
        assert_eq!(word(0x908), 42);
        drop(lock);
        unsafe { refresh(ctx) };
        assert_eq!(word(0x908), 44);
        let mut unmap = RmUnmapMemory {
            h_client: client,
            h_device: 11,
            h_memory: 13,
            linear_address: p.linear_address + 8,
            ..Default::default()
        };
        assert_eq!(
            escape(ctx, esc_id::RM_UNMAP_MEMORY, unmap).status,
            status::NOT_SUPPORTED.0
        );
        assert_eq!(live_slot(0), 12);
        unmap.linear_address = p.linear_address;
        assert_eq!(escape(ctx, esc_id::RM_UNMAP_MEMORY, unmap).status, 0);
        assert_eq!(live_slot(0), 0);
        for exit in [true, false] {
            assert_eq!(get(ctx).status, 0);
            if exit {
                assert!(ctx.rm_server.release_process_client(pid));
                unsafe { refresh(ctx) };
                assert_eq!(objects(&mut ctx.rm_server, pid, client), client);
            } else {
                unsafe { stop(ctx) };
            }
            // Only the OS-owned, zeroed user mapping remains until process teardown.
            assert_eq!(clear_live_slot(0), 8);
            assert_eq!(ctx.views.end.load(Ordering::Acquire), 0);
        }
        ctx.gsp_session = null_mut();
        unsafe { GspRuntimeSession::destroy(session) };
    });
}

#[test]
fn two_readers_keep_isolated_pages_across_refresh_and_retire() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        let pid = crate::process_exit::current_process();
        let client_a = objects(&mut ctx.rm_server, pid, 0);
        let client_b = objects(&mut ctx.rm_server, pid, 0);
        assert_ne!(client_a, client_b);
        let map_a = RmMapMemory {
            h_client: client_a,
            h_device: 11,
            h_memory: 13,
            flags: 1,
            length: 0xc70,
            ..Default::default()
        };
        let map_b = RmMapMemory {
            h_client: client_b,
            ..map_a
        };
        let session = unsafe { GspRuntimeSession::alloc_uninit() };
        ctx.gsp_session = session;
        unsafe {
            ctx.views.init();
            (*session).mock_subscription();
            (*session).mock_shared_readings(42);
        }
        ctx.access.bind();

        let p_a = escape(ctx, esc_id::RM_MAP_MEMORY, map_a);
        let p_b = escape(ctx, esc_id::RM_MAP_MEMORY, map_b);
        assert_eq!((p_a.status, p_a.linear_address), (0, user_addr(0) as u64));
        assert_eq!((p_b.status, p_b.linear_address), (0, user_addr(1) as u64));
        assert_eq!(LIVE.get(), [12, 12]);
        assert_ne!(system_slot(0), system_slot(1));

        let word = |slot, off| unsafe { system_slot(slot).byte_add(off).cast::<u64>().read() };
        assert_eq!((word(0, 0x908), word(1, 0x908)), (42, 42));

        // Refreshing updates both isolated reader pages independently.
        unsafe { (*session).mock_shared_readings(44) };
        unsafe { refresh(ctx) };
        assert_eq!((word(0, 0x908), word(1, 0x908)), (44, 44));

        // Retiring reader A zeroes and unmaps only slot 0; reader B stays mapped and intact.
        let unmap_a = RmUnmapMemory {
            h_client: client_a,
            h_device: 11,
            h_memory: 13,
            linear_address: p_a.linear_address,
            ..Default::default()
        };
        assert_eq!(escape(ctx, esc_id::RM_UNMAP_MEMORY, unmap_a).status, 0);
        assert_eq!(LIVE.get(), [0, 12]);
        assert_eq!((word(0, 0x908), word(1, 0x908)), (0, 44));

        // A later refresh updates only the remaining live reader and leaves slot 0 zeroed.
        unsafe { (*session).mock_shared_readings(47) };
        unsafe { refresh(ctx) };
        assert_eq!((word(0, 0x908), word(1, 0x908)), (0, 47));

        let unmap_b = RmUnmapMemory {
            h_client: client_b,
            h_device: 11,
            h_memory: 13,
            linear_address: p_b.linear_address,
            ..Default::default()
        };
        assert_eq!(escape(ctx, esc_id::RM_UNMAP_MEMORY, unmap_b).status, 0);
        assert_eq!(LIVE.get(), [0, 0]);
        assert_eq!((word(0, 0x908), word(1, 0x908)), (0, 0));

        ctx.gsp_session = null_mut();
        unsafe { GspRuntimeSession::destroy(session) };
    });
}
