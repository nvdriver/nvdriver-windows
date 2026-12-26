//! Device and physical indices are separate even with one visible GPU.
use nv_win_abi::NvStatus;
use nv_win_core::rmapi::{
    groups::{DeviceGroups, GpuProperties, NO_DEVICE},
    RmServer,
};

fn mask(server: &mut RmServer) -> u32 {
    let mut reply = [0xee; 4];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, 0x204, &mut reply),
        NvStatus::OK
    );
    u32::from_le_bytes(reply)
}

#[test]
fn group_is_visible_before_gpu_and_removed_while_gpu_still_exists() {
    let mut server = RmServer::new();
    server.register_gpu(0x600, 0).unwrap();
    let mut id = 93;
    assert_eq!(mask(&mut server), 0);
    assert_eq!(
        server
            .device_groups_mut()
            .create_singleton(28, &mut id, |slot, mask| {
                assert_eq!((slot, mask), (0, 1 << 28));
                Ok(())
            }),
        NvStatus::OK
    );
    assert_eq!(id, 0);
    assert_eq!(mask(&mut server), 1);
    let mut info = [0x53; 32];
    info[..4].copy_from_slice(&0x600u32.to_le_bytes());
    let before = info;
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, 0x205, &mut info),
        NvStatus::INVALID_ARGUMENT
    );
    assert_eq!(info, before);
    server.attach_instance(28);
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, 0x205, &mut info),
        NvStatus::OK
    );
    assert_eq!(&info[8..12], &0u32.to_le_bytes());
    assert_eq!(&info[24..28], &28u32.to_le_bytes());
    assert_eq!(
        server.device_groups_mut().release_singleton(id),
        NvStatus::OK
    );
    assert_eq!(mask(&mut server), 0);
    assert_eq!(server.device_groups().membership(28), Some(0));
    assert_eq!(server.device_groups().device(), NO_DEVICE);
    info = before;
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, 0x205, &mut info),
        NvStatus::INVALID_ARGUMENT
    );
    assert_eq!(info, before);
    let mut list = [0; 128];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, 0x201, &mut list),
        NvStatus::OK
    );
    assert_eq!(list[..4], 0x600u32.to_le_bytes());
    assert_eq!(
        server.device_groups_mut().release_singleton(id),
        NvStatus::OBJECT_NOT_FOUND
    );
}

#[test]
fn first_free_slot_capacity_and_failed_construction() {
    let mut table = DeviceGroups::EMPTY;
    let mut out = 0;
    for i in 0..32 {
        let occupied = (1u32 << i) - 1;
        assert_eq!(
            DeviceGroups::select_instance(occupied, &mut out),
            NvStatus::OK
        );
        assert_eq!(out, i);
        assert_eq!(
            table.create_singleton(31 - i, &mut out, |_, _| Ok(())),
            NvStatus::OK
        );
        assert_eq!(out, i);
        assert_eq!(table.mask(i), Some(1u32 << (31 - i)));
        assert_eq!(table.count(), i + 1);
    }
    assert_eq!(
        DeviceGroups::select_instance(u32::MAX, &mut out),
        NvStatus::INSUFFICIENT_RESOURCES
    );
    assert_eq!(out, 32);
    assert_eq!(
        table.create_singleton(0, &mut out, |_, _| panic!()),
        NvStatus(0xffff)
    );
    assert_eq!(out, 32);
    assert_eq!(table.release_singleton(5), NvStatus::OK);
    assert_eq!(
        table.create_singleton(26, &mut out, |_, _| Err(NvStatus(0x51))),
        NvStatus(0x51)
    );
    assert_eq!(out, 5);
    assert_eq!(table.active(), u32::MAX ^ 32);
    assert_eq!(table.membership(26), Some(0));
    assert_eq!(table.observe(5, 0), NvStatus::OK);
    assert_eq!(table.count(), 32);
    assert_eq!(table.active(), u32::MAX ^ 32);
    assert_eq!(table.mask(32), None);
}

#[test]
fn both_versions_use_the_same_projection_and_keep_the_legacy_pointer() {
    let mut server = RmServer::new();
    server.register_gpu(0x600, 0).unwrap();
    server.attach_instance(29);
    assert_eq!(
        server.device_groups_mut().observe(13, (1 << 29) | 2),
        NvStatus::OK
    );
    assert_eq!(server.device_groups().device(), 13);
    assert_eq!(mask(&mut server), 1 << 13);
    for (a5e, abb, display, bus, high) in [
        (true, true, true, true, 0x80),
        (false, true, true, true, 0x180),
        (false, true, false, true, 0x100),
        (false, false, true, false, 0),
    ] {
        for (d6, mode) in [(true, 0), (false, 16)] {
            server.set_gpu_properties(GpuProperties {
                board: 0x1234,
                subdevice: 1,
                activity: 0x41,
                object_lookup: false,
                field_460c: 2,
                a8a: true,
                a47: true,
                mode_55d3: true,
                mode_55d4: true,
                mode_55d6: d6,
                de8: true,
                bus_88: bus,
                a5e,
                abb,
                has_22b8: display,
            });
            for (op, start) in [(0x202, 24), (0x205, 16)] {
                let mut b = vec![0x7c; start + 16];
                b[..4].copy_from_slice(&0x600u32.to_le_bytes());
                assert_eq!(
                    server.dispatch_control_params(None, 0, 0, op, &mut b),
                    NvStatus::OK
                );
                let word = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
                assert_eq!(word(4), 0x2f | mode | high);
                assert_eq!((word(8), word(12)), (13, 1));
                assert!(b[16..start].iter().all(|x| *x == 0x7c));
                assert_eq!(
                    (
                        word(start),
                        word(start + 4),
                        word(start + 8),
                        word(start + 12)
                    ),
                    (0x41, 0x1234, 29, u32::MAX)
                );
            }
        }
    }
}
