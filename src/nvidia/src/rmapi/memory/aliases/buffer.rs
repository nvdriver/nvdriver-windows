//! 1419801A0 / 141980710. The owner retains the scheduler aliases across
//! channels. The channel buffer reserves its own slot in that owner.
use super::{
    duplicate_packet, free_packet, mapping, transition, Adapter, Channel, Failure, Handles,
    NvStatus, Outputs, Owner, Result, Services,
};

const FIRST: u32 = 0xff00_8000;

/// One bitmap per process, serialized with its private RM namespace.
/// 14191EA93 initializes four bytes and a 32-position RTL_BITMAP.
#[must_use]
pub struct Directory {
    pub aliases: Owner,
    occupied: u32,
}

impl Directory {
    pub fn new(aliases: Owner) -> Self {
        Self {
            aliases,
            occupied: 0,
        }
    }
    /// Restore with the complete existing bitmap under exclusive access.
    pub fn resume(aliases: Owner, occupied: u32) -> Self {
        Self { aliases, occupied }
    }
    pub fn occupied(&self) -> u32 {
        self.occupied
    }
    fn reserve(&mut self) -> Option<u32> {
        let index = self.occupied.trailing_ones();
        if index >= 32 {
            return None;
        }
        self.occupied |= 1 << index;
        Some(index)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Source {
    pub channel: Handles,
    pub dma: u32,
    pub handle: u32,
    pub flags: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub views: Channel,
    pub alias: u32,
    pub gpu: u64,
    pub cpu: u64,
    pub ring_gpu: u64,
    pub ring_cpu: u64,
}

/// The four comparisons are against this channel's identity, in the
/// current adapter member. The first two can name the same slot.
#[derive(Clone, Copy, Default)]
pub struct Membership {
    pub alternate: bool,
    pub matches: [bool; 4],
}

impl Membership {
    pub(super) fn contains(self, policy: super::Policy) -> bool {
        self.matches[usize::from(self.alternate)]
            || self.matches[usize::from(!policy.special())]
            || self.matches[2]
            || self.matches[3]
    }
}

pub enum Call<'a> {
    /// Resolve the channel device's +A8 receiver. The caller pins the
    /// same directory for the whole operation.
    Resolve,
    Membership(&'a mut Membership),
    Duplicate(&'a mut [u8; 28]),
    Map(&'a mut [u8; 64]),
    Unmap(&'a mut [u8; 48]),
    Free(&'a mut [u8; 16]),
    Diagnostic,
}

pub trait Provider: Services {
    /// Channel interface state, independent of the owner interface.
    fn channel_state(&self) -> (u8, u8);
    fn buffer(&mut self, b: &Buffer, occupied: u32, op: Call<'_>) -> NvStatus;
}

pub enum Route<'a> {
    Private(&'a mut Directory),
    /// Live direct adapter views. The scheduler descriptor must have
    /// type 1 or 4, with the complete eight-entry array available.
    Direct {
        views: &'a Channel,
        device_present: bool,
    },
}

pub enum Retirement<'a> {
    Direct,
    Private(Option<&'a mut Directory>),
}

#[derive(Clone, Copy)]
struct Target {
    owner: Handles,
    dma: u32,
    handle: u32,
}

impl Source {
    fn target(&self) -> Target {
        Target {
            owner: self.channel,
            dma: self.dma,
            handle: self.handle,
        }
    }
}

impl Directory {
    fn target(&self, handle: u32) -> Target {
        Target {
            owner: self.aliases.process,
            dma: self.aliases.dma,
            handle,
        }
    }
}

impl Buffer {
    /// One member. Caller retains the channel allocation even on failure.
    /// Only a successful preferred alias transfers a bitmap reservation.
    #[inline(never)]
    pub fn map(
        &mut self,
        p: &mut impl Provider,
        adapter: &Adapter,
        source: Source,
        bytes: u32,
        route: Route<'_>,
    ) -> Result {
        match route {
            Route::Private(d) => {
                self.resolve(p, d.occupied)?;
                d.aliases
                    .publish(adapter, Outputs::CHANNEL, &mut self.views, p)?;
                self.resolve(p, d.occupied)?;
                if !self.preferred(p, d, source, bytes) {
                    self.register(p, d.occupied, source.target(), bytes, p.channel_state())?;
                }
                if adapter.control_enabled() && self.views.first == 0 {
                    p.buffer(self, d.occupied, Call::Diagnostic);
                }
            }
            Route::Direct {
                views,
                device_present,
            } => {
                let mut member = Membership::default();
                let st = p.buffer(self, 0, Call::Membership(&mut member));
                if st != NvStatus::OK {
                    return Err(Failure::Provider(st));
                }
                if !member.contains(adapter.policy) && device_present && source.flags & 4 != 0 {
                    p.buffer(self, 0, Call::Diagnostic);
                }
                self.register(p, 0, source.target(), bytes, p.channel_state())?;
                self.views = *views;
            }
        }
        Ok(())
    }

    fn resolve(&self, p: &mut impl Provider, bits: u32) -> Result {
        match p.buffer(self, bits, Call::Resolve) {
            NvStatus::OK => Ok(()),
            st => Err(Failure::Provider(st)),
        }
    }

    #[inline(never)]
    fn preferred(
        &mut self,
        p: &mut impl Provider,
        d: &mut Directory,
        source: Source,
        bytes: u32,
    ) -> bool {
        let Some(index) = d.reserve() else {
            return false;
        };
        let target = d.target(FIRST + index);
        if !transition(p.state()) {
            let mut b = duplicate_packet(
                target.owner.client,
                target.owner.device,
                target.handle,
                source.channel.client,
                source.handle,
            );
            if p.buffer(self, d.occupied, Call::Duplicate(&mut b)) == NvStatus::OK {
                if self
                    .register(p, d.occupied, target, bytes, p.state())
                    .is_ok()
                {
                    self.alias = target.handle;
                    return true;
                }
                self.free(p, d.occupied, target);
            } else {
                p.buffer(self, d.occupied, Call::Diagnostic);
            }
        }
        d.occupied &= !(1 << index);
        false
    }

    #[inline(never)]
    fn register(
        &mut self,
        p: &mut impl Provider,
        bits: u32,
        target: Target,
        bytes: u32,
        state: (u8, u8),
    ) -> Result {
        if transition(state) {
            self.gpu = 0;
            return Err(Failure::Blocked);
        }
        let mut b = mapping::gpu_packet(
            target.owner,
            target.dma,
            target.handle,
            u64::from(bytes),
            0x100,
            self.gpu,
        );
        let st = p.buffer(self, bits, Call::Map(&mut b));
        if st != NvStatus::OK {
            p.buffer(self, bits, Call::Diagnostic);
        }
        self.gpu = mapping::address(&b, 48, st);
        if st == NvStatus::OK {
            Ok(())
        } else {
            Err(Failure::Provider(st))
        }
    }

    fn free(&self, p: &mut impl Provider, bits: u32, t: Target) {
        let mut b = free_packet(t.owner.client, t.owner.device, t.handle);
        if p.buffer(self, bits, Call::Free(&mut b)) != NvStatus::OK {
            p.buffer(self, bits, Call::Diagnostic);
        }
    }
    fn unmap(&self, p: &mut impl Provider, bits: u32, t: Target, va: u64) {
        let mut b = mapping::unmap_packet(t.owner, t.dma, t.handle, va);
        p.buffer(self, bits, Call::Unmap(&mut b));
    }

    /// Withdraw channel views before testing for an active mapping.
    /// The caller quiesces the channel and retains both address spaces
    /// through the last unmap and duplicate release.
    #[inline(never)]
    pub fn retire(&mut self, p: &mut impl Provider, source: Source, route: Retirement<'_>) {
        self.views = Channel {
            secondary: u64::MAX,
            members: [u64::MAX; 8],
            ..Channel::default()
        };
        if self.gpu == 0 {
            return;
        }
        let address = if source.flags & (1 << 14) != 0 {
            self.gpu
        } else {
            self.ring_gpu
        };
        if let Retirement::Private(directory) = route {
            if self.alias == 0 {
                self.unmap(
                    p,
                    directory.as_ref().map_or(0, |d| d.occupied),
                    source.target(),
                    address,
                );
            } else if let Some(d) = directory {
                if d.aliases.process.device != 0 && self.resolve(p, d.occupied).is_ok() {
                    let index = self.alias.wrapping_sub(FIRST);
                    if index < 32 && d.occupied & (1 << index) != 0 {
                        let target = d.target(self.alias);
                        self.unmap(p, d.occupied, target, address);
                        self.free(p, d.occupied, target);
                        d.occupied &= !(1 << index);
                    }
                    self.alias = 0;
                }
            }
        }
        self.gpu = 0;
        self.cpu = 0;
        self.ring_gpu = 0;
        self.ring_cpu = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{queue, Allocation, Cache, Request, Sources};
    use super::*;
    use crate::rmapi::memory::{word, Policy};
    use crate::scheduler::{
        geometry::Ordinary,
        indices::{Access, Bank, Operation, Table},
    };

    #[derive(Default)]
    struct Lab {
        reject: bool,
        failure_seed: u64,
        unmap: u64,
        free: u32,
        fallback: bool,
        calls: u32,
        missing: u32,
        releases: u32,
        diag_bits: u32,
    }

    impl Services for Lab {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn request(&mut self, _: &Cache, _: Option<&Channel>, _: Request<'_>) -> NvStatus {
            panic!()
        }
    }
    impl Provider for Lab {
        fn channel_state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn buffer(&mut self, b: &Buffer, used: u32, op: Call<'_>) -> NvStatus {
            match op {
                Call::Resolve | Call::Membership(_) => (),
                Call::Diagnostic => self.diag_bits = used,
                Call::Duplicate(p) => {
                    assert_eq!(
                        (word(p, 0), word(p, 4), word(p, 12), word(p, 16)),
                        (11, 21, 31, if self.calls == 0 { 41 } else { 0xff00_000d })
                    );
                    assert_ne!(used & (1 << (word(p, 8) - FIRST)), 0);
                }
                Call::Map(p) => {
                    let owner = word(p, 0) == 11;
                    assert_eq!(mapping::address(p, 48, NvStatus::OK), b.gpu);
                    p[48..56].copy_from_slice(&0x400000u64.to_le_bytes());
                    if owner && self.reject {
                        return NvStatus(0x51);
                    }
                    if !owner {
                        self.fallback = true;
                        assert_eq!(b.gpu, self.failure_seed);
                        assert_eq!(word(p, 8), 51);
                    }
                }
                Call::Free(p) => {
                    self.free = word(p, 8);
                    assert_ne!(used & (1 << (self.free - FIRST)), 0);
                    return NvStatus(0x51);
                }
                Call::Unmap(p) => {
                    self.unmap = mapping::address(p, 24, NvStatus::OK);
                    assert_eq!(b.views.scheduler, 0);
                    assert_eq!(b.views.members, [u64::MAX; 8]);
                    return NvStatus(0x51);
                }
            }
            NvStatus::OK
        }
    }

    fn setup(used: u32) -> (Adapter, Directory, Source) {
        let mut aliases = Owner::new(
            Handles {
                client: 11,
                device: 21,
                subdevice: 22,
            },
            91,
        );
        aliases.cache.scheduler = 1;
        aliases.cache.secondary = 2;
        aliases.cache.padding[0] = 3;
        let a = Adapter {
            client: 61,
            control: 62,
            kind: 1,
            policy: Policy {
                capabilities: 0,
                global_enabled: false,
                adapter_enabled: false,
            },
            capabilities_high: 0,
            flags_19ec: 0,
            flags_3b6c: 0,
            flags_c2c: 0,
            member_mapping: false,
            storage_mode: 0,
            sources: Sources {
                scheduler: Allocation::default(),
                padding: Allocation::default(),
                common: 0,
                optional: Allocation::default(),
            },
        };
        let s = Source {
            channel: Handles {
                client: 31,
                device: 32,
                subdevice: 33,
            },
            handle: 41,
            dma: 51,
            flags: 0,
        };
        (a, Directory::resume(aliases, used), s)
    }
    #[test]
    fn exhausted_and_failed_preferred_paths_forward_different_seeds() {
        for full in [true, false] {
            let mask = if full { u32::MAX } else { 7 };
            let (a, mut d, s) = setup(mask);
            let mut p = Lab {
                reject: true,
                failure_seed: if full { 0x9000 } else { 0 },
                ..Lab::default()
            };
            let mut b = Buffer {
                gpu: 0x9000,
                ..Buffer::default()
            };
            b.map(&mut p, &a, s, 0x2b000, Route::Private(&mut d))
                .unwrap();
            assert!(p.fallback);
            assert_eq!(p.free, if full { 0 } else { FIRST + 3 });
            assert_eq!((d.occupied(), b.alias, b.gpu), (mask, 0, 0x400000));
            b.ring_gpu = 0x1234;
            b.retire(&mut p, s, Retirement::Private(Some(&mut d)));
            assert_eq!(p.unmap, 0x1234);
            assert_eq!(b.gpu, 0);
        }
    }
    #[test]
    fn last_slot_is_held_through_free_and_reusable_after_failed_cleanup() {
        let (a, mut d, mut s) = setup(0x7fff_ffff);
        let mut p = Lab::default();
        let mut b = Buffer::default();
        s.flags = 1 << 14;
        for _ in 0..2 {
            b.map(&mut p, &a, s, 0x2b000, Route::Private(&mut d))
                .unwrap();
            assert_eq!((b.alias, d.occupied()), (FIRST + 31, u32::MAX));
            b.ring_gpu = 0x1234;
            b.retire(&mut p, s, Retirement::Private(Some(&mut d)));
            assert_eq!(
                (p.unmap, p.free, b.alias, d.occupied()),
                (0x400000, FIRST + 31, 0, 0x7fff_ffff)
            );
        }
    }

    impl queue::Storage for Lab {
        fn system(&mut self, owner: &queue::Queue, b: &mut [u8; 48]) -> NvStatus {
            let size = if self.calls == 0 { 0x2b000 } else { 0x1b000 };
            assert_eq!(owner.rows, 4);
            assert_eq!((word(b, 0), word(b, 4), word(b, 8)), (31, 32, 0xff00_000d));
            assert_eq!(
                (word(b, 12), word(b, 16), word(b, 32)),
                (0x3e, 0x2010, size - 1)
            );
            self.calls += 1;
            if self.calls > self.missing {
                b[24..32].copy_from_slice(&0x800000u64.to_le_bytes());
            }
            NvStatus::OK
        }
        fn release(&mut self, owner: &queue::Queue, b: &mut [u8; 16]) -> NvStatus {
            assert_eq!(
                (word(b, 0), word(b, 4), word(b, 8)),
                (31, 32, owner.handle())
            );
            assert_eq!(owner.buffer.gpu, 0);
            self.releases += 1;
            NvStatus(0x51)
        }
    }
    fn request(s: Source, active: bool) -> queue::Request {
        queue::Request {
            channel: s.channel,
            dma: s.dma,
            class: 0xca6f,
            sizing: Ordinary {
                active,
                role: 0x1d,
                descriptor_flags: 0x1020e,
                preferred_flags: 0x1020e,
                channel_flags: 0x1826,
                slots: 96,
                requested: 0,
                buffer: 0x6000,
                held: 0x4000,
                cap45: true,
                extra_reserve: false,
            },
        }
    }
    #[test]
    fn private_queue_owns_backing_even_when_cpu_address_is_missing() {
        for missing in [0, 1] {
            let (a, mut d, s) = setup(7);
            let mut p = Lab {
                missing,
                ..Lab::default()
            };
            let (mut o, status) = request(s, true).prepare(&mut p, &a, Route::Private(&mut d));
            assert_eq!(p.calls, 1);
            assert_eq!(o.handle(), 0xff00_000d);
            if missing == 0 {
                status.unwrap();
                assert_eq!((o.buffer.ring_cpu, o.buffer.ring_gpu), (0x800000, 0x400000));
                assert_eq!((o.buffer.cpu, o.buffer.gpu), (0x820000, 0x420000));
                assert_eq!(d.occupied(), 15);
            } else {
                assert_eq!(status, Err(queue::Error::MissingCpu));
                assert_eq!(o.geometry, None);
            }
            let mut t = Table::empty();
            assert_eq!(t.change(Bank::Channel, Operation::Reserve), Some(0));
            assert_eq!(o.reserve(&mut t), (missing == 0).then_some(1));
            assert_eq!(o.requested_handle(), (missing == 0).then_some(0xff04_0001));
            assert_eq!(o.reserve(&mut t), None);
            o.retire(&mut p, Some(&mut d), &mut t);
            assert_eq!(o.index(), None);
            assert_eq!(o.reserve(&mut t), None);
            assert_eq!(t.change(Bank::Channel, Operation::Reserve), Some(1));
            o.retire(&mut p, Some(&mut d), &mut t);
            assert_eq!(t.change(Bank::Channel, Operation::Reserve), Some(2));
            assert_eq!(
                (o.handle(), p.releases, d.occupied(), p.diag_bits),
                (0, 1, 7, 7)
            );
            assert_eq!(p.unmap, if missing == 0 { 0x400000 } else { 0 });
        }
    }
    #[test]
    fn direct_queue_retries_before_mapping_then_partitions_the_smaller_ring() {
        let (a, _, s) = setup(0);
        let mut p = Lab {
            missing: 1,
            ..Lab::default()
        };
        let (mut o, status) = request(s, false).prepare(
            &mut p,
            &a,
            Route::Direct {
                views: &Channel::default(),
                device_present: true,
            },
        );
        status.unwrap();
        assert_eq!(p.calls, 2);
        assert_eq!(o.geometry.unwrap().entries, 8192);
        assert_eq!((o.buffer.cpu, o.buffer.gpu), (0x810000, 0x410000));
        o.retire(&mut p, None, &mut Table::empty());
        assert_eq!((p.unmap, p.releases), (0, 1));
    }
    use super::super::{queue::channel as physical, userd};

    #[derive(Default)]
    struct Port {
        free: [u32; 4],
        count: usize,
        reject: bool,
        discards: usize,
        policy_events: u32,
        unmapped: bool,
        map_status: u32,
    }
    impl userd::Provider for Port {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn locked<R>(
            &mut self,
            _: &userd::Registration,
            _: &mut userd::Member<'_>,
            _: impl FnOnce(&mut Self, &mut userd::Member<'_>) -> R,
        ) -> Option<R> {
            panic!()
        }
        fn call(
            &mut self,
            _: &userd::Registration,
            _: Option<&userd::Member<'_>>,
            _: userd::Call<'_>,
        ) -> NvStatus {
            panic!()
        }
    }
    impl physical::Services for Port {
        type Block = [u8; 376];
        fn allocate(&mut self, _: &physical::Channel, _: physical::Scratch) -> Option<Self::Block> {
            Some([0xcc; 376])
        }
        fn discard(&mut self, _: &physical::Channel, kind: physical::Scratch, _: Self::Block) {
            assert_eq!(kind.size(), [376, 80][self.discards]);
            self.discards += 1;
        }
        fn channel(&mut self, c: &physical::Channel, op: physical::Call<'_>) -> NvStatus {
            match op {
                physical::Call::Create {
                    packet,
                    context,
                    parameters,
                } => {
                    assert_eq!(
                        (
                            word(packet, 0),
                            word(packet, 4),
                            word(packet, 8),
                            word(packet, 12)
                        ),
                        (31, 61, 0xff04_0000, 0xca6f)
                    );
                    assert_eq!(
                        (word(context, 0), word(context, 4), word(context, 8)),
                        (2, 1, 81)
                    );
                    assert_eq!(
                        (
                            word(parameters, 0),
                            word(parameters, 4),
                            word(parameters, 8),
                            word(parameters, 16)
                        ),
                        (63, 71, 0x400000, 16384)
                    );
                    assert_eq!(
                        (
                            word(parameters, 0x88),
                            word(parameters, 0x8c),
                            word(parameters, 0x90),
                            word(parameters, 0x170)
                        ),
                        (13, 0, 1, 74)
                    );
                    parameters[140..144].copy_from_slice(&123u32.to_le_bytes());
                }
                physical::Call::Lookup {
                    packet,
                    parameters,
                    output,
                    ..
                } => {
                    assert_eq!(
                        (c.handle, c.class_output, c.id),
                        (0xff04_0000, 123, u32::MAX)
                    );
                    assert_eq!(
                        (
                            word(packet, 4),
                            word(packet, 8),
                            word(packet, 24),
                            word(parameters, 0)
                        ),
                        (32, 0x80170d, 24, 1)
                    );
                    *output = 0;
                    if self.reject {
                        return NvStatus(0x51);
                    }
                }
                physical::Call::Free(b) => {
                    let (parent, h) = [(61, 0xff04_0000), (61, 62), (32, 61), (31, 63)][self.count];
                    assert_eq!((word(b, 4), word(b, 8)), (parent, h));
                    assert_eq!(c.queue().index().is_some(), self.count < 3);
                    self.free[self.count] = h;
                    self.count += 1;
                }
                physical::Call::ControlFailure(st) => assert_eq!(st, NvStatus(0x51)),
                physical::Call::CpuMap(b) => {
                    assert_eq!(
                        (word(b, 0), word(b, 4), word(b, 8), word(b, 24), word(b, 44)),
                        (31, 33, 0xff040000, 0, 0x20000)
                    );
                    b[32..40].copy_from_slice(&0x700000u64.to_le_bytes());
                    return NvStatus(self.map_status);
                }
                physical::Call::CpuUnmap(b, active) => {
                    assert!(!active && !self.unmapped);
                    assert_eq!(
                        (word(b, 8), word(b, 16)),
                        (0xff040000, c.userd_cpu() as u32)
                    );
                    self.unmapped = true;
                    return NvStatus(0x51);
                }
                physical::Call::Control {
                    packet,
                    context,
                    parameters,
                } => {
                    assert_eq!(self.policy_events, 0);
                    assert_eq!(
                        (
                            word(packet, 0),
                            word(packet, 4),
                            word(packet, 8),
                            word(packet, 24)
                        ),
                        (31, 61, 0xa06c0103, 8)
                    );
                    assert_eq!((word(context, 0), word(context, 4)), (2, 1));
                    assert_eq!(parameters, &4000u64.to_le_bytes());
                    self.policy_events += 1;
                    return NvStatus::NOT_SUPPORTED;
                }
                physical::Call::ControlDiagnostic { level, status } => {
                    assert_eq!(
                        (self.policy_events, level, status),
                        (1, 4, NvStatus::NOT_SUPPORTED)
                    );
                    self.policy_events += 1;
                }
                physical::Call::ControlReport { command, status } => {
                    assert_eq!(
                        (self.policy_events, command, status),
                        (2, 0xa06c0103, NvStatus::NOT_SUPPORTED)
                    );
                    self.policy_events += 1;
                }
                physical::Call::Diagnostic => {
                    if !self.reject {
                        assert_eq!(self.policy_events, 3);
                        self.policy_events += 1;
                    }
                }
                _ => panic!(),
            }
            NvStatus::OK
        }
    }

    #[test]
    fn borrowed_group_survives_channel_withdrawal_at_index_zero() {
        let (a, mut d, s) = setup(0);
        let mut storage = Lab::default();
        let (mut q, ok) = request(s, true).prepare(&mut storage, &a, Route::Private(&mut d));
        ok.unwrap();
        let mut indices = Table::empty();
        q.reserve(&mut indices).unwrap();
        let mut aux = physical::Auxiliary::default();
        aux.inherit_group(61, 72).unwrap();
        aux.children[16] = 62;
        let mut c = physical::Channel::new(q, aux);
        c.handle = 0xff04_0000;
        let mut p = Port::default();
        c.withdraw(&mut p, 0, false);
        c.withdraw(&mut p, 0, false);
        assert_eq!(&p.free[..p.count], &[0xff04_0000]);
        assert!(c.auxiliary.group.shared());
        assert_eq!(
            (
                c.auxiliary.parent,
                c.auxiliary.group.output(),
                c.auxiliary.children[16]
            ),
            (61, 72, 62)
        );
        assert!(c.finish(&mut p, None, &mut storage, Some(&mut d), &mut indices));
    }

    #[test]
    fn cpu_policy_rejection_is_diagnostic_and_unmap_precedes_channel_free() {
        for map_status in [0, 0x51] {
            let (a, mut d, s) = setup(0);
            let mut storage = Lab::default();
            let mut p = Port {
                map_status,
                ..Port::default()
            };
            let (mut q, ok) = request(s, true).prepare(&mut storage, &a, Route::Private(&mut d));
            ok.unwrap();
            let mut indices = Table::empty();
            q.reserve(&mut indices).unwrap();
            let mut aux = physical::Auxiliary {
                parent: 61,
                notification: 63,
                ..Default::default()
            };
            aux.children[16] = 62;
            let mut c = physical::Channel::new(q, aux);
            let cfg = physical::Config {
                va_space: 71,
                engine: 13,
                descriptor: 74,
                member_mask: true,
                adapter_client: 11,
                dma: 51,
                userd: false,
                object: 81,
                kind: 4,
                version: 0x2500,
            };
            assert!(c.bind_cpu(&mut p, None, true, 0).is_err());
            c.activate(&mut p, None, cfg).unwrap();
            let result = c.bind_cpu(&mut p, None, true, 0);
            if map_status == 0 {
                result.unwrap();
                assert!(c.cpu_bound());
                assert_eq!((p.policy_events, c.userd_cpu()), (4, 0x700000));
                assert!(c.bind_cpu(&mut p, None, true, 0).is_err());
                c.withdraw(&mut p, 0, false);
                assert_eq!(p.count, 0);
            } else {
                assert_eq!(result, Err(physical::Error::CpuMap(NvStatus(map_status))));
                assert_eq!((p.policy_events, c.userd_cpu()), (0, 0));
            }
            c.withdraw_cpu(&mut p, None, true);
            c.withdraw_cpu(&mut p, None, true);
            assert_eq!(p.unmapped, map_status == 0);
            assert!(!c.cpu_bound());
            assert_eq!(c.userd_cpu(), 0);
            c.withdraw(&mut p, 0, false);
            assert!(c.finish(&mut p, None, &mut storage, Some(&mut d), &mut indices));
        }
    }

    #[test]
    fn failed_channel_lookup_keeps_handle_until_withdrawal_then_releases_storage() {
        for reject in [false, true] {
            let (a, mut d, s) = setup(0);
            let mut storage = Lab::default();
            let mut p = Port {
                reject,
                ..Port::default()
            };
            let (o, result) = request(s, true).prepare(&mut storage, &a, Route::Private(&mut d));
            result.unwrap();
            let mut indices = Table::empty();
            let mut aux = physical::Auxiliary {
                parent: 61,
                notification: 63,
                ..physical::Auxiliary::default()
            };
            aux.children[16] = 62;
            let mut c = physical::Channel::new(o, aux);
            let cfg = physical::Config {
                va_space: 71,
                engine: 13,
                descriptor: 74,
                member_mask: true,
                adapter_client: 11,
                dma: 51,
                userd: false,
                object: 81,
                kind: 4,
                version: 0x2500,
            };
            assert_eq!(
                c.reserve_and_activate(&mut indices, &mut p, None, cfg)
                    .is_ok(),
                !reject
            );
            assert_eq!(
                (c.identified(), c.handle, c.class_output, p.discards),
                (!reject, 0xff04_0000, 123, 2)
            );
            assert_eq!(indices.words(Bank::Channel)[0], 1);
            assert!(!c.finish(&mut p, None, &mut storage, Some(&mut d), &mut indices));
            c.withdraw(&mut p, 0, false);
            assert_eq!(p.count, 3);
            assert!(c.finish(&mut p, None, &mut storage, Some(&mut d), &mut indices));
            assert_eq!(
                (p.count, c.id, c.class_output, c.queue().class),
                (4, u32::MAX, 123, 0)
            );
            assert_eq!(indices.words(Bank::Channel)[0], 0);
            assert_eq!((d.occupied(), storage.releases), (0, 1));
        }
    }
    #[derive(Default)]
    struct Token {
        failure: bool,
        allocations: usize,
        aliases: u32,
        released: [(u32, u32); 6],
        frees: usize,
        diagnostics: usize,
    }
    impl physical::token::Provider for Token {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn issue(&mut self, aux: &physical::Auxiliary, op: physical::token::Call<'_>) -> NvStatus {
            use physical::token::Call as Action;
            match op {
                Action::Allocate(b) => {
                    self.allocations += 1;
                    assert_eq!(
                        [word(b, 8), word(b, 12), word(b, 16), word(b, 32)],
                        [0xff00000c, 0x3e, 0x1010, 4095]
                    );
                    b[24..32].copy_from_slice(&0x123000u64.to_le_bytes());
                    b[32..40].copy_from_slice(&0x10000abcd_u64.to_le_bytes());
                }
                Action::Duplicate(b) => {
                    assert_eq!(word(b, 12), 11);
                    assert_eq!(word(b, 8), word(b, 16));
                }
                Action::Alias(b) => {
                    assert_eq!(word(b, 0), 11 + self.aliases);
                    assert_eq!(word(b, 4), 0);
                    assert_eq!(&b[40..48], &0x10000abcd_u64.to_le_bytes());
                    self.aliases += 1;
                    if self.failure && self.aliases == 3 {
                        return NvStatus(0x51);
                    }
                }
                Action::Free(b) => {
                    let (client, parent, handle) = (word(b, 0), word(b, 4), word(b, 8));
                    self.released[self.frees] = (client, parent);
                    self.frees += 1;
                    if self.failure {
                        assert_eq!(aux.memory, 0);
                    } else {
                        assert_eq!(aux.mapped, 0x123018);
                        if handle == 0xff00000c {
                            assert_eq!(aux.notification, 0);
                        }
                    }
                    if self.frees == 1 {
                        return NvStatus::NOT_SUPPORTED;
                    }
                }
                Action::Diagnostic => self.diagnostics += 1,
            }
            NvStatus::OK
        }
    }

    #[test]
    fn token_backing_keeps_the_limit_and_retires_after_all_aliases() {
        let rows: [Handles; 3] = core::array::from_fn(|i| Handles {
            client: 11 + i as u32,
            device: 21 + i as u32,
            subdevice: 0,
        });
        for failure in [true, false] {
            let (mut a, _, _) = setup(0);
            let mut aux = physical::Auxiliary::default();
            let mut p = Token {
                failure,
                ..Token::default()
            };
            a.flags_3b6c = 8;
            a.policy.capabilities = 1 << 43;
            aux.bind_token(&mut p, &a, &rows).unwrap();
            assert_eq!(p.allocations, 0);
            a.policy.capabilities |= 1 << 63;
            let result = aux.bind_token(&mut p, &a, &rows);
            if failure {
                assert_eq!(
                    result,
                    Err(physical::token::Failure::Alias(2, Some(NvStatus(0x51))))
                );
                assert_eq!(aux.mapped, 0);
            } else {
                result.unwrap();
                assert_eq!(aux.mapped, 0x123018);
                assert_eq!((aux.notification, aux.memory), (0xff1fe314, 0xff00000c));
            }
            aux.withdraw_token(&mut p, &rows).unwrap();
            aux.withdraw_token(&mut p, &rows).unwrap();
            assert_eq!(p.allocations, 1);
            assert_eq!(
                (aux.cpu, aux.mapped, aux.memory, aux.notification),
                (0, 0, 0, 0)
            );
            if failure {
                assert_eq!(p.diagnostics, 2);
                assert_eq!(
                    &p.released[..p.frees],
                    &[(12, 12), (11, 11), (11, 21), (12, 22), (13, 23)]
                );
            } else {
                assert_eq!(p.diagnostics, 1);
                assert_eq!(
                    p.released,
                    [(11, 11), (12, 12), (13, 13), (11, 21), (12, 22), (13, 23)]
                );
            }
        }
    }
    use crate::scheduler::matrix::Fields;
    use physical::activation::{Activation, Decision, Error as ActivationError};

    #[test]
    fn activation_visits_selected_members_and_preserves_unrelated_flags() {
        let (mut a, _, _) = setup(0);
        let mut fields = Fields {
            flags: 0x1021,
            ..Default::default()
        };
        // Both selectors point to the second table. A hit only in
        // the first must not suppress promotion.
        let mut members = [Membership {
            alternate: true,
            matches: [true, false, false, false],
        }; 2];
        let d = fields.activation(a.policy, &members, 0x1020e, 13).unwrap();
        assert_eq!(
            d,
            Decision {
                member: false,
                bypass: false
            }
        );
        assert_eq!(fields.flags, 0x1061);
        fields.flags = 0x1021;
        a.policy.capabilities = 1 << 53;
        a.policy.global_enabled = true;
        assert!(
            fields
                .activation(a.policy, &members, 0x1020e, 13)
                .unwrap()
                .member
        );
        assert_eq!(fields.flags, 0x1021);
        members[0].matches = [false; 4];
        members[1].matches = [false, false, false, true];
        assert!(fields.activation(a.policy, &members, 0, 0).unwrap().member);
        fields.flags = 0x421;
        fields.activation(a.policy, &[], 0x4000, 13).unwrap();
        assert_eq!(fields.flags, 0x421);
        fields.flags = 0x420;
        fields.activation(a.policy, &[], 0x4000, 13).unwrap();
        assert_eq!(fields.flags, 0x460);
        assert_eq!(
            fields.activation(a.policy, &[Membership::default(); 9], 0, 13),
            Err(ActivationError::Members)
        );
    }

    #[derive(Default)]
    struct SingleToken {
        stop: bool,
        calls: u32,
        frees: u32,
    }
    impl physical::token::Provider for SingleToken {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn issue(&mut self, _: &physical::Auxiliary, op: physical::token::Call<'_>) -> NvStatus {
            use physical::token::Call as Action;
            match op {
                Action::Allocate(b) => {
                    assert_eq!(word(b, 0), 31);
                    self.calls += 1;
                    if self.stop {
                        return NvStatus(0x51);
                    }
                    b[24..32].copy_from_slice(&0x123000u64.to_le_bytes());
                }
                Action::Alias(b) => {
                    assert_eq!(word(b, 0), 31);
                    self.calls += 1;
                }
                Action::Free(b) => {
                    assert_eq!(word(b, 4), 31 + self.frees);
                    self.frees += 1;
                }
                Action::Diagnostic => (),
                Action::Duplicate(_) => panic!(),
            }
            NvStatus::OK
        }
    }

    #[test]
    fn activation_retains_each_acquisition_until_explicit_retirement() {
        for stage in 0..5 {
            let (mut a, mut d, s) = setup(0);
            a.flags_3b6c = 8;
            a.policy.capabilities = (1 << 43) | (1 << 63);
            let mut request = request(s, false);
            if stage == 1 {
                request.sizing.descriptor_flags |= 0x80000;
            }
            let mut fields = Fields {
                client: 31,
                flags: if stage == 1 { 0x0100_1021 } else { 0x1824 },
                ..Default::default()
            };
            let mut aux = physical::Auxiliary::default();
            let mut tokens = SingleToken {
                stop: stage == 2,
                ..Default::default()
            };
            let mut storage = Lab {
                missing: u32::from(stage == 3),
                ..Default::default()
            };
            let activation = Activation {
                engine: if stage == 0 { 0 } else { 13 },
                members: &[Membership::default()],
                fields: &mut fields,
                auxiliary: &mut aux,
            };
            let (queue, status) = activation.prepare(
                request,
                &a,
                Route::Private(&mut d),
                &mut tokens,
                &mut storage,
            );
            if stage < 2 {
                assert!(status.unwrap().bypass);
                assert!(queue.is_none());
                assert_eq!((tokens.calls, storage.calls), (0, 0));
                if stage == 1 {
                    assert_eq!(fields.flags, 0x0100_1061);
                }
                continue;
            }
            if stage == 2 {
                assert!(matches!(
                    status,
                    Err(ActivationError::Token(physical::token::Failure::Backing(
                        0,
                        Some(NvStatus(0x51))
                    )))
                ));
                assert!(queue.is_none());
                assert_eq!((tokens.calls, storage.calls), (1, 0));
                continue;
            }
            let mut q = queue.unwrap();
            assert_eq!((tokens.calls, storage.calls), (2, 1));
            if stage == 3 {
                assert_eq!(
                    status,
                    Err(ActivationError::Queue(queue::Error::MissingCpu))
                );
            } else {
                assert!(!status.unwrap().bypass);
                assert!(q.geometry.is_some());
            }
            assert_eq!(aux.mapped, 0x123018);
            q.retire(&mut storage, Some(&mut d), &mut Table::empty());
            assert_eq!((storage.releases, d.occupied(), tokens.frees), (1, 0, 0));
            aux.withdraw_token(&mut tokens, &[s.channel]).unwrap();
            assert_eq!((tokens.frees, aux.memory, aux.notification), (2, 0, 0));
        }
    }
}
