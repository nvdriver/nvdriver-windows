//! One-pass GV100 stall dispatch used by the PMU readiness poll.
use super::{
    bringup::ExecutedStatus,
    gv100::stall_routes::{Engine, Engines, StallRoutes},
    pmu_wait::WAIT_SOURCES,
    registers::RegisterIo,
};
use nv_win_abi::NvStatus;

pub trait Owner {
    type Context;

    /// The original opportunistic thermal handler precedes the interrupt
    /// context transition. The owner resolves its object and actual flags.
    fn thermal_poll(&mut self) -> Result<(), NvStatus>;
    fn connected(&mut self) -> Result<bool, NvStatus>;
    fn enter_interrupt_context(&mut self) -> Result<Self::Context, NvStatus>;
    /// The selected pending augmenter can add PTIMER and thermal sources
    /// that have no pending indication in the sampled PMC word.
    fn augment(&mut self, pending: &mut Engines) -> Result<(), NvStatus>;
    /// Actual source dispatch (_nv037731rm). Executed errors are accounted by
    /// the source owner and do not stop the original one-pass traversal.
    fn dispatch_other(&mut self, engine: Engine) -> Result<ExecutedStatus, NvStatus>;
    fn finish_thermal(&mut self) -> Result<(), NvStatus>;
    fn expire_source_diagnostics(&mut self) -> Result<(), NvStatus>;
    fn leave_interrupt_context(&mut self, context: Self::Context) -> Result<(), NvStatus>;
}

/// The initialized registration order from the controller's source table is
/// authoritative, including entries that appear through the pending augmenter.
pub fn pmu_wait_pass<O: Owner + ?Sized>(
    io: &mut impl RegisterIo,
    routes: &StallRoutes<'_>,
    registered: &[Engine],
    owner: &mut O,
    mut service_pmu: impl FnMut(&mut O) -> Result<ExecutedStatus, NvStatus>,
) -> Result<(), NvStatus> {
    owner.thermal_poll()?;
    // _nv013843rm samples the master register before checking liveness. A
    // readable all-ones value is diagnostic in the original, not admission.
    io.read32(0)?;
    if !owner.connected()? {
        return Ok(());
    }
    let context = owner.enter_interrupt_context()?;
    let result = (|| {
        let mut pending = routes.pending(io)?;
        owner.augment(&mut pending)?;
        let mut scope = Engines::default();
        for source in WAIT_SOURCES {
            scope.insert(Engine::new(u16::from(source))?);
        }
        let selected = pending.intersection(&scope);
        if selected.is_empty() {
            return Ok(());
        }
        for &engine in registered {
            // _nv013844rm checks liveness before each registry row.
            if !owner.connected()? {
                return Ok(());
            }
            if !selected.contains(engine) {
                continue;
            }
            if engine.index() == 0xe {
                service_pmu(owner)?;
            } else {
                owner.dispatch_other(engine)?;
            }
        }
        // Thermal completion follows the selected mask, even if there was
        // no dispatchable registered source for that key.
        if selected.contains(Engine::new(2)?) {
            owner.finish_thermal()?;
        }
        Ok(())
    })();
    let diagnostics = owner.expire_source_diagnostics();
    let restored = owner.leave_interrupt_context(context);
    result.and(diagnostics).and(restored)
}

#[cfg(test)]
#[path = "stall_scope_tests.rs"]
mod tests;
