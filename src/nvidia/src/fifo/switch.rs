//! Selected GV100 PF channel-group expiry switch (_nv015986rm).
use super::{preempt, timeslice};
use crate::gpu::{bringup::ExecutedStatus, registers::RegisterIo};
use nv_win_abi::NvStatus;

pub struct Group {
    pub selection: timeslice::Selection,
    pub policy: u32,
    pub previous: u32,
    pub runlist: u8,
    pub expired: bool,
    unavailable: Option<NvStatus>,
}

impl Group {
    pub fn from_owner(
        selection: timeslice::Selection,
        policy: u32,
        previous: u32,
        runlist: u8,
        expired: bool,
    ) -> Self {
        Self {
            selection,
            policy,
            previous,
            runlist,
            expired,
            unavailable: None,
        }
    }

    pub fn unavailable(&self) -> Option<NvStatus> {
        self.unavailable
    }
}

pub struct HardwareState {
    pub preempt_before_load: bool,
    pub policy: preempt::Policy,
}

impl HardwareState {
    fn preempt_allowed(&self) -> bool {
        self.policy.blocked_917 == 0
            && self.policy.lost_or_disabled_918 == 0
            && self.policy.blocked_926 == 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Diagnostic {
    Selection(timeslice::Diagnostic),
    Outgoing(NvStatus),
    Preempt {
        before_load: bool,
        current: NvStatus,
    },
    Incoming(NvStatus),
}

/// Callbacks use the live TSG, runlist and member context references pinned by
/// the caller. Completed hardware failures are executed statuses. Transport
/// or ownership loss returns outer Err and requires owner recovery.
pub trait Operations: preempt::Services {
    /// The indexed live member contains a context reference. A proven empty
    /// slot is expected to return false. Unavailable storage must return Err.
    fn has_context(&mut self, member: u32) -> Result<bool, NvStatus>;
    fn begin_timeout(&mut self, interval: u32) -> Result<(), NvStatus>;
    fn unload(&mut self, io: &mut dyn RegisterIo, member: u32) -> Result<ExecutedStatus, NvStatus>;
    fn load(&mut self, io: &mut dyn RegisterIo, member: u32) -> Result<ExecutedStatus, NvStatus>;
    fn hardware_state(&mut self) -> HardwareState;
    fn incoming_allowed(&mut self) -> Result<bool, NvStatus>;
    fn switch_diagnostic(&mut self, event: Diagnostic);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Invoke the current group's rearm callback after the group lock drops.
    Rearm,
    Complete(ExecutedStatus),
}

fn member_at<'a>(
    index: u32,
    members: &'a mut [timeslice::Member],
    fallback: &'a mut timeslice::Member,
) -> Result<&'a mut timeslice::Member, NvStatus> {
    if index as usize == members.len() {
        return Ok(fallback);
    }
    members
        .get_mut(index as usize)
        .ok_or(NvStatus::INVALID_ARGUMENT)
}

fn issue_preempt(
    io: &mut impl RegisterIo,
    ops: &mut (impl Operations + ?Sized),
    runlist: u8,
    hardware: &HardwareState,
    current: NvStatus,
) -> Result<(), NvStatus> {
    // The original supplies issueOnly=1. There is no synchronous wait in
    // this path, even when the same runlist command is used elsewhere.
    let mut request = preempt::Request::new(runlist)?;
    if request.issue(io, &hardware.policy, ops)?.status() != NvStatus::OK {
        ops.switch_diagnostic(Diagnostic::Preempt {
            before_load: hardware.preempt_before_load,
            current,
        });
    }
    Ok(())
}

/// Caller holds the selected group lock when required by its GPU policy.
/// On outer error the owner retains the live group, timeout and MMIO state.
pub fn expire(
    io: &mut impl RegisterIo,
    ops: &mut (impl Operations + ?Sized),
    group: &mut Group,
    members: &mut [timeslice::Member],
    fallback: &mut timeslice::Member,
) -> Result<Outcome, NvStatus> {
    if let Some(status) = group.unavailable {
        return Err(status);
    }
    let outcome = expire_inner(io, ops, group, members, fallback);
    if let Err(status) = outcome {
        // Recover through the owning reset path before reusing a group after
        // an unavailable operation that may have changed hardware state.
        group.unavailable = Some(status);
    }
    outcome
}

fn expire_inner(
    io: &mut impl RegisterIo,
    ops: &mut (impl Operations + ?Sized),
    group: &mut Group,
    members: &mut [timeslice::Member],
    fallback: &mut timeslice::Member,
) -> Result<Outcome, NvStatus> {
    timeslice::select_member(
        group.policy,
        &mut group.selection,
        members,
        fallback,
        |event| {
            ops.switch_diagnostic(Diagnostic::Selection(event));
        },
    )?;
    group.expired = true;
    let selected = group.selection.current;
    let previous = group.previous;
    let selected_member = member_at(selected, members, fallback)?;

    // Selected fallback-entry/exit hooks _nv027773rm and _nv027806rm
    // return directly on GV100 PF. Selection still includes the extra slot.
    let switch = previous != selected || timeslice::member_requires_switch(selected_member);
    if !switch {
        return Ok(Outcome::Rearm);
    }

    if !ops.has_context(previous)? || !ops.has_context(selected)? {
        return Ok(Outcome::Complete(ExecutedStatus::completed(NvStatus::OK)));
    }

    ops.begin_timeout(group.selection.charge)?;
    let mut status = ops.unload(io, previous)?.status();
    if status != NvStatus::OK {
        ops.switch_diagnostic(Diagnostic::Outgoing(status));
    }
    let hardware = ops.hardware_state();
    if hardware.preempt_before_load && hardware.preempt_allowed() {
        issue_preempt(io, ops, group.runlist, &hardware, status)?;
    }
    let incoming_allowed = ops.incoming_allowed()?;
    if incoming_allowed || !ops.hardware_state().preempt_before_load {
        status = if selected_member.selected_flag {
            NvStatus::OK
        } else {
            ops.load(io, selected)?.status()
        };
        selected_member.force_switch = false;
        if status != NvStatus::OK {
            ops.switch_diagnostic(Diagnostic::Incoming(status));
        }
        let hardware = ops.hardware_state();
        if !hardware.preempt_before_load && hardware.preempt_allowed() {
            issue_preempt(io, ops, group.runlist, &hardware, status)?;
        }
    }
    Ok(Outcome::Complete(ExecutedStatus::completed(status)))
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod tests;
