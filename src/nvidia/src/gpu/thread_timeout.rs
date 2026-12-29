//! Original 580 thread-node deadline policy, distinct from OS thread lookup.
//! Nodes must belong to the current RM thread; no registry or OS identity is
//! fabricated here. Service errors stay distinct from executed NV status.
use super::timeout::{GpuId, EXPIRED, INVALID_STATE, OS_DELAY, OS_TIMER};
use nv_win_abi::NvStatus;
pub const ENABLED: u32 = 1;
pub const TIMEOUT_ENABLED: u32 = 2;
pub const ASSERT_ON_TIMEOUT: u32 = 0x10;
pub const RESET_ON_TIMEOUT: u32 = 0x40;
pub const PRINT_INFO: u32 = 1 << 31;
pub const NODE_TIMEOUT_INITIALIZED: u32 = 0x20;
pub const NODE_DEVICE_INIT: u32 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Database {
    pub setup_flags: u32,
    pub timeout_flags: u32,
    pub compute_ms: u64,
    pub non_compute_ms: u64,
    pub compute_gpu_mask: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub enter_ns: u64,
    pub non_compute: u64,
    pub compute: u64,
    pub next_yield_ns: u64,
    pub override_ms: u64,
    pub flags: u32,
}
#[derive(Clone, Copy)]
pub struct Gpu {
    pub id: GpuId,
    pub instance: u32,
    pub attached_915: bool,
    pub reset_918: u8,
}
pub trait Services {
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus>;
    fn delay_us(&mut self, us: u32) -> Result<(), NvStatus>;
    fn print_node(&mut self, node: &Node) -> Result<(), NvStatus>;
    fn log_configured_timeout(&mut self, ms: u64) -> Result<(), NvStatus>;
    fn assert_timeout(&mut self) -> Result<(), NvStatus>;
    fn schedule_cpu(&mut self) -> Result<NvStatus, NvStatus>;
    fn log_yield(&mut self) -> Result<(), NvStatus>;
}
impl Node {
    /// _nv016370. An invalid clock mode can leave entry/yield fields updated,
    /// exactly as the original, without publishing TIMEOUT_INITIALIZED.
    pub fn initialize<S: Services>(
        &mut self,
        io: &mut S,
        db: &Database,
    ) -> Result<NvStatus, NvStatus> {
        let (mut compute, mut non_compute) = if self.flags & 15 != 0 {
            (500, 500)
        } else {
            (db.compute_ms, db.non_compute_ms)
        };
        let now = io.monotonic_ns()?;
        if self.enter_ns == 0 {
            self.enter_ns = now;
        }
        if self.override_ms != 0 {
            compute = self.override_ms;
            non_compute = self.override_ms;
        }
        if self.flags & NODE_DEVICE_INIT != 0 {
            compute = compute.max(60_000);
            non_compute = non_compute.max(60_000);
        }
        self.next_yield_ns = io.monotonic_ns()?.wrapping_add(2_000_000_000);
        if db.timeout_flags & OS_TIMER != 0 {
            self.non_compute = now.wrapping_add(non_compute.wrapping_mul(1_000_000));
            self.compute = now.wrapping_add(compute.wrapping_mul(1_000_000));
        } else if db.timeout_flags & OS_DELAY != 0 {
            self.non_compute = non_compute.wrapping_mul(1000);
            self.compute = compute.wrapping_mul(1000);
        } else {
            return Ok(INVALID_STATE);
        }
        Ok(NvStatus::OK)
    }
    /// _nv016369. Null GPU, zero configured interval and invalid modes return
    /// executed INVALID_STATE; unavailable services return an outer error.
    pub fn check<S: Services>(
        &mut self,
        io: &mut S,
        db: &Database,
        gpu: Option<Gpu>,
        elapsed_us: Option<&mut u64>,
    ) -> Result<NvStatus, NvStatus> {
        let Some(gpu) = gpu else {
            return Ok(INVALID_STATE);
        };
        if !gpu.attached_915 || gpu.reset_918 != 0 {
            return Ok(EXPIRED);
        }
        let configured = db.compute_ms.max(db.non_compute_ms);
        if configured == 0 {
            return Ok(INVALID_STATE);
        }
        let now = io.monotonic_ns()?;
        if let Some(elapsed) = elapsed_us {
            *elapsed = now.wrapping_sub(self.enter_ns) / 1000;
        }
        // Original x86 SHL masks the count to five bits. Valid GPU instances
        // are below32; wrapping_shl also preserves the observed instruction.
        let remaining = if db.compute_gpu_mask & 1u32.wrapping_shl(gpu.instance) != 0 {
            &mut self.compute
        } else {
            &mut self.non_compute
        };
        let expired = if db.timeout_flags & OS_TIMER != 0 {
            now >= *remaining
        } else if db.timeout_flags & OS_DELAY != 0 {
            io.delay_us(100)?;
            *remaining = remaining.saturating_sub(100);
            *remaining == 0
        } else {
            return Ok(INVALID_STATE);
        };
        if !expired {
            return Ok(NvStatus::OK);
        }
        if db.setup_flags & PRINT_INFO != 0 {
            io.print_node(self)?;
        }
        io.log_configured_timeout(configured)?;
        if db.setup_flags & ASSERT_ON_TIMEOUT != 0 {
            io.assert_timeout()?;
        }
        if db.setup_flags & RESET_ON_TIMEOUT != 0 {
            // The caller holds this current-thread node throughout the check.
            // The original reset lookup for the same GPU/thread resolves the
            // same owner. Do not recursively alias it through a backend call.
            let _executed_status = self.reset(io, db)?;
        }
        Ok(EXPIRED)
    }
    fn reset<S: Services>(&mut self, io: &mut S, db: &Database) -> Result<NvStatus, NvStatus> {
        if db.setup_flags & (ENABLED | TIMEOUT_ENABLED) != (ENABLED | TIMEOUT_ENABLED) {
            return Ok(INVALID_STATE);
        }
        let status = self.initialize(io, db)?;
        if status == NvStatus::OK {
            self.flags |= NODE_TIMEOUT_INITIALIZED;
            if db.setup_flags & PRINT_INFO != 0 {
                io.print_node(self)?;
            }
        }
        Ok(status)
    }
    /// _nv059494 after a successful current-node lookup. Lookup failures are
    /// handled by yield_current, not silently manufactured as an empty node.
    fn yield_if_necessary<S: Services>(&mut self, io: &mut S, quiet: bool) -> Result<(), NvStatus> {
        if io.monotonic_ns()? >= self.next_yield_ns {
            let status = io.schedule_cpu()?;
            if status == NvStatus::OK && !quiet {
                io.log_yield()?;
            }
            self.next_yield_ns = io.monotonic_ns()?.wrapping_add(2_000_000_000);
        }
        Ok(())
    }
}
/// Returned only by an actually executed current-thread lookup. Finished
/// preserves its exact NV status, including the original OK/no-node path.
pub enum Lookup<'a> {
    Found(&'a mut Node),
    Finished(NvStatus),
}
pub fn check_current<'a, S: Services, F: FnOnce() -> Result<Lookup<'a>, NvStatus>>(
    io: &mut S,
    db: &Database,
    gpu: Option<Gpu>,
    mut elapsed_us: Option<&mut u64>,
    lookup: F,
) -> Result<NvStatus, NvStatus> {
    if let Some(elapsed) = elapsed_us.as_mut() {
        **elapsed = 0;
    }
    if db.setup_flags & (ENABLED | TIMEOUT_ENABLED) != (ENABLED | TIMEOUT_ENABLED)
        || db.timeout_flags == 0
    {
        return Ok(INVALID_STATE);
    }
    match lookup()? {
        Lookup::Finished(status) => Ok(status),
        Lookup::Found(node) => {
            if node.flags & NODE_TIMEOUT_INITIALIZED == 0 {
                return Ok(INVALID_STATE);
            }
            node.check(io, db, gpu, elapsed_us)
        }
    }
}
pub fn reset_current<'a, S: Services, F: FnOnce() -> Result<Lookup<'a>, NvStatus>>(
    io: &mut S,
    db: &Database,
    lookup: F,
) -> Result<NvStatus, NvStatus> {
    if db.setup_flags & (ENABLED | TIMEOUT_ENABLED) != (ENABLED | TIMEOUT_ENABLED) {
        return Ok(INVALID_STATE);
    }
    match lookup()? {
        Lookup::Finished(status) => Ok(status),
        Lookup::Found(node) => node.reset(io, db),
    }
}
pub fn yield_current<'a, S: Services, F: FnOnce() -> Result<Lookup<'a>, NvStatus>>(
    io: &mut S,
    db: &Database,
    quiet: bool,
    lookup: F,
) -> Result<(), NvStatus> {
    if db.setup_flags & ENABLED == 0 {
        return Ok(());
    }
    if let Lookup::Found(node) = lookup()? {
        node.yield_if_necessary(io, quiet)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "thread_timeout_tests.rs"]
mod tests;
