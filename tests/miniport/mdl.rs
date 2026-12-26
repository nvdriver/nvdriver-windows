//! Synthetic B004h tracked MDL provider and kernel address mapper.
use super::super::{policy, Callbacks as Provider};
use super::*;
use core::{cell::RefCell, ptr};
use std::{string::String, vec, vec::Vec};

const N: usize = 0x2b000;
const H: Handle = ptr::without_provenance_mut(48);
const A: Handle = ptr::without_provenance_mut(64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Normal,
    Reject,
    Map,
    Short,
    ShortTwice,
    NoHandle,
    NoDescriptor,
    Chain,
    Offset,
    Mapped,
    Length,
    Duplicate,
    Wide,
    FreeError,
}

struct Context {
    events: String,
    words: Vec<u64>,
    descriptor: *mut Descriptor,
    test: Case,
    valid: bool,
}
impl Context {
    fn new(test: Case) -> Self {
        Self {
            test,
            events: String::new(),
            words: vec![0; N / 8],
            descriptor: null_mut(),
            valid: true,
        }
    }
    fn record(&mut self, code: char) {
        self.valid &= unsafe { crate::nt::KeGetCurrentIrql() } == 0;
        self.events.push(code);
    }
}
std::thread_local! {
    static STATE:RefCell<Context>=RefCell::new(Context::new(Case::Normal));
}

unsafe extern "system" fn request(adapter: Handle, args: *mut Allocate) -> i32 {
    let a = unsafe { &mut *args };
    STATE.with_borrow_mut(|cx| {
        cx.valid &= adapter == A
            && a.low == 0x80_0000
            && a.high == 0xf_ffff_ffff_ffff
            && a.size == N
            && a.skip == 0
            && a.cache == 2
            && a.flags == 0
            && a.handle.is_null()
            && a.mdl.is_null();
        let short = cx.test == Case::ShortTwice || (cx.test == Case::Short && cx.events.is_empty());
        cx.record('P');
        if cx.test != Case::NoHandle {
            a.handle = H;
        }
        if cx.test == Case::Reject {
            return -1;
        }
        if cx.test == Case::NoDescriptor {
            return 0;
        }
        let size = 48 + 43 * size_of::<usize>();
        let raw = unsafe {
            crate::nt::ExAllocatePool2(
                crate::nt::POOL_FLAG_NON_PAGED,
                size,
                crate::nt::NVWIN_POOL_TAG,
            )
        }
        .cast::<Descriptor>();
        if raw.is_null() {
            return -1;
        }
        let d = unsafe { &mut *raw };
        d.length = size as i16;
        d.bytes = if short { 0x2a000 } else { N as u32 };
        let pages = unsafe { core::slice::from_raw_parts_mut(raw.add(1).cast::<usize>(), 43) };
        for (i, p) in pages.iter_mut().enumerate() {
            *p = 0x1000
                + i
                + if i >= 25 {
                    1 << 36
                } else if i >= 7 {
                    0x20000
                } else {
                    0
                };
        }
        match cx.test {
            Case::Chain => d.next = raw,
            Case::Offset => d.offset = 1,
            Case::Mapped => d.flags = 1,
            Case::Length => d.length -= 8,
            Case::Duplicate => pages[42] = pages[24],
            Case::Wide => pages[42] = 1 << 40,
            _ => {}
        }
        a.mdl = raw;
        cx.descriptor = raw;
        1
    })
}
unsafe extern "system" fn release(adapter: Handle, args: *const Free) -> i32 {
    STATE.with_borrow_mut(|cx| {
        cx.valid &= adapter == A && unsafe { (*args).handle } == H;
        cx.record('F');
        cx.descriptor = null_mut();
        if cx.test == Case::FreeError {
            -1
        } else {
            0
        }
    })
}
#[unsafe(no_mangle)]
unsafe extern "system" fn MmMapLockedPagesSpecifyCache(
    mdl: Pvoid,
    mode: i8,
    cache: u32,
    requested: Pvoid,
    bugcheck: u32,
    priority: u32,
) -> Pvoid {
    STATE.with_borrow_mut(|cx| {
        cx.valid &= mdl == cx.descriptor.cast()
            && mode == 0
            && cache == 2
            && requested.is_null()
            && bugcheck == 0
            && priority == 0x40000010;
        cx.record('M');
        if cx.test == Case::Map {
            null_mut()
        } else {
            cx.words.as_mut_ptr().cast()
        }
    })
}
#[unsafe(no_mangle)]
unsafe extern "system" fn MmUnmapLockedPages(address: Pvoid, mdl: Pvoid) {
    STATE.with_borrow_mut(|cx| {
        cx.valid &= mdl == cx.descriptor.cast() && address == cx.words.as_mut_ptr().cast();
        cx.record('U');
    })
}

#[repr(C)]
struct Table {
    header: DxgkInterface,
    reserved: [u8; 0x180 - size_of::<DxgkInterface>()],
    request: Option<Request>,
    release: Option<Release>,
}
impl Table {
    fn new() -> Self {
        let mut header = DxgkInterface::empty();
        header.size = size_of::<Self>() as u32;
        header.version = 0xb004;
        header.device_handle = A;
        Self {
            header,
            reserved: [0; 0x180 - size_of::<DxgkInterface>()],
            request: Some(request),
            release: Some(release),
        }
    }
    fn load(&self) -> Provider {
        let os = policy::Windows {
            major: 10,
            minor: 0,
            build: 26100,
        };
        let platform = policy::Platform {
            os,
            models: Default::default(),
            isolation: policy::Isolation::settings(os, None, None, None),
        };
        unsafe { Provider::load(ptr::from_ref(self).cast(), 0xb004, platform, 0x2600) }
    }
}

pub(crate) fn provider() -> Provider {
    STATE.with_borrow_mut(|cx| *cx = Context::new(Case::Normal));
    Table::new().load()
}
pub(crate) fn expect(events: &str) {
    STATE.with_borrow(|cx| {
        assert_eq!(cx.events, events, "{:?}", cx.test);
        assert!(cx.valid, "invalid packet or IRQL for {:?}", cx.test);
    })
}

#[test]
fn older_interface_uses_the_tracked_mdl_pair() {
    let initial = crate::host::pool_balance();
    let cb = provider();
    STATE.with_borrow_mut(|cx| cx.test = Case::Reject);
    assert!(unsafe { cb.queue(N) }.is_none());
    expect("PP");
    assert_eq!(crate::host::pool_balance(), initial);
}

#[test]
fn tracked_mdl_requires_both_callbacks_and_the_complete_pair() {
    for i in 0..3 {
        let _ = provider();
        let mut table = Table::new();
        match i {
            0 => table.request = None,
            1 => table.release = None,
            _ => table.header.size -= 1,
        }
        assert!(unsafe { table.load().queue(N) }.is_none());
        expect("");
    }
}

#[test]
fn tracked_system_pages_map_once_and_unmap_before_page_and_descriptor_release() {
    use Case::*;
    for (case, success, events) in [
        (Normal, true, "PMUF"),
        (Short, true, "PFPMUF"),
        (ShortTwice, false, "PFPF"),
        (Map, false, "PMF"),
        (FreeError, true, "PMUF"),
        (Chain, false, "PF"),
        (Offset, false, "PF"),
        (Mapped, false, "PF"),
        (Length, false, "PF"),
        (Duplicate, false, "PMUF"),
        (Wide, false, "PMUF"),
        (NoHandle, false, "PP"),
        (NoDescriptor, false, "PFPF"),
    ] {
        let initial = crate::host::pool_balance();
        let cb = provider();
        STATE.with_borrow_mut(|cx| cx.test = case);
        let queue = unsafe { cb.queue(N) };
        assert_eq!(queue.is_some(), success, "{case:?}");
        if let Some(q) = &queue {
            assert_eq!(q.page(42), Some((0x1000 + 42 + (1u64 << 36)) << 12));
            assert_eq!(q.page(43), None);
        }
        drop(queue);
        expect(events);
        assert_eq!(crate::host::pool_balance(), initial, "{case:?}");
    }
}
