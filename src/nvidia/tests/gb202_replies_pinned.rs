//! Issue #203. The replies the host builds for GB202 (RTX 5090, chip `0x1b2`,
//! and the missing identity of the offline RM server) are stock captures and
//! must not move when other chips are taken off them. This test pins them by
//! digest: the three `UMDRIVERPRIVATE` layouts, and every control the
//! stateless dispatcher answers, swept over the whole command space of the
//! classes it knows with six buffer sizes.
//!
//! The digests were produced by this same file on the commit before the
//! change (main abe030c) and are identical after it. A digest that moves means
//! a GB202 reply byte or status changed.
//!
//! The control digest was moved on purpose:
//! - By the second batch of host answers (#293): client control `0x274` (UUID
//!   lookup) is answered where it was not supported, and the NVLink caps reply
//!   `0x20803001` carries the stock version codes.
//! - By the stock two-pass `NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2`
//!   (`0x20800513`, 1,432 B) executor: non-1,432-byte requests now return
//!   `NV_ERR_INVALID_PARAM_STRUCT` (`0x3a`) untouched instead of writing `38`
//!   at `+0x04` and returning `NV_OK`. No other command in the sweep changed.
//! - By adding `NV0000_CTRL_CMD_GPU_GET_SVM_SIZE` (`0x00000240`, 8 B),
//!   `NV0080_CTRL_CMD_GR_GET_INFO_V2` (`0x00801110`, 488/528 B), and
//!   `NV2080_CTRL_CMD_GR_GET_INFO_V2` (`0x20801228`, 488/528 B): requests at
//!   the six non-matching sweep sizes now return `NV_ERR_INVALID_PARAM_STRUCT`
//!   (`0x3a`) untouched instead of `NV_ERR_NOT_SUPPORTED`. No other command
//!   in the sweep changed.
//!
//! The second half checks the other direction: chips that are not GB202 do
//! not receive the GB202 values.
use nv_win_abi::wddm::{
    UMDRIVERPRIVATE_COMPACT_SIZE, UMDRIVERPRIVATE_SIZE_582, UMDRIVERPRIVATE_SIZE_621,
};
use nv_win_abi::NvStatus;
use nv_win_core::gpu::chip_arch::{ArchFamily, BootId};
use nv_win_core::gpu::gsp_rpc::GspAbiVersion;
use nv_win_core::gpu::ProbedIdentity;
use nv_win_core::rmapi::controls::dispatch_rm_control;
use nv_win_core::rmapi::fill_umdriver_private;

fn identity(chip_id: u32, pci_device_id: u16, pci_subsys_id: u32) -> ProbedIdentity {
    let boot42 = (chip_id << 20) | (0xa << 16) | (0x1 << 12);
    let boot_id = BootId::decode(0, boot42);
    ProbedIdentity {
        boot0: 0,
        boot42,
        boot_id,
        arch_family: boot_id.arch_family().expect("known architecture"),
        gsp_abi: GspAbiVersion::R620,
        gsp_firmware: Some("gsp_ga10x.bin"),
        pci_device_id,
        pci_subsys_id,
    }
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn request(size: usize) -> Vec<u8> {
    // A count that fits every indexed layout, followed by (index, 0) pairs.
    let mut buf = vec![0u8; size];
    let pairs = (size.saturating_sub(4)) / 8;
    if size >= 4 {
        buf[0..4].copy_from_slice(&(pairs as u32).to_le_bytes());
    }
    for i in 0..pairs {
        buf[4 + i * 8..8 + i * 8].copy_from_slice(&(i as u32).to_le_bytes());
    }
    buf
}

const SIZES: [usize; 6] = [16, 48, 200, 0x1a4, 0x404, 0x608];
const CLASSES: [u32; 7] = [0x0000, 0x0080, 0x0090, 0x00fe, 0x2080, 0x90f1, 0xa0bc];

fn control_digest(id: Option<ProbedIdentity>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for class in CLASSES {
        for low in 0..=0xffffu32 {
            let command = (class << 16) | low;
            for size in SIZES {
                let mut buf = request(size);
                let status = dispatch_rm_control(id, command, &mut buf);
                if status == NvStatus::NOT_SUPPORTED && buf == request(size) {
                    continue;
                }
                fnv(&mut hash, &command.to_le_bytes());
                fnv(&mut hash, &status.0.to_le_bytes());
                fnv(&mut hash, &buf);
            }
        }
    }
    hash
}

fn private(id: Option<ProbedIdentity>, size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size];
    fill_umdriver_private(id, 1, 0x0100, &mut out).unwrap();
    out
}

fn private_digest(id: Option<ProbedIdentity>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for size in [
        UMDRIVERPRIVATE_SIZE_621,
        UMDRIVERPRIVATE_SIZE_582,
        UMDRIVERPRIVATE_COMPACT_SIZE,
    ] {
        fnv(&mut hash, &private(id, size));
    }
    hash
}

const GB202_CONTROL_DIGEST: u64 = 0x6a33_0860_8849_660a;
const GB202_PRIVATE_DIGEST: u64 = 0x5df3_78ee_388b_0e63;

#[test]
fn gb202_replies_are_the_captured_bytes() {
    for (name, id) in [
        ("missing identity", None),
        ("RTX 5090", Some(identity(0x1b2, 0x2b85, 0x1761_19da))),
        ("GB202 without PCI header", Some(identity(0x1b2, 0, 0))),
    ] {
        assert_eq!(control_digest(id), GB202_CONTROL_DIGEST, "{name}");
        assert_eq!(private_digest(id), GB202_PRIVATE_DIGEST, "{name}");
    }
}

fn rd32(b: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(b[offset..offset + 4].try_into().unwrap())
}

fn rd64(b: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(b[offset..offset + 8].try_into().unwrap())
}

fn control<const N: usize>(id: Option<ProbedIdentity>, command: u32, mut buf: [u8; N]) -> [u8; N] {
    assert_eq!(dispatch_rm_control(id, command, &mut buf), NvStatus::OK);
    buf
}

/// Data words of a `count + (index, data)` control for the given indices.
fn indexed<const K: usize>(id: Option<ProbedIdentity>, command: u32, idx: [u32; K]) -> [u32; K] {
    let mut buf = [0u8; 0x1a4];
    buf[0..4].copy_from_slice(&(K as u32).to_le_bytes());
    for (i, v) in idx.into_iter().enumerate() {
        buf[4 + i * 8..8 + i * 8].copy_from_slice(&v.to_le_bytes());
    }
    let reply = control(id, command, buf);
    core::array::from_fn(|i| rd32(&reply, 8 + i * 8))
}

const GR_GET_INFO_V2: u32 = 0x2080_1227;
const FB_CACHE: usize = 0x11ab;
const BUS_CACHE: usize = 0x13d3;
const GR_CACHE: usize = 0x01eb;

fn cached(blob: &[u8], table: usize, idx: u32) -> u32 {
    let off = table + idx as usize * 8;
    assert_eq!(rd32(blob, off), idx);
    rd32(blob, off + 4)
}

/// The captured values themselves, so the negative checks below compare
/// against what GB202 really returns and not against a constant in this file.
#[test]
fn the_values_under_test_are_the_ones_gb202_returns() {
    let blob = private(None, UMDRIVERPRIVATE_SIZE_621);
    assert_eq!(rd32(&blob, 0x00a8), 2_407_000);
    assert_eq!(rd32(&blob, 0x1893), 0x9004);
    assert_eq!(rd64(&blob, 0xb968), 32_607 << 20);
    assert_eq!(cached(&blob, FB_CACHE, 0x0d), 0x15);
    assert_eq!(cached(&blob, FB_CACHE, 0x19), 8);
    assert_eq!(cached(&blob, FB_CACHE, 0x1b), 96 << 20);
    assert_eq!(cached(&blob, FB_CACHE, 0x22), 16);
    assert_eq!(cached(&blob, BUS_CACHE, 0x03), 0x0045_7905);
    assert_eq!(cached(&blob, GR_CACHE, 0x14), 12);
    assert_eq!(cached(&blob, GR_CACHE, 0x15), 8);
    assert_eq!(cached(&blob, GR_CACHE, 0x22), 170);
    assert_ne!(rd32(&blob, 0x6fcb), 0, "ZCULL slot 0");
    assert_eq!(rd32(&blob, 0xb998), 140, "class count");
}

/// GB203 (RTX 5080 / 5070 Ti), GB205 (RTX 5070) and GB207 start live and have
/// no capture: nothing of the RTX 5090 is reported for them.
#[test]
fn unmeasured_blackwell2_dies_get_no_gb202_value() {
    for (chip, device) in [(0x1b3, 0x2c02u16), (0x1b5, 0x2f04), (0x1b7, 0), (0x1b3, 0)] {
        let id = Some(identity(chip, device, 0));
        let what = format!("chip {chip:#x} device {device:#x}");

        let name = control(id, 0x2080_0110, [0u8; 68]);
        assert!(!name.windows(4).any(|w| w == b"5090"), "{what}");
        let pci = control(id, 0x2080_1801, [0u8; 16]);
        assert_eq!(
            rd32(&pci, 0x00),
            (u32::from(device) << 16) | 0x10de,
            "{what}"
        );
        assert_eq!(rd32(&pci, 0x04), 0, "{what}: subsystem");

        // SM count, TPC count, lanes, litter counts: not reported.
        assert_eq!(
            indexed(
                id,
                GR_GET_INFO_V2,
                [0x07, 0x08, 0x09, 0x14, 0x15, 0x17, 0x19, 0x1d, 0x22, 0x23]
            ),
            [0; 10],
            "{what}"
        );
        // Family values stay.
        assert_eq!(
            indexed(id, GR_GET_INFO_V2, [0x0c, 0x0d]),
            [0x0a04, 48],
            "{what}"
        );

        for command in [0x2080_1002u32, 0x2080_1005] {
            let clocks = control(id, command, [0u8; 12]);
            assert_eq!([rd32(&clocks, 4), rd32(&clocks, 8)], [0, 0], "{what}");
        }
        for command in [0x2080_2604u32, 0x2080_2612] {
            let power = control(id, command, [0u8; 12]);
            assert_eq!([rd32(&power, 0), rd32(&power, 4)], [0, 0], "{what}");
        }
        let mut zcull = [0u8; 40];
        assert_eq!(
            dispatch_rm_control(id, 0x2080_1206, &mut zcull),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(zcull, [0u8; 40], "{what}");
        let mut gpc = [0u8; 8];
        assert_eq!(dispatch_rm_control(id, 0x2080_1213, &mut gpc), NvStatus::OK);
        assert_eq!(rd32(&gpc, 4), 0, "{what}: TPC mask of GPC 0");
        let boost = control(id, 0x2080_2080, {
            let mut b = [0u8; 16];
            b[0..4].copy_from_slice(&0x400u32.to_le_bytes());
            b
        });
        assert_eq!(rd32(&boost, 8), 0, "{what}");

        let blob = private(id, UMDRIVERPRIVATE_SIZE_621);
        assert_eq!(&blob[0x00a8..0x00b4], &[0u8; 12], "{what}: clocks");
        assert_eq!(rd64(&blob, 0xb968), 0, "{what}: local memory");
        for idx in 0..69 {
            assert_eq!(cached(&blob, FB_CACHE, idx), 0, "{what}: FB {idx:#x}");
        }
        for idx in (0..52).filter(|i| ![0x00, 0x0d, 0x0f, 0x32].contains(i)) {
            assert_eq!(cached(&blob, BUS_CACHE, idx), 0, "{what}: BUS {idx:#x}");
        }
        for idx in [
            0x07, 0x08, 0x09, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1d, 0x22, 0x23,
        ] {
            assert_eq!(cached(&blob, GR_CACHE, idx), 0, "{what}: GR {idx:#x}");
        }
        assert!(
            !blob[0xccf8..0xcd78]
                .windows(8)
                .any(|w| w == b"5\x000\x009\x000\x00"),
            "{what}"
        );
        assert!(!blob[0xcd78..0xcd98].starts_with(b"GB202"), "{what}");
        // The class IDs and the shader ISA are the family's.
        assert_eq!(rd32(&blob, 0xb998), 140, "{what}");
        assert_eq!(rd32(&blob, 0x1893), 0x9004, "{what}");
    }
}

/// GB206 has an observed row (retail RTX 5060 under stock 621.47, #141 / #142).
#[test]
fn gb206_reports_the_observed_rtx_5060() {
    let id = Some(identity(0x1b6, 0x2d05, 0));
    let name = control(id, 0x2080_0110, [0u8; 68]);
    assert!(name[4..].starts_with(b"NVIDIA GeForce RTX 5060\0"));
    let short = control(id, 0x2080_0111, [0u8; 64]);
    assert!(short.starts_with(b"GB206-A\0"));
    let pci = control(id, 0x2080_1801, [0u8; 16]);
    assert_eq!(rd32(&pci, 0x00), 0x2d05_10de);
    assert_eq!(
        indexed(id, GR_GET_INFO_V2, [0x08, 0x0c, 0x14, 0x1d, 0x22]),
        [30, 0x0a04, 0, 3840, 30]
    );
    let bars = control(id, 0x2080_1803, [0u8; 200]);
    assert_eq!(
        [rd32(&bars, 0x0c), rd32(&bars, 0x24), rd32(&bars, 0x3c)],
        [64, 8192, 32]
    );
    let clocks = control(id, 0x2080_1002, [0u8; 12]);
    assert_eq!(
        [rd32(&clocks, 4), rd32(&clocks, 8)],
        [2_550_000, 14_001_000]
    );
    let power = control(id, 0x2080_2612, [0u8; 12]);
    assert_eq!(
        [rd32(&power, 0), rd32(&power, 4), rd32(&power, 8)],
        [27_900, 145_000, 145_000]
    );

    let blob = private(id, UMDRIVERPRIVATE_SIZE_621);
    assert_eq!(rd64(&blob, 0xb968), 8 << 30);
    assert_eq!(cached(&blob, FB_CACHE, 0x07), 8 << 20);
    assert_eq!(cached(&blob, FB_CACHE, 0x0b), 128);
    assert_eq!(cached(&blob, GR_CACHE, 0x22), 30);
    assert_eq!(
        [rd32(&blob, 0xa8), rd32(&blob, 0xac), rd32(&blob, 0xb0)],
        [2_550_000, 14_001_000, 0]
    );
}

/// Pascal, Maxwell, Blackwell1 and Rubin used to fall through to the RTX 5090
/// device ID, class list, shader ISA, RAM type and L2 size.
#[test]
fn other_families_do_not_fall_through_to_gb202() {
    for chip in [0x132u32, 0x124, 0x1a0, 0x1c0] {
        let boot42 = (chip << 20) | (0xa << 16) | (0x1 << 12);
        let boot_id = BootId::decode(0, boot42);
        let Some(family) = boot_id.arch_family() else {
            continue;
        };
        assert!(matches!(
            family,
            ArchFamily::Pascal | ArchFamily::Maxwell2 | ArchFamily::Blackwell1 | ArchFamily::Rubin
        ));
        let id = Some(identity(chip, 0, 0));
        let blob = private(id, UMDRIVERPRIVATE_SIZE_621);
        let what = format!("{family:?}");
        let device = rd32(&blob, nv_win_abi::wddm::UMDRIVERPRIVATE_OFF_PCI_DEV_ID);
        assert_ne!(device, 0x2b85, "{what}");
        assert_ne!(device, 0, "{what}: the row's representative");
        assert_eq!(
            rd32(&blob, nv_win_abi::wddm::UMDRIVERPRIVATE_OFF_PCI_SUBSYS_ID),
            0,
            "{what}"
        );
        assert_eq!(rd32(&blob, 0xb998), 3, "{what}: class count");
        assert_eq!(rd32(&blob, 0x1893), 0, "{what}: shader ISA");
        assert_eq!(cached(&blob, FB_CACHE, 0x0d), 0, "{what}: RAM type");
        assert_eq!(cached(&blob, FB_CACHE, 0x19), 0, "{what}: FBP count");
        assert_eq!(cached(&blob, FB_CACHE, 0x1b), 0, "{what}: L2 size");
        assert_eq!(cached(&blob, FB_CACHE, 0x22), 0, "{what}: LTC count");
        assert_eq!(
            cached(&blob, BUS_CACHE, 0x03),
            0,
            "{what}: PCIe capability word"
        );
        assert_eq!(cached(&blob, GR_CACHE, 0x0c), 0, "{what}: SM version");
        assert_eq!(cached(&blob, GR_CACHE, 0x14), 0, "{what}: litter GPCs");
        assert_eq!(&blob[0x00a8..0x00b4], &[0u8; 12], "{what}: clocks");
    }
}

/// A started adapter knows its framebuffer length from its own firmware. A
/// chip that is not GB202 reports that; GB202 keeps the captured bytes.
#[test]
fn firmware_framebuffer_length_replaces_the_row_on_other_chips_only() {
    use nv_win_core::rmapi::RmServer;
    const SIXTEEN_GIB: u64 = 16 << 30;

    let mut server = RmServer::new();
    let gb203 = Some(identity(0x1b3, 0x2c02, 0));
    let mut before = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(gb203, 1, &mut before).unwrap();
    assert_eq!(rd64(&before, 0xb968), 0, "nothing reported yet");

    server.set_vram_total(SIXTEEN_GIB);
    let mut after = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(gb203, 1, &mut after).unwrap();
    assert_eq!(rd64(&after, 0xb968), SIXTEEN_GIB);
    assert_eq!(rd64(&after, 0xb970), SIXTEEN_GIB);
    assert_eq!(rd32(&after, 0xbcc4), 0, "low dword of 16 GiB");
    assert_eq!(cached(&after, FB_CACHE, 0x07), 16 << 20);
    assert_eq!(cached(&after, FB_CACHE, 0x08), 16 << 20);
    assert_eq!(
        cached(&after, FB_CACHE, 0x19),
        0,
        "FBP count stays unreported"
    );

    // The older full layout carries the same cached table at the same place.
    let mut older_before = vec![0u8; UMDRIVERPRIVATE_SIZE_582];
    RmServer::new()
        .write_private(gb203, 1, &mut older_before)
        .unwrap();
    let mut older = vec![0u8; UMDRIVERPRIVATE_SIZE_582];
    server.write_private(gb203, 1, &mut older).unwrap();
    assert_eq!(cached(&older_before, FB_CACHE, 0x07), 0);
    assert_eq!(cached(&older, FB_CACHE, 0x07), 16 << 20);
    assert_eq!(cached(&older, FB_CACHE, 0x08), 16 << 20);
    assert_eq!(cached(&older, FB_CACHE, 0x19), 0);

    let rtx5090 = Some(identity(0x1b2, 0x2b85, 0x1761_19da));
    let mut fresh = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    RmServer::new()
        .write_private(rtx5090, 1, &mut fresh)
        .unwrap();
    let mut reported = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(rtx5090, 1, &mut reported).unwrap();
    assert_eq!(fresh, reported, "GB202 bytes do not follow set_vram_total");
}

/// Stock fills the ZCULL slot from the chip's own `0x2080_1206` reply. A chip
/// that is not GB202 gets the reply its firmware gave at start. Before that
/// reply exists the slot holds the GB202 capture as a placeholder, because
/// zero alignment words make the user-mode driver divide by zero.
#[test]
fn zcull_slot_is_the_firmware_reply_on_other_chips_only() {
    use nv_win_core::rmapi::RmServer;
    const LIVE: [u32; 10] = [
        0x2a0, 0x20, 0x1500, 0xa00, 0xb0, 0xc0, 0x480, 0x10, 0x2a0, 0x40,
    ];
    let slot = |blob: &[u8]| -> [u32; 10] { core::array::from_fn(|i| rd32(blob, 0x6fcb + i * 4)) };

    let mut server = RmServer::new();
    let gb203 = Some(identity(0x1b3, 0x2c02, 0));
    let rtx5090 = Some(identity(0x1b2, 0x2b85, 0x1761_19da));
    let mut captured = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(rtx5090, 1, &mut captured).unwrap();

    let mut placeholder = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(gb203, 1, &mut placeholder).unwrap();
    assert_eq!(slot(&placeholder), slot(&captured));
    assert!(slot(&placeholder).iter().all(|&w| w != 0));

    server.set_zcull_info(Some(LIVE));
    let mut live = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(gb203, 1, &mut live).unwrap();
    assert_eq!(slot(&live), LIVE);

    let mut still = vec![0u8; UMDRIVERPRIVATE_SIZE_621];
    server.write_private(rtx5090, 1, &mut still).unwrap();
    assert_eq!(still, captured, "GB202 bytes do not follow set_zcull_info");
}
