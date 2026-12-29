//! Blackwell2 rows. The captured GB202 row belongs to chip `0x1b2`, whatever
//! its PCI device ID: the RTX 5090 D (`10de:2b87`) answers the per-row
//! controls exactly as the RTX 5090 does. A GB203 card is a different die
//! with no capture and gets none of those values (issue #203). CPU tests only.
use nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621;
use nv_win_abi::NvStatus;
use nv_win_core::gpu::chip_arch::{ArchFamily, BootId};
use nv_win_core::gpu::gsp_rpc::GspAbiVersion;
use nv_win_core::gpu::ProbedIdentity;
use nv_win_core::rmapi::controls::dispatch_rm_control;
use nv_win_core::rmapi::reported::{Reported, REQUESTS};
use nv_win_core::rmapi::{fill_umdriver_private, native_preemption, RmServer};
use nv_win_core::settings::PreemptionSettings;

const GB202: u32 = 0x1b2;
const GB203: u32 = 0x1b3;
const GB205: u32 = 0x1b5;

fn blackwell2(chip_id: u32, pci_device_id: u16) -> ProbedIdentity {
    let boot42 = (chip_id << 20) | (0xa << 16) | (0x1 << 12);
    ProbedIdentity {
        boot0: 0,
        boot42,
        boot_id: BootId::decode(0, boot42),
        arch_family: ArchFamily::Blackwell2,
        gsp_abi: GspAbiVersion::R620,
        gsp_firmware: Some("gsp_ga10x.bin"),
        pci_device_id,
        pci_subsys_id: 0x1761_19da,
    }
}

fn rd32(b: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(b[offset..offset + 4].try_into().unwrap())
}

fn rd64(b: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(b[offset..offset + 8].try_into().unwrap())
}

#[test]
fn bar0_clocks_and_power_do_not_depend_on_the_pci_device_id() {
    for (chip_id, device) in [(GB202, 0x2b85), (GB202, 0x2b87)] {
        let identity = Some(blackwell2(chip_id, device));

        // NV2080_CTRL_CMD_BUS_GET_PCI_BAR_INFO: BAR0 is 64 MiB.
        let mut bars = [0u8; 200];
        assert_eq!(
            dispatch_rm_control(identity, 0x2080_1803, &mut bars),
            NvStatus::OK
        );
        assert_eq!(rd32(&bars, 0x00), 4, "{device:#x}");
        assert_eq!(rd32(&bars, 0x0c), 64, "{device:#x}");
        assert_eq!(rd64(&bars, 0x10), 64 << 20, "{device:#x}");

        // NV2080_CTRL_CMD_CLK_GET_INFO and CLK_GET_PSTATES2_INFO.
        for command in [0x2080_1002, 0x2080_1005] {
            let mut clocks = [0u8; 16];
            assert_eq!(
                dispatch_rm_control(identity, command, &mut clocks),
                NvStatus::OK
            );
            assert_eq!(rd32(&clocks, 0x00), 3, "{device:#x} {command:#x}");
            assert_eq!(rd32(&clocks, 0x04), 2_407_000, "{device:#x} {command:#x}");
            assert_eq!(rd32(&clocks, 0x08), 14_000_000, "{device:#x} {command:#x}");
            assert_eq!(rd32(&clocks, 0x0c), 0, "{device:#x} {command:#x}");
        }

        // NV2080_CTRL_CMD_PMGR_PWR_MONITOR_GET_STATUS and PWR_POLICY_LIMIT_GET.
        for command in [0x2080_2604, 0x2080_2612] {
            let mut power = [0u8; 16];
            assert_eq!(
                dispatch_rm_control(identity, command, &mut power),
                NvStatus::OK
            );
            assert_eq!(rd32(&power, 0x00), 42_000, "{device:#x} {command:#x}");
            assert_eq!(rd32(&power, 0x04), 575_000, "{device:#x} {command:#x}");
            assert_eq!(rd32(&power, 0x08), 575_000, "{device:#x} {command:#x}");
            assert_eq!(rd32(&power, 0x0c), 0, "{device:#x} {command:#x}");
        }
    }
}

#[test]
fn gb203_does_not_answer_with_the_gb202_clocks_and_power() {
    let identity = Some(blackwell2(GB203, 0x2c02));
    // BAR0 is 64 MiB on both measured Blackwell2 dies; kept for the family.
    let mut bars = [0u8; 200];
    assert_eq!(
        dispatch_rm_control(identity, 0x2080_1803, &mut bars),
        NvStatus::OK
    );
    assert_eq!(rd32(&bars, 0x0c), 64);
    assert_eq!(rd64(&bars, 0x28), 0, "BAR1 size is not the 5090's 32 GiB");
    for command in [0x2080_1002, 0x2080_1005, 0x2080_2604, 0x2080_2612] {
        let mut reply = [0u8; 16];
        assert_eq!(
            dispatch_rm_control(identity, command, &mut reply),
            NvStatus::OK
        );
        assert_eq!(rd32(&reply, 0x04), 0, "{command:#x}");
        assert_eq!(rd32(&reply, 0x08), 0, "{command:#x}");
    }
}

/// The `UMDRIVERPRIVATE` ranges the GSP compatibility profile writes: bus type
/// and width, the cache and GR summary words, and the HOST/FB/FIFO/GR
/// capability tables at `+0x124..+0x143` (bit 23 of `+0x128` included).
const GSP_COMPAT_RANGES: [core::ops::Range<usize>; 5] = [
    0x20..0x28,
    0x78..0x7c,
    0x94..0xa8,
    0xfc..0x104,
    0x124..0x143,
];

#[test]
fn gsp_compat_profile_is_not_applied_to_blackwell2() {
    let private = |chip_id, device| {
        let mut out = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
        fill_umdriver_private(Some(blackwell2(chip_id, device)), 0, 0x0100, &mut out).unwrap();
        out
    };

    // GB205 starts live and has no capture behind these bytes: they stay as
    // the common serializer leaves them, which is zero.
    let gb205 = private(GB205, 0x2f04);
    for range in GSP_COMPAT_RANGES {
        assert!(
            gb205[range.clone()].iter().all(|&b| b == 0),
            "GB205 {range:#x?}: {:02x?}",
            &gb205[range.clone()]
        );
    }
    assert_eq!(rd32(&gb205, 0x128), 0);

    // GB202 keeps its captured tables whatever the PCI device ID.
    let rtx5090 = private(GB202, 0x2b85);
    let rtx5090d = private(GB202, 0x2b87);
    for range in GSP_COMPAT_RANGES {
        assert_eq!(
            rtx5090[range.clone()],
            rtx5090d[range.clone()],
            "{range:#x?}"
        );
    }
    assert_eq!(rd32(&rtx5090d, 0x128), 0x2006_1081);
}

/// The paging and semaphore callbacks refuse a chip without these two bits, and
/// a refused FlushTlb is bugcheck 0x10E. Stock compares the architecture there,
/// so a chip without a capture gets them too. The preemption bits stay with the
/// captured GB202 and GB203.
#[test]
fn architecture_bits_reach_every_chip_and_preemption_stays_on_captured_chips() {
    let settings = PreemptionSettings::from_bytes(10, 26300, [1, 1, 0, 1, 0, 0]);
    let gb202 = native_preemption(blackwell2(GB202, 0x2b85), settings);
    assert!(gb202.architecture_1b0 && gb202.wide_signal);
    assert_ne!(gb202.bits, 0);
    let gb203 = native_preemption(blackwell2(GB203, 0x2c05), settings);
    assert_eq!(gb203, gb202);
    for (chip_id, device) in [(GB205, 0x2f04), (0x1b6, 0x2d04), (0x1b7, 0x2d83)] {
        let caps = native_preemption(blackwell2(chip_id, device), settings);
        assert!(caps.architecture_1b0, "{chip_id:#x}");
        assert!(caps.wide_signal, "{chip_id:#x}");
        assert_eq!(caps.bits, 0, "{chip_id:#x}");
    }
}

/// Replies of an RTX 5070 Ti (GB203), as the words of its 621.47 private reply.
fn report_rtx5070ti(reported: &mut Reported, skip: Option<u32>) {
    let list = |bytes: &mut [u8], entries: &[(u32, u32)]| {
        for &(index, value) in entries {
            let at = index as usize * 8;
            bytes[at..at + 4].copy_from_slice(&index.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    };
    for (command, size) in REQUESTS {
        if skip == Some(command) {
            continue;
        }
        let mut reply = vec![0u8; size];
        Reported::prepare(command, &mut reply);
        match command {
            0x2080_0a2a => list(
                &mut reply,
                &[
                    (0x07, 6),
                    (0x08, 70),
                    (0x09, 35),
                    (0x1d, 0x2300),
                    (0x22, 70),
                ],
            ),
            0x2080_0a1f => reply[..23].copy_from_slice(&RTX5070TI_GR_CAPS),
            0x2080_0a26 => {
                let words = [0x6fu32, 0x3e, 0x3f, 0x3f, 0x3f, 0, 0x3f, 0x3f];
                for (slot, value) in reply.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                    slot.copy_from_slice(&value.to_le_bytes());
                }
            }
            0x2080_0a32 => {
                reply[0x40..0x44].copy_from_slice(&0x000f_0c00u32.to_le_bytes());
                reply[0x44..0x48].copy_from_slice(&0x1000u32.to_le_bytes());
            }
            0x2080_1303 => list(
                &mut reply[4..],
                &[
                    (0x05, 0x4_0000),
                    (0x07, 0xfe_bc00),
                    (0x09, 0xfc_afc0),
                    (0x0b, 256),
                    (0x1b, 48 << 20),
                ],
            ),
            0x2080_1823 => list(&mut reply[4..], &[(0x03, 0x45_7905), (0x0f, 5), (0x18, 9)]),
            other => panic!("{other:#x}"),
        }
        reported.learn(command, &reply);
    }
}

const RTX5070TI_GR_CAPS: [u8; 23] = [
    0xb0, 0x62, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0x10, 1, 8, 0, 0x10, 0x10, 0, 0, 0, 4, 0, 0,
];

#[test]
fn gb203_reports_the_units_its_firmware_names() {
    let identity = Some(blackwell2(GB203, 0x2c05));
    let mut server = Box::new(RmServer::new());
    let private = |server: &RmServer, identity| {
        let mut out = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
        server.write_private(identity, 1, &mut out).unwrap();
        out
    };
    let gr = |index: usize| 0x1eb + index * 8 + 4;
    let fb = |index: usize| 0x11ab + index * 8 + 4;
    let bus = |index: usize| 0x13d3 + index * 8 + 4;

    // One refused request, and none of the replies counts: no shader units, and
    // no words of the 5090 either.
    report_rtx5070ti(&mut server.reported, Some(0x2080_0a26));
    assert!(!server.reported.finish());
    let out = private(&server, identity);
    for at in [gr(7), gr(8), fb(7), fb(0x0b), fb(0x1b), 0x24, 0xfc] {
        assert_eq!(rd32(&out, at), 0, "{at:#x}");
    }

    report_rtx5070ti(&mut server.reported, None);
    assert!(server.reported.finish());
    server.set_gpu_id(0x0300);
    server.set_vram_total(16 << 30);
    let out = private(&server, identity);
    for (at, value) in [
        (gr(7), 6),
        (gr(8), 70),
        (gr(9), 35),
        (gr(0x1d), 0x2300),
        (gr(0x22), 70),
        (fb(0x05), 0x4_0000),
        (fb(0x0a), 0xfc_afc0),
        (fb(0x0b), 256),
        (fb(0x1d), 0x4_0000),
        (fb(0x20), 0xfe_4f00),
        (bus(0x00), 3),
        (bus(0x03), 0x45_7905),
        (bus(0x0b), 5),
        (bus(0x0f), 3),
        (0xb96c, 4),
        (bus(0x32), 32),
        (0x24, 256),
        (0xfc, 0xc000),
        (0x18bb, 0x6f),
        (0x18db, 0x3e),
        (0x18df, 0x3f),
        (0x1adb, 0),
        (0x1aeb, 5),
        (0x1aef, 6),
        (0x6fc3, 0x000f_0c00),
        (0x6fc7, 0x1000),
        (0xccd4, 1),
        (0xccd8, 1),
    ] {
        assert_eq!(rd32(&out, at), value, "{at:#x}");
    }
    assert_eq!(out[0x12c..0x143], RTX5070TI_GR_CAPS);

    // The local controls name the same units.
    let mut units = [0u8; 528];
    units[..4].copy_from_slice(&1u32.to_le_bytes());
    units[4..8].copy_from_slice(&8u32.to_le_bytes());
    server.fill_gr_info(identity, &mut units[4..12]);
    assert_eq!(rd32(&units, 8), 70);

    // A GB202 keeps its capture, whatever is stored here.
    let gb202 = private(&server, Some(blackwell2(GB202, 0x2b85)));
    assert_eq!(rd32(&gb202, gr(8)), 170);
    assert_eq!(rd32(&gb202, 0x24), 512);

    server.reported.forget();
    report_rtx5070ti(&mut server.reported, Some(0x2080_0a2a));
    assert!(!server.reported.finish());
}
