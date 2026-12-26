//! The GV100 PMU address space on BAR0 and BAR2: instance block, super
//! surface, page levels, mappings and their removal, for a GV100 whose BAR2
//! space `mmu::bar2_setup` bound.
//!
//! Original functions (580.178.04, chip HAL 0x23). [E] is
//! `tools/check_gpu_pmu_vaspace_binary.py` (oracle
//! `target/gpu-stage/original-pmu-vaspace.txt`): the functions the PMU class
//! calls, executed with everything below them (vmmCreateVaspace _nv060601rm,
//! the page-level walker and its callbacks, dmaAllocMapping _nv026096rm,
//! dmaFreeMapping _nv026107rm, kgmmuInstBlkInit _nv040832rm, the memory
//! transfer functions) on a BAR2 space the original bring-up bound in the same
//! emulation. The ignored test `compare_original_pmu_vaspace` compares every
//! event of every case. [T] is the physical trace of the original driver on
//! a Tesla V100 (BAR0 lines 147335-147416 and the BAR2 extract of the same
//! interval; test `traced_load_is_reproduced_from_the_placement`).
//!
//! * InitLocked (_nv051858rm). The space is created by _nv052643rm: start
//!   `_nv040786rm(KernelGmmu) * 0x400` = 0x4000000, extent 0x20000000, class
//!   0x90f1, flags 0x4000810; nothing is allocated for it [E]. The instance
//!   block (_nv052270rm: 0x1000 bytes, contiguous, framebuffer, tag 0xe) is
//!   zero-filled through a BAR2 mapping that stays (_nv044030rm) [E]. The
//!   super surface (_nv052522rm -> _nv052601rm) is zero-filled in pieces of
//!   1 MiB, each through a mapping of its own that goes away with the piece's
//!   descriptor (_nv044059rm) [E]; the trace has lost events there.
//! * Load (_nv051860rm). The surface is mapped by _nv052584rm -> _nv052610rm
//!   -> _nv052346rm -> _nv052341rm -> _nv026096rm at the first free address
//!   of the space. The space has no pinned root: the first mapping allocates
//!   the root directory, and the walker's root update _nv013511rm (flag
//!   0x800 of the space) enters _nv052399rm -> _nv052304rm with "set":
//!   kgmmuInstBlkInit, the space object's function at +78 (_nv052298rm: one
//!   _nv040832rm call per subcontext, KernelFifo+170 of them, then the valid
//!   word 0x298), KernelBus+4a8(1), _nv039553rm and the bind _nv052272rm. Only
//!   then the three directories and the page tables are allocated and filled
//!   [E][T]. This is why `Space::map_begin`, `Space::instance_block_init`,
//!   `bus_flush` and `Space::map_finish` are separate: the caller's bind
//!   (`pmu_ls_start`) goes between them. The surface's CPU mapping
//!   (_nv052575rm -> _nv018651rm) covers all of it; its framebuffer address is
//!   stored at +0x10600 [E][T].
//!   Two more mappings follow in the traced Load, both system memory [T by
//!   position and size, E for the entry form]: the 0x19d0-byte buffer
//!   (_nv052321rm; two pages at 0x4208000) and, after the transfer index
//!   writes, the 0x1f5b0-byte surface of PMU+e88 (_nv052625rm; 32 pages at
//!   0x420a000). `Space::map_system` makes such a mapping.
//! * Unload (_nv052517rm). The surface's CPU mapping is given up
//!   (_nv052580rm: a flush; the mapping goes with the descriptor) and each
//!   mapping is removed by _nv052612rm -> _nv052348rm -> _nv052639rm ->
//!   _nv026107rm: the entries are cleared twice, an emptied page table is
//!   released, then the bus flush and the invalidate of the space. When the
//!   last mapping goes, the directories and the root go too: the root update
//!   runs with "clear" (instance block words and subcontexts written again,
//!   the flushes, then the space object's function at +48 _nv052303rm: the
//!   PMU's unbind, `Io::unbind`) and nothing is invalidated [E]. Destroy
//!   (_nv051856rm) then has no device access [E].
//!
//! Entries: a directory entry is `(table >> 12) << 8 | 2`, the directory
//! above the page tables holds 16-byte dual entries whose first half is zero,
//! a framebuffer page entry is `(page >> 12) << 8 | 1` and a system-memory
//! page entry `(page >> 12) << 8 | 0xf` [E].
//!
//! Not executed and refused here: an allocation failure half way through a
//! mapping (the status is passed on and the space refuses everything
//! afterwards), an instance block or page levels outside the framebuffer,
//! mappings beyond the first 8 MiB of the space, a mapping made after another
//! one was removed while the space is still in use, more than four mappings,
//! system memory at or above 2^47.
use crate::mmu::bar2_setup::{self, entry_offset, status, Plan};
use core::sync::atomic::{AtomicU64, Ordering};
use nv_win_abi::NvStatus;

const PAGE: u64 = 0x1000;
/// `_nv040786rm(KernelGmmu) * 0x400`: the 64 KiB big page size times 1024.
pub const VA_START: u64 = 0x400_0000;
/// The third word `_nv052643rm` stores.
pub const VA_EXTENT: u64 = 0x2000_0000;
pub const VA_LIMIT: u64 = VA_START + VA_EXTENT - 1;
/// Trigger, all VA, replay none, hub and engine TLBs (transcript line 147380).
pub const INVALIDATE_SPACE: u32 = 0x8000_00c1;
/// The piece size of the surface's zero fill (_nv044059rm).
pub const FILL_PIECE: u64 = 0x10_0000;
/// Offset inside the surface where its own framebuffer address is stored.
pub const SURFACE_ADDRESS_OFFSET: u32 = 0x1_0600;
/// Page tables this module keeps: the first 8 MiB of the space.
pub const TABLES: usize = 4;
pub const MAPPINGS: usize = 4;
/// `_nv040326rm` answers 0 for a count of 0x60 or more.
pub const SUBCONTEXT_LIMIT: u32 = 0x60;
/// Offsets inside the instance block.
const PDB_LOW: u32 = 0x200;
const PDB_HIGH: u32 = 0x204;
const VA_LIMIT_WORD: u32 = 0x208;
const SUBCONTEXT_VALID: u32 = 0x298;
const SUBCONTEXT_PDB: u32 = 0x2a0;
/// Root, three directories.
const UPPER: usize = 4;

/// Device access and the services of other modules.
pub trait Io: bar2_setup::Io {
    /// A byte copy into BAR2 (the original's os_mem_copy).
    fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus>;
    /// A byte fill of BAR2 (os_mem_set).
    fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus>;
    /// One 64-bit store.
    fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus>;
    /// One page level as the walker's callback _nv013506rm asks for it
    /// (`mmu::placement::PAGE_LEVEL_REQUEST`, tag 0xb0).
    fn allocate_level(&mut self) -> Result<Result<u64, NvStatus>, NvStatus>;
    fn release_level(&mut self, address: u64) -> Result<(), NvStatus>;
    /// The space object's function at +48 (_nv052303rm) when the last
    /// mapping went: with Falcon+650 = 1, 0x10a0a4 is rewritten with bit 0
    /// set, then (GPU+917, +918, +926 clear) the bind wait at +58
    /// (_nv052288rm) and 0x10a050 = 0.
    fn unbind(&mut self) -> Result<NvStatus, NvStatus>;
}

const LEVEL_MAPPED: u8 = 1 << 0;
const LEVEL_ZEROED: u8 = 1 << 1;
const LEVEL_LINKED: u8 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Level {
    address: u64,
    /// BAR2 offset of its mapping.
    bar2: u32,
    /// Progress bitmask (`LEVEL_MAPPED`, `LEVEL_ZEROED`, `LEVEL_LINKED`).
    flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Table {
    level: Level,
    /// Entries in use.
    used: u32,
}

/// Where a mapping's pages are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Framebuffer,
    /// System memory: the address is the one the GPU uses (the original's
    /// `_nv043721rm(descriptor, 1, offset)`, the DMA address of each page).
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    va: u64,
    pages: u64,
    /// True once PTE clears and `Table.used` decrements for this range have completed.
    entries_cleared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    address: u64,
    bytes: u64,
    va: u64,
}

/// Identity of one CPU surface mapping for guarded host access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceClaim(u64);

// Claims can outlive reconstruction of a Space at the same address.
static NEXT_SURFACE_CLAIM: AtomicU64 = AtomicU64::new(1);

impl SurfaceClaim {
    fn allocate(next: &AtomicU64) -> Option<Self> {
        next.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .ok()
            .map(Self)
    }
}

#[derive(Debug)]
enum SurfaceAccess {
    Unclaimed,
    Claimed(SurfaceClaim),
    Revoked,
}

/// The PMU address space and what is mapped through BAR2 for it. About 300
/// bytes; no part of it is larger than a few words.
#[derive(Debug)]
pub struct Space {
    /// The lowest BAR2 offset the bus's mapping allocator has free when this
    /// module makes its first mapping; every mapping is placed at the lowest
    /// free offset from there.
    bar2_base: u32,
    subcontexts: u32,
    instance: Option<Level>,
    upper: [Option<Level>; UPPER],
    tables: [Option<Table>; TABLES],
    ranges: [Option<Range>; MAPPINGS],
    /// The surface: framebuffer address, bytes, and its CPU mapping.
    surface: Option<(u64, u64)>,
    surface_cpu: Option<u32>,
    surface_access: SurfaceAccess,
    pending: Option<Pending>,
    /// A piece of the surface while it is filled.
    piece: Option<(u32, u32)>,
    removed: bool,
    /// True once `instance_block_init` or `map_finish` has started with a root
    /// so abandoned setup cleanup must unbind before freeing any page levels.
    root_may_be_bound: bool,
    /// True once teardown has completed `io.unbind()` and only needs level release / flush.
    root_unbound: bool,
    failed: bool,
}

fn pages(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE)
}

/// KernelBus+4a8 with argument 1 and _nv039553rm, as _nv052304rm calls them
/// after the instance block was written.
pub fn bus_flush<I: Io>(io: &mut I, plan: &Plan) -> Result<(), NvStatus> {
    bar2_setup::flush_page_read(io, plan).map_err(status)?;
    bar2_setup::flush_bus(io).map_err(status)
}

/// System-memory addresses the oracle executed end below this.
pub const SYSTEM_ADDRESS_LIMIT: u64 = 1 << 47;

/// The page entry of `_nv026096rm` for one 4 KiB page.
pub fn page_entry(memory: Memory, page: u64) -> Result<u64, NvStatus> {
    match memory {
        Memory::Framebuffer => bar2_setup::page_entry(page).map_err(status),
        // Valid, aperture 3 (system memory, not coherent) and the volatile
        // bit; the address field starts at bit 8.
        Memory::System if page < SYSTEM_ADDRESS_LIMIT => Ok(((page >> 12) << 8) | 0xf),
        Memory::System => Err(NvStatus::NOT_SUPPORTED),
    }
}

impl Space {
    /// `subcontexts` is what KernelFifo+170 (_nv040326rm) answers: 64 on the
    /// traced V100.
    pub const fn new(bar2_base: u32, subcontexts: u32) -> Self {
        Self {
            bar2_base,
            subcontexts,
            instance: None,
            upper: [None; UPPER],
            tables: [None; TABLES],
            ranges: [None; MAPPINGS],
            surface: None,
            surface_cpu: None,
            surface_access: SurfaceAccess::Unclaimed,
            pending: None,
            piece: None,
            removed: false,
            root_may_be_bound: false,
            root_unbound: false,
            failed: false,
        }
    }

    /// BAR2 offset of the surface's CPU mapping.
    pub fn surface_offset(&self) -> Option<u32> {
        self.surface_cpu
    }

    /// Acquire a claim for the current CPU mapping. Repeated acquisition
    /// returns the same claim. Revocation lasts until descriptor release.
    pub fn claim_surface(&mut self) -> Option<SurfaceClaim> {
        self.surface_offset()?;
        match self.surface_access {
            SurfaceAccess::Claimed(claim) => Some(claim),
            SurfaceAccess::Revoked => None,
            SurfaceAccess::Unclaimed => {
                let claim = SurfaceClaim::allocate(&NEXT_SURFACE_CLAIM)?;
                self.surface_access = SurfaceAccess::Claimed(claim);
                Some(claim)
            }
        }
    }

    /// Resolve a claim while holding the same lock as teardown, through
    /// the bounded BAR2 access. The claim only identifies the mapping.
    pub fn claimed_surface_offset(&self, claim: SurfaceClaim) -> Option<u32> {
        match self.surface_access {
            SurfaceAccess::Claimed(current) if claim == current => self.surface_offset(),
            _ => None,
        }
    }

    /// Revoke guarded host access before detach. Leave the mapping usable
    /// through the existing offset lookup for the management command.
    pub fn revoke_surface_claims(&mut self) {
        self.surface_access = SurfaceAccess::Revoked;
    }

    /// Framebuffer address of the root directory while the space has one.
    pub fn root(&self) -> Option<u64> {
        self.upper[0].map(|level| level.address)
    }

    /// Whether a mapping exists (the instance block is bound from the first
    /// mapping until the last one is removed).
    pub fn in_use(&self) -> bool {
        self.ranges.iter().any(Option::is_some)
    }

    fn usable(&self) -> Result<(), NvStatus> {
        if self.failed || self.subcontexts >= SUBCONTEXT_LIMIT {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(())
        }
    }

    /// Live BAR2 mappings: offset and bytes.
    fn extent(&self, index: usize) -> Option<(u32, u32)> {
        let page = |level: Option<Level>| level.map(|level| (level.bar2, PAGE as u32));
        match index {
            0 => page(self.instance),
            1 => self.piece,
            2 => self
                .surface_cpu
                .zip(self.surface)
                .map(|(offset, (_, bytes))| (offset, (pages(bytes) * PAGE) as u32)),
            3..=6 => page(self.upper[index - 3]),
            _ => page(
                self.tables
                    .get(index - 7)
                    .copied()
                    .flatten()
                    .map(|t| t.level),
            ),
        }
    }

    /// The lowest BAR2 offset from `bar2_base` that no live mapping covers.
    fn lowest_free(&self, bytes: u32) -> u32 {
        let mut offset = self.bar2_base;
        loop {
            let clash = (0..7 + TABLES).find_map(|index| {
                let (start, length) = self.extent(index)?;
                (offset < start + length && start < offset + bytes).then_some(start + length)
            });
            match clash {
                Some(end) => offset = end,
                None => return offset,
            }
        }
    }

    /// Entries of a new BAR2 mapping, one write-combine flush, the flush read
    /// and the BAR-space invalidate.
    fn bar2_map<I: Io>(
        io: &mut I,
        plan: &Plan,
        offset: u32,
        address: u64,
        count: u64,
    ) -> Result<(), NvStatus> {
        for page in 0..count {
            let entry = bar2_setup::page_entry(address + page * PAGE).map_err(status)?;
            let at = plan
                .entry_offset(u64::from(offset) + page * PAGE)
                .map_err(status)?;
            io.bar2_copy_to(at, &entry.to_le_bytes())?;
        }
        io.write_combine_flush();
        bar2_setup::flush_page_read(io, plan).map_err(status)?;
        bar2_setup::invalidate_bar(io, plan).map_err(status)
    }

    /// The end of an access through a mapping that stays in place.
    fn unmap_kept<I: Io>(io: &mut I, plan: &Plan) -> Result<(), NvStatus> {
        io.write_combine_flush();
        bar2_setup::flush_page_read(io, plan).map_err(status)
    }

    /// The instance block's zero fill (_nv044030rm, PMU InitLocked). Its
    /// mapping stays until `release`.
    pub fn instance_block_zero<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
        address: u64,
    ) -> Result<(), NvStatus> {
        self.usable()?;
        if self.instance.is_some() || address & (PAGE - 1) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let bar2 = self.lowest_free(PAGE as u32);
        Self::bar2_map(io, plan, bar2, address, 1)?;
        self.instance = Some(Level {
            address,
            bar2,
            flags: LEVEL_MAPPED,
        });
        io.bar2_fill(bar2, 0, PAGE as u32)?;
        Self::unmap_kept(io, plan)
    }

    /// The super surface's zero fill (_nv044059rm, PMU InitLocked): pieces
    /// of 1 MiB, each through a mapping that goes away without an access.
    pub fn surface_zero<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
        address: u64,
        bytes: u64,
    ) -> Result<(), NvStatus> {
        self.usable()?;
        if self.surface.is_some() || bytes == 0 || address & (PAGE - 1) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut done = 0;
        while done < bytes {
            let take = (bytes - done).min(FILL_PIECE);
            let mapped = (pages(take) * PAGE) as u32;
            let bar2 = self.lowest_free(mapped);
            Self::bar2_map(io, plan, bar2, address + done, pages(take))?;
            self.piece = Some((bar2, mapped));
            io.bar2_fill(bar2, 0, take as u32)?;
            Self::unmap_kept(io, plan)?;
            self.piece = None;
            done += take;
        }
        self.surface = Some((address, bytes));
        Ok(())
    }

    /// Finishes mapping and zeroing an already-retained page level so a transient
    /// device error never leaks the allocated framebuffer page.
    fn prepare_level<I: Io>(io: &mut I, plan: &Plan, level: &mut Level) -> Result<(), NvStatus> {
        if level.flags & LEVEL_MAPPED == 0 {
            Self::bar2_map(io, plan, level.bar2, level.address, 1)?;
            level.flags |= LEVEL_MAPPED;
        }
        if level.flags & LEVEL_ZEROED == 0 {
            io.bar2_fill(level.bar2, 0, PAGE as u32)?;
            Self::unmap_kept(io, plan)?;
            level.flags |= LEVEL_ZEROED;
        }
        Ok(())
    }

    /// Allocates (if absent) and retains `self.upper[index]` before any fallible
    /// BAR2 map/zero access, then finishes mapping and zeroing it.
    fn ensure_upper_level<I: Io>(
        &mut self,
        index: usize,
        io: &mut I,
        plan: &Plan,
    ) -> Result<Result<Level, NvStatus>, NvStatus> {
        if self.upper[index].is_none() {
            let address = match io.allocate_level()? {
                Ok(address) => address,
                Err(status) => {
                    self.failed = true;
                    return Ok(Err(status));
                }
            };
            let bar2 = self.lowest_free(PAGE as u32);
            self.upper[index] = Some(Level {
                address,
                bar2,
                flags: 0,
            });
        }
        let mut level = self.upper[index].ok_or(NvStatus::INVALID_ARGUMENT)?;
        let res = Self::prepare_level(io, plan, &mut level);
        self.upper[index] = Some(level);
        res?;
        Ok(Ok(level))
    }

    /// Allocates (if absent) and retains `self.tables[table]` before any fallible
    /// BAR2 map/zero access, then finishes mapping and zeroing it.
    fn ensure_table_level<I: Io>(
        &mut self,
        table: usize,
        io: &mut I,
        plan: &Plan,
    ) -> Result<Result<Level, NvStatus>, NvStatus> {
        if self.tables[table].is_none() {
            let address = match io.allocate_level()? {
                Ok(address) => address,
                Err(status) => {
                    self.failed = true;
                    return Ok(Err(status));
                }
            };
            let bar2 = self.lowest_free(PAGE as u32);
            self.tables[table] = Some(Table {
                level: Level {
                    address,
                    bar2,
                    flags: 0,
                },
                used: 0,
            });
        }
        let mut entry = self.table(table)?;
        let res = Self::prepare_level(io, plan, &mut entry.level);
        self.set_table(table, Some(entry));
        res?;
        Ok(Ok(entry.level))
    }

    /// Releases any allocated page levels from an abandoned setup attempt when no
    /// active mappings exist, so the caller can call [`Self::release`] cleanly.
    ///
    /// If the root may have been bound to the PMU (`instance_block_init` or
    /// `map_finish` ran), this calls `io.unbind()` and requires `Ok(NvStatus::OK)`
    /// before releasing any page table, directory, or root level so the PMU can
    /// never read freed pages.
    pub fn release_unmapped_levels<I: Io>(&mut self, io: &mut I) -> Result<(), NvStatus> {
        if self.in_use() || self.tables.iter().flatten().any(|t| t.used != 0) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if self.root_may_be_bound && !self.root_unbound && self.upper[0].is_some() {
            let status = io.unbind()?;
            if status != NvStatus::OK {
                return Err(status);
            }
            self.root_unbound = true;
        }
        for index in (0..TABLES).rev() {
            if let Some(table) = self.tables[index] {
                io.release_level(table.level.address)?;
                self.tables[index] = None;
            }
        }
        for index in (0..UPPER).rev() {
            if let Some(level) = self.upper[index] {
                io.release_level(level.address)?;
                self.upper[index] = None;
            }
        }
        self.pending = None;
        self.root_may_be_bound = false;
        self.root_unbound = false;
        Ok(())
    }

    fn table(&self, index: usize) -> Result<Table, NvStatus> {
        self.tables
            .get(index)
            .copied()
            .flatten()
            .ok_or(NvStatus::INVALID_ARGUMENT)
    }

    fn set_table(&mut self, index: usize, table: Option<Table>) {
        if let Some(slot) = self.tables.get_mut(index) {
            *slot = table;
        }
    }

    fn table_of(va: u64) -> usize {
        ((va - VA_START) >> 21) as usize
    }

    /// The first free address of the space for `count` pages.
    fn place(&self, count: u64) -> Result<u64, NvStatus> {
        if self.removed && self.in_use() {
            // The original would give the lowest free range; a space with a
            // hole was not executed.
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let va = self
            .ranges
            .iter()
            .flatten()
            .map(|range| range.va + range.pages * PAGE)
            .max()
            .unwrap_or(VA_START);
        if count == 0 || Self::table_of(va + count * PAGE - 1) >= TABLES {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(va)
    }

    /// The first step of the surface's mapping (_nv052610rm): the address
    /// it will have, and, when the space has no root yet, the root
    /// directory: a zeroed page whose four entries are cleared again. The
    /// caller then runs `instance_block_init`, `bus_flush`, its bind and
    /// `map_finish`, as the walker's root update does.
    pub fn map_begin<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
    ) -> Result<Result<u64, NvStatus>, NvStatus> {
        self.usable()?;
        let (address, bytes) = self.surface.ok_or(NvStatus::INVALID_ARGUMENT)?;
        if self.pending.is_some()
            || self.in_use()
            || self.upper[0].is_some_and(|root| root.flags & LEVEL_LINKED != 0)
            || self.instance.is_none()
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let va = self.place(pages(bytes))?;
        let root = match self.ensure_upper_level(0, io, plan)? {
            Ok(root) => root,
            Err(status) => return Ok(Err(status)),
        };
        io.bar2_fill(root.bar2, 0, 32)?;
        Self::unmap_kept(io, plan)?;
        if let Some(slot) = self.upper[0].as_mut() {
            slot.flags |= LEVEL_LINKED;
        }
        self.pending = Some(Pending { address, bytes, va });
        Ok(Ok(va))
    }

    /// kgmmuInstBlkInit _nv040832rm for this space and the subcontext words
    /// of _nv052298rm: the 64-bit limit at 0x208, the root at 0x204 and
    /// 0x200; then per subcontext the pair at 0x2a4/0x2a0 + 16 n (the root
    /// for subcontext 0, 1 and 1 for the others) and the valid word 0x298.
    pub fn instance_block_init<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
    ) -> Result<NvStatus, NvStatus> {
        self.usable()?;
        let (instance, root) = self
            .instance
            .zip(self.upper[0])
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        self.root_may_be_bound = true;
        let high = (root.address >> 32) as u32;
        // Version 2 page tables with 64 KiB big pages, video memory target.
        let low = root.address as u32 & 0xffff_f000 | 0xc00;
        io.bar2_write64(instance.bar2 + VA_LIMIT_WORD, VA_LIMIT)?;
        io.bar2_write32(instance.bar2 + PDB_HIGH, high)?;
        io.bar2_write32(instance.bar2 + PDB_LOW, low)?;
        Self::unmap_kept(io, plan)?;
        for subcontext in 0..self.subcontexts {
            let at = instance.bar2 + SUBCONTEXT_PDB + 16 * subcontext;
            let (high, low) = if subcontext == 0 { (high, low) } else { (1, 1) };
            io.bar2_write32(at + 4, high)?;
            io.bar2_write32(at, low)?;
        }
        io.bar2_write32(instance.bar2 + SUBCONTEXT_VALID, 1)?;
        // _nv043773rm with flag bit 0: the write-combine flush, no bus flush.
        io.write_combine_flush();
        Ok(NvStatus::OK)
    }

    /// Directories and page tables for `[va, va + count pages)`, as far as
    /// they are missing: each a zeroed page whose address goes into its
    /// parent's entry.
    fn levels_for<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
        va: u64,
        count: u64,
    ) -> Result<Result<(), NvStatus>, NvStatus> {
        for index in 1..UPPER {
            if self.upper[index].is_some_and(|level| level.flags & LEVEL_LINKED != 0) {
                continue;
            }
            let level = match self.ensure_upper_level(index, io, plan)? {
                Ok(level) => level,
                Err(status) => return Ok(Err(status)),
            };
            let parent = self.upper[index - 1].ok_or(NvStatus::INVALID_ARGUMENT)?;
            io.bar2_copy_to(
                parent.bar2 + entry_offset(index - 1, va),
                &bar2_setup::directory_pointer(level.address).to_le_bytes(),
            )?;
            Self::unmap_kept(io, plan)?;
            if let Some(entry) = self.upper[index].as_mut() {
                entry.flags |= LEVEL_LINKED;
            }
        }
        let directory = self.upper[UPPER - 1].ok_or(NvStatus::INVALID_ARGUMENT)?;
        for table in Self::table_of(va)..=Self::table_of(va + count * PAGE - 1) {
            if self.tables[table].is_some_and(|existing| existing.level.flags & LEVEL_LINKED != 0) {
                continue;
            }
            let level = match self.ensure_table_level(table, io, plan)? {
                Ok(level) => level,
                Err(status) => return Ok(Err(status)),
            };
            // A dual entry: no big-page table, then the 4 KiB page table.
            let mut entry = [0u8; 16];
            let pointer = bar2_setup::directory_pointer(level.address).to_le_bytes();
            for (destination, source) in entry[8..].iter_mut().zip(pointer) {
                *destination = core::hint::black_box(source);
            }
            let first = VA_START + ((table as u64) << 21);
            io.bar2_copy_to(directory.bar2 + entry_offset(UPPER - 1, first), &entry)?;
            Self::unmap_kept(io, plan)?;
            if let Some(slot) = self.tables[table].as_mut() {
                slot.level.flags |= LEVEL_LINKED;
            }
        }
        Ok(Ok(()))
    }

    /// The page entries of a mapping, table by table, then the bus flush and
    /// the invalidate of the space. Does not mutate `Table.used`, so retrying
    /// after a flush or invalidation error never double-counts pages.
    fn entries<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
        memory: Memory,
        address: u64,
        va: u64,
        count: u64,
    ) -> Result<(), NvStatus> {
        let mut page = 0;
        while page < count {
            let index = Self::table_of(va + page * PAGE);
            let table = self.table(index)?;
            while page < count && Self::table_of(va + page * PAGE) == index {
                let entry = page_entry(memory, address + page * PAGE)?;
                io.bar2_copy_to(
                    table.level.bar2 + entry_offset(UPPER, va + page * PAGE),
                    &entry.to_le_bytes(),
                )?;
                page += 1;
            }
            Self::unmap_kept(io, plan)?;
        }
        bar2_setup::flush_page_read(io, plan).map_err(status)?;
        self.invalidate(io)
    }

    /// Increments `Table.used` for `[va, va + count * PAGE)` exactly once after
    /// PTE writes, flush, and invalidation have all succeeded.
    fn account_pages(&mut self, va: u64, count: u64) -> Result<(), NvStatus> {
        let mut page = 0;
        while page < count {
            let index = Self::table_of(va + page * PAGE);
            let mut table = self.table(index)?;
            while page < count && Self::table_of(va + page * PAGE) == index {
                table.used += 1;
                page += 1;
            }
            self.set_table(index, Some(table));
        }
        Ok(())
    }

    fn invalidate<I: Io>(&self, io: &mut I) -> Result<(), NvStatus> {
        let root = self.upper[0].ok_or(NvStatus::INVALID_ARGUMENT)?;
        bar2_setup::invalidate_space_checked(io, root.address, INVALIDATE_SPACE).map_err(status)?;
        bar2_setup::flush_bus(io).map_err(status)?;
        bar2_setup::flush_bus(io).map_err(status)
    }

    fn record(&mut self, va: u64, count: u64) -> Result<(), NvStatus> {
        let slot = self
            .ranges
            .iter()
            .position(Option::is_none)
            .ok_or(NvStatus::NOT_SUPPORTED)?;
        self.ranges[slot] = Some(Range {
            va,
            pages: count,
            entries_cleared: false,
        });
        Ok(())
    }

    /// The rest of the surface's mapping after the caller's bind: the three
    /// directories, the page tables, the entries, the invalidate.
    pub fn map_finish<I: Io>(&mut self, io: &mut I, plan: &Plan) -> Result<NvStatus, NvStatus> {
        self.usable()?;
        let pending = self.pending.ok_or(NvStatus::INVALID_ARGUMENT)?;
        let count = pages(pending.bytes);
        if self.ranges.iter().all(Option::is_some) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.root_may_be_bound = true;
        if let Err(status) = self.levels_for(io, plan, pending.va, count)? {
            return Ok(status);
        }
        self.entries(
            io,
            plan,
            Memory::Framebuffer,
            pending.address,
            pending.va,
            count,
        )?;
        self.account_pages(pending.va, count)?;
        self.record(pending.va, count)?;
        self.pending = None;
        Ok(NvStatus::OK)
    }

    /// A mapping of system memory after the surface's: `address` is the
    /// address the GPU uses for the first page, the pages are consecutive.
    /// Returns the virtual address.
    pub fn map_system<I: Io>(
        &mut self,
        io: &mut I,
        plan: &Plan,
        address: u64,
        bytes: u64,
    ) -> Result<Result<u64, NvStatus>, NvStatus> {
        self.usable()?;
        if self.pending.is_some() || !self.in_use() || address & (PAGE - 1) != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if self.ranges.iter().all(Option::is_some) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let count = pages(bytes);
        if address
            .checked_add(count * PAGE)
            .is_none_or(|end| end > SYSTEM_ADDRESS_LIMIT)
        {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let va = self.place(count)?;
        if let Err(status) = self.levels_for(io, plan, va, count)? {
            return Ok(Err(status));
        }
        self.entries(io, plan, Memory::System, address, va, count)?;
        self.account_pages(va, count)?;
        self.record(va, count)?;
        Ok(Ok(va))
    }

    /// The CPU mapping of the whole surface (_nv052575rm -> _nv018651rm).
    /// Returns its BAR2 offset.
    pub fn surface_cpu_map<I: Io>(&mut self, io: &mut I, plan: &Plan) -> Result<u32, NvStatus> {
        self.usable()?;
        let (address, bytes) = self.surface.ok_or(NvStatus::INVALID_ARGUMENT)?;
        if let Some(offset) = self.surface_cpu {
            return Ok(offset);
        }
        let offset = self.lowest_free((pages(bytes) * PAGE) as u32);
        Self::bar2_map(io, plan, offset, address, pages(bytes))?;
        self.surface_cpu = Some(offset);
        Ok(offset)
    }

    /// The two words _nv052584rm stores at +0x10600 of the surface: its
    /// framebuffer address. False when the surface has no CPU mapping or
    /// does not reach that far.
    pub fn surface_store_address<I: Io>(&mut self, io: &mut I) -> Result<bool, NvStatus> {
        let (Some(offset), Some((address, bytes))) = (self.surface_cpu, self.surface) else {
            return Ok(false);
        };
        if bytes < u64::from(SURFACE_ADDRESS_OFFSET) + 8 {
            return Ok(false);
        }
        io.bar2_write32(offset + SURFACE_ADDRESS_OFFSET, address as u32)?;
        io.bar2_write32(offset + SURFACE_ADDRESS_OFFSET + 4, (address >> 32) as u32)?;
        Ok(true)
    }

    /// _nv052580rm -> _nv018652rm: the surface's CPU mapping is given up
    /// (_nv043773rm with flag bit 0: a write-combine flush and no bus flush).
    /// The mapping itself goes with the descriptor (`release`); until then
    /// its BAR2 offset stays taken.
    pub fn surface_cpu_unmap<I: Io>(&mut self, io: &mut I) -> Result<(), NvStatus> {
        if self.surface_cpu.is_none() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        self.revoke_surface_claims();
        io.write_combine_flush();
        Ok(())
    }

    /// Clears the parent's entry of a level and returns the level.
    fn drop_level<I: Io>(
        io: &mut I,
        plan: &Plan,
        parent: Level,
        at: u32,
        bytes: u32,
        level: Level,
    ) -> Result<(), NvStatus> {
        io.bar2_fill(parent.bar2 + at, 0, bytes)?;
        Self::unmap_kept(io, plan)?;
        io.release_level(level.address)
    }

    /// _nv052612rm for the mapping at `va` (dmaFreeMapping _nv026107rm):
    /// the entries are cleared twice; page tables left without an entry are
    /// released after their directory entry was cleared; then the bus flush
    /// and the invalidate of the space. When no mapping is left the three
    /// directories are released the same way, the instance block is written
    /// again, `Io::unbind` runs and the root directory is released; nothing
    /// is invalidated then.
    ///
    /// Teardown progress is tracked on the range slot and `root_unbound` so
    /// retrying `unmap(va)` after a transient flush, `drop_level`, `unbind`,
    /// or `release_level` failure resumes cleanly without losing the range.
    pub fn unmap<I: Io>(&mut self, io: &mut I, plan: &Plan, va: u64) -> Result<NvStatus, NvStatus> {
        self.usable()?;
        if self.pending.is_some() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let slot = self
            .ranges
            .iter()
            .position(|range| range.is_some_and(|range| range.va == va))
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        let range = self.ranges[slot].ok_or(NvStatus::INVALID_ARGUMENT)?;
        // The surface is the first VA range. Revoke before any removal I/O
        // so a partially failed unmap cannot leave a usable host claim.
        if va == VA_START {
            self.revoke_surface_claims();
        }
        let (first, last) = (
            Self::table_of(va),
            Self::table_of(va + range.pages * PAGE - 1),
        );
        // Entries of this mapping in table `index`: first page and count.
        let part = |index: usize| {
            let start = va.max(VA_START + ((index as u64) << 21));
            let end = (va + range.pages * PAGE).min(VA_START + ((index as u64 + 1) << 21));
            (start, (end - start) / PAGE)
        };
        if !range.entries_cleared {
            for _ in 0..2 {
                for index in first..=last {
                    let table = self.table(index)?;
                    let (start, count) = part(index);
                    io.bar2_fill(
                        table.level.bar2 + entry_offset(UPPER, start),
                        0,
                        (count * 8) as u32,
                    )?;
                    Self::unmap_kept(io, plan)?;
                }
            }
            for index in first..=last {
                let mut table = self.table(index)?;
                let (_, count) = part(index);
                table.used = table.used.saturating_sub(count as u32);
                self.set_table(index, Some(table));
            }
            if let Some(entry) = self.ranges[slot].as_mut() {
                entry.entries_cleared = true;
            }
        }
        if let Some(directory) = self.upper[UPPER - 1] {
            for index in first..=last {
                let Some(table) = self.tables.get(index).copied().flatten() else {
                    continue;
                };
                if table.used == 0 {
                    let (start, _) = part(index);
                    Self::drop_level(
                        io,
                        plan,
                        directory,
                        entry_offset(UPPER - 1, start),
                        16,
                        table.level,
                    )?;
                    self.set_table(index, None);
                }
            }
        }
        let has_other_ranges = self
            .ranges
            .iter()
            .enumerate()
            .any(|(i, other)| i != slot && other.is_some());
        if has_other_ranges {
            bar2_setup::flush_page_read(io, plan).map_err(status)?;
            self.invalidate(io)?;
            self.ranges[slot] = None;
            self.removed = true;
            return Ok(NvStatus::OK);
        }
        // The space is empty: the directories, the root update, the root.
        for index in (1..UPPER).rev() {
            let Some(level) = self.upper[index] else {
                continue;
            };
            let parent = self.upper[index - 1].ok_or(NvStatus::INVALID_ARGUMENT)?;
            Self::drop_level(io, plan, parent, entry_offset(index - 1, va), 8, level)?;
            self.upper[index] = None;
        }
        if !self.root_unbound {
            self.instance_block_init(io, plan)?;
            bus_flush(io, plan)?;
            let unbound = io.unbind()?;
            // The original's unmap does not pass the root update's status on.
            let _ = unbound;
            self.root_unbound = true;
        }
        if let Some(root) = self.upper[0] {
            io.release_level(root.address)?;
            self.upper[0] = None;
        }
        bar2_setup::flush_page_read(io, plan).map_err(status)?;
        self.ranges[slot] = None;
        self.removed = false;
        self.root_may_be_bound = false;
        self.root_unbound = false;
        Ok(NvStatus::OK)
    }

    /// What Destroy (_nv051856rm) leaves of this module's state: the
    /// descriptors of the surface and the instance block go, and their BAR2
    /// mappings with them, without a device access. The caller returns the
    /// surface and the instance block to its allocator. Refused while a
    /// mapping or a page level exists.
    pub fn release(&mut self) -> Result<(), NvStatus> {
        if self.in_use()
            || self.pending.is_some()
            || self.upper.iter().any(Option::is_some)
            || self.tables.iter().any(Option::is_some)
        {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.surface = None;
        self.surface_cpu = None;
        self.surface_access = SurfaceAccess::Unclaimed;
        self.instance = None;
        self.root_may_be_bound = false;
        self.root_unbound = false;
        Ok(())
    }
}

#[cfg(test)]
#[path = "pmu_bar2_tests.rs"]
mod tests;
