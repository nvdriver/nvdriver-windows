//! Operands sampled independently of the instruction being checked.
//! Keep these counts separate from structural, output-derived replay.
use super::*;
use nv_win_core::paging::fill::{Request, Surface};

#[derive(Default, Debug)]
pub(super) struct Coverage {
    packets: [usize; 4],
    partial: usize,
    // Per-operation differences in method address, staged prefix, cursor
    // delta, status and final multipass position, in that order.
    response: [[usize; 5]; 4],
    word_masks: [u32; 4],
}

impl Coverage {
    pub(super) fn failed(&self) -> bool {
        self.response != [[0; 5]; 4] || self.word_masks != [0; 4]
    }
}

struct Input<'a>(std::str::SplitAsciiWhitespace<'a>);
impl Input<'_> {
    fn number<T: std::str::FromStr>(&mut self) -> Option<T> {
        self.0.next()?.parse().ok()
    }
}

impl Report {
    pub(super) fn request(&mut self, line: &str) -> Option<()> {
        let mut input = Input(line.split_ascii_whitespace());
        if input.number::<u8>()? != 3 {
            return None;
        }
        let operation = input.number::<u32>()?;
        let base = input.number::<u64>()?;
        let offset = input.number::<u32>()?;
        let capacity = input.number::<u32>()?;
        let progress = input.number::<u32>()?;
        if base == 0
            || base & 4095 != 0
            || base > (1 << 40) - u64::from(DMA_SIZE)
            || offset & 3 != 0
            || (offset != 0 && offset & 4095 == 0)
            || offset >= DMA_SIZE
            || capacity > DMA_SIZE - offset
        {
            return None;
        }
        let id = Identity {
            base,
            context: 1,
            private: 1,
        };
        let mut batch = Batches::<1>::default();
        let mut packet = Packet {
            capacity,
            ..fresh()
        };
        let mut p = [0; PRIVATE_SIZE];
        let mut out = vec![0u32; capacity as usize / 4];
        // Encode an isolated operation at the allocation base. The actual
        // cursor is applied to the copy source and page-end pad below.
        // No fabricated preceding descriptors or memory contents.
        let (kind, after, more, words) = match operation {
            11 => {
                let level = match input.number::<u32>()? {
                    0 => Level::Leaf,
                    1 => Level::Middle,
                    2 => Level::Upper,
                    _ => return None,
                };
                let start = input.number::<u32>()?;
                let count = input.number::<u32>()?;
                let table = input.number::<u64>()?;
                let flags = input.number::<u32>()?;
                // The diagnostic cannot distinguish a repeated valid
                // leaf from a constant fill without the original entry.
                let valid = input.number::<u8>()?;
                let clear = level == Level::Leaf && flags & 1 != 0;
                if flags & !13 != 0
                    || valid > 1
                    || (clear && valid != 0)
                    || count <= progress
                    || table & 7 != 0
                    || table >= 1 << 61
                {
                    return None;
                }
                let mut src = NoMappings::default();
                let made = batch
                    .stage(
                        id,
                        &mut packet,
                        Physical {
                            table,
                            source: &mut src,
                            policy: Policy::default(),
                            allocation: None,
                            request: Update {
                                level,
                                start,
                                count,
                                progress,
                                flags,
                                protection: 0,
                                allocation_offset: 0,
                                first_va: 0,
                            },
                        },
                        &mut out,
                        &mut p,
                    )
                    .ok()?;
                if src.runs != 1 || made.written.progress <= progress {
                    return None;
                }
                (
                    if clear { CLEAR } else { COPY },
                    made.written.progress,
                    made.more,
                    16,
                )
            }
            12 => {
                let mut channel = Tracking {
                    base: input.number()?,
                    rows: 4,
                    next: input.number()?,
                };
                let root = Root {
                    address: input.number()?,
                    aperture: input.number()?,
                };
                if root.address == 0 || root.aperture > 2 || channel.base == 0 || progress != 0 {
                    return None;
                }
                let flush = Flush {
                    generation: 0x1b0,
                    extended: true,
                    invalidate_flag: true,
                    root: Some(root),
                    start: input.number()?,
                    end: input.number()?,
                    channel: &mut channel,
                };
                batch.flush(id, &mut packet, flush, &mut out, &mut p).ok()?;
                (FLUSH, progress, false, 22)
            }
            9 => {
                let req = Request {
                    dst: input.number()?,
                    bytes: input.number()?,
                    offset: input.number()?,
                    pattern: input.number()?,
                    progress,
                };
                let format = Format {
                    width: input.number()?,
                    selector: input.number()?,
                };
                if !WIDTHS.contains(&format.width) || format.selector > 4095 || req.pattern != 0 {
                    return None;
                }
                let surface = Surface {
                    format,
                    extent: input.number()?,
                    size: input.number()?,
                };
                let plan = req.ordinary(Some(surface), true);
                batch
                    .issue(id, &mut packet, Some(plan.command?), &mut out, &mut p)
                    .ok()?;
                (FILL, plan.progress, false, 21)
            }
            _ => return None,
        };

        // Derive every expectation before parsing the observed response.
        let gp = u64::from_le_bytes(p[0x590..0x598].try_into().ok()?);
        let bytes = words * 4;
        if gp >> 40 != bytes {
            return None;
        }
        let staged = (gp & ((1 << 40) - 1)).checked_sub(base)?;
        let at = usize::try_from(staged / 4).ok()?;
        let method = base + u64::from(offset) + staged;
        let delta = staged + bytes + 8 * u64::from((method + bytes) & 4095 == 0);
        let expected = out.get_mut(at..at + words as usize)?;
        if kind == COPY {
            let encoded = u64::from(expected[11]) | u64::from(expected[13]) << 32;
            let address = encoded.checked_add(u64::from(offset))?;
            expected[11] = address as u32;
            expected[13] = (address >> 32) as u32;
        }
        let status = if more { 0xc01e_0001u32 } else { 0 };
        let differs = [
            method != input.number::<u64>()?,
            staged != input.number::<u64>()?,
            delta != input.number::<u64>()?,
            status != input.number::<u32>()?,
            after != input.number::<u32>()?,
        ];
        let observed = input
            .0
            .take(23)
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if observed.len() != expected.len() {
            return None;
        }
        let c = &mut self.inputs;
        c.packets[kind] += 1;
        c.partial += usize::from(more);
        for (n, d) in c.response[kind].iter_mut().zip(differs) {
            *n += usize::from(d)
        }
        for (i, (a, b)) in expected.iter().zip(&observed).enumerate() {
            if a != b {
                c.word_masks[kind] |= 1 << i
            }
        }
        self.compare(kind, 0, expected, &observed);
        Some(())
    }
}
