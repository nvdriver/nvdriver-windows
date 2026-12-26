//! ACPI NBCI / Hybrid Graphics Mux & Power Control (`RmIgnoreNbciControl`).
//!
//! Models laptop ACPI `_DSM` NBCI / Optimus display-mux switching (`iGPU` vs `dGPU`),
//! eDP backlight control, and hybrid CPU<->GPU TDP shift budgets.

use nv_win_abi::NvStatus;

/// Active display mux owner on a hybrid/Optimus laptop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMuxOwner {
    IntegratedGpu,
    DiscreteGpu,
}

/// ACPI NBCI / Hybrid Graphics controller (`RmIgnoreNbciControl`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpiNbciState {
    pub ignore_nbci_control: bool,
    pub mux_owner: DisplayMuxOwner,
    pub panel_brightness_pct: u8,
    pub hybrid_tdp_budget_mw: u32,
    pub max_tdp_budget_mw: u32,
}

impl Default for AcpiNbciState {
    fn default() -> Self {
        Self::new()
    }
}

impl AcpiNbciState {
    pub const fn new() -> Self {
        Self {
            ignore_nbci_control: false,
            mux_owner: DisplayMuxOwner::DiscreteGpu,
            panel_brightness_pct: 100,
            hybrid_tdp_budget_mw: 115_000,
            max_tdp_budget_mw: 175_000,
        }
    }

    /// Switches the internal panel display mux between `iGPU` and `dGPU`.
    pub fn switch_mux(&mut self, target: DisplayMuxOwner) -> NvStatus {
        if self.ignore_nbci_control {
            return NvStatus(0x56); // NV_ERR_NOT_SUPPORTED
        }
        self.mux_owner = target;
        NvStatus::OK
    }

    /// Sets internal eDP backlight percentage (`0..=100`).
    pub fn set_backlight(&mut self, pct: u8) -> NvStatus {
        if pct > 100 {
            return NvStatus(0x1f);
        }
        self.panel_brightness_pct = pct;
        NvStatus::OK
    }

    /// Applies an ACPI hybrid power-budget shift (Dynamic Boost CPU<->GPU TDP shift).
    pub fn update_tdp_budget_mw(&mut self, budget_mw: u32) -> NvStatus {
        if budget_mw < 25_000 || budget_mw > self.max_tdp_budget_mw {
            return NvStatus(0x1f);
        }
        self.hybrid_tdp_budget_mw = budget_mw;
        NvStatus::OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nbci_mux_backlight_and_tdp_budget_work() {
        let mut nbci = AcpiNbciState::new();
        assert_eq!(
            nbci.switch_mux(DisplayMuxOwner::IntegratedGpu),
            NvStatus::OK
        );
        assert_eq!(nbci.mux_owner, DisplayMuxOwner::IntegratedGpu);
        assert_eq!(nbci.set_backlight(70), NvStatus::OK);
        assert_eq!(nbci.update_tdp_budget_mw(150_000), NvStatus::OK);
        assert_eq!(nbci.hybrid_tdp_budget_mw, 150_000);

        nbci.ignore_nbci_control = true;
        assert_eq!(
            nbci.switch_mux(DisplayMuxOwner::DiscreteGpu),
            NvStatus(0x56)
        );
    }
}
