//! 621.01 00801809 differential cases, synthetic retained descriptors.
use nv_win_abi::NvStatus;
use nv_win_core::mmu::directory::{
    Directory, Error, Gpu, Instance, Interval, Level, Memory, Packet,
};

fn memory(kind: u32, attribute: u32, inline: &[u64]) -> Memory<'_> {
    Memory {
        kind,
        attribute,
        flags: 0,
        gpu: Some(Gpu {
            instance: 4,
            alternate: true,
        }),
        alternate_enabled: false,
        count: 1,
        displacement: 0,
        chunk: 4096,
        manager_id: 313,
        terminal_manager: Some(313),
        inline,
        alternate: None,
        managed: None,
        instances: &[],
    }
}
fn interval<'a>(memory: &'a Memory<'a>, low: u64, high: u64) -> Interval<'a> {
    Interval {
        low,
        high,
        less: None,
        greater: None,
        memory: Some(memory),
    }
}
fn level<'a>(
    shift: u8,
    high_bit: u8,
    entry_bytes: u8,
    parent: Option<usize>,
    tree: &'a [Interval<'a>],
) -> Level<'a> {
    Level {
        shift,
        high_bit,
        entry_bytes,
        parent,
        intervals: Some(tree),
    }
}
fn dirty(k: u64) -> Packet {
    let mut packet = [0xa5; 208];
    packet[..8].copy_from_slice(&k.to_le_bytes());
    packet
}

#[test]
fn sparse_lookups_pack_in_candidate_order_and_root_uses_zero() {
    let root = memory(2, 0, &[0x1_0040_0000]);
    let leaf = memory(1, 8, &[0x2_0000_0000]);
    let upper = memory(1, 0, &[0x3_0000_0000]);
    let va = 0x1_00ab_4333;
    let rt = [interval(&root, 0, 0)];
    let leaves = [
        Interval {
            less: Some(1),
            greater: Some(2),
            ..interval(&root, 4, 8)
        },
        interval(&root, 0, 3),
        interval(&leaf, va, va),
    ];
    let mid = [interval(&upper, 0, u64::MAX)];
    let nodes = [
        level(56, 56, 8, None, &rt),
        level(47, 55, 8, Some(0), &[]),
        level(38, 46, 8, Some(1), &mid),
        level(29, 37, 8, Some(2), &[]),
        level(21, 28, 16, Some(3), &[]),
        level(16, 20, 8, Some(4), &[]),
        level(12, 20, 8, Some(4), &leaves),
    ];
    let mut packet = dirty(va);
    Directory {
        levels: &nodes,
        big_mask: 65536,
        selector: 1,
    }
    .query(&mut packet)
    .unwrap();
    let mut expected = dirty(va);
    expected[8..16].copy_from_slice(&0x1_00a0_0000u64.to_le_bytes());
    expected[0xc0..0xc8].copy_from_slice(&0x1_0040_0000u64.to_le_bytes());
    for (pos, value) in [
        (16, 16u32),
        (20, 0),
        (32, 0),
        (36, 2),
        (40, 8),
        (44, 8),
        (48, 4096),
        (52, 2),
        (56, 1 << 21),
        (64, 0),
        (68, 3),
        (72, 0),
        (76, 8),
        (80, 0),
        (84, 1),
        (88, 0),
    ] {
        expected[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
    }
    assert_eq!(packet, expected);
}
#[test]
fn duplicate_masks_and_partial_publication() {
    let root = memory(4, 2, &[0x3000]);
    let leaf = memory(2, 3, &[0x4000]);
    let va = 0x1234;
    let rt = [interval(&root, 0, 0)];
    let lt = [interval(&leaf, va, va)];
    let mut nodes = [level(56, 56, 8, None, &rt), level(12, 20, 8, Some(0), &lt)];
    let mut packet = dirty(va);
    let query = |packet: &mut Packet, nodes: &[Level<'_>], big_mask| {
        Directory {
            levels: nodes,
            big_mask,
            selector: 1,
        }
        .query(packet)
    };
    let invalid = Err(Error::Method(NvStatus(0x40)));
    assert_eq!(query(&mut packet, &nodes, 4096), invalid);
    assert_eq!(&packet[32..64], &packet[64..96]);
    assert_eq!(&packet[32..40], &0x4000u64.to_le_bytes());
    assert_eq!(&packet[0xc0..0xc8], &0x3000u64.to_le_bytes());
    assert_eq!(&packet[20..32], &[0xa5; 12]);
    assert_eq!(&packet[96..192], &[0xa5; 96]);
    packet = dirty(va);
    nodes[0].intervals = Some(&[]);
    assert_eq!(query(&mut packet, &nodes, 0), invalid);
    assert_eq!(&packet[0xc0..], &[0xa5; 16]);
    let bad = [interval(&root, va, va)];
    nodes[1].intervals = Some(&bad);
    packet = dirty(va);
    assert_eq!(query(&mut packet, &nodes, 0), invalid);
    assert_eq!(&packet[32..40], &0x3000u64.to_le_bytes());
    assert_eq!(&packet[40..44], &2u32.to_le_bytes());
    assert_eq!(&packet[52..56], &[0xa5; 4]);
    assert_eq!(&packet[56..60], &(1u32 << 21).to_le_bytes());
    assert_eq!(&packet[60..], &[0xa5; 148]);
}
#[test]
fn vector_priority_and_scatter_arithmetic() {
    let pages = [
        Instance {
            id: 9,
            pages: &[0x20000],
        },
        Instance {
            id: 4,
            pages: &[0x40000, 0x42000],
        },
    ];
    let mut m = memory(1, 0, &[u64::MAX - 2]);
    m.instances = &pages;
    m.managed = Some(&[0x60000]);
    m.alternate = Some(&[0x80000, 0x83000]);
    m.displacement = 4;
    assert_eq!(m.address(0, 0), Ok(1));
    assert_eq!(m.address(0x1_0000_0001, 0), Ok(1));
    assert_eq!(m.address(2, 0), Ok(0x60004));
    m.terminal_manager = Some(312);
    assert_eq!(m.address(2, 0), Ok(0x40004));
    m.kind = 2;
    m.flags = (1 << 25) | (1 << 10) | (1 << 50);
    m.count = 2;
    assert_eq!(m.address(2, 4096), Ok(0x41004));
    m.alternate_enabled = true;
    assert_eq!(m.address(2, 4096), Ok(0x83004));
    assert_eq!(m.address(1, 4096), Ok(0x41004));
    m.flags = 1 << 8;
    assert_eq!(m.address(2, 8192), Err(Error::Unresolved));
    m.alternate = None;
    assert_eq!(m.address(2, 0), Err(Error::Unresolved));
    assert_eq!(m.address(1, 4096), Ok(0x42004));
    m.count = 0x1_0000_0001;
    assert_eq!(m.address(1, 4096), Ok(0x41004));
}
