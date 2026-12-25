//! Blackwell2 cards other than the RTX 5090 (`10de:2b85`) keep the replies
//! they had before the probed PCI ID was carried in the identity. Every
//! Blackwell2 identity uses the one GB202 spec row, so the RTX 5090 D
//! (`10de:2b87`) and a GB203 card must answer the per-row controls exactly as
//! the RTX 5090 does. CPU tests only; the expected values are the ones the
//! handlers returned for every Blackwell2 identity before the change.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::chip_arch::{ArchFamily, BootId};
use nv_win_core::gpu::gsp_rpc::GspAbiVersion;
use nv_win_core::gpu::ProbedIdentity;
use nv_win_core::rmapi::controls::dispatch_rm_control;

const GB202: u32 = 0x1b2;
const GB203: u32 = 0x1b3;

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
    for (chip_id, device) in [(GB202, 0x2b85), (GB202, 0x2b87), (GB203, 0x2c02)] {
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
