//! Offline stock-derived byte and ownership checks. No live device.
use nv_win_abi::NtStatus;
use nv_win_core::mmu::{root::*, wddm::*};
#[test]
fn query_retains_reserved_bits_and_distinct_segment_lookups() {
    let mut a = [0xff; 32];
    let g = Geometry::new(AddressWidth::Wide, 21, 0x3300, false, true);
    g.write_caps(&mut a).unwrap();
    assert_eq!(u32::from_le_bytes(a[..4].try_into().unwrap()), 0xffff_fedd);
    assert_eq!(
        a[20..],
        [0xfe, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255]
    );
    let mut next = 1;
    g.write_level(2, &mut a, || {
        next += 1;
        next
    })
    .unwrap();
    let out: Vec<_> = a[..20]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    assert_eq!(out, [15, 2, 3, 0x40000, 0x1000]);
    assert_eq!(next, 3);
}
#[test]
fn paging_geometry_is_mode_and_build_dependent() {
    for (width, build, arch, flag) in [
        (AddressWidth::Narrow, 22620, 0x1b0, 0),
        (AddressWidth::Narrow, 22621, 0x19f, 0),
        (AddressWidth::Narrow, 22621, 0x1a0, 128),
        (AddressWidth::Wide, 22621, 0x1a0, 127),
    ] {
        assert_eq!(AddressWidth::select(10, build, arch, flag), width);
    }
    for (build, wddm, flags, rows) in [
        (
            0x3810,
            0x2100,
            0x9d,
            [(13, 0x10000), (4, 0x1000), (11, 0x4000)],
        ),
        (
            0x3811,
            0x20ff,
            0x9d,
            [(9, 0x1000), (8, 0x1000), (11, 0x4000)],
        ),
        (
            0x3811,
            0x2100,
            0xdd,
            [(9, 0x1000), (8, 0x1000), (11, 0x4000)],
        ),
    ] {
        let g = Geometry::defaults(AddressWidth::Narrow, 21, wddm, build);
        let mut out = [0u8; 28];
        g.write_caps(&mut out).unwrap();
        assert_eq!(
            out[..24],
            [flags, 2, 40, 4096, 3, 0u32].map(u32::to_le_bytes).concat()
        );
        for (i, (bits, size)) in rows.into_iter().enumerate() {
            g.write_level(i as u16, &mut out, || 2).unwrap();
            assert_eq!(
                out[..20],
                [bits, 2, 2, size, 4096u32].map(u32::to_le_bytes).concat()
            );
        }
    }
}
#[test]
fn geometry_checks_extent_before_any_mutation() {
    let g = Geometry::defaults(AddressWidth::Wide, 21, 0x3300, 26300);
    let mut out = [0x5a; 32];
    assert!(g.write_level(0, &mut out[..19], || panic!()).is_err());
    assert!(g.write_caps(&mut out[..23]).is_err());
    assert_eq!(out, [0x5a; 32]);
}
#[test]
fn private_span_trigger_and_encoding() {
    for (descriptor, base, size, first, last) in [
        (0, 0, 0x1000000000u64, 0, 127),
        (7, 0, 0x1000000000, 0, 127),
        (8, 0x100000000, 0x40000000, 8, 9),
        (9, 0x20000000, 0x40000000, 1, 2),
    ] {
        let span = PrivateRange::new(descriptor);
        assert_eq!((span.start, span.bytes), (base, size));
        assert_eq!(span.indices().unwrap(), first..=last);
        assert!(span.notify_eviction(2, 4, last, last));
        assert!(span.notify_eviction(2, 7, 0, last + 1));
        assert!(!span.notify_eviction(1, 4, 0, last));
        assert!(!span.notify_eviction(2, 3, 0, last));
        assert!(!span.notify_eviction(2, 4, first, last - 1));
        assert!(!span.notify_eviction(2, 4, last + 1, last + 2));
        assert_eq!(
            span.allocation(),
            [5u64 << 32, size, 0, 0, 0x10000, base, 0]
                .map(u64::to_le_bytes)
                .concat()
                .as_slice()
        );
    }
}

const UPPER: u64 = 0x789000;
const PRIVATE: u64 = 0x12a345000;
const OFFSET: u64 = 0x2300000000;
struct Mapping {
    index: usize,
    local: bool,
    words: Box<[u64; 512]>,
}
impl DirectoryPage for Mapping {
    fn read(&self, index: usize) -> u64 {
        self.words[index]
    }
    fn write(&mut self, index: usize, value: u64) {
        self.words[index] = value;
    }
}

struct Memory {
    pages: [Option<Box<[u64; 512]>>; 3],
    events: Vec<u64>,
    fail: u32,
    policy: RootPolicy,
    locality: u32,
}
impl Memory {
    fn new(policy: RootPolicy, locality: u32, fail: u32) -> Self {
        Self {
            pages: [
                Some(Box::new([0x7171_7171_7171_7171; 512])),
                Some(Box::new(core::array::from_fn(|i| 0x55aa0000 + i as u64))),
                Some(Box::new([0x5252_5252_5252_5252; 512])),
            ],
            events: Vec::new(),
            policy,
            locality,
            fail,
        }
    }
    fn words(&self, index: usize) -> &[u64; 512] {
        self.pages[index].as_deref().unwrap()
    }
}
impl RootIo for Memory {
    type Mapping = Mapping;
    fn segment_base(&mut self, segment: u32) -> u64 {
        self.events.extend([1, segment as u64]);
        OFFSET
    }
    fn local_segment(&mut self, segment: u32) -> bool {
        assert_eq!(segment, 7);
        self.events.push(2);
        self.locality & 4 != 0
    }
    fn map(&mut self, page: Page) -> Option<Mapping> {
        let index = match page.address {
            UPPER => 0,
            PRIVATE => 1,
            _ => 2,
        };
        self.events.extend([3, index as u64, page.local as u64]);
        if self.fail == 2 + index as u32 || (self.fail >= 8 && self.fail & (1 << index) != 0) {
            return None;
        }
        Some(Mapping {
            index,
            local: page.local,
            words: self.pages[index].take().unwrap(),
        })
    }
    fn unmap(&mut self, m: Mapping) {
        self.events.extend([4, m.index as u64, m.local as u64]);
        assert!(self.pages[m.index].replace(m.words).is_none());
    }
    fn control(&mut self, client: u32, object: u32, cmd: u32, buf: &mut [u8]) -> bool {
        self.events.push(cmd as u64);
        if cmd != 0x0080_1816 {
            self.events.extend([client as u64, object as u64]);
        }
        self.events.extend(
            buf.as_chunks::<4>()
                .0
                .iter()
                .map(|q| u32::from_le_bytes(*q) as u64),
        );
        match cmd {
            0x0080_1816 => self.fail != 1,
            0x90f1_0102 => {
                for (i, addr) in [UPPER, PRIVATE].into_iter().enumerate() {
                    let off = 0x78 + 0x70 * (1 + usize::from(self.policy.format_v3) + i);
                    buf[off..off + 8].copy_from_slice(&addr.to_le_bytes());
                    let kind = if self.locality & (1 << i) != 0 {
                        1u32
                    } else {
                        2 + i as u32
                    };
                    buf[off + 8..off + 12].copy_from_slice(&kind.to_le_bytes());
                }
                self.fail != 1
            }
            0x2080_2502 => self.fail != 5,
            0x90f1_0106 => self.fail != 6,
            _ => panic!("unexpected control {cmd:#x}"),
        }
    }
}

fn physical() -> (RootOwner, BindRoot) {
    let policy = RootPolicy {
        width: AddressWidth::Wide,
        virtual_gpu: false,
        capability_67: false,
        format_v3: true,
        second_bank: true,
    };
    (
        RootOwner {
            policy,
            client: 1000,
            device: 2000,
            subdevice: 3000,
            space: 0x9800,
            range: PrivateRange::new(8),
        },
        BindRoot {
            segment: 7,
            offset: 0x1234000,
            channel_handles: Some([900, 910, 920]),
            alternate: None,
        },
    )
}

#[test]
fn retry_after_late_failure_preserves_publication_until_eviction() {
    let (owner, mut request) = physical();
    let mut io = Memory::new(owner.policy, 3, 6);
    let mut bank = RootBank::default();
    let mut scratch = [0xf1; DIRECTORY_QUERY_SIZE];
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::INVALID_PARAMETER
    );
    assert!(bank.active);
    assert_eq!(bank.address, OFFSET + request.offset);
    assert_eq!(bank.original_entry, 0x12a345012);
    assert_eq!(io.events.len(), 258);
    assert_eq!(
        &io.events[193..203],
        &[0x20802502, 1000, 3000, 1000, 2000, 0, 0x9800, 0x90f10106, 1000, 0x9800]
    );
    assert_eq!(
        &io.events[203..219],
        &[0, 0, 4096, 0, 1, 0, 0, 0, 1, 0, 0x1234000, 0x23, 4096, 0, 3, 29]
    );
    assert_eq!(&io.events[249..], &[4, 0, 1, 4, 1, 1, 4, 2, 0]);
    assert_eq!(
        &io.words(2)[7..11],
        &[
            0x5252_5252_5252_5252,
            0x55aa0008,
            0x55aa0009,
            0x5252_5252_5252_5252
        ]
    );
    for i in 0..128 {
        assert_eq!(io.words(0)[i], 0x230123401e + (((i % 64) as u64) << 12));
    }
    let saved = bank;
    request.offset += 4096;
    io.events.clear();
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::SUCCESS
    );
    assert!(io.events.is_empty());
    assert_eq!(bank, saved);
    io.fail = 2;
    assert_eq!(bank.withdraw(&mut io, owner), NtStatus::INVALID_PARAMETER);
    assert_eq!(bank, saved);
    io.fail = 0;
    assert_eq!(bank.withdraw(&mut io, owner), NtStatus::SUCCESS);
    assert!(!bank.active);
    assert_eq!(io.words(0)[0], saved.original_entry);
    assert_eq!(&io.words(0)[1..64], &[0; 63]);
    assert_eq!(io.words(0)[64], 0x230123401e);
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::SUCCESS
    );
    assert_eq!(bank.address, OFFSET + request.offset);
}

#[test]
fn mapping_failures_release_exact_successful_subset_in_acquisition_order() {
    let (owner, request) = physical();
    for (failure, suffix) in [
        (2, &[3, 0, 1][..]),
        (3, &[3, 0, 1, 3, 1, 0, 3, 2, 1, 4, 0, 1, 4, 2, 1]),
        (4, &[3, 0, 1, 3, 1, 0, 3, 2, 1, 4, 0, 1, 4, 1, 0]),
        (14, &[3, 0, 1, 3, 1, 0, 3, 2, 1, 4, 0, 1]),
    ] {
        let mut io = Memory::new(owner.policy, 5, failure);
        let mut bank = RootBank::default();
        assert_eq!(
            bank.bind(&mut io, owner, request, &mut [0; DIRECTORY_QUERY_SIZE]),
            NtStatus::INVALID_PARAMETER
        );
        assert_eq!(&io.events[184..], suffix);
        assert_eq!(bank, RootBank::default());
        assert!(io.pages.iter().all(Option::is_some));
        assert_eq!(io.words(2)[8], 0x5252_5252_5252_5252);
    }
}

#[test]
fn invalidation_failure_does_not_suppress_final_control_or_alternate_mapping() {
    let (mut owner, mut request) = physical();
    owner.policy.virtual_gpu = true;
    owner.policy.capability_67 = true;
    request.alternate = Some(Alternate {
        address: 0x5abcd78000,
        kind: 1,
    });
    let mut io = Memory::new(owner.policy, 4, 5);
    let mut bank = RootBank::default();
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut [0; DIRECTORY_QUERY_SIZE]),
        NtStatus::SUCCESS
    );
    assert!(bank.active);
    assert_eq!(io.words(0)[0], 0x2301234012);
    assert_eq!(io.words(0)[64], 0x5abcd7801a);
    assert_eq!(io.events[200], 0x90f10106);
}

#[test]
fn virtual_control_requires_channel_to_publish_and_success_to_withdraw() {
    let (mut owner, mut request) = physical();
    owner.policy.virtual_gpu = true;
    let mut io = Memory::new(owner.policy, 4, 0);
    let mut bank = RootBank::default();
    let mut scratch = [0xc3; DIRECTORY_QUERY_SIZE];
    let handles = request.channel_handles.take();
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::SUCCESS
    );
    assert_eq!(io.events, [1, 7]);
    assert!(!bank.active);
    request.channel_handles = handles;
    io.events.clear();
    io.fail = 1;
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::INVALID_PARAMETER
    );
    assert_eq!(
        io.events,
        [1, 7, 0x801816, 0x1234000, 0x23, 7, 1, 8, 9, 0x9800, 900, 910, 920]
    );
    assert!(!bank.active);
    io.fail = 0;
    assert_eq!(
        bank.bind(&mut io, owner, request, &mut scratch),
        NtStatus::SUCCESS
    );
    io.events.clear();
    io.fail = 1;
    assert_eq!(bank.withdraw(&mut io, owner), NtStatus::INVALID_PARAMETER);
    assert!(bank.active);
    assert_eq!(io.events, [0x801816, 0, 0, 0, 0, 0, 0, 0x9800, 0, 0, 0]);
    io.fail = 0;
    assert_eq!(bank.withdraw(&mut io, owner), NtStatus::SUCCESS);
    assert!(!bank.active);
}

use nv_win_core::mmu::process::{ProcessRanges, ReservationPolicy};

#[test]
fn private_reservation_reuses_callback_state_after_partial_success() {
    let mut ranges = ProcessRanges::new(0);
    let mut invocations = 0;
    let status = ranges.reserve(0x87654321, false, 1 << 29, |request| {
        invocations += 1;
        assert_eq!(request.alignment, 0x20000000);
        assert_eq!(request.start, 0);
        if invocations == 1 {
            assert_eq!(
                (request.process, request.base, request.size, request.flags),
                (0x87654321, 0x20000000, 0xe0000000, 1)
            );
            request.process = 0x80;
            request.start = 0x40000000;
            request.size = 0x80000000;
            request.flags = 0x77;
            request.padding = 3;
            request.trailing = 4;
            NtStatus(1)
        } else {
            assert_eq!(
                (request.process, request.base, request.size, request.flags),
                (0x80, 0x100000000, 0x120000000, 0x76)
            );
            assert_eq!((request.padding, request.trailing), (3, 4));
            NtStatus::NO_MEMORY
        }
    });
    assert_eq!(invocations, 2);
    assert_eq!(status, NtStatus::NO_MEMORY);
    assert_eq!(
        ranges.user,
        PrivateRange {
            start: 0x40000000,
            bytes: 0x80000000
        }
    );
    assert!(ranges.reserve_space);
    assert_eq!(ranges.private, PrivateRange::new(0));
}

#[test]
fn extra_size_check_is_after_user_reservation_and_before_private_callback() {
    let mut r = ProcessRanges::new(8);
    let mut count = 0;
    let st = r.reserve(1, false, 0x40000001, |p| {
        p.start = p.base;
        count += 1;
        NtStatus::SUCCESS
    });
    assert_eq!(st.0 as u32, 0xc0000099);
    assert_eq!(count, 1);
    assert_eq!(r.user.start, 0x20000000);
    assert_eq!(r.private, PrivateRange::new(8));
    let st = r.reserve(2, true, 0x40000000, |p| {
        count += 1;
        assert_eq!(
            (p.process, p.flags, p.base, p.size),
            (2, 0, 0x20000000, 0x60000000)
        );
        p.start = 0x60000000;
        NtStatus(1)
    });
    assert_eq!(count, 2);
    assert_eq!(st, NtStatus(1));
    assert_eq!(r.private.indices(), Some(3..=5));
}
#[test]
fn space_size_control_preserves_the_input_qword_and_lookup_failures() {
    for i in 0..8 {
        let policy = ReservationPolicy {
            gsp_managed: i & 1 != 0,
            flag_5475: i & 2 != 0,
            flag_547f: i & 4 != 0,
        };
        let mut b = [0xa5; 16];
        assert_eq!(policy.query(false, &mut b).0, 0x22);
        assert_eq!(b, [0xa5; 16]);
        assert_eq!(policy.query(true, &mut b).0, 0);
        assert_eq!(b[..8], [0xa5; 8]);
        let expected = if matches!(i, 0 | 4 | 6) {
            0u64
        } else {
            0x20000000
        };
        assert_eq!(&b[8..], &expected.to_le_bytes());
    }
}
