//! R620 operation 15. A successful registration and a failed follow-up
//! are observable independently through MultipassOffset. The caller owns
//! the allocation and the paging builder across both stages.

use nv_win_abi::NtStatus;

pub const EVICTED: u32 = 15;

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub segment: u32,
    pub offset: u64,
    pub resident: bool,
}

/// Allocation state read by 1419977c0, including B+68, B+20 and B+e0.
#[derive(Clone, Copy, Debug)]
pub struct Allocation {
    pub size: u64,
    pub usage: u32,
    pub secondary: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    /// A+3b6c bit 3 set with global 13f431c equal to zero.
    pub restricted: bool,
    pub cap25: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// 141998220
    RegisterResource,
    /// 141997b70
    ReleaseResource,
    /// 141998fc0, mode 1
    RegisterAllocation,
    /// 141996220
    ReleaseAllocation,
}

/// Services called with the paging manager serialized. The association
/// can change the segment. Classify the stored ID after that call.
pub trait Services {
    fn segment_base(&mut self, segment: u32) -> u64;
    fn context_index(&mut self) -> u32;
    fn associate(&mut self, index: u32, address: u64, segment: u32);
    fn local(&mut self) -> bool;
    fn release_pending(&mut self);
    fn engine_flags(&mut self) -> u32;
    fn perform(&mut self, action: Action) -> NtStatus;
}

// Progress is published once, after both stages. A failed second stage
// must preserve any progress made by the first.
struct Pass {
    target: Option<(u32, u64)>,
    after_registration: u32,
    pages: u32,
}

impl Pass {
    fn follows(&self) -> bool {
        self.after_registration < 2 * self.pages
    }

    fn finish(&self, progress: &mut u32, result: NtStatus) -> NtStatus {
        *progress = self.after_registration;
        if self.follows() && result.is_success() {
            *progress += self.pages;
        }
        result
    }
}

impl Request {
    fn pass(self, progress: u32, size: u64) -> Pass {
        // VE0 returns a DWORD even for a wide allocation. Nonintegral
        // pages and zero are diagnostics only.
        let pages = (size as u32) >> 12;
        let mut pass = Pass {
            target: None,
            after_registration: progress,
            pages,
        };
        if progress < pages {
            let segment = if self.resident { self.segment } else { EVICTED };
            pass.target = Some((segment, if segment == EVICTED { 0 } else { self.offset }));
            pass.after_registration += pages;
        }
        pass
    }

    /// 1419978e5..7b15, after builder setup and the disabled-adapter
    /// check. Finalize and destroy the builder even on a negative return.
    pub fn execute(
        self,
        progress: &mut u32,
        allocation: Allocation,
        policy: Policy,
        service: &mut impl Services,
    ) -> NtStatus {
        let pass = self.pass(*progress, allocation.size);
        if let Some((segment, offset)) = pass.target {
            let address = if segment == EVICTED {
                0
            } else {
                service.segment_base(segment).wrapping_add(offset)
            };
            let index = service.context_index();
            service.associate(index, address, segment);
        }
        let local = service.local();
        if !local {
            service.release_pending();
        }
        if !pass.follows() {
            return pass.finish(progress, NtStatus::SUCCESS);
        }
        let action = if allocation.usage & (1 << 18) != 0 {
            Some(if local {
                Action::RegisterResource
            } else {
                Action::ReleaseResource
            })
        } else if allocation.secondary & (1 << 8) == 0 {
            None
        } else if local {
            Some(Action::RegisterAllocation)
        } else if !(policy.restricted && allocation.usage & 0x24_0000 != 0)
            && service.engine_flags() & (1 << 25) == 0
            && policy.cap25
        {
            Some(Action::ReleaseAllocation)
        } else {
            None
        };
        let result = action.map_or(NtStatus::SUCCESS, |action| service.perform(action));
        pass.finish(progress, result)
    }
}

/// P+238 and the first descriptor flag in the extended segment provider.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub base: u64,
    pub aperture: bool,
}

/// P+230 counts one-based descriptors. P+5b4 names the exception to
/// locality. The implicit zero and the eviction sentinel are separate.
#[derive(Clone, Copy, Debug)]
pub struct Table<'a> {
    pub descriptors: &'a [Segment],
    pub excluded: u32,
}

impl Table<'_> {
    fn descriptor(self, id: u32) -> Option<Segment> {
        self.descriptors.get(id.checked_sub(1)? as usize).copied()
    }

    /// 140df82d0. IDs past the table diagnose, yield zero flags, and
    /// classify as local even though 1418d57e0 will not store the ID.
    pub fn local(self, id: u32) -> bool {
        if id == 0 || id == EVICTED {
            return false;
        }
        self.descriptor(id)
            .is_none_or(|desc| !desc.aperture && id != self.excluded)
    }

    pub fn base(self, id: u32) -> u64 {
        if id == EVICTED {
            return 0;
        }
        self.descriptor(id).map_or(0, |s| s.base)
    }
}

/// V540 mode for a transition. Release is sent before eviction, whereas
/// register and refresh are sent after publishing the new addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    Register = 0,
    Release = 1,
    Refresh = 2,
}

/// These services belong to the registered allocation. The paging
/// manager serializes the entire transaction. The shorter allocation
/// critical sections protect the address pair and the association list.
pub trait Registration {
    fn locked(&mut self, state: &mut Resident, update: impl FnOnce(&mut Self, &mut Resident));
    fn notify(&mut self, state: &Resident, index: u32, address: u64, mode: Mode);
    fn associations(&mut self, state: &Resident, index: u32, evict: bool);
    fn release_capture(&mut self);
    fn clear_large_entries(&mut self, index: u32);
}

/// Per-allocation registration inputs taken before 14199d760.
#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub index: u32,
    pub segment: u32,
    pub address: u64,
    /// D9, E17 and the V2C0 / signed B+200 traversal gate.
    pub capture: bool,
    pub large: bool,
    pub has_associations: bool,
}

/// B+7b is distinct from the preferred segment. The cached address
/// survives ordinary eviction, unlike the two active addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resident {
    pub segment: u8,
    pub address: [u64; 2],
    pub cached: u64,
    pub members: u8,
}

impl Default for Resident {
    fn default() -> Self {
        Self {
            segment: EVICTED as u8,
            address: [0; 2],
            cached: 0,
            members: 0,
        }
    }
}

impl Resident {
    // The paging manager owns the transition. The nested mutex covers
    // just the two active addresses, except when already held around the
    // complete operation by the single-member allocation owner.
    fn register(
        &mut self,
        id: Option<u8>,
        index: u32,
        address: u64,
        write_pair: impl FnOnce(&mut Self, [u64; 2]),
    ) {
        self.cached = address;
        if let Some(id) = id {
            self.segment = id;
        }
        write_pair(self, [address; 2]);
        // 141995598 and 141995455 use a 32-bit bit index, then keep
        // the low byte. An index >= 8 is diagnostic.
        self.members |= 1u32.wrapping_shl(index) as u8;
    }

    /// 1419945f0. After mode 8 and any capture or release service,
    /// evict just the selected member. Preserve the cached address.
    pub fn discard(&mut self, index: u32, write_pair: impl FnOnce(&mut Self, [u64; 2])) {
        if self.members & (1u32.wrapping_shl(index) as u8) != 0 {
            self.evict(index, write_pair);
        }
    }

    fn evict(&mut self, index: u32, write_pair: impl FnOnce(&mut Self, [u64; 2])) {
        self.members &= !(1u32.wrapping_shl(index) as u8);
        self.segment = EVICTED as u8;
        write_pair(self, [0; 2]);
    }

    /// The single-member profile has no pending release object. Only
    /// accept an unassociated allocation without auxiliary or accounting
    /// work. A refresh can enumerate displays even without a type-1
    /// auxiliary, so it requires the full controller path.
    pub fn ordinary(
        &mut self,
        request: Request,
        progress: &mut u32,
        allocation: Allocation,
        attributes: u64,
    ) -> Result<(), NtStatus> {
        use crate::segments::LOCAL;
        // 1418cb770 (auxiliaries), 1418d19f0 (initialization), 1419977c0
        // (follow-up), 14199d760 (capture/large) and 140d99000 (counters).
        const USAGE: u32 = (1 << 2) | (1 << 17) | (1 << 18) | (1 << 21) | (1 << 25);
        const SECONDARY: u64 = (1 << 8) | (1 << 12) | (1 << 15) | (1 << 17) | (1 << 21) | (1 << 23);
        if attributes & (0x40103 | 0x700) != 0
            || allocation.usage & USAGE != 0
            || allocation.secondary & SECONDARY != 0
        {
            return Err(NtStatus::NOT_SUPPORTED);
        }
        let pass = request.pass(*progress, allocation.size);
        if let Some((id, offset)) = pass.target {
            let locked = |state: &mut Self, pair| state.address = pair;
            match (u32::from(self.segment), self.members, id) {
                // fill_segment_descriptor4 advertises GPU base zero.
                (EVICTED, 0, LOCAL) => self.register(Some(LOCAL as u8), 0, offset, locked),
                (LOCAL, 1, EVICTED) => self.evict(0, locked),
                _ => return Err(NtStatus::NOT_SUPPORTED),
            }
        }
        pass.finish(progress, NtStatus::SUCCESS);
        Ok(())
    }

    /// 14199d760 with null auxiliary service, as used by operation 15.
    /// Descriptor count and classification stay stable during the call.
    /// Caller has checked that the adapter is enabled.
    pub fn update(&mut self, table: Table<'_>, input: Binding, services: &mut impl Registration) {
        let local = table.local(input.segment);
        let was_local = table.local(u32::from(self.segment));
        if local {
            let id = table.descriptor(input.segment).map(|_| input.segment as u8);
            self.register(id, input.index, input.address, |s, pair| {
                services.locked(s, |_, s| s.address = pair)
            });
            let mode = if was_local {
                Mode::Refresh
            } else {
                Mode::Register
            };
            services.notify(self, input.index, input.address, mode);
        } else if input.capture {
            services.release_capture();
        }

        if input.has_associations {
            services.locked(self, |svc, state| {
                svc.associations(state, input.index, !local)
            });
        }
        if !local {
            if input.large {
                services.clear_large_entries(input.index);
            }
            if was_local {
                services.notify(self, input.index, 0, Mode::Release);
            }
            self.evict(input.index, |s, pair| {
                services.locked(s, |_, s| s.address = pair)
            });
        }
    }
}

/// V570's parallel 64-bit counters at +1ee30 and +1ee00. A caller
/// receiving a new peak must replace the snapshot after accounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub current: [u64; 3],
    pub peak: [u64; 3],
}

impl Counters {
    /// 140d99000. The three categories overlap. Mode 1 sees the old
    /// segment, before 141995350 stores the eviction sentinel.
    pub fn account(
        &mut self,
        mode: Mode,
        local: bool,
        size: u64,
        usage: u32,
        attributes: u64,
    ) -> bool {
        if mode == Mode::Refresh || !local {
            return false;
        }
        let primary = usage & 4 != 0;
        let count = [
            primary || attributes & 0x300 != 0,
            primary,
            attributes & 0x400 != 0,
        ];
        let mut increased = false;
        for (i, enabled) in count.into_iter().enumerate() {
            let bytes = if enabled { size & 0xffff_ffff } else { 0 };
            if mode == Mode::Release {
                self.current[i] = self.current[i].saturating_sub(bytes);
            } else {
                self.current[i] = self.current[i].wrapping_add(bytes);
                if self.current[i] > self.peak[i] {
                    self.peak[i] = self.current[i];
                    increased = true;
                }
            }
        }
        increased
    }
}
