//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` NVIDIA GMMU Ver1/Ver2/Ver3 (Maxwell..Blackwell..Rubin)
//! page-table entry codecs, 5-level Blackwell VA indexing, VASpace allocator, and TLB invalidation.
//!
//! Ported from `nvdriver/src/nvidia/src/mmu.rs`.

pub mod activation;
pub mod arena_tables;
pub mod bar1;
pub mod bar1_dynamic;
pub mod bar1_setup;
pub mod bar2;
pub mod bar2_setup;
pub mod deadline;
pub mod directory;
pub mod engine_cache;
pub mod engine_discovery;
pub mod fault_channels;
pub mod fault_decode;
pub mod fault_ring;
pub mod fault_setup;
pub mod flush;
pub mod gp106;
pub mod gp106_bar2_tables;
pub mod gp106_bootstrap;
pub mod gp106_sec2;
pub mod gp106_sec2_remove;
pub mod gr_fault;
pub mod group_recovery;
pub mod gsp_bar2;
pub mod gv100;
pub mod gv100_channel;
pub mod host_aperture;
pub mod init;
pub mod instance;
pub mod kepler_big_page;
pub mod kepler_bus_aperture;
pub mod kepler_dma_mapping;
pub mod kepler_engine_table;
pub mod kepler_fault_unit;
pub mod kepler_fb_mask;
pub mod kepler_ltc;
pub mod kepler_ltc_methods;
pub mod kepler_page_table;
pub mod kepler_pte;
pub mod kepler_tlb;
pub mod mmu_recovery;
pub mod nbsi_prefix;
pub mod page_table;
pub mod placement;
pub mod pool;
pub mod pramin;
pub mod process;
pub mod progress;
pub mod ramin;
pub mod rm_tlb;
pub mod root;
pub mod root_migration;
pub mod system_os;
pub mod table_store;
pub mod transaction;
pub mod update;
pub mod v2_map;
pub mod vram;
pub mod wddm;
pub mod window;

#[cfg(test)]
#[path = "mmu/tests.rs"]
mod oracle_tests;

use crate::gpu::chip_arch::ArchFamily;
use crate::gpu::MmioAccess;

/// Element-wise fill matching `slice::fill`'s contract without lowering to `memset`.
pub(crate) fn fill_slice<T: Copy>(dst: &mut [T], value: T) {
    for slot in dst {
        *slot = core::hint::black_box(value);
    }
}

/// Shifts of the four interior levels of a 49-bit Volta tree, root first.
///
/// The leaf level is selected separately: shift 12 with a 9-bit index for
/// 4 KiB pages, or shift 16 with a 5-bit index for 64 KiB pages.
pub const LEVEL_SHIFTS: [u8; 4] = [47, 38, 29, 21];
/// Index widths, in bits, of the four interior levels, root first.
pub const LEVEL_WIDTHS: [u8; 4] = [2, 9, 9, 8];
/// Index selected by `va` at interior `level` (0 = root).
pub const fn level_index(va: u64, level: usize) -> u64 {
    (va >> LEVEL_SHIFTS[level]) & ((1u64 << LEVEL_WIDTHS[level]) - 1)
}
/// Byte offset of the PDE that selects the next level down.
///
/// Level 3 stores dual 8-byte entries: the even half continues to a 64 KiB or
/// 2 MiB mapping, and the odd half selects the 4 KiB leaf table.
pub const fn level_entry_offset(va: u64, level: usize) -> u64 {
    level_index(va, level) * if level == 3 { 16 } else { 8 } + if level == 3 { 8 } else { 0 }
}

/// Byte offset of the 4 KiB leaf PTE for `va` within its 4 KiB page table.
pub const fn leaf_entry_offset(va: u64) -> u64 {
    ((va >> 12) & 0x1ff) * 8
}

/// BAR0 PRI MMU control and TLB invalidation registers (`NV_PFB_PRI_MMU_CTRL`, `_INVALIDATE_PDB`, `_INVALIDATE`).
pub const NV_PFB_PRI_MMU_CTRL: u32 = 0x0010_0c80;
/// `NV_PFB_PRI_MMU_CTRL_VM_PG_SIZE` (bit 0): `0` = 128 KiB big pages, `1` = 64 KiB.
pub const MMU_CTRL_VM_PG_SIZE_64K: u32 = 1 << 0;
/// `NV_PFB_PRI_MMU_CTRL_PRI_FIFO_EMPTY` (bit 15): 1 once sent invalidates have drained.
pub const MMU_CTRL_PRI_FIFO_EMPTY: u32 = 1 << 15;
/// `NV_PFB_PRI_MMU_CTRL_PRI_FIFO_SPACE` (bits 23:16): room for a new invalidate.
pub const MMU_CTRL_PRI_FIFO_SPACE: u32 = 0x00ff_0000;
pub const NV_PFB_PRI_MMU_INVALIDATE_PDB: u32 = 0x0010_0cb8;
pub const NV_PFB_PRI_MMU_INVALIDATE: u32 = 0x0010_0cbc;
pub const MMU_INVALIDATE_TRIGGER: u32 = 1 << 31;
pub const MMU_INVALIDATE_ALL_VA: u32 = 1 << 0;
pub const MMU_INVALIDATE_ALL_PDB: u32 = 1 << 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Architecture {
    Maxwell,
    Pascal,
    Volta,
    VoltaIntegrated,
    Turing,
    Ampere,
    Hopper,
    Blackwell,
    BlackwellIntegrated,
}

impl Architecture {
    pub const fn from_arch_family(family: ArchFamily) -> Self {
        match family {
            ArchFamily::Kepler | ArchFamily::Maxwell1 | ArchFamily::Maxwell2 => Self::Maxwell,
            ArchFamily::Pascal => Self::Pascal,
            ArchFamily::Volta => Self::Volta,
            ArchFamily::Turing => Self::Turing,
            ArchFamily::Ampere | ArchFamily::Ada => Self::Ampere,
            ArchFamily::Hopper => Self::Hopper,
            ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin => Self::Blackwell,
        }
    }

    pub const fn capability(self) -> Capability {
        match self {
            Self::Maxwell => Capability {
                va_bits: 40,
                page_sizes: &[K4, K64, K128],
                format: 1,
                levels: 2,
            },
            Self::Pascal | Self::Volta | Self::VoltaIntegrated | Self::Turing => Capability {
                va_bits: 49,
                page_sizes: &[K4, K64, M2],
                format: 2,
                levels: 4,
            },
            Self::Ampere => Capability {
                va_bits: 49,
                page_sizes: &[K4, K64, M2, M512],
                format: 2,
                levels: 4,
            },
            Self::Hopper => Capability {
                va_bits: 57,
                page_sizes: &[K4, K64, M2, M512],
                format: 3,
                levels: 5,
            },
            Self::Blackwell => Capability {
                va_bits: 57,
                page_sizes: &[K4, K64, M2, M512, G256],
                format: 3,
                levels: 5,
            },
            Self::BlackwellIntegrated => Capability {
                va_bits: 57,
                page_sizes: &[K4, K64, M2],
                format: 3,
                levels: 5,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    pub va_bits: u8,
    pub page_sizes: &'static [u64],
    pub format: u8,
    pub levels: u8,
}

pub const K4: u64 = 4096;
pub const K64: u64 = 65536;
pub const K128: u64 = 131072;
pub const M2: u64 = 2 * 1024 * 1024;
pub const M512: u64 = 512 * 1024 * 1024;
pub const G256: u64 = 256 * 1024 * 1024 * 1024;
/// The driver's own mappings (rings, semaphores, contexts of the engines) are at the same addresses in every address space: at
/// the top of the 40 bits that a GPFIFO entry can name. They take a whole entry of the root, 256 GiB.
pub const DRIVER_WINDOW: core::ops::Range<u64> = 3 * G256..4 * G256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aperture {
    Video,
    SystemCoherent,
    SystemNonCoherent,
    Peer(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    ReadOnly,
    ReadWrite,
    ReadWriteAtomic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pte {
    pub address: u64,
    pub aperture: Aperture,
    pub protection: Protection,
    pub cached: bool,
    pub access_counters_disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Alignment,
    AddressWidth,
    UnsupportedPage,
    UnsupportedFlags,
    InvalidAperture,
    InvalidEntry,
    NotMapped,
    TableRead,
    Overflow,
    BufferTooSmall,
    Conflict,
    InvalidRange,
    RollbackFailed,
}

const fn mask(bits: u8) -> u64 {
    (1u64 << bits) - 1
}

const fn address_bits(arch: Architecture, ap: Aperture) -> u8 {
    match (arch, ap) {
        (Architecture::Maxwell, Aperture::SystemCoherent) => 40,
        (Architecture::Maxwell, _) => 37,
        (Architecture::Pascal, Aperture::Video | Aperture::Peer(_)) => 37,
        (
            Architecture::Volta | Architecture::Turing | Architecture::Ampere,
            Aperture::Video | Aperture::Peer(_),
        ) => 47,
        (Architecture::VoltaIntegrated, _) => 40,
        (
            Architecture::Hopper | Architecture::Blackwell | Architecture::BlackwellIntegrated,
            Aperture::Video,
        ) => 40,
        (Architecture::Hopper | Architecture::Blackwell | Architecture::BlackwellIntegrated, _) => {
            52
        }
        _ => 58,
    }
}

pub fn encode_pte(arch: Architecture, p: Pte, page: u64) -> Result<u64, Error> {
    if !arch.capability().page_sizes.contains(&page) {
        return Err(Error::UnsupportedPage);
    }
    if p.address & (page - 1) != 0 {
        return Err(Error::Alignment);
    }
    if p.address > mask(address_bits(arch, p.aperture)) {
        return Err(Error::AddressWidth);
    }
    if matches!(p.aperture, Aperture::Peer(n) if n > 7)
        || (arch == Architecture::VoltaIntegrated
            && !matches!(
                p.aperture,
                Aperture::SystemCoherent | Aperture::SystemNonCoherent
            ))
    {
        return Err(Error::InvalidAperture);
    }
    if arch.capability().format != 3
        && (p.access_counters_disabled
            || (p.aperture == Aperture::SystemNonCoherent && arch != Architecture::VoltaIntegrated))
    {
        return Err(Error::UnsupportedFlags);
    }
    let ap = match p.aperture {
        Aperture::Video => 0,
        Aperture::Peer(_) => 1,
        Aperture::SystemCoherent => 2,
        Aperture::SystemNonCoherent => 3,
    };
    let a = p.address >> 12;
    let peer = match p.aperture {
        Aperture::Peer(n) => u64::from(n),
        _ => 0,
    };
    let ro = p.protection == Protection::ReadOnly;
    let bits = match arch.capability().format {
        1 => {
            1 | ((ro as u64) << 2)
                | ((a & mask(if ap == 2 { 28 } else { 25 })) << 4)
                | (peer << 29)
                | ((!p.cached as u64) << 32)
                | (ap << 33)
                | ((ro as u64) << 63)
        }
        2 => {
            let address = if ap >= 2 {
                a << 8
            } else {
                ((a & mask(25)) << 8) | ((a >> 25) << 36) | (peer << 33)
            };
            let kind = if matches!(arch, Architecture::Turing | Architecture::Ampere) {
                6u64 << 56
            } else {
                0
            };
            1 | (ap << 1)
                | ((!p.cached as u64) << 3)
                | ((ro as u64) << 6)
                | (((p.protection != Protection::ReadWriteAtomic) as u64) << 7)
                | address
                | kind
        }
        _ => {
            let pcf = match p.protection {
                Protection::ReadOnly => 12,
                Protection::ReadWrite => 8,
                Protection::ReadWriteAtomic => 0,
            } | (!p.cached as u64)
                | ((p.access_counters_disabled as u64) << 4);
            1 | (ap << 1) | (pcf << 3) | (6 << 8) | p.address | (peer << 61)
        }
    };
    Ok(bits)
}

pub fn decode_pte(arch: Architecture, bits: u64, page: u64) -> Result<Pte, Error> {
    if bits & 1 == 0 {
        return Err(Error::NotMapped);
    }
    let f = arch.capability().format;
    let ap = if f == 1 {
        (bits >> 33) & 3
    } else {
        (bits >> 1) & 3
    };
    let peer = if f == 1 {
        (bits >> 29) & 7
    } else if f == 2 {
        (bits >> 33) & 7
    } else {
        (bits >> 61) & 7
    };
    let aperture = match ap {
        0 => Aperture::Video,
        1 => Aperture::Peer(peer as u8),
        2 => Aperture::SystemCoherent,
        _ => Aperture::SystemNonCoherent,
    };
    let address = if f == 1 {
        ((bits >> 4) & mask(if ap == 2 { 28 } else { 25 })) << 12
    } else if f == 2 {
        if ap >= 2 {
            ((bits >> 8) & mask(46)) << 12
        } else {
            (((bits >> 8) & mask(25)) | (((bits >> 36) & mask(18)) << 25)) << 12
        }
    } else {
        bits & if ap == 0 {
            0xff_ffff_f000
        } else {
            0x000f_ffff_ffff_f000
        }
    };
    let (protection, cached, access_counters_disabled) = if f == 1 {
        (
            if bits & 4 != 0 {
                Protection::ReadOnly
            } else {
                Protection::ReadWriteAtomic
            },
            bits & (1 << 32) == 0,
            false,
        )
    } else if f == 2 {
        (
            if bits & 64 != 0 {
                Protection::ReadOnly
            } else if bits & 128 != 0 {
                Protection::ReadWrite
            } else {
                Protection::ReadWriteAtomic
            },
            bits & 8 == 0,
            false,
        )
    } else {
        let pcf = (bits >> 3) & 31;
        let prot = match pcf & 14 {
            12 => Protection::ReadOnly,
            8 => Protection::ReadWrite,
            0 => Protection::ReadWriteAtomic,
            _ => return Err(Error::InvalidEntry),
        };
        (prot, pcf & 1 == 0, pcf & 16 != 0)
    };
    let p = Pte {
        address,
        aperture,
        protection,
        cached,
        access_counters_disabled,
    };
    if encode_pte(arch, p, page)? != bits {
        return Err(Error::InvalidEntry);
    }
    Ok(p)
}

/// Volta PDE with NO_ATS only at PDE1/UVM depth2. No peer tables are accepted.
pub fn encode_volta_pde(address: u64, ap: Aperture, depth: u8, ats: bool) -> Result<u64, Error> {
    if depth > 2 {
        return Err(Error::InvalidRange);
    }
    let a = table_address(address, ap, 12)?;
    Ok(a | if ats && depth == 2 { 32 } else { 0 })
}

fn table_address(address: u64, ap: Aperture, shift: u8) -> Result<u64, Error> {
    if address & mask(shift) != 0 {
        return Err(Error::Alignment);
    }
    let (bits, apbits) = match ap {
        Aperture::Video => (37, 1),
        Aperture::SystemCoherent => (58, 2),
        _ => return Err(Error::InvalidAperture),
    };
    if address > mask(bits) {
        return Err(Error::AddressWidth);
    }
    Ok(((address >> shift) << if shift == 8 { 4 } else { 8 }) | (apbits << 1) | 8)
}

pub fn encode_volta_dual(
    big: Option<(u64, Aperture)>,
    small: Option<(u64, Aperture)>,
) -> Result<[u64; 2], Error> {
    Ok([
        match big {
            Some((a, p)) => table_address(a, p, 8)?,
            None => 0,
        },
        match small {
            Some((a, p)) => table_address(a, p, 12)?,
            None => 0,
        },
    ])
}

pub trait PageTableReader {
    fn read_entry(&self, table_dma: u64, index: usize) -> Result<u64, Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translation {
    pub address: u64,
    pub page_size: u64,
    pub pte: Pte,
}

/// Explicit 4K/64K/2M Volta walk. A 4K request does not probe a potentially
/// shadowing 64K entry: the caller must supply the installed page-size layout.
pub fn walk_volta<R: PageTableReader>(
    reader: &R,
    root: u64,
    va: u64,
    page: u64,
) -> Result<Translation, Error> {
    if ![K4, K64, M2].contains(&page) {
        return Err(Error::UnsupportedPage);
    }
    let high = va >> 49;
    if high != 0 && (high != mask(15) || va & (1 << 48) == 0) {
        return Err(Error::AddressWidth);
    }
    if root & (K4 - 1) != 0 {
        return Err(Error::Alignment);
    }
    let va = va & mask(49);
    let mut table = root;
    for depth in 0..5 {
        let index = if depth == 4 {
            ((va >> if page == K64 { 16 } else { 12 }) & mask(if page == K64 { 5 } else { 9 }))
                as usize
        } else {
            level_index(va, depth) as usize
        };
        let mut raw = reader.read_entry(table, if depth == 3 { index * 2 } else { index })?;
        if depth == 4 || (depth == 3 && raw & 1 != 0) {
            let actual = if depth == 3 { M2 } else { page };
            if actual != page {
                return Err(Error::Conflict);
            }
            let p = decode_pte(Architecture::Volta, raw, actual)?;
            return Ok(Translation {
                address: p.address + (va & (actual - 1)),
                page_size: actual,
                pte: p,
            });
        }
        if depth == 3 && page == K4 {
            raw = reader.read_entry(table, index * 2 + 1)?
        }
        if raw & 1 != 0 {
            return Err(Error::InvalidEntry);
        }
        let ap = (raw >> 1) & 3;
        if ap == 0 {
            return Err(Error::NotMapped);
        }
        if ap != 1 && ap != 2 {
            return Err(Error::InvalidAperture);
        }
        let shift = if depth == 3 && page == K64 { 8 } else { 12 };
        let lo = if shift == 8 { 4 } else { 8 };
        table = ((raw >> lo)
            & mask(if ap == 1 {
                if shift == 8 {
                    29
                } else {
                    25
                }
            } else if shift == 8 {
                50
            } else {
                46
            }))
            << shift;
        let expected = if depth == 3 {
            table_address(
                table,
                if ap == 1 {
                    Aperture::Video
                } else {
                    Aperture::SystemCoherent
                },
                shift,
            )?
        } else {
            encode_volta_pde(
                table,
                if ap == 1 {
                    Aperture::Video
                } else {
                    Aperture::SystemCoherent
                },
                depth as u8,
                raw & 32 != 0,
            )?
        };
        if expected != raw {
            return Err(Error::InvalidEntry);
        }
    }
    Err(Error::NotMapped)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageWrite {
    pub va: u64,
    pub old: u64,
    pub new: u64,
}

/// Invalid big entries intentionally suppress fallback to 4K mappings, matching
/// the actual UVM `unmapped_pte` callbacks. Zero is not interchangeable with them.
pub fn unmapped_pte(arch: Architecture, page: u64) -> Result<u64, Error> {
    if !arch.capability().page_sizes.contains(&page) {
        return Err(Error::UnsupportedPage);
    }
    Ok(if arch == Architecture::Maxwell {
        if page == K4 {
            0
        } else {
            2
        }
    } else if page == K64 {
        if arch.capability().format == 3 {
            3 << 3
        } else {
            32
        }
    } else {
        0
    })
}

/// Software-only fixed slice map/unmap with all validation before mutation.
/// Entries represent one known leaf table and cannot allocate missing tables.
pub fn plan_leaf_update(
    arch: Architecture,
    entries: &[u64],
    start_va: u64,
    start_index: usize,
    page: u64,
    mapping: Option<Pte>,
    journal: &mut [PageWrite],
) -> Result<(), Error> {
    if !arch.capability().page_sizes.contains(&page) {
        return Err(Error::UnsupportedPage);
    }
    if journal.is_empty() {
        return Err(Error::InvalidRange);
    }
    if start_va & (page - 1) != 0 {
        return Err(Error::Alignment);
    }
    let last_va = start_va
        .checked_add(
            page.checked_mul(journal.len() as u64)
                .ok_or(Error::Overflow)?
                - 1,
        )
        .ok_or(Error::Overflow)?;
    let bits = arch.capability().va_bits;
    let valid_va =
        |v: u64| v >> bits == 0 || (v >> bits == mask(64 - bits) && v & (1u64 << (bits - 1)) != 0);
    if !valid_va(start_va) || !valid_va(last_va) {
        return Err(Error::AddressWidth);
    }
    let end = start_index
        .checked_add(journal.len())
        .ok_or(Error::Overflow)?;
    if end > entries.len() {
        return Err(Error::BufferTooSmall);
    }
    let count = journal.len() as u64;
    start_va
        .checked_add(page.checked_mul(count).ok_or(Error::Overflow)?)
        .ok_or(Error::Overflow)?;
    for (i, slot) in journal.iter_mut().enumerate() {
        let old = entries[start_index + i];
        let new = match mapping {
            Some(mut p) => {
                if old != 0 && old != unmapped_pte(arch, page)? {
                    return Err(Error::Conflict);
                }
                p.address = p
                    .address
                    .checked_add((i as u64).checked_mul(page).ok_or(Error::Overflow)?)
                    .ok_or(Error::Overflow)?;
                encode_pte(arch, p, page)?
            }
            None => unmapped_pte(arch, page)?,
        };
        *slot = PageWrite {
            va: start_va + i as u64 * page,
            old,
            new,
        };
    }
    Ok(())
}

pub trait LeafWriter {
    fn replace(&mut self, va: u64, expected: u64, new: u64) -> Result<(), Error>;
}

/// Rolls back completed writes in reverse order; errors must mean no write took
/// place. A rollback failure is surfaced and is never reported as atomic success.
pub fn apply_plan<W: LeafWriter>(writer: &mut W, plan: &[PageWrite]) -> Result<(), Error> {
    for (i, p) in plan.iter().enumerate() {
        if let Err(e) = writer.replace(p.va, p.old, p.new) {
            for done in plan[..i].iter().rev() {
                if writer.replace(done.va, done.new, done.old).is_err() {
                    return Err(Error::RollbackFailed);
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Publication/TLB operations deliberately remain separate from CPU encoding.
/// Implementations require a real initialized address space, GPU semaphore and
/// completion ordering; this module has no implementation that touches hardware.
pub trait TranslationPublisher {
    fn publish_and_invalidate(&mut self, start: u64, length: u64, page: u64) -> Result<(), Error>;
}

/// Encodes a GMMU Ver3 (Hopper/Blackwell) 4 KiB leaf PTE with explicit 4-bit `kind`
/// (`0x0 = NV_MMU_PTE_KIND_PITCH`, `0x6 = NV_MMU_PTE_KIND_GENERIC_MEMORY`).
pub fn encode_pte_v3_with_kind(p: Pte, kind: u8) -> Result<u64, Error> {
    let base = encode_pte(Architecture::Blackwell, p, K4)?;
    Ok((base & !(0xfu64 << 8)) | ((u64::from(kind) & 0xf) << 8))
}

/// Invalid GMMU Ver3 PDE sentinel (`IS_PTE=0, APERTURE=0, PCF=2 INVALID_ATS_NOT_ALLOWED`).
pub const V3_PDE_INVALID: u64 = 0x10;

/// Encodes a GMMU Ver3 single Page Directory Entry (`PDE4`/`PDE3`/`PDE2`/`PDE1`, 8 B)
/// pointing to 4 KiB-aligned `child_pa`.
///
/// Verified against `open-gpu-kernel-modules` `621.73.03` `gh100/dev_mmu.h`:
/// - bit `0`: `IS_PTE = 0`
/// - bits `2:1`: `APERTURE` (`1=VID, 2=SYS_COH, 3=SYS_NCOH`)
/// - bits `5:3`: `PCF` (`2=CACHED_NO_ATS, 3=UNCACHED_NO_ATS`)
/// - bits `51:12`: `ADDRESS` (4 KiB-aligned PA)
pub fn encode_pde_v3(child_pa: u64, aperture: Aperture, volatile: bool) -> Result<u64, Error> {
    if child_pa & 0xfff != 0 {
        return Err(Error::Alignment);
    }
    let ap = match aperture {
        Aperture::Video => 1u64,
        Aperture::SystemCoherent => 2u64,
        Aperture::SystemNonCoherent => 3u64,
        Aperture::Peer(_) => return Err(Error::InvalidAperture),
    };
    if child_pa > mask(52) {
        return Err(Error::AddressWidth);
    }
    let pcf = if volatile { 3u64 } else { 2u64 }; // ATS_NOT_ALLOWED
    Ok((ap << 1) | (pcf << 3) | (child_pa & 0x000f_ffff_ffff_f000))
}

/// Encodes a GMMU Ver3 16-byte dual `PDE0` (`[lo = BIG 64K, hi = SMALL 4K]`).
/// Passing `None` for either half emits `V3_PDE_INVALID` (`0x10`).
pub fn encode_dual_pde0_v3(
    big: Option<(u64, Aperture, bool)>,
    small: Option<(u64, Aperture, bool)>,
) -> Result<[u64; 2], Error> {
    let lo = match big {
        Some((pa, ap, vol)) => {
            if pa & 0xff != 0 {
                return Err(Error::Alignment);
            }
            let ap_bits = match ap {
                Aperture::Video => 1u64,
                Aperture::SystemCoherent => 2u64,
                Aperture::SystemNonCoherent => 3u64,
                Aperture::Peer(_) => return Err(Error::InvalidAperture),
            };
            if pa > mask(52) {
                return Err(Error::AddressWidth);
            }
            let pcf = if vol { 3u64 } else { 2u64 };
            (ap_bits << 1) | (pcf << 3) | (pa & 0x000f_ffff_ffff_ff00)
        }
        None => V3_PDE_INVALID,
    };
    let hi = match small {
        Some((pa, ap, vol)) => encode_pde_v3(pa, ap, vol)?,
        None => V3_PDE_INVALID,
    };
    Ok([lo, hi])
}

/// Computes the 5-level Blackwell/Hopper (`Ver3`, 57-bit VA) page-table indices
/// `(pd4, pd3, pd2, pd1, pd0, pte_4k)` for `gpu_va`.
pub const fn v3_va_indices(gpu_va: u64) -> [u16; 6] {
    [
        ((gpu_va >> 56) & 0x1) as u16,   // PD4 (57-bit top bit)
        ((gpu_va >> 47) & 0x1ff) as u16, // PD3
        ((gpu_va >> 38) & 0x1ff) as u16, // PD2
        ((gpu_va >> 29) & 0x1ff) as u16, // PD1
        ((gpu_va >> 21) & 0xff) as u16,  // PD0 (2 MiB cover)
        ((gpu_va >> 12) & 0x1ff) as u16, // PTE (4 KiB leaf)
    ]
}

/// Issues a BAR0 GPU MMU TLB invalidation for a specific PDB (`pdb_pa == 0` invalidates all PDBs).
pub fn invalidate_tlb(mmio: &mut impl MmioAccess, pdb_pa: u64, aperture: Aperture) {
    if pdb_pa != 0 {
        let ap_bit = match aperture {
            Aperture::Video => 0u32,
            _ => 1u32 << 1,
        };
        let pdb_word = (((pdb_pa >> 12) as u32) << 4) | ap_bit;
        mmio.write32(NV_PFB_PRI_MMU_INVALIDATE_PDB, pdb_word);
        mmio.write32(
            NV_PFB_PRI_MMU_INVALIDATE,
            MMU_INVALIDATE_TRIGGER | MMU_INVALIDATE_ALL_VA,
        );
    } else {
        mmio.write32(
            NV_PFB_PRI_MMU_INVALIDATE,
            MMU_INVALIDATE_TRIGGER | MMU_INVALIDATE_ALL_VA | MMU_INVALIDATE_ALL_PDB,
        );
    }
}

/// Per-process `#![no_std]` GPU Virtual Address Space tracker (`VaSpace`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaSpace {
    pub in_use: bool,
    pub process_handle: u32,
    pub arch: Architecture,
    pub root_pdb_pa: u64,
    pub root_aperture: Aperture,
    pub next_va: u64,
    pub mapped_pages: u64,
    pub tlb_generation: u32,
}

/// WDK GetRootPageTableSize, 621.01 1419A03BF-3DB. The byte conversion
/// is 32-bit, but the subsequent page round-up can produce 4 GiB on x64.
/// The rounded count is part of the result, even for a partial first page.
#[must_use]
pub fn root_table_bytes(number_of_pte: &mut u32) -> usize {
    let raw_bytes = number_of_pte.wrapping_mul(8);
    let bytes = u64::from(raw_bytes).next_multiple_of(4096);
    *number_of_pte = (bytes / 8) as u32;
    bytes as usize
}

impl VaSpace {
    pub const fn empty() -> Self {
        Self {
            in_use: false,
            process_handle: 0,
            arch: Architecture::Blackwell,
            root_pdb_pa: 0,
            root_aperture: Aperture::SystemCoherent,
            next_va: 0x0000_0001_0000_0000,
            mapped_pages: 0,
            tlb_generation: 0,
        }
    }

    /// Internal architecture-specific PDB storage, independent of the WDK entry-count query.
    pub const fn root_page_table_size(&self) -> u32 {
        match self.arch.capability().format {
            1 => 0x1000,
            2 => 0x1000,
            _ => 0x2000, // Ver3 57-bit root PDB (8 KiB)
        }
    }

    pub fn set_root_page_table(&mut self, pdb_pa: u64, aperture: Aperture) -> Result<(), Error> {
        if pdb_pa & 0xfff != 0 {
            return Err(Error::Alignment);
        }
        self.root_pdb_pa = pdb_pa;
        self.root_aperture = aperture;
        self.tlb_generation = self.tlb_generation.wrapping_add(1);
        Ok(())
    }

    /// Allocates a page-aligned GPU VA range and writes encoded PTEs into `pte_out` if provided.
    pub fn map_range(
        &mut self,
        phys_base: u64,
        num_pages: usize,
        page_size: u64,
        aperture: Aperture,
        pte_out: Option<&mut [u64]>,
    ) -> Result<u64, Error> {
        if num_pages == 0 || !page_size.is_power_of_two() {
            return Err(Error::InvalidRange);
        }
        let align = page_size.max(K4);
        let va = self
            .next_va
            .checked_next_multiple_of(align)
            .ok_or(Error::Overflow)?;
        let span = (num_pages as u64)
            .checked_mul(page_size)
            .ok_or(Error::Overflow)?;
        let next_va = va.checked_add(span).ok_or(Error::Overflow)?;
        if let Some(out) = pte_out {
            if out.len() < num_pages {
                return Err(Error::BufferTooSmall);
            }
            let encode = |address| {
                encode_pte(
                    self.arch,
                    Pte {
                        address,
                        aperture,
                        protection: Protection::ReadWriteAtomic,
                        cached: true,
                        access_counters_disabled: false,
                    },
                    page_size,
                )
            };
            // All entries have the same attributes and page stride. Validate
            // both ends before publishing any PTE to the caller's buffer.
            let first = encode(phys_base)?;
            if num_pages > 1 {
                let last = phys_base
                    .checked_add(span - page_size)
                    .ok_or(Error::Overflow)?;
                let last_word = encode(last)?;
                for (i, slot) in out[1..num_pages - 1].iter_mut().enumerate() {
                    *slot = encode(phys_base + (i as u64 + 1) * page_size)?;
                }
                out[num_pages - 1] = last_word;
            }
            out[0] = first;
        }
        self.next_va = next_va;
        self.mapped_pages = self.mapped_pages.saturating_add(num_pages as u64);
        self.tlb_generation = self.tlb_generation.wrapping_add(1);
        Ok(va)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ver3_directory_addresses_must_fit_the_hardware_field() {
        let ap = Aperture::Video;
        let limit = 1u64 << 52;
        let big = (limit - 256, ap, false);
        let small = (limit - K4, ap, true);
        let [lo, hi] = encode_dual_pde0_v3(Some(big), Some(small)).unwrap();
        assert_eq!(lo & !0xff, big.0);
        assert_eq!(hi & !0xfff, small.0);
        for pa in [limit, limit + K4, 1 << 63] {
            let bad = Some((pa, ap, false));
            assert_eq!(encode_pde_v3(pa, ap, false), Err(Error::AddressWidth));
            assert_eq!(
                encode_dual_pde0_v3(bad, Some(small)),
                Err(Error::AddressWidth)
            );
            assert_eq!(
                encode_dual_pde0_v3(Some(big), bad),
                Err(Error::AddressWidth)
            );
        }
        assert_eq!(encode_pde_v3(limit + 1, ap, false), Err(Error::Alignment));
        assert_eq!(
            encode_pde_v3(limit, Aperture::Peer(0), false),
            Err(Error::InvalidAperture)
        );
    }

    #[test]
    fn wddm_root_bytes_round_after_the_narrow_conversion() {
        for (input, bytes, entries) in [
            (0, 0, 0),
            (1, 4096, 512),
            (512, 4096, 512),
            (513, 8192, 1024),
            (0x1fff_fe01, 0x1_0000_0000, 0x2000_0000),
            (0x2000_0000, 0, 0),
            (u32::MAX, 0x1_0000_0000, 0x2000_0000),
        ] {
            let mut count = input;
            assert_eq!(root_table_bytes(&mut count), bytes);
            assert_eq!(count, entries);
        }
    }

    #[test]
    fn invalid_paging_ranges_leave_output_and_accounting_intact() {
        let mut vas = VaSpace::empty();
        let mut out = [0x55; 3];
        for (start, pa, error) in [
            (u64::MAX, 0, Error::Overflow),
            (u64::MAX - (K4 - 1), 0, Error::Overflow),
            (K4, (1 << 40) - 2 * K4, Error::AddressWidth),
        ] {
            vas.next_va = start;
            assert_eq!(
                vas.map_range(pa, 3, K4, Aperture::Video, Some(&mut out)),
                Err(error)
            );
            assert_eq!(out, [0x55; 3]);
            assert_eq!(
                (vas.next_va, vas.mapped_pages, vas.tlb_generation),
                (start, 0, 0)
            );
        }
        for count in 1..=2 {
            let pa = (1 << 40) - count as u64 * K4;
            vas.map_range(pa, count, K4, Aperture::Video, Some(&mut out))
                .unwrap();
            for (i, &word) in out[..count].iter().enumerate() {
                assert_eq!(
                    decode_pte(vas.arch, word, K4).unwrap().address,
                    pa + i as u64 * K4
                );
            }
            assert_eq!(out[count], 0x55);
        }
    }

    #[test]
    fn gmmu_v1_v2_v3_pte_roundtrip_and_v3_vaspace_map() {
        for (arch, page) in [
            (Architecture::Maxwell, K4),
            (Architecture::Pascal, K64),
            (Architecture::Volta, M2),
            (Architecture::Blackwell, K4),
            (Architecture::Blackwell, M2),
        ] {
            let pte = Pte {
                address: 0x2000_0000,
                aperture: Aperture::Video,
                protection: Protection::ReadWriteAtomic,
                cached: true,
                access_counters_disabled: false,
            };
            let bits = encode_pte(arch, pte, page).unwrap();
            assert_eq!(decode_pte(arch, bits, page).unwrap(), pte);
        }

        let mut vas = VaSpace::empty();
        vas.in_use = true;
        vas.set_root_page_table(0x0010_0000, Aperture::SystemCoherent)
            .unwrap();
        assert_eq!(vas.root_page_table_size(), 0x2000);
        let mut ptes = [0u64; 4];
        let va = vas
            .map_range(0x0040_0000, 4, K4, Aperture::Video, Some(&mut ptes))
            .unwrap();
        assert_eq!(va, 0x0000_0001_0000_0000);
        assert_eq!(vas.mapped_pages, 4);
        for (i, &w) in ptes.iter().enumerate() {
            let decoded = decode_pte(Architecture::Blackwell, w, K4).unwrap();
            assert_eq!(decoded.address, 0x0040_0000 + (i as u64) * K4);
        }
        let idx = v3_va_indices(va);
        assert_eq!(idx[3], 8); // (1u64 << 32) >> 29 == 8
        let _ = encode_pde_v3(0x0020_0000, Aperture::Video, false).unwrap();
    }
}
