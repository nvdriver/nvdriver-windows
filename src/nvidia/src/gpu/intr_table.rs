//! Which WDDM nodes a non-stall interrupt vector stands for (issue #153).
//!
//! GSP-RM answers `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` with the
//! vectors of every engine. Layout and engine indices are those of NVIDIA's
//! open kernel modules 620.85.02 (`ctrl2080internal.h`, `engine_idx.h`,
//! read by `intrInitInterruptTable_KERNEL`). The first decoder of this table
//! for this driver is AcidSecs's (`ec580b0`, `gpu/cpu_intr.rs`); it kept the
//! enable bits, this one keeps the engine of each vector.

use crate::rmapi::{channel_engine, engines::EngineInventory, NODE_COUNT};

pub const CMD: u32 = 0x2080_0a5c;
/// `NV2080_CTRL_INTERNAL_INTR_MAX_TABLE_SIZE`.
const ENTRIES: usize = 128;
/// Engine index (u16), PMC mask, stall vector, non-stall vector.
const ENTRY: usize = 16;
/// Count, entries, padding, eight subtree masks (u64), the disabled vector.
pub const SIZE: usize = 4 + ENTRIES * ENTRY + 4 + 8 * 8 + 8;
/// The vectors this driver enables: 0..15, stock's measured leaf 0.
pub const VECTORS: usize = 16;

const _: () = assert!(NODE_COUNT <= u32::BITS as usize);

/// One node mask per enabled vector. An engine can serve several nodes.
pub type VectorNodes = [u32; VECTORS];

/// `MC_ENGINE_IDX_*` as the public RM engine ID, for the engines that carry
/// this driver's channels: GR0 and the twenty copy engines.
const fn public_engine(index: u16) -> Option<u32> {
    match index {
        84 => Some(1),
        15..=24 => Some(index as u32 - 15 + 9),
        25..=34 => Some(index as u32 - 25 + 52),
        _ => None,
    }
}

/// Decodes a finished [`CMD`] reply. `None` when the reply is short or its
/// count is not believable: then no vector may be taken for any node.
pub fn vector_nodes(reply: &[u8], inventory: &EngineInventory) -> Option<VectorNodes> {
    decode(reply, |node| {
        channel_engine(node, Some(inventory)).map(|engine| engine.id())
    })
}

fn decode(reply: &[u8], engine_of: impl Fn(u32) -> Option<u32>) -> Option<VectorNodes> {
    if reply.len() < SIZE {
        return None;
    }
    let word =
        |at: usize| u32::from_le_bytes([reply[at], reply[at + 1], reply[at + 2], reply[at + 3]]);
    let count = word(0) as usize;
    if count == 0 || count > ENTRIES {
        return None;
    }
    let mut nodes = [0; VECTORS];
    for at in (0..count).map(|i| 4 + i * ENTRY) {
        // `NV_INTR_VECTOR_INVALID` is all ones and fails the lookup as well.
        let Some(slot) = nodes.get_mut(word(at + 12) as usize) else {
            continue;
        };
        let Some(engine) = public_engine(u16::from_le_bytes([reply[at], reply[at + 1]])) else {
            continue;
        };
        for node in 0..NODE_COUNT as u32 {
            if engine_of(node) == Some(engine) {
                *slot |= 1 << node;
            }
        }
    }
    Some(nodes)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    fn reply(entries: &[(u16, u32)]) -> Vec<u8> {
        let mut bytes = vec![0u8; SIZE];
        bytes[..4].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (i, (engine, vector)) in entries.iter().enumerate() {
            let at = 4 + i * ENTRY;
            bytes[at..at + 2].copy_from_slice(&engine.to_le_bytes());
            // The padding after the u16 and the stall vector must not count.
            bytes[at + 2..at + 4].fill(0xff);
            bytes[at + 8..at + 12].copy_from_slice(&7u32.to_le_bytes());
            bytes[at + 12..at + 16].copy_from_slice(&vector.to_le_bytes());
        }
        bytes
    }

    /// Nodes 0 and 3 on GR0, 1 on CE2, 2 on CE11, the others on nothing.
    fn engine_of(node: u32) -> Option<u32> {
        [Some(1), Some(11), Some(53), Some(1)]
            .get(node as usize)
            .copied()
            .flatten()
    }

    #[test]
    fn the_reply_has_the_size_of_the_open_header() {
        assert_eq!(SIZE, 2128);
    }

    #[test]
    fn a_vector_stands_for_every_node_of_its_engine() {
        let nodes = decode(&reply(&[(84, 0), (17, 3), (26, 5)]), engine_of).unwrap();
        let mut want = [0; VECTORS];
        want[0] = 1 << 0 | 1 << 3;
        want[3] = 1 << 1;
        want[5] = 1 << 2;
        assert_eq!(nodes, want);
    }

    #[test]
    fn engines_that_share_a_vector_are_joined() {
        let nodes = decode(&reply(&[(17, 4), (26, 4)]), engine_of).unwrap();
        assert_eq!(nodes[4], 1 << 1 | 1 << 2);
    }

    #[test]
    fn other_engines_and_other_vectors_are_left_out() {
        // GR1, CE0 (no node here), NVDEC0; a vector outside the enabled
        // sixteen; the invalid vector.
        let table = reply(&[(85, 0), (15, 1), (65, 2), (84, 16), (17, u32::MAX)]);
        assert_eq!(decode(&table, engine_of), Some([0; VECTORS]));
    }

    #[test]
    fn copy_engine_indices_become_the_ids_of_the_inventory() {
        let ids: Vec<_> = (15..=34).map(|i| public_engine(i).unwrap()).collect();
        assert_eq!(ids, (9..=18).chain(52..=61).collect::<Vec<_>>());
        assert_eq!((public_engine(14), public_engine(35)), (None, None));
    }

    #[test]
    fn an_unbelievable_reply_is_refused() {
        let mut table = reply(&[(84, 0)]);
        assert_eq!(decode(&table[..SIZE - 1], engine_of), None);
        table[..4].fill(0);
        assert_eq!(decode(&table, engine_of), None);
        table[..4].copy_from_slice(&129u32.to_le_bytes());
        assert_eq!(decode(&table, engine_of), None);
        // The full table is still read.
        let full = reply(&[(84, 0); ENTRIES]);
        assert_eq!(decode(&full, engine_of).unwrap()[0], 1 << 0 | 1 << 3);
    }

    #[test]
    fn vectors_skip_graphics_partners_and_include_copy_aliases() {
        // GR0 reserves CE0 and CE1. The ordinary copy nodes use CE2 and CE3.
        let inventory = crate::rmapi::tests::copy_inventory(&[1, 9, 10, 11, 12], [9, 10]);
        let table = reply(&[(84, 0), (15, 1), (16, 2), (17, 3), (18, 15)]);
        let mut want = [0; VECTORS];
        want[0] = 1 << 0 | 1 << 3 | 1 << 4;
        want[3] = 1 << 1 | 1 << 5;
        want[15] = 1 << 2 | 1 << 6 | 1 << 7 | 1 << 8;
        assert_eq!(vector_nodes(&table, &inventory), Some(want));
    }
}

// --- Pre-GSP static/dynamic interrupt table builder (nvdriver parity) ---

use super::bringup::ExecutedStatus;
use crate::mmu::engine_discovery::Column;
use core::num::NonZeroU64;
use nv_win_abi::NvStatus;

pub const INVALID_STATE: NvStatus = NvStatus(0x40);
pub const NO_MEMORY: NvStatus = NvStatus(0x51);
/// Flag bit 0: resolve stall vectors of the per-engine rows.
pub const FLAG_STALL: u32 = 1;
/// Flag bit 1: append the fixed rows and resolve nonstall vectors.
pub const FLAG_NONSTALL: u32 = 2;
/// Arguments of the vector init at Intr+430.
pub const TABLE_CAPACITY: u32 = 0x80;
pub const ROW_BYTES: u32 = 0x10;
/// Vector value of a row that has no interrupt of that kind.
pub const INVALID_VECTOR: u32 = u32::MAX;
/// Diagnostic module of _nv037657rm and _nv037659rm.
pub const MODULE_INTR: u32 = 0x0e44_1f39;
/// Diagnostic module of _nv037647rm.
pub const MODULE_INTR_GV100: u32 = 0x0e4a_8688;

/// One 16-byte element of the vector at Intr+430.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Engine index at +0; bytes +2 and +3 are zero.
    pub engine: u16,
    /// PMC0 mask at +4.
    pub pmc: u32,
    /// Nonstall vector at +8.
    pub nonstall: u32,
    /// Stall vector at +c.
    pub stall: u32,
}

impl Row {
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut bytes = [0; 16];
        crate::le::idx::put_u16(&mut bytes, 0, self.engine);
        crate::le::idx::put_u32(&mut bytes, 4, self.pmc);
        crate::le::idx::put_u32(&mut bytes, 8, self.nonstall);
        crate::le::idx::put_u32(&mut bytes, 12, self.stall);
        bytes
    }
}

const fn fixed(engine: u16, pmc: u32) -> Row {
    Row {
        engine,
        pmc,
        nonstall: 0,
        stall: 0,
    }
}

/// The fifteen rows _nv037647rm copies from .rodata+0x4d3bf60. Both vector
/// columns are zero, not the invalid vector.
pub const FIXED_ROWS: [Row; 15] = [
    fixed(0x04, 0x0000_0100),
    fixed(0x03, 0x0000_2000),
    fixed(0x01, 0x0010_0000),
    fixed(0x08, 0x0020_0000),
    fixed(0x0e, 0x0100_0000),
    fixed(0x2b, 0x0200_0000),
    fixed(0x02, 0x0400_0000),
    fixed(0x07, 0x1000_0000),
    fixed(0x0b, 0x2000_0000),
    fixed(0x0d, 0x4000_0000),
    fixed(0x2d, 0x0008_0000),
    fixed(0x2e, 0x0000_0200),
    fixed(0x31, 0x0040_0000),
    fixed(0x9c, 0),
    fixed(0x32, 0x0800_0000),
];

/// Intr bytes the builder reads, named by original offset; +3f8 and +3f9
/// are also written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Nonzero keeps the PMC0 mask of every per-engine row zero.
    pub intr_3f1: u8,
    /// Nonzero checks the finished table for nonstall vectors with bit 5.
    pub intr_3f2: u8,
    /// Nonzero calls slot 190 of the object at GPU+1ea0 first.
    pub intr_3f3: u8,
    /// Stall rows already built.
    pub intr_3f8: u8,
    /// Nonstall rows already built.
    pub intr_3f9: u8,
    /// Nonzero routes each resolved vector through Intr+2e0 and Intr+2e8.
    pub intr_1569: u8,
}

/// The interrupt-service interface of one engine object, as returned by
/// the class cast to _nv003131rm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceRef(pub NonZeroU64);

pub trait Diagnostics {
    /// _nv047869rm(module, line << 16 | flags, value); the value is passed
    /// only when flag 0x1000 is set.
    fn print(&mut self, module: u32, line: u32, value: Option<u32>);
    /// _nv046745rm(line).
    fn assert_failed(&mut self, line: u32);
    /// _nv046747rm(status, line).
    fn assert_status(&mut self, status: NvStatus, line: u32);
}

pub trait Services: Diagnostics {
    /// _nv060222rm(Intr+430, _nv052691rm(), capacity, element_size).
    fn table_init(&mut self, capacity: u32, element_size: u32) -> Result<ExecutedStatus, NvStatus>;
    /// _nv060220rm(Intr+430).
    fn table_len(&mut self) -> Result<u32, NvStatus>;
    /// _nv060217rm(Intr+430, row): false when the vector could not grow.
    fn table_append(&mut self, row: Row) -> Result<bool, NvStatus>;
    /// The element the iterator _nv060226rm/_nv060225rm yields for `index`.
    fn table_row(&mut self, index: u32) -> Result<Row, NvStatus>;
    /// Stores through the element pointer of `index`.
    fn table_set_row(&mut self, index: u32, row: Row) -> Result<(), NvStatus>;
    /// _nv060228rm(Intr+430, 0); the original ignores its status.
    fn table_trim(&mut self) -> Result<(), NvStatus>;
    /// _nv060221rm(Intr+430).
    fn table_destroy(&mut self) -> Result<(), NvStatus>;
    /// _nv040331rm(_nv030608rm(GPU)): engines in the KernelFifo table,
    /// without its SOFTWARE record.
    fn engine_count(&mut self) -> Result<u32, NvStatus>;
    /// _nv052687rm(bytes) and its zero fill: false when it returned null.
    fn scratch_alloc(&mut self, bytes: u64) -> Result<bool, NvStatus>;
    /// _nv052701rm(scratch).
    fn scratch_free(&mut self) -> Result<(), NvStatus>;
    /// Slot 190 of the object at GPU+1ea0, called as (GPU, object,
    /// 0xffffffff, 1, 1).
    fn gpu_1ea0_190(&mut self) -> Result<ExecutedStatus, NvStatus>;
    /// KernelFifo+1b8(GPU, KernelFifo, 0x10, index, column, out), which is
    /// _nv040256rm on GV100: the executed status or the column value.
    fn engine_info(
        &mut self,
        index: u32,
        column: Column,
    ) -> Result<Result<u32, NvStatus>, NvStatus>;
    /// _nv030522rm(GPU, descriptor) cast with _nv005245rm to _nv003131rm:
    /// None when there is no object or it is not an interrupt service.
    fn intr_service(&mut self, descriptor: u32) -> Result<Option<ServiceRef>, NvStatus>;
    /// _nv060217rm(Intr+15e8, service): false when the vector could not grow.
    fn register_service(&mut self, service: ServiceRef) -> Result<bool, NvStatus>;
    /// _nv013840rm(GPU, Intr, service, row, _nv013839rm).
    fn nonstall_vector(
        &mut self,
        service: ServiceRef,
        row: &mut Row,
    ) -> Result<ExecutedStatus, NvStatus>;
    /// _nv013840rm(GPU, Intr, service, row, _nv013838rm).
    fn stall_vector(
        &mut self,
        service: ServiceRef,
        row: &mut Row,
    ) -> Result<ExecutedStatus, NvStatus>;
    /// Intr+2e0(GPU, Intr, vector, engine); the status is ignored.
    fn route_nonstall_2e0(&mut self, vector: u32, engine: u16) -> Result<(), NvStatus>;
    /// Intr+2e8(GPU, Intr, vector, engine); the status is ignored.
    fn route_stall_2e8(&mut self, vector: u32, engine: u16) -> Result<(), NvStatus>;
}

/// _nv037672rm, bound at Intr+318: the constant-zero body.
pub const fn static_rows_318() -> NvStatus {
    NvStatus::OK
}

/// _nv037647rm, bound at Intr+330: appends `rows` when flag bit 1 is set.
/// Rows appended before a failure stay in the table.
fn append_fixed_rows<S: Services>(
    services: &mut S,
    flags: u32,
    rows: &[Row],
) -> Result<NvStatus, NvStatus> {
    if flags & FLAG_NONSTALL != 0 {
        for row in rows {
            if !services.table_append(*row)? {
                services.print(MODULE_INTR_GV100, 0x3b, None);
                services.assert_failed(0x3b);
                return Ok(NO_MEMORY);
            }
        }
    }
    Ok(NvStatus::OK)
}

/// How the body of _nv037659rm ended.
enum Ended {
    /// Leaves through the common exit, which frees the scratch array.
    Freed(NvStatus),
    /// The failed append to Intr+15e8 returns 0x51 without freeing it.
    NotFreed,
}

/// The PMC0 mask _nv037659rm stores at row+4: `1 << (stall & 31)` unless
/// Intr+3f1 is set or the stall vector is invalid.
fn pmc_mask(state: &State, stall: u32) -> u32 {
    if state.intr_3f1 != 0 || stall == INVALID_VECTOR {
        0
    } else {
        1 << (stall & 31)
    }
}

fn engine_rows_body<S: Services>(
    services: &mut S,
    state: &State,
    slots: &mut [Option<ServiceRef>],
    first: u32,
    flags: u32,
) -> Result<Ended, NvStatus> {
    let failed = |services: &mut S, status: NvStatus, line: u32| {
        services.print(MODULE_INTR, line, Some(status.0));
        services.assert_status(status, line);
        Ok(Ended::Freed(status))
    };
    if state.intr_3f3 != 0 {
        let status = services.gpu_1ea0_190()?.status();
        if status != NvStatus::OK {
            return failed(services, status, 0x3b1);
        }
    }
    // One row per engine: the engine index, a zero mask and no vectors.
    for (index, slot) in (0u32..).zip(slots.iter_mut()) {
        let engine = match services.engine_info(index, Column::MC_ENGINE)? {
            Ok(engine) => engine,
            Err(status) => return failed(services, status, 0x3bf),
        };
        let row = Row {
            engine: engine as u16,
            pmc: 0,
            nonstall: INVALID_VECTOR,
            stall: INVALID_VECTOR,
        };
        if !services.table_append(row)? {
            return failed(services, NO_MEMORY, 0x3c7);
        }
        let descriptor = match services.engine_info(index, Column::DESCRIPTOR)? {
            Ok(descriptor) => descriptor,
            Err(status) => return failed(services, status, 0x3cf),
        };
        if let Some(service) = services.intr_service(descriptor)? {
            *slot = Some(service);
            if !services.register_service(service)? {
                services.print(MODULE_INTR, 0x3dc, None);
                services.assert_failed(0x3dc);
                return Ok(Ended::NotFreed);
            }
        }
    }
    // All nonstall vectors are resolved before the first stall vector.
    if flags & FLAG_NONSTALL != 0 {
        for (index, slot) in (first..).zip(slots.iter()) {
            let Some(service) = *slot else { continue };
            let mut row = services.table_row(index)?;
            let status = services.nonstall_vector(service, &mut row)?.status();
            services.table_set_row(index, row)?;
            if status != NvStatus::OK {
                return failed(services, status, 0x3f3);
            }
        }
    }
    if flags & FLAG_STALL != 0 {
        for (index, slot) in (first..).zip(slots.iter()) {
            let Some(service) = *slot else { continue };
            let mut row = services.table_row(index)?;
            let status = services.stall_vector(service, &mut row)?.status();
            services.table_set_row(index, row)?;
            if status != NvStatus::OK {
                return failed(services, status, 0x408);
            }
        }
    }
    if state.intr_1569 != 0 {
        for (index, slot) in (first..).zip(slots.iter()) {
            if slot.is_none() {
                continue;
            }
            let row = services.table_row(index)?;
            // The nonstall vector is routed even when it is invalid.
            if flags & FLAG_NONSTALL != 0 {
                services.route_nonstall_2e0(row.nonstall, row.engine)?;
            }
            if row.stall != INVALID_VECTOR {
                services.route_stall_2e8(row.stall, row.engine)?;
            }
        }
    }
    // Every new row gets its mask, with or without an interrupt service.
    for index in first..services.table_len()? {
        let mut row = services.table_row(index)?;
        row.pmc = pmc_mask(state, row.stall);
        services.table_set_row(index, row)?;
    }
    Ok(Ended::Freed(NvStatus::OK))
}

/// _nv037665rm, bound at Intr+338, which tail-calls _nv037659rm (Intr+308)
/// with the unused object _nv030544rm returns. `scratch` holds the
/// per-engine service pointers the original keeps in a temporary array; an
/// array shorter than the engine count is an unavailable service
/// (`Err(INVALID_ARGUMENT)`), not an executed status.
fn append_engine_rows<S: Services>(
    services: &mut S,
    state: &State,
    scratch: &mut [Option<ServiceRef>],
    flags: u32,
) -> Result<NvStatus, NvStatus> {
    let count = services.engine_count()?;
    let first = services.table_len()?;
    let slots = scratch
        .get_mut(..count as usize)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    if !services.scratch_alloc(u64::from(count) * 8)? {
        services.print(MODULE_INTR, 0x3a7, None);
        services.assert_failed(0x3a7);
        return Ok(NO_MEMORY);
    }
    for slot in slots.iter_mut() {
        *slot = None;
    }
    match engine_rows_body(services, state, slots, first, flags)? {
        Ended::Freed(status) => {
            services.scratch_free()?;
            Ok(status)
        }
        Ended::NotFreed => Ok(NO_MEMORY),
    }
}

fn build_with_rows<S: Services>(
    services: &mut S,
    state: &mut State,
    scratch: &mut [Option<ServiceRef>],
    flags: u32,
    fixed_rows: &[Row],
) -> Result<NvStatus, NvStatus> {
    let status = services.table_init(TABLE_CAPACITY, ROW_BYTES)?.status();
    if status != NvStatus::OK {
        services.print(MODULE_INTR, 0x465, Some(status.0));
        services.assert_status(status, 0x465);
        return Ok(status);
    }
    // The failure branch of Intr+318 (line 0x46e) cannot be taken with
    // the GV100 binding.
    let _ = static_rows_318();
    let first = services.table_len()?;
    let status = if flags & FLAG_STALL != 0 && state.intr_3f8 != 0 {
        services.print(MODULE_INTR, 0x2e3, None);
        services.assert_failed(0x2e3);
        INVALID_STATE
    } else if flags & FLAG_NONSTALL != 0 && state.intr_3f9 != 0 {
        services.print(MODULE_INTR, 0x2e6, None);
        services.assert_failed(0x2e6);
        INVALID_STATE
    } else {
        state.intr_3f8 = u8::from(flags & FLAG_STALL != 0);
        state.intr_3f9 = u8::from(flags & FLAG_NONSTALL != 0);
        let status = append_fixed_rows(services, flags, fixed_rows)?;
        if status != NvStatus::OK {
            services.print(MODULE_INTR, 0x2ed, Some(status.0));
            services.assert_status(status, 0x2ed);
        }
        status
    };
    if status != NvStatus::OK {
        services.print(MODULE_INTR, 0x471, Some(status.0));
        services.assert_status(status, 0x471);
        services.table_destroy()?;
        return Ok(status);
    }
    // A fixed row may select at most one PMC0 bit; a violation is only
    // reported.
    for index in first..services.table_len()? {
        let pmc = services.table_row(index)?.pmc;
        if pmc & pmc.wrapping_sub(1) != 0 {
            services.print(MODULE_INTR, 0x2fb, None);
            services.assert_failed(0x2fb);
        }
    }
    let status = append_engine_rows(services, state, scratch, flags)?;
    if status != NvStatus::OK {
        services.print(MODULE_INTR, 0x476, Some(status.0));
        services.assert_status(status, 0x476);
        services.table_destroy()?;
        return Ok(status);
    }
    services.table_trim()?;
    if state.intr_3f2 != 0 {
        for index in 0..services.table_len()? {
            let nonstall = services.table_row(index)?.nonstall;
            if nonstall != INVALID_VECTOR && nonstall & 0x20 != 0 {
                services.print(MODULE_INTR, 0x492, None);
                services.assert_failed(0x492);
            }
        }
    }
    Ok(NvStatus::OK)
}

/// _nv037657rm, bound at Intr+310, for the vector at Intr+430. The
/// executed status is that of the first failed step; the table is
/// destroyed on every failure after its init and the Intr+318 step.
pub fn build_table<S: Services>(
    services: &mut S,
    state: &mut State,
    scratch: &mut [Option<ServiceRef>],
    flags: u32,
) -> Result<NvStatus, NvStatus> {
    build_with_rows(services, state, scratch, flags, &FIXED_ROWS)
}

#[cfg(test)]
mod builder_tests {
    extern crate std;
    use super::super::gv100::stall_routes::{Engine, Engines, Route, StallRoutes};
    use super::*;
    use crate::mmu::engine_discovery::{hardware_engine_count, translate, EngineRecord, Selector};
    use std::{collections::BTreeMap, format, string::String, vec::Vec};

    const NONE: u32 = u32::MAX;

    /// Fixture answers for one engine, in oracle order.
    #[derive(Clone, Copy, Default)]
    struct Engine11 {
        engine: (u32, u32),
        descriptor: (u32, u32),
        /// 0: no object, 1: object without the interface, 2: service.
        kind: u32,
        /// Status, whether the vector is stored, and the vector.
        nonstall: (u32, u32, u32),
        stall: (u32, u32, u32),
    }

    struct Model {
        rows: Vec<Row>,
        init: u32,
        append_fail: u32,
        appends: u32,
        alloc_ok: bool,
        status_190: u32,
        register_fail: u32,
        registers: u32,
        engines: Vec<Engine11>,
        records: Vec<EngineRecord>,
        lookups: usize,
        unavailable: bool,
        trace: Vec<String>,
    }
    impl Default for Model {
        fn default() -> Self {
            Self {
                rows: Vec::new(),
                init: 0,
                append_fail: NONE,
                appends: 0,
                alloc_ok: true,
                status_190: 0,
                register_fail: NONE,
                registers: 0,
                engines: Vec::new(),
                records: Vec::new(),
                lookups: 0,
                unavailable: false,
                trace: Vec::new(),
            }
        }
    }
    impl Model {
        fn engine(&self, service: ServiceRef) -> Engine11 {
            self.engines[service.0.get() as usize - 1]
        }
        fn count(&self) -> u32 {
            if self.records.is_empty() {
                self.engines.len() as u32
            } else {
                hardware_engine_count(&self.records).unwrap() as u32
            }
        }
    }
    impl Diagnostics for Model {
        fn print(&mut self, module: u32, line: u32, value: Option<u32>) {
            let value = value.map_or("-".into(), |value| format!("{value:x}"));
            self.trace.push(format!("p:{module:x}:{line:x}:{value}"));
        }
        fn assert_failed(&mut self, line: u32) {
            self.trace.push(format!("a:{line:x}"));
        }
        fn assert_status(&mut self, status: NvStatus, line: u32) {
            self.trace.push(format!("as:{line:x}:{:x}", status.0));
        }
    }
    impl Services for Model {
        fn table_init(
            &mut self,
            capacity: u32,
            element_size: u32,
        ) -> Result<ExecutedStatus, NvStatus> {
            if self.unavailable {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            self.trace.push(format!("ti:{capacity:x}:{element_size:x}"));
            if self.init == 0 {
                self.rows.clear();
            }
            Ok(ExecutedStatus::completed(NvStatus(self.init)))
        }
        fn table_len(&mut self) -> Result<u32, NvStatus> {
            Ok(self.rows.len() as u32)
        }
        fn table_append(&mut self, row: Row) -> Result<bool, NvStatus> {
            self.trace.push(format!(
                "ap:{:x}:{:x}:{:x}:{:x}",
                row.engine, row.pmc, row.nonstall, row.stall
            ));
            self.appends += 1;
            if self.appends - 1 == self.append_fail {
                return Ok(false);
            }
            self.rows.push(row);
            Ok(true)
        }
        fn table_row(&mut self, index: u32) -> Result<Row, NvStatus> {
            self.rows
                .get(index as usize)
                .copied()
                .ok_or(NvStatus::INVALID_ARGUMENT)
        }
        fn table_set_row(&mut self, index: u32, row: Row) -> Result<(), NvStatus> {
            *self
                .rows
                .get_mut(index as usize)
                .ok_or(NvStatus::INVALID_ARGUMENT)? = row;
            Ok(())
        }
        fn table_trim(&mut self) -> Result<(), NvStatus> {
            self.trace.push("trim".into());
            Ok(())
        }
        fn table_destroy(&mut self) -> Result<(), NvStatus> {
            self.trace.push("td".into());
            self.rows.clear();
            Ok(())
        }
        fn engine_count(&mut self) -> Result<u32, NvStatus> {
            self.trace.push("cnt".into());
            Ok(self.count())
        }
        fn scratch_alloc(&mut self, bytes: u64) -> Result<bool, NvStatus> {
            self.trace.push(format!("al:{bytes:x}"));
            Ok(self.alloc_ok)
        }
        fn scratch_free(&mut self) -> Result<(), NvStatus> {
            self.trace.push("fr".into());
            Ok(())
        }
        fn gpu_1ea0_190(&mut self) -> Result<ExecutedStatus, NvStatus> {
            self.trace.push("k190".into());
            Ok(ExecutedStatus::completed(NvStatus(self.status_190)))
        }
        fn engine_info(
            &mut self,
            index: u32,
            column: Column,
        ) -> Result<Result<u32, NvStatus>, NvStatus> {
            let number = if column == Column::MC_ENGINE { 8 } else { 0 };
            self.trace.push(format!("x:{index:x}:{number:x}"));
            if !self.records.is_empty() {
                // The published engine table answers through the
                // existing index translation.
                return Ok(translate(&self.records, Selector::Index(index), column)
                    .map(|found| found.value));
            }
            let engine = self.engines[index as usize];
            let (status, value) = if number == 8 {
                engine.engine
            } else {
                engine.descriptor
            };
            Ok(if status == 0 {
                Ok(value)
            } else {
                Err(NvStatus(status))
            })
        }
        fn intr_service(&mut self, descriptor: u32) -> Result<Option<ServiceRef>, NvStatus> {
            self.trace.push(format!("svc:{descriptor:x}"));
            self.lookups += 1;
            let kind = self.engines[self.lookups - 1].kind;
            Ok((kind == 2).then(|| ServiceRef(NonZeroU64::new(self.lookups as u64).unwrap())))
        }
        fn register_service(&mut self, service: ServiceRef) -> Result<bool, NvStatus> {
            self.trace.push(format!("reg:{:x}", service.0));
            self.registers += 1;
            Ok(self.registers - 1 != self.register_fail)
        }
        fn nonstall_vector(
            &mut self,
            service: ServiceRef,
            row: &mut Row,
        ) -> Result<ExecutedStatus, NvStatus> {
            self.trace
                .push(format!("ns:{:x}:{:x}", service.0, row.engine));
            let (status, stored, vector) = self.engine(service).nonstall;
            if stored != 0 {
                row.nonstall = vector;
            }
            Ok(ExecutedStatus::completed(NvStatus(status)))
        }
        fn stall_vector(
            &mut self,
            service: ServiceRef,
            row: &mut Row,
        ) -> Result<ExecutedStatus, NvStatus> {
            self.trace
                .push(format!("st:{:x}:{:x}", service.0, row.engine));
            let (status, stored, vector) = self.engine(service).stall;
            if stored != 0 {
                row.stall = vector;
            }
            Ok(ExecutedStatus::completed(NvStatus(status)))
        }
        fn route_nonstall_2e0(&mut self, vector: u32, engine: u16) -> Result<(), NvStatus> {
            self.trace.push(format!("r2e0:{vector:x}:{engine:x}"));
            Ok(())
        }
        fn route_stall_2e8(&mut self, vector: u32, engine: u16) -> Result<(), NvStatus> {
            self.trace.push(format!("r2e8:{vector:x}:{engine:x}"));
            Ok(())
        }
    }

    const CLEAR: State = State {
        intr_3f1: 0,
        intr_3f2: 0,
        intr_3f3: 0,
        intr_3f8: 0,
        intr_3f9: 0,
        intr_1569: 1,
    };

    fn service(stall: u32) -> Engine11 {
        Engine11 {
            engine: (0, 0x54),
            descriptor: (0, 0xd334_df00),
            kind: 2,
            nonstall: (0, 0, 0),
            stall: (0, 1, stall),
        }
    }

    #[test]
    fn fixed_rows_match_the_stall_route_table() {
        let routes = StallRoutes::new(&[]);
        let mut all = Engines::default();
        let mut mask = 0;
        for row in FIXED_ROWS {
            let engine = Engine::new(row.engine).unwrap();
            all.insert(engine);
            mask |= row.pmc;
            assert_eq!(routes.decode(row.pmc).contains(engine), row.pmc != 0);
            assert_eq!(row.to_bytes()[4..8], row.pmc.to_le_bytes());
        }
        assert_eq!(routes.encode(&all), mask);
        let engine = Engine::new(0).unwrap();
        for stall in (0..70).chain([INVALID_VECTOR]) {
            for leaf in [0, 1] {
                let state = State {
                    intr_3f1: leaf,
                    ..CLEAR
                };
                assert_eq!(
                    pmc_mask(&state, stall),
                    Route::device(engine, stall, leaf != 0).pmc
                );
            }
        }
    }

    #[test]
    fn full_build_appends_fixed_then_engine_rows() {
        let mut model = Model {
            engines: std::vec![
                service(12),
                Engine11 {
                    engine: (0, 0x1_0011),
                    kind: 1,
                    ..Engine11::default()
                }
            ],
            ..Model::default()
        };
        let mut state = CLEAR;
        let mut scratch = [None; 2];
        assert_eq!(
            build_table(&mut model, &mut state, &mut scratch, 3),
            Ok(NvStatus::OK)
        );
        assert_eq!((state.intr_3f8, state.intr_3f9), (1, 1));
        assert_eq!(model.rows[..15], FIXED_ROWS);
        assert_eq!(
            model.rows[15..],
            [
                Row {
                    engine: 0x54,
                    pmc: 0x1000,
                    nonstall: INVALID_VECTOR,
                    stall: 12
                },
                Row {
                    engine: 0x11,
                    pmc: 0,
                    nonstall: INVALID_VECTOR,
                    stall: INVALID_VECTOR
                }
            ]
        );
        let tail = model.trace[model.trace.len() - 6..].join(" ");
        assert_eq!(tail, "ns:1:54 st:1:54 r2e0:ffffffff:54 r2e8:c:54 fr trim");
    }

    #[test]
    fn rebuilding_a_built_kind_is_rejected_and_destroys_the_table() {
        let mut model = Model::default();
        let mut state = State {
            intr_3f9: 1,
            ..CLEAR
        };
        assert_eq!(
            build_table(&mut model, &mut state, &mut [], 2),
            Ok(INVALID_STATE)
        );
        assert_eq!(
            model.trace,
            [
                "ti:80:10",
                "p:e441f39:2e6:-",
                "a:2e6",
                "p:e441f39:471:40",
                "as:471:40",
                "td"
            ]
        );
        assert_eq!((state.intr_3f8, state.intr_3f9), (0, 1));
    }

    #[test]
    fn unavailable_services_and_short_scratch_are_not_a_status() {
        let mut model = Model {
            unavailable: true,
            ..Model::default()
        };
        let mut state = CLEAR;
        assert_eq!(
            build_table(&mut model, &mut state, &mut [], 3),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(state, CLEAR);
        let mut model = Model {
            engines: std::vec![service(1), service(2)],
            ..Model::default()
        };
        let mut scratch = [None; 1];
        assert_eq!(
            build_table(&mut model, &mut state, &mut scratch, 1),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert!(!model.trace.iter().any(|event| event.starts_with("al:")));
    }

    #[test]
    #[ignore = "requires the hash-pinned original Intr table oracle"]
    fn compare_original_intr_table() {
        let path = std::env::var_os("NV_RS_INTR_TABLE_ORACLE").expect("generate the oracle first");
        let fixture = std::fs::read_to_string(path).unwrap();
        let mut counts = BTreeMap::new();
        for line in fixture.lines() {
            let (kind, rest) = line.split_at(1);
            let mut parts = rest.split(';');
            let mut words = || -> Vec<u32> {
                parts
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .map(|word| u32::from_str_radix(word, 16).unwrap())
                    .collect()
            };
            let (inputs, outputs, rows, table) = (words(), words(), words(), words());
            let expected = parts.next().unwrap();
            let mut state = State {
                intr_3f1: inputs[1] as u8,
                intr_3f2: inputs[2] as u8,
                intr_3f3: inputs[3] as u8,
                intr_3f8: inputs[4] as u8,
                intr_3f9: inputs[5] as u8,
                intr_1569: inputs[6] as u8,
            };
            let engines: Vec<Engine11> = inputs[14..]
                .as_chunks::<11>()
                .0
                .iter()
                .map(|word| Engine11 {
                    engine: (word[0], word[1]),
                    descriptor: (word[2], word[3]),
                    kind: word[4],
                    nonstall: (word[5], word[6], word[7]),
                    stall: (word[8], word[9], word[10]),
                })
                .collect();
            assert_eq!(engines.len(), inputs[13] as usize, "{line}");
            let bytes: Vec<u8> = table.iter().map(|byte| *byte as u8).collect();
            let mut model = Model {
                init: inputs[8],
                append_fail: inputs[9],
                alloc_ok: inputs[10] != 0,
                status_190: inputs[11],
                register_fail: inputs[12],
                engines,
                records: bytes
                    .as_chunks::<100>()
                    .0
                    .iter()
                    .map(|record| EngineRecord::from_bytes(record).unwrap())
                    .collect(),
                ..Model::default()
            };
            assert_eq!(model.count(), inputs[13], "{line}");
            // Variant 1 replaces the fixed rows of .rodata in the oracle.
            let variant: Vec<Row> = FIXED_ROWS
                .iter()
                .enumerate()
                .map(|(index, row)| match (inputs[7], index) {
                    (1, 2) => Row {
                        pmc: 0x0030_0000,
                        ..*row
                    },
                    (1, 5) => Row {
                        nonstall: 0x25,
                        ..*row
                    },
                    (1, 9) => Row {
                        pmc: 0xffff_ffff,
                        nonstall: INVALID_VECTOR,
                        ..*row
                    },
                    _ => *row,
                })
                .collect();
            let mut scratch = [None; 32];
            let status =
                build_with_rows(&mut model, &mut state, &mut scratch, inputs[0], &variant).unwrap();
            assert_eq!(
                [
                    status.0,
                    u32::from(state.intr_3f8),
                    u32::from(state.intr_3f9)
                ],
                outputs[..],
                "{line}"
            );
            let observed: Vec<u32> = model
                .rows
                .iter()
                .flat_map(|row| [u32::from(row.engine), row.pmc, row.nonstall, row.stall])
                .collect();
            assert_eq!(observed, rows, "{line}");
            assert_eq!(model.trace.join(" "), expected, "{line}");
            *counts.entry(kind).or_insert(0) += 1;
        }
        assert_eq!(
            counts.into_iter().collect::<Vec<_>>(),
            [("D", 332), ("R", 8), ("T", 114), ("V", 3)]
        );
    }
}
