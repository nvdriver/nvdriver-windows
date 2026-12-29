//! Byte counts of the framebuffer requests of PMU InitLocked `_nv051858rm`.
//!
//! The PMU makes its requests through the surface allocator `_nv052601rm`
//! (contiguous, alignment 0, 4 KiB page size, tag 0xe), in this order:
//!
//! 1. the PMU instance block: `_nv052270rm(gpu, pmu, pmu+c20)` asks
//!    `_nv052299rm` for the size ([`INSTANCE_BLOCK_BYTES`]) and keeps the
//!    surface at pmu+ca8; `_nv052272rm` writes its address to 0x10a480 when
//!    the PMU starts;
//! 2. the surface at pmu+f08, only when `_nv052623rm` created it: its size
//!    is `_nv052618rm()` ([`PLAIN_SURFACE_BYTES`]). The predicates of
//!    `_nv052623rm` (bytes +59 and +91 and bit 1 of +68 of the object at
//!    pmu+e88, GPU+4de2, pmu+8fb) come from the PMU object tree and are not
//!    produced here;
//! 3. the super surface: `_nv052583rm` -> `_nv052522rm` asks the dispatcher
//!    `_nv052179rm`, which selects a constant body by the chip word at
//!    `*(gpu+80)+10` ([`super_surface`]).
//!
//! None of the three reads a register, the registry or a PMU field. Compared
//! with the original instructions by
//! `tools/check_gpu_pmu_surface_size_binary.py`.

/// `_nv052299rm`: the size it stores; its two dword outputs are the same.
pub const INSTANCE_BLOCK_BYTES: u64 = 0x1000;
/// `_nv052618rm`.
pub const PLAIN_SURFACE_BYTES: u64 = 0x1_f5b0;
/// The chip word of a GV100 (chip HAL 0x23).
pub const GV100_CHIP_WORD: u16 = 0x23;
/// `_nv052177rm`, the body `_nv052179rm` selects for a GV100. The PMU start
/// passes it on: transcript line 147444 writes 0x20207a00 to 0x10a1c4.
pub const GV100_SUPER_SURFACE_BYTES: u64 = 0x20_7a00;

/// The two values a body of `_nv052179rm` stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuperSurface {
    /// The size of the framebuffer request (surface +50).
    pub bytes: u64,
    /// The size `_nv052522rm` passes on to `_nv052572rm`.
    pub second: u64,
}

/// The body `_nv052179rm` jumps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Nv052174,
    Nv052175,
    Nv052176,
    Nv052177,
    Nv052180,
}

/// `_nv052179rm`: the chip word's bits above the low five select a group,
/// the low five a bit of the group's masks.
pub const fn body(chip_word: u16) -> Body {
    let bit = chip_word & 0x1f;
    match chip_word >> 5 {
        0 if 0x1f00_0000u32 >> bit & 1 != 0 => Body::Nv052176,
        0 if 0xe000_0000u32 >> bit & 1 != 0 => Body::Nv052177,
        1 if bit == 10 => Body::Nv052174,
        1 if 0x3e0u32 >> bit & 1 != 0 => Body::Nv052180,
        1 if 0xfu32 >> bit & 1 != 0 => Body::Nv052177,
        _ => Body::Nv052175,
    }
}

/// `_nv052179rm(gpu, &bytes, &second)` with both pointers valid. `predicate`
/// is `_nv054300rm(gpu)`, which only `_nv052175rm` asks; no GV100 reaches it.
pub fn super_surface(chip_word: u16, predicate: impl FnOnce() -> bool) -> SuperSurface {
    let same = |bytes| SuperSurface {
        bytes,
        second: bytes,
    };
    match body(chip_word) {
        Body::Nv052174 => same(0x25_c400),
        Body::Nv052176 => same(0x7_9500),
        Body::Nv052177 => same(GV100_SUPER_SURFACE_BYTES),
        Body::Nv052180 => same(0x25_2700),
        Body::Nv052175 => {
            let second = 0x55_2610;
            SuperSurface {
                bytes: if predicate() { second } else { 0x95_1a00 },
                second,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{string::String, vec::Vec};

    #[test]
    fn a_gv100_asks_for_the_traced_super_surface() {
        assert_eq!(body(GV100_CHIP_WORD), Body::Nv052177);
        let sizes = super_surface(GV100_CHIP_WORD, || panic!("not asked on a GV100"));
        // Transcript line 147444: the size field of the PMU argument word.
        assert_eq!(sizes.bytes, 0x2020_7a00 & 0xff_ffff);
        assert_eq!(sizes.second, sizes.bytes);
        // Rounded to 4 KiB pages it ends where the WPR shadow begins:
        // 0x7fdb98000 + 0x208000 = 0x7fdda0000.
        assert_eq!((sizes.bytes + 0xfff) & !0xfff, 0x20_8000);
    }

    fn name(body: Body) -> &'static str {
        match body {
            Body::Nv052174 => "_nv052174rm",
            Body::Nv052175 => "_nv052175rm",
            Body::Nv052176 => "_nv052176rm",
            Body::Nv052177 => "_nv052177rm",
            Body::Nv052180 => "_nv052180rm",
        }
    }

    #[test]
    #[ignore = "requires the hash-pinned original PMU surface size oracle"]
    fn compare_original_pmu_surface_size() {
        let path =
            std::env::var_os("NV_RS_PMU_SURFACE_SIZE_ORACLE").expect("generate the oracle first");
        let fixture = std::fs::read_to_string(path).unwrap();
        let hex = |word: &str| u64::from_str_radix(word, 16).unwrap();
        let (mut count, mut compared, mut null) = (0, 0, 0);
        for line in fixture.lines() {
            let fields: Vec<&str> = line.split(';').collect();
            let [kind, inputs, status, original, outputs, trace] = fields.as_slice() else {
                panic!("malformed PMU surface size oracle");
            };
            count += 1;
            let outputs: Vec<u64> = outputs.split_whitespace().map(hex).collect();
            match *kind {
                "instance" => {
                    assert_eq!((hex(status), *original), (0, "_nv052299rm"), "{line}");
                    assert_eq!(outputs[0], INSTANCE_BLOCK_BYTES, "{line}");
                    // The other two are dword stores of the same value.
                    assert!(outputs[1..]
                        .iter()
                        .all(|word| word & 0xffff_ffff == INSTANCE_BLOCK_BYTES));
                }
                "plain" => {
                    assert_eq!(
                        (hex(status), *original),
                        (PLAIN_SURFACE_BYTES, "_nv052618rm"),
                        "{line}"
                    );
                }
                "super" => {
                    let words: Vec<u64> = inputs.split_whitespace().map(hex).collect();
                    let [word, first, second, predicate] = words.as_slice() else {
                        panic!("malformed PMU surface size oracle");
                    };
                    let selected = body(*word as u16);
                    assert_eq!(name(selected), *original, "{line}");
                    if *first == 0 || *second == 0 {
                        // A null pointer: status 0x1f and nothing stored. The
                        // Rust function has no such argument.
                        assert_eq!(hex(status), 0x1f, "{line}");
                        assert!(outputs.iter().all(|word| *word == 0x7777_7777_7777_7777));
                        null += 1;
                        continue;
                    }
                    let mut asked = false;
                    let sizes = super_surface(*word as u16, || {
                        asked = true;
                        *predicate != 0
                    });
                    assert_eq!(hex(status), 0, "{line}");
                    assert_eq!([sizes.bytes, sizes.second], outputs[..], "{line}");
                    let mut expected = String::new();
                    if asked {
                        expected = std::format!("nv054300:{predicate:x}");
                        if *predicate != 0 {
                            expected.push_str(" note:e420525:400000");
                        }
                    }
                    assert_eq!(*trace, expected, "{line}");
                    compared += 1;
                }
                other => panic!("unknown kind {other}"),
            }
        }
        std::println!("{count} cases, {compared} size pairs compared, {null} null-pointer rows");
        assert_eq!((count, compared, null), (1305, 511, 792));
    }
}
