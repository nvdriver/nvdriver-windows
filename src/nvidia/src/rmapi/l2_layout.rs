//! L2 cache layout of each memory partition (FBP) on GM20x, Pascal and Volta, for
//! `NV2080_CTRL_CMD_FB_GET_LTC_INFO_FOR_FBP` (`0x20801328`, 580.178.04 `_nv057670rm`) and
//! `NV2080_CTRL_CMD_FB_GET_FS_INFO` (`0x20801346`, `_nv057664rm`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/rmapi/l2_layout.rs` (`#![no_std]`,
//! `#![forbid(unsafe_code)]`).

use nv_win_abi::NvStatus;

const NUM_FBPS: u64 = 0x2_2438; // NV_PTOP_SCAL_NUM_FBPS
const NUM_LTC_PER_FBP: u64 = 0x2_2450; // NV_PTOP_SCAL_NUM_LTC_PER_FBP
const FUSE_FBP: u64 = 0x2_1d38; // NV_FUSE_STATUS_OPT_FBP: 1 = partition disabled
const FUSE_LTC_FBP: u64 = 0x2_1d70; // One word for each partition: 1 = LTC disabled
const NUM_FBPAS: u64 = 0x2_243c; // NV_PTOP_SCAL_NUM_FBPAS
const NUM_FBPA_PER_FBP: u64 = 0x2_2458; // NV_PTOP_SCAL_NUM_FBPA_PER_FBP
const FUSE_FBIO: u64 = 0x2_1c14; // NV_FUSE_STATUS_OPT_FBIO: 1 = FBPA disabled
const CBC_PARAM: u64 = 0x17_e480; // NV_PLTCG_LTCS_LTSS_CBC_PARAM: slices per LTC in [31:28]

const MAX_FBPS: usize = 8;
/// `NV_ERR_INVALID_STATE` (`0x40`).
const INVALID_STATE: NvStatus = NvStatus(0x40);

#[inline]
fn rd16(buf: &[u8], off: usize) -> u16 {
    crate::le::idx::u16(buf, off)
}

#[inline]
fn rd32(buf: &[u8], off: usize) -> u32 {
    crate::le::idx::u32(buf, off)
}

#[inline]
fn wr32(buf: &mut [u8], off: usize, v: u32) {
    crate::le::idx::put_u32(buf, off, v);
}

#[inline]
fn wr64(buf: &mut [u8], off: usize, v: u64) {
    crate::le::idx::put_u64(buf, off, v);
}

/// L2 units (LTCs) and L2 slices of each partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct L2Layout {
    fbp_mask: u32,
    slice_mask: u32,
    ltc_masks: [u8; MAX_FBPS],
    /// Mask of the present FBPAs and FBPAs per partition; `None` when one of their reads fails,
    /// gives no answer, or shows no FBPA.
    fbpas: Option<[u32; 2]>,
}

impl L2Layout {
    /// Reads the layout after devinit. `None` when one read fails (`try_rd` gives `None`), when a
    /// register does not answer or its value is not possible, and on the other chips: GM107 and
    /// GM108 (`0x110`) need no register. A fuse word of 0 is valid: nothing is disabled.
    pub fn read(architecture: u32, try_rd: impl Fn(u64) -> Option<u32>) -> Option<Self> {
        if !matches!(architecture, 0x120 | 0x130 | 0x140) {
            return None;
        }
        let rd = |offset| try_rd(offset).filter(|v| !crate::gpu::bar0_poll::is_pri_fault_word(*v));
        let fbps = rd(NUM_FBPS)? & 0x1f;
        let ltcs = rd(NUM_LTC_PER_FBP)? & 0x1f;
        let slices = (rd(CBC_PARAM)? >> 28) * ltcs;
        if !(1..=MAX_FBPS as u32).contains(&fbps) || ltcs > 8 || !(1..32).contains(&slices) {
            return None;
        }
        let mut ltc_masks = [0; MAX_FBPS];
        for (fbp, mask) in (0u64..).zip(ltc_masks.iter_mut().take(fbps as usize)) {
            *mask = (!rd(FUSE_LTC_FBP + 4 * fbp)? & ((1 << ltcs) - 1)) as u8;
        }
        let fbpas = rd(NUM_FBPAS)
            .zip(rd(FUSE_FBIO))
            .zip(rd(NUM_FBPA_PER_FBP))
            .map(|((count, fuse), per_fbp)| [!fuse & ((1 << (count & 0x1f)) - 1), per_fbp & 0x1f])
            .filter(|[mask, per_fbp]| *mask != 0 && *per_fbp != 0);
        Some(Self {
            fbp_mask: !rd(FUSE_FBP)? & ((1 << fbps) - 1),
            slice_mask: (1 << slices) - 1,
            ltc_masks,
            fbpas,
        })
    }

    /// LTC mask and slice mask of one partition; both 0 when the chip has no such partition
    /// (stock divergence SD-122).
    /// As in stock (`_nv044763rm`), a disabled LTC does not change the slice mask.
    pub fn partition(&self, fbp: u8) -> [u32; 2] {
        let Some(&ltcs) = self.ltc_masks.get(usize::from(fbp)) else {
            return [0; 2];
        };
        let present = self.fbp_mask >> fbp & 1 != 0;
        [u32::from(ltcs), if present { self.slice_mask } else { 0 }]
    }

    /// FBPA mask of one partition. Stock (`_nv044745rm`) does not check the partition number.
    fn partition_fbpas(&self, fbp: u8) -> Option<u32> {
        let [mask, per_fbp] = self.fbpas?;
        let shift = (u32::from(fbp) * per_fbp) & 0x3f;
        Some((u64::from(mask) >> shift) as u32 & ((1 << per_fbp) - 1))
    }
}

/// `0x20801346`: up to 120 queries of 0x20 bytes from offset 8, each a type, a status, a
/// partition and a mask. `layout` is `None` on GM107 and GM108, whose masks are constants.
pub fn fs_info(volta: bool, layout: Option<&L2Layout>, params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let count = usize::from(rd16(params, 0));
    if count > 0x78 || params.len() < 8 + 0x20 * count {
        return NvStatus::INVALID_ARGUMENT;
    }
    if count == 0 {
        return NvStatus(0x10006); // NV_WARN_NOTHING_TO_DO
    }
    for query in params[8..8 + 0x20 * count].as_chunks_mut::<0x20>().0 {
        let kind = rd16(query, 0);
        // Stock passes the low byte of the partition on, for each of these types.
        let fbp = rd32(query, 8) as u8;
        // The constants are from `_nv044755rm`, `_nv044746rm` and `_nv044744rm`.
        let [ltcs, slices] = layout.map_or([1, 0], |layout| layout.partition(fbp));
        let mask = match kind {
            2 | 5 => Some(ltcs),
            3 => Some(slices),
            4 => layout.map_or(Some(0), |layout| layout.partition_fbpas(fbp)),
            _ => None,
        };
        let result = match kind {
            2..=5 => mask.map_or(NvStatus::NOT_SUPPORTED, |mask| {
                wr32(query, 0xc, mask);
                NvStatus::OK
            }),
            1 | 0x12 => {
                let fbps = layout.map_or(0, |layout| layout.fbp_mask);
                wr64(query, 0x10, if kind == 1 { fbps.into() } else { 1 });
                NvStatus::OK
            }
            0xa if !volta => {
                wr32(query, 0xc, 0);
                INVALID_STATE
            }
            0xc if !volta => INVALID_STATE,
            // `_nv044985rm` refuses every LTC, and that ends the control.
            0xf if ltcs != 0 => return NvStatus::NOT_SUPPORTED,
            0xf => {
                wr64(query, 0x10, 0);
                NvStatus::OK
            }
            6 | 8 | 9 => {
                wr32(query, 0x10, 0);
                NvStatus::NOT_SUPPORTED
            }
            0xb | 0x10 => {
                wr64(query, 0x10, 0);
                NvStatus::NOT_SUPPORTED
            }
            // Also 0xd, 0xe, 0x11, and 0xa and 0xc on GV100: stock divergence SD-123.
            _ => NvStatus::NOT_SUPPORTED,
        };
        wr32(query, 4, result.0);
    }
    NvStatus::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gp100_regs(offset: u64) -> Option<u32> {
        Some(match offset {
            NUM_FBPS => 8,
            NUM_LTC_PER_FBP => 1,
            FUSE_FBP => 0x00,
            FUSE_LTC_FBP..=0x2_1d8c => 0x00,
            NUM_FBPAS => 16,
            NUM_FBPA_PER_FBP => 2,
            FUSE_FBIO => 0x0000,
            CBC_PARAM => 4 << 28,
            _ => return None,
        })
    }

    #[test]
    fn reads_gp100_and_partial_floorsweep_layouts() {
        // Unsupported architectures return None without touching registers.
        assert_eq!(L2Layout::read(0x110, |_| Some(0)), None);
        assert_eq!(L2Layout::read(0x160, |_| Some(0)), None);

        // Full 8-FBP Tesla P100 layout.
        let p100 = L2Layout::read(0x130, gp100_regs).expect("valid GP100 layout");
        assert_eq!(p100.partition(0), [0x1, 0xf]);
        assert_eq!(p100.partition(7), [0x1, 0xf]);
        assert_eq!(p100.partition(8), [0, 0]);
        assert_eq!(p100.partition_fbpas(0), Some(0x3));
        assert_eq!(p100.partition_fbpas(7), Some(0x3));

        // Disabled LTC on FBP 1 keeps slice mask intact (matching _nv044763rm);
        // disabled FBP 2 zeroes its slice mask.
        let fs = L2Layout::read(0x140, |off| match off {
            FUSE_FBP => Some(1 << 2),
            o if o == FUSE_LTC_FBP + 4 => Some(1),
            FUSE_FBIO => Some(0x000f), // partitions 0 and 1 fused off
            _ => gp100_regs(off),
        })
        .expect("floorswept GV100");
        assert_eq!(fs.partition(1), [0x0, 0xf]);
        assert_eq!(fs.partition(2), [0x1, 0x0]);
        assert_eq!(fs.partition_fbpas(0), Some(0));
        assert_eq!(fs.partition_fbpas(2), Some(0x3));

        // PRI fault on any required register yields None.
        assert_eq!(
            L2Layout::read(0x130, |off| if off == CBC_PARAM {
                Some(0xbadf_5000)
            } else {
                gp100_regs(off)
            }),
            None
        );
    }

    #[test]
    fn fs_info_handles_all_query_types_and_guards_short_buffers() {
        let p100 = L2Layout::read(0x130, gp100_regs).unwrap();

        // Short buffers (< 8 B or truncated query array) and count > 120 fail with INVALID_ARGUMENT.
        for len in [0usize, 1, 7] {
            let mut short = [0u8; 8];
            assert_eq!(
                fs_info(false, Some(&p100), &mut short[..len]),
                NvStatus::INVALID_ARGUMENT
            );
        }
        let mut empty = [0u8; 8];
        assert_eq!(fs_info(false, Some(&p100), &mut empty), NvStatus(0x10006));
        let mut too_many = [0u8; 8];
        too_many[0..2].copy_from_slice(&121u16.to_le_bytes());
        assert_eq!(
            fs_info(false, Some(&p100), &mut too_many),
            NvStatus::INVALID_ARGUMENT
        );

        // Multi-query batch covering kinds 1, 2, 3, 4, 0xa, 0xc, 0x12.
        let kinds: [u16; 7] = [1, 2, 3, 4, 0xa, 0xc, 0x12];
        let mut buf = [0u8; 8 + 7 * 0x20];
        buf[0..2].copy_from_slice(&(kinds.len() as u16).to_le_bytes());
        for (i, &k) in kinds.iter().enumerate() {
            let base = 8 + i * 0x20;
            buf[base..base + 2].copy_from_slice(&k.to_le_bytes());
            wr32(&mut buf, base + 8, 3);
        }
        assert_eq!(fs_info(false, Some(&p100), &mut buf), NvStatus::OK);
        // kind 1 (FBP mask): 0xff at +0x10
        assert_eq!(rd32(&buf, 8 + 4), NvStatus::OK.0);
        assert_eq!(rd32(&buf, 8 + 0x10), 0xff);
        // kind 2 (LTC mask): 1 at +0x0c
        assert_eq!(rd32(&buf, 8 + 0x20 + 0x0c), 1);
        // kind 3 (slice mask): 0xf at +0x0c
        assert_eq!(rd32(&buf, 8 + 2 * 0x20 + 0x0c), 0xf);
        // kind 4 (FBPA mask): 0x3 at +0x0c
        assert_eq!(rd32(&buf, 8 + 3 * 0x20 + 0x0c), 0x3);
        // kind 0xa and 0xc return INVALID_STATE on non-Volta, NOT_SUPPORTED on Volta.
        assert_eq!(rd32(&buf, 8 + 4 * 0x20 + 4), INVALID_STATE.0);
        assert_eq!(rd32(&buf, 8 + 5 * 0x20 + 4), INVALID_STATE.0);
        // kind 0x12 writes 1 at +0x10.
        assert_eq!(rd32(&buf, 8 + 6 * 0x20 + 0x10), 1);

        assert_eq!(fs_info(true, Some(&p100), &mut buf), NvStatus::OK);
        assert_eq!(rd32(&buf, 8 + 4 * 0x20 + 4), NvStatus::NOT_SUPPORTED.0);
        assert_eq!(rd32(&buf, 8 + 5 * 0x20 + 4), NvStatus::NOT_SUPPORTED.0);

        // Kind 0xf aborts the whole control when ltcs != 0, and succeeds when ltcs == 0 (fbp 8).
        let mut qf = [0u8; 8 + 0x20];
        qf[0..2].copy_from_slice(&1u16.to_le_bytes());
        qf[8..10].copy_from_slice(&0xfu16.to_le_bytes());
        wr32(&mut qf, 16, 0);
        assert_eq!(
            fs_info(false, Some(&p100), &mut qf),
            NvStatus::NOT_SUPPORTED
        );
        wr32(&mut qf, 16, 8);
        assert_eq!(fs_info(false, Some(&p100), &mut qf), NvStatus::OK);
        assert_eq!(rd32(&qf, 12), NvStatus::OK.0);
    }

    fn sample_regs(offset: u64, fbpa_ok: bool) -> Option<u32> {
        match offset {
            NUM_FBPS => Some(4),
            NUM_LTC_PER_FBP => Some(2),
            CBC_PARAM => Some(4 << 28), // 4 slices/LTC * 2 LTCs = 8 slices -> mask 0xff
            FUSE_FBP => Some(0b0100),   // FBP 2 disabled; FBPs 0, 1, 3 present -> mask 0b1011
            x if x == FUSE_LTC_FBP => Some(0b00), // FBP 0: both LTCs enabled -> 0b11
            x if x == FUSE_LTC_FBP + 4 => Some(0b01), // FBP 1: LTC 0 disabled -> 0b10
            x if x == FUSE_LTC_FBP + 8 => Some(0b11), // FBP 2: both LTCs disabled -> 0b00
            x if x == FUSE_LTC_FBP + 12 => Some(0b10), // FBP 3: LTC 1 disabled -> 0b01
            NUM_FBPAS => fbpa_ok.then_some(8),
            NUM_FBPA_PER_FBP => fbpa_ok.then_some(2),
            FUSE_FBIO => fbpa_ok.then_some(0b0010_0100), // enabled: 0b1101_1011
            _ => None,
        }
    }

    #[test]
    fn read_validates_arch_registers_bounds_and_decodes_partitions() {
        // Unsupported architecture returns None without reading registers.
        assert_eq!(L2Layout::read(0x110, |_| panic!("should not read")), None);
        assert_eq!(L2Layout::read(0x160, |_| panic!("should not read")), None);

        // PRI fault (0xbad.....) and u32::MAX on fuse registers are rejected independently of
        // count/slice bounds.
        for reg in [FUSE_FBP, FUSE_LTC_FBP] {
            for fault in [0xbadf_1200, u32::MAX] {
                assert_eq!(
                    L2Layout::read(0x140, |o| if o == reg {
                        Some(fault)
                    } else {
                        sample_regs(o, true)
                    }),
                    None
                );
            }
        }
        assert_eq!(
            L2Layout::read(0x140, |o| match o {
                NUM_FBPS => Some(0),
                _ => sample_regs(o, true),
            }),
            None
        );
        assert_eq!(
            L2Layout::read(0x140, |o| match o {
                NUM_FBPS => Some(9),
                _ => sample_regs(o, true),
            }),
            None
        );
        assert_eq!(
            L2Layout::read(0x140, |o| match o {
                NUM_LTC_PER_FBP => Some(9),
                CBC_PARAM => Some(3 << 28), // 27 slices (< 32) so only ltcs > 8 rejects
                _ => sample_regs(o, true),
            }),
            None
        );
        assert_eq!(
            L2Layout::read(0x140, |o| match o {
                CBC_PARAM => Some(0),
                _ => sample_regs(o, true),
            }),
            None
        );

        // Valid GV100 read with FBPA registers present.
        let layout = L2Layout::read(0x140, |o| sample_regs(o, true)).unwrap();
        assert_eq!(layout.partition(0), [0b11, 0xff]);
        // Disabled LTC in FBP 1 does not change the slice mask.
        assert_eq!(layout.partition(1), [0b10, 0xff]);
        // Disabled FBP 2 has 0 slice mask.
        assert_eq!(layout.partition(2), [0b00, 0]);
        assert_eq!(layout.partition(3), [0b01, 0xff]);
        assert_eq!(layout.partition(8), [0, 0]);

        // Disabled FBP suppresses slice_mask to 0 even if its LTC fuse still shows an enabled bit.
        let disabled_fbp = L2Layout::read(0x140, |o| match o {
            x if x == FUSE_LTC_FBP + 8 => Some(0b10),
            _ => sample_regs(o, true),
        })
        .unwrap();
        assert_eq!(disabled_fbp.partition(2), [0b01, 0]);

        // FBPAs enabled = !0b0010_0100 & 0xff = 0b1101_1011 -> pairs [11, 10, 01, 11]
        assert_eq!(layout.partition_fbpas(0), Some(0b11));
        assert_eq!(layout.partition_fbpas(1), Some(0b10));
        assert_eq!(layout.partition_fbpas(2), Some(0b01));
        assert_eq!(layout.partition_fbpas(3), Some(0b11));

        // Missing FBPA reads still yield a valid layout with fbpas = None.
        let no_fbpa = L2Layout::read(0x130, |o| sample_regs(o, false)).unwrap();
        assert_eq!(no_fbpa.partition(0), [0b11, 0xff]);
        assert_eq!(no_fbpa.partition_fbpas(0), None);
    }

    #[test]
    fn fs_info_validates_header_and_dispatches_all_query_kinds() {
        use crate::le::idx::{put_u16, put_u32, u32 as get_u32, u64 as get_u64};

        let layout = L2Layout::read(0x140, |o| sample_regs(o, true)).unwrap();
        let no_fbpa = L2Layout::read(0x120, |o| sample_regs(o, false)).unwrap();

        // Count == 0 -> NV_WARN_NOTHING_TO_DO (0x10006).
        let mut empty = [0u8; 8];
        assert_eq!(fs_info(true, Some(&layout), &mut empty), NvStatus(0x10006));

        // Count > 0x78 (with a full-sized buffer) or undersized buffer -> INVALID_ARGUMENT.
        let mut bad_count = [0u8; 8 + 0x20 * 0x79];
        put_u16(&mut bad_count, 0, 0x79);
        assert_eq!(
            fs_info(true, Some(&layout), &mut bad_count),
            NvStatus::INVALID_ARGUMENT
        );
        let mut short = [0u8; 8 + 0x1f];
        put_u16(&mut short, 0, 1);
        assert_eq!(
            fs_info(true, Some(&layout), &mut short),
            NvStatus::INVALID_ARGUMENT
        );

        // Batch of queries on non-Volta with valid layout: kinds 1, 2, 3, 4, 5, 0x12, 0xa, 0xc, 0xf(empty fbp), 6, 0xb, 0x11.
        const KINDS: &[(u16, u32)] = &[
            (1, 0),
            (2, 1),
            (3, 1),
            (4, 1),
            (5, 3),
            (0x12, 0),
            (0xa, 0),
            (0xc, 0),
            (0xf, 2), // FBP 2 has ltcs == 0 -> OK and u64 0
            (6, 0),
            (0xb, 0),
            (0x11, 0),
        ];
        let mut params = [0xaau8; 8 + 0x20 * KINDS.len()];
        put_u16(&mut params, 0, KINDS.len() as u16);
        for (i, &(kind, fbp)) in KINDS.iter().enumerate() {
            let at = 8 + i * 0x20;
            put_u16(&mut params, at, kind);
            put_u32(&mut params, at + 8, fbp);
        }
        assert_eq!(fs_info(false, Some(&layout), &mut params), NvStatus::OK);

        let q = |i: usize| &params[8 + i * 0x20..8 + (i + 1) * 0x20];
        assert_eq!(
            (get_u32(q(0), 4), get_u64(q(0), 0x10)),
            (NvStatus::OK.0, 0b1011)
        );
        assert_eq!(
            (get_u32(q(1), 4), get_u32(q(1), 0xc)),
            (NvStatus::OK.0, 0b10)
        );
        assert_eq!(
            (get_u32(q(2), 4), get_u32(q(2), 0xc)),
            (NvStatus::OK.0, 0xff)
        );
        assert_eq!(
            (get_u32(q(3), 4), get_u32(q(3), 0xc)),
            (NvStatus::OK.0, 0b10)
        );
        assert_eq!(
            (get_u32(q(4), 4), get_u32(q(4), 0xc)),
            (NvStatus::OK.0, 0b01)
        );
        assert_eq!((get_u32(q(5), 4), get_u64(q(5), 0x10)), (NvStatus::OK.0, 1));
        assert_eq!((get_u32(q(6), 4), get_u32(q(6), 0xc)), (INVALID_STATE.0, 0));
        assert_eq!(get_u32(q(7), 4), INVALID_STATE.0);
        assert_eq!((get_u32(q(8), 4), get_u64(q(8), 0x10)), (NvStatus::OK.0, 0));
        assert_eq!(
            (get_u32(q(9), 4), get_u32(q(9), 0x10)),
            (NvStatus::NOT_SUPPORTED.0, 0)
        );
        assert_eq!(
            (get_u32(q(10), 4), get_u64(q(10), 0x10)),
            (NvStatus::NOT_SUPPORTED.0, 0)
        );
        assert_eq!(get_u32(q(11), 4), NvStatus::NOT_SUPPORTED.0);

        // On Volta, 0xa and 0xc return NOT_SUPPORTED; kind 4 with fbpas=None returns NOT_SUPPORTED;
        // kind 0xf with ltcs != 0 aborts the whole control with NOT_SUPPORTED before later entries.
        let mut volta_params = [0u8; 8 + 0x20 * 3];
        put_u16(&mut volta_params, 0, 3);
        put_u16(&mut volta_params, 8, 0xa);
        put_u16(&mut volta_params, 8 + 0x20, 0xc);
        put_u16(&mut volta_params, 8 + 0x40, 4);
        assert_eq!(
            fs_info(true, Some(&no_fbpa), &mut volta_params),
            NvStatus::OK
        );
        assert_eq!(get_u32(&volta_params, 8 + 4), NvStatus::NOT_SUPPORTED.0);
        assert_eq!(
            get_u32(&volta_params, 8 + 0x20 + 4),
            NvStatus::NOT_SUPPORTED.0
        );
        assert_eq!(
            get_u32(&volta_params, 8 + 0x40 + 4),
            NvStatus::NOT_SUPPORTED.0
        );

        let mut abort_0xf = [0xaau8; 8 + 0x20 * 2];
        put_u16(&mut abort_0xf, 0, 2);
        put_u16(&mut abort_0xf, 8, 0xf);
        put_u32(&mut abort_0xf, 8 + 8, 0); // FBP 0 has ltcs = 0b11 != 0
        put_u16(&mut abort_0xf, 8 + 0x20, 1); // valid query that must remain untouched
        assert_eq!(
            fs_info(true, Some(&layout), &mut abort_0xf),
            NvStatus::NOT_SUPPORTED
        );
        assert!(abort_0xf[8 + 0x20 + 2..].iter().all(|&b| b == 0xaa));

        // GM107/GM108 fallback (layout == None): kind 1 -> 0, kind 2 -> 1, kind 3 -> 0, kind 4 -> 0.
        let mut gm107 = [0xaau8; 8 + 0x20 * 4];
        put_u16(&mut gm107, 0, 4);
        for (i, kind) in [1u16, 2, 3, 4].iter().enumerate() {
            put_u16(&mut gm107, 8 + i * 0x20, *kind);
        }
        assert_eq!(fs_info(false, None, &mut gm107), NvStatus::OK);
        assert_eq!(
            (get_u32(&gm107, 8 + 4), get_u64(&gm107, 8 + 0x10)),
            (NvStatus::OK.0, 0)
        );
        assert_eq!(
            (
                get_u32(&gm107, 8 + 0x20 + 4),
                get_u32(&gm107, 8 + 0x20 + 0xc)
            ),
            (NvStatus::OK.0, 1)
        );
        assert_eq!(
            (
                get_u32(&gm107, 8 + 0x40 + 4),
                get_u32(&gm107, 8 + 0x40 + 0xc)
            ),
            (NvStatus::OK.0, 0)
        );
        assert_eq!(
            (
                get_u32(&gm107, 8 + 0x60 + 4),
                get_u32(&gm107, 8 + 0x60 + 0xc)
            ),
            (NvStatus::OK.0, 0)
        );
    }
}
