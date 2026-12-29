//! VRR / G-Sync Variable Refresh Rate & Tear-Free MCLK Switching (`headVrrRelease`).
//!
//! Implements `RmVrrMaxFrameDeltaOverride`, `RmInternalVrrMclkOn2h1or`, and per-head
//! VRR scanout release timing (`NV_PDISP_RG_FLIPLOCK_VRR_*`) for Adaptive-Sync / G-Sync displays.

use crate::gpu::registers::RegisterIo;
use nv_win_abi::NvStatus;

/// `NVDisplay` per-head VRR release trigger register base (`head = 0..4`).
pub const NV_PDISP_RG_VRR_RELEASE_BASE: u32 = 0x0061_6340;
pub const NV_PDISP_RG_VRR_STRIDE: u32 = 0x0000_0800;
pub const VRR_RELEASE_TRIGGER_BIT: u32 = 1 << 0;

/// Per-head VRR / G-Sync state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrrHeadState {
    pub enabled: bool,
    pub min_refresh_hz: u16,
    pub max_refresh_hz: u16,
    pub max_frame_delta_us: u32,
    pub mclk_switch_in_vblank: bool,
    pub release_count: u64,
}

impl Default for VrrHeadState {
    fn default() -> Self {
        Self::new()
    }
}

impl VrrHeadState {
    pub const fn new() -> Self {
        Self {
            enabled: false,
            min_refresh_hz: 48,
            max_refresh_hz: 144,
            max_frame_delta_us: 20_833, // 1 / 48 Hz
            mclk_switch_in_vblank: true,
            release_count: 0,
        }
    }

    /// Configures VRR refresh bounds (`min_hz..=max_hz`) and optional `RmVrrMaxFrameDeltaOverride`.
    pub fn configure(
        &mut self,
        min_hz: u16,
        max_hz: u16,
        max_delta_override_us: Option<u32>,
    ) -> NvStatus {
        if min_hz == 0 || max_hz < min_hz || max_hz > 540 {
            return NvStatus(0x1f); // NV_ERR_INVALID_ARGUMENT
        }
        self.enabled = true;
        self.min_refresh_hz = min_hz;
        self.max_refresh_hz = max_hz;
        self.max_frame_delta_us = max_delta_override_us.unwrap_or(1_000_000 / u32::from(min_hz));
        NvStatus::OK
    }

    /// Implements `headVrrRelease` (`0x5d6aef0`): triggers hardware VRR scanout release for `head`.
    pub fn release_frame(&mut self, io: &mut impl RegisterIo, head: u8) -> Result<(), NvStatus> {
        if !self.enabled || head >= 4 {
            return Err(NvStatus(0x40));
        }
        let reg = NV_PDISP_RG_VRR_RELEASE_BASE + (head as u32) * NV_PDISP_RG_VRR_STRIDE;
        io.write32(reg, VRR_RELEASE_TRIGGER_BIT)?;
        self.release_count = self.release_count.saturating_add(1);
        Ok(())
    }

    /// Returns true if an MCLK switch (`RmInternalVrrMclkOn2h1or`) fits inside `vblank_us`.
    pub const fn can_switch_mclk_in_vblank(&self, vblank_us: u32) -> bool {
        self.mclk_switch_in_vblank && vblank_us >= 250
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockVrrRegs {
        last_reg: u32,
        last_val: u32,
    }

    impl RegisterIo for MockVrrRegs {
        fn read32(&mut self, _offset: u32) -> Result<u32, NvStatus> {
            Ok(0)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.last_reg = offset;
            self.last_val = value;
            Ok(())
        }
    }

    #[test]
    fn vrr_configures_bounds_releases_frame_and_checks_mclk_vblank() {
        let mut regs = MockVrrRegs {
            last_reg: 0,
            last_val: 0,
        };
        let mut vrr = VrrHeadState::new();
        assert_eq!(vrr.configure(48, 240, None), NvStatus::OK);
        assert_eq!(vrr.max_frame_delta_us, 20_833);
        vrr.release_frame(&mut regs, 1).unwrap();
        assert_eq!(
            regs.last_reg,
            NV_PDISP_RG_VRR_RELEASE_BASE + NV_PDISP_RG_VRR_STRIDE
        );
        assert_eq!(regs.last_val, VRR_RELEASE_TRIGGER_BIT);
        assert!(vrr.can_switch_mclk_in_vblank(300));
        assert!(!vrr.can_switch_mclk_in_vblank(100));
    }
}
