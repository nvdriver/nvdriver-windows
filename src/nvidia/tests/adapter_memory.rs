//! 621.01 adapter memory (synthetic RM boundaries, no device I/O).
use nv_win_abi::NvStatus;
use nv_win_core::rmapi::framebuffer::Heap;
use nv_win_core::rmapi::guard::{slots, Backend, Control};
#[path = "adapter_memory/guard.rs"]
mod guard;
#[path = "adapter_memory/heap.rs"]
mod heap;
#[path = "adapter_memory/mapping.rs"]
mod mapping;
#[path = "adapter_memory/padding.rs"]
mod padding;
use nv_win_core::rmapi::memory::local::adjustment::{Adjustment, Config};
use nv_win_core::rmapi::memory::local::attachment::{self, Provider};
use nv_win_core::rmapi::memory::local::constructor::{Ordinary, Service as Constructor};
use nv_win_core::rmapi::memory::local::descriptor::{Contiguous, Storage};
use nv_win_core::rmapi::memory::local::physical::{self, Boundary, LocalHeap, Notification};
use nv_win_core::rmapi::memory::local::validation::{self, Context, Report};
use nv_win_core::rmapi::memory::{self, Failure, Policy, Resource};
use nv_win_core::surface::layout::Kinds;
use nv_win_core::{
    mmu::activation::{Handles, Request},
    rmapi::process::transport::{dispatch, Message, Transport},
};
use std::cell::{Cell, RefCell};

const OWNER: Handles = Handles {
    client: 11,
    device: 21,
    subdevice: 31,
};

struct Service {
    state: (u8, u8),
    observed: Vec<[u8; 184]>,
    status: NvStatus,
}
impl Transport for Service {
    fn adapter_state(&self) -> (u8, u8) {
        self.state
    }
    fn synchronized<T>(&mut self, _: impl FnOnce(&mut Self) -> T) -> T {
        panic!("single adapter")
    }
    fn send(&mut self, message: Message<'_>) -> NvStatus {
        let Message::Memory(b) = message else {
            panic!("unexpected dispatch")
        };
        self.observed.push(*b);
        b[44..48].copy_from_slice(&12345u32.to_le_bytes());
        b[88..96].copy_from_slice(&0x20000u64.to_le_bytes());
        self.status
    }
}

fn put(b: &mut [u8], offset: usize, value: u32) {
    b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn scheduler_and_pad_share_the_single_adapter_dispatch() {
    for (pad, owner, handle, flags, bytes) in [
        (false, 0x4c44_444d, 0xff00_00fa, 0x14004, 65536),
        (true, 0xff08_000b, 0xff00_00ff, 0x1400c, 8192),
    ] {
        let mut b = [0u8; 184];
        for (off, v) in [
            (8, 2),
            (40, owner),
            (44, handle),
            (52, flags),
            (56, 0x800000),
            (88, bytes),
            (144, 8),
        ] {
            put(&mut b, off, v);
        }
        let mut service = Service {
            state: (0, 0),
            observed: Vec::new(),
            status: NvStatus::OK,
        };
        let result = dispatch(
            &mut service,
            Request::Memory {
                owners: &[OWNER],
                packet: &mut b,
            },
            |_, _| panic!(),
        );
        assert_eq!(result, None);
        assert!(service.observed.is_empty());
        let kind = if pad {
            Resource::Padding
        } else {
            Resource::Scheduler {
                mode: 1,
                words: 16384,
            }
        };
        let policy = Policy {
            capabilities: 1 << 17,
            global_enabled: false,
            adapter_enabled: false,
        };
        let backing = kind.acquire(&mut service, OWNER, policy).unwrap();
        put(&mut b, 0, OWNER.client);
        put(&mut b, 4, OWNER.device);
        assert_eq!(service.observed, [b]);
        assert_eq!((backing.handle(), backing.extent()), (12345, 0x20000));
        service.state = (2, 1);
        service.status = NvStatus::INVALID_ARGUMENT;
        assert_eq!(
            kind.acquire(&mut service, OWNER, policy).unwrap_err(),
            Failure::Blocked
        );
        assert_eq!(service.observed.len(), 1);
        // Releases are still dispatched in a state that bars allocations.
        assert_eq!(
            backing.release(&mut service),
            Some(NvStatus::INVALID_ARGUMENT)
        );
        let mut release = [0; 184];
        for (off, v) in [(0, 11), (4, 21), (8, 3), (40, owner), (44, 12345), (48, 1)] {
            put(&mut release, off, v);
        }
        assert_eq!(service.observed[1], release);
        service.state = (0, 0);
        assert_eq!(
            kind.acquire(&mut service, OWNER, policy).unwrap_err(),
            Failure::Provider(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(service.observed, [b, release, b]);
    }
}

#[test]
fn allocation_callback_failure_keeps_the_returned_fields_only() {
    for (flags, attr, class) in [
        (0x1400c, 0x800000, 0x40),
        (0x4004, 0x2a000000, 0x3e),
        (0, 0x4000000, 0x3e),
        (0xa0002, 0x6000000, 0x50a0),
    ] {
        let mut b = core::array::from_fn(|i| i as u8);
        put(&mut b, 8, 2);
        put(&mut b, 0x34, flags);
        put(&mut b, 0x38, attr);
        let mut expected = b;
        let mut entered = false;
        let status = memory::allocate(&mut b, |a| {
            entered = true;
            assert_eq!(
                (a.client, a.device, a.class),
                (0x03020100, 0x07060504, class)
            );
            assert_eq!(*a.handle, if flags & 0x4000 != 0 { 0x2f2e2d2c } else { 0 });
            assert_eq!(
                &a.parameters[0x30..0x40],
                if flags & 0x20000 != 0 {
                    &expected[0x80..0x90]
                } else {
                    &[0u8; 16][..]
                }
            );
            assert_eq!(a.parameters[0x40..0x68], expected[0x58..0x80]);
            *a.handle = 44;
            a.parameters.fill(0xad);
            NvStatus::INVALID_CLIENT
        });
        assert!(entered);
        assert_eq!(status, NvStatus::INVALID_CLIENT);
        put(&mut expected, 0x2c, 44);
        put(&mut expected, 0x48, 0x100);
        expected[0x18..0x28].fill(0);
        for range in [0x38..0x48, 0x58..0x60, 0x68..0x80, 0x90..0x98] {
            expected[range].fill(0xad);
        }
        assert_eq!(b, expected);
    }
}

#[test]
fn info_preserves_partial_control_values_and_releases_only_its_temporary() {
    use memory::Info;
    for borrowed in [false, true] {
        let mut b = [0xa5; 184];
        put(&mut b, 0, 11);
        put(&mut b, 4, 21);
        put(&mut b, 8, 5);
        let mut events = Vec::new();
        let status = memory::info(&mut b, &mut [0xcc; 0x404], |op| match op {
            Info::Control {
                client,
                object,
                command,
                parameters: p,
            } => {
                assert_eq!(client, 11);
                events.push(command);
                match command {
                    0xd02 => {
                        assert_eq!(object, 11);
                        assert_eq!(p, &[21, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                        put(p, 8, 0x80);
                        NvStatus::OK
                    }
                    0x800293 => {
                        assert_eq!(object, 21);
                        assert_eq!(p, &[0; 8]);
                        put(p, 4, 31);
                        if borrowed {
                            NvStatus::OK
                        } else {
                            NvStatus::OBJECT_NOT_FOUND
                        }
                    }
                    0x20801303 => {
                        assert_eq!(object, if borrowed { 31 } else { 41 });
                        let mut expected = [0; 0x404];
                        expected[0] = 6;
                        for (i, v) in [0x16, 9, 0x10, 0x11, 0x12, 0x13].into_iter().enumerate() {
                            expected[4 + i * 8] = v;
                        }
                        assert_eq!(p, expected);
                        put(p, 0, 0);
                        for (i, v) in [33, u32::MAX, u32::MAX, 55].into_iter().enumerate() {
                            put(p, 8 + i * 8, v);
                        }
                        NvStatus::INVALID_DATA
                    }
                    _ => panic!(),
                }
            }
            Info::Temporary {
                client,
                device,
                handle,
            } => {
                assert_eq!((client, device, *handle), (11, 21, 0));
                *handle = 41;
                events.push(2);
                NvStatus::OK
            }
            Info::Release { client, handle } => {
                assert_eq!((client, handle), (11, 41));
                events.push(3);
                NvStatus::INVALID_CLIENT
            }
        });
        assert_eq!(status, NvStatus::INVALID_DATA);
        if borrowed {
            assert_eq!(events, [0xd02, 0x800293, 0x20801303]);
        } else {
            assert_eq!(events, [0xd02, 0x800293, 2, 0x20801303, 3]);
        }
        for (offset, kib) in [
            (24, u64::from(u32::MAX) * 2),
            (32, 33),
            (48, 0),
            (56, 0),
            (64, 55),
        ] {
            assert_eq!(&b[offset..offset + 8], &(kib << 10).to_le_bytes());
        }
        assert_eq!(b[40..48], [0xa5; 8]);
    }
}

fn physical_owner() -> memory::local::Owner {
    use nv_win_core::surface::layout::{Mmu, Policy};
    memory::local::Owner {
        layout: Policy {
            mmu: Some(Mmu {
                big_page: 65536,
                large: [true; 3],
            }),
            force_small: false,
            prefer_2m: true,
            compression_quantum: 65536,
            compression_floor: false,
            round_small_compressed: false,
        },
        client_value: 0,
        alternate: false,
        allow_fallback: true,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Lock,
    Publish(u64),
    Unlock,
}
#[derive(Default)]
struct Trace(Vec<Action>);
impl Notification for Trace {
    fn publish(&mut self, pages: u64) {
        self.0.push(Action::Publish(pages));
    }
}
struct Adapter {
    heap: Heap<Vec<u8>, 1>,
    trace: Trace,
    eligible: bool,
}
impl Adapter {
    fn new(pages: u32) -> Self {
        let mut heap = Heap::EMPTY;
        heap.register(0, pages, false, |n| Some(vec![0; n]))
            .unwrap();
        Self {
            heap,
            trace: Trace::default(),
            eligible: true,
        }
    }
}
impl LocalHeap for Adapter {
    type Buffer = Vec<u8>;
    type Sink = Trace;
    fn eligible(&self) -> bool {
        self.eligible
    }
    fn with_primary<R>(
        &mut self,
        f: impl FnOnce(&mut Heap<Self::Buffer, 1>, &mut Self::Sink) -> R,
    ) -> R {
        self.trace.0.push(Action::Lock);
        let v = f(&mut self.heap, &mut self.trace);
        self.trace.0.push(Action::Unlock);
        v
    }
}

#[derive(Default)]
struct Execution {
    level: Option<i32>,
    reports: Vec<(u32, Report)>,
}
impl Context for Execution {
    fn level(&mut self) -> Option<i32> {
        self.level
    }
    fn global_override(&mut self) -> bool {
        false
    }
    fn domain(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus(0x51))
    }
    fn domain_enabled(&self) -> bool {
        false
    }
    fn diagnostic(&mut self, site: u32, action: Report) {
        self.reports.push((site, action));
    }
}

struct Local {
    adapter: RefCell<Adapter>,
    reports: RefCell<Vec<(u32, Report)>>,
    unlink_count: Cell<usize>,
    owned: Cell<bool>,
    borrowed: (bool, bool),
    acquire: NvStatus,
    reading: Option<Result<u64, NvStatus>>,
    locked: Cell<usize>,
    unlocked: Cell<usize>,
    checks: Cell<usize>,
    fail_record: bool,
    group: Cell<u32>,
    injected_mask: Option<u32>,
    locks: guard::Driver,
    drift: Option<u32>,
    flags: Cell<u32>,
    global: bool,
    registered: Cell<bool>,
    release_args: Cell<Option<(u32, Option<u32>)>>,
}
impl Local {
    fn new(pages: u32) -> Self {
        Self {
            adapter: RefCell::new(Adapter::new(pages)),
            reports: RefCell::default(),
            unlink_count: Cell::new(0),
            owned: Cell::new(false),
            borrowed: (false, false),
            acquire: NvStatus::OK,
            reading: None,
            locked: Cell::new(0),
            unlocked: Cell::new(0),
            checks: Cell::new(0),
            fail_record: false,
            group: Cell::new(1),
            injected_mask: None,
            locks: guard::Driver::new(1),
            drift: None,
            flags: Cell::new(0x80),
            global: false,
            registered: Cell::new(true),
            release_args: Cell::new(None),
        }
    }
}
impl Provider for &Local {
    type Buffer = Vec<u8>;
    fn pool(&self, n: usize) -> Option<Self::Buffer> {
        if self.fail_record && n == 48 {
            return None;
        }
        Some(vec![0xaa; n])
    }
    fn diagnostic(&self, site: u32, action: Report) {
        self.reports.borrow_mut().push((site, action));
    }
    fn unlink(&self, b: &[u8]) {
        assert_eq!(&b[0x8c..0x94], &1u64.to_le_bytes());
        assert_eq!(&b[0x6c..0x70], &[0; 4]);
        self.unlink_count.set(self.unlink_count.get() + 1);
    }
    fn release(&self, a: &[[u8; 8]], n: u64, special: bool) {
        assert!(!self.owned.get());
        assert_eq!((a.len(), n, special), (1, 65536, false));
        physical::release(&mut *self.adapter.borrow_mut(), a, n, special).unwrap();
    }
}

impl Backend for &Local {
    type Thread = u32;
    type Object = u32;
    fn instance(&self) -> u32 {
        0
    }
    fn membership(&self, i: u32) -> u32 {
        assert_eq!(i, 0);
        self.group.get()
    }
    fn active_mask(&self) -> u32 {
        assert!(!self.borrowed.0);
        if self.borrowed.1 {
            2
        } else {
            1
        }
    }
    fn current_thread(&self) -> u32 {
        9
    }
    fn owner(&self, i: u32) -> u32 {
        if (i == 0 && self.borrowed.0) || (i == 1 && self.borrowed.1) {
            9
        } else {
            3
        }
    }
    fn ready(&self) -> bool {
        true
    }
    fn global(&self) -> bool {
        self.global
    }
    fn device(&self) -> u32 {
        7
    }
    fn members(&self, i: u32) -> Option<u32> {
        assert_eq!(i, 7);
        Some(self.group.get())
    }
    fn held_mask(&self) -> u32 {
        self.injected_mask
            .unwrap_or_else(|| self.locks.registry.borrow().held)
    }
    fn target(&self) -> u32 {
        37
    }
    fn attached(&self) -> u32 {
        1
    }
    fn lookup(&self, i: u32) -> Option<u32> {
        assert_eq!(i, 0);
        self.registered.get().then_some(37)
    }
    fn enabled(&self, o: u32) -> bool {
        o == 37
    }
    fn lock(&self, mask: u32, option: u32) -> Result<u32, NvStatus> {
        assert_eq!(self.borrowed, (false, false));
        assert_eq!(
            mask,
            if self.global {
                u32::MAX
            } else {
                self.group.get()
            }
        );
        assert_eq!(option, 0x2000);
        self.locked.set(self.locked.get() + 1);
        if self.acquire != NvStatus::OK {
            return Err(self.acquire);
        }
        let taken = match self.injected_mask {
            Some(m) => m,
            None => slots::acquire(&self.locks, mask, 1)?,
        };
        assert!(!self.owned.replace(true));
        if let Some(next) = self.drift {
            self.group.set(next);
        }
        Ok(taken)
    }
    fn first(&self, i: u32) -> Option<u32> {
        Some(100 + i)
    }
    fn prepare_unlock(&self, mask: u32) {
        assert!(self.owned.get());
        assert_eq!(mask, self.held_mask());
    }
    fn release(&self, mask: u32, target: Option<u32>) -> NvStatus {
        assert!(self.owned.replace(false));
        self.release_args.set(Some((mask, target)));
        self.unlocked.set(self.unlocked.get() + 1);
        if self.injected_mask.is_some() {
            NvStatus(0x40)
        } else {
            slots::release(&self.locks, mask, target, 2)
        }
    }
    fn with_context(&self, change: impl FnOnce(Option<&mut u32>)) {
        let mut f = self.flags.get();
        change(Some(&mut f));
        self.flags.set(f);
    }
    fn diagnostic(&self, site: u32) {
        panic!("unexpected guard diagnostic {site:x}")
    }
}
impl Constructor for &Local {
    fn place(&self, p: memory::local::Placement, a: &mut [[u8; 8]]) -> Result<NvStatus, Boundary> {
        assert!(!self.owned.get());
        physical::place(
            &mut *self.adapter.borrow_mut(),
            p,
            a,
            &mut physical::Reply::default(),
        )
    }
    fn capability(&self) -> Option<u32> {
        assert!(self.owned.get() || self.borrowed.0 || self.borrowed.1);
        assert_eq!(self.flags.get() & 4, if self.owned.get() { 4 } else { 0 });
        self.checks.set(self.checks.get() + 1);
        Some(if self.reading.is_some() { 0x100 } else { 0 })
    }
    fn filter_enabled(&self) -> bool {
        true
    }
    fn sample(&self) -> Result<u64, NvStatus> {
        self.reading.unwrap()
    }
    fn require_special(&self) -> bool {
        false
    }
    fn unavailable(&self) -> bool {
        false
    }
}

fn ordinary() -> Ordinary {
    Ordinary {
        config: adjust_input().1,
        client_value: 5,
        ancestor_mode: 0,
    }
}

#[test]
fn local_scheduler_and_padding_reach_the_same_physical_granularity() {
    use Action::*;
    let local = Local::new(64);
    local
        .adapter
        .borrow_mut()
        .heap
        .update(0, 0..6, 2, 127)
        .unwrap();
    let original = *local.adapter.borrow().heap.counters();
    let mut records = Vec::new();
    // Observed 623a policy with an injected execution context and ancestor.
    let mut context = Execution {
        level: Some(2),
        ..Execution::default()
    };
    for (tag, flags, size) in [(0x4c44444d, 0x14004, 65536), (0xff08000b, 0x1400c, 8192)] {
        let mut packet = [0; 184];
        for (k, x) in [
            (0, 11),
            (4, 21),
            (8, 2),
            (40, tag),
            (52, flags),
            (56, 0x800000),
            (88, size),
            (144, 8),
        ] {
            put(&mut packet, k, x);
        }
        let result = memory::allocate(&mut packet, |call| {
            assert_eq!((call.client, call.device, call.class), (11, 21, 0x40));
            // In this fixture the Device is the matched ancestor.
            let memory = Ordinary {
                client_value: call.client,
                ..ordinary()
            }
            .construct(&local, &mut context, call.device, call.parameters)
            .unwrap();
            assert_eq!(&call.parameters[8..12], &(flags | 0x8000).to_le_bytes());
            assert_eq!(&call.parameters[72..80], &4096u64.to_le_bytes());
            assert_eq!(&memory.scalars()[16..20], &tag.to_le_bytes());
            assert_eq!(
                &memory.scalars()[0x68..0x6c],
                &(flags | 0x8000).to_le_bytes()
            );
            assert_eq!(memory.size(), u64::from(size));
            assert_eq!(memory.page_address(size / 4096), None);
            records.push(memory);
            NvStatus::OK
        });
        assert_eq!(result, NvStatus::OK);
        assert_eq!(&packet[52..56], &flags.to_le_bytes());
        assert_eq!(&packet[56..60], &0x10800000u32.to_le_bytes());
        assert_eq!(&packet[144..148], &9u32.to_le_bytes());
        assert_eq!(&packet[88..92], &size.to_le_bytes());
        let addr = records.last().unwrap().page_address(0).unwrap();
        assert_eq!(&packet[104..112], &addr.to_le_bytes());
        assert_eq!(&packet[112..120], &(u64::from(size) - 1).to_le_bytes());
    }
    assert_eq!(
        local.adapter.borrow().heap.page_state(0, 6, true),
        Some(0x12)
    );
    assert_eq!(
        local.adapter.borrow().heap.page_state(0, 7, true),
        Some(0x12)
    );
    for (d, page) in records.into_iter().rev().zip([7u64, 6]) {
        assert_eq!(d.page_address(0), Some(page << 16));
        assert_eq!(
            d.page_address((d.size() / 4096 - 1) as u32),
            Some((page << 16) + d.size() - 4096)
        );
        drop(d);
        assert_eq!(
            local.adapter.borrow().heap.page_state(0, page as u32, true),
            Some(0)
        );
    }
    assert_eq!(local.unlink_count.get(), 2);
    assert_eq!(
        (local.locked.get(), local.unlocked.get(), local.checks.get()),
        (2, 2, 2)
    );
    assert!(local.reports.borrow().is_empty());
    let adapter = local.adapter.borrow();
    assert_eq!(adapter.heap.counters(), &original);
    assert_eq!(
        adapter.trace.0,
        [
            Lock,
            Publish(57),
            Unlock,
            Lock,
            Publish(56),
            Unlock,
            Lock,
            Publish(57),
            Unlock,
            Lock,
            Publish(58),
            Unlock
        ]
    );
}

#[test]
fn placement_retries_only_when_allowed_and_rebuilds_the_record() {
    for (mode, alternate, allow, choices) in [
        (0, false, true, &[true, false][..]),
        (0, false, false, &[true]),
        (0x08000000, false, true, &[false]),
        (0x10000000, false, true, &[true]),
        (0x18000000, false, false, &[true, false]),
        (0x18000000, true, false, &[false]),
    ] {
        let mut owner = physical_owner();
        owner.alternate = alternate;
        owner.allow_fallback = allow;
        let mut p = [0; 128];
        put(&mut p, 24, mode | 0x800000);
        put(&mut p, 64, 3 * 65536);
        put(&mut p, 112, 4);
        let original = p;
        let mut calls = Vec::new();
        let result = owner.reserve(
            &mut p,
            |n| Some(vec![0xa5; n]),
            |plan, a| {
                assert!(a.iter().all(|v| v == &[0; 8]));
                calls.push(plan.flags & 64 != 0);
                assert_eq!(a.len(), if plan.flags & 64 != 0 { 1 } else { 3 });
                for (i, v) in a.iter_mut().enumerate() {
                    *v = (0x80000 + i as u64 * 65536).to_le_bytes();
                }
                if plan.flags & 64 != 0 {
                    NvStatus(0x51)
                } else {
                    NvStatus::OK
                }
            },
        );
        assert_eq!(calls, choices);
        if *choices.last().unwrap() {
            assert_eq!(result.err(), Some(NvStatus(0x51)));
            assert_eq!(p, original);
        } else {
            assert_eq!(&p[24..28], &0x08800000u32.to_le_bytes());
            result.unwrap().rollback(|a, n, extra| {
                assert_eq!((a.len(), n, extra), (3, 65536, true));
                assert_eq!(a[2], 0xa0000u64.to_le_bytes());
            });
        }
    }
}

#[test]
fn scattered_retry_commits_only_a_complete_vector() {
    use Action::*;
    let mut a = Adapter::new(4);
    for i in [1, 3] {
        a.heap.update(0, i..i + 1, 2, 127).unwrap();
    }
    let before = *a.heap.counters();
    let mut p = [0; 128];
    put(&mut p, 8, 0x14004);
    put(&mut p, 24, 0x800000);
    put(&mut p, 64, 2 * 65536);
    let r = physical_owner()
        .reserve_local(&mut p, |n| Some(vec![0xa5; n]), &mut a)
        .unwrap();
    assert!(!r.contiguous());
    assert_eq!(
        r.addresses(),
        &[0u64.to_le_bytes(), (2u64 << 16).to_le_bytes()]
    );
    assert_eq!(a.trace.0, [Lock, Unlock, Lock, Publish(0), Unlock]);
    r.rollback(|v, n, b| physical::release(&mut a, v, n, b).unwrap());
    assert_eq!(a.heap.counters(), &before);
    assert_eq!(&a.trace.0[5..], [Lock, Publish(2), Unlock]);

    let mut vector = [[0xaa; 8]; 3];
    let plan = memory::local::Placement {
        pages: 3,
        page_bytes: 65536,
        flags: 0x282,
        minimum: 0,
        maximum: 0,
        alignment: 65536,
    };
    let mut reply = physical::Reply {
        committed: 41,
        managed: 45,
    };
    assert_eq!(
        physical::place(&mut a, plan, &mut vector, &mut reply),
        Ok(NvStatus(0x51))
    );
    assert_eq!(
        vector,
        [0u64.to_le_bytes(), (2u64 << 16).to_le_bytes(), [0xaa; 8]]
    );
    assert_eq!((reply.committed, reply.managed), (41, 0));
    assert_eq!(&a.trace.0[8..], [Lock, Unlock]);
    assert_eq!(*a.heap.counters(), before);
}

#[test]
fn unsupported_recovery_does_not_retry_or_commit() {
    let mut a = Adapter::new(4);
    a.heap.update(0, 0..4, 0x11, 127).unwrap();
    let before = *a.heap.counters();
    let mut p = [0; 128];
    put(&mut p, 8, 0x14004);
    put(&mut p, 24, 0x800000);
    put(&mut p, 64, 65536);
    let original = p;
    let r = physical_owner().reserve_local(&mut p, |n| Some(vec![0; n]), &mut a);
    assert_eq!(
        r.err(),
        Some(physical::Error::Boundary(Boundary::NeedsRecovery))
    );
    assert_eq!(p, original);
    assert_eq!(a.trace.0, [Action::Lock, Action::Unlock]);
    assert_eq!(*a.heap.counters(), before);
    assert_eq!(a.heap.page_state(0, 0, true), Some(0x11));
}

#[test]
fn release_checks_the_full_list_before_clearing_units_and_group_flags() {
    let mut a = Adapter::new(1024);
    a.heap.set_group_flags(0, 0, 1, 1).unwrap();
    a.heap.update(0, 0..2, 0x56, 127).unwrap();
    let words = [0u64.to_le_bytes(), (1024u64 << 16).to_le_bytes()];
    assert_eq!(
        physical::release(&mut a, &words, 65536, false),
        Err(Boundary::Geometry)
    );
    assert_eq!(a.heap.page_state(0, 0, true), Some(0x56));
    assert_eq!(a.heap.group_state(0, 0), Some(0x20001));
    let words = [0u64.to_le_bytes(), 65536u64.to_le_bytes()];
    physical::release(&mut a, &words, 65536, true).unwrap();
    for i in 0..2 {
        assert_eq!(a.heap.page_state(0, i, true), Some(0x44));
    }
    assert_eq!(a.heap.group_state(0, 0), Some(0));
    assert_eq!(a.heap.counters()[1], 1024);
    assert_eq!(
        a.trace.0,
        [
            Action::Lock,
            Action::Unlock,
            Action::Lock,
            Action::Publish(1024),
            Action::Unlock
        ]
    );
}

#[test]
fn validation_preserves_early_and_late_mutations() {
    let mut p = [0; 128];
    put(&mut p, 4, 5);
    put(&mut p, 8, 0x02014004);
    put(&mut p, 64, 8192);
    p[96..104].fill(0xa5);
    let mut c = Execution::default();
    assert_eq!(validation::admit(&mut c, 5, &mut p), NvStatus(0x40));
    assert_eq!(&p[24..28], &0x08000000u32.to_le_bytes());
    assert_eq!(&p[96..104], &[0xa5; 8]);
    assert_eq!(
        c.reports,
        [
            (0x30, Report::Check),
            (0x273, Report::Detail(NvStatus(0x40)))
        ]
    );
    c.level = Some(0x80000000u32 as i32);
    put(&mut p, 112, 1);
    assert_eq!(validation::admit(&mut c, 2, &mut p), NvStatus(31));
    assert_eq!(&p[24..28], &0x08000000u32.to_le_bytes());
    assert_eq!(&p[96..104], &[0xa5; 8]);
    c.level = Some(2);
    for id in [0, 0xdeaf0000, 0xdeaf0001, 0xdeaf0002, 0xdeaf0003, u32::MAX] {
        put(&mut p, 0, id);
        assert_eq!(validation::validate(&mut c, &mut p), NvStatus(0x39));
        assert_eq!(&p[8..12], &0x1c004u32.to_le_bytes());
        assert_eq!(&p[96..104], &[0; 8]);
        assert_eq!(&p[28..32], &[0; 4]);
    }
    for id in [1, 0xdeaeffff, 0xdeaf0004, u32::MAX - 1] {
        put(&mut p, 0, id);
        assert_eq!(validation::validate(&mut c, &mut p), NvStatus::OK);
        assert_eq!(&p[28..32], &0x40000u32.to_le_bytes());
    }
    put(&mut p, 28, 0x08000000);
    assert_eq!(validation::admit(&mut c, 0, &mut p), NvStatus(0x51));
    assert_eq!(&p[28..32], &0x08040000u32.to_le_bytes());
    assert!(c.reports.ends_with(&[
        (0xa3, Report::Detail(NvStatus(0x51))),
        (0x273, Report::Detail(NvStatus(0x51)))
    ]));
}

#[test]
fn descriptor_displacement_storage_and_size_conflict() {
    let mut d = Storage::new(4097, |n| Some(vec![0xa5; n])).unwrap();
    d.populate(0x2fff, 6, 9);
    let read = |k| u64::from_le_bytes(d.scalars()[k..k + 8].try_into().unwrap());
    assert_eq!(
        (read(0x18), read(0x30), read(0x38), read(0x60)),
        (2, 4097, 8192, 4095)
    );
    assert_eq!(&d.scalars()[0x84..0x88], &256u32.to_le_bytes());
    assert_eq!(d.address(0), 0x2000);
    assert_eq!(d.address(1), 0x3000);
    assert_eq!(d.address(0x100001), 0x3000);
    d.set_granularity(65536);
    let mut diagnostic = None;
    assert_eq!(
        d.select_granularity(|n| diagnostic = Some(n)),
        NvStatus::INVALID_ARGUMENT
    );
    assert_eq!(diagnostic, Some(0x5f2));
    assert_eq!(&d.scalars()[16..24], &65536u64.to_le_bytes());
}

#[test]
fn descriptor_pool_failure_returns_intact_page_zero_for_rollback() {
    let mut a = Adapter::new(1);
    let mut p = [0; 128];
    put(&mut p, 8, 0x1c004);
    put(&mut p, 24, 0x800000);
    put(&mut p, 64, 4096);
    let r = physical_owner()
        .reserve_local(&mut p, |n| Some(vec![0; n]), &mut a)
        .unwrap();
    let (status, r) = Contiguous::bind(r, 4096, 0, 0, |_| None::<Vec<u8>>)
        .err()
        .unwrap();
    assert_eq!(status, NvStatus(0x51));
    assert_eq!(r.addresses(), &[[0; 8]]);
    assert_eq!(a.heap.counters()[1], 0);
    r.rollback(|v, n, b| physical::release(&mut a, v, n, b).unwrap());
    assert_eq!(a.heap.counters()[1], 1);
}

fn adjust_input() -> ([u8; 128], Config) {
    let mut p = [0u8; 128];
    for (k, x) in [(8, 0x1c00c), (24, 0x10800000), (28, 8), (64, 8192)] {
        put(&mut p, k, x);
    }
    let mut layout = physical_owner().layout;
    layout.mmu.as_mut().unwrap().large = [true, true, false];
    layout.prefer_2m = false;
    (
        p,
        Config {
            layout,
            kinds: Kinds::default(),
            preserve_kind: true,
            global_alignment: 4096,
        },
    )
}

#[test]
fn adjustment_selects_kind_and_combines_nondividing_units() {
    for (preserve, unit, alignment, kind) in [
        (false, 3000, 1536000u64, 6u32),
        (true, 3000, 1536000, 0),
        (true, u64::MAX, u64::MAX, 0),
    ] {
        let (mut p, mut config) = adjust_input();
        config.preserve_kind = preserve;
        config.global_alignment = unit;
        let mut work = Adjustment::begin(&p, 1, 1, |n| Some(vec![0xaa; n])).unwrap();
        let mut reports = Vec::new();
        assert_eq!(
            work.adjust(
                &mut p,
                &config,
                |n| Some(vec![0xff; n]),
                |s| reports.push(s)
            ),
            Ok(NvStatus::OK)
        );
        assert_eq!(
            reports,
            if unit == u64::MAX {
                vec![0x3d9]
            } else {
                vec![]
            }
        );
        assert_eq!(&p[72..80], &alignment.to_le_bytes());
        assert_eq!(&work.data()[32..40], &(alignment - 1).to_le_bytes());
        assert_eq!(&p[32..36], &kind.to_le_bytes());
        assert_eq!(&work.sidecar()[12..16], &kind.to_le_bytes());
        assert_eq!(&p[28..32], &9u32.to_le_bytes());
    }
}

#[test]
fn adjustment_preserves_early_geometry_and_temporary_allocation_failures() {
    let (mut p, config) = adjust_input();
    for failed in [192, 20] {
        let mut requests = Vec::new();
        assert!(matches!(
            Adjustment::begin(&p, 1, 1, |n| {
                requests.push(n);
                (n != failed).then(|| vec![0; n])
            }),
            Err(NvStatus(0x51))
        ));
        assert_eq!(
            requests,
            if failed == 192 {
                vec![192]
            } else {
                vec![192, 20]
            }
        );
    }
    for second in [true, false] {
        let mut work = Adjustment::begin(&p, 1, 1, |n| Some(vec![0; n])).unwrap();
        let mut count = 0;
        let mut reports = Vec::new();
        assert_eq!(
            work.adjust(
                &mut p,
                &config,
                |n| {
                    assert_eq!(n, 192);
                    count += 1;
                    (count == 2 && second).then(|| vec![0; n])
                },
                |s| reports.push(s)
            ),
            Ok(NvStatus(0x51))
        );
        assert_eq!(count, 2);
        assert_eq!(
            reports,
            if second {
                vec![0x749]
            } else {
                vec![0x749, 0x780]
            }
        );
        assert_eq!(&p[28..32], &8u32.to_le_bytes());
        assert_eq!(&work.data()[32..40], &4095u64.to_le_bytes());
    }
    for (k, x) in [(8, 0x8108), (24, 0x10000000), (64, 1), (72, 12288)] {
        put(&mut p, k, x);
    }
    let mut work = Adjustment::begin(&p, 1, 1, |n| Some(vec![0; n])).unwrap();
    assert_eq!(
        work.adjust(&mut p, &config, |_| panic!(), |_| panic!()),
        Ok(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(&p[72..80], &12288u64.to_le_bytes());
    assert_eq!(&work.data()[32..40], &[0; 8]);
}

#[test]
fn selector_rejection_keeps_limit_without_publishing_size_or_address() {
    for (flag, secondary, mode, status, site) in [
        (0x400, 0x48, 1, 0x1f, 0x4e9),
        (0, 0x48, 1, 0x1f, 0x4fe),
        (0, 8, 1, 0x1f, 0x505),
        (0, 0x208, 0, 0x56, 0x37f),
    ] {
        let (mut p, config) = adjust_input();
        put(&mut p, 0, 23);
        put(&mut p, 8, 0x1c00c | flag);
        put(&mut p, 28, secondary);
        put(&mut p, 64, 4097);
        put(&mut p, 108, mode);
        let local = Local::new(2);
        local
            .adapter
            .borrow_mut()
            .heap
            .update(0, 0..1, 2, 127)
            .unwrap();
        let r = physical_owner()
            .reserve_local(
                &mut p,
                |n| Some(vec![0; n]),
                &mut *local.adapter.borrow_mut(),
            )
            .unwrap();
        assert_eq!(r.addresses(), &[65536u64.to_le_bytes()]);
        let err = attachment::attach(&local, &config, 5, 11, &mut p, r)
            .err()
            .unwrap();
        assert_eq!(err, physical::Error::Status(NvStatus(status)));
        assert_eq!(&p[28..32], &(secondary | 1).to_le_bytes());
        assert_eq!(&p[64..72], &4097u64.to_le_bytes());
        assert_eq!(&p[80..88], &[0; 8]);
        let late = site == 0x37f;
        assert_eq!(&p[88..96], &(if late { 8191u64 } else { 0 }).to_le_bytes());
        assert_eq!(
            *local.reports.borrow(),
            [(site, if late { Report::Check } else { Report::Log })]
        );
        assert_eq!(local.adapter.borrow().heap.counters()[1], 1);
        assert_eq!(local.unlink_count.get(), 0);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Take(usize),
    Free(usize),
    Diagnostic(u32, Report),
    Unlink,
    Release,
}
struct Faults {
    events: RefCell<Vec<Event>>,
    requests: Cell<u32>,
    fail: u32,
}
struct Record<'a>(Vec<u8>, &'a Faults);
impl AsRef<[u8]> for Record<'_> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
impl AsMut<[u8]> for Record<'_> {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}
impl Drop for Record<'_> {
    fn drop(&mut self) {
        if self.0.len() == 400 {
            assert_eq!(&self.0[140..144], &[0; 4]);
        }
        if self.0.len() == 48 {
            assert_eq!(&self.0[16..20], &[0; 4]);
        }
        self.1.events.borrow_mut().push(Event::Free(self.0.len()));
    }
}
impl<'a> Provider for &'a Faults {
    type Buffer = Record<'a>;
    fn pool(&self, n: usize) -> Option<Self::Buffer> {
        self.events.borrow_mut().push(Event::Take(n));
        let bit = 1 << self.requests.get();
        self.requests.set(self.requests.get() + 1);
        (self.fail & bit == 0).then(|| Record(vec![0xaa; n], self))
    }
    fn diagnostic(&self, site: u32, action: Report) {
        self.events
            .borrow_mut()
            .push(Event::Diagnostic(site, action));
    }
    fn unlink(&self, b: &[u8]) {
        assert_eq!(&b[140..148], &1u64.to_le_bytes());
        self.events.borrow_mut().push(Event::Unlink);
    }
    fn release(&self, a: &[[u8; 8]], n: u64, special: bool) {
        assert_eq!(a, &[[0; 8]]);
        assert_eq!((n, special), (65536, false));
        self.events.borrow_mut().push(Event::Release);
    }
}

#[test]
fn single_reference_faults_preserve_first_error_and_physical_release_order() {
    use Event::*;
    let no_memory = NvStatus(0x51);
    for fail in [0, 1, 2, 12, 24] {
        let hooks = Faults {
            events: RefCell::default(),
            requests: Cell::new(0),
            fail,
        };
        let (mut p, config) = adjust_input();
        put(&mut p, 0, 0xff08_000b);
        put(&mut p, 64, 1);
        let r = physical_owner()
            .reserve(
                &mut p,
                |n| Some(Record(vec![0; n], &hooks)),
                |_, a| {
                    a[0] = 0u64.to_le_bytes();
                    NvStatus::OK
                },
            )
            .unwrap();
        let result = attachment::attach(&hooks, &config, 5, 11, &mut p, r);
        if fail == 0 {
            let item = result.unwrap();
            assert_eq!(item.page_address(0), Some(0));
            assert_eq!(item.page_address(1), None);
            assert_eq!(item.size(), 4096);
            assert_eq!(&p[88..96], &4095u64.to_le_bytes());
            assert_eq!(hooks.events.borrow().last(), Some(&Free(192)));
            drop(item);
        } else {
            assert_eq!(result.err(), Some(physical::Error::Status(no_memory)));
        }
        let mut expected = vec![Take(192)];
        if fail == 1 {
            expected.push(Diagnostic(0x313, Report::Detail(no_memory)));
        } else if fail == 2 {
            expected.extend([
                Take(20),
                Diagnostic(0x316, Report::Detail(no_memory)),
                Free(192),
            ]);
        } else {
            expected.extend([Take(20), Take(192)]);
            if fail == 12 {
                expected.push(Diagnostic(0x749, Report::Check));
            } else {
                expected.extend([Free(192), Take(400)]);
                if fail == 24 {
                    expected.push(Diagnostic(0x56c, Report::Detail(no_memory)));
                }
            }
            if fail != 0 {
                expected.extend([Take(192), Diagnostic(0x780, Report::Check)]);
            }
            expected.extend([Free(20), Free(192)]);
        }
        if fail == 0 {
            expected.push(Unlink);
        }
        expected.extend([Release, Free(48)]);
        if fail == 0 {
            expected.push(Free(400));
        }
        assert_eq!(hooks.events.into_inner(), expected);
    }
}

#[test]
fn constructor_guard_ownership_and_capability_precede_work() {
    for borrowed in [(false, false), (true, false), (false, true)] {
        for (reading, secondary, expected) in [
            (Ok(0xff7f), 8, 0),
            (Err(NvStatus(0x51)), 8, 0),
            (Ok(0x80), 0x208, 0x1a),
            (Ok(0x7f), 0x208, 0x56),
        ] {
            let mut local = Local::new(1);
            local.borrowed = borrowed;
            local.reading = Some(reading);
            let (mut p, _) = adjust_input();
            put(&mut p, 0, 5);
            put(&mut p, 24, 0x800000);
            put(&mut p, 28, secondary);
            let mut caller = Execution {
                level: Some(2),
                ..Default::default()
            };
            let result = ordinary().construct(&local, &mut caller, 11, &mut p);
            let paired = usize::from(borrowed == (false, false));
            assert_eq!((local.locked.get(), local.unlocked.get()), (paired, paired));
            let registry = local.locks.registry.borrow();
            assert_eq!(registry.cursor as usize, paired * 2);
            assert_eq!(registry.held, 0);
            assert_eq!(registry.entries[0].count, 1);
            assert_eq!(local.checks.get(), 1);
            assert_eq!(
                local.reports.borrow().contains(&(0x2ec, Report::Check)),
                paired == 0
            );
            assert_eq!(&p[24..28], &0x10800000u32.to_le_bytes());
            assert_eq!(
                &p[28..32],
                &(if expected == 0x1a {
                    secondary
                } else {
                    secondary | 1
                })
                .to_le_bytes()
            );
            if expected == 0 {
                assert_eq!(local.adapter.borrow().heap.counters()[1], 0);
                drop(result.unwrap());
            } else {
                assert_eq!(
                    result.err(),
                    Some(physical::Error::Status(NvStatus(expected)))
                );
            }
            assert_eq!(local.adapter.borrow().heap.counters()[1], 1);
            assert_eq!(local.unlink_count.get(), usize::from(expected == 0));
        }
    }
}

#[test]
fn constructor_does_not_unlock_a_failed_acquisition() {
    for fail_record in [true, false] {
        let mut local = Local::new(1);
        local.acquire = NvStatus(0x26);
        local.fail_record = fail_record;
        let (mut p, _) = adjust_input();
        put(&mut p, 0, 5);
        put(&mut p, 24, 0x800000);
        let mut caller = Execution {
            level: Some(2),
            ..Default::default()
        };
        let result = ordinary().construct(&local, &mut caller, 11, &mut p);
        let (code, site, locks, primary) = if fail_record {
            (0x51, 0x131, 0, 0x800000u32)
        } else {
            (0x26, 0x2e6, 1, 0x10800000)
        };
        assert_eq!(result.err(), Some(physical::Error::Status(NvStatus(code))));
        assert_eq!(&p[24..28], &primary.to_le_bytes());
        assert_eq!(*local.reports.borrow(), [(site, Report::Check)]);
        assert_eq!(
            (local.locked.get(), local.unlocked.get(), local.checks.get()),
            (locks, 0, 0)
        );
        assert_eq!(local.adapter.borrow().heap.counters()[1], 1);
    }
}

#[test]
fn adapter_guard_rechecks_membership_and_unwinds_the_actual_mask() {
    let mut local = Local::new(1);
    local.injected_mask = Some(3);
    local.drift = Some(2);
    assert_eq!((&local).acquire(0x2000), NvStatus(0x26));
    assert_eq!(local.release_args.get(), Some((3, Some(37))));
    assert_eq!(local.flags.get(), 0x80);
    local.global = true;
    local.injected_mask = Some(8);
    assert_eq!((&local).acquire(0x2000), NvStatus(0x26));
    assert_eq!(local.release_args.get(), Some((8, Some(103))));
    local.injected_mask = Some(10);
    local.registered.set(false);
    assert_eq!((&local).acquire(0x2000), NvStatus(0x26));
    assert_eq!(local.release_args.get(), Some((10, None)));
    assert_eq!(local.unlocked.get(), 3);
    local.registered.set(true);
    assert_eq!((&local).acquire(0x2000), NvStatus::OK);
    assert_eq!(local.flags.get(), 0x84);
    assert_eq!((&local).unlock(), NvStatus(0x40));
    assert_eq!(local.flags.get(), 0x80);
    assert_eq!(local.release_args.get(), Some((10, None)));
}

#[test]
fn partial_ownership_and_missing_groups_cannot_borrow_the_guard() {
    let mut local = Local::new(1);
    local.borrowed = (true, false);
    for (mask, expected) in [(1, true), (0, false), (3, false), (0x80000001, false)] {
        local.group.set(mask);
        assert_eq!((&local).owns_adapter(), expected);
    }
    local.borrowed = (false, false);
    local.acquire = NvStatus(0x10006);
    assert_eq!((&local).acquire(0x2000), NvStatus(0x26));
    assert_eq!(local.unlocked.get(), 0);
    assert_eq!(local.flags.get(), 0x80);
}
