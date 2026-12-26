use nv_win_core::scheduler::semaphore::{
    Descriptor, Extension, Layout, LayoutError, Offsets, Topology,
};

const MID: u64 = 1 << 45;
const EXTRA: u64 = 1 << 19;
const PROFILE: Topology = Topology {
    nodes: 17,
    engines: 1,
    members: 1,
};
const EXT: Option<Extension> = Some(Extension {
    rows: 3,
    columns: 4,
});

#[test]
fn preferred_paging_channel_shared_words() {
    // 621.01 stock GB202. Observed +508/+514/+520/+52c addresses use
    // the registered channel VA and an independent CPU mapping.
    let mut table = Layout::default();
    assert!(table.offsets(0, 0, 0, 65536).is_none());
    table.initialize(PROFILE, 16384, MID | EXTRA, EXT).unwrap();
    assert_eq!(table.capacity_bytes(), 65536);
    assert_eq!(table.base_end(), 4);
    let offsets = Offsets {
        completion: 384,
        preemption: 736,
        gate: 1008,
        early: 1280,
    };
    assert_eq!(table.offsets(12, 0, 0, 65536), Some(offsets));
    assert_eq!(table.offsets(12, 0, 0, 1284), Some(offsets));
    for (node, engine, member, len) in [
        (12, 0, 0, 1283),
        (17, 0, 0, 65536),
        (0, 1, 0, 65536),
        (0, 0, 1, 65536),
        (u32::MAX, 1, 1, u64::MAX),
    ] {
        assert_eq!(table.offsets(node, engine, member, len), None);
    }
    let expected = [
        (0, 17, 32),
        (136, 17, 16),
        (204, 17, 16),
        (272, 17, 16),
        (344, 17, 32),
        (480, 4, 32),
        (512, 1, 32),
        (520, 1, 32),
        (528, 1, 32),
        (544, 17, 32),
        (536, 1, 32),
        (680, 12, 4),
        (696, 2, 32),
    ];
    assert_eq!(
        table
            .descriptors()
            .map(|d| (d.base_words, d.count, d.stride_bytes)),
        expected
    );
}

#[test]
fn capacity_errors_preserve_only_executed_writes() {
    let sentinel = Descriptor {
        base_words: 123,
        count: 456,
        stride_bytes: 8,
    };
    let mut table = Layout::from_storage([sentinel; 13]);
    table.initialize(PROFILE, 340, 0, None).unwrap();
    assert_eq!(table.base_end(), 3);
    assert_eq!(table.descriptors()[4..], [sentinel; 9]);
    assert_eq!(
        table.initialize(PROFILE, 479, MID, EXT),
        Err(LayoutError::BaseCapacity)
    );
    assert_eq!(table.base_end(), 4);
    assert_eq!(table.descriptors()[4].base_words, 344);
    assert_eq!(table.descriptors()[5..], [sentinel; 8]);
    assert_eq!(table.offsets(0, 0, 0, 65536), None);
    table.initialize(PROFILE, 480, MID, None).unwrap();
    assert_eq!(
        table.initialize(PROFILE, 480, MID, EXT),
        Err(LayoutError::ExtensionCapacity)
    );
    assert_eq!(table.descriptors()[11].base_words, 680);
    assert_eq!(table.descriptors()[12], sentinel);
    assert_eq!(table.offsets(0, 0, 0, 65536), None);
    table.initialize(PROFILE, 692, MID, EXT).unwrap();
    assert_eq!(
        table.initialize(PROFILE, 711, MID | EXTRA, EXT),
        Err(LayoutError::ExtensionCapacity)
    );
    table.initialize(PROFILE, 712, MID | EXTRA, EXT).unwrap();
}

#[test]
fn ranks_and_expanded_capacity_distinguish_engines_and_members() {
    let mut table = Layout::default();
    let topo = Topology {
        nodes: 3,
        engines: 2,
        members: 4,
    };
    let ext = Some(Extension {
        rows: 10,
        columns: 11,
    });
    table.initialize(topo, 1000, MID | EXTRA, ext).unwrap();
    assert_eq!(table.capacity_bytes(), 8000);
    assert_eq!(
        table.offsets(2, 1, 3, 8000),
        Some(Offsets {
            completion: 160,
            preemption: 368,
            gate: 560,
            early: 752
        })
    );
    table
        .initialize(Topology { members: 5, ..topo }, 1000, MID | EXTRA, ext)
        .unwrap();
    assert_eq!(table.capacity_bytes(), 16000);
    assert_eq!(
        table.initialize(topo, 0x8000_0000, MID | EXTRA, ext),
        Err(LayoutError::ExtensionCapacity)
    );
    assert_eq!(table.capacity_bytes(), 0);
    // Wrapped descriptor arithmetic is observable. Never use it to
    // authorize access to overlapping or out-of-map locations.
    let huge = Topology {
        nodes: 1 << 30,
        engines: 4,
        members: 4,
    };
    table.initialize(huge, 64, 0, None).unwrap();
    assert_eq!(table.offsets(0, 0, 0, 256), None);
}

#[test]
fn cold_gate_pass_precedes_all_cap45_clears() {
    let mut layout = Layout::default();
    let mut writes = Vec::new();
    for caps in [MID, 0] {
        // Keep the old +538 descriptor across the second initialization.
        // Only the current capability controls its use.
        layout
            .initialize(PROFILE, 16384, caps | EXTRA, EXT)
            .unwrap();
        writes.clear();
        layout
            .cold_stores(65536, |word, value| writes.push((word, value)))
            .unwrap();
        let mut expected: Vec<_> = (0..17).map(|i| (204 + 4 * i, 0xfeed)).collect();
        if caps == MID {
            expected.extend((0..17).map(|i| (344 + 8 * i, 0)));
        }
        assert_eq!(writes, expected);
    }
}

#[test]
fn cold_gate_writes_never_start_on_an_invalid_mapping() {
    let mut layout = Layout::default();
    let never = |_, _| panic!("write before admission");
    assert!(layout.cold_stores(65536, never).is_none());
    layout.initialize(PROFILE, 480, MID, None).unwrap();
    assert!(layout.cold_stores(1919, never).is_none());
    assert!(layout.initialize(PROFILE, 479, MID, None).is_err());
    assert!(layout.cold_stores(65536, never).is_none());
    let shape = Topology {
        nodes: 1 << 31,
        engines: 2,
        members: 2,
    };
    layout.initialize(shape, 16384, MID, None).unwrap();
    assert!(layout.cold_stores(65536, never).is_none());
}
