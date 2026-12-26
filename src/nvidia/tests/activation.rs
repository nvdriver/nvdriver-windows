//! Differential contracts at the CPU RM boundary. Synthetic identities,
//! offsets and in/out bytes exercise the 621.01 process protocol.
use nv_win_core::mmu::{
    activation::{Adapter, Failure, Handles, Registration, Request, Resources},
    process::ProcessRanges,
    root::RootPolicy,
    wddm::AddressWidth,
};

const H: u32 = 0xff00_085a;
const AUX: u32 = 0xff00_0010;
const KEY: u64 = 0x1_0000_3000;
const ROOT: u64 = 0x2345_0000;
const POLICY: RootPolicy = RootPolicy {
    width: AddressWidth::Wide,
    virtual_gpu: false,
    capability_67: false,
    format_v3: true,
    second_bank: false,
};
fn row(i: u32) -> Handles {
    Handles {
        client: 51 + i,
        device: 63 + i,
        subdevice: 79 + i,
    }
}
fn adapter() -> Adapter {
    Adapter {
        handle_bias: 10,
        private_shift: 21,
        query_root: true,
        extent: 0x2000,
        alias: 44,
    }
}
fn put(b: &mut [u8], i: usize, x: u32) {
    b[i..i + 4].copy_from_slice(&x.to_le_bytes());
}
fn wide(b: &mut [u8], i: usize, x: u64) {
    b[i..i + 8].copy_from_slice(&x.to_le_bytes());
}

fn range_packet() -> [u8; 32] {
    let mut expected = [0; 32];
    wide(&mut expected, 8, 0x20_0000);
    wide(&mut expected, 16, 1 << 32);
    wide(&mut expected, 24, 0x1_3fff_ffff);
    expected
}
fn memory(packet: &mut [u8; 0xb8]) {
    let mut expected = [0; 0xb8];
    for (i, value) in [
        (8, 14),
        (0x28, 0x4c44_444d),
        (0x34, 0xa0102),
        (0x38, 0x80_0004),
        (0x50, 0x2000),
        (0x58, 0x1000),
        (0x74, 1),
        (0x78, 0x3fff_ffff),
        (0x7c, 1),
        (0x88, 8),
    ] {
        put(&mut expected, i, value);
    }
    assert_eq!(packet, &expected);
    put(packet, 0x2c, 27);
    wide(packet, 0x60, KEY);
}

#[test]
fn per_member_requests_and_outputs() {
    let rows = [row(0), row(1)];
    let mut a = adapter();
    let mut r = Registration::new(&rows, 2, ProcessRanges::new(8), 0x9a).unwrap();
    assert!(r.directory_owner(0, POLICY).is_none());
    let mut calls = 0;
    let mut expected_query = [0u8; 0xd0];
    wide(&mut expected_query, 0, KEY);
    r.activate(&mut a, |req| {
        let i = calls;
        calls += 1;
        match (i, req) {
            (
                0..=1,
                Request::Allocate {
                    owner,
                    handle,
                    class,
                    packet,
                },
            ) => {
                assert_eq!((owner, handle, class), (rows[i], H, 0x90f1));
                let mut b = [0; 56];
                for (idx, x) in [(4, 5), (8, 1 << 30), (0x20, 0x10000), (0x2c, 1)] {
                    put(&mut b, idx, x);
                }
                assert_eq!(packet, &b);
                packet.fill(0xf0);
            }
            (
                2..=3,
                Request::Associate {
                    owner,
                    command,
                    packet,
                },
            ) => {
                assert_eq!(owner, rows[i - 2]);
                let expected = if i == 2 { H.to_le_bytes() } else { [0xff; 4] };
                assert_eq!((command, *packet), (0x0080_1812, expected));
                packet.fill(0xff);
            }
            (
                4..=5,
                Request::Control {
                    client,
                    object,
                    command,
                    packet,
                },
            ) => {
                assert_eq!(
                    (client, object, command),
                    (rows[i - 4].client, H, 0x90f1_0103)
                );
                assert_eq!(packet, range_packet());
            }
            (
                6,
                Request::Auxiliary {
                    owners,
                    handle,
                    class,
                    flags,
                    extent,
                },
            ) => {
                assert_eq!(owners, rows);
                assert_eq!(
                    (handle, class, flags, *extent),
                    (AUX, 0x70, 0x10000, 0x2000)
                );
                *extent = 0x5000;
            }
            (
                7,
                Request::Map {
                    owners,
                    alias,
                    flags,
                    source,
                    extent,
                },
            ) => {
                assert_eq!(owners, rows);
                assert_eq!(
                    (*alias, flags, source, extent),
                    (44, 0x2000_0000, AUX, 0x5000)
                );
                *alias = 45;
            }
            (8, Request::Memory { packet: p, .. }) => memory(p),
            (
                9..=10,
                Request::Control {
                    client,
                    object,
                    command,
                    packet,
                },
            ) => {
                let j = i - 9;
                assert_eq!(
                    (client, object, command),
                    (rows[j].client, rows[j].device, 0x0080_1809)
                );
                assert_eq!(packet, expected_query);
                // The next member receives the mutated buffer, including slack.
                packet[0x25] = 0xa1;
                put(packet, 0x14, 2 + j as u32);
                wide(packet, 0xc0, ROOT + 4096 * j as u64);
                expected_query.copy_from_slice(packet);
            }
            _ => panic!("unexpected step {i}"),
        }
        true
    })
    .unwrap();
    assert_eq!(calls, 11);
    assert_eq!(
        r.resources(),
        Resources {
            space: H,
            memory: 27,
            key: KEY,
            auxiliary: AUX,
            alias: 45
        }
    );
    for (i, h) in rows.iter().enumerate() {
        let owner = r.directory_owner(i, POLICY).unwrap();
        assert_eq!(
            (owner.client, owner.device, owner.subdevice, owner.space),
            (h.client, h.device, h.subdevice, H)
        );
        let root = r.invalidate_root(i).unwrap();
        assert_eq!(
            (root.address, root.aperture),
            (ROOT + 4096 * i as u64, 2 + i as u32)
        );
    }
    assert!(r.invalidate_root(2).is_none());
    assert!(r.directory_owner(2, POLICY).is_none());
    r.withdraw(&a, |_| true);
    assert_eq!(r.flags(), 0x92);
    assert!(!r.active());
    assert_eq!(r.last_query(1).unwrap().address, ROOT + 4096);
    assert!(r.invalidate_root(1).is_none());
    assert!(r.directory_owner(1, POLICY).is_none());
    r.withdraw(&a, |_| panic!("double release"));
}

#[test]
fn publication_and_unwind_at_every_boundary() {
    use Failure::*;
    let expected = [
        Allocate, Allocate, Associate, Reserve, Reserve, Auxiliary, Map, Memory, Query, Query,
    ];
    for stop in 0..=expected.len() {
        let mut a = adapter();
        let mut r = Registration::new(&[row(0)], 2, ProcessRanges::new(8), 0x8f).unwrap();
        let mut at = 0;
        let result = r.activate(&mut a, |req| {
            let phase = match req {
                Request::Allocate { owner, .. } => {
                    assert_eq!(owner, row(0));
                    Allocate
                }
                Request::Associate { .. } => Associate,
                Request::Control {
                    client,
                    object,
                    command,
                    packet,
                } => {
                    assert_eq!(client, row(0).client);
                    if command == 0x90f1_0103 {
                        assert_eq!(object, H);
                        assert_eq!(packet, range_packet());
                        Reserve
                    } else {
                        assert_eq!((object, command), (row(0).device, 0x0080_1809));
                        wide(packet, 0xc0, ROOT);
                        Query
                    }
                }
                Request::Auxiliary { .. } => Auxiliary,
                Request::Map { .. } => Map,
                Request::Memory { packet: p, .. } => {
                    memory(p);
                    Memory
                }
                _ => panic!("premature release"),
            };
            assert_eq!(expected[at], phase);
            at += 1;
            stop >= at
        });
        assert_eq!(at, (stop + 1).min(expected.len()));
        assert_eq!(result, expected.get(stop).copied().map_or(Ok(()), Err));
        assert_eq!(r.active(), stop == 10);
        let resources = r.resources();
        assert_eq!(resources.space != 0, stop >= 2);
        assert_eq!(resources.auxiliary != 0, stop >= 6);
        assert_eq!(resources.alias != 0, stop >= 7);
        assert_eq!(resources.memory != 0, stop >= 8);
        assert_eq!(resources.key != 0, stop >= 8);
        assert_eq!(r.last_query(0).unwrap().address != 0, stop >= 9);
        assert_eq!(r.last_query(1).unwrap().address != 0, stop >= 10);
        assert_eq!(r.invalidate_root(0).is_some(), stop == 10);
        let mut frees = Vec::new();
        r.withdraw(&a, |req| {
            match req {
                Request::ReleaseMemory {
                    owners,
                    owner,
                    handle,
                } => {
                    assert_eq!(owners, &[row(0)]);
                    assert_eq!(owner, 0x4c44_444d);
                    frees.push(handle)
                }
                Request::Unmap { alias, .. } => frees.push(alias),
                Request::Free { handle, .. } => frees.push(handle),
                Request::Control {
                    client,
                    object,
                    command,
                    packet,
                } => {
                    assert_eq!((client, object, command), (row(0).client, H, 0x90f1_0104));
                    assert_eq!(packet, range_packet());
                    frees.push(command)
                }
                _ => panic!("unexpected cleanup"),
            }
            false
        });
        let all = [27, 44, AUX, 0x90f1_0104, 0x90f1_0104, H];
        let skip = match stop {
            0..=1 => 6,
            2..=5 => 3,
            6 => 2,
            7 => 1,
            _ => 0,
        };
        assert_eq!(frees, &all[skip..]);
        assert_eq!(r.resources(), Resources::default());
        assert_eq!(r.flags(), if stop >= 8 { 0x87 } else { 0x8f });
        assert!(r.invalidate_root(0).is_none());
        r.withdraw(&a, |_| panic!("double release"));
    }
}
#[test]
fn no_query_does_not_publish_a_cached_root() {
    let mut a = adapter();
    let owner = [row(0); 8];
    let ranges = ProcessRanges::new(0);
    for (nr, members) in [(0, 0), (1, 0), (0, 1), (1, 9), (2, 8), (8, 1)] {
        assert!(matches!(
            Registration::new(&owner[..nr], members, ranges, 0),
            Err(Failure::Members)
        ));
    }
    let mut r = Registration::new(&owner, 8, ranges, 0).unwrap();
    for query in [true, false] {
        a.query_root = query;
        let mut queries = 0;
        r.activate(&mut a, |req| {
            if let Request::Control {
                command, packet, ..
            } = req
            {
                assert_eq!(command, 0x0080_1809);
                wide(packet, 0xc0, ROOT);
                queries += 1;
            }
            true
        })
        .unwrap();
        assert_eq!(queries, if query { 8 } else { 0 });
        assert!(r.directory_owner(7, POLICY).is_some());
        assert_eq!(r.last_query(7).unwrap().address, ROOT);
        assert_eq!(r.invalidate_root(7).is_some(), query);
        r.withdraw(&a, |req| {
            assert!(!matches!(req, Request::Control { .. }));
            true
        });
    }
}
