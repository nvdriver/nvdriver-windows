//! Simulated Windows PnP stack and 256-byte PCI device. The driver calls
//! the same IRP and interface boundary in production.
use super::*;
use crate::host::{fail_next_allocation, pool_balance, trace_begin, trace_end};
use crate::nt::Irp;
use std::{boxed::Box, cell::RefCell, vec::Vec};

#[derive(Default)]
struct TestBus {
    registration: Option<(u32, [bool; 7], bool, bool)>,
    fault: u32,
    mode: u32,
    callbacks: u32,
    count: u32,
    bus: u32,
    address: u32,
    event: usize,
    operations: Vec<&'static str>,
}
std::thread_local! {
    static SURVEY:core::cell::Cell<*mut DeviceObject>=const{core::cell::Cell::new(null_mut())};
    static DEVICE:RefCell<TestBus>=RefCell::new(TestBus::default());
}

fn start(fault: u32, mode: u32, callbacks: u32, count: u32, bus: u32, address: u32) {
    DEVICE.with_borrow_mut(|d| {
        *d = TestBus {
            fault,
            mode,
            callbacks,
            count,
            bus,
            address,
            ..TestBus::default()
        }
    });
    if fault == 3 {
        fail_next_allocation();
    }
}
fn operations() -> Vec<&'static str> {
    DEVICE.with_borrow(|d| d.operations.clone())
}
fn pdo() -> *mut DeviceObject {
    let device = SURVEY.get();
    if device.is_null() {
        core::ptr::dangling_mut()
    } else {
        device
    }
}
fn top() -> *mut DeviceObject {
    core::ptr::without_provenance_mut(0x17000)
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoGetDeviceProperty(
    p: *mut DeviceObject,
    which: u32,
    n: u32,
    out: Pvoid,
    used: *mut u32,
) -> i32 {
    assert_eq!((p, n), (pdo(), 4));
    DEVICE.with_borrow_mut(|d| {
        let x = if which == 14 {
            d.operations.push("bus");
            if d.fault == 1 {
                return 0xc0000077u32 as i32;
            }
            d.bus
        } else {
            assert_eq!(which, 16);
            d.operations.push("address");
            if d.fault == 2 {
                return STATUS_NOT_SUPPORTED_RAW;
            }
            d.address
        };
        unsafe {
            *out.cast::<u32>() = x;
            *used = 4
        };
        i32::from(d.mode & 4 != 0)
    })
}

#[unsafe(no_mangle)]
unsafe extern "system" fn KeInitializeEvent(e: *mut KEvent, ty: u32, state: u8) {
    if ty == 0 {
        assert!(state <= 1);
        unsafe {
            *e = KEvent::zeroed();
            (*e).opaque[0] = u64::from(state);
        }
        return;
    }
    assert_eq!((ty, state), (1, 0));
    DEVICE.with_borrow_mut(|d| {
        d.event = e as usize;
        d.operations.push("event")
    });
    unsafe { *e = KEvent::zeroed() };
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoGetAttachedDeviceReference(p: *mut DeviceObject) -> *mut DeviceObject {
    assert_eq!(p, pdo());
    DEVICE.with_borrow_mut(|d| d.operations.push("top"));
    top()
}

#[repr(C)]
struct Request {
    irp: Irp,
    next: IoStackLocationQueryInterface,
    iosb: *mut IoStatusBlock,
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoBuildSynchronousFsdRequest(
    major: u32,
    dev: *mut DeviceObject,
    buf: Pvoid,
    n: u32,
    off: *const i64,
    e: *mut KEvent,
    iosb: *mut IoStatusBlock,
) -> *mut Irp {
    assert_eq!((major, dev, n), (27, top(), 0));
    assert!(buf.is_null() && off.is_null());
    assert_eq!(unsafe { ((*iosb).status, (*iosb).information) }, (0, 0));
    DEVICE.with_borrow_mut(|d| {
        assert_eq!(d.event, e as usize);
        d.operations.push("build");
        if d.fault == 4 {
            return null_mut();
        }
        let mut request: Box<Request> = Box::new(unsafe { core::mem::zeroed() });
        request.iosb = iosb;
        request.irp.current_stack_location = unsafe { from_mut(&mut request.next).add(1).cast() };
        Box::into_raw(request).cast()
    })
}

unsafe extern "system" fn release(context: Pvoid) {
    assert_eq!(context as usize, 0x1122);
    DEVICE.with_borrow_mut(|d| d.operations.push("unref"));
}
unsafe extern "system" fn write(_: Pvoid, _: u32, _: Pvoid, _: u32, _: u32) -> u32 {
    panic!("unexpected PCI write")
}
unsafe extern "system" fn read(c: Pvoid, space: u32, out: Pvoid, off: u32, n: u32) -> u32 {
    assert_eq!((c as usize, space), (0x1122, 0));
    assert!(matches!(
        (off, n),
        (0, 256) | (0x34, 1) | (0 | 0x14 | 0x18, 4)
    ));
    DEVICE.with_borrow_mut(|d| {
        d.operations.push("read");
        for i in 0..n.min(d.count) {
            unsafe { *out.cast::<u8>().add(i as usize) = i as u8 };
        }
        if !SURVEY.get().is_null() && n == 256 && d.count == 256 {
            unsafe {
                *out.cast::<u8>().add(11) = 6;
            }
        }
        d.count
    })
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IofCallDriver(dev: *mut DeviceObject, irp: *mut Irp) -> i32 {
    if dev == dxgkrnl() {
        return NtStatus::SUCCESS.raw();
    }
    assert_eq!(dev, top());
    // Complete and release before returning, testing the driver's IOSB
    // lifetime independently of how quickly the simulated IRP completes.
    let req = unsafe { Box::from_raw(irp.cast::<Request>()) };
    assert_eq!(req.irp.io_status.status, STATUS_NOT_SUPPORTED_RAW);
    let s = &req.next;
    assert_eq!(
        (s.major_function, s.minor_function, s.size, s.version),
        (27, 8, 64, 1)
    );
    assert_eq!(
        unsafe { *s.interface_type },
        [0x80, 0x82, 0x6b, 0x49, 0x25, 0x6f, 0xd0, 0x11, 0xbe, 0xaf, 8, 0, 0x2b, 0xe2, 9, 0x2f]
    );
    assert!(s.interface_specific_data.is_null());
    let i = unsafe { &mut *s.interface.cast::<Interface>() };
    assert!(i.get.is_none() && i.set.is_none() && i.context.is_null());
    DEVICE.with_borrow_mut(|d| {
        d.operations.push("dispatch");
        let status = if d.mode & 1 != 0 {
            STATUS_PENDING
        } else if d.mode & 8 != 0 {
            -1
        } else {
            0
        };
        let completion = if d.mode & 2 != 0 { -1 } else { 0 };
        unsafe { (*req.iosb).status = completion };
        if status >= 0 && completion >= 0 {
            i.context = 0x1122usize as Pvoid;
            i.size = 64;
            i.version = 1;
            if d.callbacks & 1 != 0 {
                i.dereference = Some(release)
            }
            if d.callbacks & 2 != 0 {
                i.set = Some(write)
            }
            if d.callbacks & 4 != 0 {
                i.get = Some(read)
            }
        }
        trace_begin();
        status
    })
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ObfDereferenceObject(p: Pvoid) {
    if !SURVEY.get().is_null() && p != top().cast() {
        let op = if p as usize == 0x17100 {
            "file"
        } else {
            assert_eq!(p, pdo().cast());
            "object"
        };
        DEVICE.with_borrow_mut(|d| d.operations.push(op));
        return;
    }
    assert_eq!(p, top().cast());
    DEVICE.with_borrow_mut(|d| {
        if d.fault != 4 {
            let waits = trace_end();
            if d.mode & 1 != 0 {
                assert_eq!(waits, [(1, d.event, 0)]);
                d.operations.push("wait");
            } else {
                assert!(waits.is_empty());
            }
        }
        d.operations.push("drop");
    })
}

#[test]
fn retained_bus_outlives_separate_pending_snapshot() {
    start(0, 0, 7, 256, 0, 0);
    let bus = unsafe { Bus::attach(pdo()) }.unwrap();
    assert_eq!(operations(), ["event", "top", "build", "dispatch", "drop"]);
    assert_eq!(pool_balance(), 1);
    start(0, 5, 5, 256, 0x89ab_cdef, 0x4312_0006);
    let mut s: Snapshot = unsafe { core::mem::zeroed() };
    assert_eq!(unsafe { s.capture(pdo()) }, 1);
    assert_eq!((s.bus, s.slot, s.field_4560), (0x89ab_cdef, 0xd2, 1));
    assert_eq!(s.location(), 0x0089_abcd_0000_efd2);
    assert_eq!(
        nv_win_core::rmapi::registered_gpu_id(s.location(), 0),
        0xabcd_efd2
    );
    assert_eq!(s.config, core::array::from_fn(|i| i as u8));
    assert_eq!(
        operations(),
        ["bus", "address", "event", "top", "build", "dispatch", "wait", "drop", "read", "unref"]
    );
    assert_eq!(pool_balance(), 1);
    drop(bus);
    assert_eq!(operations().iter().filter(|&&v| v == "unref").count(), 2);
    assert_eq!(pool_balance(), 0);
}

#[test]
fn retained_requires_both_callbacks_and_releases_on_rejection() {
    for mask in 0..8 {
        start(0, 0, mask, 0, 0, 0);
        let b = unsafe { Bus::attach(pdo()) };
        assert_eq!(b.is_ok(), mask & 6 == 6);
        drop(b);
        assert_eq!(operations().contains(&"unref"), mask & 1 != 0);
        assert_eq!(pool_balance(), 0);
    }
    for mode in [2, 3, 8] {
        start(0, mode, 7, 0, 0, 0);
        assert_eq!(
            unsafe { Bus::attach(pdo()) }.err(),
            Some(NtStatus::INSUFFICIENT_RESOURCES)
        );
        assert!(!operations().contains(&"unref"));
        assert_eq!(pool_balance(), 0);
    }
}

#[test]
fn snapshot_failure_order_and_partial_read_mutations() {
    let mut s = Snapshot {
        bus: 1,
        slot: 9,
        config: [0xa5; 256],
        field_4560: 0,
    };
    for (fault, expected) in [
        (1, 0xc0000077_u32),
        (2, 0xc00000bb),
        (3, 0xc0000001),
        (4, 0xc0000001),
        (0, 0xc000009a),
    ] {
        start(fault, 0, 7, 17, 0x27, 0x0003_0001);
        assert_eq!(unsafe { s.capture(pdo()) }, expected as i32);
        assert_eq!(s.bus, if fault == 1 { 0 } else { 0x27 });
        assert_eq!(s.slot, if matches!(fault, 1 | 2) { 0 } else { 0x23 });
        assert_eq!(s.config[16], if fault == 0 { 16 } else { 0 });
        assert!(s.config[17..].iter().all(|&x| x == 0));
        assert_eq!(operations().contains(&"drop"), matches!(fault, 0 | 4));
        assert_eq!(operations().contains(&"unref"), fault == 0);
        assert_eq!(pool_balance(), 0);
    }
}

#[test]
fn all_windows_device_and_function_numbers_and_zero_key_fallback() {
    let mut s: Snapshot = unsafe { core::mem::zeroed() };
    for slot in 0..=255 {
        start(0, 0, 7, 256, 0, ((slot & 31) << 16) | (slot >> 5));
        assert_eq!(unsafe { s.capture(pdo()) }, 0);
        assert_eq!(s.location(), u64::from(slot));
        assert_eq!(
            nv_win_core::rmapi::registered_gpu_id(s.location(), 0x1234_5678_9000),
            if slot == 0 { 0x2345_6789 } else { slot }
        );
    }
    s.bus = 0x100_0000;
    s.slot = 0;
    assert_ne!(s.location(), 0);
    assert_eq!(
        nv_win_core::rmapi::registered_gpu_id(s.location(), 0x4000),
        0
    );
    assert_eq!(pool_balance(), 0);
}

#[test]
fn retained_interface_uses_pci_space_and_native_request_widths() {
    start(0, 0, 7, 4, 0, 0);
    let bus = unsafe { Bus::attach(pdo()) }.unwrap();
    assert_eq!(bus.config_word(0), Some(0x03020100));
    assert_eq!(bus.config_word(0x14), Some(0x03020100));
    DEVICE.with_borrow_mut(|d| d.count = 1);
    assert_eq!(bus.capabilities(), Some(0));
    assert_eq!(bus.config_word(0x18), Some(0));
    DEVICE.with_borrow_mut(|d| d.count = 0);
    assert_eq!(bus.capabilities(), None);
    assert_eq!(bus.config_word(0), None);
    drop(bus);
    assert_eq!(pool_balance(), 0);
}

use crate::nt::{DriverObject, FileObject, UnicodeString};
use nv_win_core::gpu::pci_inventory::Inventory;

fn dxgkrnl() -> *mut DeviceObject {
    core::ptr::without_provenance_mut(0x17300)
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoBuildDeviceIoControlRequest(
    code: u32,
    dev: *mut DeviceObject,
    _: Pvoid,
    _: u32,
    out: Pvoid,
    len: u32,
    internal: u8,
    _: *mut KEvent,
    _: *mut IoStatusBlock,
) -> *mut Irp {
    assert_eq!(dev, dxgkrnl());
    assert_eq!(code, nv_win_abi::wddm::IOCTL_DXGK_INITIALIZE_V2);
    assert_eq!((len, internal), (8, 1));
    unsafe { out.cast::<usize>().write(register as *const () as usize) };
    core::ptr::dangling_mut()
}

unsafe extern "system" fn register(
    _: *mut DriverObject,
    _: *const UnicodeString,
    data: *mut crate::dxgk::DriverInitializationData,
) -> i32 {
    let table = unsafe { &*data };
    let reserved = [3, 4, 5, 6, 7, 8, 14].map(|i| table._reserved_408_480[i].is_null());
    DEVICE.with_borrow_mut(|d| {
        assert!(d.registration.is_none());
        d.registration = Some((
            table.version,
            reserved,
            table.dxgk_ddi_control_interrupt2.is_some(),
            table.dxgk_ddi_control_interrupt3.is_some(),
        ))
    });
    NtStatus::SUCCESS.raw()
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoGetDeviceObjectPointer(
    path: *const UnicodeString,
    access: u32,
    file: *mut *mut FileObject,
    device: *mut *mut DeviceObject,
) -> i32 {
    let path = unsafe { &*path };
    if access == 0xc0000000 {
        let text =
            unsafe { core::slice::from_raw_parts(path.buffer, usize::from(path.length / 2)) };
        assert!(text.iter().copied().eq(r"\Device\DxgKrnl".encode_utf16()));
        unsafe {
            *file = core::ptr::without_provenance_mut(0x17100);
            *device = dxgkrnl();
        }
        return 0;
    }
    assert_eq!(
        (path.length, path.maximum_length, access),
        (42, 42, 0x80000000)
    );
    let text = unsafe { core::slice::from_raw_parts(path.buffer, 21) };
    assert!(text[..17]
        .iter()
        .copied()
        .eq(r"\Device\NTPNP_PCI".encode_utf16()));
    let i = text[17..]
        .iter()
        .fold(0, |v, k| v * 10 + usize::from(*k - 48));
    DEVICE.with_borrow_mut(|d| {
        assert_eq!(i, d.operations.len());
        d.operations.push("open");
        if i < 2 || d.fault == 13 {
            return -1;
        }
        unsafe {
            *file = core::ptr::without_provenance_mut(0x17100);
            *device = pdo();
        }
        0
    })
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoGetDeviceAttachmentBaseRef(
    device: *mut DeviceObject,
) -> *mut DeviceObject {
    assert_eq!(device, pdo());
    DEVICE.with_borrow_mut(|d| d.operations.push("base"));
    device
}

#[unsafe(no_mangle)]
unsafe extern "system" fn IoEnumerateDeviceObjectList(
    driver: *mut DriverObject,
    devices: *mut *mut DeviceObject,
    bytes: u32,
    actual: *mut u32,
) -> i32 {
    assert_eq!(driver as usize, 0x17200);
    DEVICE.with_borrow_mut(|d| {
        const SMALL: i32 = 0xc0000023u32 as i32;
        if devices.is_null() {
            assert_eq!(bytes, 0);
            d.operations.push("size");
            unsafe {
                *actual = 1;
            }
            return if d.fault == 11 { -1 } else { SMALL };
        }
        assert_eq!(bytes, 8);
        d.operations.push("enumerate");
        unsafe {
            *devices = pdo();
            *actual = if d.fault == 12 { 2 } else { 1 };
        }
        if d.fault == 12 {
            SMALL
        } else {
            0
        }
    })
}

fn with_survey<T>(f: impl FnOnce() -> T) -> T {
    let mut device: Box<DeviceObject> = Box::new(unsafe { core::mem::zeroed() });
    device.flags = 0x1000;
    device.driver_object = core::ptr::without_provenance_mut(0x17200);
    SURVEY.set(from_mut(&mut *device));
    let result = f();
    SURVEY.set(null_mut());
    result
}

pub(crate) fn register_miniport() {
    start(0, 0, 7, 256, 0, 7);
    let mut driver: DriverObject = unsafe { core::mem::zeroed() };
    let mut name = [65u16];
    let path = UnicodeString {
        length: 2,
        maximum_length: 2,
        buffer: name.as_mut_ptr(),
    };
    let status =
        with_survey(|| unsafe { crate::dxgk::initialize_miniport_driver(&mut driver, &path) });
    assert_eq!(status, NtStatus::SUCCESS);
    let (version, reserved, ci2, ci3) = DEVICE.with_borrow(|d| d.registration.unwrap());
    assert_eq!(version, 0xb004);
    assert_eq!(reserved, [true; 7]);
    assert!(ci2 && !ci3);
}

fn scan(fault: u32, bytes: u32, callbacks: u32) -> (NtStatus, Inventory) {
    start(fault, 0, callbacks, bytes, 0, 7);
    let mut result = Inventory::EMPTY;
    let status = with_survey(|| result.scan(&mut inventory::Pci::default()));
    assert_eq!(pool_balance(), 0);
    (status, result)
}

#[test]
fn startup_holds_the_bottom_device_and_reads_config_before_properties() {
    let (status, scan) = scan(0, 256, 7);
    assert_eq!(status, NtStatus::SUCCESS);
    assert_eq!((scan.bridge.vendor, scan.bridge.device), (0x100, 0x302));
    assert_eq!(
        operations(),
        [
            "open",
            "open",
            "open",
            "base",
            "file",
            "size",
            "enumerate",
            "object",
            "event",
            "top",
            "build",
            "dispatch",
            "drop",
            "read",
            "bus",
            "address",
            "unref",
            "object"
        ]
    );
}

#[test]
fn short_reads_and_property_errors_skip_only_the_current_entry() {
    for (fault, bytes, callbacks, steps) in [
        (0, 255, 7, 1),
        (0, 256, 5, 0),
        (1, 256, 7, 2),
        (2, 256, 7, 3),
    ] {
        let (status, s) = scan(fault, bytes, callbacks);
        assert_eq!(status, NtStatus::SUCCESS);
        assert_eq!(s.bridge, nv_win_core::gpu::pci_inventory::Bridge::EMPTY);
        let ops = operations();
        assert_eq!(&ops[13..13 + steps], &["read", "bus", "address"][..steps]);
        assert_eq!(&ops[13 + steps..], ["unref", "object"]);
    }
}

#[test]
fn list_growth_releases_every_partial_reference_and_does_not_reopen() {
    for (fault, expected) in [(3, 1), (11, 1), (12, 2), (13, 0)] {
        let (status, _) = scan(fault, 256, 7);
        assert_eq!(status, NtStatus::INSUFFICIENT_RESOURCES);
        let ops = operations();
        assert_eq!(ops.iter().filter(|&&v| v == "object").count(), expected);
        assert_eq!(
            ops.iter().filter(|&&v| v == "open").count(),
            if fault == 13 { 10000 } else { 3 }
        );
    }
}
