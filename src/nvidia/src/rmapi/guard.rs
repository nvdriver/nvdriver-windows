//! 621.01 RM adapter guard. The per-instance ownership mirror, selected
//! device membership, active adapters and published held set are four
//! different lookups. They can change across a blocking acquisition.
use nv_win_abi::NvStatus;
pub mod slots;

const UNAVAILABLE: NvStatus = NvStatus(0x26);
const SLOTS: u32 = 32;

/// 140105DD0, 140106D30, 140105F90 and 140106190 for the flags-zero caller.
pub trait Control {
    fn owns_adapter(&self) -> bool;
    fn owns_all(&self) -> bool;
    fn acquire(&self, option: u32) -> NvStatus;
    fn unlock(&self) -> NvStatus;
}

/// Each accessor samples the current manager state. Implementations
/// must keep the target and all returned references valid through use.
/// No owner identity is exported or synthesized by the protocol.
pub trait Backend {
    type Thread: Eq;
    type Object: Copy + Eq;
    fn instance(&self) -> u32;
    fn membership(&self, instance: u32) -> u32;
    fn active_mask(&self) -> u32;
    fn current_thread(&self) -> Self::Thread;
    fn owner(&self, slot: u32) -> Self::Thread;

    /// Target exists, +A4F set and +A53 clear.
    fn ready(&self) -> bool;
    fn global(&self) -> bool;
    fn device(&self) -> u32;
    fn members(&self, device: u32) -> Option<u32>;
    fn held_mask(&self) -> u32;
    fn target(&self) -> Self::Object;
    fn attached(&self) -> u32;
    /// First matching non-null registered object, in registration order.
    fn lookup(&self, instance: u32) -> Option<Self::Object>;
    fn enabled(&self, object: Self::Object) -> bool;

    /// 140104BB0, flags zero. Return the actual acquired mask.
    fn lock(&self, requested: u32, option: u32) -> Result<u32, NvStatus>;
    /// 14010C860. Index 32 means the returned mask was empty.
    fn first(&self, index: u32) -> Option<Self::Object>;
    fn prepare_unlock(&self, mask: u32);
    fn release(&self, mask: u32, target: Option<Self::Object>) -> NvStatus;
    /// Skip the call for an absent context. Pass None for an existing
    /// context with missing nested state.
    fn with_context(&self, change: impl FnOnce(Option<&mut u32>));
    fn diagnostic(&self, site: u32);
}

fn slots(mut mask: u32) -> impl Iterator<Item = u32> {
    core::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let index = mask.trailing_zeros();
        mask &= mask - 1;
        Some(index)
    })
}

fn owns(b: &impl Backend, mask: u32) -> bool {
    if mask == 0 {
        return false;
    }
    let token = b.current_thread();
    slots(mask).all(|i| b.owner(i) == token)
}

// 14010D960 -> 1400C7870. The caller can still pass a zero mask to
// the lower service, which decides whether to reject the request.
fn group(b: &impl Backend) -> u32 {
    let i = b.device();
    if i >= SLOTS {
        b.diagnostic(0x8c3);
        b.diagnostic(0xe9c);
        return 0;
    }
    b.members(i).unwrap_or(0)
}

// 14010C8C0 and the first pass of 14010F600. Only indices with a
// nonnull registered object participate, regardless of duplicates.
fn registered(attached: u32, mut present: impl FnMut(u32) -> bool) -> u32 {
    slots(attached)
        .filter(|&i| present(i))
        .fold(0, |m, i| m | (1 << i))
}

// A registration that disappears in the second pass aborts validation.
fn valid(b: &impl Backend) -> bool {
    let candidates = registered(b.attached(), |i| b.lookup(i).is_some());
    for i in slots(candidates) {
        let Some(object) = b.lookup(i) else {
            return false;
        };
        if b.enabled(object) && object == b.target() {
            return true;
        }
    }
    false
}

fn release<B: Backend>(b: &B, mask: u32, target: Option<B::Object>) -> NvStatus {
    b.prepare_unlock(mask);
    b.release(mask, target)
}

impl<B: Backend> Control for B {
    fn owns_adapter(&self) -> bool {
        let i = self.instance();
        if i >= SLOTS {
            self.diagnostic(0xf7f);
            return false;
        }
        owns(self, self.membership(i))
    }

    fn owns_all(&self) -> bool {
        owns(self, self.active_mask())
    }

    fn acquire(&self, option: u32) -> NvStatus {
        if !self.ready() {
            return UNAVAILABLE;
        }
        let required = group(self);
        let global = self.global();
        let mask = match self.lock(if global { u32::MAX } else { required }, option) {
            Ok(m) => m,
            Err(NvStatus(0x10006)) => return UNAVAILABLE,
            Err(s) => return s,
        };
        let consistent = if global {
            mask & required == required
        } else {
            group(self) == required
        };
        if !consistent {
            let target = if global {
                self.first(mask.trailing_zeros())
            } else {
                Some(self.target())
            };
            release(self, mask, target);
            return UNAVAILABLE;
        }
        if !valid(self) {
            release(self, mask, None);
            return UNAVAILABLE;
        }
        self.with_context(|state| match state {
            Some(bits) => *bits |= 4,
            None => self.diagnostic(0x5b2),
        });
        NvStatus::OK
    }

    fn unlock(&self) -> NvStatus {
        let mask = if self.global() {
            self.held_mask()
        } else {
            group(self)
        };
        if mask == 0 {
            return NvStatus::OK;
        }
        let status = release(self, mask, None);
        self.with_context(|state| match state {
            Some(bits) => *bits &= !4,
            None => self.diagnostic(0x86c),
        });
        status
    }
}
