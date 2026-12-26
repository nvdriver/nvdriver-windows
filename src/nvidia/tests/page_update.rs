//! Offline traces for the 621.01 CPU update workers. No DMA or hardware.
use nv_win_core::mmu::{pool::PoolPages, update::*};

#[derive(Debug, Eq, PartialEq)]
enum Event {
    Write(usize, u64),
    Track(u64, u64),
}
use Event::*;

#[derive(Default)]
struct Memory {
    primary: Vec<Entry>,
    secondary: Vec<Entry>,
    events: Vec<Event>,
}

impl Tables for Memory {
    fn source(&self, secondary: bool, index: u32) -> Entry {
        (if secondary {
            &self.secondary
        } else {
            &self.primary
        })[index as usize]
    }
    fn segment(&self, id: u32) -> Segment {
        Segment::resolve(
            id,
            2,
            15,
            u32::from(id == 1),
            if id == 2 { 0x10_0000 } else { 0 },
        )
    }
    fn load(&self, word: usize) -> u64 {
        self.events
            .iter()
            .rev()
            .find_map(|op| match *op {
                Write(i, value) if word == i => Some(value),
                _ => None,
            })
            .unwrap()
    }
    fn store(&mut self, word: usize, value: u64) {
        self.events.push(Write(word, value));
    }
    fn track(&mut self, address: u64, bytes: u64) {
        self.events.push(Track(address, bytes));
    }
}
fn p(flags: u64, page_address: u64) -> Entry {
    Entry {
        flags,
        page_address,
    }
}
fn update(level: Level, count: u32) -> Update {
    Update {
        level,
        start: 0,
        count,
        progress: 0,
        flags: 0,
        protection: 0,
        allocation_offset: 0,
        first_va: 0,
    }
}

#[test]
fn system_pages_of_an_allocation_are_coherent_and_cached_on_request_only() {
    for (attribute, expected) in [(0, 0x2260d), (4, 0x22605), (8, 0x2260d), (0xc, 0x2260d)] {
        let mut m = Memory {
            // Valid and CacheCoherent, in the implicit system segment.
            primary: vec![p(5, 0x22)],
            ..Default::default()
        };
        update(Level::Leaf, 1)
            .write(
                &mut m,
                512,
                Policy::default(),
                Some(Placement::of([6; 3], false, 0, attribute)),
            )
            .unwrap();
        assert_eq!(m.events, [Write(0, expected)]);
    }
}

#[test]
fn validity_precedes_zero_and_the_first_pending_leaf_selects_the_run() {
    for (flags, expected) in [
        (2, [0, 0]),
        (3, [8, 8]),
        (5, [0x2260d, 0x4460d]),
        (9, [0x2262f, 0x4462f]),
    ] {
        let mut m = Memory {
            primary: vec![p(1, 7), p(flags, 0x22), p(0, 0x44)],
            ..Memory::default()
        };
        let u = Update {
            progress: 1,
            start: 8,
            ..update(Level::Leaf, 3)
        };
        assert_eq!(
            u.write(&mut m, 11, Policy::default(), None)
                .unwrap()
                .progress,
            3
        );
        assert_eq!(m.events, [Write(9, expected[0]), Write(10, expected[1])]);
    }
}

#[test]
fn repeat_resets_source_only_and_bulk_size_is_one_page() {
    let mut m = Memory {
        primary: vec![p(0x41, 0x123)],
        ..Memory::default()
    };
    let u = Update {
        progress: 2,
        flags: 9,
        ..update(Level::Leaf, 4)
    };
    let a = Placement {
        kind: 6,
        track_run: true,
        ..Placement::default()
    };
    u.write(&mut m, 4, Policy::default(), Some(a)).unwrap();
    assert_eq!(
        m.events,
        [
            Track(0x223000, 0x10000),
            Write(2, 0x223601),
            Write(3, 0x223601)
        ]
    );
    m.events.clear();
    u.write(&mut m, 4, Policy::default(), None).unwrap();
    assert_eq!(
        m.events,
        [
            Write(2, 0x223601),
            Track(0x223000, 0x10000),
            Write(3, 0x223601),
            Track(0x223000, 0x10000)
        ]
    );
}

#[test]
fn independent_directory_banks_and_primary_zero_overwrite() {
    let mut m = Memory {
        primary: vec![p(3, 0), p(1, 5), p(0, 0)],
        secondary: vec![p(0x41, 0x20), p(3, 0), p(1, 4)],
        ..Memory::default()
    };
    update(Level::Middle, 3)
        .write(&mut m, 6, Policy::default(), None)
        .unwrap();
    assert_eq!(
        m.events,
        [
            Track(0x120000, 768),
            Write(0, 0x120012),
            Write(0, 8),
            Write(1, 0),
            Write(2, 8),
            Track(0x5000, 12288),
            Write(3, 0x501e),
            Write(4, 0x401e),
            Write(5, 0x10)
        ]
    );
}

#[test]
fn expanded_memory_uses_different_frame_steps() {
    let mut m = Memory {
        primary: vec![p(0x41, 2)],
        secondary: vec![p(1, 1)],
        ..Memory::default()
    };
    let policy = Policy {
        expanded: true,
        ..Policy::default()
    };
    update(Level::Middle, 1)
        .write(&mut m, 32, policy, None)
        .unwrap();
    assert_eq!(m.events.len(), 34);
    assert_eq!(m.events[0], Track(0x1000, 4096));
    assert_eq!(m.events[17], Track(0x102000, 65536));
    for i in 0..16 {
        assert_eq!(m.load(2 * i), 0x101e + (i as u64) * 256);
        assert_eq!(m.load(2 * i + 1), 0x102012 + (i as u64) * 4096);
    }
}

#[test]
fn large_precedes_zero_and_high_large_replaces_both_words() {
    let e = p(0x44b, 0x100);
    let mut m = Memory {
        primary: vec![e],
        secondary: vec![p(0, 0)],
        ..Memory::default()
    };
    let policy = Policy {
        relax_read_only: true,
        ..Policy::default()
    };
    let a = Placement {
        kind: 6,
        has_records: true,
        ..Placement::default()
    };
    let u = Update {
        first_va: 0x4200000,
        ..update(Level::Middle, 1)
    };
    let res = u.write(&mut m, 2, policy, Some(a)).unwrap();
    assert_eq!(
        res.association,
        Some(Association {
            entry: e,
            address: 0x4200000,
            snapshot: 0x200621
        })
    );
    assert_eq!(m.events, [Write(0, 16), Write(0, 0x200621), Write(1, 16)]);
    m.events.clear();
    core::mem::swap(&mut m.primary, &mut m.secondary);
    u.write(&mut m, 2, policy, Some(a)).unwrap();
    assert_eq!(m.events, [Write(0, 0x200601), Write(1, 16)]);
}

#[test]
fn upper_tracks_first_ordinary_entry_using_full_remaining_count() {
    let mut m = Memory {
        primary: vec![p(1, 2), p(2, 99), p(3, 0), p(0x41, 0x120), p(1, 0x150)],
        ..Memory::default()
    };
    let u = Update {
        start: 16384,
        progress: 1,
        ..update(Level::Upper, 5)
    };
    u.write(&mut m, 32768, Policy::default(), None).unwrap();
    assert_eq!(
        m.events,
        [
            Write(16385, 16),
            Write(16386, 8),
            Track(0x220000, 16384),
            Write(16387, 0x220012),
            Write(16388, 0x15001e)
        ]
    );
}

#[test]
fn finished_progress_and_invalid_bounds_do_not_touch_storage() {
    for l in [Level::Leaf, Level::Middle, Level::Upper] {
        let mut m = Memory::default();
        let u = Update {
            start: u32::MAX,
            progress: 6,
            ..update(l, 4)
        };
        assert_eq!(
            u.write(&mut m, 0, Policy::default(), None)
                .unwrap()
                .progress,
            6
        );
        for start in [u32::MAX, 510] {
            let v = Update {
                start,
                progress: 0,
                ..u
            };
            assert_eq!(
                v.write(&mut m, 512, Policy::default(), None),
                Err(Error::Bounds)
            );
        }
        assert!(m.events.is_empty());
    }
}

#[test]
fn descriptor_aperture_cache_and_qualified_kind_correction() {
    let a = Placement {
        kind: 6,
        alternate: true,
        alternate_kind: 9,
        special: true,
        cache: 4,
        ..Placement::default()
    };
    let policy = Policy {
        special_enabled: true,
        ..Policy::default()
    };
    let mut m = Memory {
        primary: vec![p(5, 1)],
        ..Memory::default()
    };
    let u = Update {
        protection: 0x1003_0005,
        ..update(Level::Leaf, 1)
    };
    u.write(&mut m, 1, policy, Some(a)).unwrap();
    assert_eq!(m.events, [Write(0, 0x1607)]);
    m.events.clear();
    m.primary[0] = p(0x41, 1);
    u.write(&mut m, 1, policy, Some(a)).unwrap();
    assert_eq!(
        m.events,
        [
            Write(0, 0x101801),
            Track(0x101000, 4096),
            Write(0, 0x101301)
        ]
    );
    m.events.clear();
    Update {
        protection: 0x1007_0005,
        ..u
    }
    .write(&mut m, 1, policy, Some(a))
    .unwrap();
    assert_eq!(m.events, [Write(0, 0x101801), Track(0x101000, 4096)]);
}

#[test]
fn segment_resolution_keeps_the_extra_leaf_selector_distinct() {
    let seg = Segment::resolve(2, 2, 2, 0, 0xffff_ffff_fff0_0000);
    assert!(seg.leaf_local && !seg.directory_local);
    assert!(!Segment::resolve(15, 15, 15, 0, 0).leaf_local);
    assert!(Segment::resolve(3, 2, 2, 1, 1).directory_local);
    assert_eq!(Segment::resolve(3, 2, 2, 1, 1).base, 0);
    assert!(!Segment::resolve(1, 2, 15, 1, 0).leaf_local);
}

/// The memory of an image as Vulkan maps it: 10000011h first, then 10000015h for colours and 10000005h for depth.
#[test]
fn images_of_vulkan_are_compressed_on_a_card() {
    let image = |special| Placement {
        kind: 6,
        alternate_kind: 8,
        alternate: true,
        special,
        ..Placement::default()
    };
    for special in [false, true] {
        for (protection, kind) in [
            (0, 8),
            (0x1000_0005, 8),
            (0x1000_0015, 8),
            (0x1000_0001, 9),
            (0x1000_0011, 9),
            (0x1000_0009, 9),
        ] {
            let kind_of = |local| image(special).kind(Policy::CARD, local, 65536, protection);
            assert_eq!(kind_of(true), kind, "{protection:x}");
            assert_eq!(kind_of(false), 6, "{protection:x}");
        }
    }
    let plain = Placement {
        alternate: false,
        ..image(true)
    };
    assert_eq!(plain.kind(Policy::CARD, true, 65536, 0x1000_0015), 6);
}

/// One pool of Vulkan with an image that is only sampled (10000011h) and a compressed one (10000015h), then a second view of both.
#[test]
fn a_pool_of_vulkan_has_plain_and_compressed_pages() {
    let a = Placement {
        kind: 6,
        alternate_kind: 8,
        alternate: true,
        special: true,
        ..Placement::default()
    };
    let (pages, pool) = (PoolPages::default(), Policy::CARD);
    // Segment 2 is video memory.
    let kinds = |u: Update, policy: Policy, pages: Option<&PoolPages>| {
        let mut m = Memory {
            primary: vec![p(0x41, 0x10)],
            secondary: vec![p(0x441, 0x200)],
            ..Memory::default()
        };
        u.write_pages(&mut m, 512, policy, Some(a), pages).unwrap();
        m.events
            .iter()
            .filter_map(|e| match e {
                Write(_, v) if v & 1 != 0 => Some(v >> 8 & 15),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let leaf = |offset: u64, protection: u64| Update {
        flags: 9,
        allocation_offset: offset,
        protection,
        ..update(Level::Leaf, 2)
    };
    let (plain, packed, view) = (0x1000_0011, 0x1000_0015, 0x1000_0009);
    assert_eq!(kinds(leaf(0, plain), pool, Some(&pages)), [6, 6]);
    assert_eq!(kinds(leaf(0x1_0000, packed), pool, Some(&pages)), [8, 8]);
    assert_eq!(kinds(leaf(0, view), pool, Some(&pages)), [6, 6]);
    assert_eq!(kinds(leaf(0x1_0000, view), pool, Some(&pages)), [9, 9]);
    // Where Windows moves memory, all of it is mapped alike, and that decides nothing.
    let windows = Policy {
        system: true,
        ..pool
    };
    assert_eq!(kinds(leaf(0x2_0000, 0), windows, Some(&pages)), [9, 9]);
    assert_eq!(kinds(leaf(0x2_0000, plain), pool, Some(&pages)), [6, 6]);
    // Without page states nothing is compressed.
    assert_eq!(kinds(leaf(0x1_0000, packed), pool, None), [6, 6]);
    // A page of 2 MiB.
    let large = |offset: u64, protection: u64| Update {
        flags: 1,
        allocation_offset: offset,
        protection,
        ..update(Level::Middle, 1)
    };
    assert_eq!(kinds(large(0x20_0000, packed), pool, Some(&pages)), [8]);
    assert_eq!(kinds(leaf(0x3f_0000, view), pool, Some(&pages)), [9, 9]);
    assert_eq!(kinds(large(0x40_0000, plain), pool, Some(&pages)), [6]);
}
