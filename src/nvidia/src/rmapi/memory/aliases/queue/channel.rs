//! 140E4A2F9 and 1418DA520. Single-member ordinary role 1D. The
//! requested handle, class output, and channel-list result are distinct.
use super::super::userd;
use super::{free_packet, transition, Access, Directory, NvStatus, Queue, Storage};
use crate::rmapi::channel::list;
use crate::rmapi::memory::{allocation_object, class_packet, context, put, word};

pub mod activation;
pub mod children;
mod cpu;
pub mod group;
pub mod notifications;
pub mod submission;
pub mod token;

#[derive(Debug, Default)]
pub struct Auxiliary {
    pub parent: u32,
    pub group: group::Binding,
    pub children: [u32; 17],
    pub notification: u32,
    pub memory: u32,
    pub cpu: u64,
    pub mapped: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub va_space: u32,
    pub engine: u32,
    pub descriptor: u32,
    pub member_mask: bool,
    pub adapter_client: u32,
    pub dma: u32,
    pub userd: bool,
    pub object: u64,
    pub kind: u32,
    pub version: u32,
}

#[derive(Debug)]
#[must_use]
pub struct Channel {
    queue: Queue,
    pub auxiliary: Auxiliary,
    pub registration: userd::Registration,
    pub handle: u32,
    pub class_output: u32,
    pub id: u32,
    config: Option<Config>,
    children: children::Children,
    notifications: notifications::Owner,
    userd_cpu: u64,
    cpu: cpu::Phase,
    started: bool,
    initialized: bool,
    withdrawn: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Scratch {
    Descriptors,
    Parameters,
}
impl Scratch {
    pub fn size(self) -> usize {
        match self {
            Self::Descriptors => 80,
            Self::Parameters => 376,
        }
    }
    pub fn tag(self) -> u32 {
        match self {
            Self::Descriptors => 0x4757_764e,
            Self::Parameters => 0x434c_764e,
        }
    }
}

pub enum Call<'a> {
    /// 141960C60. The provider must consume the parameter reference
    /// synchronously, before the scratch record can be released.
    Create {
        packet: &'a mut [u8; 48],
        context: &'a [u8; 40],
        parameters: &'a mut [u8; 376],
    },
    /// 140E34740. The two internal pointers address a single handle
    /// and a separate output word. This is a private RM call.
    Lookup {
        packet: &'a mut [u8; 32],
        context: &'a [u8; 40],
        parameters: &'a [u8; 24],
        output: &'a mut u32,
    },
    CpuMap(&'a mut [u8; 48]),
    CpuUnmap(&'a mut [u8; 32], bool),
    /// Synchronous single-client E34740. A mutable result is only
    /// available during this call. Return the service's final status.
    Control {
        packet: &'a mut [u8; 32],
        context: &'a [u8; 40],
        parameters: &'a mut [u8],
    },
    ControlDiagnostic {
        status: NvStatus,
        level: u32,
    },
    ControlReport {
        command: u32,
        status: NvStatus,
    },
    Free(&'a mut [u8; 16]),
    Diagnostic,
    ControlFailure(NvStatus),
    MissingChannel,
    Report {
        category: u32,
        reason: u32,
        argument: Option<u32>,
    },
}

/// Scratch lives in resident pool storage. The block's data address
/// must stay fixed across moves of the provider's owning token.
pub trait Services: userd::Provider {
    type Block: AsMut<[u8]>;
    /// Return the pinned local Device directory if this provider owns
    /// its CPU channel resources. Otherwise use the private RM transport.
    fn directory(&mut self, _client: u32, _device: u32) -> Option<&mut dyn list::Directory> {
        None
    }
    fn allocate(&mut self, channel: &Channel, kind: Scratch) -> Option<Self::Block>;
    fn discard(&mut self, channel: &Channel, kind: Scratch, block: Self::Block);
    fn channel(&mut self, channel: &Channel, op: Call<'_>) -> NvStatus;
}
#[derive(PartialEq, Eq, Debug)]
pub enum Error {
    Ownership,
    Index,
    Scratch,
    Registration,
    Blocked,
    Class(NvStatus),
    Identity,
    CpuMap(NvStatus),
}

fn pointer<T>(b: &mut [u8], off: usize, value: &T) {
    b[off..off + 8].copy_from_slice(&(core::ptr::from_ref(value) as usize as u64).to_le_bytes());
}

impl Config {
    fn class_object(self, channel: &Channel, p: &mut impl Services) -> u64 {
        allocation_object(self.object, self.kind, self.version, || {
            p.channel(channel, Call::Diagnostic);
            self.version
        })
    }
}
impl Channel {
    pub fn new(queue: Queue, auxiliary: Auxiliary) -> Self {
        Self {
            queue,
            auxiliary,
            registration: userd::Registration::default(),
            handle: 0,
            class_output: 0,
            id: u32::MAX,
            config: None,
            children: children::Children::default(),
            notifications: notifications::Owner::default(),
            userd_cpu: 0,
            cpu: cpu::Phase::New,
            started: false,
            initialized: false,
            withdrawn: false,
        }
    }
    pub fn queue(&self) -> &Queue {
        &self.queue
    }
    pub fn flags(&self) -> u32 {
        self.queue.source.flags
    }
    pub fn identified(&self) -> bool {
        self.handle != 0 && self.id != u32::MAX
    }
    fn report(&self, p: &mut impl Services, reason: u32, arg: Option<u32>) {
        p.channel(self, Call::Diagnostic);
        for category in [0x40c1233e, 0x38c1233e] {
            if matches!(reason, 0x5941000 | 0xc51000)
                && self.flags() & 2 != 0
                && self.id == u32::MAX
            {
                p.channel(self, Call::Diagnostic);
            }
            p.channel(
                self,
                Call::Report {
                    category,
                    reason,
                    argument: arg,
                },
            );
        }
    }
    fn ready_for_class(&self) -> bool {
        !self.started
            && !self.withdrawn
            && self.queue.role == 0x1d
            && self.queue.class == 0xca6f
            && self.flags() & 0x4000 == 0
            && self.auxiliary.group.compatible(self.queue.source.channel)
            && self.queue.source.channel.device != 0
    }

    /// 140E4A2C7. Enter from partitioned storage. On this role E4ABD0
    /// passes unconditionally. Drop the adapter lock before calling RM.
    /// Even on failure the owner must withdraw and finish this channel.
    #[inline(never)]
    pub fn reserve_and_activate(
        &mut self,
        indices: &mut impl Access,
        p: &mut impl Services,
        owner: Option<&mut userd::Member<'_>>,
        cfg: Config,
    ) -> Result<(), Error> {
        if !self.ready_for_class()
            || self.queue.index.is_some()
            || self.queue.geometry.is_none()
            || self.queue.handle() == 0
        {
            return Err(Error::Ownership);
        }
        self.started = true;
        self.queue.reserve(indices).ok_or(Error::Index)?;
        self.allocate_class(p, owner, cfg)
    }

    /// Resume after a separate adapter reservation. Keep ownership of
    /// both the index and any published handle through a failed lookup.
    #[inline(never)]
    pub fn activate(
        &mut self,
        p: &mut impl Services,
        owner: Option<&mut userd::Member<'_>>,
        cfg: Config,
    ) -> Result<(), Error> {
        if !self.ready_for_class() || self.queue.index.is_none() {
            return Err(Error::Ownership);
        }
        self.started = true;
        self.allocate_class(p, owner, cfg)
    }

    #[inline(never)]
    fn allocate_class(
        &mut self,
        p: &mut impl Services,
        owner: Option<&mut userd::Member<'_>>,
        cfg: Config,
    ) -> Result<(), Error> {
        let handle = self.queue.requested_handle().ok_or(Error::Ownership)?;
        let Some(mut descriptors) = p.allocate(self, Scratch::Descriptors) else {
            self.report(p, 0xa7e0000, None);
            return Err(Error::Scratch);
        };
        let Some(mut block) = p.allocate(self, Scratch::Parameters) else {
            self.report(p, 0xa8e1000, Some(376));
            p.discard(self, Scratch::Descriptors, descriptors);
            return Err(Error::Scratch);
        };
        let result = match (
            descriptors.as_mut().get_mut(..80),
            block.as_mut().get_mut(..376),
        ) {
            (Some(d), Some(b)) => {
                let params: &mut [u8; 376] = b.try_into().unwrap();
                pointer(d, 0, params);
                put(d, 8, Scratch::Parameters.tag());
                self.construct(p, owner, cfg, handle, params)
            }
            _ => Err(Error::Scratch),
        };
        p.discard(self, Scratch::Parameters, block);
        p.discard(self, Scratch::Descriptors, descriptors);
        result
    }

    #[inline(never)]
    fn construct(
        &mut self,
        p: &mut impl Services,
        owner: Option<&mut userd::Member<'_>>,
        cfg: Config,
        h: u32,
        b: &mut [u8; 376],
    ) -> Result<(), Error> {
        let source = self.queue.source;
        let geometry = self.queue.geometry.ok_or(Error::Ownership)?;
        b.fill(0);
        put(b, 0, self.auxiliary.notification);
        put(b, 4, cfg.va_space);
        b[8..16].copy_from_slice(&self.queue.buffer.ring_gpu.to_le_bytes());
        put(b, 16, geometry.entries);
        put(
            b,
            20,
            ((source.flags & 0x100000) << 5) | ((source.flags & 128) << 24),
        );
        put(b, 0x170, cfg.descriptor);
        put(b, 0x88, cfg.engine);
        let req = userd::Request {
            enabled: cfg.userd,
            flags: source.flags,
            channel: source.channel,
            adapter_client: cfg.adapter_client,
            dma: cfg.dma,
        };
        let offset = self.registration.attach(p, owner, req);
        if cfg.userd && offset.is_none() {
            self.report(p, 0x5941000, Some(self.id));
            return Err(Error::Registration);
        }
        put(b, 0x24, self.registration.handle);
        put(b, 0x48, offset.unwrap_or(0));
        if cfg.member_mask {
            put(b, 0x90, 1);
        }
        if transition(p.state()) {
            return Err(Error::Blocked);
        }
        let object = cfg.class_object(self, p);
        let mut packet = class_packet(
            source.channel.client,
            self.parent(),
            h,
            self.queue.class,
            Some(b),
        );
        let st = p.channel(
            self,
            Call::Create {
                packet: &mut packet,
                context: &context(object),
                parameters: b,
            },
        );
        if st != NvStatus::OK {
            p.channel(self, Call::Diagnostic);
            return Err(Error::Class(st));
        }
        self.class_output = word(b, 0x8c);
        self.handle = h;
        self.config = Some(cfg);
        self.lookup(p);
        if self.id == u32::MAX {
            if self.flags() & 2 != 0 {
                p.channel(self, Call::Diagnostic);
            }
            return Err(Error::Identity);
        }
        if self.flags() & 128 != 0 {
            self.queue.source.flags &= !32;
        }
        Ok(())
    }

    #[inline(never)]
    fn lookup(&mut self, p: &mut impl Services) {
        if transition(p.state()) {
            return;
        }
        let source = self.queue.source.channel;
        let mut out = u32::MAX;
        let status = match p.directory(source.client, source.device) {
            Some(directory) => list::query(
                directory,
                1,
                core::slice::from_ref(&self.handle),
                core::slice::from_mut(&mut out),
            ),
            None => self.transport_lookup(p, &mut out),
        };
        if status == NvStatus::OK {
            self.id = out;
        } else {
            p.channel(self, Call::ControlFailure(status));
        }
    }

    #[inline(never)]
    fn transport_lookup(&self, p: &mut impl Services, out: &mut u32) -> NvStatus {
        let source = self.queue.source.channel;
        let mut params = [0; 24];
        put(&mut params, 0, 1);
        pointer(&mut params, 8, &self.handle);
        pointer(&mut params, 16, out);
        let mut b = [0; 32];
        put(&mut b, 0, source.client);
        put(&mut b, 4, source.device);
        put(&mut b, 8, list::COMMAND);
        pointer(&mut b, 16, &params);
        put(&mut b, 24, 24);
        put(&mut b, 28, NvStatus::NOT_SUPPORTED.0);
        p.channel(
            self,
            Call::Lookup {
                packet: &mut b,
                context: &context(0),
                parameters: &params,
                output: out,
            },
        )
    }
    fn parent(&self) -> u32 {
        let parent = self.auxiliary.parent;
        if parent == 0 {
            self.queue.source.channel.device
        } else {
            parent
        }
    }

    fn free(&self, p: &mut impl Services, parent: u32, handle: u32) {
        let mut b = free_packet(self.queue.source.channel.client, parent, handle);
        if p.channel(self, Call::Free(&mut b)) != NvStatus::OK {
            p.channel(self, Call::Diagnostic);
        }
    }
    /// 140E4B535 after channel quiescence, optional CPU withdrawal and
    /// the adapter's synchronized virtual call. Unlinked role 1D only.
    pub fn withdraw(&mut self, p: &mut impl Services, member_index: i32, suppress_missing: bool) {
        if self.withdrawn
            || self.cpu == cpu::Phase::Bound
            || self.children.published() != 0
            || self.notifications.occupied()
        {
            return;
        }
        self.withdrawn = true;
        if self.handle != 0 {
            self.free(p, self.parent(), self.handle);
            self.handle = 0;
        } else if self.flags() & 1 == 0 && self.auxiliary.parent != 0 && !suppress_missing {
            p.channel(self, Call::MissingChannel);
        }
        group::retire(
            self,
            member_index,
            self.queue.source.channel,
            |c| &mut c.auxiliary,
            |c, client, parent, h| {
                let mut b = free_packet(client, parent, h);
                if p.channel(c, Call::Free(&mut b)) != NvStatus::OK {
                    p.channel(c, Call::Diagnostic);
                }
            },
        );
    }

    /// 140E4B786. After withdrawal, including on a failed lookup.
    /// Keep the adapter index and storage pinned if owner release
    /// needs another attempt.
    #[must_use]
    #[inline(never)]
    pub fn finish(
        &mut self,
        p: &mut impl Services,
        owner: Option<&mut userd::Member<'_>>,
        storage: &mut impl Storage,
        directory: Option<&mut Directory>,
        indices: &mut impl Access,
    ) -> bool {
        let client = self.queue.source.channel;
        if !self.withdrawn || self.handle != 0 || !self.registration.retire(p, owner, client) {
            return false;
        }
        self.queue.retire(storage, directory, indices);
        token::retire(
            self,
            core::slice::from_ref(&client),
            |c| &mut c.auxiliary,
            |c, _, parent, handle| c.free(p, parent, handle),
        );
        self.queue.class = 0;
        self.id = u32::MAX;
        true
    }
}
