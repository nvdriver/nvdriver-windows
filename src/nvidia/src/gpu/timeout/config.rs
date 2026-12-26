//! Closed580 Linux default and thread-database initialization policy.
//! Runtime inputs must come from the retained GPU owner, not PCI identity.
//! Callers serialize configuration changes with the actual RM lifecycle.
use super::{Data, GpuId, OS_TIMER};
use crate::gpu::{bringup::ExecutedStatus, thread_timeout::Database};
use nv_win_abi::NvStatus;

pub mod registry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxPolicy {
    /// Original signed computeModeRefCount; only positive values select compute.
    pub compute_refs: i32,
    pub gsp_client: bool,
    pub extended_gsp_init_timeout: bool,
    pub gsp_initialized: bool,
    pub emulation: bool,
    pub simulation: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub timeout_us: u32,
    pub scale: u32,
    pub flags: u32,
}
pub trait Hypervisor {
    fn is_vgx(&mut self) -> Result<bool, NvStatus>;
}
/// Whole049687 policy. Missing hypervisor service is not "not VGX".
pub fn linux_params<H: Hypervisor>(
    policy: LinuxPolicy,
    hypervisor: &mut H,
) -> Result<Params, NvStatus> {
    let timeout_us = if hypervisor.is_vgx()? {
        if policy.gsp_client && policy.extended_gsp_init_timeout && !policy.gsp_initialized {
            4_000_000
        } else {
            1_800_000
        }
    } else if policy.compute_refs > 0 {
        30_000_000
    } else {
        4_000_000
    };
    Ok(Params {
        timeout_us,
        scale: if policy.emulation || policy.simulation {
            60
        } else {
            1
        },
        flags: OS_TIMER,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadPolicy {
    /// Actual allocated GPU instance, independent of timeout GpuId or PCI BDF.
    pub instance: u32,
    pub compute_refs: i32,
    /// Current GPU1e18, not the output scale of the fresh OS query.
    pub scale: u32,
}
pub trait OsParams {
    fn params(&mut self, gpu: GpuId) -> Result<Params, NvStatus>;
}
/// Whole059486: preserve timeout_flags while clearing intervals and mask.
pub fn setup(database: &mut Database, setup_flags: u32) {
    database.non_compute_ms = 0;
    database.compute_ms = 0;
    database.compute_gpu_mask = 0;
    database.setup_flags = setup_flags;
}
/// Whole059487. A failed OS service retains the already changed mask/graphics
/// interval, rather than rolling back original side effects or returning OK.
pub fn configure_thread<O: OsParams>(
    database: &mut Database,
    io: &mut O,
    gpu: GpuId,
    policy: ThreadPolicy,
    timeout_us: u32,
    flags: u32,
) -> Result<ExecutedStatus, NvStatus> {
    let bit = 1u32.wrapping_shl(policy.instance);
    if policy.compute_refs > 0 {
        database.compute_gpu_mask |= bit;
    } else {
        database.compute_gpu_mask &= !bit;
        database.non_compute_ms = u64::from(timeout_us / 1000);
    }
    let params = io.params(gpu)?;
    database.timeout_flags = flags;
    database.compute_ms = u64::from((params.timeout_us / 1000).wrapping_mul(policy.scale));
    Ok(ExecutedStatus::completed(NvStatus::OK))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Defaults {
    pub overridden: bool,
    pub scaled: bool,
    pub default_us: u32,
    pub reset_us: u32,
    pub flags: u32,
    pub scale: u32,
    pub gpu: Option<GpuId>,
}
pub trait Initialize: OsParams {
    fn configure_thread(
        &mut self,
        gpu: GpuId,
        timeout_us: u32,
        flags: u32,
        scale: u32,
    ) -> Result<ExecutedStatus, NvStatus>;
    fn reset_current(&mut self, gpu: GpuId) -> Result<ExecutedStatus, NvStatus>;
}
impl Defaults {
    /// Whole059507. GPUe00 word or GPU921 forces OS_TIMER. Data+10 is the same
    /// storage as GPU1e18: the fresh OS scale is used below and by the thread
    /// configuration, never an independent snapshot from before initialization.
    /// Executed child failures are ignored as in the original; outer
    /// unavailable failures stop with the current partial state retained.
    pub fn initialize<I: Initialize>(
        &mut self,
        io: &mut I,
        gpu: GpuId,
        force_os_timer: bool,
    ) -> Result<(), NvStatus> {
        self.gpu = Some(gpu);
        let params = io.params(gpu)?;
        self.flags = params.flags;
        self.scale = params.scale;
        if !self.overridden {
            self.default_us = params.timeout_us;
            self.reset_us = params.timeout_us;
            self.scaled = false;
        }
        if force_os_timer {
            self.flags = OS_TIMER;
        }
        if !self.scaled {
            self.default_us = self.default_us.wrapping_mul(self.scale);
            self.scaled = true;
        }
        let _executed = io.configure_thread(gpu, self.default_us, self.flags, self.scale)?;
        let _executed = io.reset_current(gpu)?;
        Ok(())
    }
    /// Snapshot only. This grants no completion or readiness: the runtime owner
    /// must quarantine a failed initialization and prohibit new waits until its
    /// required configuration and current-thread services have completed.
    pub const fn timeout_data(&self) -> Data {
        Data {
            default_us: self.default_us,
            default_flags: self.flags,
            gpu: self.gpu,
        }
    }
}

#[cfg(test)]
mod tests;
