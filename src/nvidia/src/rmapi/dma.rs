//! R620 Device DMA controls. The format of a selected VA space is distinct
//! from the list of physical page sizes in the architecture descriptor.

use super::{capabilities, controls::cmd, va::Space, RmServer};
use crate::{
    gpu::ProbedIdentity,
    mmu::{Architecture, G256, K4, K64, M2, M512},
};
use nv_win_abi::NvStatus;

const VA_CAPS_SIZE: usize = 0xc0;
const DMA_TABLE_SIZE: usize = 8;

// [D] 1402cacd2 selects 41h for architecture 1bh, implementation 2.
// 1417be79b and 1417c1c73 index separate MMU and DMA initialization masks.
#[derive(Clone, Copy)]
struct DeviceDma {
    large_page: u64,
    page_2m: bool,
    page_512m: bool,
    page_256g: bool,
    enforce_pointer: bool,
    sparse: bool,
    multiple_spaces: bool,
}

impl DeviceDma {
    const fn from_selector(selector: u16) -> Self {
        let bit = 1u32 << (selector & 31);
        let (large, page_2m, page_512m, page_256g) = match selector >> 5 {
            1 => (
                bit & 0xfff8_ffe0 != 0,
                bit & 0xfdf0_ffe0 != 0,
                bit & 0xfdf0_fc00 != 0,
                bit & 0x9800_0000 != 0,
            ),
            2 => {
                let enabled = bit & 0x60ff != 0;
                (enabled, enabled, enabled, bit & 0x6001 != 0)
            }
            _ => (false, false, false, false),
        };
        Self {
            large_page: if large { K64 } else { 0 },
            page_2m,
            page_512m,
            page_256g,
            enforce_pointer: large,
            sparse: large,
            multiple_spaces: true,
        }
    }

    fn dma_caps(self, out: &mut [u8]) -> NvStatus {
        // 14040c554 checks the count before any payload write.
        if out.len() != 4 + DMA_TABLE_SIZE || out[..4] != (DMA_TABLE_SIZE as u32).to_le_bytes() {
            return NvStatus::INVALID_ARGUMENT;
        }
        out[4..].fill(0);
        out[4] = u8::from(self.enforce_pointer)
            | (u8::from(self.sparse) << 3)
            | (u8::from(self.multiple_spaces) << 4);
        NvStatus::OK
    }

    fn supported_pages(self, big: u32) -> u64 {
        let mut pages = K4 | u64::from(big);
        if self.page_2m {
            pages |= M2;
        }
        if self.page_512m {
            pages |= M512;
        }
        if self.page_256g {
            pages |= G256;
        }
        pages
    }
}

const GB202: DeviceDma = DeviceDma::from_selector(0x41);
pub(super) const GB202_BIG_PAGE: u64 = GB202.large_page;

#[derive(Clone, Copy)]
struct Table {
    low: u8,
    high: u8,
    entry_bytes: u8,
}

impl Table {
    fn write(self, out: &mut [u8], offset: usize) {
        let bits = u32::from(self.high) + 1;
        let count = 1u32.wrapping_shl(bits.wrapping_sub(u32::from(self.low)));
        let bytes = count.wrapping_mul(u32::from(self.entry_bytes));
        let coverage = 1u64.wrapping_shl(bits);
        write32(out, offset, bytes);
        write32(out, offset + 4, coverage as u32);
    }
}

struct VaLayout<'a> {
    va_bits: u32,
    big_page: u64,
    tables: &'a [Table],
    compression: u32,
    low: u64,
    id: u32,
}

// [D/O] 14055b939..bb39 and the GB202 implicit Device measurement.
// Both leaf types use eight-byte PTEs and index through VA bit 20.
const GB202_TABLES: [Table; 2] = [
    Table {
        low: 16,
        high: 20,
        entry_bytes: 8,
    },
    Table {
        low: 12,
        high: 20,
        entry_bytes: 8,
    },
];

impl VaLayout<'_> {
    fn table(&self, page: u64) -> Option<Table> {
        self.tables
            .iter()
            .copied()
            .find(|t| u32::from(t.low) == page.trailing_zeros())
    }

    fn write(&self, dma: DeviceDma, out: &mut [u8]) -> NvStatus {
        // 140561420 writes the root width before either lookup. On a
        // missing level neither the remaining fields nor the postamble run.
        write32(out, 0, self.va_bits);
        let (Some(small), Some(big)) = (self.table(K4), self.table(self.big_page)) else {
            return NvStatus(0x28);
        };
        let size = self.big_page as u32;
        write32(out, 4, u32::from(big.high) + 1);
        write32(out, 8, 1);
        write32(out, 0xc, size);
        write32(out, 0x14, 1);
        write32(out, 0x18, size);
        big.write(out, 0x1c);
        small.write(out, 0x24);
        // Entries 1..15, the input handle at a4h and padding at b4h are
        // caller-owned. The VA lower bound is independent of page size.
        out[0xa8..0xb0].copy_from_slice(&self.low.to_le_bytes());
        out[0xb8..0xc0].copy_from_slice(&dma.supported_pages(size).to_le_bytes());
        // Success-only writes in the outer Device handler at 14040c1c4.
        write32(out, 0x10, self.compression);
        write32(out, 0xb0, self.id);
        NvStatus::OK
    }
}

fn write32(out: &mut [u8], off: usize, value: u32) {
    out[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

#[inline(never)]
pub(super) fn control(
    identity: Option<ProbedIdentity>,
    command: u32,
    params: &mut [u8],
    owner: Option<(&mut RmServer, u32, u32)>,
) -> NvStatus {
    if !capabilities::gb202(identity) {
        return NvStatus::NOT_SUPPORTED;
    }
    if command == cmd::NV0080_CTRL_CMD_DMA_GET_CAPS {
        return GB202.dma_caps(params);
    }
    if command != cmd::NV0080_CTRL_CMD_DMA_ADV_SCHED_GET_VA_CAPS || params.len() != VA_CAPS_SIZE {
        return NvStatus::INVALID_ARGUMENT;
    }
    let space = u32::from_le_bytes([params[0xa4], params[0xa5], params[0xa6], params[0xa7]]);
    let selected = match owner {
        Some((server, client, device)) => match server.resolve_va(client, device, space) {
            Ok(space) => space,
            Err(e) => return e,
        },
        None if space == 0 => Space::DEFAULT,
        None => return NvStatus::OBJECT_NOT_FOUND,
    };
    let mut tables = GB202_TABLES;
    tables[0].low = selected.page.trailing_zeros() as u8;
    let layout = VaLayout {
        va_bits: u32::from(Architecture::Blackwell.capability().va_bits),
        big_page: selected.page,
        tables: &tables,
        compression: K64 as u32,
        low: selected.low,
        id: 0,
    };
    layout.write(GB202, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_table_changes_only_the_root_width() {
        for tables in [&GB202_TABLES[..1], &GB202_TABLES[1..]] {
            let layout = VaLayout {
                va_bits: 57,
                big_page: K64,
                tables,
                compression: 1,
                low: 2,
                id: 3,
            };
            let mut reply = [0x5a; VA_CAPS_SIZE];
            assert_eq!(layout.write(GB202, &mut reply), NvStatus(0x28));
            assert_eq!(&reply[..4], &57u32.to_le_bytes());
            assert_eq!(reply[4..], [0x5a; VA_CAPS_SIZE - 4]);
        }
    }

    #[test]
    fn selected_format_controls_geometry_independently_of_the_lower_bound() {
        let layout = VaLayout {
            va_bits: 49,
            big_page: 1 << 17,
            tables: &[
                Table {
                    low: 12,
                    high: 20,
                    entry_bytes: 8,
                },
                Table {
                    low: 17,
                    high: 21,
                    entry_bytes: 16,
                },
            ],
            compression: 0x4000,
            low: 0x1_0001_0000,
            id: 7,
        };
        let mut reply = [0x5a; VA_CAPS_SIZE];
        assert_eq!(
            layout.write(DeviceDma::from_selector(0x40), &mut reply),
            NvStatus::OK
        );
        assert_eq!(&reply[4..8], &22u32.to_le_bytes());
        assert_eq!(&reply[0x10..0x14], &0x4000u32.to_le_bytes());
        assert_eq!(&reply[0x1c..0x20], &512u32.to_le_bytes());
        assert_eq!(&reply[0x20..0x24], &0x40_0000u32.to_le_bytes());
        assert_eq!(&reply[0xa8..0xb0], &layout.low.to_le_bytes());
        assert_eq!(&reply[0xb0..0xb4], &7u32.to_le_bytes());
        assert_eq!(
            &reply[0xb8..],
            &(K4 | (1 << 17) | M2 | M512 | G256).to_le_bytes()
        );
    }
}
