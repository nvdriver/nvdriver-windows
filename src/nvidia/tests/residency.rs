//! Controlled R620 operation 15 service results, no controller or GPU.
use nv_win_abi::NtStatus;
use nv_win_core::paging::residency::*;

const TABLE: Table<'static> = Table {
    descriptors: &[
        Segment {
            base: 0,
            aperture: true,
        },
        Segment {
            base: 0xffff_ffff_ffff_f000,
            aperture: false,
        },
    ],
    excluded: 0,
};
const INPUT: Binding = Binding {
    index: 2,
    segment: 2,
    address: 1234,
    capture: false,
    large: false,
    has_associations: false,
};
const RESIDENT: Request = Request {
    segment: 2,
    offset: 0x1400,
    resident: true,
};
const DATA: Allocation = Allocation {
    size: 0x5000,
    usage: 0,
    secondary: 0,
};
const POLICY: Policy = Policy {
    restricted: false,
    cap25: true,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Lock(u8, u8),
    Unlock([u64; 2]),
    Controller(Mode, u8, u64, u8),
    Associations(bool),
    ReleaseCapture,
    ClearLarge,
    Base(u32),
    Index,
    ReleasePending,
    Engine,
    Follow(Action),
}

struct Fixture {
    state: Resident,
    locked: bool,
    events: Vec<Event>,
    status: NtStatus,
    engine: u32,
}
impl Fixture {
    fn new() -> Self {
        Self {
            state: Resident::default(),
            locked: false,
            events: Vec::new(),
            status: NtStatus::SUCCESS,
            engine: 0,
        }
    }
    fn transition(&mut self, input: Binding) {
        let mut s = self.state;
        s.update(TABLE, input, self);
        self.state = s;
    }
}
use Event::*;

impl Registration for Fixture {
    fn locked(&mut self, s: &mut Resident, update: impl FnOnce(&mut Self, &mut Resident)) {
        assert!(!self.locked);
        self.locked = true;
        self.events.push(Lock(s.segment, s.members));
        update(self, s);
        self.events.push(Unlock(s.address));
        self.locked = false;
    }
    fn notify(&mut self, s: &Resident, index: u32, address: u64, mode: Mode) {
        assert!(!self.locked);
        assert_eq!(index, 2);
        self.events
            .push(Controller(mode, s.segment, address, s.members));
    }
    fn associations(&mut self, _: &Resident, _: u32, evict: bool) {
        assert!(self.locked);
        self.events.push(Associations(evict));
    }
    fn release_capture(&mut self) {
        self.events.push(ReleaseCapture);
    }
    fn clear_large_entries(&mut self, _: u32) {
        self.events.push(ClearLarge);
    }
}
impl Services for Fixture {
    fn segment_base(&mut self, id: u32) -> u64 {
        self.events.push(Base(id));
        TABLE.base(id)
    }
    fn context_index(&mut self) -> u32 {
        self.events.push(Index);
        2
    }
    fn associate(&mut self, index: u32, address: u64, segment: u32) {
        self.transition(Binding {
            index,
            address,
            segment,
            ..INPUT
        });
    }
    fn local(&mut self) -> bool {
        TABLE.local(u32::from(self.state.segment))
    }
    fn release_pending(&mut self) {
        self.events.push(ReleasePending);
    }
    fn engine_flags(&mut self) -> u32 {
        self.events.push(Engine);
        self.engine
    }
    fn perform(&mut self, action: Action) -> NtStatus {
        self.events.push(Follow(action));
        self.status
    }
}

#[test]
fn registration_order_refresh_and_independent_association_lock() {
    let mut svc = Fixture::new();
    assert_eq!(svc.state.segment, 15);
    svc.transition(Binding {
        has_associations: true,
        ..INPUT
    });
    assert_eq!(
        svc.events,
        [
            Lock(2, 0),
            Unlock([1234; 2]),
            Controller(Mode::Register, 2, 1234, 4),
            Lock(2, 4),
            Associations(false),
            Unlock([1234; 2]),
        ]
    );
    svc.events.clear();
    svc.transition(Binding {
        address: 42,
        ..INPUT
    });
    assert_eq!(
        svc.events,
        [
            Lock(2, 4),
            Unlock([42; 2]),
            Controller(Mode::Refresh, 2, 42, 4)
        ]
    );
    assert_eq!(svc.state.cached, 42);
}

#[test]
fn eviction_notifies_before_clearing_active_addresses_and_keeps_cached_value() {
    let mut svc = Fixture::new();
    svc.transition(INPUT);
    svc.state.members |= 1;
    svc.events.clear();
    svc.transition(Binding {
        segment: 1,
        has_associations: true,
        capture: true,
        large: true,
        ..INPUT
    });
    assert_eq!(
        svc.events,
        [
            ReleaseCapture,
            Lock(2, 5),
            Associations(true),
            Unlock([1234; 2]),
            ClearLarge,
            Controller(Mode::Release, 2, 0, 5),
            Lock(15, 1),
            Unlock([0; 2]),
        ]
    );
    assert_eq!(
        svc.state,
        Resident {
            cached: 1234,
            members: 1,
            ..Resident::default()
        }
    );
    svc.events.clear();
    svc.transition(Binding {
        segment: 0,
        ..INPUT
    });
    assert_eq!(svc.events, [Lock(15, 1), Unlock([0; 2])]);
}

#[test]
fn classification_and_segment_assignment_are_distinct() {
    let mut svc = Fixture::new();
    let excluded = Table {
        excluded: 2,
        ..TABLE
    };
    for id in [0, 1, 2, 15] {
        assert!(!excluded.local(id));
    }
    assert!(excluded.local(3));
    svc.transition(Binding {
        segment: 3,
        ..INPUT
    });
    assert_eq!(svc.state.segment, 15);
    assert_eq!(svc.state.address, [1234; 2]);
    assert_eq!(svc.state.members, 4);
    assert!(!svc.local());
}

#[test]
fn second_stage_failure_keeps_first_progress_and_retry_does_not_rebind() {
    let mut svc = Fixture::new();
    let alloc = Allocation {
        usage: 1 << 18,
        secondary: 1 << 8,
        ..DATA
    };
    svc.status = NtStatus(0xc01e_0001u32 as i32);
    let mut n = 1;
    assert_eq!(
        RESIDENT.execute(&mut n, alloc, POLICY, &mut svc),
        svc.status
    );
    assert_eq!(n, 6);
    assert_eq!(
        svc.events,
        [
            Base(2),
            Index,
            Lock(2, 0),
            Unlock([1024; 2]),
            Controller(Mode::Register, 2, 1024, 4),
            Follow(Action::RegisterResource)
        ]
    );
    svc.status = NtStatus(1);
    svc.events.clear();
    assert_eq!(
        RESIDENT.execute(&mut n, alloc, POLICY, &mut svc),
        NtStatus(1)
    );
    assert_eq!(n, 11);
    assert_eq!(svc.events, [Follow(Action::RegisterResource)]);
    svc.events.clear();
    assert_eq!(
        RESIDENT.execute(&mut n, alloc, POLICY, &mut svc),
        NtStatus::SUCCESS
    );
    assert!(svc.events.is_empty());
    assert_eq!(n, 11);
}

#[test]
fn eviction_releases_pending_before_second_phase_even_after_completion() {
    let mut svc = Fixture::new();
    let mut n = 0;
    let eviction = Request {
        resident: false,
        ..RESIDENT
    };
    let data = Allocation {
        usage: 1 << 18,
        secondary: 1 << 8,
        ..DATA
    };
    eviction.execute(&mut n, data, POLICY, &mut svc);
    assert_eq!(n, 10);
    assert_eq!(
        svc.events,
        [
            Index,
            Lock(15, 0),
            Unlock([0; 2]),
            ReleasePending,
            Follow(Action::ReleaseResource)
        ]
    );
    svc.events.clear();
    eviction.execute(&mut n, data, POLICY, &mut svc);
    assert_eq!(svc.events, [ReleasePending]);
    assert_eq!(n, 10);
}

#[test]
fn alternate_allocation_tests_restricted_device_engine_then_capability() {
    for (restricted, engine, cap25, expected) in [
        (true, 0, true, vec![ReleasePending]),
        (false, 1 << 25, true, vec![ReleasePending, Engine]),
        (false, 0, false, vec![ReleasePending, Engine]),
        (
            false,
            0,
            true,
            vec![ReleasePending, Engine, Follow(Action::ReleaseAllocation)],
        ),
    ] {
        let mut svc = Fixture::new();
        svc.engine = engine;
        let mut n = 5;
        let data = Allocation {
            usage: 1 << 21,
            secondary: 1 << 8,
            ..DATA
        };
        let status = RESIDENT.execute(&mut n, data, Policy { restricted, cap25 }, &mut svc);
        assert_eq!(status, NtStatus::SUCCESS);
        assert_eq!(svc.events, expected);
        assert_eq!(n, 10);
    }
}

#[test]
fn low_size_dword_controls_both_thresholds_and_skips_fractional_page() {
    let mut svc = Fixture::new();
    svc.state.segment = 2;
    for (size, initial, expected) in [
        (0x1_0000_0000, 0, 0),
        (0x1_0000_0fff, 1, 1),
        (0x1_0000_1fff, 1, 2),
        (0x1_0000_4000, 6, 10),
        (u64::MAX, u32::MAX, u32::MAX),
    ] {
        svc.events.clear();
        let mut n = initial;
        let data = Allocation {
            size,
            secondary: 1 << 8,
            ..DATA
        };
        RESIDENT.execute(&mut n, data, POLICY, &mut svc);
        assert_eq!(n, expected);
        if expected != initial {
            assert_eq!(svc.events, [Follow(Action::RegisterAllocation)]);
        } else {
            assert!(svc.events.is_empty());
        }
    }
}

#[test]
fn resident_zero_translates_but_sentinel_and_eviction_skip_lookup() {
    for (segment, resident, base) in [
        (0, true, true),
        (1, true, true),
        (15, true, false),
        (2, false, false),
    ] {
        let mut svc = Fixture::new();
        let mut n = 0;
        Request {
            segment,
            resident,
            ..RESIDENT
        }
        .execute(&mut n, DATA, POLICY, &mut svc);
        assert_eq!(svc.events.contains(&Base(segment)), base);
        assert_eq!(n, 10);
        assert_eq!(svc.state, Resident::default());
    }
}

#[test]
fn overlapping_counters_do_not_repeat_for_refresh_and_subtract_with_saturation() {
    let mut counters = Counters::default();
    assert!(counters.account(Mode::Register, true, 0x1_0000_3000, 4, 0x400));
    assert_eq!(counters.current, [12288; 3]);
    assert!(!counters.account(Mode::Refresh, true, 0x3000, 4, 0x400));
    assert!(!counters.account(Mode::Register, false, 0x3000, 4, 0x400));
    assert_eq!(counters.current, [12288; 3]);
    assert!(!counters.account(Mode::Release, true, 0x4000, 0, 0x200));
    assert_eq!(counters.current, [0, 12288, 12288]);
    assert_eq!(counters.peak, [12288; 3]);
    assert!(!counters.account(Mode::Register, true, 0x3000, 0, 0x100));
    assert_eq!(counters.current, [12288; 3]);
}

#[test]
fn current_bytes_wrap_independently_and_snapshot_tests_all_three_peaks() {
    let mut counters = Counters {
        current: [u64::MAX, 20, 5],
        peak: [u64::MAX, 19, 10],
    };
    assert!(counters.account(Mode::Register, true, 3, 0, 0x100));
    assert_eq!(counters.current, [2, 20, 5]);
    assert_eq!(counters.peak, [u64::MAX, 20, 10]);
    assert!(counters.account(Mode::Register, true, 4096, 0, 0x400));
    assert_eq!(counters.peak, [u64::MAX, 20, 4101]);
}

#[test]
fn ordinary_excludes_each_external_dependency_before_writing() {
    for (field, bits) in [
        (0, &[0, 1, 8, 9, 10, 18][..]),
        (1, &[2, 17, 18, 21, 25][..]),
        (2, &[8, 12, 15, 17, 21, 23][..]),
    ] {
        for &bit in bits {
            let mut a = DATA;
            let mut flags = 0;
            match field {
                0 => flags = 1 << bit,
                1 => a.usage = 1 << bit,
                _ => a.secondary = 1 << bit,
            }
            let mut state = Resident::default();
            let mut progress = 1;
            assert_eq!(
                state.ordinary(RESIDENT, &mut progress, a, flags),
                Err(NtStatus::NOT_SUPPORTED)
            );
            assert_eq!((progress, state), (1, Resident::default()));
        }
    }
}

#[test]
fn ordinary_requires_canonical_transitions_and_never_refreshes_implicitly() {
    let mut state = Resident::default();
    let mut progress = 1;
    for segment in [0, 1, 3, 15, u32::MAX] {
        let result = state.ordinary(
            Request {
                segment,
                ..RESIDENT
            },
            &mut progress,
            DATA,
            0,
        );
        assert_eq!(result, Err(NtStatus::NOT_SUPPORTED));
        assert_eq!((progress, state), (1, Resident::default()));
    }
    state.ordinary(RESIDENT, &mut progress, DATA, 0).unwrap();
    assert_eq!(progress, 11);
    let first = state;
    progress = 0;
    let refresh = Request {
        offset: 0x5000,
        ..RESIDENT
    };
    assert_eq!(
        state.ordinary(refresh, &mut progress, DATA, 0),
        Err(NtStatus::NOT_SUPPORTED)
    );
    assert_eq!((progress, state), (0, first));
    let evict = Request {
        resident: false,
        ..refresh
    };
    state.ordinary(evict, &mut progress, DATA, 0).unwrap();
    assert_eq!(progress, 10);
    assert_eq!(
        state,
        Resident {
            cached: RESIDENT.offset,
            ..Resident::default()
        }
    );
}
