//! Original017001 resource allocation and append, for independently owned Rust
//! storage. Logical addresses identify retained allocations, never native RM
//! objects. Allocation failures are original null returns; unavailable services
//! and invalid ownership remain outer errors with partial allocations retained.
use core::num::NonZeroU64;
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Backend(NvStatus),
    WalkBudget,
}
/// Every successful allocation must remain owned, even when a later operation
/// fails before the resource can be linked. The owner must quarantine partial
/// construction until it can recover or destroy all retained allocations.
pub trait Io {
    fn allocate(&mut self, bytes: u32) -> Result<Option<NonZeroU64>, NvStatus>;
    fn zero(&mut self, address: NonZeroU64, bytes: u32) -> Result<(), NvStatus>;
    fn free(&mut self, address: NonZeroU64) -> Result<(), NvStatus>;
    fn load(&mut self, address: u64, width: u8) -> Result<u64, NvStatus>;
    fn store(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus>;
    fn allocation_failure_notice(&mut self, site: u32) -> Result<(), NvStatus>;
}
/// Exact017001 call order, including captured initial head and payload pointer
/// store before checking its null result. A budget stops malformed Rust input
/// lists; it does not manufacture an original allocation failure/status.
pub fn allocate<B: Io>(
    io: &mut B,
    head_address: NonZeroU64,
    kind: u32,
    bytes: u32,
    walk_budget: core::num::NonZeroU32,
) -> Result<Option<NonZeroU64>, Failure> {
    let backend = Failure::Backend;
    let mut tail = io.load(head_address.get(), 64).map_err(backend)?;
    let Some(node) = io.allocate(0x18).map_err(backend)? else {
        io.allocation_failure_notice(0x55).map_err(backend)?;
        return Ok(None);
    };
    io.zero(node, 0x18).map_err(backend)?;
    let payload = io.allocate(bytes).map_err(backend)?;
    io.store(
        node.get().checked_add(8).ok_or(backend(NvStatus(0x40)))?,
        64,
        payload.map_or(0, NonZeroU64::get),
    )
    .map_err(backend)?;
    let Some(payload) = payload else {
        io.free(node).map_err(backend)?;
        io.allocation_failure_notice(0x60).map_err(backend)?;
        return Ok(None);
    };
    io.zero(payload, bytes).map_err(backend)?;
    io.store(node.get(), 32, u64::from(kind)).map_err(backend)?;
    for _ in 0..walk_budget.get() {
        if tail == 0 {
            io.store(head_address.get(), 64, node.get())
                .map_err(backend)?;
            return Ok(Some(payload));
        }
        let next = io
            .load(tail.checked_add(0x10).ok_or(backend(NvStatus(0x40)))?, 64)
            .map_err(backend)?;
        if next == 0 {
            io.store(tail + 0x10, 64, node.get()).map_err(backend)?;
            return Ok(Some(payload));
        }
        tail = next;
    }
    Err(Failure::WalkBudget)
}
