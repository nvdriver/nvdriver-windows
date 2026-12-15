//! Push-buffer encoding for a plain virtual-to-virtual copy, and for a constant fill, on a
//! Blackwell copy engine (`BLACKWELL_DMA_COPY_B`, class `0xcab5`) followed by a host semaphore
//! release, as used for `DXGK_OPERATION_VIRTUAL_TRANSFER` and `DXGK_OPERATION_VIRTUAL_FILL`. Pure logic: the kernel driver writes the words into a
//! push buffer of the paging context's copy-engine channel and submits it.
//!
//! Method offsets and `LAUNCH_DMA` fields follow the public `clc7b5.h` / `clc8b5.h` layout that
//! later copy-engine classes keep.

/// Subchannel the driver binds the copy-engine object to on copy channels (`SET_OBJECT`).
pub const CE_SUBCH: u32 = 4;

/// `NVC7B5_LAUNCH_DMA`.
pub const LAUNCH_DMA: u32 = 0x0300;
/// `NVC7B5_OFFSET_IN_UPPER` (followed by `_IN_LOWER`, `_OUT_UPPER`, `_OUT_LOWER`).
pub const OFFSET_IN_UPPER: u32 = 0x0400;
/// `NVC7B5_OFFSET_OUT_UPPER` (followed by `_OUT_LOWER`).
pub const OFFSET_OUT_UPPER: u32 = 0x0408;
/// `NVC7B5_LINE_LENGTH_IN`.
pub const LINE_LENGTH_IN: u32 = 0x0418;
/// `NVC7B5_SET_REMAP_CONST_B` (followed by `SET_REMAP_COMPONENTS`).
pub const SET_REMAP_CONST_B: u32 = 0x0704;

/// `SET_REMAP_COMPONENTS` for a 4-byte constant fill: `DST_X` = `CONST_B` (5), `COMPONENT_SIZE` =
/// `FOUR` (3, bits 17:16), `NUM_SRC_COMPONENTS` and `NUM_DST_COMPONENTS` = `ONE` (0).
pub const REMAP_DST_CONST_B_4B: u32 = 5 | (3 << 16);

/// `LAUNCH_DMA` for a one-line constant fill of a virtual destination: `NON_PIPELINED`,
/// `FLUSH_ENABLE`, `SRC_MEMORY_LAYOUT` and `DST_MEMORY_LAYOUT` = `PITCH` (bits 7, 8),
/// `REMAP_ENABLE` (bit 10). The source layout must be `PITCH` even though nothing is read: left
/// at `BLOCKLINEAR` (0) the copy engine expects block-linear parameters and the channel stops
/// (seen on an RTX 5090: no semaphore release after the first fill).
pub const LAUNCH_FILL_VIRTUAL: u32 = 2 | (1 << 2) | (1 << 7) | (1 << 8) | (1 << 10);

/// `LAUNCH_DMA` for a one-line pitch copy between virtual addresses: `DATA_TRANSFER_TYPE` =
/// `NON_PIPELINED` (2), `FLUSH_ENABLE` (bit 2), `SRC_MEMORY_LAYOUT` and `DST_MEMORY_LAYOUT` =
/// `PITCH` (bits 7, 8); `MULTI_LINE_ENABLE`, `SRC_TYPE` and `DST_TYPE` (virtual) left 0.
pub const LAUNCH_COPY_VIRTUAL: u32 = 2 | (1 << 2) | (1 << 7) | (1 << 8);

/// Host semaphore methods (`SEM_ADDR_LO` at `0x5c`, 5 words) and the release word used by the
/// driver's other channels: `RELEASE | WFI | 64-bit payload`.
pub const HOST_SEM_ADDR_LO: u32 = 0x005c;
pub const SEM_RELEASE_WFI_64: u32 = 0x0110_0001;

/// Largest `LINE_LENGTH_IN` used per launch (keeps well inside the 32-bit field).
pub const MAX_LINE_BYTES: u64 = 1 << 31;

/// Words per launch: header + 4 offsets, header + line length, header + launch.
const WORDS_PER_LAUNCH: usize = 5 + 2 + 2;
/// Words of the trailing semaphore release.
const SEM_WORDS: usize = 6;
/// Words of the remap setup before the fill launches.
const REMAP_WORDS: usize = 3;
/// Words per fill launch: header + 2 offsets, header + line length, header + launch.
const WORDS_PER_FILL: usize = 3 + 2 + 2;

/// Header of an incrementing method sequence (`SEC_OP_INC_METHOD`).
#[inline]
pub const fn inc_header(subch: u32, method: u32, count: u32) -> u32 {
    0x2000_0000 | ((count & 0x1fff) << 16) | ((subch & 7) << 13) | ((method >> 2) & 0xfff)
}

/// Push-buffer words needed for a copy of `len` bytes.
pub fn copy_words(len: u64) -> usize {
    let launches = len.div_ceil(MAX_LINE_BYTES).max(1) as usize;
    launches * WORDS_PER_LAUNCH + SEM_WORDS
}

/// Encodes a copy of `len` bytes from `src_va` to `dst_va` (both GPU virtual addresses), split
/// into launches of at most [`MAX_LINE_BYTES`], then a semaphore release of the 64-bit value `seq`
/// at `sem_va` once the copy has finished (WFI). Returns the number of words written, or `None`
/// when `out` is too small or `len` is 0.
pub fn encode_copy(
    src_va: u64,
    dst_va: u64,
    len: u64,
    sem_va: u64,
    seq: u32,
    out: &mut [u32],
) -> Option<usize> {
    if len == 0 || out.len() < copy_words(len) {
        return None;
    }
    let mut n = 0usize;
    let mut done = 0u64;
    while done < len {
        let this = (len - done).min(MAX_LINE_BYTES);
        let s = src_va + done;
        let d = dst_va + done;
        let words = [
            inc_header(CE_SUBCH, OFFSET_IN_UPPER, 4),
            (s >> 32) as u32,
            s as u32,
            (d >> 32) as u32,
            d as u32,
            inc_header(CE_SUBCH, LINE_LENGTH_IN, 1),
            this as u32,
            inc_header(CE_SUBCH, LAUNCH_DMA, 1),
            LAUNCH_COPY_VIRTUAL,
        ];
        out[n..n + WORDS_PER_LAUNCH].copy_from_slice(&words);
        n += WORDS_PER_LAUNCH;
        done += this;
    }
    Some(push_sem(out, n, sem_va, seq))
}

/// Push-buffer words needed for a fill of `len` bytes.
pub fn fill_words(len: u64) -> usize {
    REMAP_WORDS + len.div_ceil(MAX_LINE_BYTES).max(1) as usize * WORDS_PER_FILL + SEM_WORDS
}

fn push_sem(out: &mut [u32], n: usize, sem_va: u64, seq: u32) -> usize {
    let sem = [
        inc_header(0, HOST_SEM_ADDR_LO, 5),
        sem_va as u32,
        (sem_va >> 32) as u32,
        seq,
        0,
        SEM_RELEASE_WFI_64,
    ];
    out[n..n + SEM_WORDS].copy_from_slice(&sem);
    n + SEM_WORDS
}

/// Encodes a fill of `len` bytes at GPU VA `dst_va` with the 32-bit `pattern` (repeated every 4
/// bytes, so `dst_va` and `len` must be multiples of 4), split into launches of at most
/// [`MAX_LINE_BYTES`], then the semaphore release of `seq` at `sem_va`. Returns the number of
/// words written, or `None` for an empty or unaligned fill or a too small `out`.
pub fn encode_fill(
    dst_va: u64,
    len: u64,
    pattern: u32,
    sem_va: u64,
    seq: u32,
    out: &mut [u32],
) -> Option<usize> {
    if len == 0 || (dst_va | len) & 3 != 0 || out.len() < fill_words(len) {
        return None;
    }
    out[..REMAP_WORDS].copy_from_slice(&[
        inc_header(CE_SUBCH, SET_REMAP_CONST_B, 2),
        pattern,
        REMAP_DST_CONST_B_4B,
    ]);
    let mut n = REMAP_WORDS;
    let mut done = 0u64;
    while done < len {
        let this = (len - done).min(MAX_LINE_BYTES);
        let d = dst_va + done;
        let words = [
            inc_header(CE_SUBCH, OFFSET_OUT_UPPER, 2),
            (d >> 32) as u32,
            d as u32,
            inc_header(CE_SUBCH, LINE_LENGTH_IN, 1),
            // With remapping the line length counts components (4 bytes each).
            (this / 4) as u32,
            inc_header(CE_SUBCH, LAUNCH_DMA, 1),
            LAUNCH_FILL_VIRTUAL,
        ];
        out[n..n + WORDS_PER_FILL].copy_from_slice(&words);
        n += WORDS_PER_FILL;
        done += this;
    }
    Some(push_sem(out, n, sem_va, seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_the_drivers_existing_semaphore_header() {
        // submit_and_wait writes 0x2005_0017 for SEM_ADDR_LO x5 on subchannel 0.
        assert_eq!(inc_header(0, HOST_SEM_ADDR_LO, 5), 0x2005_0017);
        // SET_OBJECT on subchannel 4 (count 1, method 0) as written at channel init.
        assert_eq!(inc_header(4, 0, 1), 0x2001_8000);
        assert_eq!(inc_header(4, LAUNCH_DMA, 1), 0x2001_80c0);
    }

    #[test]
    fn launch_flags_are_a_flushed_non_pipelined_virtual_pitch_copy() {
        assert_eq!(LAUNCH_COPY_VIRTUAL, 0x186);
        // SRC_TYPE / DST_TYPE (bits 12, 13) clear = virtual; MULTI_LINE (bit 9) clear.
        assert_eq!(LAUNCH_COPY_VIRTUAL & ((1 << 12) | (1 << 13) | (1 << 9)), 0);
    }

    /// A 64 MiB transfer as VidMm issues it (paging VAs 0x400000 -> 0x4400000).
    #[test]
    fn encodes_one_launch_and_the_semaphore() {
        let mut pb = [0u32; 32];
        let n = encode_copy(
            0x0040_0000,
            0x0440_0000,
            64 << 20,
            0xff_ffe1_1100,
            7,
            &mut pb,
        )
        .unwrap();
        assert_eq!(n, 15);
        assert_eq!(
            &pb[..15],
            &[
                0x2004_8100,
                0,
                0x0040_0000,
                0,
                0x0440_0000,
                0x2001_8106,
                64 << 20,
                0x2001_80c0,
                0x186,
                0x2005_0017,
                0xffe1_1100,
                0xff,
                7,
                0,
                0x0110_0001,
            ]
        );
    }

    #[test]
    fn splits_copies_larger_than_the_line_limit() {
        let len = MAX_LINE_BYTES * 2 + 4096;
        assert_eq!(copy_words(len), 3 * 9 + 6);
        let mut pb = [0u32; 64];
        let n = encode_copy(0x1_0000_0000, 0x2_0000_0000, len, 0x1000, 1, &mut pb).unwrap();
        assert_eq!(n, 33);
        // Second launch starts 2 GiB further on both sides.
        assert_eq!(&pb[9..14], &[0x2004_8100, 1, 0x8000_0000, 2, 0x8000_0000]);
        // Last launch copies the 4 KiB remainder.
        assert_eq!(pb[18 + 6], 4096);
    }

    #[test]
    fn fill_flags_and_remap_match_a_4_byte_constant_fill() {
        assert_eq!(LAUNCH_FILL_VIRTUAL, 0x586);
        // Both layouts pitch (the source too, although nothing is read).
        assert_eq!(
            LAUNCH_FILL_VIRTUAL & ((1 << 7) | (1 << 8)),
            (1 << 7) | (1 << 8)
        );
        // REMAP_ENABLE set, SRC/DST type virtual, no multi-line.
        assert_eq!(LAUNCH_FILL_VIRTUAL & (1 << 10), 1 << 10);
        assert_eq!(LAUNCH_FILL_VIRTUAL & ((1 << 12) | (1 << 13) | (1 << 9)), 0);
        assert_eq!(REMAP_DST_CONST_B_4B, 0x0003_0005);
    }

    /// A 2 MiB zero fill as VidMm asks for new allocations.
    #[test]
    fn encodes_a_zero_fill() {
        let mut pb = [0u32; 32];
        let n = encode_fill(0x0040_0000, 2 << 20, 0, 0xff_ffe1_1100, 9, &mut pb).unwrap();
        assert_eq!(n, 16);
        assert_eq!(
            &pb[..16],
            &[
                0x2002_81c1,
                0,
                0x0003_0005,
                0x2002_8102,
                0,
                0x0040_0000,
                0x2001_8106,
                (2 << 20) / 4,
                0x2001_80c0,
                0x586,
                0x2005_0017,
                0xffe1_1100,
                0xff,
                9,
                0,
                0x0110_0001,
            ]
        );
    }

    #[test]
    fn fill_keeps_the_pattern_and_splits_large_fills() {
        let len = MAX_LINE_BYTES + 8;
        let mut pb = [0u32; 32];
        let n = encode_fill(0x1_0000_0000, len, 0xdead_beef, 0x1000, 1, &mut pb).unwrap();
        assert_eq!(n, fill_words(len));
        assert_eq!(pb[1], 0xdead_beef);
        // Second launch: 2 GiB further on, 2 components.
        assert_eq!(&pb[10..15], &[0x2002_8102, 1, 0x8000_0000, 0x2001_8106, 2]);
    }

    #[test]
    fn rejects_unaligned_or_empty_fills() {
        let mut pb = [0u32; 32];
        assert_eq!(encode_fill(0x1002, 4096, 0, 0x2000, 1, &mut pb), None);
        assert_eq!(encode_fill(0x1000, 4094, 0, 0x2000, 1, &mut pb), None);
        assert_eq!(encode_fill(0x1000, 0, 0, 0x2000, 1, &mut pb), None);
    }

    #[test]
    fn rejects_empty_copies_and_small_buffers() {
        let mut pb = [0u32; 14];
        assert_eq!(encode_copy(0, 0x1000, 0, 0x2000, 1, &mut pb), None);
        assert_eq!(encode_copy(0, 0x1000, 4096, 0x2000, 1, &mut pb), None);
    }
}
