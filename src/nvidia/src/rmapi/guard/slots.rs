//! Flags-zero adapter locks (621.01, 140104BB0 and 1401054F0).
//! The guard returned by Runtime::enter serializes the registry. A caller
//! may sleep only after dropping it. Published ownership is updated once
//! per set on entry and once per slot on exit.
use super::{slots, UNAVAILABLE};
use core::{
    ops::DerefMut,
    sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst},
};
use nv_win_abi::NvStatus;

pub mod lifecycle;

const EMPTY: NvStatus = NvStatus(0x10006);
const SIGNALED: NvStatus = NvStatus(0x4d);

#[derive(Clone, Copy, Default)]
pub struct Slot {
    pub count: i32,
    pub busy: bool,
    pub notified: bool,
    pub owner: Option<u64>,
    pub metadata: [u16; 2],
    pub acquired: u64,
}

impl Slot {
    /// Availability starts at one only after the semaphore exists.
    pub const fn available() -> Self {
        Self {
            count: 1,
            busy: false,
            notified: false,
            owner: None,
            metadata: [0; 2],
            acquired: 0,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Record {
    pub operation: u32,
    pub mask: u32,
    pub index: u16,
    pub elevated: bool,
    pub metadata: u8,
    pub caller: u64,
    pub thread: u64,
    pub time: u64,
}

/// Nonpaged storage owned by the manager. Keep this off the kernel stack.
#[derive(Default)]
pub struct Registry {
    pub active: u32,
    pub secondary: u32,
    pub conflict: u32,
    pub manager: Slot,
    pub held: u32,
    pub entries: [Slot; 32],
    pub history: [Record; 32],
    pub cursor: u8,
}

impl Registry {
    fn record(&mut self, record: Record) {
        self.history[usize::from(self.cursor & 31)] = record;
        self.cursor = self.cursor.wrapping_add(1) & 31;
    }

    /// 140107040 examines individual owner tokens, including unpublished slots.
    pub fn owned(&self, thread: u64) -> u32 {
        slots(self.active)
            .filter(|&i| self.entries[i as usize].owner == Some(thread))
            .fold(0, |m, i| m | (1 << i))
    }
}

#[derive(Default)]
pub struct Shared {
    pub pending: AtomicU32,
    pub auxiliary: AtomicU32,
    pub acquisition_time: AtomicU64,
    pub held_time: AtomicU64,
}

/// Methods called under the registry lock must be resident and nonblocking.
/// The platform pins semaphore and device references across lock drops.
/// The two pending fields are drained separately outside the registry lock.
pub trait Runtime {
    type Object: Copy;
    type Guard<'a>: DerefMut<Target = Registry>
    where
        Self: 'a;
    fn enter(&self) -> Self::Guard<'_>;
    fn shared(&self) -> &Shared;
    fn thread(&self) -> u64;
    fn irql(&self) -> u8;
    fn adjust(&self) -> [u16; 2];
    fn restore(&self);
    fn poll_first(&self) -> bool;
    fn timing(&self) -> bool;
    fn now(&self) -> u64;
    fn stall_us(&self, us: u32);
    fn wait(&self, index: Option<u32>);
    /// Index None denotes the manager's additional semaphore. Report
    /// a missing object through the platform's 787h diagnostic.
    fn signal(&self, index: Option<u32>);
    fn acquired(&self, index: u32);
    fn releasing(&self, index: u32);
    fn event(&self, operation: u32);
    fn diagnostic(&self, site: u32);
    fn first(&self, index: u32) -> Option<Self::Object>;
    fn group(&self, target: Self::Object) -> u32;
    fn defer(&self, target: Self::Object, mode: u32);
    fn held_mask(&self) -> u32;
    fn conflict_mask(&self) -> u32;
    fn owner(&self, index: u32) -> Option<u64>;
}

fn descending(mut mask: u32) -> impl Iterator<Item = u32> {
    core::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let i = 31 - mask.leading_zeros();
        mask &= !(1 << i);
        Some(i)
    })
}

fn admission(r: &Registry, request: u32, can_wait: bool, thread: u64) -> Result<u32, NvStatus> {
    let requested = if request == u32::MAX {
        r.active
    } else {
        request
    };
    if requested == 0 {
        return Err(EMPTY);
    }
    let mask = requested & r.active;
    if mask == 0 {
        return Err(NvStatus(0x3f));
    }
    let owned = r.owned(thread);
    if !can_wait && slots(mask).any(|i| r.entries[i as usize].count <= 0) {
        return Err(NvStatus(0x63));
    }
    if mask.trailing_zeros() < 32 - owned.leading_zeros() {
        return Err(NvStatus(0x2f));
    }
    Ok(mask)
}

// 140104EA3. The caller owns the registry at both boundaries. After
// decrementing a contended count, a second wake cannot charge it again.
fn reserve<'a, R: Runtime>(rt: &'a R, mut r: R::Guard<'a>, index: u32) -> (R::Guard<'a>, bool) {
    let i = index as usize;
    let bit = 1 << index;
    if r.active & bit == 0 {
        return (r, false);
    }
    if r.entries[i].count <= 0 {
        if rt.poll_first() {
            for _ in 0..20 {
                drop(r);
                rt.stall_us(30);
                r = rt.enter();
                if r.active & bit == 0 {
                    return (r, false);
                }
                if !r.entries[i].busy {
                    r.entries[i].count = r.entries[i].count.wrapping_sub(1);
                    return (r, true);
                }
            }
        }
        r.entries[i].count = r.entries[i].count.wrapping_sub(1);
        loop {
            drop(r);
            rt.wait(Some(index));
            r = rt.enter();
            if r.active & bit == 0 {
                drop(r);
                rt.signal(Some(index));
                r = rt.enter();
                r.entries[i].count = r.entries[i].count.wrapping_add(1);
                return (r, false);
            }
            r.entries[i].notified = false;
            if !r.entries[i].busy {
                return (r, true);
            }
        }
    }
    r.entries[i].count = r.entries[i].count.wrapping_sub(1);
    (r, true)
}

/// Acquire in ascending order. The flags-zero path does not use the
/// caller's option word as a wait timeout.
pub fn acquire(rt: &impl Runtime, request: u32, caller: u64) -> Result<u32, NvStatus> {
    let thread = rt.thread();
    let elevated = rt.irql() > 1;
    let metadata = rt.adjust();
    let mut r = rt.enter();
    let mask = match admission(&r, request, !elevated, thread) {
        Ok(mask) => mask,
        Err(status) => {
            if status == NvStatus(0x2f) {
                rt.diagnostic(0x388)
            }
            drop(r);
            rt.restore();
            return Err(status);
        }
    };
    let start = rt.timing().then(|| rt.now());
    let mut taken = 0u32;
    for index in slots(mask) {
        let present;
        (r, present) = reserve(rt, r, index);
        if !present {
            if request == u32::MAX {
                continue;
            }
            drop(r);
            rt.restore();
            if taken != 0 {
                // Stock goes straight to 1054F0. It filters against
                // published bits, even on this pre-publication failure.
                let target = rt.first(taken.trailing_zeros());
                release(rt, taken, target, caller);
            }
            return Err(UNAVAILABLE);
        }
        let i = index as usize;
        r.entries[i].busy = true;
        r.entries[i].owner = Some(thread);
        rt.acquired(index);
        taken |= 1 << index;
        let time = rt.now();
        r.record(Record {
            operation: 1,
            mask,
            index: index as u16,
            elevated,
            metadata: metadata[0] as u8,
            caller,
            thread,
            time,
        });
        r.entries[i].metadata = metadata;
        r.entries[i].acquired = time;
    }
    if let Some(start) = start {
        rt.shared()
            .acquisition_time
            .fetch_add(rt.now().wrapping_sub(start), SeqCst);
    }
    r.held |= taken;
    if request == u32::MAX {
        if taken != r.held {
            rt.diagnostic(0x476)
        }
        if taken != r.active {
            rt.diagnostic(0x477)
        }
    }
    rt.event(2);
    drop(r);
    if taken == 0 {
        Err(EMPTY)
    } else {
        Ok(taken)
    }
}

fn deferred<R: Runtime>(rt: &R, mask: u32, wake: u32, target: Option<R::Object>) -> NvStatus {
    let Some(object) = target else {
        rt.shared().pending.fetch_or(wake, SeqCst);
        return NvStatus(0x40);
    };
    if rt.group(object) == mask {
        if rt.group(object) != mask {
            rt.diagnostic(0x7c4)
        }
        rt.defer(object, 2);
    } else {
        if rt.held_mask() != mask {
            rt.diagnostic(0x7be)
        }
        rt.defer(object, 1);
    }
    SIGNALED
}

fn notify(rt: &impl Runtime, mut wake: u32) -> NvStatus {
    wake |= rt.shared().pending.swap(0, SeqCst);
    let auxiliary = rt.shared().auxiliary.swap(0, SeqCst) != 0;
    if wake == 0 && !auxiliary {
        return NvStatus::OK;
    }
    for index in descending(wake) {
        rt.signal(Some(index))
    }
    if auxiliary {
        rt.signal(None)
    }
    SIGNALED
}

/// 1401054F0. The caller runs its own prerequisite servicing when needed.
/// At high IRQL even one new wake defers the entire set.
pub fn release<R: Runtime>(
    rt: &R,
    request: u32,
    target: Option<R::Object>,
    caller: u64,
) -> NvStatus {
    let can_signal = rt.irql() <= 2;
    let elevated = rt.irql() > 1;
    let thread = rt.thread();
    if request == 0 {
        return NvStatus::OK;
    }
    if request & rt.conflict_mask() != 0 {
        rt.diagnostic(0x6c8)
    }
    if slots(request).any(|i| rt.owner(i) != Some(thread)) {
        rt.diagnostic(0x6d2)
    }
    let metadata = rt.adjust();
    let mut r = rt.enter();
    let mask = request & r.held;
    if mask == 0 {
        drop(r);
        rt.restore();
        return NvStatus::OK;
    }
    let mut wake = 0;
    let mut stamp = 0;
    for i in descending(mask) {
        let s = &mut r.entries[i as usize];
        if rt.timing() {
            stamp = s.acquired
        }
        if s.count < 0 && !s.notified {
            wake |= 1 << i;
            if can_signal {
                s.notified = true
            }
        }
    }
    if can_signal || wake == 0 {
        for index in descending(mask) {
            rt.releasing(index);
            let s = &mut r.entries[index as usize];
            if s.owner != Some(thread) {
                rt.diagnostic(0x740)
            }
            s.busy = false;
            s.owner = None;
            s.count = s.count.wrapping_add(1);
            if s.count > 1 {
                rt.diagnostic(0x745)
            }
            r.held &= !(1 << index);
            r.record(Record {
                operation: 2,
                mask,
                index: index as u16,
                elevated,
                metadata: metadata[0] as u8,
                caller,
                thread,
                time: rt.now(),
            });
        }
    }
    rt.event(3);
    drop(r);
    let status = if can_signal {
        notify(rt, wake)
    } else if wake != 0 {
        deferred(rt, mask, wake, target)
    } else {
        NvStatus::OK
    };
    if status == NvStatus::OK && rt.timing() && stamp != 0 {
        rt.shared()
            .held_time
            .fetch_add(rt.now().wrapping_sub(stamp), SeqCst);
    }
    rt.restore();
    status
}
