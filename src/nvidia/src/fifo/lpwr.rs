//! Selected FIFO LPWR reference acquisition and release.
pub mod engine;
pub mod mutex;
use super::context::{DispatchDiagnostic, DispatchPolicy, DispatchServices};
use crate::gpu::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

const MUTEX: u32 = 6;
const ACQUIRE_ATTEMPTS: usize = 20;

/// Actual PMU/LPWR object state from the same pinned physical GPU. None from
/// the backend means one of those objects is proven absent.
pub struct Policy {
    pub enabled_271: bool,
    pub engine_mask_e0: u32,
    pub engine0_policy_130: u32,
}

pub struct Attempt {
    pub status: ExecutedStatus,
    pub token: u32,
}

pub trait Services {
    fn pmu_policy(&mut self) -> Result<Option<Policy>, NvStatus>;
    /// _nv031518rm with the actual mutex owner, slot and incoming token.
    /// Outer Err means any partial acquisition is retained by the provider.
    fn try_acquire(&mut self, slot: u32, token: u32) -> Result<Attempt, NvStatus>;
    /// _nv031522rm on the same mutex/token. Failure must retain ownership.
    fn release(&mut self, slot: u32, token: u32) -> Result<(), NvStatus>;
    /// Re-read enabled state before each failure fallback operation.
    fn engine_enabled(&mut self, engine: u8) -> Result<bool, NvStatus>;
    fn disable_engine(&mut self, engine: u8) -> Result<(), NvStatus>;
}

/// Held token corresponds to the original FIFO 0x838 marker. The caller
/// serializes the FIFO, PMU objects, and all users of the reference.
#[derive(Default)]
pub struct Reference {
    token: Option<u32>,
}

impl Reference {
    /// Original _nv027655rm. Only executed state-in-use retries. If acquisition
    /// fails, disable the currently enabled LPWR engines in order 0, then 2.
    pub fn acquire(&mut self, ops: &mut (impl Services + ?Sized)) -> Result<bool, NvStatus> {
        let Some(policy) = ops.pmu_policy()? else {
            return Ok(false);
        };
        let pg2 = policy.engine_mask_e0 & 4 != 0;
        let pg0_policy = policy.engine_mask_e0 & 1 != 0 && policy.engine0_policy_130 & 2 != 0;
        if !(pg2 || pg0_policy) || !policy.enabled_271 || self.token.is_some() {
            return Ok(false);
        }
        let mut token = 0;
        for _ in 0..ACQUIRE_ATTEMPTS {
            let attempt = ops.try_acquire(MUTEX, token)?;
            token = attempt.token;
            match attempt.status.status() {
                NvStatus::OK => {
                    self.token = Some(token);
                    return Ok(true);
                }
                NvStatus::STATE_IN_USE => {}
                _ => break,
            }
        }
        for engine in [0, 2] {
            if ops.engine_enabled(engine)? {
                ops.disable_engine(engine)?;
            }
        }
        Ok(false)
    }

    pub const fn is_held(&self) -> bool {
        self.token.is_some()
    }

    /// _nv028130rm release. Retain the token on an unavailable release so
    /// cleanup can retry without reissuing the FIFO command.
    pub fn release(&mut self, ops: &mut (impl Services + ?Sized)) -> Result<(), NvStatus> {
        if let Some(token) = self.token {
            ops.release(MUTEX, token)?;
            self.token = None;
        }
        Ok(())
    }

    pub fn context_owner<'a, B: DispatchPolicy + Services>(
        &'a mut self,
        backend: &'a mut B,
    ) -> ContextOwner<'a, B> {
        ContextOwner {
            reference: self,
            backend,
        }
    }
}

/// Supplies the shared LPWR policy to the physical context submission while
/// retaining the same FIFO and PMU provider for acquisition and cleanup.
pub struct ContextOwner<'a, B> {
    reference: &'a mut Reference,
    backend: &'a mut B,
}

impl<B: DispatchPolicy + Services> DispatchPolicy for ContextOwner<'_, B> {
    fn restriction_policy(&mut self) -> super::preempt::Policy {
        self.backend.restriction_policy()
    }
    fn restricted(&mut self, runlist: u8) -> Result<bool, NvStatus> {
        self.backend.restricted(runlist)
    }
    fn runlist_count(&mut self) -> Result<u32, NvStatus> {
        self.backend.runlist_count()
    }
    fn diagnostic(&mut self, event: DispatchDiagnostic) {
        self.backend.diagnostic(event);
    }
}

impl<B: DispatchPolicy + Services> DispatchServices for ContextOwner<'_, B> {
    fn acquire_lpwr(&mut self) -> Result<bool, NvStatus> {
        self.reference.acquire(self.backend)
    }
    fn release_lpwr(&mut self) -> Result<(), NvStatus> {
        self.reference.release(self.backend)
    }
}

#[cfg(test)]
#[path = "lpwr_tests.rs"]
mod tests;
