//! Process and device ownership on the WDDM side of the adapter.
//! All registry changes require the adapter state lock. Callbacks and
//! pool operations run outside that lock.
use super::{ArchFamily, WddmState};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use nv_win_abi::NtStatus;

#[derive(Default)]
pub struct Access {
    // 621.01 1400f6b69 and 1400f765d use the RM interface +1ac.
    // The adapter reads this same byte at +476c.
    bound: AtomicBool,
    phase: AtomicU8,
    reason: AtomicU8,
    latch: AtomicU32,
}

impl Access {
    pub const fn new(bound: bool, phase: u8, reason: u8, latch: u32) -> Self {
        Self {
            bound: AtomicBool::new(bound),
            phase: AtomicU8::new(phase),
            reason: AtomicU8::new(reason),
            latch: AtomicU32::new(latch),
        }
    }

    pub fn bind(&self) {
        self.bound.store(true, Ordering::Release);
    }

    pub fn unbind(&self) {
        self.bound.store(false, Ordering::Release);
    }

    pub fn bound(&self) -> bool {
        self.bound.load(Ordering::Acquire)
    }

    /// 14199ec34 checks the phase separately from wrapper admission.
    pub fn active_phase(&self) -> bool {
        self.phase.load(Ordering::Acquire) == 0
    }

    pub fn running(&self) -> bool {
        self.active_phase() && self.bound()
    }

    /// 140e252a0..2d9. Linked adapter state is independent of the
    /// tracking pointer and the RM binding. The two phase reads on
    /// reason one are separate. Neither consumes the exception latch.
    pub fn dpc(&self) -> bool {
        let reason = self.reason.load(Ordering::Acquire);
        if reason == 1 && matches!(self.phase.load(Ordering::Acquire), 2 | 3) {
            return false;
        }
        !matches!(
            (self.phase.load(Ordering::Acquire), reason),
            (1 | 2, 2) | (2 | 3, 3)
        )
    }

    pub fn latch(&self) -> u32 {
        self.latch.load(Ordering::SeqCst)
    }

    // 14187d810 and 14196444f are compare-exchanges, not plain reads.
    // Only -1 is consumed. The two callers interpret a 1 oppositely.
    fn exceptional(&self) -> bool {
        self.latch
            .compare_exchange(u32::MAX, 0, Ordering::SeqCst, Ordering::SeqCst)
            == Err(1)
    }

    pub fn device(&self) -> bool {
        (self.phase.load(Ordering::Acquire) == 0 || self.exceptional()) && self.bound()
    }

    /// Called after physical adapter validation and before node and IRQL.
    pub fn engine_reset(&self) -> bool {
        if !self.bound() {
            return false;
        }
        if self.phase.load(Ordering::Acquire) != 0
            && matches!(self.reason.load(Ordering::Acquire), 2 | 3)
        {
            return false;
        }
        !self.exceptional()
    }

    // 14187e032, then 1418abc26. The caller already cleared hKmdProcess.
    pub fn process(&self, version: u32, flags: u32, worker: bool) -> Result<(), NtStatus> {
        if !self.running() {
            Err(NtStatus::NO_MEMORY)
        } else if version >= 0x2400 && flags & 4 != 0 && !worker {
            Err(NtStatus::INVALID_PARAMETER)
        } else {
            Ok(())
        }
    }
}

use crate::mmu::process::{ProcessRanges, Reservation};
use crate::mmu::VaSpace;

#[derive(Clone, Copy)]
pub(super) struct Registration {
    pub(super) token: usize,
    dxgk: u64,
    ranges: ProcessRanges,
    handles: u32,
    listed: bool,
    system: bool,
    pins: u32,
}
impl Registration {
    pub(super) const EMPTY: Self = Self {
        token: 0,
        dxgk: 0,
        ranges: ProcessRanges::new(0),
        handles: 0,
        listed: false,
        system: false,
        pins: 0,
    };
}

/// A pending registration holds the address space across callbacks.
/// The caller must return it to finish_process on every exit.
#[must_use]
pub struct PendingProcess {
    index: usize,
    handle: u32,
    prior: u64,
    system: bool,
    ranges: ProcessRanges,
}

impl PendingProcess {
    pub fn handle(&self) -> u32 {
        self.handle
    }
    /// 1419244f3 uses the *previous* OS handle even on SYSTEM reuse.
    pub fn reserve(
        &mut self,
        version: u32,
        flags: u32,
        extra: u64,
        callback: impl FnMut(&mut Reservation) -> NtStatus,
    ) -> NtStatus {
        if version >= 0x2400 && flags & 8 != 0 {
            return NtStatus::SUCCESS;
        }
        self.ranges
            .reserve(self.prior, self.system, extra, callback)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Publication {
    Published(usize),
    Retained,
    Release(usize),
}

impl WddmState {
    fn pin_process(&mut self, index: usize, system: bool) -> Result<PendingProcess, NtStatus> {
        let owner = &mut self.registration[index];
        owner.pins = owner.pins.checked_add(1).ok_or(NtStatus::NO_MEMORY)?;
        Ok(PendingProcess {
            index,
            handle: self.processes[index].process_handle,
            prior: owner.dxgk,
            system,
            ranges: owner.ranges,
        })
    }

    /// Cache identity is independent of both list membership and device count.
    pub fn cached_process(&mut self, flags: u32) -> Result<Option<PendingProcess>, NtStatus> {
        if flags & 1 == 0 || self.system_process == 0 {
            return Ok(None);
        }
        let index = self
            .processes
            .iter()
            .position(|p| p.in_use && p.process_handle == self.system_process)
            .ok_or(NtStatus::NO_MEMORY)?;
        self.pin_process(index, true).map(Some)
    }

    pub fn prepare_process(
        &mut self,
        family: ArchFamily,
        token: usize,
        dxgk: u64,
        flags: u32,
    ) -> Result<PendingProcess, NtStatus> {
        if token == 0 || self.registration.iter().any(|r| r.token == token) {
            return Err(NtStatus::NO_MEMORY);
        }
        let index = self
            .allocate_process(family)
            .map_err(|_| NtStatus::NO_MEMORY)?;
        self.registration[index] = Registration {
            token,
            dxgk,
            ranges: ProcessRanges::new((flags & 3) as u8),
            system: flags & 1 != 0,
            ..Registration::EMPTY
        };
        self.pin_process(index, flags & 1 != 0)
    }

    /// Matching 1418abd09, an overlapping fresh creation does not replace a
    /// cache entry installed since the lookup. It still has its own handle.
    pub fn finish_process(
        &mut self,
        pending: PendingProcess,
        dxgk: u64,
        success: bool,
    ) -> Publication {
        let index = pending.index;
        let owner = &mut self.registration[index];
        owner.pins -= 1;
        owner.ranges = pending.ranges;
        if success && owner.handles != u32::MAX {
            owner.dxgk = dxgk;
            owner.handles += 1;
            owner.listed = true;
            if pending.system && self.system_process == 0 {
                self.system_process = pending.handle;
            }
            Publication::Published(owner.token)
        } else {
            // Initialization failure invokes unregister. An outstanding OS
            // handle must continue to designate valid storage across failure.
            owner.listed = false;
            self.reap_process(index)
        }
    }

    pub fn process_owner(&self, token: usize) -> Option<u32> {
        if token == 0 {
            return None;
        }
        self.registration
            .iter()
            .zip(self.processes.iter())
            .find_map(|(r, p)| {
                (r.token == token && r.handles != 0 && p.in_use).then_some(p.process_handle)
            })
    }

    /// 14191cb90 copies SYSTEM into the process at +20 bit 0. A
    /// concurrent second system registration need not occupy the cache.
    pub fn system_mapping(&self, token: usize) -> bool {
        token != 0
            && self
                .registration
                .iter()
                .any(|r| r.token == token && r.handles != 0 && r.system)
    }

    pub fn process_ranges(&self, handle: u32) -> Option<ProcessRanges> {
        self.processes
            .iter()
            .position(|p| p.in_use && p.process_handle == handle)
            .map(|i| self.registration[i].ranges)
    }

    /// First destroy unlinks the registration list entry even if there
    /// are still issued handles. A subsequent cache hit can link it again.
    pub fn release_process(&mut self, token: usize) -> Result<Publication, NtStatus> {
        let index = self
            .registration
            .iter()
            .position(|r| r.token == token && r.handles != 0)
            .ok_or(NtStatus::INVALID_PARAMETER)?;
        let owner = &mut self.registration[index];
        owner.listed = false;
        owner.handles -= 1;
        Ok(self.reap_process(index))
    }

    fn reap_process(&mut self, index: usize) -> Publication {
        let owner = &self.registration[index];
        if owner.handles != 0 || owner.pins != 0 || owner.listed {
            return Publication::Retained;
        }
        let token = owner.token;
        self.detach_process(index);
        Publication::Release(token)
    }

    pub(super) fn detach_process(&mut self, index: usize) {
        let handle = self.processes[index].process_handle;
        // 140e1dff0 drops outstanding D+128 pointers before freeing P.
        for d in &mut self.devices {
            if d.in_use && d.process == handle {
                d.process = 0;
            }
        }
        if self.system_process == handle {
            self.system_process = 0;
        }
        self.registration[index] = Registration::EMPTY;
        self.processes[index] = VaSpace::empty();
    }

    pub fn system_device(&self) -> Option<u32> {
        (self.system_device != 0).then_some(self.system_device)
    }

    pub fn device_owner(&self, device: u32) -> Option<u32> {
        self.devices
            .iter()
            .find(|d| d.in_use && d.handle == device && d.process != 0)
            .map(|d| d.process)
    }
}
