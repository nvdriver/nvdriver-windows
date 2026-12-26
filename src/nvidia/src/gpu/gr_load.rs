//! Original033664 GR load parent. Its large initialization child, Falcon and
//! context providers remain mandatory; a completed parent is not a CUDA-ready
//! capability. This module does not manufacture private NVOC heap images.
use core::mem::ManuallyDrop;
use nv_win_abi::NvStatus;

/// Actual canonical Graphics configuration bytes, named by original offset
/// until their complete semantics have been recovered. No default is supplied.
pub struct Configuration {
    pub field_15ab: bool,
    pub field_1595: bool,
    pub field_15d3: bool,
    pub field_15e5: bool,
}
/// Owns the real GR/Falcon/context resources and serialized register access.
/// An unavailable service must return an error, never an invented completion.
/// Any resources published before an error remain owned by this provider.
pub trait Services {
    type Unavailable;
    fn read_control(&mut self) -> Result<u32, Self::Unavailable>;
    fn write_control(&mut self, value: u32) -> Result<(), Self::Unavailable>;
    fn prepare_033468(&mut self) -> Result<(), Self::Unavailable>;
    /// Actual033298 GPU/Graphics/deadline/initialize1 operation, including all
    /// selected register, context, firmware and ownership dependencies.
    fn initialize_033298(&mut self) -> Result<NvStatus, Self::Unavailable>;
    fn report_init_error(&mut self, status: NvStatus) -> Result<(), Self::Unavailable>;
    fn falcon_027641(&mut self) -> Result<(), Self::Unavailable>;
    fn query_c78(&mut self) -> Result<u32, Self::Unavailable>;
    fn falcon_method_80(&mut self) -> Result<(), Self::Unavailable>;
    fn finish_033505(&mut self) -> Result<(), Self::Unavailable>;
    fn method_1428(&mut self, flags: u32) -> Result<(), Self::Unavailable>;
    fn method_1438(&mut self, flags: u32) -> Result<(), Self::Unavailable>;
    /// Actual hardware quiescence, not software removal or a flag assignment.
    /// Failure retains every provider resource for a later recovery attempt.
    fn quiesce_for_teardown(&mut self) -> Result<(), Self::Unavailable>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    Loading,
    Complete,
    Quarantined,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    State,
    Executed(NvStatus),
    Unavailable(E),
}
/// Retains the provider even when this wrapper is dropped: partially initialized
/// GR can still reference its memory. Explicit actual quiescence is required
/// before transferring it back to ordinary teardown ownership.
#[must_use = "retain GR resources through recovery and actual hardware quiescence"]
pub struct Load<S: Services> {
    services: ManuallyDrop<S>,
    configuration: Configuration,
    field_1591: bool,
    phase: Phase,
}
impl<S: Services> Load<S> {
    pub fn new(services: S, configuration: Configuration, field_1591: bool) -> Self {
        Self {
            services: ManuallyDrop::new(services),
            configuration,
            field_1591,
            phase: Phase::New,
        }
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    /// Canonical original1591 byte only; this is not a hardware-ready predicate.
    pub fn field_1591(&self) -> bool {
        self.field_1591
    }
    pub fn services(&self) -> &S {
        &self.services
    }
    /// Borrow retained resources for actual recovery. This never clears the
    /// quarantine or allows another attempt after partial effects.
    pub fn with_recovery<R>(&mut self, recover: impl FnOnce(&mut S) -> R) -> Option<R> {
        if matches!(self.phase, Phase::Complete | Phase::Quarantined) {
            Some(recover(&mut self.services))
        } else {
            None
        }
    }
    /// Transfer resources back to ordinary teardown only after the actual
    /// provider completes quiescence. A failed attempt retains this owner.
    pub fn try_into_services_after_quiescence(mut self) -> Result<S, (Self, S::Unavailable)> {
        match self.services.quiesce_for_teardown() {
            Ok(()) => Ok(ManuallyDrop::into_inner(self.services)),
            Err(error) => Err((self, error)),
        }
    }
    pub fn run(&mut self, flags: u32) -> Result<(), Error<S::Unavailable>> {
        if self.phase != Phase::New {
            return Err(Error::State);
        }
        self.phase = Phase::Loading;
        let result = self.inner(flags);
        self.phase = if result.is_ok() {
            Phase::Complete
        } else {
            Phase::Quarantined
        };
        result
    }
    fn inner(&mut self, flags: u32) -> Result<(), Error<S::Unavailable>> {
        let unavailable = Error::Unavailable;
        let value = self.services.read_control().map_err(unavailable)?;
        self.services
            .write_control(value & !1)
            .map_err(unavailable)?;
        if flags & 4 != 0 && !self.configuration.field_15ab && !self.configuration.field_1595 {
            self.services.prepare_033468().map_err(unavailable)?;
        }
        let status = self.services.initialize_033298().map_err(unavailable)?;
        if status != NvStatus::OK {
            self.services
                .report_init_error(status)
                .map_err(unavailable)?;
            return Err(Error::Executed(status));
        }
        self.services.falcon_027641().map_err(unavailable)?;
        if self.services.query_c78().map_err(unavailable)? != 0 {
            self.services.falcon_method_80().map_err(unavailable)?;
        }
        self.services.finish_033505().map_err(unavailable)?;
        if flags & 4 != 0 && self.configuration.field_15d3 {
            self.services.method_1428(flags).map_err(unavailable)?;
        }
        if self.configuration.field_15e5 {
            self.services.method_1438(flags).map_err(unavailable)?;
        }
        self.field_1591 = true;
        Ok(())
    }
}
