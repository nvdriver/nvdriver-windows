//! Stock 621.01 register order and independent policy / descriptor outputs.
//! The two samples can see different registers across firmware acquisition.
use nv_win_abi::{wddm::PciResourceBar, NvStatus};
use nv_win_core::gpu::{
    startup::{BootProbe, FirmwareInputs, FirmwarePolicy, PciIdentity, Role},
    GpuAdapter, MmioAccess,
};
use std::cell::RefCell;

const GB202: u32 = 0x1b2a1000;
const PCI: PciIdentity = PciIdentity {
    device: 0x2b85,
    subsystem: 0x1761,
};
const NORMAL: FirmwareInputs = FirmwareInputs {
    pci: PCI,
    adapter_type: 1,
    alternate: false,
    bypass_eligibility: false,
    platform_override: false,
    enable_gpu_firmware: None,
    enable_gpu_firmware_logs: None,
};

struct Script(RefCell<Vec<(u32, u32)>>);
impl Script {
    fn new(events: &[(u32, u32)]) -> Self {
        Self(RefCell::new(events.iter().rev().copied().collect()))
    }
    fn done(&self) {
        assert!(self.0.borrow().is_empty())
    }
}
impl MmioAccess for Script {
    fn read32(&self, offset: u32) -> u32 {
        let (expected, value) = self.0.borrow_mut().pop().expect("extra read");
        assert_eq!(offset, expected);
        value
    }
    fn write32(&mut self, _: u32, _: u32) {
        panic!("startup probe wrote a register")
    }
}
fn policy(inputs: FirmwareInputs, version: u32, mode: u32) -> FirmwarePolicy {
    let io = Script::new(&[(0xa00, version), (4, mode << 16)]);
    let result = inputs.evaluate(&io);
    io.done();
    result
}

#[test]
fn automatic_policy_respects_descriptor_flags_and_separate_logging() {
    assert_eq!(
        policy(NORMAL, GB202, 0),
        FirmwarePolicy {
            boot42: GB202,
            prepare: false,
            tolerate_missing: true,
            load_logs: false
        }
    );
    for alternate in [false, true] {
        for adapter_type in 0..=6 {
            let input = FirmwareInputs {
                alternate,
                adapter_type,
                ..NORMAL
            };
            let via_descriptor = alternate || matches!(adapter_type, 4 | 5);
            for a in 0..64 {
                let eligible = matches!(a, 0x18 | 0x1a..=0x3f) && via_descriptor;
                assert_eq!(policy(input, a << 24, 0).prepare, eligible);
                assert!(!policy(input, a << 24, 2).prepare);
            }
            assert!(!policy(input, 0x1bb00000, 0).prepare);
            assert!(
                !policy(
                    FirmwareInputs {
                        bypass_eligibility: true,
                        ..input
                    },
                    GB202,
                    0
                )
                .prepare
            );
        }
    }
    for logs in [0, 1, 2, 3, u32::MAX] {
        let p = policy(
            FirmwareInputs {
                enable_gpu_firmware: Some(1),
                enable_gpu_firmware_logs: Some(logs),
                ..NORMAL
            },
            GB202,
            2,
        );
        assert_eq!(
            p,
            FirmwarePolicy {
                boot42: GB202,
                prepare: true,
                tolerate_missing: false,
                load_logs: logs == 1
            }
        );
    }
}

#[test]
fn forced_mode_platform_and_subsystem_pair_are_separate_conditions() {
    let forced = FirmwareInputs {
        enable_gpu_firmware: Some(0x11),
        ..NORMAL
    };
    assert!(!policy(forced, 0x15000000, 0).prepare);
    assert!(
        policy(
            FirmwareInputs {
                bypass_eligibility: true,
                ..forced
            },
            0,
            0
        )
        .prepare
    );
    assert!(policy(forced, 0x1bb00000, 0).prepare);
    let platform = FirmwareInputs {
        platform_override: true,
        ..NORMAL
    };
    assert!(!policy(platform, 0x17000000, 0).prepare);
    assert_eq!(
        policy(platform, GB202, 2),
        FirmwarePolicy {
            boot42: GB202,
            prepare: true,
            tolerate_missing: false,
            load_logs: false
        }
    );
    assert!(
        !policy(
            FirmwareInputs {
                enable_gpu_firmware: Some(0),
                ..platform
            },
            GB202,
            2
        )
        .prepare
    );
    for (device, subsystem) in [
        (0x2bb5, 0x204e),
        (0x2bb5, 0x220b),
        (0x2bb9, 0x2091),
        (0x2bb9, 0x2092),
        (0x2c3a, 0x21f4),
    ] {
        let pci = PciIdentity { device, subsystem };
        let input = FirmwareInputs {
            pci,
            enable_gpu_firmware: Some(0x22),
            ..NORMAL
        };
        assert!(policy(input, GB202, 0).prepare);
        assert!(
            !policy(
                FirmwareInputs {
                    pci: PciIdentity {
                        device,
                        subsystem: 0
                    },
                    ..input
                },
                GB202,
                0
            )
            .prepare
        );
        assert!(!policy(FirmwareInputs { pci, ..NORMAL }, GB202, 0).prepare);
        assert!(!policy(input, 0x1a200000, 0).prepare);
    }
}

#[test]
fn function_precedes_loaded_client_and_only_mode_one_reads_the_second_register() {
    for v in 0..4 {
        for w in 0..4 {
            for version in [0x15000000, 0x16000000, GB202] {
                let events = [
                    (0, 0x19200000),
                    (0xa00, version),
                    (4, (v << 16) | 0x1f),
                    (0x8f020, w << 12),
                ];
                let io = Script::new(&events[..if v == 1 { 4 } else { 3 }]);
                let p = BootProbe::read(&io);
                io.done();
                assert_eq!(p.descriptor_id, 0);
                assert!(p.has_saved_id(42));
                assert!(!p.has_saved_id(0));
                for loaded in [false, true] {
                    let role = if v == 2 || v == 1 && w == 0 {
                        Role::Function
                    } else if loaded && version >= 0x16000000 {
                        Role::GspClient
                    } else {
                        Role::Default
                    };
                    assert_eq!(p.role(loaded), role);
                    assert_eq!(role.selector() as u32 + 1, role as u32);
                }
            }
        }
    }
}

#[test]
fn supplied_descriptors_do_not_read_ordinary_registers() {
    let io = Script::new(&[(0, 0x46544300)]);
    let simple = BootProbe::supplied(0x2b75, None);
    let mapped = BootProbe::supplied(0x2b75, Some(&io));
    io.done();
    assert_eq!(simple.boot0, 0x2b75);
    assert_eq!(mapped.boot0, 0x46544300);
    for p in [simple, mapped] {
        assert_eq!(p.boot42, 0);
        assert_eq!(p.descriptor_id, 0x2b75);
        assert!(!p.has_saved_id(0x2b75));
        assert_eq!(p.role(true), Role::Default);
    }
}

#[test]
fn real_header_offsets_and_fresh_constructor_sample_drive_adapter_probe() {
    let mut header = [0u8; 256];
    header[..4].copy_from_slice(&0x2b8510deu32.to_le_bytes());
    header[0x2c..0x30].copy_from_slice(&0x176119dau32.to_le_bytes());
    assert_eq!(PciIdentity::from_header(&header), PCI);
    let io = Script::new(&[
        (0xa00, GB202),
        (4, 0),
        (0, 0x19200000),
        (0xa00, GB202),
        (4, 0x10000),
        (0x8f020, 0),
    ]);
    let mut a = GpuAdapter::new_added();
    let bar = PciResourceBar {
        physical_address: 0x20000000,
        size: 0x1000000,
        ..Default::default()
    };
    let policy = NORMAL.evaluate(&io);
    assert!(!policy.prepare);
    a.start_with_pci(
        bar,
        Default::default(),
        Default::default(),
        &io,
        Some(&header),
    )
    .unwrap();
    io.done();
    assert_eq!(a.pci_device_id, PCI.device);
    assert_eq!(a.boot_probe.unwrap().role(false), Role::Function);
    assert_eq!(
        a.start_with_mmio(bar, Default::default(), &io),
        Err(NvStatus::STATE_IN_USE)
    );
    a.remove();
    assert!(a.boot_probe.is_none());
}
