//! Device control 00800289h. The real paired guest uses a fresh Device,
//! simulated error cases here never issue malformed requests on hardware.
use super::*;
use controls::cmd::NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE as MODE;

#[test]
fn mode_never_leaves_host_rm() {
    for escape in [esc_id::RM_CONTROL, esc_id::RM_CONTROL_INLINE] {
        let mut request = [0; 32];
        request[8..12].copy_from_slice(&MODE.to_le_bytes());
        assert!(!gsp_pointer_controls::escape_forwards_flat(
            GspAbiVersion::R620,
            escape,
            &request
        ));
    }
}

#[test]
fn mode_no_gpu_leaves_both_words_intact() {
    let mut server = RmServer::new();
    let client = server.alloc_root(0).unwrap();
    let device = server.alloc_object(client, client, 0x1001, 0x80).unwrap();
    server.detach_gpu();
    let mut bytes = [0xa5; 8];
    assert_eq!(
        server.dispatch_control_params(None, client, device, MODE, &mut bytes),
        NvStatus(0x1f)
    );
    assert_eq!(bytes, [0xa5; 8]);
}

#[test]
fn mode_only_accepts_the_declared_size() {
    for n in (0..=16).filter(|n| *n != 8) {
        let mut bytes = [0x5a; 16];
        assert_eq!(
            controls::dispatch_rm_control(None, MODE, &mut bytes[..n]),
            NvStatus(0x3a),
            "size {n}"
        );
        assert_eq!(bytes, [0x5a; 16]);
    }
}

use super::virtualization::{Device, HostRoles, Hypervisor, Platform};
use crate::gpu::{startup::BootProbe, MmioAccess};
use nv_win_abi::Wire;

fn guest(leaves: &[(u32, &[u8; 12])], ebx: u32, eax: u32) -> Platform {
    let mut count = 0u32;
    let p = Platform::discover(|leaf| {
        count += 1;
        if leaf == 0x40000003 {
            return [0, ebx, 0, 0];
        }
        if leaf == 0x40000004 {
            return [eax, 0, 0, 0];
        }
        assert_eq!(leaf, 0x40000000 + 256 * (count - 1));
        let Some((_, vendor)) = leaves.iter().find(|(slot, _)| *slot == count - 1) else {
            return [0; 4];
        };
        let word = |i| u32::from_le_bytes(vendor[i..i + 4].try_into().unwrap());
        [0, word(0), word(4), word(8)]
    });
    assert_eq!(
        count,
        if p.hypervisor == Some(Hypervisor::Microsoft) {
            18
        } else {
            16
        }
    );
    p
}

#[test]
fn platform_highest_recognized_leaf_and_fixed_feature_indices() {
    let m = b"Microsoft Hv";
    let k = b"KVMKVMKVM\0\0\0";
    let p = guest(&[(0, m), (1, k)], 0x1000, 0);
    assert_eq!((p.selector(), p.guest, p.microsoft_host), (3, true, false));
    assert_eq!(guest(&[(0, k), (15, b"VMwareVMware")], 0, 0).selector(), 1);
    assert_eq!(guest(&[(8, b"XenVMMXenVMM")], 0, 0).selector(), 0);
    assert_eq!(guest(&[], 0, 0), Platform::default());
    assert_eq!(Platform::default().selector(), 4);
    for (b, a, child, host) in [
        (1, 0, true, false),
        (0, 0, false, false),
        (0x1001, 0, false, true),
        (0x1000, 0x1000, false, false),
    ] {
        let p = guest(&[(15, m)], b, a);
        assert_eq!(
            (p.selector(), p.guest, p.microsoft_child, p.microsoft_host),
            (2, !host, child, host)
        );
    }
}

struct Boot(u32, u32);
impl MmioAccess for Boot {
    fn read32(&self, offset: u32) -> u32 {
        match offset {
            0 | 0xa00 => 0,
            4 => self.0 << 16,
            0x8f020 => self.1 << 12,
            _ => panic!("unexpected register {offset:x}"),
        }
    }
    fn write32(&mut self, _: u32, _: u32) {
        panic!("unexpected MMIO write")
    }
}

#[test]
fn classification_separates_function_pci_and_bar_selection() {
    let platform = guest(&[(1, b"KVMKVMKVM\0\0\0")], 0, 0);
    let boot = BootProbe::read(&Boot(0, 0));
    let forbidden = |_| panic!("unexpected PCI read");
    assert_eq!(
        Device::probe(boot, Platform::default(), &Boot(0, 0), forbidden),
        Ok(Device::default())
    );
    for f in [1, 2] {
        let gpu = Device::probe(boot, platform, &Boot(1, f), forbidden).unwrap();
        assert_eq!((gpu.mode(None), gpu.secondary_function), (0, true));
    }
    let no_token = |o| {
        assert_eq!(o, 0);
        None
    };
    assert_eq!(
        Device::probe(boot, platform, &Boot(0, 0), no_token)
            .unwrap()
            .mode(None),
        0
    );
    assert_eq!(
        Device::probe(boot, platform, &Boot(2, 0), no_token),
        Err(NvStatus(0x40))
    );
    let f = BootProbe::read(&Boot(2, 0));
    let gpu = Device::probe(f, platform, &Boot(2, 0), |o| {
        assert_eq!(o, 0);
        Some(0)
    })
    .unwrap();
    assert_eq!(
        (gpu.mode(None), gpu.pci_present, gpu.flag_5475),
        (2, true, true)
    );
    for (bar, other, wide, nonzero) in [
        (Some(4), None, true, false),
        (Some(0), Some(0), false, false),
        (None, Some(1), false, true),
        (Some(0), None, false, true),
    ] {
        let mut step = 0;
        let gpu = Device::probe(boot, platform, &Boot(0, 0), |off| {
            step += 1;
            match (step, off) {
                (1, 0) => Some(0),
                (2, 0x14) => bar,
                (3, 0x18) => other,
                _ => panic!("PCI order"),
            }
        })
        .unwrap();
        assert_eq!(step, if wide { 2 } else { 3 });
        assert_eq!(
            (gpu.mode(None), gpu.bar1_64, gpu.bar2_nonzero),
            (1, wide, nonzero)
        );
    }
}

#[test]
fn host_eligibility_and_guest_roles_have_separate_priority() {
    let mut roles = HostRoles {
        platform_override: true,
        enabled: false,
        eligible: true,
        role_aa9: true,
        role_aaa: true,
    };
    let mut d = Device::default();
    assert_eq!(d.mode(Some(roles)), 3);
    roles.role_aa9 = false;
    assert_eq!(d.mode(Some(roles)), 4);
    roles.eligible = false;
    assert_eq!(d.mode(Some(roles)), 0);
    roles.enabled = true;
    assert_eq!(d.mode(Some(roles)), 4);
    roles.platform_override = false;
    assert_eq!(d.mode(Some(roles)), 0);
    d.passthrough = true;
    assert_eq!(d.mode(Some(roles)), 1);
    d.function = true;
    assert_eq!(d.mode(Some(roles)), 2);
}

#[test]
fn device_mode_inline_preserves_tail_and_cannot_outlive_attachment() {
    let mut srv = RmServer::new();
    let client = srv.alloc_root(0).unwrap();
    let device = srv.alloc_object(client, client, 0x1001, 0x80).unwrap();
    let platform = guest(&[(0, b"Microsoft Hv"), (1, b"KVMKVMKVM\0\0\0")], 0, 0);
    let gpu = Device::probe(
        BootProbe::read(&Boot(0, 0)),
        platform,
        &Boot(0, 0),
        |off| match off {
            0 => Some(0x2b85_10de),
            0x14 => Some(4),
            _ => panic!(),
        },
    )
    .unwrap();
    srv.set_virtualization(gpu);
    const START: usize = RmControlInlineHeader::SIZE;
    for fill in [0, 0x5a, 0xa5, 0] {
        let mut bytes = [fill; START + 12];
        RmControlInlineHeader {
            h_client: client,
            h_object: device,
            cmd: MODE,
            params_size: 8,
            status: 7,
        }
        .encode(&mut bytes[..START])
        .unwrap();
        srv.handle_control_inline(None, &mut bytes).unwrap();
        assert_eq!(
            RmControlInlineHeader::decode(&bytes[..START])
                .unwrap()
                .status,
            0
        );
        assert_eq!(&bytes[START..START + 4], &1u32.to_le_bytes());
        assert_eq!(&bytes[START + 4..], &[fill; 8]);
    }
    let mut bytes = [0xa5; 8];
    assert_eq!(
        srv.dispatch_control_params(None, client, device + 1, MODE, &mut bytes),
        NvStatus::OBJECT_NOT_FOUND
    );
    assert_eq!(bytes, [0xa5; 8]);
    srv.detach_gpu();
    srv.set_virtualization(gpu);
    srv.attach_gpu();
    assert_eq!(
        srv.dispatch_control_params(None, client, device, MODE, &mut bytes),
        NvStatus(0x1f)
    );
    assert_eq!(bytes, [0xa5; 8]);
}

#[test]
fn stb_walk_is_separate_from_bdf_and_other_vendor_capabilities() {
    use crate::gpu::gsp_boot::request::PlatformRecord;
    let mut tag = PlatformRecord {
        selector: None,
        stb: 7,
    };
    tag.scan_stb(0, |_| panic!());
    assert_eq!(tag.words(), [4, 7]);
    let mut hits = 0;
    tag.scan_stb(0x40, |off| {
        hits += 1;
        assert_eq!(off, 0x40);
        Some(0x4001)
    });
    assert_eq!(hits, 1);
    assert_eq!(tag.stb, 7);
    tag.selector = Some(3);
    tag.scan_stb(0x40, |off| {
        Some(match off {
            0x40 => 0x5000_5009,
            0x44 => 0x0000_5032,
            0x50 => 0x6001,
            0x60 => 0x4200_0009,
            0x64 => 0xabcd_5354,
            _ => panic!(),
        })
    });
    assert_eq!(tag.words(), [3, 0xabcd]);
    tag.scan_stb(0x44, |off| match off {
        0x44 => Some(0x4200_5809),
        0x48 => Some(0x5354),
        _ => panic!(),
    });
    assert_eq!(tag.words(), [3, 0]);
}
