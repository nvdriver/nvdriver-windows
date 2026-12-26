//! 621.01 firmware staging with synthetic, deliberately fragmented pages.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::gsp_boot::radix::*;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

type Log = Rc<RefCell<Vec<Op>>>;
#[derive(Debug, PartialEq, Eq)]
enum Op {
    Create(Purpose, u64, u64),
    Allocate(u32, Option<u64>),
    Map(u32),
    Clear(u64, u64),
    Copy(u64, usize),
    Unmap(u32),
    Free(u32),
}
use Op::*;

#[derive(Default)]
struct Host {
    events: Log,
    alloc_results: VecDeque<Result<(), NvStatus>>,
    map_results: VecDeque<Result<bool, NvStatus>>,
}
struct Memory {
    purpose: Purpose,
    data: Vec<u8>,
    active: bool,
    events: Log,
    alloc_results: VecDeque<Result<(), NvStatus>>,
    map_result: Result<bool, NvStatus>,
}
impl Allocator for Host {
    type Buffer = Memory;
    fn create(&mut self, purpose: Purpose, bytes: u64, flags: u64) -> Result<Memory, NvStatus> {
        self.events.borrow_mut().push(Create(purpose, bytes, flags));
        let mut results = VecDeque::new();
        if let Some(result) = self.alloc_results.pop_front() {
            results.push_back(result);
            if purpose == Purpose::Radix && result == Err(ALLOCATION_FAILED) {
                if let Some(second) = self.alloc_results.pop_front() {
                    results.push_back(second);
                }
            }
        }
        Ok(Memory {
            purpose,
            data: vec![0xab; bytes as usize],
            active: false,
            events: self.events.clone(),
            alloc_results: results,
            map_result: self.map_results.pop_front().unwrap_or(Ok(true)),
        })
    }
}

impl Backing for Memory {
    fn bytes(&self) -> u64 {
        self.data.len() as u64
    }
    fn allocate(&mut self, preference: Option<u64>) -> Result<(), NvStatus> {
        self.events
            .borrow_mut()
            .push(Allocate(self.purpose.tag(), preference));
        self.alloc_results.pop_front().unwrap_or(Ok(()))
    }
    fn map(&mut self, mode: u32) -> Result<bool, NvStatus> {
        self.events.borrow_mut().push(Map(mode));
        self.active = self.map_result?;
        Ok(self.active)
    }
    fn unmap(&mut self) {
        assert!(self.active);
        self.events.borrow_mut().push(Unmap(self.purpose.tag()));
        self.active = false;
    }
    fn clear(&mut self, offset: u64, len: u64) -> Result<(), NvStatus> {
        assert!(self.active);
        self.events.borrow_mut().push(Clear(offset, len));
        self.data[offset as usize..][..len as usize].fill(0);
        Ok(())
    }
    fn store(&mut self, offset: u64, data: &[u8]) -> Result<(), NvStatus> {
        assert!(self.active);
        if data.len() != 8 {
            self.events.borrow_mut().push(Copy(offset, data.len()));
        }
        self.data[offset as usize..][..data.len()].copy_from_slice(data);
        Ok(())
    }
    fn address(&self, page: u64) -> Option<u64> {
        (page * 4096 < self.bytes()).then_some((u64::from(self.purpose.tag()) << 32) + page * 12288)
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        if self.active {
            self.unmap();
        }
        self.events.borrow_mut().push(Free(self.purpose.tag()));
    }
}
impl Memory {
    fn entry(&self, offset: usize) -> u64 {
        u64::from_le_bytes(self.data[offset..offset + 8].try_into().unwrap())
    }
}

#[test]
fn combined_allocation_walks_the_vector_including_upper_levels_and_pads_only_the_tail() {
    let mut host = Host::default();
    host.alloc_results.push_back(Err(ALLOCATION_FAILED));
    let data = vec![0x67; 0x20_0001];
    let (mem, n) = archive(&mut host, Some(&data), true).unwrap().unwrap();
    assert_eq!(n, 0x20_0001);
    assert!(!mem.active);
    assert_eq!(mem.entry(0), mem.address(1).unwrap());
    assert_eq!(mem.entry(4096), mem.address(2).unwrap());
    assert_eq!(mem.entry(4104), mem.address(3).unwrap());
    assert_eq!(mem.entry(8192), mem.address(4).unwrap());
    assert_eq!(mem.entry(12288), mem.address(516).unwrap());
    assert_eq!(mem.entry(12296), 0);
    assert_eq!(&mem.data[0x4000..][..data.len()], &data);
    assert!(mem.data[0x20_4001..].iter().all(|&b| b == 0));
    assert_eq!(
        *host.events.borrow(),
        [
            Create(Purpose::Radix, 0x20_5000, 0x2000_0000_0200),
            Allocate(0x32, Some(0x20_0000)),
            Allocate(0x32, Some(0x1000)),
            Map(2),
            Clear(0, 0x4000),
            Copy(0x4000, data.len()),
            Clear(0x20_4001, 0xfff),
            Unmap(0x32)
        ]
    );
    drop(mem);
    assert_eq!(host.events.borrow().last(), Some(&Free(0x32)));
}

#[test]
fn invalid_supplied_image_is_not_an_absent_archive() {
    let mut host = Host::default();
    assert!(archive(&mut host, None, false).unwrap().is_none());
    assert_eq!(
        archive(&mut host, Some(&[]), false).err(),
        Some(NvStatus(0x5b))
    );
    let huge = Request {
        existing: None,
        raw: None,
        bytes: (1 << 39) + 1,
        extra_flag: false,
    };
    assert_eq!(huge.build(&mut host).err(), Some(NvStatus(0x5b)));
    assert!(host.events.borrow().is_empty());
    let other = host.create(Purpose::SharedPage, PAGE, 0).unwrap();
    let conflict = Request {
        existing: Some(&other),
        raw: Some(&[1]),
        bytes: 1,
        extra_flag: false,
    };
    assert_eq!(conflict.build(&mut host).err(), Some(NvStatus(0x3b)));
    let inherited = Request {
        existing: Some(&other),
        raw: None,
        bytes: 0,
        extra_flag: false,
    }
    .build(&mut host)
    .unwrap();
    assert_eq!(inherited.bytes(), 0x3000);
    assert_eq!(inherited.entry(0x2000), other.address(0).unwrap());
}

#[test]
fn only_allocation_status_51_retries_once() {
    let mut host = Host::default();
    for (errors, want, calls) in [
        (vec![Err(NvStatus(0x62))], NvStatus(0x62), 1),
        (
            vec![Err(ALLOCATION_FAILED), Err(NvStatus(0x1e))],
            NvStatus(0x1e),
            2,
        ),
        (vec![Err(ALLOCATION_FAILED); 2], ALLOCATION_FAILED, 2),
    ] {
        host.alloc_results = errors.into();
        host.events.borrow_mut().clear();
        assert_eq!(archive(&mut host, Some(&[1]), false).err(), Some(want));
        let events = host.events.borrow();
        assert_eq!(
            events.iter().filter(|e| matches!(e, Allocate(..))).count(),
            calls
        );
        assert_eq!(events.last(), Some(&Free(0x32)));
        assert!(!events.contains(&Map(2)));
    }
    host.events.borrow_mut().clear();
    host.map_results.push_back(Ok(false));
    assert_eq!(
        archive(&mut host, Some(&[1]), false).err(),
        Some(ALLOCATION_FAILED)
    );
    assert_eq!(
        *host.events.borrow(),
        [
            Create(Purpose::Radix, 0x4000, 0x200),
            Allocate(0x32, Some(0x20_0000)),
            Map(2),
            Free(0x32)
        ]
    );
}

#[test]
fn dump_uses_distinct_backing_and_releases_the_root_before_unmapping() {
    let mut host = Host::default();
    assert!(timeout_dump(&mut host, true, || panic!("disabled"), false)
        .unwrap()
        .is_none());
    assert!(timeout_dump(&mut host, false, || Some(0), false)
        .unwrap()
        .is_none());
    assert!(host.events.borrow().is_empty());
    let d = timeout_dump(&mut host, false, || None, false)
        .unwrap()
        .unwrap();
    assert!(d.backing.active);
    assert!(!d.root.active);
    assert_eq!(d.backing.entry(0), 0x4354_5347);
    assert_eq!(d.backing.data[8], 0xab);
    assert_eq!(d.root.entry(0x2000), d.backing.address(0).unwrap());
    assert_eq!(d.root.entry(0x2bf8), d.backing.address(383).unwrap());
    assert_eq!(d.root.entry(0x2c00), 0);
    drop(d);
    assert!(host
        .events
        .borrow()
        .ends_with(&[Free(0x32), Unmap(0xbd), Free(0xbd)]));
}

#[test]
fn failed_radix_mapping_unwinds_data_and_does_not_prevent_a_shared_page() {
    let mut host = Host::default();
    host.map_results.extend([Ok(true), Err(NvStatus(0x65))]);
    assert_eq!(
        timeout_dump(&mut host, false, || Some(2), false).err(),
        Some(NvStatus(0x65))
    );
    assert!(host
        .events
        .borrow()
        .ends_with(&[Free(0x32), Unmap(0xbd), Free(0xbd)]));
    for protected in [false, true] {
        host.events.borrow_mut().clear();
        let page = shared_page(&mut host, protected).unwrap();
        assert!(page.active);
        assert!(page.data.iter().all(|&x| x == 0));
        drop(page);
        let flags = if protected {
            0x1_0000_0000
        } else {
            0x2001_0000_0000
        };
        assert_eq!(
            *host.events.borrow(),
            [
                Create(Purpose::SharedPage, PAGE, flags),
                Allocate(0x2f, None),
                Map(3),
                Clear(0, PAGE),
                Unmap(0x2f),
                Free(0x2f)
            ]
        );
    }
}
