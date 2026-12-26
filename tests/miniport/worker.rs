//! Host dispatcher for one adapter per parent test thread. The entry
//! supplied by the miniport runs on a real host thread. Only Windows
//! services and failure points are synthetic.
use crate::nt::{Handle, KEvent, NtStatusRaw, ObjectAttributes, Pvoid};
use core::cell::RefCell;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::vec::Vec;

type Entry = unsafe extern "system" fn(Pvoid);
#[derive(Default)]
struct Dispatcher {
    create: i32,
    wait: i32,
    join: i32,
    close: i32,
    scheduled: Option<(Entry, usize)>,
    running: Option<JoinHandle<()>>,
    calls: Vec<&'static str>,
}
std::thread_local! {
    static MOCK: RefCell<Dispatcher> = RefCell::new(Dispatcher::default());
}
static OBJECT: usize = 1;
static HANDLE: usize = 2;

pub fn fail_create(status: i32) {
    MOCK.with_borrow_mut(|m| m.create = status);
}
pub fn fail_once(wait: i32, join: i32, close: i32) {
    MOCK.with_borrow_mut(|m| {
        m.wait = wait;
        m.join = join;
        m.close = close;
    });
}
pub fn calls() -> Vec<&'static str> {
    MOCK.with_borrow_mut(|m| core::mem::take(&mut m.calls))
}

#[unsafe(no_mangle)]
unsafe extern "system" fn PsCreateSystemThread(
    out: *mut Handle,
    access: u32,
    attributes: *mut ObjectAttributes,
    process: Handle,
    id: Pvoid,
    entry: Entry,
    arg: Pvoid,
) -> NtStatusRaw {
    MOCK.with_borrow_mut(|m| {
        m.calls.push("create");
        assert!(access == 0 && attributes.is_null() && process.is_null() && id.is_null());
        assert!(m.scheduled.is_none() && m.running.is_none());
        if m.create == 0 {
            unsafe { out.write((&raw const HANDLE).cast_mut().cast()) };
            m.scheduled = Some((entry, arg as usize));
        }
        m.create
    })
}

#[unsafe(no_mangle)]
extern "system" fn PsGetCurrentThread() -> Pvoid {
    (&raw const OBJECT).cast_mut().cast()
}

#[unsafe(no_mangle)]
extern "system" fn PsTerminateSystemThread(status: i32) -> i32 {
    status
}

#[unsafe(no_mangle)]
unsafe extern "system" fn KeReadStateEvent(e: *mut KEvent) -> i32 {
    unsafe { AtomicUsize::from_ptr(e.cast()) }.load(Ordering::Acquire) as i32
}

#[unsafe(no_mangle)]
unsafe extern "system" fn KeWaitForMultipleObjects(
    count: u32,
    objects: *mut Pvoid,
    kind: u32,
    reason: u32,
    mode: i8,
    alert: u8,
    timeout: *const i64,
    blocks: Pvoid,
) -> i32 {
    assert_eq!((count, kind, reason, mode, alert), (2, 1, 0, 0, 0));
    assert!(timeout.is_null() && blocks.is_null());
    MOCK.with_borrow_mut(|m| {
        m.calls.push("wait");
        if m.wait != 0 {
            // Deterministically fail before the start routine has entered.
            return core::mem::take(&mut m.wait);
        }
        if let Some((entry, arg)) = m.scheduled.take() {
            for i in 0..2 {
                assert_eq!(unsafe { KeReadStateEvent((*objects.add(i)).cast()) }, 0);
            }
            m.running = Some(std::thread::spawn(move || unsafe { entry(arg as Pvoid) }));
        }
        let limit = Instant::now() + Duration::from_secs(5);
        while Instant::now() < limit {
            for i in 0..2 {
                if unsafe { KeReadStateEvent((*objects.add(i)).cast()) } != 0 {
                    m.calls.push(if i == 0 { "ready" } else { "stop" });
                    return i as i32;
                }
            }
            std::thread::yield_now();
        }
        nv_win_abi::NtStatus::UNSUCCESSFUL.raw()
    })
}

pub fn try_join(object: Pvoid) -> Option<i32> {
    if object != PsGetCurrentThread() {
        return None;
    }
    Some(MOCK.with_borrow_mut(|m| {
        m.calls.push("join");
        if m.join != 0 {
            return core::mem::take(&mut m.join);
        }
        if let Some(thread) = m.running.take() {
            thread.join().unwrap();
        }
        0
    }))
}

pub fn try_close(handle: Handle) -> Option<i32> {
    if handle != (&raw const HANDLE).cast_mut().cast() {
        return None;
    }
    Some(MOCK.with_borrow_mut(|m| {
        assert!(m.scheduled.is_none() && m.running.is_none());
        m.calls.push("close");
        core::mem::take(&mut m.close)
    }))
}
