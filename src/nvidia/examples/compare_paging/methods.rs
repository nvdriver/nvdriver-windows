//! Structural checks on ordinary paging commands. Reconstructed operands
//! are counted separately. No source bytes from the allocation are needed.
#[path = "requests.rs"]
mod requests;
use nv_win_core::{
    mmu::update::{Entry, Level, Policy, Segment, Update},
    paging::{
        builder::{Engine, Packet},
        fill::Format,
        paired::{Bank, Mapping, Pair},
        table::{Flush, Physical, Root, Source, Tracking},
        Batches, Command, Identity, DMA_SIZE, PRIVATE_SIZE,
    },
    scheduler::semaphore::Descriptor,
};

// The copy operation reads its source via the GPU address. Only the
// payload length affects the method packet. Unmapped entries exercise
// the ordinary staging path without importing a single captured PTE.
#[derive(Default)]
struct NoMappings {
    runs: usize,
    extent: Option<(u64, u64)>,
}
impl Source for NoMappings {
    fn entry(&self, _: bool, _: u32) -> Entry {
        Entry::default()
    }
    fn resolve(&self, _: u32) -> Segment {
        unreachable!("unmapped source")
    }
    fn record(&mut self, address: u64, bytes: u64) {
        self.runs += 1;
        self.extent = Some((address, bytes));
    }
}

const WIDTHS: [u8; 4] = [1, 2, 4, 8];
const COPY: usize = 0;
const CLEAR: usize = 1;
const FLUSH: usize = 2;
const FILL: usize = 3;
const PAIRED: usize = 4;

#[derive(Default, Debug)]
pub struct Report {
    // Table copy, table clear, invalidate, virtual fill, paired sync. Width arrays
    // separately use the order 1, 2, 4, 8 bytes per element.
    packets: [usize; 5],
    words: usize,
    reconstructed_words: usize,
    differing_words: [usize; 5],
    position_masks: [u32; 5],
    unique_widths: [usize; 4],
    all_width_differences: [usize; 4],
    pub rejected: usize,
    pub unresolved_fills: usize,
    inputs: requests::Coverage,
}

fn fresh() -> Packet {
    Packet {
        device: 1,
        cursor: 4096,
        offset: 0,
        capacity: DMA_SIZE,
        engine: Engine {
            member: 0,
            virtual_context: true,
            paging_flags: 0x1020e,
            wide_signal: true,
        },
    }
}

impl Report {
    pub fn failed(&self) -> bool {
        self.inputs.failed()
            || self.rejected != 0
            || self.unresolved_fills != 0
            || self.differing_words != [0; 5]
    }

    fn compare(&mut self, kind: usize, inputs: usize, expected: &[u32], observed: &[u32]) {
        self.packets[kind] += 1;
        self.words += observed.len();
        self.reconstructed_words += inputs;
        for (i, (a, b)) in expected.iter().zip(observed).enumerate() {
            if a != b {
                self.differing_words[kind] += 1;
                self.position_masks[kind] |= 1 << i;
            }
        }
    }

    /// Single-pass, zero-pattern fills. Never fit a format silently.
    /// Even when the allocation width is known, retain aggregate
    /// differences against all four alternatives.
    fn fill(&mut self, r: &[u32], declared: u64) -> Option<()> {
        if declared != 0 && !WIDTHS.iter().any(|&w| u64::from(w) == declared) {
            return None;
        }
        let dst = u64::from(r[1]) << 32 | u64::from(r[2]);
        let mut candidates = [[0u32; 257]; 4];
        let mut support = [0; 4];
        for (i, &width) in WIDTHS.iter().enumerate() {
            let command = Command::Fill {
                dst,
                bytes: u64::from(r[15]),
                pattern: 0,
                format: Format { width, selector: 0 },
            };
            let n = fresh()
                .write(
                    command,
                    0x10000,
                    &mut 0,
                    &mut candidates[i],
                    &mut [0; PRIVATE_SIZE],
                )
                .ok()?;
            if n != 84 {
                return None;
            }
            support[i] = candidates[i].iter().zip(r).filter(|(a, b)| a != b).count();
        }
        for (total, d) in self.all_width_differences.iter_mut().zip(support) {
            *total += d
        }
        let selected = if declared != 0 {
            WIDTHS.iter().position(|&w| u64::from(w) == declared)?
        } else {
            let mut possible = (0..4).filter(|&i| support[i] == 0);
            let Some(first) = possible.next().filter(|_| possible.next().is_none()) else {
                self.unresolved_fills += 1;
                return Some(());
            };
            self.unique_widths[first] += 1;
            first
        };
        self.compare(FILL, 3, &candidates[selected][..21], r);
        Some(())
    }

    // Independently sampled channel, scheduler descriptor and private
    // sequence. Never select the bank by the observed target address.
    fn paired(&mut self, line: &str) -> Option<()> {
        let mut fields = line.split_ascii_whitespace();
        let mut next = || fields.next()?.parse::<u64>().ok();
        macro_rules! value {
            () => {
                u32::try_from(next()?).ok()?
            };
        }
        if value!() != 4 {
            return None;
        }
        let mut channel = Tracking {
            base: next()?,
            rows: value!(),
            next: value!(),
        };
        let generation = value!();
        let extended = match value!() {
            0 => false,
            1 => true,
            _ => return None,
        };
        let mapping = Mapping {
            base: next()?,
            mapped_bytes: u64::from(value!()) * 4,
            descriptor: Descriptor {
                base_words: value!(),
                count: value!(),
                stride_bytes: value!(),
            },
            engines: value!(),
            engine: value!(),
        };
        let bank = match value!() {
            0 => Bank::Register,
            1 => Bank::Release,
            _ => return None,
        };
        let pair = Pair {
            mapping,
            bank,
            sequence: value!(),
            generation,
            extended,
        };
        let mut expected = [0u32; 28];
        let n = pair.encode(&mut channel, &mut expected).ok()?;
        let mut observed = [0u32; 24];
        for w in &mut observed[..n] {
            *w = value!();
        }
        if fields.next().is_some() {
            return None;
        }
        self.compare(PAIRED, 0, &expected[..n], &observed[..n]);
        Some(())
    }

    pub fn row(&mut self, line: &str) -> Option<()> {
        if line.split_ascii_whitespace().next() == Some("4") {
            return self.paired(line);
        }
        if line.split_ascii_whitespace().next() == Some("3") {
            return self.request(line);
        }
        let mut fields = line.split_ascii_whitespace();
        let mut next = || fields.next()?.parse::<u64>().ok();
        if next()? != 2 {
            return None;
        }
        let begin = next()?;
        let gap = next()?;
        let tracking = next()?;
        let token = u32::try_from(next()?).ok()?;
        let width = next()?;
        let r = fields
            .take(23)
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let source = begin.checked_sub(gap)?;
        if begin >= 1 << 40
            || begin & 3 != 0
            || gap % 8 != 0
            || gap > u64::from(DMA_SIZE)
            || source < 4096
        {
            return None;
        }
        if r.len() == 21 && gap == 0 {
            return self.fill(&r, width);
        }
        if width != 0 {
            return None;
        }
        let mut b = Batches::<1>::default();
        let mut p = [0; PRIVATE_SIZE];
        let mut w = vec![0u32; DMA_SIZE as usize / 4];
        // The adapter can start its next command partway into a page.
        // Rebase only the scratch producer, then undo the displacement
        // using the independently observed DMA cursor.
        let id = Identity {
            context: 1,
            private: 1,
            base: source & !4095,
        };
        let at = gap as usize / 4;
        let (kind, inputs) = match (r.len(), gap) {
            (16, n) => {
                let clear = n == 0;
                let count = if clear { r[12] } else { (n / 8) as u32 };
                if count == 0 || count >= 0x80000 {
                    return None;
                }
                let d = if clear { 8 } else { 4 };
                let table = u64::from(r[d]) << 32 | u64::from(r[d + 1]);
                let mut input = NoMappings::default();
                let args = Physical {
                    table,
                    policy: Policy::default(),
                    allocation: None,
                    source: &mut input,
                    request: Update {
                        level: Level::Leaf,
                        start: 0,
                        count,
                        progress: 0,
                        flags: u32::from(clear),
                        protection: 0,
                        allocation_offset: 0,
                        first_va: 0,
                    },
                };
                let made = b.stage(id, &mut fresh(), args, &mut w, &mut p).ok()?;
                if made.more
                    || input.runs != 1
                    || input.extent != Some((table, u64::from(count) * 8))
                {
                    return None;
                }
                if clear {
                    (CLEAR, 3)
                } else {
                    let encoded = (u64::from(w[at + 13]) << 32) | u64::from(w[at + 11]);
                    let translated = encoded.checked_add(source & 4095)?;
                    w[at + 11] = translated as u32;
                    w[at + 13] = (translated >> 32) as u32;
                    (COPY, 2)
                }
            }
            (22, 0) => {
                let start = (u64::from(r[14]) << 32) | u64::from(r[13] & 0xfffff000);
                let log = r[13] & 63;
                if log >= 32 || tracking == 0 {
                    return None;
                }
                let root = Root {
                    address: (u64::from(r[16] & 0x07ff_ffff) << 32)
                        | u64::from(r[15] & 0xffff_f000),
                    aperture: 0,
                };
                let mut channel = Tracking {
                    base: tracking,
                    rows: 4,
                    next: token,
                };
                let f = Flush {
                    generation: 0x1b0,
                    extended: true,
                    invalidate_flag: true,
                    root: Some(root),
                    start,
                    end: start.wrapping_add(4096u64 << log),
                    channel: &mut channel,
                };
                b.flush(id, &mut fresh(), f, &mut w, &mut p).ok()?;
                (FLUSH, 4)
            }
            _ => return None,
        };
        let desc = u64::from_le_bytes(p[0x590..0x598].try_into().ok()?);
        if desc != ((id.base + gap) | ((r.len() as u64) << 42)) {
            return None;
        }
        self.compare(kind, inputs, w.get(at..at + r.len())?, &r);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILL_1: [u32; 21] = [
        0x20048100, 1, 0x400000, 1, 0x400000, 0x200381c0, 0, 0, 4, 0x20048100, 1, 0x400000, 1,
        0x400000, 0x20048104, 4096, 4096, 4096, 1, 0x200180c0, 0x04000586,
    ];
    const TABLE: [u32; 16] = [
        0x20028098, 0, 0, 0x20068102, 1, 0x57660000, 0xfffff000, 0xfffff000, 128, 1, 0x20018101,
        0x400000, 0x20018100, 0, 0x200180c0, 0x2186,
    ];
    const INVALIDATE: [u32; 22] = [
        0x20038090, 0x75, 0x43219060, 0x12345678, 0x200180c0, 0xc, 0x20058017, 0x43219060, 0x75,
        0x12345678, 0, 0, 0x2004800a, 0x34567002, 0, 0x345672a0, 0x48000012, 0x2004800a, 0, 0, 0,
        0x80000000,
    ];

    fn replay(begin: u64, gap: u64, width: u64, words: &[u32]) -> Option<Report> {
        let mut report = Report::default();
        let row = [2, begin, gap, 0x75_4321_9000, 0x12345678, width]
            .into_iter()
            .chain(words.iter().copied().map(u64::from))
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        report.row(&row)?;
        Some(report)
    }

    #[test]
    fn paired_methods_require_all_independent_fields_and_compare_every_word() {
        let mut line: Vec<u64> = vec![
            4,
            0x8755_400000,
            4,
            35,
            432,
            1,
            0x1234_567000,
            16384,
            592,
            4,
            32,
            1,
            0,
            1,
            9,
            0x20038090,
            0x87,
            0x55400060,
            35,
            0x200180c0,
            12,
            0x20058017,
            0x55400060,
            0x87,
            35,
            0,
            0,
            0x20050017,
            0x34567980,
            0x12,
            9,
            0,
            0x100001,
            0x20050017,
            0x345679a0,
            0x12,
            10,
            0,
            0x1000,
        ];
        let run = |a: &[u64]| {
            let mut r = Report::default();
            r.row(&a.iter().map(u64::to_string).collect::<Vec<_>>().join(" "))?;
            Some(r)
        };
        let r = run(&line).unwrap();
        assert_eq!(
            (r.packets[PAIRED], r.words, r.reconstructed_words),
            (1, 24, 0)
        );
        assert!(!r.failed());
        for n in 0..line.len() {
            assert!(run(&line[..n]).is_none());
        }
        for i in 0..24 {
            line[i + 15] ^= 1;
            let r = run(&line).unwrap();
            assert!(r.failed());
            assert_eq!(r.position_masks[PAIRED], 1 << i);
            line[i + 15] ^= 1;
        }
        line[13] = 0;
        assert_eq!(
            run(&line).unwrap().position_masks[PAIRED],
            (1 << 13) | (1 << 19)
        );
        line[13] = 2;
        assert!(run(&line).is_none());
    }

    #[test]
    fn an_inferred_width_cannot_hide_a_declared_format_mismatch() {
        let r = replay(0x400118, 0, 0, &FILL_1).unwrap();
        assert!(!r.failed());
        assert_eq!(r.unique_widths, [1, 0, 0, 0]);
        assert_eq!(r.all_width_differences, [0, 2, 2, 2]);
        let r = replay(0x400118, 0, 4, &FILL_1).unwrap();
        assert!(r.failed());
        assert_eq!(r.differing_words[FILL], 2);
        assert_eq!(r.position_masks[FILL], (1 << 8) | (1 << 17));
        assert_eq!(r.unique_widths, [0; 4]);
        assert!(!replay(0x400118, 0, 1, &FILL_1).unwrap().failed());
        let mut broken = FILL_1;
        broken[17] = 1024;
        let r = replay(0x400118, 0, 0, &broken).unwrap();
        assert_eq!(r.unresolved_fills, 1);
        assert!(r.failed());
        broken[8] = 0x30004;
        assert_eq!(
            replay(0x400118, 0, 0, &broken).unwrap().unique_widths,
            [0, 0, 1, 0]
        );
    }

    #[test]
    fn checks_sources_synchronization_and_method_boundaries() {
        let r = replay(0x400080, 128, 0, &TABLE).unwrap();
        assert!(!r.failed());
        assert_eq!((r.words, r.reconstructed_words), (16, 2));
        let r = replay(0x4000c0, 0, 0, &INVALIDATE).unwrap();
        assert!(!r.failed());
        assert_eq!((r.words, r.reconstructed_words), (22, 4));
        for i in [0, 2, 3, 7, 9, 21] {
            let mut bad = INVALIDATE;
            bad[i] ^= 1;
            let r = replay(0x4000c0, 0, 0, &bad).unwrap();
            assert_eq!(r.position_masks[FLUSH], 1 << i);
            assert!(r.failed());
        }
        let r = replay(0x400088, 128, 0, &TABLE).unwrap();
        assert_eq!(r.position_masks[COPY], 1 << 11);
        let mut moved = TABLE;
        moved[11] += 8;
        assert!(!replay(0x400088, 128, 0, &moved).unwrap().failed());
        assert!(replay(0x400080, 120, 0, &TABLE).unwrap().failed());
        assert!(replay(0x400080, 124, 0, &TABLE).is_none());
        assert!(replay(0x400080, 128, 1, &TABLE).is_none());
        assert!(replay(0x4000c0, 8, 0, &INVALIDATE).is_none());
        assert!(replay(0x400080, 128, 0, &TABLE[..15]).is_none());
        assert!(replay(0x4000c0, 0, 0, &[0; 23]).is_none());
    }
    #[test]
    fn constant_table_clear_reports_one_tracked_destination() {
        let clear = [
            0x20028098, 0, 0, 0x200381c0, 0, 0, 0x01130054, 0x20068102, 1, 0x57660000, 0xfffff000,
            0xfffff000, 16, 1, 0x200180c0, 0x2586,
        ];
        let r = replay(0x400000, 0, 0, &clear).unwrap();
        assert_eq!(r.packets[CLEAR], 1);
        assert!(!r.failed());
        let mut bad = clear;
        bad[4] = 8;
        assert_eq!(
            replay(0x400000, 0, 0, &bad).unwrap().position_masks[CLEAR],
            1 << 4
        );
    }
    fn from_request(fields: &[u64], words: &[u32]) -> Option<Report> {
        let mut report = Report::default();
        let row = fields
            .iter()
            .copied()
            .chain(words.iter().copied().map(u64::from))
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        report.row(&row)?;
        Some(report)
    }

    #[test]
    fn independent_root_detects_operand_substitution_and_all_method_changes() {
        let fields = [
            3,
            12,
            0x400000,
            192,
            3904,
            0,
            0x75_4321_9000,
            0x12345678,
            0x12_3456_7000,
            0,
            0x34567000,
            0x3456e000,
            0x4000c0,
            0,
            88,
            0,
            0,
        ];
        let r = from_request(&fields, &INVALIDATE).unwrap();
        assert!(!r.failed());
        assert_eq!((r.words, r.reconstructed_words), (22, 0));
        for i in 0..22 {
            let mut observed = INVALIDATE;
            observed[i] ^= if i == 15 { 0x1000 } else { 1 };
            let report = from_request(&fields, &observed).unwrap();
            assert!(report.failed());
            assert_eq!(report.position_masks[FLUSH], 1 << i);
        }
        for i in 12..17 {
            let mut bad = fields;
            bad[i] ^= 1;
            assert!(from_request(&bad, &INVALIDATE).unwrap().failed());
        }
        for i in 0..fields.len() {
            assert!(from_request(&fields[..i], &INVALIDATE).is_none());
        }
    }
    #[test]
    fn update_uses_initial_capacity_progress_and_actual_cursor() {
        let mut fields = [
            3,
            11,
            0x400000,
            0xc0,
            2176,
            2,
            0,
            5,
            24,
            0x15765ffc8,
            0,
            1,
            0x400140,
            128,
            192,
            0xc01e0001,
            18,
        ];
        let mut observed = TABLE;
        observed[11] = 0x4000c0;
        let report = from_request(&fields, &observed).unwrap();
        assert!(!report.failed(), "{report:?}");
        assert_eq!(report.reconstructed_words, 0);
        for i in 0..observed.len() {
            let mut bad = observed;
            bad[i] ^= 1;
            let r = from_request(&fields, &bad).unwrap();
            assert_eq!(r.position_masks[COPY], 1 << i);
        }
        fields[10] = 1;
        assert!(from_request(&fields, &observed).is_none());
        fields[10] = 0;
        fields[4] += 8;
        assert!(from_request(&fields, &observed).unwrap().failed());
    }
    #[test]
    fn fill_uses_supplied_allocation_metadata_and_accounts_for_dma_padding() {
        let fields = [
            3,
            9,
            0x400000,
            4012,
            4096,
            0,
            0x100400000,
            8192,
            0,
            0,
            1,
            0,
            4096,
            8192,
            0x400fac,
            0,
            92,
            0,
            4,
        ];
        let report = from_request(&fields, &FILL_1).unwrap();
        assert!(!report.failed(), "{report:?}");
        for i in [1, 2, 8, 15, 16, 17] {
            let mut bad = FILL_1;
            bad[i] ^= 1;
            assert_eq!(
                from_request(&fields, &bad).unwrap().position_masks[FILL],
                1 << i
            );
        }
        let mut bad = fields;
        bad[13] = 4096;
        assert!(from_request(&bad, &FILL_1).unwrap().failed());
        bad[10] = 0;
        assert!(from_request(&bad, &FILL_1).is_none());
    }
    #[test]
    fn repeated_clear_needs_absence_of_a_valid_first_entry() {
        let mut fields = [
            3,
            11,
            0x400000,
            0,
            4096,
            1,
            0,
            5,
            17,
            0x15765ffd0,
            1,
            0,
            0x400000,
            0,
            64,
            0,
            17,
        ];
        let clear = [
            0x20028098, 0, 0, 0x200381c0, 0, 0, 0x01130054, 0x20068102, 1, 0x57660000, 0xfffff000,
            0xfffff000, 16, 1, 0x200180c0, 0x2586,
        ];
        let good = from_request(&fields, &clear).unwrap();
        assert!(!good.failed());
        assert_eq!(good.packets[CLEAR], 1);
        fields[9] += 8;
        assert_eq!(
            from_request(&fields, &clear).unwrap().position_masks[CLEAR],
            1 << 9
        );
        fields[11] = 1;
        assert!(from_request(&fields, &clear).is_none());
    }
}
