//! RM manager controls. Positive vectors are the stock 621.01 VFIO four-fill
//! probe. Other IDs, truncated buffers and missing lookups are CPU tests only.
use nv_win_abi::NvStatus;
use nv_win_core::rmapi::controls::dispatch_rm_control_with_gpu_id as query;

const PRESENT: u32 = 0x600;
const FILLS: [u8; 4] = [0, 0x5a, 0xa5, 0xff];
fn put(b: &mut [u8], offset: usize, word: u32) {
    b[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

#[test]
fn probed_and_attached_ids_have_different_write_sets() {
    for fill in FILLS {
        for (op, len) in [(0x201, 128), (0x214, 384)] {
            let mut actual = vec![fill; len];
            let mut expected = actual.clone();
            put(&mut expected, 0, PRESENT);
            let end = if op == 0x201 { 128 } else { 256 };
            expected[4..end].fill(0xff);
            if op == 0x214 {
                put(&mut expected, end, 0);
            }
            assert_eq!(query(None, PRESENT, op, &mut actual), NvStatus::OK);
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn compact_and_legacy_read_the_same_adapter_without_touching_the_pointer() {
    for fill in FILLS {
        for id in [PRESENT, 0x3120_210a] {
            let mut compact = [fill; 32];
            let mut legacy = [fill; 40];
            put(&mut compact, 0, id);
            put(&mut legacy, 0, id);
            let caller_pointer = legacy[16..24].to_vec();
            assert_eq!(query(None, id, 0x205, &mut compact), NvStatus::OK);
            assert_eq!(query(None, id, 0x202, &mut legacy), NvStatus::OK);
            let expected = [id, 1, 0, 0, 1, id, 0, u32::MAX]
                .map(u32::to_le_bytes)
                .concat();
            assert_eq!(compact.as_slice(), expected);
            assert_eq!(legacy[..16], expected[..16]);
            assert_eq!(legacy[16..24], caller_pointer);
            assert_eq!(legacy[24..], expected[16..]);
        }
    }
}

#[test]
fn initialized_registered_device_queries() {
    for fill in FILLS {
        for (cmd, expected) in [
            (0x203, vec![PRESENT, 0]),
            (0x204, vec![1]),
            (0x21b, vec![PRESENT, 0, 6]),
            (0x279, vec![PRESENT, 0, 0]),
        ] {
            let mut actual = vec![fill; 4 * expected.len()];
            if cmd != 0x204 {
                put(&mut actual, 0, PRESENT);
            }
            assert_eq!(
                query(None, PRESENT, cmd, &mut actual),
                NvStatus::OK,
                "{cmd:x}"
            );
            assert_eq!(
                actual,
                expected
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn missing_ids_do_not_mutate_the_envelope() {
    for (cmd, len, err) in [
        (0x202, 40, 0x1f),
        (0x203, 8, 0x1f),
        (0x205, 32, 0x1f),
        (0x21b, 12, 0x57),
        (0x275, 268, 0x57),
        (0x279, 12, 0x57),
        (0x289, 4, 0x1f),
    ] {
        for missing in [0u32, 0x700, 0xfe01_fe01] {
            let mut actual = vec![0x5a; len];
            put(&mut actual, 0, missing);
            let before = actual.clone();
            assert_eq!(
                query(None, PRESENT, cmd, &mut actual),
                NvStatus(err),
                "{cmd:x} {missing:x}"
            );
            assert_eq!(actual, before);
        }
    }
}

#[test]
fn incomplete_parameters_are_not_partially_published() {
    for (cmd, expected) in [
        (0x201, 128),
        (0x202, 40),
        (0x203, 8),
        (0x204, 4),
        (0x205, 32),
        (0x214, 384),
        (0x21b, 12),
        (0x275, 268),
        (0x279, 12),
        (0x289, 4),
        (0x290, 4),
    ] {
        for len in 0..expected {
            let mut actual = vec![0xa5; len];
            if len >= 4 {
                put(&mut actual, 0, PRESENT);
            }
            let before = actual.clone();
            assert_ne!(
                query(None, PRESENT, cmd, &mut actual),
                NvStatus::OK,
                "{cmd:x} {len}"
            );
            assert_eq!(actual, before);
        }
    }
}

use nv_win_core::rmapi::RmServer;

#[test]
fn gid_queries_are_owned_by_the_host_on_r620() {
    use nv_win_abi::wddm::esc_id;
    use nv_win_core::gpu::gsp_pointer_controls::{escape_forwards_flat, forwards_flat};
    use nv_win_core::gpu::gsp_rpc::GspAbiVersion;
    let cmd = 0x2080_014au32;
    assert!(!forwards_flat(GspAbiVersion::R620, cmd));
    for op in [esc_id::RM_CONTROL, esc_id::RM_CONTROL_INLINE] {
        let mut head = [0; 20];
        put(&mut head, 8, cmd);
        assert!(!escape_forwards_flat(GspAbiVersion::R620, op, &head));
    }
}

fn wire(rm: &mut RmServer, cmd: u32, params: &mut [u8]) -> NvStatus {
    rm.dispatch_control_params(None, 0, 0, cmd, params)
}

#[test]
fn pci_registration_keeps_the_full_key_and_completion_status() {
    let mut rm = RmServer::new();
    rm.init_zeroed();
    assert_eq!(rm.gpu_id(), u32::MAX);
    rm.register_gpu(0x12_3456_0000_5321, 0x7000_0000).unwrap();
    rm.attach_gpu();
    assert_eq!(rm.gpu_id(), 0x3456_5321);
    let mut b = [0xcc; 12];
    put(&mut b, 0, rm.gpu_id());
    assert_eq!(wire(&mut rm, 0x21b, &mut b), NvStatus::OK);
    assert_eq!(&b[4..8], &0x12_3456u32.to_le_bytes());
    assert_eq!(&b[8..12], &[0x53, 0, 0x21, 0]);
    b[4..8].fill(0x66);
    assert_eq!(wire(&mut rm, 0x203, &mut b[..8]), NvStatus(0x40));
    assert_eq!(&b[4..8], &[0x66; 4]);
    rm.detach_gpu();
    rm.complete_gpu_init(NvStatus(0x56), [1; 16]);
    assert_eq!(wire(&mut rm, 0x203, &mut b[..8]), NvStatus::OK);
    assert_eq!(&b[4..8], &0x56u32.to_le_bytes());
    let mut ids = [0; 128];
    assert_eq!(wire(&mut rm, 0x201, &mut ids), NvStatus::OK);
    assert_eq!(ids, [255; 128]);
    rm.unregister_gpu();
    let before = b;
    assert_eq!(wire(&mut rm, 0x21b, &mut b), NvStatus::OBJECT_NOT_FOUND);
    assert_eq!(b, before);
    rm.register_gpu(0, 0x03_4567_8900).unwrap();
    rm.attach_gpu();
    assert_eq!(rm.gpu_id(), 0x34_5678);
}

#[test]
fn initialization_updates_all_uuid_consumers_and_removal_revokes_them() {
    use nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621;
    use nv_win_core::gpu::gsp_rpc::R620StaticConfig;
    let mut server = RmServer::new();
    let mut cache = R620StaticConfig::default();
    let mut private = vec![0x99; UMDRIVERPRIVATE_SIZE_621];
    for marker in [0x71, 0x52] {
        server.register_gpu(0x600, 0x9000_0000).unwrap();
        server.attach_gpu();
        let mut status = [0x77; 8];
        put(&mut status, 0, PRESENT);
        assert_eq!(wire(&mut server, 0x203, &mut status), NvStatus(0x40));
        server.write_private(None, 1, &mut private).unwrap();
        assert_eq!(private[0x15cb..0x15db], [0; 16]);
        let mut message = 0x0000_0010_3000_2002u64.to_le_bytes().to_vec();
        message.extend([marker; 16]);
        cache.decode(&message, |_| unreachable!()).unwrap();
        server.complete_gpu_init(NvStatus::OK, cache.uuid().unwrap());
        assert_eq!(wire(&mut server, 0x203, &mut status), NvStatus::OK);
        assert_eq!(status[4..], [0; 4]);
        for (cmd, base, len) in [(0x275, 8, 264), (0x2080_014a, 12, 8)] {
            let mut actual = [0xa5; 268];
            put(&mut actual, 0, PRESENT);
            put(&mut actual, 4, 2);
            let mut expected = actual;
            put(&mut expected, len, 16);
            expected[base..base + 16].fill(marker);
            assert_eq!(wire(&mut server, cmd, &mut actual), NvStatus::OK);
            assert_eq!(actual, expected);
        }
        server.write_private(None, 1, &mut private).unwrap();
        assert_eq!(private[0x15cb..0x15db], [marker; 16]);
        server.unregister_gpu();
        server.write_private(None, 1, &mut private).unwrap();
        assert_eq!(private[0x15cb..0x15db], [0; 16]);
        let mut b = [0x42; 268];
        put(&mut b, 0, PRESENT);
        put(&mut b, 4, 2);
        let before = b;
        assert_eq!(wire(&mut server, 0x275, &mut b), NvStatus::OBJECT_NOT_FOUND);
        assert_eq!(b, before);
    }
}

#[test]
fn instance_and_published_status_are_independent_and_the_first_vacancy_keeps_its_key() {
    let mut server = RmServer::new();
    server.init_zeroed();
    let key = 0x1_0000_0000_0000;
    server.register_gpu(key, 0x4000).unwrap();
    assert_eq!(server.gpu_id(), 0);
    assert_eq!(server.register_gpu(key, 0x4000), Err(NvStatus(0x17)));
    let mut ids = [0u8; 128];
    let mut info = [0u8; 32];
    assert_eq!(server.device_groups_mut().observe(0, 1), NvStatus::OK);
    server.attach_gpu();
    assert_eq!(wire(&mut server, 0x201, &mut ids), NvStatus::OK);
    assert_eq!(&ids[..4], &[0; 4]);
    assert_eq!(wire(&mut server, 0x205, &mut info), NvStatus::OK);
    assert_eq!(wire(&mut server, 0x203, &mut info[..8]), NvStatus(0x40));
    for st in [NvStatus::OK, NvStatus(0x56)] {
        server.complete_gpu_init(st, [0; 16]);
        assert_eq!(wire(&mut server, 0x203, &mut info[..8]), NvStatus::OK);
        assert_eq!(&info[4..8], &st.0.to_le_bytes());
        assert_eq!(wire(&mut server, 0x205, &mut info), NvStatus::OK);
    }
    server.detach_gpu();
    assert_eq!(
        wire(&mut server, 0x205, &mut info),
        NvStatus::INVALID_ARGUMENT
    );
    server.unregister_gpu();
    info.fill(0xff);
    assert_eq!(wire(&mut server, 0x21b, &mut info[..12]), NvStatus::OK);
    assert_eq!(info[4..8], 0x1_0000u32.to_le_bytes());
    assert_eq!(wire(&mut server, 0x203, &mut info[..8]), NvStatus::OK);
    assert_eq!(&info[4..8], &0x56u32.to_le_bytes());
    server.register_gpu(key, 0x4000).unwrap();
    info.fill(0);
    assert_eq!(wire(&mut server, 0x203, &mut info[..8]), NvStatus(0x40));
    info.fill(0xff);
    assert_eq!(wire(&mut server, 0x203, &mut info[..8]), NvStatus(0x40));
    assert_eq!(wire(&mut server, 0x21b, &mut info[..12]), NvStatus::OK);
    assert_eq!(&info[4..12], &[0; 8]);
}
