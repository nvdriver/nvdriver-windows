//! LPWR / Fine-Grained Power Gating (`GR-PG`, `MSCG`, `ELPG`, `FGPG`).
//!
//! Models stock `580.178.04` `OBJLPWR` engine power-gating controllers
//! (`RMLpwrVidOfaPgIdleThresholdUs`, `RmLpwrCtrlVidOfaRpgParameters`,
//! `RmLpwrSeqFgpgOfaEntryThresholdUs`) to gate idle engines and enter memory
//! self-refresh clock gating (`MSCG`) with refcounted disallow locks.

use nv_win_abi::NvStatus;

/// Individual LPWR power-gating engines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LpwrEngine {
    GrPg = 0,
    Mscg = 1,
    Elpg = 2,
    OfaPg = 3,
    NvdecPg = 4,
    Fgpg = 5,
}

impl LpwrEngine {
    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }
}

/// Per-GPU LPWR power-gating controller (refcounted disallow + idle thresholds).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LpwrController {
    pub supported_mask: u8,
    pub enabled_mask: u8,
    pub gated_mask: u8,
    pub disallow_refs: [u32; 6],
    pub idle_threshold_us: [u32; 6],
    pub entry_counts: [u64; 6],
}

impl Default for LpwrController {
    fn default() -> Self {
        Self::new()
    }
}

impl LpwrController {
    pub const fn new() -> Self {
        Self {
            supported_mask: 0x3f,
            enabled_mask: 0x3f,
            gated_mask: 0,
            disallow_refs: [0; 6],
            idle_threshold_us: [200, 100, 150, 500, 500, 250],
            entry_counts: [0; 6],
        }
    }

    /// Acquires a disallow reference preventing `engine` from entering power-gating
    /// (waking it immediately if currently gated).
    pub fn disallow(&mut self, engine: LpwrEngine) -> NvStatus {
        let idx = engine as usize;
        self.disallow_refs[idx] = self.disallow_refs[idx].saturating_add(1);
        self.gated_mask &= !engine.bit();
        NvStatus::OK
    }

    /// Releases a disallow reference for `engine`.
    pub fn allow(&mut self, engine: LpwrEngine) -> NvStatus {
        let idx = engine as usize;
        if self.disallow_refs[idx] == 0 {
            return NvStatus(0x40); // NV_ERR_INVALID_STATE
        }
        self.disallow_refs[idx] -= 1;
        NvStatus::OK
    }

    /// Evaluates whether `engine` can enter power-gating after `idle_us` microseconds of idleness.
    pub fn try_enter_pg(&mut self, engine: LpwrEngine, idle_us: u32) -> bool {
        let idx = engine as usize;
        let bit = engine.bit();
        if (self.supported_mask & self.enabled_mask & bit) == 0 {
            return false;
        }
        if self.disallow_refs[idx] > 0 || idle_us < self.idle_threshold_us[idx] {
            return false;
        }
        if (self.gated_mask & bit) == 0 {
            self.gated_mask |= bit;
            self.entry_counts[idx] = self.entry_counts[idx].saturating_add(1);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lpwr_pg_honors_disallow_refs_and_idle_thresholds() {
        let mut lpwr = LpwrController::new();
        assert!(!lpwr.try_enter_pg(LpwrEngine::Mscg, 50)); // below 100us
        assert!(lpwr.try_enter_pg(LpwrEngine::Mscg, 100));
        assert_ne!(lpwr.gated_mask & LpwrEngine::Mscg.bit(), 0);
        assert_eq!(lpwr.entry_counts[LpwrEngine::Mscg as usize], 1);

        lpwr.disallow(LpwrEngine::Mscg);
        assert_eq!(lpwr.gated_mask & LpwrEngine::Mscg.bit(), 0);
        assert!(!lpwr.try_enter_pg(LpwrEngine::Mscg, 500));
        assert_eq!(lpwr.allow(LpwrEngine::Mscg), NvStatus::OK);
        assert!(lpwr.try_enter_pg(LpwrEngine::Mscg, 500));
    }
}
