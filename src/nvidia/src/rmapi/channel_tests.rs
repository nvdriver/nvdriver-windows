//! Local 906F0101. Synthetic RM references, not scheduled hardware.
use super::*;

const QUERY: u32 = 0x906f_0101;
const FIRST: u32 = 0x1010;
const SECOND: u32 = 0x1011;
const CHILD: u32 = 0x2020;

fn channels(rm: &mut RmServer) -> u32 {
    let c = rm.alloc_root(0).unwrap();
    rm.alloc_object(c, c, 0x1001, 0x80).unwrap();
    rm.engines = engines::EngineInventory::from_compact_mask([
        (1 << 1) | (1 << 9) | (1 << 13) | (1 << 14),
        0,
    ])
    .unwrap();
    assert_eq!(
        allocate(rm, c, 0x1001, 0x1002, 0xa06c, 32, 12, 1),
        NvStatus::OK
    );
    for channel in [FIRST, SECOND] {
        assert_eq!(
            allocate(rm, c, 0x1002, channel, 0xca6f, 376, 0x88, 1),
            NvStatus::OK
        );
    }
    c
}

fn check(
    rm: &mut RmServer,
    client: u32,
    channel: u32,
    child: u32,
    expected: Result<[u32; 3], u32>,
) {
    let mut p = [0x5a; 16];
    p[..4].copy_from_slice(&child.to_le_bytes());
    let mut wanted = p;
    let status = match expected {
        Ok(words) => {
            for (dst, value) in wanted[4..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            0
        }
        Err(st) => st,
    };
    let actual = rm.dispatch_control_params(None, client, channel, QUERY, &mut p);
    assert_eq!((actual.0, p), (status, wanted));
}

#[test]
fn software_bindings_follow_the_channel_and_survive_sibling_release() {
    let mut rm = RmServer::new();
    let a = channels(&mut rm);
    let b = channels(&mut rm);
    for (client, channel, child, class, id) in [
        (a, FIRST, CHILD, 0x5080, 1),
        (b, FIRST, CHILD, 0x9074, 1),
        (a, FIRST, CHILD + 1, 0x007d, 2),
        (a, SECOND, CHILD + 2, 0x5080, 1),
        (a, FIRST, CHILD + 3, 0xc076, 3),
        (a, FIRST, CHILD + 4, 0x9072, 4),
    ] {
        rm.alloc_object(client, channel, child, class).unwrap();
        check(&mut rm, client, channel, child, Ok([id, class, 0x22]));
    }
    assert_eq!(rm.free_object(a, CHILD), NvStatus::OK);
    check(&mut rm, a, FIRST, CHILD, Err(0x57));
    check(&mut rm, b, FIRST, CHILD, Ok([1, 0x9074, 0x22]));
    rm.alloc_object(a, FIRST, CHILD, 0x5080).unwrap();
    check(&mut rm, a, FIRST, CHILD, Ok([5, 0x5080, 0x22]));
    assert_eq!(rm.free_object(a, FIRST), NvStatus::OK);
    assert_eq!(
        allocate(&mut rm, a, 0x1002, FIRST, 0xca6f, 376, 0x88, 1),
        NvStatus::OK
    );
    rm.alloc_object(a, FIRST, CHILD, 0x5080).unwrap();
    check(&mut rm, a, FIRST, CHILD, Ok([1, 0x5080, 0x22]));
}

#[test]
fn lookup_validates_client_parent_and_resource_before_any_outputs() {
    let mut rm = RmServer::new();
    let c = channels(&mut rm);
    rm.alloc_object(c, SECOND, CHILD, 0x5080).unwrap();
    for (child, st) in [
        (0, 0x57),
        (c, 0x1f),
        (CHILD, 0x57),
        (CHILD + 1, 0x57),
        (FIRST, 0x57),
    ] {
        check(&mut rm, c, FIRST, child, Err(st));
    }
}

#[test]
fn ordinary_class_and_bind_word_are_distinct_outputs() {
    let mut rm = RmServer::new();
    let c = channels(&mut rm);
    for (i, class) in [0xcd40, 0x902d, 0xce97, 0xcec0].into_iter().enumerate() {
        let h = CHILD + i as u32;
        rm.alloc_object(c, FIRST, h, class).unwrap();
        check(&mut rm, c, FIRST, h, Ok([class, class, 1]));
    }
    rm.alloc_object(c, FIRST, CHILD + 4, 0x5080).unwrap();
    check(&mut rm, c, FIRST, CHILD + 4, Ok([1, 0x5080, 0x22]));
}

#[allow(clippy::too_many_arguments)]
fn allocate(
    rm: &mut RmServer,
    c: u32,
    parent: u32,
    id: u32,
    class: u32,
    n: usize,
    field: usize,
    value: u32,
) -> NvStatus {
    let mut bytes = [0; RmAllocInlineHeader::SIZE + 0x178];
    let packet = &mut bytes[..RmAllocInlineHeader::SIZE + n];
    let (header, data) = packet.split_at_mut(RmAllocInlineHeader::SIZE);
    RmAllocInlineHeader {
        h_root: c,
        h_parent: parent,
        h_new: id,
        class,
        params_size: n as u32,
        status: 0xff,
    }
    .encode(header)
    .unwrap();
    data[field..field + 4].copy_from_slice(&value.to_le_bytes());
    let format = packet::inline(packet).unwrap();
    rm.handle_alloc_inline(None, packet, format).unwrap()
}

#[test]
fn copy_owner_is_inherited_from_the_group_and_channel_aliases_must_agree() {
    let mut rm = RmServer::new();
    let c = rm.alloc_root(0).unwrap();
    let device = rm.alloc_object(c, c, 0x1001, 0x80).unwrap();
    rm.engines = engines::EngineInventory::from_compact_mask([
        (1 << 1) | (1 << 9) | (1 << 13) | (1 << 14),
        0,
    ])
    .unwrap();
    for id in [0, 2, 8, 84, u32::MAX] {
        assert_eq!(
            allocate(&mut rm, c, device, 0x1002, 0xa06c, 32, 12, id),
            NvStatus::INVALID_ARGUMENT
        );
        assert!(!rm.has_object(c, 0x1002));
    }
    assert_eq!(
        allocate(&mut rm, c, device, 0x1002, 0xa06c, 32, 12, 68),
        NvStatus::OK
    );
    assert_eq!(
        allocate(&mut rm, c, 0x1002, FIRST, 0xca6f, 376, 0x88, 9),
        NvStatus::INVALID_ARGUMENT
    );
    for (i, engine) in [0, 13, 68, 84, u32::MAX].into_iter().enumerate() {
        let channel = FIRST + i as u32;
        let child = CHILD + i as u32;
        assert_eq!(
            allocate(&mut rm, c, 0x1002, channel, 0xca6f, 376, 0x88, engine),
            NvStatus::OK
        );
        assert_eq!(
            allocate(&mut rm, c, channel, child, 0xcab5, 8, 4, 9),
            NvStatus::OK
        );
        check(&mut rm, c, channel, child, Ok([0xcab5, 0xcab5, 13]));
    }
    assert_eq!(
        allocate(&mut rm, c, device, FIRST + 5, 0xca6f, 376, 0x88, 0),
        NvStatus::INVALID_ARGUMENT
    );
}

#[test]
fn gr_copy_uses_the_selected_association_and_rejects_ambiguous_or_failed_results() {
    let mut rm = RmServer::new();
    let c = channels(&mut rm);
    let mut step = 0;
    for (status, ids, want) in [
        (0, &[9u32][..], 0),
        (0, &[9, 9][..], 0x40),
        (0, &[9, 13][..], 0x40),
        (0, &[][..], 0x40),
        (0x57, &[9][..], 0x57),
        (0, &[10][..], 0x40),
        (0, &[10, 9][..], 0),
    ] {
        rm.engines.discover_associations(|cmd, p| {
            assert_eq!(cmd, 0x2080_0147);
            assert_eq!(
                (p.len(), p[0], p[4], p[5], p[8]),
                (144, 1, 0x6f, 0xca, step % 2)
            );
            step += 1;
            p[12] = ids.len() as u8;
            for (out, id) in p[16..].as_chunks_mut::<4>().0.iter_mut().zip(ids) {
                out.copy_from_slice(&id.to_le_bytes());
            }
            Ok(NvStatus(status))
        });
        let st = allocate(&mut rm, c, FIRST, CHILD, 0xcab5, 8, 4, 13);
        assert_eq!(st, NvStatus(want));
        if want == 0 {
            check(&mut rm, c, FIRST, CHILD, Ok([0xcab5, 0xcab5, 9]));
            assert_eq!(rm.free_object(c, CHILD), NvStatus::OK);
        } else {
            assert!(!rm.has_object(c, CHILD));
        }
    }
    assert_eq!(step, 14);
}

#[test]
fn public_aliases_and_per_runqueue_status_survive_until_detach() {
    let mut engines = engines::EngineInventory::from_compact_mask([1 << 1, 1 | (1 << 4)]).unwrap();
    let mut calls = 0;
    engines.discover_associations(|cmd, p| {
        assert_eq!((cmd, p[8]), (0x2080_0147, calls));
        calls += 1;
        if p[8] == 1 {
            return Err(NvStatus(0x51));
        }
        p[12] = 1;
        p[16] = 9;
        Ok(NvStatus::OK)
    });
    assert_eq!(calls, 2);
    let a = channel::Route::group(1).unwrap();
    let b = channel::Route::channel(Some(a), 1, 16).unwrap();
    assert_eq!(a.registration(0xcab5, &engines).unwrap().owner, 0x793c_eb00);
    assert_eq!(b.registration(0xcab5, &engines), Err(NvStatus(0x51)));
    assert_eq!(
        channel::Route::group(68)
            .unwrap()
            .registration(0xcab5, &engines)
            .unwrap()
            .owner,
        0x793c_eb04
    );
    assert_eq!(engines.mask(), [2, 17]);
    assert!(engines.associations_queried());
    assert_eq!(
        engines.discover(|_, _| Err(NvStatus::NOT_SUPPORTED)),
        NvStatus::NOT_SUPPORTED
    );
    assert_eq!(engines.gr_partners(), None);
    assert!(!engines.associations_queried());
    assert_eq!(engines.gr_related(0), Err(NvStatus::NOT_SUPPORTED));
}
