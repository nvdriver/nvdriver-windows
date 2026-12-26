//! GV100 FIFO LPWR failure fallback. The caller owns the PMU queue, live
//! engine state, timeout, and the original lock/context transition.
use crate::gpu::bringup::ExecutedStatus;
use core::num::NonZeroU32;
use nv_win_abi::NvStatus;

const TIMEOUT: NvStatus = NvStatus(0x65);

#[derive(Default)]
pub struct Engine {
    pub ready_e9: bool,
    pub count_104: i32,
    pub requests_108: u32,
    pub firmware_state_10c: u32,
    pub count_110: i32,
    pub requests_114: u32,
    pub pending_118: bool,
    pub hold_reasons_154: u32,
    unavailable: Option<NvStatus>,
}

impl Engine {
    pub fn unavailable(&self) -> Option<NvStatus> {
        self.unavailable
    }
}

#[derive(Clone, Copy)]
pub struct Prepared {
    pub status: ExecutedStatus,
    pub restore_context: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Diagnostic {
    WaitTimeout,
    ReleaseWithoutHold { alternate: bool },
}

pub trait Operations {
    fn engine_enabled(&mut self, engine: u8) -> Result<bool, NvStatus>;
    fn alternate_mode(&mut self) -> Result<bool, NvStatus>;
    /// Actual availability/ownership gates shared by the acquire and release
    /// children. Return false for the original executed GPU-state early exit.
    fn admitted(&mut self) -> Result<bool, NvStatus>;
    fn prepare_disallow(&mut self, engine: u8) -> Result<Prepared, NvStatus>;
    fn restore_context(&mut self) -> Result<(), NvStatus>;
    fn post_disallow(&mut self, packet: &[u8; 0x14]) -> Result<ExecutedStatus, NvStatus>;
    fn begin_wait(&mut self) -> Result<NonZeroU32, NvStatus>;
    /// Process the actual queue and update the actual engine acknowledgment
    /// state from firmware before returning. A synthetic ack is invalid.
    fn service_messages(&mut self, engine: u8, state: &mut u32) -> Result<(), NvStatus>;
    fn check_wait(&mut self, line: u32) -> Result<ExecutedStatus, NvStatus>;
    fn disallow_alternate(&mut self, engine: u8) -> Result<ExecutedStatus, NvStatus>;
    /// Apply the _nv042906rm register-watch side effect when no reason was
    /// held before and the actual watcher enable flag is set.
    fn first_hold(&mut self, engine: u8) -> Result<(), NvStatus>;
    fn flush_deferred_event(&mut self) -> Result<(), NvStatus>;
    fn allow_hal(&mut self, engine: u8) -> Result<ExecutedStatus, NvStatus>;
    fn diagnostic(&mut self, event: Diagnostic);
}

/// Initial request passed to the original command transport. That transport
/// owns any subsequent header edits, queue publication and reply dispatch.
pub fn disallow_packet(engine: u8) -> [u8; 0x14] {
    let mut packet = [0; 0x14];
    packet[0] = 2;
    packet[1] = 3;
    packet[2] = 5;
    packet[0x10] = engine;
    packet
}

/// Original _nv042848rm checks the enabled mask again after disallow. Outer
/// errors leave state owned and require recovery before repeating a command.
pub fn disable(
    state: &mut Engine,
    engine: u8,
    ops: &mut (impl Operations + ?Sized),
) -> Result<(), NvStatus> {
    if let Some(status) = state.unavailable {
        return Err(status);
    }
    if engine >= 21 || !ops.engine_enabled(engine)? {
        return Ok(());
    }
    let result = transition(state, engine, ops);
    if let Err(status) = result {
        state.unavailable = Some(status);
    }
    result
}

fn transition(
    state: &mut Engine,
    engine: u8,
    ops: &mut (impl Operations + ?Sized),
) -> Result<(), NvStatus> {
    let alternate = ops.alternate_mode()?;
    if ops.admitted()? {
        disallow(state, engine, alternate, ops)?;
    }
    if ops.engine_enabled(engine)? {
        let alternate = ops.alternate_mode()?;
        if ops.admitted()? {
            let (count, requests) = if alternate {
                (&mut state.count_110, &mut state.requests_114)
            } else {
                (&mut state.count_104, &mut state.requests_108)
            };
            if *count < 1 {
                ops.diagnostic(Diagnostic::ReleaseWithoutHold { alternate });
            } else {
                *count -= 1;
            }
            if *count == 0 {
                *requests &= !1;
            }
            // _nv042848rm ignores the executed result of its allow child.
            ops.allow_hal(engine)?;
        }
    }
    Ok(())
}

fn disallow(
    state: &mut Engine,
    engine: u8,
    alternate: bool,
    ops: &mut (impl Operations + ?Sized),
) -> Result<(), NvStatus> {
    let requests = if alternate {
        state.requests_114
    } else {
        state.requests_108
    };
    if state.ready_e9 && requests == 0 {
        let prepared = ops.prepare_disallow(engine)?;
        let result = if prepared.status.status() == NvStatus::OK {
            first_disallow(state, engine, alternate, ops)
        } else {
            Ok(())
        };
        let restored = if prepared.restore_context {
            ops.restore_context()
        } else {
            Ok(())
        };
        result?;
        restored?;
    }
    ops.flush_deferred_event()?;
    if alternate {
        state.count_110 = state.count_110.wrapping_add(1);
        state.requests_114 |= 1;
    } else {
        state.count_104 = state.count_104.wrapping_add(1);
        state.requests_108 |= 1;
    }
    Ok(())
}

fn first_disallow(
    state: &mut Engine,
    engine: u8,
    alternate: bool,
    ops: &mut (impl Operations + ?Sized),
) -> Result<(), NvStatus> {
    if alternate {
        ops.disallow_alternate(engine)?;
        record_reason(state, engine, 2, ops)?;
        state.pending_118 = true;
    } else if state.firmware_state_10c != 2 {
        if state.firmware_state_10c == 0 {
            if ops.post_disallow(&disallow_packet(engine))?.status() != NvStatus::OK {
                return Ok(());
            }
            state.firmware_state_10c = 1;
        }
        if state.firmware_state_10c != 1 || wait_for_disallow(state, engine, ops)? {
            record_reason(state, engine, 1, ops)?;
        }
    }
    Ok(())
}

fn record_reason(
    state: &mut Engine,
    engine: u8,
    reason: u32,
    ops: &mut (impl Operations + ?Sized),
) -> Result<(), NvStatus> {
    if state.hold_reasons_154 == 0 {
        ops.first_hold(engine)?;
    }
    state.hold_reasons_154 |= reason;
    Ok(())
}

fn wait_for_disallow(
    state: &mut Engine,
    engine: u8,
    ops: &mut (impl Operations + ?Sized),
) -> Result<bool, NvStatus> {
    let bound = ops.begin_wait()?;
    for _ in 0..bound.get() {
        if state.firmware_state_10c == 2 {
            return Ok(true);
        }
        ops.service_messages(engine, &mut state.firmware_state_10c)?;
        // The original checks elapsed time even if message service just acked.
        if ops.check_wait(0x950)?.status() == TIMEOUT {
            ops.diagnostic(Diagnostic::WaitTimeout);
            return Ok(false);
        }
    }
    if state.firmware_state_10c == 2 {
        return Ok(true);
    }
    Err(TIMEOUT)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
