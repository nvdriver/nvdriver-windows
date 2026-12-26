//! 140E4A7C0 and 140E4B3E0. The CPU PUT view is a separate stage
//! from USERD registration. A fallback maps the channel object itself.
use super::{put, transition, userd, Call, Channel, Error, NvStatus, Services};
use crate::rmapi::memory::mapping;

use crate::scheduler::schedule::{
    Context, Dispatch, Group, GroupOutcome, Observer, Outcome, Schedule,
};

struct Private<'a, P> {
    channel: &'a Channel,
    provider: &'a mut P,
}

impl<P: Services> Observer for Private<'_, P> {
    fn diagnostic(&mut self) {
        self.provider.channel(self.channel, Call::Diagnostic);
    }
    fn report(&mut self, category: u32, reason: u32, argument: Option<u32>) {
        self.provider.channel(
            self.channel,
            Call::Report {
                category,
                reason,
                argument,
            },
        );
    }
    fn request(&mut self, target: u32, command: u32, params: &mut [u8]) -> Dispatch {
        self.channel
            .dispatch(self.provider, target, command, params)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Phase {
    New,
    Bound,
    Retired,
}

impl Channel {
    pub fn userd_cpu(&self) -> u64 {
        self.userd_cpu
    }

    /// Admission requires a usable view even when the configuration
    /// helper returned success after a diagnostic.
    pub fn cpu_bound(&self) -> bool {
        self.cpu == Phase::Bound && self.userd_cpu != 0 && self.identified() && !self.withdrawn
    }

    /// 141982310, after controller initialization. An absent result
    /// means there is no live CPU binding. Retain the provider's replies
    /// independently of channel ownership and scheduler progress.
    #[inline(never)]
    pub(super) fn request_schedule(
        &self,
        p: &mut impl Services,
        options: u32,
        real_time: bool,
    ) -> Option<Outcome> {
        if !self.initialized
            || !self.cpu_bound()
            || self.queue.requested_handle() != Some(self.handle)
        {
            return None;
        }
        let request = Schedule {
            channel: self.handle,
            group: self.auxiliary.parent,
            flags: self.flags(),
            descriptor: self.queue.descriptor_flags,
            options,
        };
        let context = Context {
            role: self.queue.role,
            id: self.id,
            real_time,
        };
        Some(request.observe(
            context,
            &mut Private {
                channel: self,
                provider: p,
            },
        ))
    }

    pub(super) fn control(
        &self,
        p: &mut impl Services,
        target: u32,
        command: u32,
        params: &mut [u8],
    ) -> bool {
        self.dispatch(p, target, command, params).accepted()
    }

    /// 140E341C0, internal non-whitelisted commands on a single client.
    /// The request and parameter buffer stay pinned through dispatch.
    #[inline(never)]
    fn dispatch(
        &self,
        p: &mut impl Services,
        target: u32,
        command: u32,
        params: &mut [u8],
    ) -> Dispatch {
        use crate::rmapi::memory::control::{issue, Event};
        issue(
            p.state(),
            self.queue.source.channel.client,
            target,
            command,
            params,
            |e| {
                let call = match e {
                    Event::Request {
                        packet,
                        context,
                        parameters,
                    } => Call::Control {
                        packet,
                        context,
                        parameters,
                    },
                    Event::Diagnostic { status, level } => {
                        Call::ControlDiagnostic { status, level }
                    }
                    Event::Report { command, status } => Call::ControlReport { command, status },
                };
                p.channel(self, call)
            },
        )
    }

    /// The caller pins the selected owner and member. The group index
    /// is H.12C, independent of both H.C and H.990. Only the ordinary
    /// role 1D case without the special descriptor bits is covered here.
    #[inline(never)]
    pub fn bind_cpu(
        &mut self,
        p: &mut impl Services,
        member: Option<&userd::Member<'_>>,
        cap64: bool,
        group_index: i32,
    ) -> Result<(), Error> {
        if self.withdrawn
            || !self.auxiliary.group.matches_index(group_index)
            || self.cpu != Phase::New
            || !self.identified()
            || self.queue.requested_handle() != Some(self.handle)
            || self.queue.role != 0x1d
            || self.queue.class != 0xca6f
        {
            return Err(Error::Ownership);
        }
        let slot = self.registration.slot;
        if slot.is_some() && !cap64 {
            p.channel(self, Call::Diagnostic);
        }
        if let (Some(i), Some(m)) = (slot, member) {
            if !cap64 {
                p.channel(self, Call::Diagnostic);
            }
            self.userd_cpu = match m.address(i) {
                Some(cpu) => cpu,
                None => {
                    p.channel(self, Call::Diagnostic);
                    0
                }
            };
        } else {
            if transition(p.state()) {
                return Err(Error::Blocked);
            }
            let mut b = mapping::cpu_packet(self.queue.source.channel, self.handle, 0);
            put(&mut b, 44, 0x20000);
            let status = p.channel(self, Call::CpuMap(&mut b));
            self.userd_cpu = mapping::address(&b, 32, status);
            if status != NvStatus::OK {
                return Err(Error::CpuMap(status));
            }
        }
        self.cpu = Phase::Bound;
        // 14197F760. A failed policy request produces a diagnostic
        // but does not undo the CPU view or fail the enclosing stage.
        let result = Group {
            handle: self.auxiliary.parent,
            index: group_index,
        }
        .issue(
            4000,
            &mut Private {
                channel: self,
                provider: p,
            },
        );
        if matches!(result,GroupOutcome::Requested(reply) if !reply.accepted()) {
            p.channel(self, Call::Diagnostic);
        }
        Ok(())
    }

    /// A context can target the group again after its primary has been
    /// published. Keep the selected channel pinned during the control.
    pub fn with_group<R>(
        &self,
        p: &mut impl Services,
        index: i32,
        operation: impl FnOnce(Group, &mut dyn Observer) -> R,
    ) -> Option<R> {
        if !self.initialized
            || !self.cpu_bound()
            || self.queue.requested_handle() != Some(self.handle)
            || !self.auxiliary.group.matches_index(index)
        {
            return None;
        }
        let group = Group {
            handle: self.auxiliary.parent,
            index,
        };
        Some(operation(
            group,
            &mut Private {
                channel: self,
                provider: p,
            },
        ))
    }

    /// Reevaluate availability after worker quiescence, before the
    /// adapter synchronization callback and channel withdrawal. A
    /// managed view survives here and is retired with the reservation.
    #[inline(never)]
    pub fn withdraw_cpu(
        &mut self,
        p: &mut impl Services,
        member: Option<&userd::Member<'_>>,
        cap64: bool,
    ) {
        if self.cpu == Phase::Retired || self.withdrawn {
            return;
        }
        if self.registration.slot.is_some() && !cap64 {
            p.channel(self, Call::Diagnostic);
        }
        if (self.registration.slot.is_none() || member.is_none()) && self.userd_cpu != 0 {
            let mut b =
                mapping::cpu_unmap_packet(self.queue.source.channel, self.handle, self.userd_cpu);
            let active = p.state().0 != 0;
            p.channel(self, Call::CpuUnmap(&mut b, active));
            self.userd_cpu = 0;
        }
        self.cpu = Phase::Retired;
    }
}
