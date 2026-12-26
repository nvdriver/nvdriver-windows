//! Synthetic 621.01 startup buffers. Helpers supply opaque descriptor IDs.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::ga10x_gsp::{LayoutError, Queues};
use nv_win_core::gpu::gsp_boot::arguments::*;
use std::cell::RefCell;

fn word(b: &[u8], n: usize) -> u32 {
    u32::from_le_bytes(b[n..n + 4].try_into().unwrap())
}
fn addr(b: &[u8], n: usize) -> u64 {
    u64::from_le_bytes(b[n..n + 8].try_into().unwrap())
}
fn descriptor(source: u64, kind: u32, attribute: u32) -> Descriptor<u64> {
    Descriptor {
        source,
        kind,
        attribute,
    }
}

#[test]
fn fmc_target_selection_is_independent_for_each_descriptor() {
    for (kind, attr, target) in [
        (1, 0, 1),
        (1, 1, 2),
        (1, u32::MAX, 2),
        (2, 0, 0),
        (2, 1, 0),
        (0, 1, 3),
        (u32::MAX, 1, 3),
    ] {
        for selector in [0, 1, 2, u32::MAX] {
            let pair = FmcDescriptors::select(
                selector,
                descriptor(1, 1, 0),
                descriptor(2, kind, attr),
                descriptor(3, kind, attr),
            );
            let mut ids = vec![];
            let mut out = [0xa5; 264];
            FmcPolicy::default()
                .write(
                    true,
                    Some(&mut out),
                    pair,
                    |id| {
                        ids.push(id);
                        id << 32
                    },
                    None::<fn() -> u64>,
                )
                .unwrap();
            let id = if selector == 1 { 2 } else { 1 };
            assert_eq!(ids, [id, 3]);
            assert_eq!(word(&out, 0x40), if id == 2 { target } else { 1 });
            assert_eq!(word(&out, 0x44), 256);
            assert_eq!(addr(&out, 0x48), id << 32);
            assert_eq!(word(&out, 0x80), target);
            assert_eq!(addr(&out, 0x88), 3 << 32);
            assert_eq!(&out[256..], &[0xa5; 8]);
        }
    }
}

#[test]
fn fmc_early_guards_preserve_destination_and_late_guard_preserves_record() {
    let policy = FmcPolicy {
        flags_2760: 0x0100_1010,
        flags_26b8: 0x800,
        flags_2758: 0x8010,
        byte_159: 0x85,
        byte_a4c: 0x82,
        bit_a4d: true,
        reject_138: true,
    };
    let pair = FmcDescriptors::ordinary(5, 6);
    let mut out = [0xff; 256];
    let early = |active, mapped| {
        policy.write(
            active,
            mapped,
            pair,
            |_| panic!("translation"),
            Some(|| panic!("read")),
        )
    };
    assert_eq!(early(false, None), Err(NvStatus::NOT_SUPPORTED));
    assert_eq!(early(true, None), Err(NvStatus(0x40)));
    assert_eq!(early(false, Some(&mut out)), Err(NvStatus::NOT_SUPPORTED));
    assert_eq!(out, [0xff; 256]);
    let mut reads = vec![0x1234_5678_eeee_eeee, 0xaaaa_aaaa_3344_5566];
    let status = policy.write(
        true,
        Some(&mut out),
        pair,
        core::convert::identity,
        Some(|| reads.pop().unwrap()),
    );
    assert_eq!(status, Err(NvStatus::NOT_SUPPORTED));
    assert!(reads.is_empty());
    assert_eq!(addr(&out, 0xc0), 0x1234_5678_3344_5566);
    assert_eq!(word(&out, 0x20), 0x0100_9810);
    assert_eq!(&out[0x5c..0x61], &[1, 0, 0x82, 0, 1]);
    assert_eq!(out[0xf8], 0x85);
    assert_eq!((addr(&out, 0x48), addr(&out, 0x88)), (5, 6));
}

#[test]
fn gsp_reset_skips_settings_and_native_flags_do_not_reuse_previous_bytes() {
    let q = RmQueues::new(&Queues::r620(Default::default()), 0x2121_0000);
    let buffers = RmBuffers::<u64>::default();
    let mut b = [0xaa; RM_BYTES + 8];
    let reset = RmBoot {
        gpu_index: 7,
        flags_a54: 0,
        reset: Some([0x453, 0xff00]),
    };
    reset
        .write(
            &mut b,
            &q,
            &buffers,
            || panic!("unexpected lookup"),
            |_| panic!("unexpected DMA"),
        )
        .unwrap();
    assert_eq!(addr(&b, 8), 1);
    assert_eq!(addr(&b, 0x50), 0xff00_0000_0453);
    assert_eq!(word(&b, 0x64), 7);
    for flags in [0, 0x20] {
        for key in [None, Some(0), Some(1), Some(2), Some(3), Some(u32::MAX)] {
            let boot = RmBoot {
                gpu_index: 8,
                flags_a54: flags,
                reset: None,
            };
            let mut calls = 0;
            boot.write(
                &mut b,
                &q,
                &buffers,
                || {
                    calls += 1;
                    key
                },
                core::convert::identity,
            )
            .unwrap();
            assert_eq!(calls, 1);
            let stack = flags == 0 && [None, Some(0), Some(2)].contains(&key);
            assert_eq!(addr(&b, 8), if stack { 2 } else { 0 });
            assert_eq!(addr(&b, 0x50), 0);
            assert_eq!(word(&b, 0x64), 8);
            assert!(b[0x68..RM_BYTES].iter().all(|&x| x == 0));
            assert_eq!(&b[RM_BYTES..], &[0xaa; 8]);
        }
    }
}

#[test]
fn gsp_translation_order_and_backing_lengths_are_independent_of_record_order() {
    let q = RmQueues {
        first_pte: 0x1234,
        command_offset: u64::MAX - 4095,
        command_bytes: 0x80000,
        parameters: [40, 4096, 65536, 4, 12, 513],
        encrypted: true,
    };
    let region = |source, bytes| Some(Region { source, bytes });
    let mut buffers = RmBuffers {
        mapped_69f10: region(1, 0x1_0000_0001),
        context_dump: region(2, 0x180000),
        buffer_ac0: region(3, 0x3000000),
        shared_page: region(4, 0x1000),
        ucodes: region(5, 0x3571243),
        mapped_170: Some((6, 0x1234)),
    };
    let calls = RefCell::new(vec![]);
    let mut b = [0x77; RM_BYTES];
    let run = |buf: &mut [u8], regions: &RmBuffers<u64>| {
        RmBoot::default().write(
            buf,
            &q,
            regions,
            || {
                calls.borrow_mut().push(0);
                None
            },
            |id| {
                calls.borrow_mut().push(id);
                (id - 1) << 32
            },
        )
    };
    assert_eq!(run(&mut b[..199], &buffers), Err(LayoutError::Truncated));
    assert!(calls.borrow().is_empty());
    assert_eq!(b, [0x77; RM_BYTES]);
    run(&mut b, &buffers).unwrap();
    assert_eq!(*calls.borrow(), [0, 1, 2, 3, 4, 5, 6]);
    for (id, (at, sz)) in [
        (0x68, 0x1_0000_0001),
        (0xb8, 0x180000),
        (0x78, 0x3000000),
        (0x88, 0x1000),
        (0x98, 0x3571243),
        (0xa8, 0x1234),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(addr(&b, at), (id as u64) << 32);
        assert_eq!(addr(&b, at + 8), sz);
    }
    assert_eq!(addr(&b, 0x28), 0x7f000);
    buffers.mapped_170 = Some((6, 0));
    calls.borrow_mut().clear();
    run(&mut b, &buffers).unwrap();
    assert_eq!(*calls.borrow(), [0, 1, 2, 3, 4, 5]);
    assert_eq!(addr(&b, 0xa8), 0);
}
