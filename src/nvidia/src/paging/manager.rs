//! 621.01 14194ac50. The adapter dispatcher lock precedes the paging
//! manager mutex. Neither is a completion lock. Retirement may advance
//! member zero while a stop owner sleeps outside both mutexes.
use crate::wddm_state::PagingOperation;
use core::sync::atomic::{AtomicU32, Ordering};
use nv_win_abi::NtStatus;

pub const INSUFFICIENT_DMA: NtStatus = NtStatus(0xc01e0001u32 as i32);
pub const WAIT_INTERVAL: i64 = -2_500_000;

/// 14187aa74..ab59. Only applies to a known stock dispatch result.
/// Do not convert an unavailable provider or a local validation failure.
pub fn outer(status: NtStatus) -> NtStatus {
    match status.raw() as u32 {
        0..=0x7fff_ffff | 0xc01e0001 | 0xc01e0102 => status,
        _ => NtStatus::SUCCESS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Operation(PagingOperation),
    MapAperture2,
    Reject(NtStatus),
}

/// M+8 and M+C are independent of issued or completed sequences.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub calls: u32,
    pub with_space: u32,
}
impl Counts {
    /// 14194af73, still inside M+20. Sample the *remaining* capacity,
    /// even on a negative result or without an emitted descriptor.
    pub fn finish(&mut self, remaining: u32) {
        self.calls = self.calls.wrapping_add(1);
        if remaining != 0 {
            self.with_space = self.with_space.wrapping_add(1);
        }
    }
}

/// Stop acquisitions share the manager mutex with dispatch. Rollback
/// and final release can occur outside the mutex and are atomic.
#[derive(Default)]
pub struct Stops(AtomicU32);

pub struct Stop<'a>(&'a Stops);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0 .0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Stops {
    pub const fn new(initial: u32) -> Self {
        Self(AtomicU32::new(initial))
    }
    pub fn count(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    /// Caller holds M+20 through dispatch and Counts::finish. A stop
    /// rejection returns before either the counters or the event.
    pub fn route(&self, op: u32, version: u32) -> Result<Route, NtStatus> {
        if self.count() as i32 > 0 {
            return Err(INSUFFICIENT_DMA);
        }
        Ok(match op {
            17 if version >= 0x2900 => Route::MapAperture2,
            14 => Route::Reject(NtStatus::NOT_SUPPORTED),
            _ => match PagingOperation::try_from(op) {
                Ok(selected) => Route::Operation(selected),
                Err(_) => Route::Reject(NtStatus::INVALID_PARAMETER),
            },
        })
    }

    /// 1419944a0. Take ownership under the supplied mutex guard, release
    /// it, then sample (completed, issued) for engine zero. A successful
    /// wait does not resample. Every other wait result rolls back once.
    pub fn acquire<G>(
        &self,
        guard: G,
        stamp: u32,
        progress: impl FnOnce() -> (u32, u32),
        wait: impl FnOnce(i64) -> NtStatus,
    ) -> Option<Stop<'_>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let held = Stop(self);
        drop(guard);
        let (completed, issued) = progress();
        if stamp == completed || completed >= issued || wait(WAIT_INTERVAL) == NtStatus::SUCCESS {
            Some(held)
        } else {
            None
        }
    }
}

/// 14189d480 and 14189f310. The caller serializes access to its own
/// stamp across the enumeration or transfer. Refresh only after the
/// initial attempt and all three retries have failed.
pub fn retry<'a>(
    stamp: &mut u32,
    mut attempt: impl FnMut(u32) -> Option<Stop<'a>>,
    completed: impl FnOnce() -> u32,
) -> Result<Stop<'a>, i32> {
    for _ in 0..4 {
        if let Some(owner) = attempt(*stamp) {
            return Ok(owner);
        }
    }
    *stamp = completed();
    attempt(*stamp).ok_or(-48)
}
