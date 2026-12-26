//! Physical channel virtual +10, 14197F960 through primary controller setup.
//! The owner pins the adapter tables through the membership test.
//! Queue publication alone never sets the outer wrapper's ready bit.
use super::{children, submission, token, userd, Access, Auxiliary, Channel, Config};
use crate::{
    rmapi::memory::{
        aliases::{
            buffer::{Membership, Route},
            queue::{self, Queue, Storage},
            Adapter,
        },
        windows, Policy,
    },
    scheduler::matrix::{Fields, MEMBERS},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub member: bool,
    pub bypass: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Members,
    Token(token::Failure),
    Queue(queue::Error),
}

impl Fields {
    /// DFFFC0 visits the four identity comparisons per physical member.
    /// The descriptor and H.48 decide whether a miss promotes this channel.
    pub fn activation(
        &mut self,
        policy: Policy,
        members: &[Membership],
        descriptor: u32,
        engine: u32,
    ) -> Result<Decision, Error> {
        if members.len() > MEMBERS {
            return Err(Error::Members);
        }
        let member = members.iter().any(|row| row.contains(policy));
        let promote = if self.flags & 1 != 0 {
            descriptor & 0x4000 == 0
        } else {
            self.flags & 0x400 != 0
        };
        if !member && promote {
            self.flags |= 0x40;
        }
        let bypass = descriptor & 0x0208_0000 != 0 && self.flags & 0x0100_0000 != 0 || engine == 0;
        Ok(Decision { member, bypass })
    }
}

/// The group and the optional token belong to the channel even when
/// queue creation fails. They are transferred to Channel::new together.
pub struct Activation<'a> {
    pub fields: &'a mut Fields,
    pub auxiliary: &'a mut Auxiliary,
    pub members: &'a [Membership],
    pub engine: u32,
}

impl Activation<'_> {
    /// Ordinary single-client BDC80 followed by E49D70 storage. Both
    /// bypasses precede acquisition. On error retire any returned Queue
    /// before withdrawing the token. No automatic retry or rollback here.
    #[inline(never)]
    pub fn prepare(
        self,
        mut request: queue::Request,
        adapter: &Adapter,
        route: Route<'_>,
        tokens: &mut impl token::Provider,
        storage: &mut impl Storage,
    ) -> (Option<Queue>, Result<Decision, Error>) {
        let decision = match self.fields.activation(
            adapter.policy,
            self.members,
            request.sizing.descriptor_flags,
            self.engine,
        ) {
            Ok(decision) if !decision.bypass => decision,
            other => return (None, other),
        };
        if let Err(error) =
            self.auxiliary
                .bind_token(tokens, adapter, core::slice::from_ref(&request.channel))
        {
            return (None, Err(Error::Token(error)));
        }
        request.sizing = self.fields.queue_sizing(request.sizing);
        let (queue, result) = request.prepare(storage, adapter, route);
        (Some(queue), result.map(|()| decision).map_err(Error::Queue))
    }
}

/// The ordinary role 1D primary, with descriptor bit 9 suppressing
/// notification allocation. The class descriptor is H.234, independent
/// of the queue's D.168 reserve.
pub struct Primary {
    pub class: Config,
    pub children: children::Setup,
    pub options: u32,
    pub real_time: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    Class(super::Error),
    Views(children::Error),
    Controller(submission::Error),
}

impl Channel {
    /// 14197F9DC..FA34 after successful storage partitioning. This
    /// single-member path owns every intermediate stage even on error.
    /// The controller borrows the channel and its mapped register window.
    #[inline(never)]
    pub fn open_primary<'a>(
        &'a mut self,
        indices: &mut impl Access,
        p: &mut (impl children::Provider + submission::Tracking),
        mut member: Option<&mut userd::Member<'_>>,
        windows: &'a windows::Owner<'a>,
        setup: Primary,
    ) -> Result<submission::Controller<'a>, OpenError> {
        if self.queue.descriptor_flags & 0x200 == 0
            || self.queue.descriptor_flags & 0x0208_0000 != 0
            || setup.class.engine == 0
            || member.as_ref().is_some_and(|m| m.ordinal != 0)
        {
            return Err(OpenError::Class(super::Error::Ownership));
        }
        self.reserve_and_activate(indices, p, member.as_deref_mut(), setup.class)
            .map_err(OpenError::Class)?;
        self.bind_primary_views(p, setup.children, member.as_deref(), setup.class.userd)
            .map_err(OpenError::Views)?;
        self.start_controller(p, windows, setup.options, setup.real_time)
            .map_err(OpenError::Controller)
    }
}
