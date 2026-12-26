//! [E/V] Stock 621.01 20801342h synthetic controls. All configuration,
//! object and allocation inputs are explicit. See parity.md W04.
use nv_win_abi::NvStatus;
use nv_win_core::surface::layout::*;
use std::cell::Cell;

fn policy() -> Policy {
    Policy {
        mmu: Some(Mmu {
            big_page: 65536,
            large: [true, true, false],
        }),
        force_small: false,
        prefer_2m: false,
        compression_quantum: 65536,
        compression_floor: false,
        round_small_compressed: false,
    }
}

fn input(ty: u32, a: u32, f: u32, align: u32, b: u32) -> [u32; 14] {
    [
        ty,
        a,
        f,
        0xcccc_cccc,
        4097,
        0,
        32,
        64,
        128,
        5,
        align,
        89,
        12,
        b,
    ]
}

fn encode(words: [u32; 14]) -> Payload {
    let mut p = [0; BYTES];
    for (word, dst) in words.into_iter().zip(p.as_chunks_mut::<4>().0.iter_mut()) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    p
}

#[test]
fn normalizer_thresholds_and_available_page_set() {
    let mut pol = policy();
    let mut r = Request {
        size: 0x7fff,
        flags: 0,
        attributes: Attributes {
            primary: 0x1a,
            secondary: 0x41,
        },
    };
    for (n, c, t, b, want) in [
        (0x7fff, 0, 0, 0, 4096),
        (0x8000, 0, 0, 0, 65536),
        (1, 7, 0, 0, 65536),
        (1, 0, 9, 0, 65536),
        (1, 0, 0, 0x200, 65536),
        (1, 0, 0, 0x300, 4096),
        (1 << 21, 0, 0, 0, 65536),
    ] {
        r.size = n;
        r.attributes = Attributes {
            primary: 0x1a,
            secondary: 0x41 | b,
        };
        assert_eq!(pol.normalize(&mut r, c, t), Some(want));
        assert_eq!(
            r.attributes.primary,
            0x1a | if want == 4096 { 1 << 23 } else { 2 << 23 }
        );
        assert_eq!(r.attributes.secondary, 0x41 | b);
    }
    pol.prefer_2m = true;
    r.attributes.primary = 0x1a;
    assert_eq!(pol.normalize(&mut r, 0, 0), Some(1 << 21));
    assert_eq!(
        r.attributes,
        Attributes {
            primary: 0x180001a,
            secondary: 0x100041
        }
    );
    for (b, want) in [
        (0, Some(1 << 21)),
        (1, Some(1 << 21)),
        (2, Some(1 << 29)),
        (3, None),
    ] {
        r.attributes.secondary = 0x41 | (b << 20);
        assert_eq!(pol.normalize(&mut r, 0, 0), want);
        assert_eq!(r.attributes.secondary, 0x41 | (b.max(1) << 20));
    }
    r.attributes.primary = 0x300001a;
    let before = r.attributes;
    assert_eq!(pol.normalize(&mut r, 0, 0), None);
    assert_eq!(r.attributes, before);
    r.flags = 1 << 24;
    assert_eq!(pol.normalize(&mut r, 0, 0), Some(65536));
    pol.force_small = true;
    assert_eq!(pol.normalize(&mut r, 0, 0), Some(4096));
    pol.force_small = false;
    pol.mmu = None;
    r.attributes = before;
    assert_eq!(pol.normalize(&mut r, 0, 0), Some(4096));
}

#[test]
fn query_failures_publish_only_the_fields_reached_in_stock() {
    let pol = policy();
    let ordinary = input(0, 0, 0, 0, 0);
    for (src, allocated, second, code, published) in [
        (input(18, 0, 0, 0, 0), false, false, 0x1f, None),
        (ordinary, true, false, 0x51, None),
        (input(0, 0x1800000, 0, 0, 0x300000), true, false, 0x40, None),
        (input(0, 0x1000, 0x100, 3, 0), true, false, 0x1f, None),
        (ordinary, true, true, 0x51, Some((0x1000000, 0))),
        (
            input(0, 0x400, 0, 0, 0),
            true,
            true,
            0x1f,
            Some((0x1000400, 0)),
        ),
        (
            input(0, 0x2001000, 0, 0, 0),
            true,
            true,
            0x56,
            Some((0x2801000, 0)),
        ),
        (
            input(1, 0x801000, 0, 0, 0),
            true,
            true,
            0x56,
            Some((0x801000, 8)),
        ),
    ] {
        let mut p = encode(src);
        let phases = Cell::new(0);
        let status = pol.query(
            1,
            2,
            &mut p,
            |w| {
                assert_eq!(phases.replace(1), 0);
                assert_eq!((w.client, w.object, w.resource_type), (1, 2, src[0]));
                assert_eq!((w.dimensions, w.pitch, w.size), ([32, 64], 128, 4097));
                (second || code != 0x51).then_some(w)
            },
            |w| {
                assert_eq!(phases.replace(2), 1);
                assert_eq!(w.flags, src[2] | QUERY);
                if code == 0x51 {
                    return NvStatus(0x51);
                }
                pol.finish_query(w, Kinds::default())
            },
        );
        assert_eq!(phases.get(), u32::from(allocated) + u32::from(second));
        assert_eq!(status, NvStatus(code));
        let mut expected = src;
        if let Some((a, k)) = published {
            expected[1] = a;
            expected[11] = k;
        }
        assert_eq!(p, encode(expected));
    }
}

#[test]
fn compression_kinds_and_masks_follow_the_supplied_provider() {
    let defaults = Kinds::default();
    for (src, caps, a, b, align, kind) in [
        (input(0, 0, 0, 0, 0), defaults, 0x1000000, 5, 65536, 6),
        (input(0, 0x3000, 0, 0, 0), defaults, 0x1003000, 6, 65536, 9),
        (input(7, 0x3000, 0, 0, 0), defaults, 0x1000000, 5, 65536, 7),
        (
            input(0, 0x1000, 0x80, 0x20000, 0x20003),
            defaults,
            0x1001000,
            0x20007,
            0x20000,
            8,
        ),
        (
            input(0, 0x1000, 0, 0, 0),
            Kinds {
                disable_compression: true,
                ..defaults
            },
            0x1000000,
            5,
            65536,
            6,
        ),
        (
            input(0, 0x1000, 0, 0, 0),
            Kinds {
                force_pte_kind: 5,
                ..defaults
            },
            0x1000000,
            5,
            65536,
            6,
        ),
        (
            input(16, 0x3000, 0, 0, 0),
            Kinds {
                disable_compressible_pte_kinds: true,
                ..defaults
            },
            0x1000000,
            5,
            65536,
            6,
        ),
        (
            input(16, 0x3000, 0, 0, 0),
            Kinds {
                prefer_kind_9: true,
                ..defaults
            },
            0x1003000,
            6,
            65536,
            8,
        ),
        (
            input(0, 0x2001000, 0, 0, 0),
            Kinds {
                allow_restricted: true,
                ..defaults
            },
            0x2801000,
            10,
            4096,
            8,
        ),
        (
            input(0, 0x1000, 1 << 19, 0, 0),
            Kinds {
                prefer_kind_9: true,
                ..defaults
            },
            0x1001000,
            5,
            65536,
            9,
        ),
    ] {
        let mut p = encode(src);
        let mut pol = policy();
        pol.round_small_compressed = caps.allow_restricted;
        let status = pol.query(1, 2, &mut p, Some, |w| pol.finish_query(w, caps));
        assert_eq!(status, NvStatus::OK);
        let mut expected = src;
        expected[1] = a;
        expected[4] = 65536;
        expected[9..].copy_from_slice(&[0, align, kind, 0, b]);
        assert_eq!(p, encode(expected));
    }
}

#[test]
fn alignment_keeps_byte_requests_separate_from_the_result_mask() {
    // Size, requested bytes, offset, flags, primary attributes, policy bits,
    // compression unit, status, returned size and returned mask.
    for (size, alignment, offset, flags, primary, opts, quantum, status, out_size, mask) in [
        (4097, 131072, 0, 128, 0x1000000, 0, 65536, 0, 65536, 131071),
        (4097, 3, 1, 256, 0x801000, 1, 65536, 31, 65536, 0),
        (4097, 3, 1, 128, 0x801000, 1, 65536, 0, 0x11000, 4095),
        (4097, 3, 1, 128, 0x801000, 3, 65536, 0, 0x20000, 65535),
        (u64::MAX, 0, 0, 0, 0x800000, 0, 65536, 0, 0, 4095),
        (0x20001, 0, 0, 0, 0x801000, 0, 0xc000, 0, 0x24000, 0xbfff),
        (4097, 3, 4, 256, 0, 0, 65536, 31, 4097, 3),
    ] {
        let pol = Policy {
            compression_quantum: quantum,
            compression_floor: opts & 2 != 0,
            round_small_compressed: opts & 1 != 0,
            ..policy()
        };
        let r = Request {
            size,
            flags,
            attributes: Attributes {
                primary,
                secondary: 0,
            },
        };
        let mut g = Geometry { size, alignment };
        assert_eq!(pol.align(&r, &mut g, offset, 0), NvStatus(status));
        assert_eq!(
            g,
            Geometry {
                size: out_size,
                alignment: mask
            }
        );
    }
}

#[test]
fn memory_system_owns_only_successful_configuration() {
    use std::borrow::BorrowMut;
    struct Owner<'a>(Compression, &'a Cell<u32>);
    impl BorrowMut<Compression> for Owner<'_> {
        fn borrow_mut(&mut self) -> &mut Compression {
            &mut self.0
        }
    }
    impl std::borrow::Borrow<Compression> for Owner<'_> {
        fn borrow(&self) -> &Compression {
            &self.0
        }
    }
    impl Drop for Owner<'_> {
        fn drop(&mut self) {
            self.1.set(self.1.get() + 1);
        }
    }
    for (available, code, want) in [
        (false, 0, 0x1a),
        (true, 0x56, 0x56),
        (true, 0x65, 0x65),
        (true, 0x51, 0x51),
        (true, 0, 0),
    ] {
        let released = Cell::new(0);
        let mut calls = 0;
        let result = Compression::load(
            0x2100,
            0x22,
            || available.then(|| Owner(Compression([0xff; 40]), &released)),
            |client, object, cmd, data| {
                calls += 1;
                assert_eq!((client, object, cmd), (0x2100, 0x22, 0x2080_0a1c));
                assert_eq!(*data, [0; 40]);
                for (i, byte) in data.iter_mut().enumerate() {
                    *byte = i as u8;
                }
                NvStatus(code)
            },
        );
        assert_eq!(calls, usize::from(available));
        if want == 0 {
            let owner = result.ok().unwrap();
            assert_eq!(released.get(), 0);
            let mut pol = policy();
            let mut kinds = Kinds {
                force_pte_kind: 5,
                ..Kinds::default()
            };
            owner.0.apply(&mut pol, &mut kinds);
            assert_eq!(pol.compression_quantum, 0x17161514);
            assert!(pol.compression_floor && kinds.disable_compression && kinds.prefer_kind_9);
            assert_eq!(kinds.force_pte_kind, 5);
            drop(owner);
        } else {
            assert_eq!(result.err(), Some(NvStatus(want)));
        }
        assert_eq!(released.get(), u32::from(available));
    }
}
