//! R620 role-one fixtures. Synthetic addresses, no firmware or hardware.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::gsp_boot::{wpr::*, GspFwWprMeta, GSP_FW_WPR_META_MAGIC};

fn no_read() -> u64 {
    panic!("unexpected framebuffer query")
}

#[test]
fn native_sizing_resamples_usable_memory_and_wraps_before_the_base() {
    let mut config = WprConfig::default();
    assert_eq!(NON_WPR_BYTES, 0x135_0000);
    for (mb, expected) in [
        (0, 47),
        (1024, 48),
        (10240, 48),
        (10241, 49),
        (32768, 50),
        (32769, 51),
        (65536, 53),
    ] {
        assert_eq!(config.heap_size(|| mb << 20), expected << 20);
    }
    assert_eq!(config.heap_size(|| u64::MAX), 47 << 20);
    // 43,680 GiB * 96 KiB rounds to 4095 MiB. The next two
    // additions wrap the DWORD subtotal to 24 MiB.
    assert_eq!(config.heap_size(|| 43680 << 30), 46 << 20);
    config.one_gib = true;
    assert_eq!(config.heap_size(no_read), 48 << 20);
    config.extended_base = true;
    assert_eq!(config.heap_size(no_read), 177 << 20);
}

#[test]
fn overrides_write_back_and_configured_modes_suppress_sampling() {
    for (partitions, min, max) in [
        (Partitioning::Native, 37, 265),
        (
            Partitioning::SingleVm {
                adjustment_mb: -108,
            },
            64,
            1088,
        ),
        (
            Partitioning::Multiple {
                device_id: 0x2bb5,
                subsystem_id: 0x220b,
            },
            348,
            1088,
        ),
    ] {
        for (input, corrected) in [(1, min), (max, max), (u32::MAX, max)] {
            let mut cfg = WprConfig {
                heap_mb: input,
                partitions,
                ..Default::default()
            };
            assert_eq!(cfg.heap_size(no_read), u64::from(corrected) << 20);
            assert_eq!(cfg.heap_mb, corrected);
        }
    }
    for (adjustment_mb, mb) in [(i32::MIN, 64), (-55, 119), (0, 174), (i32::MAX, 1088)] {
        let mut cfg = WprConfig {
            partitions: Partitioning::SingleVm { adjustment_mb },
            ..Default::default()
        };
        assert_eq!(cfg.heap_size(no_read), mb << 20);
        assert_eq!(cfg.partitions.count(), 1);
    }
    for (device_id, subsystem_id, large) in [
        (0x2bb5, 0x204e, true),
        (0x2bb5, 0x220b, true),
        (0x2bb1, 0x204b, true),
        (0x2bb5, 0x204b, false),
    ] {
        let mut cfg = WprConfig {
            partitions: Partitioning::Multiple {
                device_id,
                subsystem_id,
            },
            ..Default::default()
        };
        assert_eq!(
            cfg.heap_size(no_read),
            if large { 0x55a0_0000 } else { 0x2450_0000 }
        );
        assert_eq!(cfg.partitions.count(), if large { 48 } else { 32 });
    }
}

#[test]
fn margin_updates_the_launch_descriptor_even_when_the_return_is_zero() {
    let mut meta = GspFwWprMeta::zeroed();
    meta.size_of_radix3_elf = 0x451234;
    let mut cfg = WprConfig {
        heap_mb: 2,
        ..Default::default()
    };
    let mut flags = 0x1007;
    assert_eq!(cfg.end_margin(None, 0x17ff, 0, &mut flags, no_read), 0);
    assert_eq!((flags, cfg.heap_mb), (0x1007, 2));
    assert_eq!(
        cfg.end_margin(Some(&meta), 0x17ff, 0, &mut flags, no_read),
        0
    );
    assert_eq!((flags, cfg.heap_mb), (0x1003, 37));
    let total = (47 << 20) + 0x451234 + 0x17ff + 0x135_0000;
    for n in 1..4 {
        assert_eq!(
            cfg.end_margin(Some(&meta), 0x17ff, n, &mut flags, no_read),
            u64::from(n) * total
        );
        assert_eq!(flags, 0x1007);
    }
    cfg.margin_mb = 0x8000_0000;
    assert_eq!(
        cfg.end_margin(Some(&meta), 0x17ff, 0, &mut flags, no_read),
        total
    );
    cfg.heap_mb = 0;
    cfg.margin_mb = 6;
    assert_eq!(
        cfg.end_margin(Some(&meta), 0x17ff, 0, &mut flags, no_read),
        0
    );
    assert_eq!(
        cfg.end_margin(Some(&meta), 0x17ff, 3, &mut flags, no_read),
        6 << 20
    );
    cfg.margin_mb |= 1 << 31;
    assert_eq!(
        cfg.end_margin(Some(&meta), 0x17ff, 0, &mut flags, no_read),
        6 << 20
    );
}

#[derive(Default)]
struct Trace(Vec<&'static str>);
impl Sources for Trace {
    fn bootloader(&mut self) -> u64 {
        self.0.push("loader");
        0x12345678000
    }
    fn radix3(&mut self) -> u64 {
        self.0.push("radix");
        0x44440000
    }
    fn signature(&mut self) -> Option<(u64, u64)> {
        self.0.push("signature");
        None
    }
    fn framebuffer_bytes(&mut self) -> u64 {
        self.0.push("framebuffer");
        32 << 30
    }
    fn crash_report(&mut self) -> Option<(u64, u32)> {
        self.0.push("crash");
        None
    }
}
const LOADER: Bootloader = Bootloader {
    bytes: 0x12345,
    code: 0x21,
    data: 0x42,
    manifest: 0x64,
};

#[test]
fn metadata_validates_before_accessing_sources_and_preserves_unowned_fields() {
    let mut meta = GspFwWprMeta::zeroed();
    meta.flags = 0xfb;
    meta.boot_count = 99;
    meta.sysmem_addr_of_signature = 0xabc;
    meta.size_of_crash_report = 777;
    let mut cfg = WprConfig {
        paging_config: 0xabcd4321,
        sriov_enabled: true,
        ..Default::default()
    };
    let before = meta;
    let mut trace = Trace::default();
    for (enabled, loader, err) in [
        (false, None, NvStatus::NOT_SUPPORTED),
        (true, None, NvStatus(0x40)),
        (
            true,
            Some(Bootloader { bytes: 0, ..LOADER }),
            NvStatus(0x40),
        ),
    ] {
        assert_eq!(
            cfg.populate(&mut meta, enabled, loader, 13, &mut trace),
            Err(err)
        );
        assert!(trace.0.is_empty());
        assert_eq!(meta, before);
    }
    cfg.populate(&mut meta, true, Some(LOADER), 13, &mut trace)
        .unwrap();
    assert_eq!(
        trace.0,
        ["loader", "radix", "signature", "framebuffer", "crash"]
    );
    assert_eq!(meta.sysmem_addr_of_signature, 0xabc);
    assert_eq!(meta.size_of_crash_report, 777);
    assert_eq!(meta.boot_count, 99);
    let mut encoded = [0xa5; 256];
    meta.write_le_bytes(&mut encoded).unwrap();
    let slot = |i: usize| u64::from_le_bytes(encoded[i..i + 8].try_into().unwrap());
    assert_eq!(slot(0), GSP_FW_WPR_META_MAGIC);
    assert_eq!((slot(0x20), slot(0x28)), (0x12345678000, 0x12345));
    assert_eq!((slot(0x30), slot(0x38), slot(0x40)), (0x21, 0x42, 0x64));
    assert_eq!((slot(0x68), slot(0x80)), (0x1350000, 50 << 20));
    assert_eq!(slot(0xf0), 0x0090_0000_4321_ff00);
    cfg.sriov_enabled = false;
    cfg.populate(&mut meta, true, Some(LOADER), 13, &mut trace)
        .unwrap();
    assert_eq!(meta.flags, 0xfb);
}
