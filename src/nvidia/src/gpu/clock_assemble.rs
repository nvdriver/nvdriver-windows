//! Typed independent Rust-state encoding for the selected software clock factory.
//! No original RM heap, native C++ owner, or executable vtable is accepted.
//! Partial roles reject reads of every unencoded field rather than defaulting
//! missing GPU/MemorySystem/FUSE/display facts to their zero padding bytes.
use super::{
    clock_inputs::ObjectOwner,
    clock_level_memory::{Memory, Role},
};
use core::num::{NonZeroU32, NonZeroU64};
use nv_win_abi::NvStatus;
const INVALID: NvStatus = NvStatus(0x40);
/// Actual links and scalar fields produced by the Rust GPU owner. The clock
/// assembler does not discover hardware facts or select a HAL variant.
pub struct Gpu {
    pub object: ObjectOwner,
    pub memory: ObjectOwner,
    pub fuse: ObjectOwner,
    pub bus: ObjectOwner,
    pub display: Option<ObjectOwner>,
    pub notification_owner_2068: u64,
    pub skip_1078_921: bool,
}
pub struct MemorySystem {
    pub object: ObjectOwner,
    pub engine_mask_method: NonZeroU64,
    pub kind_4384: u32,
}
pub struct Fuse {
    pub object: ObjectOwner,
    pub query_118_method: NonZeroU64,
}
pub struct Bus {
    pub object: ObjectOwner,
    pub count_664: u32,
}
pub struct Display {
    pub object: ObjectOwner,
    pub field_190a: bool,
}
/// Every table entry is an observed null or an independently constructed Rust
/// VBIOS-derived table owner; None must not represent unavailable parsing.
pub struct Clock {
    pub object: ObjectOwner,
    pub resource_head: NonZeroU64,
    pub tables: [Option<ObjectOwner>; 18],
    pub pll_settle_time: NonZeroU32,
    pub protected_slots_1498: u64,
    pub diagnostic_field_14a0: u64,
    pub mode_7e0: bool,
    pub field_7d3: u16,
    pub flags_1070: u32,
}
pub struct Inputs {
    pub gpu: Gpu,
    pub clock: Clock,
    pub memory: MemorySystem,
    pub fuse: Fuse,
    pub bus: Bus,
    pub display: Option<Display>,
}
fn same(owner: NonZeroU32, object: ObjectOwner) -> Result<(), NvStatus> {
    if object.gpu == owner {
        Ok(())
    } else {
        Err(INVALID)
    }
}
fn write(
    memory: &mut Memory<'_, '_>,
    object: ObjectOwner,
    offset: u64,
    width: u8,
    value: u64,
) -> Result<(), NvStatus> {
    memory.store(
        object.identity.get().checked_add(offset).ok_or(INVALID)?,
        width,
        value,
    )
}
/// Encode only the selected020153/021074 software-factory input subset. Actual
/// resource construction (017001/020551), remaining PreInit dependencies, HAL
/// selection and physical providers remain prerequisites of the owning caller.
/// This returns no GPU-ready token. Input table bytes/resources stay retained.
pub fn assemble(memory: &mut Memory<'_, '_>, inputs: &Inputs) -> Result<(), NvStatus> {
    let owner = memory.owner();
    let g = &inputs.gpu;
    let c = &inputs.clock;
    for object in [
        g.object,
        g.memory,
        g.fuse,
        g.bus,
        c.object,
        inputs.memory.object,
        inputs.fuse.object,
        inputs.bus.object,
    ] {
        same(owner, object)?;
    }
    if g.memory != inputs.memory.object
        || g.fuse != inputs.fuse.object
        || g.bus != inputs.bus.object
        || g.display != inputs.display.as_ref().map(|p| p.object)
    {
        return Err(INVALID);
    }
    for (object, size, role) in [
        (g.object, 0x2070, Role::GpuClockFacts),
        (c.object, 0x14a8, Role::ClockManagerFacts),
        (g.memory, 0x4388, Role::MemorySystemClockFacts),
        (g.fuse, 0x120, Role::FuseClockFacts),
        (g.bus, 0x668, Role::BusClockFacts),
    ] {
        memory.validate_region(object.identity.get(), size, role, true)?;
    }
    if let Some(p) = &inputs.display {
        same(owner, p.object)?;
        memory.validate_region(
            p.object.identity.get(),
            0x190b,
            Role::DisplayClockFacts,
            true,
        )?;
    }
    memory.validate_region(c.resource_head.get(), 0x18, Role::Other, false)?;
    for table in c.tables.iter().flatten() {
        same(owner, *table)?;
        memory.validate_region(table.identity.get(), 1, Role::Table, false)?;
    }
    // All owner/region checks finish before the first mutation. The numeric
    // labels identify concrete Rust implementations, never callable pointers.
    for (offset, value) in [
        (0x1ec0, g.memory.identity.get()),
        (0x1e78, g.fuse.identity.get()),
        (0x1f78, g.bus.identity.get()),
        (0x1f70, g.display.map_or(0, |p| p.identity.get())),
        (0x2068, g.notification_owner_2068),
    ] {
        write(memory, g.object, offset, 64, value)?;
    }
    write(memory, g.object, 0x921, 8, u64::from(g.skip_1078_921))?;
    for (offset, value) in [
        (0x138, 0x06346210),
        (0x140, 0x0637c590),
        (0x218, 0x06346b00),
        (0x800, c.resource_head.get()),
        (0x8a0, 0),
        (0x1498, c.protected_slots_1498),
        (0x14a0, c.diagnostic_field_14a0),
    ] {
        write(memory, c.object, offset, 64, value)?;
    }
    for (index, table) in c.tables.iter().enumerate() {
        write(
            memory,
            c.object,
            0x810 + index as u64 * 8,
            64,
            table.map_or(0, |t| t.identity.get()),
        )?;
    }
    write(
        memory,
        c.object,
        0x1300,
        32,
        u64::from(c.pll_settle_time.get()),
    )?;
    write(memory, c.object, 0x7e0, 8, u64::from(c.mode_7e0))?;
    write(memory, c.object, 0x7d3, 16, u64::from(c.field_7d3))?;
    write(memory, c.object, 0x1070, 32, u64::from(c.flags_1070))?;
    write(
        memory,
        g.memory,
        0x8c0,
        64,
        inputs.memory.engine_mask_method.get(),
    )?;
    write(
        memory,
        g.memory,
        0x4384,
        32,
        u64::from(inputs.memory.kind_4384),
    )?;
    write(
        memory,
        g.fuse,
        0x118,
        64,
        inputs.fuse.query_118_method.get(),
    )?;
    write(memory, g.bus, 0x664, 32, u64::from(inputs.bus.count_664))?;
    if let Some(p) = &inputs.display {
        write(memory, p.object, 0x190a, 8, u64::from(p.field_190a))?;
    }
    Ok(())
}
