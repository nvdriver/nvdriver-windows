//! Register failure coordination on GB202. The provider pins the original
//! GPU, recovery slot and all group/interface handles through the operation.
//! Completion of this routine says nothing about the availability of the GPU.
use super::{NvStatus, RecoveryCause};
use crate::mmu::deadline::{Deadline, Providers, TickClock, TickLimit};

pub trait Recover {
    fn recover(&mut self, cause: RecoveryCause);
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct State {
    pub busy: bool,
    pub deferred: bool,
    pub pending: bool,
    pub lost: bool,
    pub alternate: bool,
    pub escalate: bool,
    pub silent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incident {
    Restored,
    QueueAttempt,
    Matched,
    MemberReady,
    MemberFailed,
    Ineligible,
    Escalate,
}

impl Incident {
    /// Site and reason supplied to 1401188F0.
    pub const fn fields(self) -> (u32, u32) {
        match self {
            Self::Restored => (0x2c9, 0),
            Self::QueueAttempt => (0x2f1, 1),
            Self::Matched => (0x30a, 2),
            Self::MemberReady => (0x34e, 3),
            Self::MemberFailed => (0x357, 4),
            Self::Ineligible => (0x366, 5),
            Self::Escalate => (0x36c, 6),
        }
    }
}

/// Timer context +20 points back to the original GPU on GB202.
pub trait Clock: TickClock {
    fn slow(&self) -> bool;
    /// A52, A53, A54. Pending A65 is checked separately.
    fn blocked(&self) -> bool;
    fn check_progress(&mut self);
    fn timeout_status(&mut self) -> NvStatus;
    fn maintain(&mut self);
    fn expiry(&mut self, site: u32);
    fn expected(&self) -> u32;
    /// Fresh zero-offset descriptor read. No validation or observers.
    fn probe(&mut self) -> u32;
    fn level(&mut self) -> u8;
    fn stall(&mut self, micros: u32);
}

pub trait Group {
    type Gpu: Copy;
    type Interface: Copy;
    type Signal;
    type Memory;
    fn original(&self) -> Self::Gpu;
    fn state(&mut self, gpu: Self::Gpu) -> &mut State;
    fn group(&self) -> u32;
    fn members(&mut self, group: u32) -> u32;
    fn primary(&mut self) -> Self::Gpu;
    fn instance(&self, gpu: Self::Gpu) -> u32;
    fn saved(&mut self) -> bool;
    fn bracket(&mut self, enter: bool);
    fn set_group(&mut self, enabled: bool);
    /// First non-null entry for this exact instance in registration order.
    fn lookup(&self, instance: u32) -> Option<Self::Gpu>;
    fn unrestricted(&mut self, gpu: Self::Gpu) -> bool;
    fn a44(&self, gpu: Self::Gpu) -> bool;
    fn interface(&self, gpu: Self::Gpu) -> Self::Interface;
    /// Invoke the optional +350 method with the current interface context.
    fn notify(&mut self, interface: Self::Interface, phase: u32);
    fn repair(&mut self, gpu: Self::Gpu) -> NvStatus;
    fn memory(&self, gpu: Self::Gpu) -> Self::Memory;
    fn signal(&self, interface: Self::Interface) -> Self::Signal;
    fn needs_signal(&self, gpu: Self::Gpu) -> bool;
    fn send(&mut self, signal: Self::Signal);
    fn defer_signal(&mut self, gpu: Self::Gpu);
    /// Clear +1AC before the optional +1B0 callback.
    fn deactivate(&mut self, interface: Self::Interface);
    fn shutdown(&mut self, gpu: Self::Gpu, memory: Self::Memory);
    fn reset(&mut self, gpu: Self::Gpu);
}

pub trait Coordinator: Clock + Group {
    type Context: Copy;
    type Buffer: Copy;
    fn globally_deferred(&self) -> bool;
    fn context(&self) -> Self::Context;
    /// Provider +370 set and +23B4 clear.
    fn first_route(&self) -> bool;
    /// Both +374 and +375 set.
    fn second_route(&self) -> bool;
    fn diagnostic(&mut self, site: u32);
    fn can_restore(&mut self) -> bool;
    fn restore(&mut self) -> NvStatus;
    fn fallback(&mut self);
    /// Queue 1400F6A70 with no payload and flags zero.
    fn queue(&mut self) -> NvStatus;
    fn allocate(&mut self, size: u32) -> Option<Self::Buffer>;
    fn prepare(&mut self, context: Self::Context, buffer: Option<Self::Buffer>, size: u32);
    fn free(&mut self, buffer: Option<Self::Buffer>);
    fn report(
        &mut self,
        gpu: Self::Gpu,
        incident: Incident,
        buffer: Option<Self::Buffer>,
        size: u32,
    );
}

const SIZE: u32 = 0x400;

// 1400F75A0, with a retained slot and interface. The signal and memory
// objects have to survive changes made by the phase-two callback.
fn alternate<C: Coordinator>(io: &mut C, gpu: C::Gpu) {
    let memory = io.memory(gpu);
    io.state(gpu).lost = true;
    let interface = io.interface(gpu);
    let signal = io.signal(interface);
    io.notify(interface, 2);
    if io.needs_signal(gpu) {
        if io.level() <= 2 {
            io.send(signal);
        } else {
            io.defer_signal(gpu);
        }
    }
    io.deactivate(interface);
    io.shutdown(gpu, memory);
    io.reset(gpu);
}

fn visit<C: Coordinator>(io: &mut C, gpu: C::Gpu, repair: bool, buffer: Option<C::Buffer>) {
    if !repair {
        if !io.state(gpu).silent {
            io.notify(io.interface(gpu), 0);
        }
    } else if io.repair(gpu) != NvStatus::OK {
        io.report(gpu, Incident::MemberFailed, buffer, SIZE);
        alternate(io, gpu);
    } else if !io.state(gpu).silent {
        let interface = io.interface(gpu);
        io.report(gpu, Incident::MemberReady, buffer, SIZE);
        io.notify(interface, 1);
    }
}

// Each pass independently snapshots the mask and samples the primary twice.
// The eligibility gate uses the whole non-primary mask, even for the last
// member. As in 14010DD70 a missing mapping ends this traversal.
fn pass<C: Coordinator>(io: &mut C, repair: bool, buffer: Option<C::Buffer>) {
    let group = io.group();
    let (mask, restore) = if group == 32 {
        (0, false)
    } else {
        let mask = io.members(group);
        let primary = io.primary();
        (mask & !1u32.wrapping_shl(io.instance(primary)), io.saved())
    };
    io.bracket(true);
    let mut gpu = if group == 32 {
        io.original()
    } else {
        let first = io.primary();
        io.set_group(false);
        first
    };
    let mut remaining = mask;
    loop {
        if mask == 0 || io.unrestricted(gpu) || io.a44(gpu) {
            visit(io, gpu, repair, buffer);
        }
        if remaining == 0 {
            break;
        }
        let Some(next) = io.lookup(remaining.trailing_zeros()) else {
            break;
        };
        remaining &= remaining - 1;
        gpu = next;
    }
    if restore {
        io.set_group(true);
    }
    io.bracket(false);
}

// 14011A3B0, 140119C80 and 140119A20 with flags 8 and duration 1,000,000.
// Early expiry bypasses both ordinary maintenance and timeout reporting.
struct Wait<'a, C> {
    io: &'a mut C,
    stopped: bool,
    limit: &'a TickLimit,
}

impl<C: Clock> Providers for Wait<'_, C> {
    fn stopped(&self) -> bool {
        self.stopped
    }
    fn auxiliary(&mut self, _: bool) {
        self.io.check_progress()
    }
    fn local(&mut self) -> NvStatus {
        self.limit.check(self.io.now_ns())
    }
    fn external(&mut self) -> NvStatus {
        self.io.timeout_status()
    }
    fn finish(&mut self) {
        self.io.maintain()
    }
    fn report(&mut self, site: u32) {
        self.io.expiry(site)
    }
}

fn poll(io: &mut impl Coordinator) -> bool {
    let slow = io.slow();
    let limit = TickLimit::start(io, 1_000_000, slow);
    let mut deadline = Deadline::new(8);
    loop {
        let stopped = io.blocked() || io.state(io.original()).pending;
        let last = deadline.check(
            0x304,
            &mut Wait {
                io,
                stopped,
                limit: &limit,
            },
        ) == NvStatus::TIMEOUT;
        let expected = io.expected();
        if io.probe() == expected {
            return true;
        }
        // 1400EF4F0(1) samples the level even for the final short stall.
        io.level();
        io.stall(1000);
        if last {
            return false;
        }
    }
}

fn preflight<C: Coordinator>(io: &mut C, context: C::Context) -> bool {
    let original = io.original();
    if io.state(original).pending {
        return true;
    }
    if io.can_restore() {
        let buffer = io.allocate(SIZE);
        io.prepare(context, buffer, SIZE);
        let restored = io.restore() == NvStatus::OK;
        if restored {
            io.report(original, Incident::Restored, buffer, SIZE);
        }
        io.free(buffer);
        if restored {
            io.diagnostic(0x2cc);
            return false;
        }
    } else {
        io.fallback();
    }
    if io.level() <= 1 {
        io.diagnostic(0x2f6);
        return true;
    }
    if !io.state(original).pending {
        io.state(original).pending = true;
        if io.queue() != NvStatus::OK {
            io.state(original).pending = false;
        }
        io.report(original, Incident::QueueAttempt, None, 0);
    }
    false
}

fn ineligible(io: &mut impl Coordinator) {
    let original = io.original();
    if io.state(original).escalate {
        io.diagnostic(0x36a);
        io.report(original, Incident::Escalate, None, SIZE);
        io.reset(original);
        io.state(original).pending = false;
        io.state(original).busy = false;
    } else {
        io.diagnostic(0x364);
        io.state(original).busy = false;
        io.report(original, Incident::Ineligible, None, SIZE);
    }
}

/// 1400F6E60 consumes the same state for both causes. The stock caller
/// ignores its constant return value and determines progress by reading.
impl<C: Coordinator> Recover for C {
    fn recover(&mut self, _cause: RecoveryCause) {
        let original = self.original();
        if self.state(original).busy {
            return;
        }
        if self.globally_deferred() {
            self.state(original).deferred = true;
            return;
        }
        let state = self.state(original);
        state.busy = true;
        if state.alternate {
            alternate(self, original);
            self.state(original).busy = false;
            return;
        }
        let context = self.context();
        let first = self.first_route();
        self.diagnostic(0x2af);
        if !self.second_route() && !first {
            return ineligible(self);
        }
        if !preflight(self, context) {
            self.state(original).busy = false;
            return;
        }

        let buffer = self.allocate(SIZE);
        if buffer.is_some() {
            self.prepare(context, buffer, SIZE);
        }
        if poll(self) {
            self.diagnostic(0x307);
            self.state(original).pending = false;
            self.report(original, Incident::Matched, buffer, SIZE);
        } else {
            let state = self.state(original);
            state.lost = true;
            let site = if state.silent { 0x31b } else { 0x31f };
            self.diagnostic(site);
            pass(self, false, buffer);
            pass(self, true, buffer);
            self.diagnostic(0x35d);
            self.state(original).pending = false;
        }
        self.state(original).busy = false;
        if buffer.is_some() {
            self.free(buffer);
        }
    }
}
