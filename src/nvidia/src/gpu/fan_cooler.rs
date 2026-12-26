//! Fan 2.0 / 3.0 PWM Cooler & Acoustic Policy Controller (`OBJFAN` / `RmFan2XOverride`).
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/fan_cooler.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

pub mod policy_curve;

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

pub const NV_THERM_PWM0: u32 = 0x0002_00e0;
pub const NV_THERM_PWM1: u32 = 0x0002_00e4;
pub const NV_PMGR_TACH0: u32 = 0x0000_e728;
pub const PWM1_SETTING_NEW_BIT: u32 = 1 << 31;

/// Convert a VBIOS fan policy percentage (0..=100) into Q16 fixed-point duty ratio.
pub(crate) const fn rom_percent_q16(percent: u8) -> u32 {
    (percent as u32 * 0x1_0000 + 49) / 100
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FanMode {
    AutoCurve,
    ManualPercent(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanCoolerState {
    pub mode: FanMode,
    pub zero_rpm_stop_temp_c: u8,
    pub zero_rpm_start_temp_c: u8,
    pub max_temp_c: u8,
    pub min_duty_pct: u8,
    pub max_duty_pct: u8,
    pub current_duty_pct: u8,
    pub fan_running: bool,
}

impl Default for FanCoolerState {
    fn default() -> Self {
        Self::new()
    }
}

impl FanCoolerState {
    pub const fn new() -> Self {
        Self {
            mode: FanMode::AutoCurve,
            zero_rpm_stop_temp_c: 45,
            zero_rpm_start_temp_c: 55,
            max_temp_c: 83,
            min_duty_pct: 30,
            max_duty_pct: 100,
            current_duty_pct: 0,
            fan_running: false,
        }
    }

    pub fn evaluate_curve(&mut self, temp_c: u8) -> u8 {
        if let FanMode::ManualPercent(pct) = self.mode {
            let clamped = pct.min(100);
            self.current_duty_pct = clamped;
            self.fan_running = clamped > 0;
            return clamped;
        }
        if !self.fan_running {
            if temp_c < self.zero_rpm_start_temp_c {
                self.current_duty_pct = 0;
                return 0;
            }
            self.fan_running = true;
        } else if temp_c <= self.zero_rpm_stop_temp_c {
            self.fan_running = false;
            self.current_duty_pct = 0;
            return 0;
        }
        let max_duty = self.max_duty_pct.min(100);
        let min_duty = self.min_duty_pct.min(max_duty);
        if temp_c >= self.max_temp_c {
            self.current_duty_pct = max_duty;
            return max_duty;
        }
        let span_t = u32::from(self.max_temp_c.saturating_sub(self.zero_rpm_start_temp_c)).max(1);
        let delta_t = u32::from(temp_c.saturating_sub(self.zero_rpm_start_temp_c));
        let span_d = u32::from(max_duty.saturating_sub(min_duty));
        let duty =
            (u32::from(min_duty) + (delta_t * span_d) / span_t).min(u32::from(max_duty)) as u8;
        self.current_duty_pct = duty;
        duty
    }

    pub fn apply_pwm_duty(
        &mut self,
        io: &mut impl MmioAccess,
        duty_pct: u8,
    ) -> Result<(), NvStatus> {
        let pct = duty_pct.min(100);
        let raw_pwm0 = io.read32(NV_THERM_PWM0);
        if raw_pwm0 == u32::MAX {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let period = raw_pwm0 & 0x7fff_ffff;
        let effective_period = if period == 0 { 1000 } else { period };
        let hi = ((u64::from(effective_period) * u64::from(pct)) / 100) as u32;
        io.write32(NV_THERM_PWM1, PWM1_SETTING_NEW_BIT | (hi & 0x7fff_ffff));
        self.current_duty_pct = pct;
        self.fan_running = pct > 0;
        Ok(())
    }

    pub fn read_tach_rpm(&self, io: &impl MmioAccess) -> Result<u32, NvStatus> {
        let raw = io.read32(NV_PMGR_TACH0);
        if raw == u32::MAX {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let period = raw & 0x00ff_ffff;
        if period == 0 {
            return Ok(0);
        }
        Ok((3_240_000_000u64 / u64::from(period)) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_curve_hysteresis_evaluates_correctly() {
        let mut fan = FanCoolerState::new();
        assert_eq!(fan.evaluate_curve(40), 0);
        assert_eq!(fan.evaluate_curve(55), 30);
        assert_eq!(fan.evaluate_curve(83), 100);
        assert_eq!(fan.evaluate_curve(44), 0);
    }
}
