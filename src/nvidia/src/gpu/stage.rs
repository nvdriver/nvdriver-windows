//! Unicast GPU stage wrappers _nv031503rm, _nv031501rm and _nv031502rm.
//! Matching 580 source names them gpumgrStatePreInitGpu, gpumgrStateInitGpu
//! and gpumgrStateLoadGpu. They own the GPU lock interval, the PreInit sanity
//! gate, the Load tail and the saved init status. The stage bodies themselves
//! are supplied by the caller: an unavailable body is an outer `Err`, releases
//! the lock and records no status, because the original never produced one.
use super::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

pub const GPU_IS_LOST: NvStatus = NvStatus(0xf);
pub const INVALID_STATE: NvStatus = NvStatus(0x40);
/// Slots in the manager's probed-GPU table walked by _nv031486rm.
pub const PROBED_GPUS: usize = 32;

/// Fields read by the PreInit gate, in original order. _nv030927rm tests
/// GPU+908 and _nv030214rm is a constant true for this build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sanity {
    pub gpu_908: u32,
    pub connected_915: bool,
    pub gpu_917: bool,
    pub gpu_918: u16,
    pub gpu_91d: bool,
}
impl Sanity {
    pub const fn passes(self) -> bool {
        self.gpu_908 & 0x00ff_ff00 == 0
            && self.connected_915
            && !self.gpu_917
            && self.gpu_918 == 0
            && !self.gpu_91d
    }
}

/// The two fields of the _nv033863rm record that the Load tail consumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nv033863Record {
    pub word_8: u32,
    pub byte_c: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    Nv033863Missing,
    Nv026825Failed { word_8: u32, status: NvStatus },
    Nv060518Failed(NvStatus),
    EncryptionMismatch,
}

/// One probed-GPU slot: ID at +0, attempted flag at +0x10, status at +0x28.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbedGpu {
    pub gpu_id: u32,
    pub init_attempted: bool,
    pub init_status: NvStatus,
}

/// _nv031486rm body. The caller holds the manager's probed-GPU mutex. Only the
/// first matching slot is updated; no match is a silent no-op in the original.
pub fn set_init_status(table: &mut [ProbedGpu], gpu_id: u32, status: NvStatus) -> bool {
    match table
        .iter_mut()
        .take(PROBED_GPUS)
        .find(|slot| slot.gpu_id == gpu_id)
    {
        Some(slot) => {
            slot.init_attempted = true;
            slot.init_status = status;
            true
        }
        None => false,
    }
}

/// Every method returns an outer `Err` only when the provider is unavailable.
/// An executed original callee reports its own status inside `Ok`.
pub trait Services {
    /// _nv054115rm(0, 0x400000): all GPU locks for the INIT module.
    fn acquire_gpu_locks(&mut self) -> Result<ExecutedStatus, NvStatus>;
    /// _nv054117rm(0, 0). The original ignores its result.
    fn release_gpu_locks(&mut self);
    fn sanity(&mut self) -> Result<Sanity, NvStatus>;
    /// GPU+b0, selected PF wrapper _nv031221rm on physical GV100.
    fn state_pre_init(&mut self) -> Result<ExecutedStatus, NvStatus>;
    /// _nv031215rm.
    fn state_init(&mut self) -> Result<ExecutedStatus, NvStatus>;
    /// GPU+b8, selected PF wrapper _nv031218rm on physical GV100.
    fn state_load(&mut self, flags: u32) -> Result<ExecutedStatus, NvStatus>;
    /// _nv031486rm(GPU+ca4, status).
    fn record_init_status(&mut self, status: NvStatus) -> Result<(), NvStatus>;

    fn gpu_e01(&mut self) -> Result<bool, NvStatus>;
    fn nv038618(&mut self) -> Result<bool, NvStatus>;
    /// _nv033863rm(GPU, 0); `None` is its null result.
    fn nv033863(&mut self) -> Result<Option<Nv033863Record>, NvStatus>;
    /// _nv026825rm(GPU, 0, record, record+8, record+c).
    fn nv026825(&mut self, record: Nv033863Record) -> Result<ExecutedStatus, NvStatus>;
    /// GPU+4de7 and GPU+52f9, read after the _nv026825rm branch.
    fn gpu_4de7_and_52f9(&mut self) -> Result<bool, NvStatus>;
    /// Byte +3b124 of the _nv000672rm entry at GPU+c9c; `None` is a null entry.
    fn instance_3b124(&mut self) -> Result<Option<bool>, NvStatus>;
    fn nv060518(&mut self) -> Result<ExecutedStatus, NvStatus>;
    /// GPU+2320 present and its byte +298 set.
    fn link_encryption(&mut self) -> Result<bool, NvStatus>;
    /// Manager attach mask at +95c.
    fn attach_mask(&mut self) -> Result<u32, NvStatus>;
    /// Manager byte +3f448.
    fn system_encryption(&mut self) -> Result<bool, NvStatus>;
    fn set_system_encryption(&mut self, enabled: bool) -> Result<(), NvStatus>;
    fn diagnostic(&mut self, event: Diagnostic);
}

fn locked<S: Services>(
    services: &mut S,
    body: impl FnOnce(&mut S) -> Result<NvStatus, NvStatus>,
) -> Result<NvStatus, NvStatus> {
    let status = services.acquire_gpu_locks()?.status();
    if status != NvStatus::OK {
        return Ok(status);
    }
    let outcome = body(services);
    services.release_gpu_locks();
    outcome
}

fn finish<S: Services>(services: &mut S, status: NvStatus) -> Result<NvStatus, NvStatus> {
    services.record_init_status(status)?;
    Ok(status)
}

pub fn pre_init<S: Services>(services: &mut S) -> Result<NvStatus, NvStatus> {
    let status = locked(services, |services| {
        if services.sanity()?.passes() {
            Ok(services.state_pre_init()?.status())
        } else {
            Ok(GPU_IS_LOST)
        }
    })?;
    finish(services, status)
}

pub fn init<S: Services>(services: &mut S) -> Result<NvStatus, NvStatus> {
    let status = locked(services, |services| Ok(services.state_init()?.status()))?;
    finish(services, status)
}

pub fn load<S: Services>(services: &mut S, flags: u32) -> Result<NvStatus, NvStatus> {
    let status = locked(services, |services| {
        Ok(services.state_load(flags)?.status())
    })?;
    if status != NvStatus::OK {
        return finish(services, status);
    }
    if !services.gpu_e01()? && services.nv038618()? {
        match services.nv033863()? {
            None => {
                // The original logs and leaves with the successful Load status.
                services.diagnostic(Diagnostic::Nv033863Missing);
                return finish(services, NvStatus::OK);
            }
            Some(record) if record.word_8 != 0 => {
                let status = services.nv026825(record)?.status();
                if status != NvStatus::OK {
                    services.diagnostic(Diagnostic::Nv026825Failed {
                        word_8: record.word_8,
                        status,
                    });
                    return finish(services, status);
                }
            }
            Some(_) => {}
        }
    }
    if services.gpu_4de7_and_52f9()? && services.instance_3b124()? == Some(true) {
        let status = services.nv060518()?.status();
        if status != NvStatus::OK {
            services.diagnostic(Diagnostic::Nv060518Failed(status));
            return finish(services, status);
        }
    }
    let encryption = services.link_encryption()?;
    let mask = services.attach_mask()?;
    if mask != 0 && mask & (mask - 1) == 0 {
        services.set_system_encryption(encryption)?;
    } else if services.system_encryption()? != encryption {
        // This assertion returns without saving an init status.
        services.diagnostic(Diagnostic::EncryptionMismatch);
        return Ok(INVALID_STATE);
    }
    finish(services, NvStatus::OK)
}

#[cfg(test)]
#[path = "stage_tests.rs"]
mod tests;
