//! Section and requestor fixtures for the passive part of the NV00DE map.
use super::*;
use crate::dxgk::{dxgk_ddi_escape, DxgkArgEscape};
use crate::gsp_session::GspRuntimeSession;
use core::cell::Cell;
use nv_win_core::rmapi::rm_class;

const SECTION: Handle = 0x15310usize as Handle;
const OBJECT: Pvoid = 0x15320usize as Pvoid;
const USER: usize = 0x1530_0000;

#[repr(align(4096))]
struct Page([u8; PAGE]);

std::thread_local! {
    static DATA: UnsafeCell<Page> = const { UnsafeCell::new(Page([0; PAGE])) };
    static FAIL: Cell<u8> = const { Cell::new(0) };
    static LIVE: Cell<u8> = const { Cell::new(0) };
    static FOREIGN: Cell<bool> = const { Cell::new(false) };
}

fn system() -> Pvoid {
    DATA.with(|page| page.get().cast())
}

fn note(before: u8, after: u8) {
    assert_eq!(SpinLock::current_irql(), nt::PASSIVE_LEVEL);
    assert_eq!(LIVE.replace(after), before);
}

pub(crate) fn close_section(handle: Handle) -> bool {
    if handle != SECTION {
        return false;
    }
    let bits = LIVE.get();
    assert_ne!(bits & 1, 0);
    note(bits, bits & !1);
    true
}

pub(crate) fn release_section(object: Pvoid) -> bool {
    if object != OBJECT {
        return false;
    }
    let bits = LIVE.get();
    assert_ne!(bits & 2, 0);
    note(bits, bits & !2);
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
    note(0, 1);
    unsafe { out.write(SECTION) };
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
    assert_eq!((handle, access, mode), (SECTION, 0, 0));
    assert!(ty.is_null() && info.is_null());
    if FAIL.get() == 2 {
        return -1;
    }
    note(1, 3);
    unsafe { out.write(OBJECT) };
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn MmMapViewInSystemSpace(
    object: Pvoid,
    base: *mut Pvoid,
    size: *mut usize,
) -> i32 {
    assert_eq!((object, unsafe { *size }), (OBJECT, PAGE));
    if FAIL.get() == 3 {
        return -1;
    }
    note(3, 7);
    unsafe { base.write(system()) };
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
    assert_eq!(
        (section, process, unsafe { *size }),
        (SECTION, CURRENT, PAGE)
    );
    assert!(offset.is_null() && unsafe { *base }.is_null());
    assert_eq!(
        (zero_bits, commit, inherit, allocation, protection),
        (0, 0, 2, 0, 2)
    );
    if FAIL.get() == 4 {
        return -1;
    }
    note(5, 13);
    unsafe { base.write(USER as Pvoid) };
    0
}

#[unsafe(no_mangle)]
extern "system" fn ZwUnmapViewOfSection(process: Handle, base: Pvoid) -> i32 {
    assert_eq!((process, base as usize), (CURRENT, USER));
    note(12, 4);
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn MmUnmapViewInSystemSpace(base: Pvoid) -> i32 {
    assert_eq!(base, system());
    assert!(unsafe { (*base.cast::<Page>()).0.iter().all(|b| *b == 0) });
    let bits = LIVE.get();
    assert_ne!(bits & 4, 0);
    note(bits, bits & !4);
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
    crate::admin::set_active_adapter_ctx(ptr);
    let st = unsafe { dxgk_ddi_escape(ptr.cast(), &args) };
    crate::admin::clear_active_adapter_ctx(ptr);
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
                (p.status, p.linear_address, LIVE.get()),
                (status::NO_MEMORY.0, 0, 0)
            );
        }
        FAIL.set(0);
        let p = get(ctx);
        assert_eq!(
            (p.status, p.linear_address, LIVE.get()),
            (0, USER as u64, 12)
        );
        assert_eq!(get(ctx).status, status::NOT_SUPPORTED.0);
        assert_eq!(poll(&mut ctx.rm_server, pid, 0x1f), status::OK);
        assert_eq!(poll(&mut ctx.rm_server, pid, 0x20), status::NOT_SUPPORTED);
        assert_eq!(poll(&mut ctx.rm_server, pid + 1, 2), status::NOT_SUPPORTED);
        let word = |off| unsafe { system().byte_add(off).cast::<u64>().read() };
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
        assert_eq!(LIVE.get(), 12);
        unmap.linear_address = p.linear_address;
        assert_eq!(escape(ctx, esc_id::RM_UNMAP_MEMORY, unmap).status, 0);
        assert_eq!(LIVE.get(), 0);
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
            assert_eq!(LIVE.replace(0), 8);
            assert_eq!(ctx.views.end.load(Ordering::Acquire), 0);
        }
        ctx.gsp_session = null_mut();
        unsafe { GspRuntimeSession::destroy(session) };
    });
}
