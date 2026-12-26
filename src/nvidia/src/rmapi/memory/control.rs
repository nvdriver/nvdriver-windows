//! Synchronous private control with internal (2,1) execution context.
//! 140E33F10 and 140E341C0 for commands outside the transition allowlist.
use super::{context, put, NvStatus};
use crate::{rmapi::process::transport::transition, scheduler::schedule::Dispatch};

pub enum Event<'a> {
    Request {
        packet: &'a mut [u8; 32],
        context: &'a [u8; 40],
        parameters: &'a mut [u8],
    },
    Diagnostic {
        status: NvStatus,
        level: u32,
    },
    Report {
        command: u32,
        status: NvStatus,
    },
}

/// Caller pins parameters, handles and target through the last report.
/// Only use for commands with the ordinary status and transition rules.
#[inline(never)]
pub(in crate::rmapi) fn issue(
    state: (u8, u8),
    client: u32,
    target: u32,
    command: u32,
    parameters: &mut [u8],
    mut send: impl FnMut(Event<'_>) -> NvStatus,
) -> Dispatch {
    if transition(state) {
        return Dispatch::Blocked;
    }
    let mut b = [0; 32];
    put(&mut b, 0, client);
    put(&mut b, 4, target);
    put(&mut b, 8, command);
    b[16..24].copy_from_slice(&(parameters.as_ptr() as usize as u64).to_le_bytes());
    put(&mut b, 24, parameters.len() as u32);
    put(&mut b, 28, NvStatus::NOT_SUPPORTED.0);
    let status = send(Event::Request {
        packet: &mut b,
        context: &context(0),
        parameters,
    });
    if status != NvStatus::OK {
        let level = if status == NvStatus::NOT_SUPPORTED {
            4
        } else {
            1
        };
        send(Event::Diagnostic { status, level });
        send(Event::Report { command, status });
    }
    Dispatch::Returned(status)
}
