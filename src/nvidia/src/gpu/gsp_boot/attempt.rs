//! 621.01 KGSP boot attempts on GB202, arch selector 41h and role 1.
//! The enclosing session owns the descriptor, token and both request
//! buffers across attempts. The same storage carries the shift and metadata.

use crate::gpu::registers::{read_gb202, Aperture};
use nv_win_abi::NvStatus;

pub const GB202_WPR2_HIGH: u32 = 0x0088_a828;
pub const WPR2_LOCKED: NvStatus = NvStatus(0x40);
pub const SCAN_END_MARGIN: u64 = 8;

pub trait Wpr: Aperture {
    /// 140125470 and 140125420 test G+2760 bytes +261 and +263.
    /// An absent object contributes false to both.
    fn excluded_261(&self) -> bool;
    fn excluded_263(&self) -> bool;
}

/// 140958E40 at KGSP +868. Preserve an all-ones result if it survived
/// register recovery. Both exclusions are evaluated after access.
pub fn is_wpr2_up(io: &mut impl Wpr) -> bool {
    let high = read_gb202(io, GB202_WPR2_HIGH);
    !io.excluded_261() && !io.excluded_263() && high >= 0x10
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    RetryAttempts,
    InitialShift,
    ScanEndMargin,
}

impl Setting {
    pub const fn name(self) -> &'static [u8] {
        match self {
            Self::RetryAttempts => b"RmGspBootRetryAttempts",
            Self::InitialShift => b"RmGspBootInitialShift",
            Self::ScanEndMargin => b"RmGspScanWprEndMargin",
        }
    }
}

/// Each stage maps to one KGSP dispatch slot. Firmware and launch receive
/// zero as their additional argument. Metadata uses the input descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Metadata, // +7E8
    Prepare,  // +878
    Transfer, // +888
    Firmware, // +770
    Launch,   // +778
}

pub trait Session: Wpr {
    /// Query +270 on the G+2228 object.
    fn special(&mut self) -> bool;
    /// Optional G+2758 object's +130. False when absent.
    fn dependent_allows(&mut self) -> bool;
    fn bypass_lock(&self) -> bool; // G+A64
    /// Invoke +258 on the PCI object captured at entry if present.
    fn locked(&mut self);
    fn transfer(&self) -> bool; // G+5470
    fn stage(&mut self, stage: Stage) -> NvStatus;
    fn setting(&mut self, setting: Setting) -> Option<u32>;
    fn shift(&self) -> u32; // S+69ECC
    fn set_shift(&mut self, shift: u32);
    /// OR into the QWORD at S+AB0's target +8, preserving all other bits.
    fn set_metadata_flags(&mut self, mask: u64);
    fn inhibit_count(&self) -> bool; // G+B20 object's +88
    /// GPU +558 with reason 1Eh. Invoked even in ordinary mode.
    fn report_failure(&mut self) -> bool;
    fn persist_shift(&mut self, shift: u32);
}

/// 1401ABBC0. Only failure of the final stage can advance the shift.
/// A counted failure keeps its status even when requesting a retry.
pub fn attempt(s: &mut impl Session, retry: Option<&mut bool>) -> NvStatus {
    let special = s.special();
    let Some(retry) = retry else {
        return NvStatus::INVALID_ARGUMENT;
    };
    *retry = false;
    let up = is_wpr2_up(s);
    let allowed = s.dependent_allows();
    if up && !s.bypass_lock() && !allowed {
        s.locked();
        return WPR2_LOCKED;
    }
    let status = s.stage(Stage::Metadata);
    if status != NvStatus::OK {
        return status;
    }
    let stage = if s.transfer() {
        Stage::Transfer
    } else {
        Stage::Prepare
    };
    let status = s.stage(stage);
    if status != NvStatus::OK {
        return status;
    }
    let status = s.stage(Stage::Firmware);
    if status != NvStatus::OK {
        return status;
    }
    if s.shift() != 0 && !special && s.setting(Setting::ScanEndMargin) != Some(0) {
        s.set_metadata_flags(SCAN_END_MARGIN);
    }
    let status = s.stage(Stage::Launch);
    if status != NvStatus::OK && !s.inhibit_count() {
        s.set_shift(s.shift().wrapping_add(1));
        *retry = s.report_failure() || !special;
        if !special {
            s.persist_shift(s.shift());
        }
    }
    status
}

pub trait Retry: Session {
    /// G+A46 or G+546E, consulted only on failed settings lookup.
    fn single_attempt(&self) -> bool;
    /// 140132290 updates the timing record. Its status is ignored.
    fn refresh_timing(&mut self);
    fn environment_present(&mut self) -> bool;
    fn token_held(&self) -> bool;
    /// Append the device byte G+EF1 on terminal 1Ch.
    fn record_device(&mut self);
    /// KGSP +808. Preserve the original error.
    fn abort(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Resume at 1401B76A3 for post-boot initialization.
    Started,
    /// The failed attempt has run +808. Continue common cleanup.
    Failed(NvStatus),
    /// 1401B78B1 returns INVALID_LOCK_STATE without common cleanup.
    ContextLost,
    /// A successful shift lookup and zero limit reach an unguarded DIV
    /// in 621.01. Reject this input before launching or dividing.
    InvalidLimit,
}

/// 1401B7546 through terminal attempt dispatch. The limit is an absolute
/// shift bound. Even a starting shift of limit-1 permits the first attempt.
pub fn run(s: &mut impl Retry) -> Outcome {
    let limit =
        s.setting(Setting::RetryAttempts)
            .unwrap_or_else(|| if s.single_attempt() { 1 } else { 4 });
    let shift = match s.setting(Setting::InitialShift) {
        Some(value) => match value.checked_rem(limit) {
            Some(v) => v,
            None => return Outcome::InvalidLimit,
        },
        None => 0,
    };
    s.set_shift(shift);
    loop {
        let mut retry = false;
        let status = attempt(s, Some(&mut retry));
        if !s.environment_present() || !s.token_held() {
            return Outcome::ContextLost;
        }
        if retry && s.shift() < limit {
            s.refresh_timing();
            continue;
        }
        if status == NvStatus::OK {
            return Outcome::Started;
        }
        if status == NvStatus(0x1c) {
            s.record_device();
        }
        s.abort();
        return Outcome::Failed(status);
    }
}
