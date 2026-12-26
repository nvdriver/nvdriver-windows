//! 621.01 Device and explicit VA behavior. Live inputs are identified below.
//! Invalid arguments and pressure tests use synthetic, isolated RM state.
use super::*;

const DEVID: u32 = 0x1001;
const VAID: u32 = 0x3040;
const VA_QUERY: u32 = 0x0080_1806;
const SPAN: u64 = 1 << 57;

fn inline(
    s: &mut RmServer,
    client: u32,
    parent: u32,
    handle: u32,
    class: u32,
    params: &mut [u8; 56],
) -> NvStatus {
    NvStatus(alloc_reply(s, client, parent, handle, class, params).status)
}

fn alloc_reply(
    s: &mut RmServer,
    client: u32,
    parent: u32,
    handle: u32,
    class: u32,
    params: &mut [u8; 56],
) -> RmAllocInlineHeader {
    let mut bytes = [0; RmAllocInlineHeader::SIZE + 56];
    let (h, p) = bytes.split_at_mut(RmAllocInlineHeader::SIZE);
    RmAllocInlineHeader {
        h_root: client,
        h_parent: parent,
        h_new: handle,
        class,
        params_size: 56,
        status: 0xff,
    }
    .encode(h)
    .unwrap();
    p.copy_from_slice(params);
    let format = packet::inline(&bytes).unwrap();
    s.handle_alloc_inline(None, &mut bytes, format).unwrap();
    params.copy_from_slice(&bytes[RmAllocInlineHeader::SIZE..]);
    RmAllocInlineHeader::decode(&bytes[..RmAllocInlineHeader::SIZE]).unwrap()
}

fn client(s: &mut RmServer, mode: u32) -> u32 {
    let root = s.alloc_root(0).unwrap();
    let mut p = [0; 56];
    p[48..52].copy_from_slice(&mode.to_le_bytes());
    assert_eq!(
        inline(s, root, root, DEVID, rm_class::NV01_DEVICE_0, &mut p),
        NvStatus::OK
    );
    root
}

fn request(index: u32, flags: u32, base: u64, size: u64, page: u32) -> [u8; 56] {
    let mut p = [0; 56];
    p[..4].copy_from_slice(&index.to_le_bytes());
    p[4..8].copy_from_slice(&flags.to_le_bytes());
    p[8..16].copy_from_slice(&size.to_le_bytes());
    p[32..36].copy_from_slice(&page.to_le_bytes());
    p[40..48].copy_from_slice(&base.to_le_bytes());
    p
}

fn query(s: &mut RmServer, client: u32, id: u32, fill: u8) -> (NvStatus, [u8; 192]) {
    let mut p = [fill; 192];
    p[0xa4..0xa8].copy_from_slice(&id.to_le_bytes());
    (
        s.dispatch_control_params(None, client, DEVID, VA_QUERY, &mut p),
        p,
    )
}

#[test]
fn explicit_va_allocation_and_device_alias_match_stock_writeback() {
    // [VM/O] Same 56-byte requests as the paired 621.01 comparison.
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for (i, sel) in [0, 3, 0].into_iter().enumerate() {
        let id = VAID + i as u32;
        let mut p = request(sel, 0, 0, 0, 0);
        assert_eq!(inline(&mut s, c, DEVID, id, 0x90f1, &mut p), NvStatus::OK);
        assert_eq!(p, request(sel, 0, 65536, SPAN - 65536, 0));
        for fill in [0, 0x5a] {
            let (status, mut expected) = query(&mut s, c, 0, fill);
            assert_eq!(status, NvStatus::OK);
            expected[0xa4..0xa8].copy_from_slice(&id.to_le_bytes());
            assert_eq!(query(&mut s, c, id, fill), (NvStatus::OK, expected));
        }
        assert_eq!(s.free_object(c, id), NvStatus::OK);
        assert_eq!(query(&mut s, c, id, 0).0 .0, 0x57);
    }
}

#[test]
fn explicit_va_query_round_trips_a_64_bit_base_and_resets_on_reuse() {
    // [VM/O] Custom range, two different output sentinels.
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for (base, size) in [(1u64 << 32, 1u64 << 32), (65536, SPAN - 65536)] {
        let mut p = request(0, 0, base, size, 65536);
        let expected = p;
        assert_eq!(inline(&mut s, c, DEVID, VAID, 0x90f1, &mut p), NvStatus::OK);
        assert_eq!(p, expected);
        for fill in [0, 0x5a] {
            let (status, mut want) = query(&mut s, c, 0, fill);
            assert_eq!(status, NvStatus::OK);
            want[0xa4..0xa8].copy_from_slice(&VAID.to_le_bytes());
            want[0xa8..0xb0].copy_from_slice(&base.to_le_bytes());
            assert_eq!(query(&mut s, c, VAID, fill), (NvStatus::OK, want));
        }
        assert_eq!(s.free_object(c, VAID), NvStatus::OK);
    }
}

#[test]
fn explicit_va_invalid_creation_never_publishes_a_reference() {
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for (mut p, code) in [
        (request(0, 0, 0, 0, 4096), 0x1f),
        (request(0, 0, u64::MAX, 2, 0), 0x1f),
        (request(0, 0, SPAN, 0, 0), 0x1f),
        (request(0, 0, SPAN - 1, 2, 0), 0x1f),
        (request(0, 0, 0, 65536, 0), 0x1f),
        (request(4, 0, 0, 0, 0), 0x40),
    ] {
        let before = p;
        assert_eq!(inline(&mut s, c, DEVID, VAID, 0x90f1, &mut p).0, code);
        assert_eq!(p, before);
        assert!(!s.has_object(c, VAID));
    }
}

#[test]
fn explicit_va_mode_uses_the_owning_device() {
    let mut s = RmServer::new();
    let single = client(&mut s, 1);
    let multiple = client(&mut s, 2);
    let mut p = request(0, 0, 0, 0, 0);
    assert_eq!(inline(&mut s, single, DEVID, VAID, 0x90f1, &mut p).0, 0x40);
    assert_eq!(
        inline(&mut s, multiple, DEVID, VAID, 0x90f1, &mut p),
        NvStatus::OK
    );
    assert_eq!(query(&mut s, multiple, VAID, 0).0, NvStatus::OK);
    assert_eq!(query(&mut s, multiple, 0, 0).0 .0, 0x40);
    assert_eq!(query(&mut s, single, 0, 0).0, NvStatus::OK);
}

#[test]
fn duplicate_va_survives_original_client_and_handle_reuse() {
    let mut s = RmServer::new();
    let a = client(&mut s, 0);
    let b = client(&mut s, 0);
    let mut p = request(0, 0, 1u64 << 33, 1u64 << 32, 0);
    assert_eq!(inline(&mut s, a, DEVID, VAID, 0x90f1, &mut p), NvStatus::OK);
    let mut dup = RmDupObject {
        h_client: b,
        h_parent: DEVID,
        h_object: VAID,
        h_client_src: a,
        h_object_src: VAID,
        flags: 0,
        status: 0,
    };
    assert_eq!(s.dup_object(&mut dup), NvStatus::OK);
    assert_eq!(s.free_object(a, a), NvStatus::OK);
    let c = client(&mut s, 0);
    let mut next = request(0, 0, 1u64 << 34, 1u64 << 32, 0);
    assert_eq!(
        inline(&mut s, c, DEVID, VAID, 0x90f1, &mut next),
        NvStatus::OK
    );
    for (root, base) in [(b, 1u64 << 33), (c, 1u64 << 34)] {
        let (st, buf) = query(&mut s, root, VAID, 0);
        assert_eq!(st, NvStatus::OK);
        assert_eq!(&buf[0xa8..0xb0], &base.to_le_bytes());
        assert_eq!(s.free_object(root, root), NvStatus::OK);
    }
}

#[test]
fn client_pressure_never_reclaims_live_handles() {
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for _ in 1..MAX_CLIENTS {
        s.alloc_root(0).unwrap();
    }
    let _ = s.alloc_root(0);
    assert!(s.has_client(c));
    assert!(s.has_object(c, DEVID));
}

#[test]
fn exited_processes_do_not_exhaust_the_client_table() {
    let mut s = RmServer::new();
    let kept = s.with_caller(4, |s| client(s, 0));
    // Issue 133: each nvidia-smi run leaves its client behind.
    for pid in 1000..2000 {
        let c = s.with_caller(pid, |s| client(s, 0));
        assert!(s.has_object(c, DEVID));
        assert!(s.release_process_client(pid));
        assert!(!s.release_process_client(pid));
        assert!(!s.has_client(c) && !s.has_object(c, DEVID));
    }
    assert!(s.has_client(kept) && s.has_object(kept, DEVID));
}

#[test]
fn process_exit_releases_every_client_of_that_process_only() {
    let mut s = RmServer::new();
    let (a, b) = s.with_caller(100, |s| (client(s, 0), client(s, 0)));
    let other = s.with_caller(200, |s| client(s, 0));
    // The caller does not outlive its request.
    let internal = client(&mut s, 0);
    // A duplicate in another process keeps the space of the exited one.
    let mut p = request(0, 0, 1u64 << 33, 1u64 << 32, 0);
    assert_eq!(inline(&mut s, a, DEVID, VAID, 0x90f1, &mut p), NvStatus::OK);
    let mut dup = RmDupObject {
        h_client: other,
        h_parent: DEVID,
        h_object: VAID,
        h_client_src: a,
        h_object_src: VAID,
        flags: 0,
        status: 0,
    };
    assert_eq!(s.dup_object(&mut dup), NvStatus::OK);

    // A client the process frees itself is not released again.
    assert_eq!(s.free_object(b, b), NvStatus::OK);
    assert!(s.release_process_client(100));
    assert!(!s.release_process_client(100));
    assert!(!s.has_client(a) && !s.has_client(b));
    assert!(!s.release_process_client(0));
    assert!(s.has_client(internal) && s.has_client(other));
    let (st, buf) = query(&mut s, other, VAID, 0);
    assert_eq!(st, NvStatus::OK);
    assert_eq!(&buf[0xa8..0xb0], &(1u64 << 33).to_le_bytes());
}

#[test]
fn object_pressure_never_evicts_another_client() {
    let mut s = RmServer::new();
    let a = client(&mut s, 0);
    let b = client(&mut s, 0);
    for i in 2..MAX_OBJECTS {
        s.alloc_reference(b, DEVID, 0x8000 + i as u32, 0x2080)
            .unwrap();
    }
    assert_eq!(
        s.alloc_reference(b, DEVID, 0x3000, 0x2080),
        Err(NvStatus::INSUFFICIENT_RESOURCES)
    );
    assert!(s.has_client(a));
    assert!(s.has_object(a, DEVID));
}

#[test]
fn auto_handles_are_per_client_skip_live_candidates_and_restart_on_reuse() {
    // [D] 14027adf0 sets the ordinary client base and count. Explicit
    // requests do not advance the per-client search.
    let mut s = RmServer::new();
    let a = client(&mut s, 0);
    let b = client(&mut s, 0);
    let base = 0xcaf0_0000;
    let mut p = [0; 56];
    assert_eq!(inline(&mut s, a, DEVID, base, 0x90f1, &mut p), NvStatus::OK);
    for (c, id) in [(a, base + 1), (b, base), (a, base + 2)] {
        let reply = alloc_reply(&mut s, c, DEVID, 0, 0x90f1, &mut [0; 56]);
        assert_eq!((reply.status, reply.h_new), (0, id));
        assert!(s.has_object(c, id));
        assert_eq!(s.free_object(c, id), NvStatus::OK);
    }
    assert_eq!(s.free_object(a, a), NvStatus::OK);
    let next = client(&mut s, 0);
    assert_eq!(s.alloc_object(next, DEVID, 0, 0x2080), Ok(base));
}

#[test]
fn object_collision_is_distinct_from_invalid_handle_and_missing_parent() {
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    assert_eq!(s.alloc_object(c, c, DEVID, 0x80), Err(NvStatus(0x19)));
    assert_eq!(s.select_handle(c, c), Err(NvStatus(0x33)));
    assert_eq!(s.alloc_object(c, c, c, 0x80), Err(NvStatus(0x36)));
    assert_eq!(s.alloc_object(c, 0x4321, 0x1234, 0x80), Err(NvStatus(0x57)));
    assert!(!s.has_object(c, 0x1234));
    assert_eq!(s.alloc_object(c, 0, 0x1234, 0x80), Err(NvStatus(0x57)));
    assert_eq!(s.free_object(c, c), NvStatus::OK);
    assert!(!s.has_object(c, 0x1234));
}

#[test]
fn seventh_child_is_rolled_back_and_parent_release_collects_descendants() {
    // Synthetic classes exercise the reference graph independently of
    // class-specific constructors. 140279dec, 140279be1.
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    let mut parent = DEVID;
    for id in 2..=6 {
        assert_eq!(s.alloc_reference(c, parent, id, 0x2080), Ok(id));
        parent = id;
    }
    assert_eq!(s.alloc_reference(c, parent, 7, 0x2080), Err(NvStatus(0x16)));
    assert!(!s.has_object(c, 7));
    assert_eq!(s.free_object(c, 3), NvStatus::OK);
    assert!(s.has_object(c, 2));
    for id in 3..=6 {
        assert!(!s.has_object(c, id));
    }
}

#[test]
fn selected_page_and_limits_are_independent() {
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for (flags, base, size, low, high) in [
        (0, 0, 1, 65536, SPAN),
        (256, 0, 1 << 32, 0, 1 << 32),
        (4, 1 << 32, 1 << 32, 1 << 32, 1 << 56),
        (128, 0, 0x1_2000_0000, 65536, 0x1_2000_0000),
    ] {
        let mut p = request(0, flags, base, size, 131072);
        assert_eq!(inline(&mut s, c, DEVID, VAID, 0x90f1, &mut p), NvStatus::OK);
        assert_eq!(p, request(0, flags, low, high - low, 131072));
        let (st, out) = query(&mut s, c, VAID, 0x5a);
        assert_eq!(st, NvStatus::OK);
        assert_eq!(&out[12..16], &131072u32.to_le_bytes());
        assert_eq!(&out[0x1c..0x20], &128u32.to_le_bytes());
        assert_eq!(&out[0xa8..0xb0], &low.to_le_bytes());
        assert_eq!(&out[0xb8..], &0x20221000u64.to_le_bytes());
        assert_eq!(s.free_object(c, VAID), NvStatus::OK);
    }
}

#[test]
fn device_sharing_retains_the_selected_va_across_peer_teardown() {
    let mut s = RmServer::new();
    let a = s.alloc_root(0).unwrap();
    let b = s.alloc_root(0).unwrap();
    for (owner, flags) in [(a, 0x400u32), (b, 0)] {
        let mut p = [0; 56];
        p[4..8].copy_from_slice(&a.to_le_bytes());
        p[16..20].copy_from_slice(&flags.to_le_bytes());
        assert_eq!(
            inline(&mut s, owner, owner, DEVID, 0x80, &mut p),
            NvStatus::OK
        );
    }
    let (st, bytes) = query(&mut s, b, 0, 0);
    assert_eq!(st, NvStatus::OK);
    assert_eq!(&bytes[0xc..0x10], &131072u32.to_le_bytes());
    assert_eq!(s.free_object(a, a), NvStatus::OK);
    assert_eq!(query(&mut s, b, 0, 0), (st, bytes));
    let mut p = request(3, 0, u64::MAX, u64::MAX, 4096);
    assert_eq!(inline(&mut s, b, DEVID, VAID, 0x90f1, &mut p), NvStatus::OK);
    assert_eq!(p, request(3, 0, 65536, SPAN - 65536, 4096));
    assert_eq!(s.free_object(b, DEVID), NvStatus::OK);
    assert!(!s.has_object(b, VAID));
}

#[test]
fn explicit_reservation_is_inclusive_and_invalid_parent_precedes_search() {
    let mut s = RmServer::new();
    let c = client(&mut s, 0);
    for h in [0xc9f0_0000, 0xc9f1_2345, 0xc9f7_ffff] {
        assert_eq!(s.alloc_object(c, DEVID, h, 0x2080), Err(NvStatus(0x33)));
        assert!(!s.has_object(c, h));
    }
    for h in [0xc9ef_ffff, 0xc9f8_0000] {
        assert_eq!(s.alloc_object(c, DEVID, h, 0x2080), Ok(h));
        assert_eq!(s.free_object(c, h), NvStatus::OK);
    }
    assert_eq!(s.alloc_object(c, 0x404, 0, 0x2080), Err(NvStatus(0x57)));
    assert_eq!(s.alloc_object(c, 0x404, DEVID, 0x2080), Err(NvStatus(0x57)));
    assert_eq!(s.alloc_object(c, DEVID, 0, 0x2080), Ok(0xcaf0_0000));
}
