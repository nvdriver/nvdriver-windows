//! Host-only WDDM callback provider. Deliberately unrelated CPU and
//! adapter addresses. Every response and page number is synthetic.
pub(crate) use super::mdl::tests as legacy;
use super::*;
use core::cell::RefCell;
use std::{boxed::Box, string::String, vec, vec::Vec};

const N: usize = 0x2b000;
const A: Handle = ptr::without_provenance_mut(16);
const H: Handle = ptr::without_provenance_mut(32);
const O: Handle = ptr::without_provenance_mut(48);

struct Fixture {
    words: Vec<u64>,
    pages: Vec<usize>,
    adl: Box<Adl>,
    events: String,
    valid: bool,
    fail: char,
    status: i32,
    null: bool,
    counts: [u32; 2],
    attempts: usize,
}
impl Fixture {
    fn new() -> Self {
        let pages: Vec<usize> = (0..44)
            .map(|i| {
                0x1000
                    + i
                    + if i >= 25 {
                        1 << 36
                    } else if i >= 7 {
                        0x20000
                    } else {
                        0
                    }
            })
            .collect();
        let adl = Box::new(Adl {
            count: 43,
            flags: 0,
            data: Frames {
                vector: pages.as_ptr(),
            },
        });
        Self {
            pages,
            words: vec![0; N / 8],
            adl,
            events: String::new(),
            valid: true,
            fail: '-',
            status: 0,
            null: false,
            counts: [43; 2],
            attempts: 0,
        }
    }
    fn record(&mut self, op: char, ok: bool) {
        self.valid &= ok && unsafe { KeGetCurrentIrql() } == 0;
        self.events.push(op);
    }
    fn reply<T>(&mut self, op: char, output: &mut *mut T, value: *mut T) -> i32 {
        self.record(op, output.is_null());
        let fault = self.fail == op;
        if !fault || !self.null {
            *output = value;
        }
        if fault {
            self.status
        } else {
            1
        }
    }
}
std::thread_local! { static FAKE: RefCell<Fixture> = RefCell::new(Fixture::new()); }

unsafe extern "system" fn create(a: *mut Create) -> i32 {
    let a = unsafe { &mut *a };
    FAKE.with_borrow_mut(|f| {
        f.attempts += 1;
        f.valid &= a.adapter.is_null()
            && a.size == N
            && a.context == 0
            && a.kind == 0
            && a.cache == 2
            && a.low == 0x800000
            && a.high == 0xf_ffff_ffff_ffff
            && a.skip == 0
            && a.flags == 0
            && a.reserved == 0
            && a.opened.is_null();
        f.reply('C', &mut a.physical, H)
    })
}
unsafe extern "system" fn map(a: *mut Map) -> i32 {
    let a = unsafe { &mut *a };
    FAKE.with_borrow_mut(|f| {
        f.valid &=
            a.physical == H && a.mode == 0 && a.reserved == 0 && a.offset == 0 && a.size == N;
        let p = f.words.as_mut_ptr().cast();
        f.reply('M', &mut a.address, p)
    })
}
unsafe extern "system" fn open(a: *mut Open) -> i32 {
    let a = unsafe { &mut *a };
    FAKE.with_borrow_mut(|f| {
        f.valid &= a.physical == H && a.adapter == A;
        f.reply('O', &mut a.opened, O)
    })
}
unsafe extern "system" fn allocate(a: *mut ListRequest) -> i32 {
    let a = unsafe { &mut *a };
    FAKE.with_borrow_mut(|f| {
        f.valid &= a.opened == O && a.size == N && a.offset == 0 && a.flags == 0 && a.reserved == 0;
        f.adl.count = f.counts[f.attempts.saturating_sub(1).min(1)];
        let m = &raw mut *f.adl;
        f.reply('A', &mut a.list, m)
    })
}
unsafe extern "system" fn free(a: *const FreeList) {
    let a = unsafe { &*a };
    FAKE.with_borrow_mut(|f| {
        let m = &raw mut *f.adl;
        f.record('F', a.opened == O && a.list == m)
    })
}
unsafe extern "system" fn close(a: *const Close) {
    FAKE.with_borrow_mut(|f| f.record('L', unsafe { (*a).opened == O }))
}
unsafe extern "system" fn unmap(a: *const Unmap) {
    let a = unsafe { &*a };
    FAKE.with_borrow_mut(|f| {
        let p = f.words.as_mut_ptr().cast();
        f.record('U', a.physical == H && a.address == p && a.size == N)
    })
}
unsafe extern "system" fn destroy(a: *const Destroy) {
    let a = unsafe { &*a };
    FAKE.with_borrow_mut(|f| f.record('D', a.physical == H && a.opened.is_null()))
}

#[repr(C)]
struct Table {
    header: DxgkInterface,
    reserved: [u8; 0x1f0 - size_of::<DxgkInterface>()],
    calls: Functions,
}
impl Table {
    fn new() -> Self {
        let mut header = DxgkInterface::empty();
        header.size = size_of::<Self>() as u32;
        header.version = 0x11007;
        header.device_handle = A;
        Self {
            header,
            reserved: [0; 0x1f0 - size_of::<DxgkInterface>()],
            calls: Functions {
                create: Some(create),
                map: Some(map),
                open: Some(open),
                allocate: Some(allocate),
                free: Some(free),
                close: Some(close),
                unmap: Some(unmap),
                destroy: Some(destroy),
            },
        }
    }
    fn load(&self, driver: u32, model: u32) -> Callbacks {
        let os = policy::Windows {
            major: 10,
            minor: 0,
            build: 26100,
        };
        let platform = Platform {
            os,
            models: Default::default(),
            isolation: policy::Isolation::settings(os, None, None, None),
        };
        unsafe { Callbacks::load(ptr::from_ref(self).cast(), driver, platform, model) }
    }
}

pub(crate) fn provider() -> Callbacks {
    FAKE.with_borrow_mut(|f| *f = Fixture::new());
    Table::new().load(0x11007, 0x3200)
}
pub(crate) fn expect(events: &str) {
    FAKE.with_borrow(|f| {
        assert_eq!(f.events, events);
        assert!(f.valid, "invalid callback packet or IRQL");
    })
}

#[test]
fn modern_provider_needs_every_callback_version_size_model_and_passive_irql() {
    let _ = provider();
    let mut table = Table::new();
    let denied = |p: Callbacks| assert!(unsafe { p.queue(N) }.is_none());
    denied(table.load(0xb004, 0x3200));
    denied(table.load(0x11007, 0x2900));
    table.header.size = 0x22f;
    denied(table.load(0x11007, 0x3200));
    table.header.size = 0x230;
    table.header.version = 0xe002;
    denied(table.load(0x11007, 0x3200));
    table.header.version = 0xe003;
    table.header.device_handle = null_mut();
    denied(table.load(0x11007, 0x3000));
    table.header.device_handle = A;
    for i in 0..8 {
        table.calls = Table::new().calls;
        match i {
            0 => table.calls.create = None,
            1 => table.calls.destroy = None,
            2 => table.calls.map = None,
            3 => table.calls.unmap = None,
            4 => table.calls.allocate = None,
            5 => table.calls.free = None,
            6 => table.calls.open = None,
            _ => table.calls.close = None,
        }
        denied(table.load(0xe003, 0x3000));
    }
    let cb = provider();
    for irql in 1..=2 {
        crate::host::set_irql(irql);
        let r = unsafe { cb.queue(N) };
        crate::host::set_irql(0);
        assert!(r.is_none());
    }
    for size in [0, N - 1, 1usize << 32] {
        assert!(unsafe { cb.queue(size) }.is_none());
    }
    expect("");
}

#[test]
fn physical_failures_reverse_only_acquired_objects_and_retry_once() {
    for (fail, sequence) in [('C', "C"), ('M', "CMD"), ('O', "CMOUD"), ('A', "CMOALUD")] {
        for (status, null) in [(-1, false), (-1, true), (0, true), (1, true)] {
            let initial = crate::host::pool_balance();
            let cb = provider();
            FAKE.with_borrow_mut(|f| {
                f.fail = fail;
                f.status = status;
                f.null = null;
            });
            crate::host::fail_next_allocation(); // first pressure request fails
            assert!(unsafe { cb.queue(N) }.is_none());
            expect(&sequence.repeat(2));
            assert_eq!(crate::host::pool_balance(), initial);
            crate::host::fail_allocation(0);
        }
    }
}

#[test]
fn undersized_adl_is_freed_before_retry_and_no_more_than_requested_pages_are_used() {
    for counts in [[42, 42], [0, 43], [42, 44], [44, 0], [0x10002a, 43]] {
        let cb = provider();
        FAKE.with_borrow_mut(|f| f.counts = counts);
        let result = unsafe { cb.queue(N) };
        assert_eq!(result.is_some(), counts != [42, 42]);
        if let Some(q) = &result {
            assert_eq!(q.size(), N);
            for i in 0..43 {
                let page = FAKE.with_borrow(|f| f.pages[i]);
                assert_eq!(q.page(i), Some((page as u64) << 12));
            }
            assert_eq!(q.page(43), None);
        }
        drop(result);
        expect(if counts[0] == 44 {
            "CMOAFLUD"
        } else {
            "CMOAFLUDCMOAFLUD"
        });
    }
}

#[test]
fn contiguous_and_vector_adapter_addresses_are_bounded_before_encoding() {
    for base in [0, 0x2000, (1 << 40) - 43, (1 << 40) - 42, usize::MAX] {
        let cb = provider();
        FAKE.with_borrow_mut(|f| {
            f.adl.flags = 1;
            f.adl.data = Frames { base };
        });
        let q = unsafe { cb.queue(N) };
        assert_eq!(
            q.as_ref().and_then(|p| p.page(42)),
            base.checked_add(42)
                .filter(|p| *p < 1 << 40)
                .map(|p| (p as u64) << 12)
        );
        drop(q);
        expect("CMOAFLUD");
    }
    for vector in [ptr::null(), ptr::without_provenance(1)] {
        let cb = provider();
        FAKE.with_borrow_mut(|f| f.adl.data = Frames { vector });
        assert!(unsafe { cb.queue(N) }.is_none());
        expect("CMOAFLUD");
    }
}

#[test]
fn malformed_tail_or_failed_page_snapshot_releases_the_complete_allocation() {
    for fault in 0..3 {
        let initial = crate::host::pool_balance();
        let cb = provider();
        if fault == 2 {
            crate::host::fail_next_allocation();
        } else {
            FAKE.with_borrow_mut(|f| {
                f.pages[42] = if fault == 0 { f.pages[3] } else { 1 << 40 };
                f.adl.data = Frames {
                    vector: f.pages.as_ptr(),
                };
            });
        }
        assert!(unsafe { cb.queue(N) }.is_none());
        expect("CMOAFLUD");
        assert_eq!(crate::host::pool_balance(), initial);
    }
}
