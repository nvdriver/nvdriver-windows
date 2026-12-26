//! Single-client 141924BD0. One process owns the duplicates and mappings.
//! Each channel gets a copy of the published VAs. Failure can leave both
//! partial output and a partially populated owner for a later retry.
use super::{mapping, padding, put, word, Failure, Handles, NvStatus, Policy};
use crate::rmapi::process::transport::{duplicate_packet, free_packet, transition};

pub mod buffer;
pub mod queue;
pub mod userd;

#[cfg(test)]
mod tests;

const FIRST: u32 = 0xff00_000e;
const SECOND: u32 = 0xff00_000f;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cache {
    pub scheduler_handle: u32,
    pub scheduler: u64,
    pub secondary_handle: u32,
    pub secondary: u64,
    pub members: [u64; 8],
    pub first: u64,
    pub second: u64,
    pub extra: u32,
    pub handles: [u32; 3],
    pub padding: [u64; 3],
}

/// The process and DMA selector remain fixed through retirement. This
/// owner is distinct from the adapter which supplied the allocations.
#[must_use]
pub struct Owner {
    pub process: Handles,
    pub dma: u32,
    pub cache: Cache,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Channel {
    pub scheduler: u64,
    pub secondary: u64,
    pub members: [u64; 8],
    pub first: u64,
    pub padding: [u64; 3],
}

/// The last three output locations always exist. The secondary member
/// array is written only when the secondary output is also requested.
#[derive(Clone, Copy)]
pub struct Outputs {
    pub scheduler: bool,
    pub secondary: bool,
    pub members: bool,
    pub first: bool,
}

impl Outputs {
    /// 1419801A0, private channel.
    pub const CHANNEL: Self = Self {
        scheduler: true,
        secondary: true,
        members: true,
        first: true,
    };
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Allocation {
    pub handle: u32,
    pub bytes: u32,
}

pub struct Sources {
    pub scheduler: Allocation,
    pub padding: Allocation,
    /// Adapter +D4D0. The mapped extent is always 128 KiB.
    pub common: u32,
    /// Adapter +6848 and +6860, enabled separately from +D4D0.
    pub optional: Allocation,
}

impl Sources {
    /// The adapter retains these allocations until every process using
    /// these handles has retired its aliases. CPU and adapter VAs are not
    /// process mapping seeds.
    pub fn from_allocations(
        table: &mapping::Scheduler,
        pad: &padding::Padding,
        common: u32,
        optional: Allocation,
    ) -> Self {
        Self {
            scheduler: Allocation {
                handle: table.handle(),
                bytes: table.words() << 2,
            },
            padding: Allocation {
                handle: pad.handle(),
                bytes: pad.bytes(),
            },
            common,
            optional,
        }
    }
}

pub struct Adapter {
    pub client: u32,
    pub control: u32,
    pub kind: u32,
    pub policy: Policy,
    pub capabilities_high: u64,
    pub flags_19ec: u32,
    pub flags_3b6c: u8,
    pub flags_c2c: u8,
    pub member_mapping: bool,
    pub storage_mode: u32,
    pub sources: Sources,
}

impl Policy {
    fn special(self) -> bool {
        self.capabilities & (1 << 53) != 0 && self.global_enabled
    }
}

impl Adapter {
    fn control_enabled(&self) -> bool {
        self.policy.capabilities & (1 << 61) != 0
    }
    fn direct(&self) -> bool {
        self.capabilities_high & 2 != 0
    }
    fn first_enabled(&self) -> bool {
        self.control_enabled() || (self.direct() && self.capabilities_high & 8 == 0)
    }
}

pub enum Request<'a> {
    Duplicate(&'a mut [u8; 28]),
    Map(&'a mut [u8; 64]),
    Control {
        client: u32,
        object: u32,
        command: u32,
        parameters: &'a mut [u8],
    },
    Free(&'a mut [u8; 16]),
    /// Adapter +1C8. Keep the receiver for the remaining accessors.
    Secondary,
    Length(&'a mut u32),
    Handle(&'a mut u32),
    SupportsMembers(&'a mut bool),
    MemberZero,
    Diagnostic,
}

pub trait Services {
    /// Current +F0C/F0D of the process interface adapter. This may
    /// change after any call. It never suppresses a retirement here.
    fn state(&self) -> (u8, u8);
    fn request(&mut self, cache: &Cache, output: Option<&Channel>, op: Request<'_>) -> NvStatus;
}

type Result<T = ()> = core::result::Result<T, Failure>;

struct Session<'a, S> {
    owner: &'a mut Owner,
    adapter: &'a Adapter,
    out: Option<&'a mut Channel>,
    services: &'a mut S,
}

impl Owner {
    pub fn new(process: Handles, dma: u32) -> Self {
        Self {
            process,
            dma,
            cache: Cache::default(),
        }
    }
    /// Invoke under the owning process's serialization. Success models
    /// publication only. It does not certify any of the returned addresses.
    #[inline(never)]
    pub fn publish(
        &mut self,
        adapter: &Adapter,
        outputs: Outputs,
        out: &mut Channel,
        services: &mut impl Services,
    ) -> Result {
        let mut s = Session {
            owner: self,
            adapter,
            out: Some(out),
            services,
        };
        if outputs.scheduler {
            s.scheduler()?;
        }
        if outputs.secondary {
            s.secondary(outputs.members)?;
        }
        if outputs.first {
            s.first()?;
        }
        s.second()?;
        s.padding()
    }
    /// 141928E40. Call only after outstanding work on every sharing
    /// channel is quiescent. Retirement errors do not stop the traversal.
    #[inline(never)]
    pub fn retire(&mut self, adapter: &Adapter, services: &mut impl Services) {
        Session {
            owner: self,
            adapter,
            out: None,
            services,
        }
        .retire()
    }
}

impl<S: Services> Session<'_, S> {
    fn request(&mut self, op: Request<'_>) -> NvStatus {
        self.services
            .request(&self.owner.cache, self.out.as_deref(), op)
    }
    fn checked(&mut self, op: Request<'_>) -> Result {
        match self.request(op) {
            NvStatus::OK => Ok(()),
            status => Err(Failure::Provider(status)),
        }
    }
    fn duplicate(&mut self, parent: u32, handle: u32, original: u32) -> Result {
        if transition(self.services.state()) {
            return Err(Failure::Blocked);
        }
        let mut b = duplicate_packet(
            self.owner.process.client,
            parent,
            handle,
            self.adapter.client,
            original,
        );
        self.checked(Request::Duplicate(&mut b))
    }
    fn same(&mut self, handle: u32) -> Result {
        self.duplicate(self.owner.process.device, handle, handle)
    }
    fn map(&mut self, a: Allocation, flags: u32, seed: u64) -> Result<u64> {
        if transition(self.services.state()) {
            return Err(Failure::Blocked);
        }
        let mut b = mapping::gpu_packet(
            self.owner.process,
            self.owner.dma,
            a.handle,
            u64::from(a.bytes),
            flags,
            seed,
        );
        let status = self.request(Request::Map(&mut b));
        if status != NvStatus::OK {
            return Err(Failure::Provider(status));
        }
        Ok(mapping::address(&b, 48, status))
    }
    // 1419621E0 clears the in/out VA even on a pre-dispatch rejection.
    fn assign(
        &mut self,
        a: Allocation,
        flags: u32,
        slot: impl Fn(&mut Cache) -> &mut u64,
    ) -> Result {
        let seed = *slot(&mut self.owner.cache);
        let result = self.map(a, flags, seed);
        *slot(&mut self.owner.cache) = result.as_ref().copied().unwrap_or(0);
        result.map(|_| ())
    }

    fn scheduler(&mut self) -> Result {
        if self.owner.cache.scheduler == 0 {
            let a = self.adapter.sources.scheduler;
            self.same(a.handle)?;
            self.owner.cache.scheduler_handle = a.handle;
            let flags = if self.adapter.storage_mode == 0x40 {
                0x110
            } else {
                0x100
            };
            self.assign(a, flags, |c| &mut c.scheduler)?;
        }
        if let Some(out) = &mut self.out {
            out.scheduler = self.owner.cache.scheduler;
        }
        Ok(())
    }
    fn secondary_handle(&mut self) -> Result<u32> {
        let mut h = 0;
        self.checked(Request::Handle(&mut h))?;
        Ok(h)
    }
    #[inline(never)]
    fn secondary(&mut self, members: bool) -> Result {
        let a = self.adapter;
        if self.owner.cache.secondary == 0
            && !(a.policy.adapter_enabled && a.policy.special())
            && !matches!(a.kind, 4 | 5)
            && a.flags_19ec & 0x80 == 0
        {
            self.checked(Request::Secondary)?;
            let mut bytes = 0;
            self.checked(Request::Length(&mut bytes))?;
            if self.secondary_handle()? == 0 || bytes == 0 {
                self.request(Request::Diagnostic);
            }
            let original = self.secondary_handle()?;
            let destination = self.secondary_handle()?;
            self.duplicate(self.owner.process.device, destination, original)?;
            let handle = self.secondary_handle()?;
            self.owner.cache.secondary_handle = handle;
            let memory = Allocation { handle, bytes };
            self.assign(memory, 0x100, |c| &mut c.secondary)?;
            if a.flags_c2c & 0x80 != 0 {
                let mut supported = false;
                self.checked(Request::SupportsMembers(&mut supported))?;
                if supported {
                    if a.flags_3b6c & 4 == 0 {
                        self.request(Request::Diagnostic);
                    }
                    if a.member_mapping {
                        self.assign(memory, 0x100, |c| &mut c.members[0])?;
                        self.checked(Request::MemberZero)?;
                    }
                }
            }
        }
        if let Some(out) = &mut self.out {
            out.secondary = self.owner.cache.secondary;
            if members {
                out.members = self.owner.cache.members;
            }
        }
        Ok(())
    }
    fn control(&mut self, command: u32, handle: u32) -> Result<(u64, u32)> {
        let mut b = [0; 32];
        put(&mut b, 0, self.owner.process.client);
        put(&mut b, 4, self.owner.process.device);
        put(&mut b, 8, handle);
        put(&mut b, 12, self.owner.dma);
        let n = if handle == FIRST { 24 } else { 32 };
        self.checked(Request::Control {
            client: self.adapter.client,
            object: self.adapter.control,
            command,
            parameters: &mut b[..n],
        })?;
        Ok((
            u64::from_le_bytes(b[16..24].try_into().unwrap()),
            word(&b, 24),
        ))
    }
    fn first(&mut self) -> Result {
        if self.owner.cache.first == 0 && self.adapter.first_enabled() {
            if self.adapter.direct() {
                self.duplicate(self.owner.process.subdevice, FIRST, FIRST)?;
                self.assign(
                    Allocation {
                        handle: FIRST,
                        bytes: 4096,
                    },
                    0x100,
                    |c| &mut c.first,
                )?;
            } else {
                self.owner.cache.first = self.control(0xa0800202, FIRST)?.0;
            }
        }
        if let Some(out) = &mut self.out {
            out.first = self.owner.cache.first;
        }
        Ok(())
    }
    fn second(&mut self) -> Result {
        if self.owner.cache.second == 0
            && self.adapter.flags_3b6c & 8 != 0
            && self.adapter.control_enabled()
        {
            let (va, extra) = self.control(0xa0800205, SECOND)?;
            self.owner.cache.second = va;
            self.owner.cache.extra = extra;
        }
        Ok(())
    }
    fn pad(&mut self, i: usize, a: Allocation) -> Result {
        self.same(a.handle)?;
        self.owner.cache.handles[i] = a.handle;
        if i != 2 || a.handle != 0 {
            self.assign(a, 0x100, |c| &mut c.padding[i])?;
        }
        Ok(())
    }
    fn padding(&mut self) -> Result {
        if self.owner.cache.padding[0] == 0 {
            let a = self.adapter;
            self.pad(0, a.sources.padding)?;
            self.pad(
                1,
                Allocation {
                    handle: a.sources.common,
                    bytes: 0x20000,
                },
            )?;
            self.owner.cache.handles[2] = 0;
            if a.flags_3b6c & 0x20 != 0 && !a.policy.special() {
                self.pad(2, a.sources.optional)?;
            }
        }
        if let Some(out) = &mut self.out {
            out.padding = self.owner.cache.padding;
        }
        Ok(())
    }
    fn free(&mut self, parent: u32, h: u32) {
        let mut b = free_packet(self.owner.process.client, parent, h);
        self.request(Request::Free(&mut b));
    }
    #[inline(never)]
    fn retire(&mut self) {
        let a = self.adapter;
        if a.first_enabled() && self.owner.cache.first != 0 {
            if a.direct() {
                self.free(self.owner.process.subdevice, FIRST);
            } else {
                let _ = self.control(0xa0800203, FIRST);
            }
            self.owner.cache.first = 0;
        }
        if a.flags_3b6c & 8 != 0 && self.owner.cache.second != 0 {
            let _ = self.control(0xa0800206, SECOND);
            self.owner.cache.second = 0;
            self.owner.cache.extra = 0;
        }
        let device = self.owner.process.device;
        if self.owner.cache.secondary_handle != 0 {
            self.owner.cache.secondary = 0;
            self.owner.cache.members = [0; 8];
            self.free(device, self.owner.cache.secondary_handle);
            self.owner.cache.secondary_handle = 0;
        }
        if self.owner.cache.scheduler_handle != 0 {
            self.free(device, self.owner.cache.scheduler_handle);
            self.owner.cache.scheduler_handle = 0;
        }
        self.owner.cache.scheduler = 0;
        for i in 0..3 {
            let h = self.owner.cache.handles[i];
            if h != 0 {
                self.free(device, h);
                self.owner.cache.handles[i] = 0;
            }
        }
        self.owner.cache.padding = [0; 3];
    }
}
