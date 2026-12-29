//! Exact selected GV100 non-replayable default-size discovery (original040937).
//! This changes size configuration only: it neither maps BAR2 nor enables DMA.
use crate::gpu::{registers::RegisterIo, RuntimeVariant};
use nv_win_abi::NvStatus;
const SIZE: u32 = 0x100e34;
const COUNT: u32 = 0xfffff;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizePolicy {
    HardwareDefault,
    Platform10240,
}
impl SizePolicy {
    /// Actual original predicate: GPU->platform+0x54, GPU+0x90e and GPU+0x4de2.
    /// These must be recovered from the real owned GPU/platform policy. No
    /// default value is supplied merely from the architecture or PCI ID.
    pub const fn from_original_flags(platform54: bool, gpu90e: bool, gpu4de2: bool) -> Self {
        if (platform54 && gpu90e) || gpu4de2 {
            Self::Platform10240
        } else {
            Self::HardwareDefault
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    ReadInitial,
    SelectDefault,
    ReadDefault,
    SetCount,
    ReadCount,
    Complete,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Busy,
    InvalidCount,
    State,
    Backend(NvStatus),
}
/// Records attempted writes and observations even when the bus outcome is
/// uncertain. A failed sequence cannot be replayed by calling issue again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultSize {
    policy: SizePolicy,
    phase: Phase,
    failed_at: Option<Phase>,
    observations: [Option<u32>; 3],
    attempted: u8,
    completed: u8,
    entries: Option<u32>,
    mismatch: bool,
}
impl DefaultSize {
    pub fn new(policy: SizePolicy, variant: RuntimeVariant) -> Result<Self, Error> {
        if variant != RuntimeVariant::PfMonolithic {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            policy,
            phase: Phase::New,
            failed_at: None,
            observations: [None; 3],
            attempted: 0,
            completed: 0,
            entries: None,
            mismatch: false,
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn failed_at(&self) -> Option<Phase> {
        self.failed_at
    }
    pub fn observations(&self) -> [Option<u32>; 3] {
        self.observations
    }
    pub fn attempted_writes(&self) -> u8 {
        self.attempted
    }
    pub fn completed_writes(&self) -> u8 {
        self.completed
    }
    pub fn entries(&self) -> Option<u32> {
        self.entries
    }
    /// The original assertion/log does not prevent returning the actual count.
    pub fn custom_count_mismatch(&self) -> bool {
        self.mismatch
    }
    /// Caller owns the actual selected GPU operation/access authority and a
    /// disabled producer. This reads real registers; a successful return means
    /// the observed capacity, not initialized GET/PUT, producer or IRQ readiness.
    pub fn issue<B: RegisterIo>(&mut self, io: &mut B) -> Result<u32, Error> {
        if self.phase != Phase::New {
            return Err(Error::State);
        }
        let result = self.inner(io);
        if result.is_err() {
            self.failed_at = Some(self.phase);
            self.phase = Phase::Failed;
        }
        result
    }
    fn write<B: RegisterIo>(&mut self, io: &mut B, value: u32) -> Result<(), Error> {
        self.attempted += 1;
        io.write32(SIZE, value).map_err(Error::Backend)?;
        self.completed += 1;
        Ok(())
    }
    fn inner<B: RegisterIo>(&mut self, io: &mut B) -> Result<u32, Error> {
        self.phase = Phase::ReadInitial;
        let first = io.read32(SIZE).map_err(Error::Backend)?;
        self.observations[0] = Some(first);
        // Safety admission beyond the source getter: never overwrite a live,
        // unowned producer's size configuration during preparation.
        if first & 0x80000000 != 0 {
            return Err(Error::Busy);
        }
        self.phase = Phase::SelectDefault;
        self.write(
            io,
            match self.policy {
                SizePolicy::HardwareDefault => first | 0x40000000,
                SizePolicy::Platform10240 => first & 0xbfffffff,
            },
        )?;
        self.phase = Phase::ReadDefault;
        let second = io.read32(SIZE).map_err(Error::Backend)?;
        self.observations[1] = Some(second);
        let last = if self.policy == SizePolicy::Platform10240 {
            self.phase = Phase::SetCount;
            self.write(io, (second & 0xfff00000) | 0x2800)?;
            self.phase = Phase::ReadCount;
            let last = io.read32(SIZE).map_err(Error::Backend)?;
            self.observations[2] = Some(last);
            self.mismatch = last & COUNT != 0x2800;
            last
        } else {
            second
        };
        let entries = last & COUNT;
        if entries == 0 {
            return Err(Error::InvalidCount);
        }
        self.entries = Some(entries);
        self.phase = Phase::Complete;
        Ok(entries)
    }
}
#[cfg(test)]
#[path = "fault_setup_tests.rs"]
mod tests;
