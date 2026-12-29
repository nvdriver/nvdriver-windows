//! Synthetic 621.01 FillVirtual, ordinary allocation and null-handle cases.
use nv_win_core::paging::{
    builder::{Engine, Packet},
    fill::{Format, Request, Surface},
    Command, DMA_SIZE, PRIVATE_SIZE,
};

const STRIDE: u64 = 0xffff_f000;
const DST: u64 = 0x1_ffff_f000;

fn issue(width: u8, selector: u16, pattern: u32, bytes: u64) -> Vec<u32> {
    let mut p = Packet {
        cursor: 0x20000,
        device: 1,
        offset: 0,
        capacity: DMA_SIZE,
        engine: Engine {
            member: 0,
            virtual_context: true,
            paging_flags: 0,
            wide_signal: false,
        },
    };
    let mut state = [0; PRIVATE_SIZE];
    let mut words = [0xcc; 257];
    let mut seq = 19;
    let n = p
        .write(
            Command::Fill {
                format: Format { width, selector },
                pattern,
                bytes,
                dst: DST,
            },
            0x400000,
            &mut seq,
            &mut words,
            &mut state,
        )
        .unwrap();
    assert_eq!(seq, 20);
    assert_eq!(n as u32 + p.capacity, DMA_SIZE);
    assert_eq!(words[n / 4], 0xcc);
    assert_eq!(u32::from_le_bytes(state[0xf0..0xf4].try_into().unwrap()), 1);
    words[..n / 4].to_vec()
}

#[test]
fn narrow_raw_and_reserved_controls() {
    for (width, sel, x, c) in [
        (1, 0, 0, 4),
        (2, 0, 0, 0x10004),
        (3, 0, 0, 0),
        (4, 10, 0x12345600, 0x30004),
        (4, 11, 0x12345678, 0x30004),
    ] {
        let w = issue(width, sel, 0x12345678, 4096);
        assert_eq!(w.len(), 21);
        assert_eq!(&w[5..9], &[0x200381c0, x, 0, c]);
        assert_eq!(
            &w[14..],
            &[
                0x20048104,
                4096,
                4096,
                4096 / u32::from(width),
                1,
                0x200180c0,
                0x4000586
            ]
        );
    }
}

#[test]
fn normalized_values_and_channel_order_across_every_byte() {
    // Host-side reference uses IEEE binary32 division. The kernel uses
    // integer arithmetic only. Binary16 mantissas truncate towards zero.
    let norm = |x: u8| (f32::from(x) / 255.0).to_bits();
    let half = |x: u8| {
        if x == 0 {
            0
        } else {
            (norm(x) >> 13) - (112 << 10)
        }
    };
    for i in 0..=u8::MAX {
        let [a, b, c, d] = [i, i.wrapping_add(23), !i, i.rotate_left(3)];
        let pattern = u32::from_le_bytes([a, b, c, d]);
        for (sel, x, y) in [
            (0, norm(b), norm(c)),
            (0x28, half(b) | (half(c) << 16), half(d)),
            (0x29, half(b) | (half(c) << 16), half(d) | (half(a) << 16)),
            (
                0x2a,
                u32::from_le_bytes([0, b, 0, c]),
                u32::from_le_bytes([0, d, 0, a]),
            ),
        ] {
            let w = issue(8, sel, pattern, 4096);
            assert_eq!(&w[6..9], &[x, y, 0x01130054]);
        }
        for (width, first, second) in [(12, 0x02230654, 0x02230466), (16, 0x03336654, 0x03335466)] {
            let w = issue(width, 0, pattern, 4096);
            assert_eq!(w.len(), 42);
            assert_eq!(&w[6..9], &[norm(b), norm(c), first]);
            assert_eq!(&w[27..30], &[norm(d), norm(a), second]);
            assert_eq!(&w[..5], &w[21..26]);
        }
    }
}

#[test]
fn the_last_part_follows_the_rows_and_zero_extent_keeps_the_headers() {
    let w = issue(16, 0, 0, 3 * STRIDE + 4096);
    assert_eq!(w.len(), 56);
    for pass in w.as_chunks::<28>().0 {
        assert_eq!(pass[13], 3);
        assert_eq!(&pass[16..21], &[0x20048100, 4, 0xffffc000, 4, 0xffffc000]);
        assert_eq!(pass[24], 256);
    }
    let w = issue(16, 0, 0, 0);
    assert_eq!(w.len(), 18);
    assert_eq!(&w[..5], &w[9..14]);
}

#[test]
fn allocation_span_extent_and_virtual_origin_are_independent() {
    let surface = Some(Surface {
        size: 0x5000,
        extent: 0x2600,
        format: Format::RAW32,
    });
    let q = Request {
        offset: 0,
        bytes: 0x8000,
        dst: DST,
        progress: 0,
        pattern: 23,
    };
    for (progress, next, emit) in [
        (0, 10, true),
        (1, 11, true),
        (5, 10, false),
        (8, 13, false),
        (10, 10, false),
    ] {
        let p = Request { progress, ..q }.ordinary(surface, true);
        assert_eq!(
            (p.account, p.progress, p.command.is_some()),
            (progress == 0, next, emit)
        );
    }
    let p = Request { offset: 4096, ..q }.ordinary(surface, true);
    assert!(!p.account);
    assert!(matches!(
        p.command,
        Some(Command::Fill {
            dst: DST,
            bytes: 0x2600,
            pattern: 23,
            format: Format::RAW32
        })
    ));
    let p = q.ordinary(None, true);
    assert_eq!((p.account, p.progress), (false, 16));
    assert!(matches!(
        p.command,
        Some(Command::Fill {
            format: Format {
                width: 16,
                selector: 0
            },
            ..
        })
    ));
    let p = q.ordinary(surface, false);
    assert_eq!(
        (p.account, p.progress, p.command.is_some()),
        (false, 0, false)
    );
    let p = Request { bytes: 0, ..q }.ordinary(surface, true);
    assert_eq!(
        (p.account, p.progress, p.command.is_some()),
        (true, 0, false)
    );
}

/// The parts of memory that the launches of a fill with RAW32 write: address and length.
fn written(w: &[u32]) -> Vec<(u64, u64)> {
    let mut at = 0;
    let mut parts = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let n = (w[i] >> 16 & 0x1fff) as usize;
        match w[i] {
            0x2004_8100 => at = u64::from(w[i + 3]) << 32 | u64::from(w[i + 4]),
            0x2004_8104 => {
                for row in 0..u64::from(w[i + 4]) {
                    parts.push((at + row * u64::from(w[i + 2]), u64::from(w[i + 3]) * 4));
                }
            }
            _ => {}
        }
        i += 1 + n;
    }
    parts
}

#[test]
fn an_allocation_of_4_gib_or_more_is_cleared_to_its_end() {
    const G: u64 = 1 << 30;
    for size in [
        4 * G - 4096,
        4 * G,
        4 * G + 4096,
        6 * G,
        8 * G,
        12 * G,
        24 * G,
    ] {
        let surface = Surface {
            size,
            extent: size,
            format: Format::RAW32,
        };
        let request = Request {
            offset: 0,
            bytes: size,
            dst: DST,
            progress: 0,
            pattern: 0,
        };
        let plan = request.ordinary(Some(surface), true);
        let Some(Command::Fill { dst, bytes, .. }) = plan.command else {
            panic!("no fill for {size:#x}");
        };
        assert_eq!((dst, bytes), (DST, size));
        // Without a gap from the first byte to the last one.
        let mut end = DST;
        for (at, length) in written(&issue(4, 0, 0, bytes)) {
            assert_eq!(at, end, "{size:#x}");
            end += length;
        }
        assert_eq!(end, DST + size);
        // All of it is behind the request, and it asks for nothing more.
        let next = Request {
            progress: plan.progress,
            ..request
        }
        .ordinary(Some(surface), true);
        assert!(next.command.is_none());
    }
}
