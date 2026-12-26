//! 14197FA1A..FA34. Keep the CPU binding, token and member window
//! borrowed for the lifetime of this cold controller. No submission
//! or completion follows from the scheduling request alone.
use super::{Channel, Services};
use crate::{
    rmapi::memory::windows,
    scheduler::{
        bind,
        controller::{self, producer},
        schedule::Outcome,
    },
};

pub trait Tracking: Services {
    /// Synchronous DWORD store in the pinned channel's tracking area.
    fn store_credit(&mut self, address: u64, value: u32);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Ownership,
    Window,
    Layout(controller::Error),
    Binding(bind::Error),
    Submission(producer::Error),
}

/// The single-member ordinary controller borrows both owners. Quiesce
/// any external consumers before ending the borrow and retiring either.
#[must_use]
pub struct Controller<'a> {
    channel: &'a Channel,
    windows: &'a windows::Owner<'a>,
    producer: producer::Producer,
    outcome: Outcome,
}

impl Controller<'_> {
    pub fn state(&self) -> &controller::State {
        self.producer.state()
    }
    pub fn channel(&self) -> &Channel {
        self.channel
    }
    pub fn outcome(&self) -> Outcome {
        self.outcome
    }
    /// E4C840. Bind the two owned records on this ordinary CA6F
    /// channel. The provider dispatching the primary supplies mode 2.
    /// A pending submission keeps its program and both views pinned.
    #[inline(never)]
    pub fn bind(&mut self, mode: u32, io: &mut impl producer::Access) -> Result<(), Error> {
        let c = self.channel;
        let descriptor = bind::Channel {
            role: c.queue.role,
            descriptor_flags: c.queue.descriptor_flags,
            engine: c.config.ok_or(Error::Ownership)?.engine,
            flags: c.flags(),
            skip_compute_bind: false,
        };
        let bindings = c.children.bindings().ok_or(Error::Ownership)?;
        let program = descriptor
            .prepare(mode, bindings, None)
            .map_err(Error::Binding)?;
        self.producer.begin(program).map_err(Error::Submission)?;
        self.resume(io)
    }

    /// E4D120 for the ordinary independent channel. The GP ring,
    /// descriptor and reserve belong to this channel. The process
    /// owner supplies the matching padding alias and source mapping.
    pub fn address<'a>(
        &'a mut self,
        aliases: &'a crate::rmapi::memory::aliases::Channel,
        source: u64,
        ranges: &'a [crate::scheduler::staging::Range],
    ) -> Result<producer::Transfer<'a>, Error> {
        use crate::scheduler::staging::{Request, Route};
        let c = self.channel;
        if c.auxiliary.group.shared()
            || Route::select(c.flags(), self.windows.profile().flags_3b6c, None, 0)
                != Route::Address
        {
            return Err(Error::Ownership);
        }
        self.producer
            .address(Request {
                source,
                ranges,
                padding: aliases.padding[0],
                reserve: c.queue.slots,
                descriptor_flags: c.queue.descriptor_flags,
            })
            .map_err(Error::Submission)
    }

    pub fn pending(&self) -> bool {
        self.producer.pending()
    }

    pub fn resume(&mut self, io: &mut impl producer::Access) -> Result<(), Error> {
        self.producer.issue(io).map_err(Error::Submission)
    }

    /// Even a successful control cannot supply a missing register.
    pub fn doorbell_mapped(&self) -> bool {
        self.state().flags & 0x20 != 0
            && self.state().token != 0
            && self
                .windows
                .submission_window(0)
                .is_some_and(|base| self.state().doorbell == base + 0x90)
    }
}

impl Channel {
    /// After successful view setup, initialize the owned GP/PB once.
    /// Reinitialization would overwrite producer and tracking state.
    #[inline(never)]
    pub fn start_controller<'a>(
        &'a mut self,
        p: &mut impl Tracking,
        windows: &'a windows::Owner<'a>,
        options: u32,
        real_time: bool,
    ) -> Result<Controller<'a>, Error> {
        let q = &self.queue;
        let b = &q.buffer;
        let g = q.geometry.ok_or(Error::Ownership)?;
        if self.initialized
            || !self.cpu_bound()
            || q.requested_handle() != Some(self.handle)
            || self.children.bindings().is_none()
            || b.ring_cpu == 0
            || b.ring_gpu == 0
            || b.ring_cpu.checked_add(u64::from(g.tracking)) != Some(b.cpu)
            || b.ring_gpu.checked_add(u64::from(g.tracking)) != Some(b.gpu)
            || b.ring_cpu.checked_add(u64::from(g.logical)).is_none()
            || b.ring_gpu.checked_add(u64::from(g.logical)).is_none()
        {
            return Err(Error::Ownership);
        }
        let profile = windows.profile();
        let (base, inline) = if profile.bits & (1 << 43) != 0 {
            (
                windows.controller_base(0).ok_or(Error::Window)?,
                self.children.token_address().ok_or(Error::Ownership)?,
            )
        } else {
            (0, 0)
        };
        let source = controller::Source {
            userd: self.userd_cpu,
            entries: g.entries,
            gp_cpu: b.ring_cpu,
            gp_gpu: b.ring_gpu,
        };
        let config = controller::Config {
            profile,
            member: 0,
            inline,
            alternate: self.auxiliary.mapped,
            external: false,
            rows: q.rows,
            bytes: q.logical,
            tracking_cpu: b.cpu,
            tracking_gpu: b.gpu,
        };
        let mut state = controller::State::default();
        state
            .initialize(
                source,
                Some(config),
                |_, _| base,
                |address, value| p.store_credit(address, value),
            )
            .map_err(Error::Layout)?;
        self.initialized = true;
        let outcome = self
            .request_schedule(p, options, real_time)
            .ok_or(Error::Ownership)?;
        Ok(Controller {
            channel: self,
            windows,
            producer: producer::Producer::new(state),
            outcome,
        })
    }
}

impl crate::scheduler::staging::auxiliary::Channel for Controller<'_> {
    fn flags(&self) -> u32 {
        self.channel.flags()
    }
    fn descriptor_bit(&self, bit: u8) -> bool {
        self.channel.queue.descriptor_flags & (1u32 << bit) != 0
    }
    fn raw_limit(&self) -> u32 {
        self.channel.queue.geometry.map_or(0, |g| g.limit)
    }
}
