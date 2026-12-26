//! ACPI NBCI / Hybrid Graphics Mux & Power Control (`RmIgnoreNbciControl`).
//!
//! Models laptop ACPI `_DSM` NBCI / Optimus display-mux switching (`iGPU` vs `dGPU`),
//! eDP backlight control, and hybrid CPU<->GPU TDP shift budgets.
//!
//! Every hardware control action requires a [`NbciAcpiProvider`] transport so cached
//! state only advances after the underlying ACPI `_DSM` method succeeds.

use nv_win_abi::NvStatus;

/// Active display mux owner on a hybrid/Optimus laptop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMuxOwner {
    IntegratedGpu,
    DiscreteGpu,
}

/// Platform ACPI `_DSM` transport backing NBCI display-mux, backlight, and TDP actions.
pub trait NbciAcpiProvider {
    /// Invoke ACPI `_DSM` display-mux switch to `target`.
    fn eval_mux_switch(&mut self, target: DisplayMuxOwner) -> Result<(), NvStatus>;
    /// Invoke ACPI `_BCM` / NBCI backlight update (`0..=100`).
    fn eval_set_backlight(&mut self, pct: u8) -> Result<(), NvStatus>;
    /// Invoke ACPI Dynamic Boost TDP shift update in milliwatts.
    fn eval_update_tdp_budget_mw(&mut self, budget_mw: u32) -> Result<(), NvStatus>;
}

/// Stub transport for platforms where ACPI NBCI `_DSM` evaluation is not wired.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnavailableAcpiProvider;

impl NbciAcpiProvider for UnavailableAcpiProvider {
    fn eval_mux_switch(&mut self, _target: DisplayMuxOwner) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }

    fn eval_set_backlight(&mut self, _pct: u8) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }

    fn eval_update_tdp_budget_mw(&mut self, _budget_mw: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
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

    /// Switches the internal panel display mux between `iGPU` and `dGPU` via `acpi`.
    pub fn switch_mux(
        &mut self,
        acpi: &mut impl NbciAcpiProvider,
        target: DisplayMuxOwner,
    ) -> NvStatus {
        if self.ignore_nbci_control {
            return NvStatus::NOT_SUPPORTED;
        }
        if let Err(st) = acpi.eval_mux_switch(target) {
            return st;
        }
        self.mux_owner = target;
        NvStatus::OK
    }

    /// Sets internal eDP backlight percentage (`0..=100`) via `acpi`.
    pub fn set_backlight(&mut self, acpi: &mut impl NbciAcpiProvider, pct: u8) -> NvStatus {
        if pct > 100 {
            return NvStatus::INVALID_ARGUMENT;
        }
        if let Err(st) = acpi.eval_set_backlight(pct) {
            return st;
        }
        self.panel_brightness_pct = pct;
        NvStatus::OK
    }

    /// Applies an ACPI hybrid power-budget shift (Dynamic Boost CPU<->GPU TDP shift) via `acpi`.
    pub fn update_tdp_budget_mw(
        &mut self,
        acpi: &mut impl NbciAcpiProvider,
        budget_mw: u32,
    ) -> NvStatus {
        if budget_mw < 25_000 || budget_mw > self.max_tdp_budget_mw {
            return NvStatus::INVALID_ARGUMENT;
        }
        if let Err(st) = acpi.eval_update_tdp_budget_mw(budget_mw) {
            return st;
        }
        self.hybrid_tdp_budget_mw = budget_mw;
        NvStatus::OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockAcpi {
        mux: Option<DisplayMuxOwner>,
        backlight: Option<u8>,
        tdp_mw: Option<u32>,
        fail_with: Option<NvStatus>,
    }

    impl NbciAcpiProvider for MockAcpi {
        fn eval_mux_switch(&mut self, target: DisplayMuxOwner) -> Result<(), NvStatus> {
            if let Some(err) = self.fail_with {
                return Err(err);
            }
            self.mux = Some(target);
            Ok(())
        }

        fn eval_set_backlight(&mut self, pct: u8) -> Result<(), NvStatus> {
            if let Some(err) = self.fail_with {
                return Err(err);
            }
            self.backlight = Some(pct);
            Ok(())
        }

        fn eval_update_tdp_budget_mw(&mut self, budget_mw: u32) -> Result<(), NvStatus> {
            if let Some(err) = self.fail_with {
                return Err(err);
            }
            self.tdp_mw = Some(budget_mw);
            Ok(())
        }
    }

    #[test]
    fn nbci_mux_backlight_and_tdp_budget_update_only_after_provider_succeeds() {
        let mut nbci = AcpiNbciState::new();
        let mut acpi = MockAcpi::default();

        assert_eq!(
            nbci.switch_mux(&mut acpi, DisplayMuxOwner::IntegratedGpu),
            NvStatus::OK
        );
        assert_eq!(nbci.mux_owner, DisplayMuxOwner::IntegratedGpu);
        assert_eq!(acpi.mux, Some(DisplayMuxOwner::IntegratedGpu));

        assert_eq!(nbci.set_backlight(&mut acpi, 70), NvStatus::OK);
        assert_eq!(nbci.panel_brightness_pct, 70);
        assert_eq!(acpi.backlight, Some(70));

        assert_eq!(nbci.update_tdp_budget_mw(&mut acpi, 150_000), NvStatus::OK);
        assert_eq!(nbci.hybrid_tdp_budget_mw, 150_000);
        assert_eq!(acpi.tdp_mw, Some(150_000));

        // Failing provider must preserve prior cached state.
        acpi.fail_with = Some(NvStatus::TIMEOUT);
        assert_eq!(
            nbci.switch_mux(&mut acpi, DisplayMuxOwner::DiscreteGpu),
            NvStatus::TIMEOUT
        );
        assert_eq!(nbci.mux_owner, DisplayMuxOwner::IntegratedGpu);
        assert_eq!(nbci.set_backlight(&mut acpi, 25), NvStatus::TIMEOUT);
        assert_eq!(nbci.panel_brightness_pct, 70);
        assert_eq!(
            nbci.update_tdp_budget_mw(&mut acpi, 90_000),
            NvStatus::TIMEOUT
        );
        assert_eq!(nbci.hybrid_tdp_budget_mw, 150_000);

        // Unavailable provider always reports NOT_SUPPORTED without mutating state.
        let mut unavailable = UnavailableAcpiProvider;
        assert_eq!(
            nbci.switch_mux(&mut unavailable, DisplayMuxOwner::DiscreteGpu),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(
            nbci.set_backlight(&mut unavailable, 10),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(
            nbci.update_tdp_budget_mw(&mut unavailable, 80_000),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(nbci.mux_owner, DisplayMuxOwner::IntegratedGpu);
        assert_eq!(nbci.panel_brightness_pct, 70);
        assert_eq!(nbci.hybrid_tdp_budget_mw, 150_000);

        // `ignore_nbci_control` rejects mux switches before touching the provider.
        acpi.fail_with = None;
        nbci.ignore_nbci_control = true;
        assert_eq!(
            nbci.switch_mux(&mut acpi, DisplayMuxOwner::DiscreteGpu),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(acpi.mux, Some(DisplayMuxOwner::IntegratedGpu));
    }
}
