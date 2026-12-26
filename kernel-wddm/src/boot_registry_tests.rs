//! The test binary shares the DriverEntry Zw and Io imports. Redirect
//! only this thread's calls while exercising the deferred lookup paths.
use super::*;
use crate::host::{fail_next_allocation, pool_balance, set_irql};
use crate::nt::ObjectAttributes;
use nv_win_core::gpu::gsp_boot::registry::{self, prepare};
use std::{cell::RefCell, vec::Vec};

#[derive(Default)]
struct Script {
    calls: Vec<(char, usize)>,
    types: [u32; 2],
    fail: usize,
}

std::thread_local! {
    static SCRIPT:RefCell<Option<Script>>=const{RefCell::new(None)};
}

pub(in crate::dxgk) fn active() -> bool {
    SCRIPT.with_borrow(Option::is_some)
}
fn begin(types: [u32; 2], fail: usize) {
    SCRIPT.with_borrow_mut(|s| {
        *s = Some(Script {
            types,
            fail,
            calls: Vec::new(),
        })
    });
}
fn finish() -> Vec<(char, usize)> {
    SCRIPT.with_borrow_mut(|s| s.take().unwrap().calls)
}
fn event(kind: char, k: usize) -> bool {
    SCRIPT.with_borrow_mut(|s| {
        let s = s.as_mut().unwrap();
        s.calls.push((kind, k));
        s.calls.len() == s.fail
    })
}
fn open(out: *mut Handle, n: usize) -> i32 {
    if event('o', n) {
        return -1;
    }
    unsafe { *out = n as Handle }
    0
}

pub(in crate::dxgk) unsafe fn driver(
    driver: *mut DriverObject,
    ty: u32,
    access: u32,
    flags: u32,
    out: *mut Handle,
) -> i32 {
    if driver.is_null() || ty > 1 || access != 0x20019 || flags != 0 {
        return -1;
    }
    open(out, 10 + ty as usize)
}
pub(in crate::dxgk) unsafe fn device(
    pdo: *mut DeviceObject,
    ty: u32,
    access: u32,
    out: *mut Handle,
) -> i32 {
    if pdo.is_null() || ty != 2 || access != 0x20019 {
        return -1;
    }
    open(out, 12)
}
fn matches_name(p: *const UnicodeString, name: &str) -> bool {
    let Some(s) = (unsafe { p.as_ref() }) else {
        return false;
    };
    let text = unsafe { core::slice::from_raw_parts(s.buffer, usize::from(s.length) / 2) };
    text.iter().copied().eq(name.encode_utf16())
}
pub(in crate::dxgk) unsafe fn named(
    out: *mut Handle,
    access: u32,
    attrs: *const ObjectAttributes,
) -> i32 {
    let a = unsafe { &*attrs };
    if a.attributes != 0x240 || a.length != 48 || access != 1 {
        return -1;
    }
    let p = a.object_name;
    let n = match a.root_directory as usize {
        10 | 11 if matches_name(p, r"Global\GridSW") => a.root_directory as usize + 10,
        0 if matches_name(p, "Adapter") => 13,
        0 if matches_name(p, "Service") => 14,
        0 if matches_name(
            p,
            r"\REGISTRY\MACHINE\SYSTEM\CurrentControlSet\Services\nvlddmkm\Global\GridSW",
        ) =>
        {
            15
        }
        _ => return -1,
    };
    open(out, n)
}

pub(in crate::dxgk) unsafe fn query(
    key: Handle,
    name: *const UnicodeString,
    class: u32,
    out: Pvoid,
    size: u32,
    used: *mut u32,
) -> i32 {
    let k = key as usize;
    if size != 16 || class != 2 || !matches_name(name, "GridSwPkg") || event('v', k) {
        return -1;
    }
    let ty = SCRIPT.with_borrow(|s| s.as_ref().unwrap().types[usize::from(k == 20)]);
    let data = if k == 20 { 0x12345678 } else { 0x87654321 };
    unsafe {
        *out.cast::<[u32; 4]>() = [0, ty, 4, data];
        *used = 16;
    }
    0
}

pub(in crate::dxgk) unsafe fn close(key: Handle) -> i32 {
    event('c', key as usize);
    0
}

fn fill(data: &[u32], out: Pvoid, size: u32, used: *mut u32) -> i32 {
    let n = core::mem::size_of_val(data) as u32;
    unsafe {
        *used = n;
    }
    if size == 0 && out.is_null() {
        return 0xc0000023u32 as i32;
    }
    if size != n || out.is_null() {
        return -1;
    }
    unsafe { copy_nonoverlapping(data.as_ptr(), out.cast(), data.len()) }
    0
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ZwQueryKey(
    key: Handle,
    class: u32,
    out: Pvoid,
    size: u32,
    used: *mut u32,
) -> i32 {
    if class != 2 || event('m', key as usize) {
        return -1;
    }
    let mut meta = [0; 11];
    meta[8] = 1;
    fill(&meta, out, size, used)
}

#[unsafe(no_mangle)]
unsafe extern "system" fn ZwEnumerateValueKey(
    key: Handle,
    index: u32,
    class: u32,
    out: Pvoid,
    size: u32,
    used: *mut u32,
) -> i32 {
    if class != 1 || index != 0 || event('e', key as usize) {
        return -1;
    }
    fill(&[0, 4, 24, 4, 2, 0x78, key as u32], out, size, used)
}

fn exercise(modern: bool, f: impl FnOnce(&mut Provider<'_>)) {
    let owner = Loaded::empty();
    let mut s = wide::<8>(b"Service");
    let mut a = wide::<8>(b"Adapter");
    let path = counted(&mut a);
    unsafe {
        owner
            .save(core::ptr::dangling_mut(), &counted(&mut s))
            .unwrap()
    };
    s.fill(0);
    let mut provider = unsafe {
        owner
            .bind(core::ptr::dangling_mut(), &path, modern)
            .unwrap()
    };
    f(&mut provider);
    assert_eq!(pool_balance(), 1);
    unsafe {
        owner.clear();
        owner.clear();
    }
    assert_eq!(pool_balance(), 0);
}

#[test]
fn service_path_preserves_spare_bytes_and_clears_even_after_failure() {
    let owner = Loaded::empty();
    let mut s = wide::<8>(b"Service");
    let path = counted(&mut s);
    let driver = core::ptr::dangling_mut::<DriverObject>();
    s[7] = 0xa5ff;
    fail_next_allocation();
    assert_eq!(
        unsafe { owner.save(driver, &path) },
        Err(NtStatus::INSUFFICIENT_RESOURCES)
    );
    assert_eq!(pool_balance(), 0);
    unsafe { owner.save(driver, &path).unwrap() };
    s.fill(0);
    set_irql(1);
    let err = unsafe { owner.bind(null_mut(), &path, false) }.err();
    set_irql(0);
    assert_eq!(err, Some(NvStatus::INVALID_LOCK_STATE));
    let p = unsafe { owner.bind(null_mut(), &path, false).unwrap() };
    assert!(matches_name(&p.service, "Service"));
    assert_eq!(p.service.maximum_length, 16);
    assert_eq!(unsafe { *p.service.buffer.add(7) }, 0xa5ff);
    unsafe { owner.clear() };
    assert!(owner.driver.load(Ordering::Acquire).is_null());
    assert!(owner.path.load(Ordering::Acquire).is_null());
    assert_eq!(pool_balance(), 0);
}

#[test]
fn real_provider_uses_class_two_metadata_and_three_class_one_value_passes() {
    for modern in [false, true] {
        exercise(modern, |r| {
            begin([4, 5], 0);
            let mut size = 0;
            let b = prepare(r, &mut size).unwrap();
            assert_eq!(pool_balance(), 2);
            let expected: &[u32] = if modern { &[10, 11, 12] } else { &[14, 13] };
            assert_eq!(size as usize, 8 + 18 * expected.len());
            for (i, &k) in expected.iter().enumerate() {
                let pos = 16 + 16 * i;
                assert_eq!(&b.as_ref()[pos..pos + 4], &k.to_le_bytes());
            }
            let events = finish();
            for k in expected {
                for (event, count) in [('o', 2), ('c', 2), ('m', 4), ('e', 6)] {
                    assert_eq!(
                        events
                            .iter()
                            .filter(|&&v| v == (event, *k as usize))
                            .count(),
                        count
                    );
                }
            }
        });
    }
}

#[test]
fn subkey_open_and_value_failures_retry_the_parameters_root_after_closing_handles() {
    exercise(true, |r| {
        for (types, fail, expected) in [
            ([5, 3], 0, 0x87654321),
            ([3, 4], 0, 0x12345678),
            ([4, 5], 1, 0x12345678),
            ([5, 4], 2, 0x12345678),
            ([4, 4], 4, 0x12345678),
            ([3, 1], 0, 0),
        ] {
            begin(types, fail);
            assert_eq!(r.grid_package(), expected);
            let calls = finish();
            assert_eq!(calls.first(), Some(&('o', 11)));
            assert_eq!(
                calls.last(),
                Some(&('c', if expected == 0x87654321 { 21 } else { 20 }))
            );
            if fail != 1 {
                assert_eq!(calls[2], ('c', 11));
            }
            if fail == 4 {
                assert_eq!(calls[4..6], [('c', 21), ('o', 10)]);
            }
        }
    });
}

#[test]
fn legacy_provisioning_uses_absolute_key_and_no_retry() {
    exercise(false, |r| {
        begin([5, 1], 0);
        assert_eq!(r.grid_package(), 0x87654321);
        assert_eq!(finish(), [('o', 15), ('v', 15), ('c', 15)]);
        begin([3, 4], 0);
        assert_eq!(r.grid_package(), 0);
        assert_eq!(finish(), [('o', 15), ('v', 15), ('c', 15)]);
        begin([5, 5], 0);
        fail_next_allocation();
        assert_eq!(r.grid_package(), 0);
        assert!(finish().is_empty());
    });
}

#[test]
fn every_pool_failure_releases_the_table_and_queries() {
    exercise(true, |r| {
        for n in 1..=16 {
            begin([4, 4], 0);
            crate::host::fail_allocation(n);
            let mut size = 0;
            assert_eq!(
                prepare(r, &mut size).err(),
                Some(registry::ALLOCATION_FAILED)
            );
            let calls = finish();
            assert_eq!(
                calls.iter().filter(|v| v.0 == 'o').count(),
                calls.iter().filter(|v| v.0 == 'c').count()
            );
            assert_eq!(pool_balance(), 1);
        }
    });
}
