use super::{put, NvStatus};
use nv_win_core::rmapi::memory::system::{self, Request};

#[test]
fn invalid_system_flags_preserve_address_and_limit() {
    for flags in [0x200, 0x10000, 0x6000, 0xffff_ffff] {
        let mut b = [0x5a; 48];
        put(&mut b, 12, 0x3e);
        put(&mut b, 16, flags);
        let mut expected = b;
        put(&mut expected, 40, 0x29);
        assert_eq!(system::dispatch(&mut b, |_| panic!()), NvStatus(0x29));
        assert_eq!(b, expected);
    }
}

#[test]
fn system_map_failure_frees_returned_handle_without_replacing_status() {
    let mut b = [0; 48];
    for (at, v) in [
        (0, 11),
        (4, 21),
        (8, 41),
        (12, 0x3e),
        (16, 0x2010),
        (24, 0xff),
        (32, 0x1fff),
    ] {
        put(&mut b, at, v);
    }
    let mut steps = 0;
    let status = system::dispatch(&mut b, |request| {
        steps += 1;
        match request {
            Request::Allocate(c) => {
                assert_eq!(
                    (steps, c.client, c.device, *c.handle, c.class),
                    (1, 11, 21, 41, 0x3e)
                );
                assert_eq!(c.parameters[24..28], 0x4a00_0000u32.to_le_bytes());
                assert_eq!(c.parameters[64..72], 8192u64.to_le_bytes());
                *c.handle = 42;
                NvStatus::OK
            }
            Request::Map {
                client,
                device,
                handle,
                bytes,
                address,
            } => {
                assert_eq!(
                    (steps, client, device, handle, bytes, *address),
                    (2, 11, 21, 42, 8192, 0)
                );
                *address = 123;
                NvStatus(0x51)
            }
            Request::Free { client, handle } => {
                assert_eq!((steps, client, handle), (3, 11, 42));
                NvStatus(0x56)
            }
        }
    });
    assert_eq!(
        (status, steps, b[8], b[24], b[40]),
        (NvStatus(0x51), 3, 41, 123, 0x51)
    );
}

use super::{
    attachment, mapping::POLICY, ordinary, physical, Boundary, Constructor, Control, Execution,
    Handles, Local, Ordinary, Provider, Report, Resource, OWNER,
};
use nv_win_core::rmapi::{
    memory::{
        local::Placement,
        mapping::Table,
        objects::{Construction, Owner},
        Failure,
    },
    process::{
        heap::{Backend, Mapping},
        transport::Single,
        Namespace,
    },
    RmServer,
};
use std::cell::RefCell;

// The test registration has an owning slot per active allocation. Use
// the same heap, descriptor, guard and unlink paths as the local fixtures.
struct Physical;
thread_local! {
    static LOCAL:Local=Local::new(64);
    static LIVE:RefCell<Vec<Option<attachment::Attached<Physical>>>>=const{RefCell::new(Vec::new())};
}
impl Provider for Physical {
    type Buffer = Vec<u8>;
    fn pool(&self, n: usize) -> Option<Vec<u8>> {
        LOCAL.with(|l| l.pool(n))
    }
    fn release(&self, a: &[[u8; 8]], n: u64, special: bool) {
        LOCAL.with(|l| Provider::release(&l, a, n, special))
    }
    fn unlink(&self, b: &[u8]) {
        LOCAL.with(|l| l.unlink(b))
    }
    fn diagnostic(&self, site: u32, action: Report) {
        LOCAL.with(|l| Provider::diagnostic(&l, site, action))
    }
}
impl Control for Physical {
    fn owns_adapter(&self) -> bool {
        LOCAL.with(|l| l.owns_adapter())
    }
    fn owns_all(&self) -> bool {
        LOCAL.with(|l| l.owns_all())
    }
    fn acquire(&self, option: u32) -> NvStatus {
        LOCAL.with(|l| l.acquire(option))
    }
    fn unlock(&self) -> NvStatus {
        LOCAL.with(|l| l.unlock())
    }
}
impl Constructor for Physical {
    fn place(&self, plan: Placement, a: &mut [[u8; 8]]) -> Result<NvStatus, Boundary> {
        LOCAL.with(|l| l.place(plan, a))
    }
    fn capability(&self) -> Option<u32> {
        LOCAL.with(|l| l.capability())
    }
    fn filter_enabled(&self) -> bool {
        LOCAL.with(|l| l.filter_enabled())
    }
    fn sample(&self) -> Result<u64, NvStatus> {
        LOCAL.with(|l| l.sample())
    }
    fn require_special(&self) -> bool {
        LOCAL.with(|l| l.require_special())
    }
    fn unavailable(&self) -> bool {
        LOCAL.with(|l| l.unavailable())
    }
}
fn construct(c: Construction<'_>) -> Result<Owner, NvStatus> {
    assert_eq!((c.gpu, c.parent, c.class), (0x100, 21, 0x40));
    let mut context = Execution {
        level: Some(2),
        ..Execution::default()
    };
    let record = Ordinary {
        client_value: c.client,
        ..ordinary()
    }
    .construct(Physical, &mut context, c.parent, c.parameters)
    .map_err(|e| match e {
        physical::Error::Status(s) => s,
        other => panic!("{other:?}"),
    })?;
    let token = LIVE.with_borrow_mut(|slots| {
        slots.push(Some(record));
        slots.len() - 1
    });
    Ok(Owner::new(token, 65536, |i| {
        LIVE.with_borrow_mut(|slots| drop(slots[i].take().unwrap()))
    }))
}

fn page(ns: &Namespace, c: u32, h: u32) -> u64 {
    let slot = ns.memory(c, h).unwrap().token();
    LIVE.with_borrow(|slots| slots[slot].as_ref().unwrap().page_address(0).unwrap())
}
fn get(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

#[derive(Default)]
struct Alias {
    mapped: bool,
    bytes: Vec<u8>,
}
impl Backend for Alias {
    fn state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn map(&mut self, ns: &Namespace, m: Mapping<'_>) -> NvStatus {
        let check = |b: &[u8], i| assert_eq!(page(ns, get(b, 0), get(b, i)), 6 << 16);
        match m {
            Mapping::Gpu(b) => {
                check(b, 12);
                put(b, 48, 0xa0000);
            }
            Mapping::Cpu(b) => {
                check(b, 8);
                self.mapped = true;
                self.bytes = vec![0xac; get(b, 24) as usize];
                put(b, 32, 71);
            }
            Mapping::UnmapCpu(b, _) => {
                check(b, 8);
                assert_eq!(get(b, 16), 71);
                assert!(self.mapped);
                self.mapped = false;
            }
            _ => panic!(),
        }
        NvStatus::OK
    }
    fn zero(&mut self, cpu: u64, bytes: u32) {
        assert_eq!((cpu, self.mapped, bytes), (71, true, 65536));
        self.bytes[..bytes as usize].fill(0);
    }
    fn store(&mut self, _: u64, _: usize, _: u32) {
        panic!()
    }
    fn wait(&mut self) -> i32 {
        panic!()
    }
    fn unlock(&mut self) {
        panic!()
    }
}
fn device(ns: &mut Namespace, h: Handles) {
    ns.client(h.client).unwrap();
    ns.device(h, &mut [0; 56]).unwrap();
}

#[test]
fn same_private_handle_keeps_independent_physical_owners() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let mut gpu = RmServer::new();
            let mut ns = Namespace::standalone();
            gpu.set_heap_constructor(Some(construct));
            let mut aliases = Alias::default();
            let res = Resource::Scheduler {
                mode: 1,
                words: 16384,
            };
            let second = Handles {
                client: 12,
                ..OWNER
            };
            let before = LOCAL.with(|l| {
                let mut a = l.adapter.borrow_mut();
                a.heap.update(0, 0..6, 2, 127).unwrap();
                *a.heap.counters()
            });
            let err = res
                .acquire(&mut ns.heap(&gpu, &mut aliases), OWNER, POLICY)
                .unwrap_err();
            assert_eq!(err, Failure::Provider(NvStatus(0x33)));
            device(&mut ns, OWNER);
            device(&mut ns, second);
            let request = Table {
                mode: 1,
                storage_mode: 1,
                words: 16384,
                dma: 41,
                gpu: 0,
            };
            let (mut table, status) =
                request.acquire(&mut ns.heap(&gpu, &mut aliases), OWNER, POLICY);
            assert_eq!(status, Ok(()));
            assert_eq!(
                (table.handle(), table.cpu(), table.gpu()),
                (0xff00_00fa, 71, 0xa0000)
            );
            assert!(aliases.bytes.iter().all(|&b| b == 0));
            let error = res
                .acquire(&mut ns.heap(&gpu, &mut aliases), OWNER, POLICY)
                .unwrap_err();
            assert_eq!(error, Failure::Provider(NvStatus(0x19)));
            let b = res
                .acquire(&mut ns.heap(&gpu, &mut aliases), second, POLICY)
                .unwrap();
            let h = b.handle();
            assert_eq!(h, table.handle());
            assert_eq!((page(&ns, 11, h), page(&ns, 12, h)), (6 << 16, 7 << 16));
            gpu.detach_gpu();
            table.release(&mut ns.heap(&gpu, &mut aliases));
            assert!(!aliases.mapped);
            assert!(ns.memory(11, h).is_none());
            assert_eq!(page(&ns, 12, h), 7 << 16);
            // The release callback uses only client and handle.
            let mut packet = [0; 184];
            for (i, v) in [(0, 12), (4, 0x1234), (8, 3), (44, h), (48, 1)] {
                put(&mut packet, i, v);
            }
            assert_eq!(
                ns.heap(&gpu, &mut aliases).heap_packet(&mut packet),
                NvStatus::OK
            );
            assert!(ns.memory(12, h).is_none());
            let error = res
                .acquire(&mut ns.heap(&gpu, &mut aliases), OWNER, POLICY)
                .unwrap_err();
            assert_eq!(error, Failure::Provider(NvStatus::NOT_SUPPORTED));
            assert_eq!(LOCAL.with(|l| l.unlink_count.get()), 2);
            assert_eq!(LOCAL.with(|l| *l.adapter.borrow().heap.counters()), before);
            assert_eq!(ns.free(11, 11), NvStatus::OK);
            assert_eq!(ns.free(12, 12), NvStatus::OK);
        })
        .unwrap()
        .join()
        .unwrap();
}
