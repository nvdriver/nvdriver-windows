//! Full GV100 PMU Task Stack (`VFE` -> `THERM` -> `VOLT` -> `CLK` -> `PMGR` -> `PERF`).
//!
//! Coordinates the exact `580.178.04` PMU prerequisite initialization order so that:
//! 1. `VFE` (`RM_PMU_UNIT_PERF = 0x13`) evaluates silicon voltage/frequency equations,
//! 2. `THERM` (`RM_PMU_UNIT_THERM = 0x14`) activates hardware thermal channels & policies,
//! 3. `VOLT` (`RM_PMU_UNIT_VOLT = 0x0e`) loads `VOLT_DEVICE` / `VOLT_RAIL` / `VOLT_POLICY`,
//! 4. `CLK` (`RM_PMU_UNIT_CLK = 0x0d`) loads `CLK_DOMAIN` / `CLK_PROG` / `CLK_VF_POINT`,
//! 5. `PMGR` (`RM_PMU_UNIT_PMGR = 0x18`) loads `PWR_DEVICE` / `PWR_CHANNEL` / `PWR_POLICY`
//!    for real hardware power-limit capping (`nvidia-smi -pl`),
//! 6. `PERF` (`RM_PMU_UNIT_PERF = 0x13`) enables dynamic V/F boost up to `1530 MHz`
//!    (`NDIV = 204`) with strict voltage-before-frequency ramping.

pub use crate::gpu::pmu_clk_groups::UNIT_CLK;
use crate::gpu::pmu_pmgr::{build_pmgr_load_rpc, FUNC_PMGR_LOAD, RPC_SIZE_PMGR_LOAD, UNIT_PMGR};
pub use crate::gpu::pmu_vfe::{build_gv100_vfe_load_rpc, FUNC_VFE_LOAD, UNIT_PERF};
pub use crate::gpu::pmu_volt::UNIT_THERM;
use crate::gpu::pmu_volt::{
    build_volt_load_rpc, clamp_safe_volt_uv, target_volt_uv_for_ndiv, BOOT_VOLT_UV, FUNC_VOLT_LOAD,
    MAX_VOLT_STEP_UV, RPC_SIZE_VOLT_LOAD, UNIT_VOLT,
};
use nv_win_abi::NvStatus;

/// Standard PMU RPC function IDs for task stack load.
pub const FUNC_BOARDOBJ_GRP_CMD: u8 = 0x00;
pub const FUNC_THERM_LOAD: u8 = 0x02;
pub const FUNC_CLK_LOAD: u8 = 0x02;
pub const FUNC_PERF_LOAD: u8 = 0x04;

/// Maximum wire size of a PMU task-stack load RPC (`0x14` bytes for VFE/PMGR/THERM/CLK/PERF,
/// `0x10` bytes for VOLT).
pub const MAX_LOAD_RPC_BYTES: usize = 0x14;

/// GV100 Tesla V100-SXM2 hardware power limit bounds (milliwatts).
pub const V100_MIN_POWER_LIMIT_MW: u32 = 100_000; // 100 W
pub const V100_DEFAULT_POWER_LIMIT_MW: u32 = 300_000; // 300 W
pub const V100_MAX_POWER_LIMIT_MW: u32 = 300_000; // 300 W

/// Ordered PMU initialization stages matching `580.178.04`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PmuTaskStage {
    Vfe = 0,
    Therm = 1,
    Volt = 2,
    Clk = 3,
    Pmgr = 4,
    Perf = 5,
}

impl PmuTaskStage {
    pub const ORDER: [PmuTaskStage; 6] = [
        PmuTaskStage::Vfe,
        PmuTaskStage::Therm,
        PmuTaskStage::Volt,
        PmuTaskStage::Clk,
        PmuTaskStage::Pmgr,
        PmuTaskStage::Perf,
    ];

    pub const fn unit_id(self) -> u8 {
        match self {
            Self::Vfe | Self::Perf => UNIT_PERF,
            Self::Therm => UNIT_THERM,
            Self::Volt => UNIT_VOLT,
            Self::Clk => UNIT_CLK,
            Self::Pmgr => UNIT_PMGR,
        }
    }

    pub const fn load_func_id(self) -> u8 {
        match self {
            Self::Vfe => FUNC_VFE_LOAD,
            Self::Therm => FUNC_THERM_LOAD,
            Self::Volt => FUNC_VOLT_LOAD,
            Self::Clk => FUNC_CLK_LOAD,
            Self::Pmgr => FUNC_PMGR_LOAD,
            Self::Perf => FUNC_PERF_LOAD,
        }
    }

    /// Exact wire length in bytes of the stage's load RPC matching the companion builders.
    pub const fn load_rpc_bytes(self) -> usize {
        match self {
            Self::Volt => RPC_SIZE_VOLT_LOAD,
            Self::Vfe | Self::Pmgr | Self::Therm | Self::Clk | Self::Perf => RPC_SIZE_PMGR_LOAD,
        }
    }

    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }
}

/// PMU RPC load command envelope backed by the verified companion wire builders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmuLoadRpc {
    pub stage: PmuTaskStage,
    pub unit_id: u8,
    pub func_id: u8,
    pub flags: u8,
    pub flcn_status: u8,
    pub payload_size: u16,
    pub arg0: u32,
}

impl PmuLoadRpc {
    pub const fn for_stage(stage: PmuTaskStage) -> Self {
        let arg0 = match stage {
            PmuTaskStage::Volt | PmuTaskStage::Pmgr => 0,
            PmuTaskStage::Vfe | PmuTaskStage::Therm | PmuTaskStage::Clk | PmuTaskStage::Perf => 1,
        };
        Self {
            stage,
            unit_id: stage.unit_id(),
            func_id: stage.load_func_id(),
            flags: 0,
            flcn_status: 0,
            payload_size: stage.load_rpc_bytes() as u16,
            arg0,
        }
    }

    /// Encodes the exact stock 580.178.04 PMU load RPC into `out` and returns the wire length
    /// (`0x10` bytes for `Volt`, `0x14` bytes for `Vfe`/`Pmgr`/`Therm`/`Clk`/`Perf`).
    ///
    /// Delegates `Vfe`, `Volt`, and `Pmgr` directly to their verified companion builders
    /// (`pmu_vfe::build_gv100_vfe_load_rpc`, `pmu_volt::build_volt_load_rpc`,
    /// `pmu_pmgr::build_pmgr_load_rpc`), and uses the matching 16-byte `RM_PMU_RPC_HEADER`
    /// (`[0]=flags, [1]=unit_id, [2]=func_id, [3]=flcn_status`, bytes `4..0x10` zeroed) plus
    /// `+0x10` payload word for `Therm`/`Clk`/`Perf`.
    pub fn encode(&self, out: &mut [u8; MAX_LOAD_RPC_BYTES]) -> usize {
        crate::le::idx::zero(out);
        let len = match self.stage {
            PmuTaskStage::Vfe => {
                let rpc = build_gv100_vfe_load_rpc(self.arg0 != 0);
                out.copy_from_slice(&rpc);
                rpc.len()
            }
            PmuTaskStage::Volt => {
                let rpc = build_volt_load_rpc();
                out[..rpc.len()].copy_from_slice(&rpc);
                rpc.len()
            }
            PmuTaskStage::Pmgr => {
                let rpc = build_pmgr_load_rpc(self.arg0);
                out.copy_from_slice(&rpc);
                rpc.len()
            }
            PmuTaskStage::Therm | PmuTaskStage::Clk | PmuTaskStage::Perf => {
                out[1] = self.unit_id;
                out[2] = self.func_id;
                crate::le::set::u32(out, 0x10, self.arg0);
                MAX_LOAD_RPC_BYTES
            }
        };
        out[0] = self.flags;
        out[3] = self.flcn_status;
        len
    }
}

/// One step of a safe V/F transition plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfStep {
    SetVoltageUv(u32),
    SetGpcNdiv(u16),
}

/// Tracks live PMU task stack readiness, active power limit, and current V/F operating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmuTaskStack {
    pub loaded_mask: u8,
    pub current_volt_uv: u32,
    pub current_gpc_ndiv: u16,
    pub power_limit_mw: u32,
    pub thermal_slowdown_temp_c: u8,
}

impl Default for PmuTaskStack {
    fn default() -> Self {
        Self::new()
    }
}

impl PmuTaskStack {
    pub const fn new() -> Self {
        Self {
            loaded_mask: 0,
            current_volt_uv: BOOT_VOLT_UV,
            current_gpc_ndiv: 172, // 1290.0 MHz boot-voltage safe baseline
            power_limit_mw: V100_DEFAULT_POWER_LIMIT_MW,
            thermal_slowdown_temp_c: 83,
        }
    }

    /// Marks a PMU stage loaded, enforcing strict prerequisite order (`VFE -> THERM -> VOLT -> CLK -> PMGR -> PERF`).
    pub fn mark_stage_loaded(&mut self, stage: PmuTaskStage) -> NvStatus {
        let req_mask = stage.bit().wrapping_sub(1);
        if (self.loaded_mask & req_mask) != req_mask {
            return NvStatus(0x40); // NV_ERR_INVALID_STATE
        }
        self.loaded_mask |= stage.bit();
        NvStatus::OK
    }

    /// Returns true once all 6 PMU prerequisite stages are loaded.
    pub const fn is_full_stack_ready(&self) -> bool {
        self.loaded_mask == 0x3f
    }

    /// Sets hardware power limit (`nvidia-smi -pl`) with GV100 bounds validation.
    pub fn set_power_limit_mw(&mut self, limit_mw: u32) -> NvStatus {
        if !(V100_MIN_POWER_LIMIT_MW..=V100_MAX_POWER_LIMIT_MW).contains(&limit_mw) {
            return NvStatus(0x1f); // NV_ERR_INVALID_ARGUMENT
        }
        self.power_limit_mw = limit_mw;
        NvStatus::OK
    }

    /// Builds a strict voltage-before-frequency (when ramping up) or frequency-before-voltage
    /// (when ramping down) transition plan in `<= 25 mV` voltage increments.
    ///
    /// Returns the number of steps written into `out`.
    pub fn plan_vf_transition(&self, target_ndiv: u16, out: &mut [VfStep; 16]) -> usize {
        let clamped_ndiv = target_ndiv.clamp(100, 204);
        let target_uv = clamp_safe_volt_uv(target_volt_uv_for_ndiv(clamped_ndiv));
        let mut n = 0usize;

        if clamped_ndiv >= self.current_gpc_ndiv {
            // Ramping UP: raise voltage in <= 25 mV steps BEFORE raising GPC NDIV.
            let mut v = self.current_volt_uv;
            while v < target_uv && n + 1 < out.len() {
                let next = v.saturating_add(MAX_VOLT_STEP_UV).min(target_uv);
                out[n] = VfStep::SetVoltageUv(next);
                n += 1;
                v = next;
            }
            if n < out.len() {
                out[n] = VfStep::SetGpcNdiv(clamped_ndiv);
                n += 1;
            }
        } else {
            // Ramping DOWN: lower GPC NDIV BEFORE dropping voltage.
            if n < out.len() {
                out[n] = VfStep::SetGpcNdiv(clamped_ndiv);
                n += 1;
            }
            let mut v = self.current_volt_uv;
            while v > target_uv && n < out.len() {
                let next = v.saturating_sub(MAX_VOLT_STEP_UV).max(target_uv);
                out[n] = VfStep::SetVoltageUv(next);
                n += 1;
                v = next;
            }
        }
        n
    }

    /// Commits a completed V/F transition into live state.
    pub fn commit_vf(&mut self, ndiv: u16, volt_uv: u32) {
        self.current_gpc_ndiv = ndiv;
        self.current_volt_uv = clamp_safe_volt_uv(volt_uv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_prerequisite_order_and_safe_vf_ramp() {
        let mut stack = PmuTaskStack::new();
        // Out-of-order VOLT load before VFE/THERM must fail.
        assert_eq!(stack.mark_stage_loaded(PmuTaskStage::Volt), NvStatus(0x40));
        for stage in PmuTaskStage::ORDER {
            let mut buf = [0u8; MAX_LOAD_RPC_BYTES];
            let len = PmuLoadRpc::for_stage(stage).encode(&mut buf);
            assert_eq!(len, stage.load_rpc_bytes());
            assert_eq!(buf[0], 0);
            assert_eq!(buf[1], stage.unit_id());
            assert_eq!(buf[2], stage.load_func_id());
            assert_eq!(stack.mark_stage_loaded(stage), NvStatus::OK);
        }
        assert!(stack.is_full_stack_ready());

        // Power limit enforcement.
        assert_eq!(stack.set_power_limit_mw(50_000), NvStatus(0x1f));
        assert_eq!(stack.set_power_limit_mw(250_000), NvStatus::OK);
        assert_eq!(stack.power_limit_mw, 250_000);

        // Ramp UP from 172 (1290 MHz, 750 mV) to 204 (1530 MHz, 900 mV):
        // voltage steps MUST precede SetGpcNdiv(204).
        let mut steps = [VfStep::SetGpcNdiv(0); 16];
        let count = stack.plan_vf_transition(204, &mut steps);
        assert!(count >= 2);
        assert_eq!(steps[count - 1], VfStep::SetGpcNdiv(204));
        for s in &steps[..count - 1] {
            assert!(matches!(s, VfStep::SetVoltageUv(_)));
        }

        // Commit 1530 MHz @ 862.5 mV, then ramp DOWN to 172:
        // SetGpcNdiv(172) MUST precede voltage drops.
        stack.commit_vf(204, 862_500);
        let down = stack.plan_vf_transition(172, &mut steps);
        assert!(down >= 2);
        assert_eq!(steps[0], VfStep::SetGpcNdiv(172));
        for s in &steps[1..down] {
            assert!(matches!(s, VfStep::SetVoltageUv(_)));
        }

        // Cross-check complete encoded wire requests byte-for-byte against companion builders.
        let mut buf = [0u8; MAX_LOAD_RPC_BYTES];
        let vfe_len = PmuLoadRpc::for_stage(PmuTaskStage::Vfe).encode(&mut buf);
        assert_eq!(&buf[..vfe_len], &build_gv100_vfe_load_rpc(true)[..]);

        let mut vfe_unload = PmuLoadRpc::for_stage(PmuTaskStage::Vfe);
        vfe_unload.arg0 = 0;
        let vfe_unload_len = vfe_unload.encode(&mut buf);
        assert_eq!(&buf[..vfe_unload_len], &build_gv100_vfe_load_rpc(false)[..]);

        let volt_len = PmuLoadRpc::for_stage(PmuTaskStage::Volt).encode(&mut buf);
        assert_eq!(&buf[..volt_len], &build_volt_load_rpc()[..]);

        let pmgr_len = PmuLoadRpc::for_stage(PmuTaskStage::Pmgr).encode(&mut buf);
        assert_eq!(&buf[..pmgr_len], &build_pmgr_load_rpc(0)[..]);

        let mut pmgr_patched = PmuLoadRpc::for_stage(PmuTaskStage::Pmgr);
        pmgr_patched.arg0 = 0x55;
        let pmgr_patched_len = pmgr_patched.encode(&mut buf);
        assert_eq!(&buf[..pmgr_patched_len], &build_pmgr_load_rpc(0x55)[..]);

        assert_eq!(
            PmuTaskStage::Clk.unit_id(),
            crate::gpu::pmu_clk_groups::UNIT_CLK
        );
        assert_eq!(
            PmuTaskStage::Therm.unit_id(),
            crate::gpu::pmu_volt::UNIT_THERM
        );
        assert_eq!(
            PmuTaskStage::Volt.unit_id(),
            crate::gpu::pmu_volt::UNIT_VOLT
        );
        assert_eq!(
            PmuTaskStage::Pmgr.unit_id(),
            crate::gpu::pmu_pmgr::UNIT_PMGR
        );
        assert_eq!(PmuTaskStage::Perf.unit_id(), crate::gpu::pmu_vfe::UNIT_PERF);
    }
}
