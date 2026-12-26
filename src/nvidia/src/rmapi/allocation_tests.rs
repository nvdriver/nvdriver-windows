//! [D,V] 621.01 allocation descriptor and packet validation.
//! Synthetic client/reference state. No hardware or firmware.
extern crate std;
use super::*;
use nv_win_abi::wddm::{NVL_ESC_CLIENT_SIGNATURE, NVL_ESC_VERSION_1_2};

fn packet(id: u32, n: usize) -> std::vec::Vec<u8> {
    let mut out = std::vec![0u8;n];
    NvlEscapeHeader {
        signature: NVL_ESC_SIGNATURE,
        version: NVL_ESC_VERSION_1_2,
        size: n as u32,
        client_signature: NVL_ESC_CLIENT_SIGNATURE,
        escape_id: id,
        reserved0: [0; 3],
        context_id: 0,
        reserved1: [0; 3],
    }
    .encode(&mut out[..0x30])
    .unwrap();
    out
}

#[test]
fn class_list_precedes_explicit_handle_validation() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    assert_eq!(s.alloc_object(c, c, 0x1001, 0x80), Ok(0x1001));
    for (parent, object, class, status) in [
        (0x1001, 0x1002, 0x80, 0x36),
        (c, 0x1003, 0x2080, 0x36),
        (c, 0x1004, 0x90f1, 0x36),
        (0x404, c, 0x80, 0x36),
        (0x1001, 0x1001, 0x80, 0x36),
        (c, 0x1001, 0x80, 0x19),
        (0x404, 0x1001, 0x80, 0x57),
        (0x404, 0x1001, 0xffff_ffff, 0x22),
    ] {
        assert_eq!(
            s.alloc_object(c, parent, object, class),
            Err(NvStatus(status))
        );
    }
    assert_eq!(s.alloc_object(c, 0x1001, 0x1010, 0x2080), Ok(0x1010));
    assert_eq!(
        s.allocate_with_input(c, 0x1001, 0x1011, 0x2080, Some(&1u32.to_le_bytes())),
        Ok(0x1011)
    );
    assert_eq!(s.alloc_object(c, 0x1010, 0x1004, 0x90f1), Ok(0x1004));
    assert_eq!(s.alloc_object(c, 0x1011, 0x1005, 0x90f1), Ok(0x1005));
}

#[test]
fn same_internal_class_is_unique_only_for_restricted_children_of_the_same_parent() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    for device in [10, 20] {
        assert_eq!(s.alloc_object(c, c, device, 0x80), Ok(device));
        assert_eq!(
            s.alloc_object(c, device, device + 1, 0xc570),
            Ok(device + 1)
        );
        // The shared parent list includes two external names for the
        // same internal class (36aa0b). A second child must fail.
        assert_eq!(
            s.alloc_object(c, device, device + 2, 0xcc70),
            Err(NvStatus(0x63))
        );
        assert_eq!(
            s.alloc_object(c, device, device + 1, 0xcc70),
            Err(NvStatus(0x63))
        );
        assert!(!s.has_object(c, device + 2));
        assert_eq!(
            s.alloc_object(c, device + 1, device + 2, 0xcc7a),
            Ok(device + 2)
        );
        assert_eq!(s.free_object(c, device + 1), NvStatus::OK);
        assert!(!s.has_object(c, device + 2));
        assert_eq!(
            s.alloc_object(c, device, device + 1, 0xcc70),
            Ok(device + 1)
        );
    }
}

#[test]
fn bad_inline_payloads_never_create_handles_or_enter_a_control() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let dev = s.alloc_object(c, c, 10, 0x80).unwrap();
    for (class, n, extra) in [
        (0x2080, 56, 0),
        (0x90f1, 0, 0),
        (0x90f1, 56, 1),
        (0x90f1, 56, 8),
        (0x80, 1, 0),
        (0x90f1, 48, 0),
        (0xdead, 0, 0),
    ] {
        let mut b = packet(esc_id::RM_ALLOC_INLINE, 0x48 + n + extra);
        RmAllocInlineHeader {
            h_root: c,
            h_parent: dev,
            h_new: 11,
            class,
            params_size: n as u32,
            status: 0,
        }
        .encode(&mut b[48..72])
        .unwrap();
        let before = b[48..].to_vec();
        assert_eq!(
            s.dispatch_nvl_escape(None, &mut b),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(&b[44..48], &(-14i32).to_le_bytes());
        assert_eq!(b[48..], before);
        assert!(!s.has_object(c, 11));
    }
    let mut b = packet(esc_id::RM_CONTROL_INLINE, 0x44 + 13);
    RmControlInlineHeader {
        h_client: c,
        h_object: dev,
        cmd: 0x0080180d,
        params_size: 12,
        status: 0xff,
    }
    .encode(&mut b[48..68])
    .unwrap();
    b[68..72].copy_from_slice(&8u32.to_le_bytes());
    let before = b[48..].to_vec();
    assert_eq!(
        s.dispatch_nvl_escape(None, &mut b),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(&b[44..48], &(-14i32).to_le_bytes());
    assert_eq!(b[48..], before);
}

#[test]
fn escape_size_modes_and_full_width_sizes() {
    for (id, size) in [
        (0x01000163, 0x1004c),
        (0x07000090, 0x35bb8),
        (0x07000208, 0x1adf8),
        (0x07000124, 0x3060b8),
        (0x07000125, 0x3060b8),
        (0x0700019e, 0x40070),
        (0x07000236, 0x75500),
        (0x0700023c, 0x26348),
    ] {
        assert_eq!(
            u64::from(escape_table::lookup_stock_escape(id).unwrap().min_size),
            size
        );
    }
}

#[test]
fn classification_failures_rebuild_only_the_header() {
    let mut s = RmServer::new();
    for (id, n, code, len) in [
        (esc_id::RM_FREE, 65, -12i32, 0xc0u32),
        (esc_id::RM_ALLOC_NVOS21, 81, -14, 0x30),
        (esc_id::RM_ALLOC_INLINE, 70, -12, 0xc0),
        (esc_id::RM_CONTROL_INLINE, 67, -12, 0xc0),
        (0x0500_0000, 48, -8, 0x30),
        (0x0500_1000, 48, -9, 0x30),
        (0x0500_0fff, 48, -10, 0x30),
    ] {
        let mut b = packet(id, n);
        b[20..44].fill(0x55);
        b[48..].fill(0x6c);
        let mut expected = b.clone();
        expected[8..12].copy_from_slice(&len.to_le_bytes());
        if code == -14 {
            expected[20..24].copy_from_slice(&1u32.to_le_bytes());
        }
        expected[24..32].fill(0);
        expected[36..44].fill(0);
        expected[44..48].copy_from_slice(&code.to_le_bytes());
        assert_eq!(
            s.dispatch_nvl_escape(None, &mut b),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(b, expected);
    }
}

#[test]
fn extended_marker_is_preserved_and_status_and_parameters_are_disjoint() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let dev = s.alloc_object(c, c, 8, 0x80).unwrap();
    for extra in [0, 4] {
        let mut b = packet(esc_id::RM_ALLOC_INLINE, 0x50 + extra + 56);
        RmAllocInlineHeader {
            h_root: c,
            h_parent: dev,
            h_new: 0,
            class: 0x90f1,
            params_size: 56,
            status: 0x77fe_f81e,
        }
        .encode(&mut b[48..72])
        .unwrap();
        b[72..76].copy_from_slice(&(extra as u32).to_le_bytes());
        b[76..80].fill(0x5a);
        let n = b.len();
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(n));
        assert_eq!(&b[68..72], &0x77fe_f81eu32.to_le_bytes());
        assert_eq!(&b[76..80], &0u32.to_le_bytes());
        assert_eq!(
            &b[80 + extra + 40..80 + extra + 48],
            &65536u64.to_le_bytes()
        );
        assert_eq!(
            &b[80 + extra + 8..80 + extra + 16],
            &((1u64 << 57) - 65536).to_le_bytes()
        );
    }
}

#[test]
fn class_41_returns_client_without_replacing_input_root() {
    let mut s = RmServer::new();
    let mut b = packet(esc_id::RM_ALLOC_INLINE, 0x4c);
    RmAllocInlineHeader {
        h_root: 0,
        h_parent: 0,
        h_new: 0,
        class: 0x41,
        params_size: 4,
        status: u32::MAX,
    }
    .encode(&mut b[48..72])
    .unwrap();
    assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(b.len()));
    let h = RmAllocInlineHeader::decode(&b[48..72]).unwrap();
    assert_eq!((h.h_root, h.h_parent, h.status), (0, 0, 0));
    assert_ne!(h.h_new, 0);
    assert_eq!(&b[72..], &h.h_new.to_le_bytes());
    assert!(s.has_client(h.h_new));
}

fn admin(id: u32, bytes: usize, flags: u32, tail: usize) -> std::vec::Vec<u8> {
    let mut b = std::vec![0u8;12+bytes+tail];
    NvAdminIoctlHeader {
        adapter_id: 0x100,
        flags,
        escape_size: bytes as u32,
    }
    .encode(&mut b[..12])
    .unwrap();
    b[12..12 + bytes].copy_from_slice(&packet(id, bytes));
    b[12 + bytes..].fill(0xc6);
    b
}

#[test]
fn admin_success_reports_output_and_preserves_the_extra_input() {
    let mut s = RmServer::new();
    let mut b = admin(esc_id::KMD_ADAPTER_INFO, 0xc0, 0, 9);
    b[32..44].fill(0x5a);
    b[48..56].fill(0xa5);
    assert_eq!(s.dispatch_admin_ioctl(None, &mut b), Ok(b.len()));
    assert_eq!(&b[32..36], &1u32.to_le_bytes());
    assert_eq!(&b[36..44], &[0; 8]);
    assert_eq!(&b[48..56], &[0; 8]);
    assert_eq!(&b[56..60], &1u32.to_le_bytes());
    assert_eq!(&b[12 + 0xc0..], &[0xc6; 9]);
}

#[test]
fn admin_rejects_bit_seven_before_classification_and_preserves_input() {
    let mut s = RmServer::new();
    let mut b = admin(esc_id::KMD_ADAPTER_INFO, 0xc0, 0x80, 0);
    let before = b.clone();
    assert_eq!(
        s.dispatch_admin_ioctl(None, &mut b),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(b, before);
}

#[test]
fn admin_metadata_requires_real_handles_before_writing_caller_mode() {
    let mut s = RmServer::new();
    for (id, n, code) in [
        (0x0100_000b, 0x30, -13i32),
        (0x0100_0021, 0x38, -14),
        (0x0100_00f0, 0x48, -13),
        (0x0700_0208, 0x1adf8, -13),
    ] {
        let mut b = admin(id, n, 0, 0);
        b[32..36].fill(0x74);
        assert_eq!(
            s.dispatch_admin_ioctl(None, &mut b),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(&b[32..36], &[0x74; 4]);
        assert_eq!(&b[56..60], &code.to_le_bytes());
    }
}

#[test]
fn client_signature_is_a_list_not_a_prefix() {
    for (sig, accepted) in [
        (0x4e56_2a2au32, true),
        (0x4e56_4458, true),
        (0x4e56_474c, true),
        (0x4e56_4350, true),
        (0x4e56_4b4d, false),
        (0x4e56_0000, false),
    ] {
        let mut b = packet(esc_id::RM_FREE, 0x40);
        b[12..16].copy_from_slice(&sig.to_le_bytes());
        assert_eq!(
            NvlEscapeHeader::decode(&b[..0x30])
                .unwrap()
                .is_valid_signature(),
            accepted
        );
    }
}

#[test]
fn admin_prefix_checks_precede_metadata_and_mode() {
    for (n, o, flags, private, status) in [
        (
            0x3b,
            0x3c,
            0,
            0x2f,
            Err(nv_win_abi::NtStatus::BUFFER_TOO_SMALL),
        ),
        (
            0x3c,
            0x3b,
            0x80,
            0x30,
            Err(nv_win_abi::NtStatus::BUFFER_TOO_SMALL),
        ),
        (
            0x3c,
            0x3d,
            0x80,
            0x31,
            Err(nv_win_abi::NtStatus::BUFFER_TOO_SMALL),
        ),
        (
            0x3c,
            0x3c,
            0x80,
            0x30,
            Err(nv_win_abi::NtStatus::INVALID_PARAMETER),
        ),
        (
            0x3c,
            0x3d,
            0,
            0x2f,
            Err(nv_win_abi::NtStatus::INVALID_PARAMETER),
        ),
        (0x3c, 0x3d, 2, 0x2f, Ok(false)),
    ] {
        let mut b = admin(esc_id::RM_ALLOC_NVOS21, 0x30, flags, 0);
        b[8..12].copy_from_slice(&(private as u32).to_le_bytes());
        let before = b.clone();
        assert_eq!(check_admin_escape(&mut b[..n], o, 1), status);
        assert_eq!(b, before);
    }
    for mode in [0i8, 1, -1] {
        let mut b = admin(esc_id::KMD_ADAPTER_INFO, 0xc0, 0, 0);
        let n = b.len();
        b[32..36].fill(0x55);
        assert_eq!(check_admin_escape(&mut b, n + 16, mode), Ok(true));
        assert_eq!(&b[32..36], &i32::from(mode).to_le_bytes());
    }
}

#[test]
fn kmt_handles_check_precedence_and_late_validation() {
    let mut short = [0x41; 0x2f];
    assert_eq!(
        check_kmt_escape(&mut short, 2, EscapeHandles::default()),
        Ok(false)
    );
    assert_eq!(short, [0x41; 0x2f]);
    for (id, n, device, context, process, rejection) in [
        (0x0100_00f0, 0x48, false, false, false, -13i32),
        (0x0100_00f0, 0x48, true, false, true, -14),
        (0x0100_00f0, 0x48, true, true, false, 0),
        (0x0100_0021, 0x38, false, true, true, -14),
        (0x0700_0208, 0x1adf8, true, true, false, -13),
        (0x0700_0208, 0x1adf8, false, false, true, 0),
    ] {
        let mut b = packet(id, n);
        b[20..24].fill(0x7b);
        let r = check_kmt_escape(
            &mut b,
            0,
            EscapeHandles {
                device,
                context,
                process,
            },
        );
        if rejection == 0 {
            assert_eq!(r, Ok(true));
            assert_eq!(&b[20..24], &1u32.to_le_bytes());
        } else {
            assert_eq!(r, Err(nv_win_abi::NtStatus::INVALID_PARAMETER));
            assert_eq!(&b[20..24], &[0x7b; 4]);
            assert_eq!(&b[44..48], &rejection.to_le_bytes());
        }
    }
}

fn stats(selector: u32, node: u32, physical: u32, fill: u8) -> std::vec::Vec<u8> {
    let mut b = packet(0x0100_002b, 0x54);
    b[48..52].copy_from_slice(&selector.to_le_bytes());
    b[52..56].copy_from_slice(&node.to_le_bytes());
    b[56..60].copy_from_slice(&physical.to_le_bytes());
    b[60..].fill(fill);
    b
}

#[test]
fn stock_recovery_query_uses_a_short_reply_header_and_preserves_its_selector() {
    let mut s = RmServer::new();
    s.set_gpu_id(0x600);
    let nodes = crate::wddm_state::SCHEDULER_NODES;
    for (node, phys, fill, out) in [
        (0, 0, 0, 0u32),
        (0, 0, 0x57, 0),
        (0, 1, 0, 0),
        (1, 0, 0, 1),
        (1, 1, 0x80, 0),
        (nodes, 0, 0, 0),
    ] {
        let mut b = stats(u32::MAX, node, phys, fill);
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(84));
        let mut expected = stats(u32::MAX, out, 0, 0);
        expected[8..12].copy_from_slice(&48u32.to_le_bytes());
        expected[20..24].copy_from_slice(&1u32.to_le_bytes());
        expected[44..48].copy_from_slice(&1u32.to_le_bytes());
        expected[68..72].copy_from_slice(&10u32.to_le_bytes());
        assert_eq!(b, expected);
    }
}

#[test]
fn recovery_query_distinguishes_validator_and_lookup_failures() {
    let mut s = RmServer::new();
    let nodes = crate::wddm_state::SCHEDULER_NODES;
    for (selector, node, phys, rejection) in [
        (0u32, 0, 0, -14i32),
        (1, nodes + 1, 0, -14),
        (1, 0, 2, -14),
        (0x700, 0, 0, -18),
    ] {
        let mut b = stats(selector, node, phys, 0x57);
        let payload = b[48..].to_vec();
        let r = s.dispatch_nvl_escape(None, &mut b);
        assert_eq!(
            r,
            if rejection == -18 {
                Ok(84)
            } else {
                Err(NvStatus::INVALID_ARGUMENT)
            }
        );
        assert_eq!(&b[44..48], &rejection.to_le_bytes());
        assert_eq!(b[48..], payload);
    }
}

#[test]
fn heap_dispatch_rejection_changes_only_status() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    for client in [c, 0] {
        for (opcode, guard, status) in [
            (4u32, 0u32, 0x1fu32),
            (0x1_0002, 0xffff, 0x1f),
            (0xff, 0x8000, 0x1f),
            (0x100, 0x1_0000, 0x1f),
            (5, 0x7fff, 0x56),
            (2, 0xffff_0001, 0x56),
            (0x1234, 1, 0x56),
            (3, 0, 0x1f),
        ] {
            let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
            let p = &mut b[48..];
            p.fill(0xac);
            p[..4].copy_from_slice(&client.to_le_bytes());
            p[8..12].copy_from_slice(&opcode.to_le_bytes());
            p[16..20].copy_from_slice(&guard.to_le_bytes());
            let mut expected = b.clone();
            expected[20..24].copy_from_slice(&1u32.to_le_bytes());
            expected[44..48].copy_from_slice(&1u32.to_le_bytes());
            expected[68..72].copy_from_slice(&status.to_le_bytes());
            let usage = s.vram_used;
            assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(0xe8));
            assert_eq!(s.vram_used, usage);
            assert_eq!(b, expected, "op={opcode} guard={guard}");
        }
    }
}

#[test]
fn heap_free_uses_the_supplied_reference_and_restores_the_carrier() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let child = s.alloc_object(c, d, 0x1002, 0x2080).unwrap();
    let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
    b[48..52].copy_from_slice(&c.to_le_bytes());
    b[52..56].copy_from_slice(&d.to_le_bytes());
    b[56..60].copy_from_slice(&3u32.to_le_bytes());
    b[72..88].fill(0xac);
    b[92..96].copy_from_slice(&child.to_le_bytes());
    b[96..100].copy_from_slice(&3u32.to_le_bytes());
    let mut gl = b.clone();
    gl[12..16].copy_from_slice(&0x4e56_474cu32.to_le_bytes());
    assert!(s.dispatch_nvl_escape(None, &mut gl).is_err());
    assert_eq!(&gl[44..48], &(-10i32).to_le_bytes());
    assert_eq!(&gl[8..12], &48u32.to_le_bytes());
    assert_eq!(gl[48..], b[48..]);
    assert!(s.has_object(c, child));
    for status in [NvStatus::OK, NvStatus::OBJECT_NOT_FOUND] {
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(0xe8));
        assert_eq!(&b[8..12], &232u32.to_le_bytes());
        assert_eq!(&b[44..48], &1u32.to_le_bytes());
        assert_eq!(&b[68..72], &status.0.to_le_bytes());
        assert_eq!(&b[72..88], &[0xac; 16]);
        assert!(!s.has_object(c, child));
        assert!(s.has_object(c, d));
    }
}

#[test]
fn info_uses_the_object_owner_and_the_same_six_framebuffer_counters() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let h = s.alloc_object(c, d, 0x2001, 0x2080).unwrap();
    let mut fb = [0; 0x404];
    fb[0] = 6;
    for (i, k) in [0x16, 9, 0x10, 0x11, 0x12, 0x13].into_iter().enumerate() {
        fb[4 + i * 8] = k;
    }
    assert_eq!(
        s.dispatch_control_params(None, c, h, 0x20801303, &mut fb),
        NvStatus::OK
    );
    let bytes = |i: usize| {
        let x = 8 + i * 8;
        u64::from(u32::from_le_bytes(fb[x..x + 4].try_into().unwrap())) << 10
    };
    for obj in [d, h, 0x7777] {
        let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
        let q = &mut b[48..];
        q.fill(0x7a);
        q[..4].copy_from_slice(&c.to_le_bytes());
        q[4..8].copy_from_slice(&obj.to_le_bytes());
        q[8..12].copy_from_slice(&5u32.to_le_bytes());
        q[16..18].fill(0);
        let mut expected = q.to_vec();
        if obj == 0x7777 {
            expected[20..24].copy_from_slice(&NvStatus::OBJECT_NOT_FOUND.0.to_le_bytes());
        } else {
            expected[20..24].fill(0);
            for (at, value) in [
                (24, bytes(1) + bytes(2)),
                (32, bytes(0)),
                (48, bytes(5)),
                (56, bytes(4)),
                (64, bytes(3)),
            ] {
                expected[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
        }
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(0xe8));
        assert_eq!(b[48..], expected);
        assert!(s.has_object(c, h));
        assert_eq!(s.objects.iter().filter(|o| o.in_use).count(), 2);
    }
}

#[test]
fn heap_info_follows_the_attached_allocator() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let h = s.alloc_object(c, d, 0x2081, 0x2080).unwrap();
    // Synthetic 130-page region. Ten pages occupied at the front, one
    // occupied at 64. Free count 119, largest span 65, offset 65.
    let info = |s: &mut RmServer| {
        let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
        b[48..52].copy_from_slice(&c.to_le_bytes());
        b[52..56].copy_from_slice(&d.to_le_bytes());
        b[56] = 5;
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(0xe8));
        assert_eq!(&b[68..72], &[0; 4]);
        [24, 32, 48, 56, 64].map(|i| u64::from_le_bytes(b[48 + i..56 + i].try_into().unwrap()))
    };
    let fixture = info(&mut s);
    s.set_heap_query(Some(|gpu, client, object, field| {
        assert_eq!((gpu, client, object), (0x100, 0xc1d00001, 0x2081));
        let r = framebuffer::Region::new(130, 17 << 16, &[0x3ff, 0, 0], &[0, 1, 0]).unwrap();
        Ok(field.ordinary_kib(&[r], 119))
    }));
    assert_eq!(info(&mut s), [130, 119, 65, 65, 17].map(|p| p << 16));
    s.detach_gpu();
    s.attach_gpu();
    assert_eq!(info(&mut s), fixture);
    assert!(s.has_object(c, h));
}

#[test]
fn heap_query_failure_preserves_the_unprocessed_control_suffix() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let h = s.alloc_object(c, d, 0x2081, 0x2080).unwrap();
    s.set_heap_query(Some(|_, _, _, field| match field {
        framebuffer::Field::Capacity => Ok(8192),
        framebuffer::Field::Length => Err(NvStatus::INVALID_DATA),
        _ => panic!(),
    }));
    let mut p = [0xaa; 0x404];
    p[..4].copy_from_slice(&3u32.to_le_bytes());
    for (chunk, field) in p[4..]
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip([9u32, 0x12, 0x13])
    {
        chunk[..4].copy_from_slice(&field.to_le_bytes());
    }
    let mut expected = p;
    expected[8..12].copy_from_slice(&8192u32.to_le_bytes());
    assert_eq!(
        s.dispatch_control_params(None, c, h, 0x20801303, &mut p),
        NvStatus::INVALID_DATA
    );
    assert_eq!(p, expected);
    s.complete_gpu_init(NvStatus::INVALID_DATA, [0; 16]);
    assert!(s.registration.heap_query.is_none());
}

#[test]
fn subdevice_admission_follows_member_and_visible_ordinal() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let a = s.alloc_object(c, d, 0x2001, 0x2080).unwrap();
    let create = |s: &mut RmServer, h, i: u32| {
        s.allocate_with_input(c, d, h, 0x2080, Some(&i.to_le_bytes()))
    };
    assert_eq!(create(&mut s, 0x2002, 0), Err(NvStatus(0x1a)));
    assert_eq!(create(&mut s, a, 8), Err(NvStatus(0x19)));
    assert_eq!(create(&mut s, 0x2002, 8), Err(NvStatus(0x22)));
    assert_eq!(create(&mut s, 0x2002, u32::MAX), Err(NvStatus(0x22)));
    assert!(!s.has_object(c, 0x2002));
    for i in 1..8 {
        let h = a + i;
        assert_eq!(create(&mut s, h, i), Ok(h));
        assert_eq!(create(&mut s, 0x2200, i), Err(NvStatus(0x1a)));
        let mut query = [0xff; 8];
        query[..4].copy_from_slice(&i.to_le_bytes());
        assert_eq!(
            s.dispatch_control_params(None, c, d, 0x800293, &mut query),
            NvStatus::OK
        );
        assert_eq!(&query[4..], &h.to_le_bytes());
    }
    assert_eq!(s.alloc_object(c, d, 0, 0x2080), Err(NvStatus(0x1a)));
    assert_eq!(s.free_object(c, a), NvStatus::OK);
    assert_eq!(s.alloc_object(c, d, 0x2200, 0x2080), Ok(0x2200));
    assert!(s.has_object(c, a + 7));
    let b = s.alloc_root(0).unwrap();
    assert_eq!(s.alloc_object(b, b, d, 0x80), Ok(d));
    assert_eq!(s.alloc_object(b, d, 0x2200, 0x2080), Ok(0x2200));
}

#[test]
fn heap_admission_checks_parent_before_collision_and_preserves_input() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let child = s.alloc_object(c, d, 0x2001, 0x2080).unwrap();
    for (client, parent, requested, status) in [
        (c, d, child, 0x19u32),
        (c, child, d, 0x19),
        (c, c, d, 0x36),
        (c, 0, child, 0x57),
        (c, d, c, 0x36),
        (c, 0, c, 0x36),
        (0x3333, d, child, 0x33),
    ] {
        let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
        let p = &mut b[48..];
        for (i, v) in [
            (0, client),
            (4, parent),
            (8, 2),
            (0x18, 0x1234),
            (0x20, 0x5678),
            (0x2c, requested),
            (0x34, 0x1400c),
            (0x38, 0x800000),
            (0x58, 8192),
            (0x90, 8),
        ] {
            p[i..i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut expected = b.clone();
        expected[20..24].copy_from_slice(&1u32.to_le_bytes());
        expected[44..48].copy_from_slice(&1u32.to_le_bytes());
        let p = &mut expected[48..];
        p[20..24].copy_from_slice(&status.to_le_bytes());
        p[24..40].fill(0);
        p[0x48..0x4c].copy_from_slice(&0x100u32.to_le_bytes());
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(0xe8));
        assert_eq!(b, expected);
        assert_eq!(s.vram_used, 0);
        assert_eq!(s.objects.iter().filter(|o| o.in_use).count(), 2);
    }
}

fn heap_request(s: &mut RmServer, c: u32, d: u32, requested: u32, flags: u32) -> [u8; 184] {
    let mut b = packet(esc_id::RM_VID_HEAP_CONTROL, 0xe8);
    for (off, value) in [
        (0, c),
        (4, d),
        (8, 2),
        (40, 0xff08000b),
        (44, requested),
        (52, flags),
        (56, 0x800000),
        (88, 8192),
        (144, 8),
    ] {
        b[48 + off..52 + off].copy_from_slice(&value.to_le_bytes());
    }
    assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(232));
    b[48..].try_into().unwrap()
}

#[test]
fn heap_constructor_failure_retains_handle_and_copyback_without_a_reference() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    let first = heap_request(&mut s, c, d, 55, 0x1000c);
    assert_eq!(&first[20..24], &NvStatus::NOT_SUPPORTED.0.to_le_bytes());
    assert_eq!(&first[44..48], &0xcaf00000u32.to_le_bytes());
    assert!(!s.has_object(c, 0xcaf00000));
    s.set_heap_constructor(Some(|call| {
        assert_eq!(
            (call.gpu, call.parent, call.class, call.handle),
            (0x100, 21, 0x40, 0xcaf0_0001)
        );
        assert_eq!(&call.parameters[64..72], &8192u64.to_le_bytes());
        call.parameters[24..28].copy_from_slice(&0x10800000u32.to_le_bytes());
        call.parameters[72..80].fill(0xb);
        call.parameters[80..88].fill(0x5c);
        Err(NvStatus(0x51))
    }));
    let b = heap_request(&mut s, c, d, 55, 0x1000c);
    assert_eq!(&b[20..24], &0x51u32.to_le_bytes());
    assert_eq!(&b[44..48], &0xcaf00001u32.to_le_bytes());
    assert_eq!(&b[56..60], &0x10800000u32.to_le_bytes());
    assert_eq!(&b[96..104], &[0; 8]);
    assert_eq!(&b[104..112], &[0x5c; 8]);
    assert!(!s.has_object(c, 0xcaf00001));
    assert_eq!(s.vram_used, 0);
    s.detach_gpu();
    assert!(s.registration.heap_constructor.is_none());
}

#[test]
fn heap_references_pin_the_owner_across_client_and_handle_reuse() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    let next = s.alloc_root(0).unwrap();
    let parent = s.alloc_object(next, next, 22, 0x80).unwrap();
    s.set_heap_constructor(Some(|call| {
        assert_eq!((call.parent, call.class), (21, 0x40));
        Ok(memory::objects::Owner::new(
            call.handle as usize,
            65536,
            |token| {
                assert_eq!(token, 80);
                DROPPED.fetch_add(1, Ordering::Relaxed);
            },
        ))
    }));
    assert_eq!(&heap_request(&mut s, c, d, 80, 0x1400c)[20..24], &[0; 4]);
    let mut dup = RmDupObject {
        h_client: next,
        h_parent: parent,
        h_object: 81,
        h_client_src: c,
        h_object_src: 80,
        flags: 0,
        status: 0,
    };
    assert_eq!(s.dup_object(&mut dup), NvStatus::OK);
    assert_eq!(s.free_object(c, 80), NvStatus::OK);
    assert_eq!(s.vram_used, 65536);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 0);
    assert_eq!(&heap_request(&mut s, c, d, 80, 0x1400c)[20..24], &[0; 4]);
    assert_eq!(s.vram_used, 131072);
    assert_eq!(s.free_object(next, next), NvStatus::OK);
    assert_eq!(s.vram_used, 65536);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 1);
    s.unregister_gpu();
    assert!(!s.has_object(c, 80));
    assert_eq!(s.vram_used, 0);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 2);
    drop(s);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 2);
}

// 642a,b, 621.01 RTX 5090. Fresh client and exactly two child objects.
#[test]
fn public_memory_selectors_match_stock_without_gsp_or_new_references() {
    #[derive(Default)]
    struct Count(u32);
    impl GspRpcForwarder for Count {
        fn forward_rpc(&mut self, _: u32, _: &mut [u8]) -> Result<NvStatus, NvStatus> {
            self.0 += 1;
            Ok(NvStatus::NOT_SUPPORTED)
        }
    }
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let sub = s.alloc_object(c, d, 0x2001, 0x2080).unwrap();
    let old = s.next_gpu_va;
    let mut traced = Count::default();
    let mut statuses = [0; 6];
    for (i, (code, n, status)) in [
        (10, 48, 40),
        (34, 48, 40),
        (27, 48, 40),
        (32, 64, 56),
        (28, 32, 24),
        (33, 48, 40),
    ]
    .into_iter()
    .enumerate()
    {
        let mut b = packet(0x0500_0000 + code, n + 48);
        let mut set = |at: usize, v: u32| b[48 + at..52 + at].copy_from_slice(&v.to_le_bytes());
        set(0, c);
        set(4, d);
        set(status, 0x56);
        if i < 2 {
            set(8, sub);
            set(12, 0x3e);
            set(16, 0x4000_2010);
            set(32, 8191);
        } else {
            set(8, 0x3001);
            if i == 3 || i == 5 {
                set(12, 0x3002);
            }
            if i == 2 || i == 3 {
                set(24, 4096);
            }
            if i == 3 {
                set(32, 0x100);
            }
        }
        let mut expected = b[48..].to_vec();
        assert_eq!(
            dispatch_nvl_escape_with_gsp(&mut s, None, Some(&mut traced), &mut b),
            Ok(n + 48)
        );
        assert_eq!(&b[44..48], &1u32.to_le_bytes());
        statuses[i] = u32::from_le_bytes(b[48 + status..52 + status].try_into().unwrap());
        expected[status..status + 4].copy_from_slice(&statuses[i].to_le_bytes());
        assert_eq!(expected, &b[48..]);
    }
    assert_eq!(statuses, [0x19, 0x19, 0x57, 0x57, 0x57, 0x57]);
    assert_eq!(traced.0, 0);
    assert_eq!(s.next_gpu_va, old);
    assert_eq!(s.objects.iter().filter(|x| x.in_use).count(), 2);
}

#[test]
fn mapping_admission_and_address_copyback_preserve_other_fields() {
    use memory::public::Request;
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    let h = s.alloc_object(c, d, 22, 0x2080).unwrap();
    s.set_memory_service(Some(|gpu, op| {
        assert_eq!(gpu, 0x100);
        match op {
            Request::Cpu {
                request, address, ..
            } => {
                *address = 345;
                if request.length != 0 {
                    return NvStatus::OK;
                }
            }
            Request::Gpu {
                request, address, ..
            } => {
                assert_eq!(*address, request.dma_offset);
                *address = 678;
            }
            Request::UnmapGpu {
                selector,
                device,
                length,
                flags,
                address,
                ..
            } => {
                assert_eq!(
                    (selector, device, length, flags, address),
                    (22, 21, 0, 123, 234)
                );
            }
            _ => panic!(),
        }
        NvStatus(0x51)
    }));
    for (code, client, handle, bytes, status, out) in [
        (27, 0x1111, h, 0, 0x33u32, None),
        (28, 0x1111, h, 0, 0x33, None),
        (27, c, 77, 0, 0x57, None),
        (27, c, h, 0, 0x51, None),
        (27, c, h, 1, 0, Some((32, 345u64))),
        (32, 0x1111, h, 0, 0x2e, None),
        (32, c, 77, 1, 0x57, None),
        (32, c, h, 1, 0x51, Some((48, 678))),
        (33, c, h, 0, 0x51, None),
    ] {
        let (n, off) = match code {
            27 | 33 => (48, 40),
            28 => (32, 24),
            _ => (64, 56),
        };
        let mut b = packet(0x0500_0000 + code, 48 + n);
        let p = &mut b[48..];
        p.fill(0xa5);
        for (i, x) in [client, d, handle].into_iter().enumerate() {
            p[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes());
        }
        if code == 33 {
            p[16..20].copy_from_slice(&123u32.to_le_bytes());
            p[24..32].copy_from_slice(&234u64.to_le_bytes());
            p[32..40].fill(0);
        } else if code != 28 {
            p[24..32].copy_from_slice(&u64::from(bytes as u32).to_le_bytes());
            if code == 32 {
                p[12..16].copy_from_slice(&d.to_le_bytes());
            }
        }
        let mut expected = p.to_vec();
        expected[off..off + 4].copy_from_slice(&status.to_le_bytes());
        if let Some((at, addr)) = out {
            expected[at..at + 8].copy_from_slice(&addr.to_le_bytes());
        }
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(48 + n));
        assert_eq!(&b[48..], expected, "selector {code:x}");
    }
    s.detach_gpu();
    assert!(s.registration.memory_service.is_none());
}

#[test]
fn initial_map_failure_releases_the_constructed_owner_once() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    s.set_heap_constructor(Some(|a| {
        assert_eq!((a.class, a.handle), (0x3e, 72));
        Ok(memory::objects::Owner::new(321, 4096, |token| {
            assert_eq!(token, 321);
            DROPS.fetch_add(1, Ordering::Relaxed);
        }))
    }));
    s.set_memory_service(Some(|_, op| {
        let memory::public::Request::Initial {
            handle,
            bytes,
            address,
            owner,
            ..
        } = op
        else {
            panic!()
        };
        assert_eq!((handle, bytes, *address, owner.token()), (72, 4096, 0, 321));
        *address = 0x1234;
        NvStatus(0x51)
    }));
    let mut b = packet(esc_id::RM_ALLOC_MEMORY, 96);
    for (off, v) in [
        (0, c),
        (4, d),
        (8, 72),
        (12, 0x3e),
        (16, 0x2010),
        (32, 4095),
    ] {
        b[48 + off..52 + off].copy_from_slice(&v.to_le_bytes());
    }
    assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(96));
    assert_eq!(&b[72..80], &0x1234u64.to_le_bytes());
    assert_eq!(&b[88..92], &0x51u32.to_le_bytes());
    assert!(!s.has_object(c, 72));
    assert_eq!(s.vram_used, 0);
    drop(s);
    assert_eq!(DROPS.load(Ordering::Relaxed), 1);
}

#[test]
fn idle_conversion_cleans_up_the_failed_array_in_forward_order() {
    use memory::public::{idle, Idle};
    use nv_win_abi::wddm::RmIdleChannels;
    let mut p = RmIdleChannels::decode(&[0; 56]).unwrap();
    p.count = 1 << 30;
    idle(&mut p, |_| panic!());
    assert_eq!(p.status, 0x1f);
    p.count = 17;
    p.clients = 1;
    p.devices = 2;
    p.channels = 3;
    let mut trace = std::vec::Vec::new();
    idle(&mut p, |op| {
        let Idle::Array {
            release,
            source,
            bytes,
            temporary,
        } = op
        else {
            panic!()
        };
        assert_eq!(bytes, 68);
        trace.push((release, source, *temporary));
        if release {
            return NvStatus(0x56);
        }
        *temporary = source + 10;
        if source == 2 {
            NvStatus(0x57)
        } else {
            NvStatus::OK
        }
    });
    assert_eq!(
        trace,
        [(false, 1, 0), (false, 2, 0), (true, 1, 11), (true, 2, 12)]
    );
    assert_eq!(p.status, 0x57);
}

// 644a,b. The memory-parent query must precede collision detection.
#[test]
fn legacy_memory_admission_preserves_class_and_resolves_parent_first() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 0x1001, 0x80).unwrap();
    let sub = s.alloc_object(c, d, 0x2001, 0x2080).unwrap();
    let mut statuses = [0; 3];
    let mut classes = [0; 2];
    for (i, (id, n, off)) in [(11, 20, 16), (29, 56, 48), (30, 16, 12)]
        .into_iter()
        .enumerate()
    {
        let mut b = packet(0x0500_0000 + id, 48 + n);
        let mut set = |at: usize, x: u32| b[48 + at..52 + at].copy_from_slice(&x.to_le_bytes());
        set(0, c);
        set(4, if i == 2 { 0x3002 } else { d });
        set(8, if i == 2 { 0x3001 } else { sub });
        if i == 0 {
            set(12, 0x2080);
        }
        if i == 1 {
            set(12, 2);
            set(24, 0x3001);
            set(40, 4095);
        }
        set(off, 0x56);
        let mut expected = b[48..].to_vec();
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(n + 48));
        let p = &b[48..];
        statuses[i] = u32::from_le_bytes(p[off..off + 4].try_into().unwrap());
        if i < 2 {
            classes[i] = u32::from_le_bytes(p[12..16].try_into().unwrap());
            expected[12..16].copy_from_slice(&classes[i].to_le_bytes());
        }
        expected[off..off + 4].copy_from_slice(&statuses[i].to_le_bytes());
        assert_eq!(p, expected);
    }
    assert_eq!((statuses, classes), ([0x19, 0x57, 0x57], [0x2080, 2]));
    assert_eq!(s.objects.iter().filter(|o| o.in_use).count(), 2);
}

#[test]
fn parameterless_allocation_checks_the_descriptor_and_returns_late_handles() {
    use nv_win_abi::wddm::RmAllocObject;
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 31, 0x80).unwrap();
    let mut allocate = |client: u32, class: u32| {
        let mut b = packet(esc_id::RM_ALLOC_OBJECT, 68);
        RmAllocObject {
            h_client: client,
            h_parent: d,
            h_new: 0,
            class,
            status: 0x56,
        }
        .encode(&mut b[48..])
        .unwrap();
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(68));
        let p = RmAllocObject::decode(&b[48..]).unwrap();
        assert_eq!(p.class, class);
        (p.status, p.h_new)
    };
    assert_eq!(allocate(31, 2), (0x1f, 0));
    assert_eq!(allocate(31, 0xfedcba), (0x22, 0));
    assert_eq!(allocate(31, 0x2080), (0x33, 0));
    assert_eq!(allocate(c, 0x2080), (0, 0xcaf0_0000));
    assert_eq!(allocate(c, 0x2080), (0x1a, 0xcaf0_0001));
    assert!(s.has_object(c, 0xcaf0_0000));
    assert!(!s.has_object(c, 0xcaf0_0001));
}

#[test]
fn context_dma_uses_actual_parent_and_pins_construction_until_free() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use memory::legacy::{Provider, BIND};
    use nv_win_abi::wddm::{RmAllocContextDma2, RmBindContextDma};
    static RELEASE: AtomicUsize = AtomicUsize::new(0);
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    s.alloc_reference(c, d, 31, 0x40).unwrap();
    s.alloc_reference(c, d, 32, 0x70).unwrap();
    s.alloc_reference(c, d, 33, 0xca6f).unwrap();
    use memory::legacy::virtual_memory as vm;
    s.set_virtual_memory_provider(Some(vm::Provider {
        end: |_| 1 << 57,
        acquire: |o, descriptor| {
            let b = descriptor.scalars();
            assert_eq!((o.parent, o.handle), (21, 42));
            assert_eq!(&b[0x188..], &0x1234_5678_0000u64.to_le_bytes());
            assert_eq!(
                &b[0x30..0x38],
                &(0x4321_0000_0001u64 - 0x1234_5678_0000).to_le_bytes()
            );
            Ok(memory::objects::Owner::new(42, 0, |id| {
                assert_eq!(id, 42);
                RELEASE.fetch_add(1, Ordering::Relaxed);
            }))
        },
        attach: |_, _| NvStatus::OK,
        route: |_, _, s| {
            assert_eq!((s.selector, s.attached), (0, true));
            vm::Route::Local
        },
        forward: |_, _, _, _| panic!(),
        link: |_, _| panic!(),
    }));
    use memory::legacy::context::worker::{Backing, Policy, Request};
    let mut provider = Provider {
        prepare: |p| {
            assert_eq!((p.gpu, p.parent), (0x100, 21));
            assert_eq!(p.class, 2);
            let mut expected = [0u8; 32];
            let (at, len) = match p.class {
                2 => {
                    expected[..4].copy_from_slice(&81u32.to_le_bytes());
                    expected[4..8].copy_from_slice(&0x2000_0011u32.to_le_bytes());
                    expected[8..12].copy_from_slice(&31u32.to_le_bytes());
                    (16, 32)
                }

                _ => panic!(),
            };
            expected[at..at + 8].copy_from_slice(&0x1234_5678_0000u64.to_le_bytes());
            expected[at + 8..at + 16].copy_from_slice(&0x4321_0000_0000u64.to_le_bytes());
            assert_eq!(p.parameters, &expected[..len]);
            if p.handle >= 0xcaf0_0000 {
                return Err(NvStatus(0x51));
            }
            Ok((
                memory::objects::Owner::new(p.handle as usize, 0, |id| {
                    assert_eq!(id, 41);
                    RELEASE.fetch_add(1, Ordering::Relaxed);
                }),
                Backing {
                    bytes: 1 << 57,
                    inherited: None,
                    handle: 31,
                },
            ))
        },
        step: |_, _, state, op| {
            match op {
                Request::Select(gpu) => {
                    assert_eq!(state.state.selector, 81);
                    *gpu = 0x100;
                }
                Request::Device { handle, .. } => *handle = 21,
                Request::Policy { policy, .. } => *policy = Policy::default(),
                Request::Ready(gpu) => assert_eq!(gpu, 0x100),
                Request::Kind(kind) => *kind = 2,
                Request::Subrange { bytes, descriptor } => {
                    assert_eq!(bytes, 0x4321_0000_0001);
                    *descriptor = 103;
                }
                _ => panic!(),
            }
            NvStatus::OK
        },
        publish: |owner, state| assert_eq!((owner.token(), state.state.descriptor), (41, 103)),
        link: |_, memory, context| {
            assert_eq!((memory, context), (31, 41));
            NvStatus(0x51)
        },
        irql: || 1,
        bind: |p| {
            assert_eq!(
                (p.context.token(), p.target, p.target_class),
                (41, 33, Some(0xca6f))
            );
            NvStatus(0x11)
        },
    };
    s.set_context_dma_provider(Some(provider));
    for (mem, requested, selected, st) in
        [(31, 0, 0xcaf0_0000, 0x51), (31, 41, 41, 0), (32, 42, 42, 0)]
    {
        let mut p = RmAllocContextDma2::decode(&[0xa5; 56]).unwrap();
        p.h_client = c;
        p.h_sub_device = 81;
        p.h_object_new = requested;
        p.h_class = 2;
        p.h_memory = mem;
        p.offset = 0x1234_5678_0000;
        p.limit = 0x4321_0000_0000;
        p.flags = 0x2000_0011;
        let mut b = packet(esc_id::RM_ALLOC_CONTEXT_DMA2, 104);
        p.encode(&mut b[48..]).unwrap();
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(104));
        p.h_object_new = selected;
        p.status = st;
        assert_eq!(RmAllocContextDma2::decode(&b[48..]).unwrap(), p);
        assert_eq!(s.has_object(c, selected), st == 0);
    }
    for (handle, channel) in [(41, 33), (42, 0x999)] {
        let mut b = packet(esc_id::RM_BIND_CONTEXT_DMA, 64);
        let mut p = RmBindContextDma {
            h_client: c,
            h_ctx_dma: handle,
            h_channel: channel,
            status: 0x56,
        };
        p.encode(&mut b[48..]).unwrap();
        assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(64));
        p.status = 0;
        assert_eq!(RmBindContextDma::decode(&b[48..]).unwrap(), p);
    }
    provider.irql = || 2;
    s.set_context_dma_provider(Some(provider));
    assert_eq!(
        s.dispatch_control_params(None, c, 41, BIND, &mut 33u32.to_le_bytes()),
        NvStatus(0x11)
    );
    assert_eq!(RELEASE.load(Ordering::Relaxed), 0);
    assert_eq!(s.free_object(c, 41), NvStatus::OK);
    assert_eq!(RELEASE.load(Ordering::Relaxed), 1);
    s.unregister_gpu();
    assert_eq!(RELEASE.load(Ordering::Relaxed), 2);
    assert!(s.registration.context_dma.is_none());
    assert!(s.registration.virtual_memory.is_none());
}

fn allocate_virtual(
    s: &mut RmServer,
    c: u32,
    h: u32,
    selector: u32,
    base: u64,
    limit: u64,
) -> (u32, u64) {
    let mut b = packet(esc_id::RM_ALLOC_INLINE, 96);
    for (offset, value) in [
        (0, c),
        (4, 21),
        (8, h),
        (12, 0x70),
        (16, 24),
        (20, 0x56),
        (40, selector),
    ] {
        b[48 + offset..52 + offset].copy_from_slice(&value.to_le_bytes());
    }
    b[72..80].copy_from_slice(&base.to_le_bytes());
    b[80..88].copy_from_slice(&limit.to_le_bytes());
    assert_eq!(s.dispatch_nvl_escape(None, &mut b), Ok(96));
    (
        u32::from_le_bytes(b[68..72].try_into().unwrap()),
        u64::from_le_bytes(b[80..88].try_into().unwrap()),
    )
}

#[test]
fn class_70_resolves_explicit_space_before_attachment_or_bounds_checks() {
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    let v = s.alloc_va_object(c, d, 31, 0x90f1, &mut [0; 56]).unwrap();
    let end = 1u64 << 57;
    let actual = [
        allocate_virtual(&mut s, c, 41, 32, 0, u64::MAX),
        allocate_virtual(&mut s, c, 41, d, 0, u64::MAX),
        allocate_virtual(&mut s, c, 41, v, 0, end),
        allocate_virtual(&mut s, c, 41, v, end, 0),
        allocate_virtual(&mut s, c, 41, v, 64, 63),
    ];
    assert_eq!(
        actual,
        [
            (0x57, u64::MAX),
            (0x33, u64::MAX),
            (0x2e, end),
            (0x37, 0),
            (0x37, 63)
        ]
    );
    assert!(!s.has_object(c, 41));
}

#[test]
fn virtual_owner_lives_through_forwarding_and_drops_once_on_either_failure() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use memory::legacy::virtual_memory::{Provider, Route};
    static FREED: AtomicUsize = AtomicUsize::new(0);
    let mut s = RmServer::new();
    let c = s.alloc_root(0).unwrap();
    let d = s.alloc_object(c, c, 21, 0x80).unwrap();
    let v = s.alloc_va_object(c, d, 31, 0x90f1, &mut [0; 56]).unwrap();
    s.set_virtual_memory_provider(Some(Provider {
        end: |_| 1 << 44,
        acquire: |o, r| {
            assert_eq!(r.scalars()[0x68], 4);
            assert_eq!(&r.scalars()[16..24], &[0; 8]);
            Ok(memory::objects::Owner::new(o.handle as usize, 0, |h| {
                assert_eq!(h, 41 + FREED.fetch_add(1, Ordering::Relaxed));
            }))
        },
        attach: |o, _| {
            if o.handle == 41 {
                NvStatus(0x11)
            } else {
                NvStatus::OK
            }
        },
        route: |o, _, s| {
            assert!(s.attached && !s.forwarded);
            if o.handle == 42 {
                Route::Packed
            } else {
                Route::Local
            }
        },
        forward: |o, _, route, p| {
            assert_eq!((o.handle, route), (42, Route::Packed));
            p[8..16].copy_from_slice(&123u64.to_le_bytes());
            NvStatus(0x51)
        },
        link: |o, selector| {
            assert_eq!((o.handle, selector), (44, 31));
            NvStatus(0x1a)
        },
    }));
    assert_eq!(allocate_virtual(&mut s, c, 41, 0, 0, 0), (0x11, 0));
    assert_eq!(allocate_virtual(&mut s, c, 42, v, 0, 0), (0x51, 123));
    assert_eq!(FREED.load(Ordering::Relaxed), 2);
    assert!(!s.has_object(c, 41) && !s.has_object(c, 42));
    assert_eq!(
        allocate_virtual(&mut s, c, 43, u32::MAX, 1, 0),
        (0, (1 << 40) - 1)
    );
    assert_eq!(allocate_virtual(&mut s, c, 44, v, 1, 0), (0, (1 << 57) - 1));
    assert_eq!(s.free_object(c, 43), NvStatus::OK);
    s.unregister_gpu();
    assert_eq!(FREED.load(Ordering::Relaxed), 4);
}

#[test]
fn virtual_descriptor_detaches_before_retiring_without_framebuffer_pages() {
    use memory::local::descriptor::Virtual;
    let template = Virtual::new(0x12038, 8192, |_| Some([0u8; 400])).unwrap();
    let mut b = [0xa5; 400];
    let record = template.retain(|n| b.get_mut(..n)).unwrap();
    let mut unlinked = false;
    let view = record.attach(Some(|d: &[u8]| {
        assert_eq!(&d[0x8c..0x94], &1u64.to_le_bytes());
        unlinked = true;
    }));
    assert_eq!(view.descriptor(), template.scalars());
    assert_eq!(view.scalars()[4], 0x70);
    assert_eq!(&view.scalars()[8..16], &8192u64.to_le_bytes());
    drop(view);
    assert!(unlinked);
    assert_eq!(&b[0x8c..0x94], &[0; 8]);
}
