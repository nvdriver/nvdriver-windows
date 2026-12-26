//! Dependency worker (E36330). A scan can retire later records before
//! earlier ones. A channel dispatch runs with the queue lock dropped.
//! Neither retirement nor dispatch is an OS fence notification.
use super::{Entry, Queue, RingError, Signal};

const REPORTS: [u32; 2] = [0x40b314f3, 0x38b314f3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Threshold,
    Early,
    Gate,
    Primary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Wake,
    Rescan,
}

/// Queue lock and mapped words belong to one adapter. Pin each queued
/// reference, including the selected channel across unlocked dispatch.
/// Each read samples the mapping again. All calls under lock must be
/// nonblocking. The caller supplies valid mappings for the entire scan.
pub trait Device {
    fn acquire(&mut self);
    fn release(&mut self);
    fn queue(&mut self) -> &mut Queue;
    fn enabled(&mut self) -> bool;
    fn diagnostic(&mut self);
    fn clear(&mut self, which: Signal);
    fn signal(&mut self, which: Signal);
    fn read(&mut self, address: u64, why: Read) -> u32;
    fn write(&mut self, address: u64, value: u32);
    fn state(&mut self, channel: u64) -> u32;
    fn transition(&mut self, channel: u64, state: u32);
    fn event(&mut self, channel: u64, set: bool);
    fn preferred(&mut self, channel: u64) -> u32;
    fn fallback(&mut self, channel: u64) -> u32;
    fn class(&mut self, channel: u64) -> u16;
    fn token(&mut self, channel: u64) -> u32;
    fn member(&mut self, channel: u64) -> u16;
    /// Adapter slot 338 with both options clear and no output pointer.
    fn dispatch(&mut self, member: u16, token: u32, parameter: u32) -> bool;
    fn trace(&mut self, channel: u64, success: bool);
    fn flag2(&mut self, channel: u64) -> bool;
    fn id(&mut self, channel: u64) -> u32;
    fn role(&mut self, channel: u64) -> u32;
    fn report(&mut self, code: u32, reason: u32, value: u32);
    /// DF5550 with message zero, the adapter context and E412E0.
    fn synchronize(&mut self) -> u32;
    fn load_fence(&mut self);
}

enum Action {
    Defer,
    Retire,
    Written,
    Dispatch(u64),
}

fn inspect(io: &mut impl Device, e: Entry) -> Result<Action, RingError> {
    if e.primary == 0 {
        return Err(RingError::InvalidInterval);
    }
    let delta = io.read(e.primary, Read::Threshold).wrapping_sub(e.expected);
    if (delta as i32) < 0 {
        return Ok(Action::Defer);
    }
    if e.kind == 3 {
        return Ok(Action::Retire);
    }
    let next = e.expected.wrapping_add(1);
    if e.kind <= 1 && e.early != 0 && io.read(e.primary, Read::Early) == e.expected {
        io.write(e.early, next);
    }
    if e.gate != 0 && io.read(e.gate, Read::Gate) == 0xf00d {
        return Ok(Action::Defer);
    }
    if e.kind == 2 {
        if e.target == 0 {
            return Err(RingError::InvalidInterval);
        }
        io.write(e.target, e.extra as u32);
        return Ok(Action::Written);
    }
    let equal = io.read(e.primary, Read::Primary) == e.expected;
    match (e.kind, equal) {
        (0, true) => {
            io.write(e.primary, next);
            Ok(Action::Written)
        }
        (1, true) => {
            if e.target == 0 {
                io.diagnostic();
                return Err(RingError::InvalidInterval);
            }
            if io.state(e.target) == 3 {
                io.transition(e.target, 4);
            } else {
                io.diagnostic();
            }
            Ok(Action::Dispatch(e.target))
        }
        _ => {
            if e.kind != 0 {
                io.diagnostic();
            }
            Ok(Action::Retire)
        }
    }
}

fn dispatch(io: &mut impl Device, channel: u64) {
    io.event(channel, false);
    let mut parameter = io.preferred(channel);
    if parameter == 0 {
        parameter = io.fallback(channel);
    }
    if io.class(channel) == 0 {
        io.diagnostic();
    }
    if io.token(channel) == 0 {
        io.diagnostic();
    }
    if io.class(channel) == 0 {
        io.diagnostic();
    }
    let member = io.member(channel);
    let token = io.token(channel);
    let success = io.dispatch(member, token, parameter);
    io.trace(channel, success);
    if !success {
        io.diagnostic();
        for code in REPORTS {
            if io.flag2(channel) && io.id(channel) == u32::MAX && io.role(channel) != 2 {
                io.diagnostic();
            }
            let id = io.id(channel);
            io.report(code, 0xfe1000, id);
        }
    }
    // Either result may have changed channel state or admitted new work.
    if io.state(channel) == 4 {
        io.transition(channel, 0);
        io.event(channel, true);
    } else {
        io.diagnostic();
    }
}

fn remove(queue: &mut Queue, index: usize) {
    if index + 1 == queue.count {
        queue.entries[index] = Entry::default();
    } else {
        queue.entries.copy_within(index + 1..queue.count, index);
    }
    queue.count -= 1;
}

/// E363F0 through the wait selection. Call once per wake or timed rescan.
pub fn scan(io: &mut impl Device) -> Result<Wait, RingError> {
    io.clear(Signal::Rescan);
    io.acquire();
    let mut index = 0;
    let mut changed = false;
    while index < io.queue().count {
        if !io.enabled() {
            io.queue().count = 0;
            changed = false;
            break;
        }
        let entry = io.queue().entries[index];
        let action = match inspect(io, entry) {
            Ok(Action::Defer) => {
                index += 1;
                continue;
            }
            Ok(action) => action,
            Err(error) => {
                io.release();
                return Err(error);
            }
        };
        remove(io.queue(), index);
        index = 0;
        if let Action::Dispatch(channel) = action {
            io.release();
            dispatch(io, channel);
            io.acquire();
        } else if matches!(action, Action::Written) {
            changed = true;
        }
    }
    let wait = if io.queue().count == 0 {
        io.clear(Signal::Wake);
        io.clear(Signal::Rescan);
        Wait::Wake
    } else {
        Wait::Rescan
    };
    io.release();
    if changed {
        let status = io.synchronize();
        if (status as i32) < 0 {
            io.load_fence();
            io.diagnostic();
            for code in REPORTS {
                io.report(code, 0x1331000, status);
            }
        }
    }
    Ok(wait)
}

/// E362C0 clears only live records and wakes the outer wait under lock.
pub fn reset(io: &mut impl Device) {
    io.acquire();
    let q = io.queue();
    q.entries[..q.count].fill(Entry::default());
    q.count = 0;
    io.signal(Signal::Wake);
    io.release();
}

/// The mapping remains pinned while acquiring the queue lock. The
/// descriptor index is sampled under that lock, independently of the
/// earlier base lookup.
pub trait Gate: Device {
    fn mapping(&mut self) -> (u64, u64);
    fn layout(&mut self) -> &super::Layout;
    fn store_fence(&mut self);
}

/// E36B80. Only writing the blocking marker requests an immediate scan.
pub fn set_gate(
    io: &mut impl Gate,
    node: u32,
    member: u32,
    blocked: bool,
) -> Result<(), RingError> {
    let (base, bytes) = io.mapping();
    if base == 0 || base & 3 != 0 || base.checked_add(bytes).is_none() {
        return Err(RingError::InvalidInterval);
    }
    io.acquire();
    let Some(offset) = io.layout().gate_offset(node, member, bytes) else {
        io.release();
        return Err(RingError::InvalidInterval);
    };
    io.write(base + offset, if blocked { 0xf00d } else { 0xfeed });
    io.store_fence();
    io.release();
    if blocked {
        io.signal(Signal::Wake);
        io.signal(Signal::Rescan);
    }
    Ok(())
}

pub trait Thread: Device {
    fn priority(&mut self, value: i32);
    /// KernelMode, nonalertable. A negative timeout is relative in 100 ns units.
    fn wait(&mut self, which: Signal, timeout: Option<i64>);
    fn stopped(&mut self) -> bool;
}

/// One wait and scan. Enter with Wake after recording the current thread.
/// Only the outer wait observes stop. The timed wait always retries.
pub fn step(io: &mut impl Thread, wait: Wait) -> Result<Option<Wait>, RingError> {
    match wait {
        Wait::Wake => {
            if io.enabled() {
                io.priority(29);
                io.wait(Signal::Wake, None);
            }
            if io.stopped() || !io.enabled() {
                return Ok(None);
            }
        }
        Wait::Rescan => io.wait(Signal::Rescan, Some(-200_000)),
    }
    scan(io).map(Some)
}

#[cfg(test)]
mod tests;
