//! Private client, Device and Subdevice creation for 14197ECB0.
//! Storage and the destination mutex stay pinned through withdrawal.
use super::{
    cleanup::{Bounds, Objects},
    transport::transition,
    Handles, NvStatus,
};
use crate::rmapi::memory::{
    aliases::queue::channel::{group, Auxiliary},
    allocation_object, class_packet, context, put, word,
};
use crate::scheduler::publication::{Cache, Source};

/// C.18 belongs to the destination, including after a borrowed copy.
pub trait Storage {
    fn initialize_mutex(&mut self, objects: &Objects);
    /// The failed allocation is still live. The caller rereads its
    /// status after the diagnostic returns.
    fn diagnostic(&mut self, objects: &Objects, packet: Option<&mut [u8; 48]>);
}

pub enum Parameters<'a> {
    /// The output is the client column itself, even on failure.
    Client(usize),
    Bytes(&'a mut [u8]),
}

pub struct Class<'a> {
    pub packet: &'a mut [u8; 48],
    pub execution: &'a [u8; 40],
    pub parameters: Parameters<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Transition,
    Allocation(NvStatus),
    Bounds,
}

/// Device number and the adapter namespace at A.C40. A single
/// adapter client can service multiple physical members.
pub struct Adapter<'a> {
    pub physical: u32,
    pub alternate: u32,
    pub mode: i8,
    pub devices: u16,
    pub rows: &'a [Handles; 8],
}

#[derive(Clone, Copy)]
pub struct Process {
    pub active: bool,
    pub backing: u64,
}

pub trait Provider: Storage {
    fn state(&self) -> (u8, u8);
    fn kind(&self) -> u32;
    fn version(&self) -> u32;
    /// Return None for an ownerless channel, else H.20.vA8().
    fn process(&mut self) -> Option<Process>;
    fn supports_backing(&mut self) -> bool;
    /// A.v188() and the selected row of the cached client matrix.
    fn cached(&mut self, node: usize, member: usize) -> &mut Cache;
    /// Return the requested A.6628 entry and the pinned adapter rows.
    fn adapter(&self, member: usize) -> Option<Adapter<'_>>;
    /// 141960C60. Write the resulting status to the request at +28h.
    fn allocate(&mut self, objects: &mut Objects, class: Class<'_>);
}

impl Objects {
    /// 14195D8B0, on newly allocated storage. 1418D9A30 supplies one.
    pub fn initialize(&mut self, p: &mut impl Storage, n: usize) -> Result<(), Bounds> {
        let (_, m) = self.counts();
        self.set_counts(n, m)?;
        self.flags = 0;
        self.backing = 0;
        self.markers = [u32::MAX; 2];
        p.initialize_mutex(self);
        self.set_counts(n, n)?;
        self.rows.fill(Handles::default());
        self.extra = 0;
        Ok(())
    }

    fn copy_columns(&mut self, p: &mut impl Storage, src: &Self) {
        p.initialize_mutex(self);
        self.flags = src.flags;
        self.backing = src.backing;
        self.copy_counts(src);
        self.markers[0] = src.markers[0];
        self.rows = src.rows;
        self.extra = src.extra;
    }

    /// 14195F230. The second marker is local even on ownership transfer.
    pub fn transfer(&mut self, p: &mut impl Storage, source: &mut Self) {
        self.copy_columns(p, source);
        if source.flags & 1 != 0 {
            p.diagnostic(self, None);
        }
        self.flags = (self.flags & !1) | (source.flags & 1);
        source.flags |= 1;
    }

    pub fn borrow_columns(&mut self, p: &mut impl Storage, source: &Self) {
        self.copy_columns(p, source);
        self.flags |= 1;
    }

    /// 14197ECD3. Borrow the complete namespace and group from the same
    /// parent. This path never creates an independent client.
    pub fn inherit(
        &mut self,
        p: &mut impl Storage,
        source: &Self,
        aux: &mut Auxiliary,
        parent: &Auxiliary,
    ) -> Result<(), group::Error> {
        if !aux.fresh_group() {
            return Err(group::Error::Ownership);
        }
        self.borrow_columns(p, source);
        self.inherited = true;
        self.device_child = source.device_child;
        self.client_child = source.client_child;
        aux.inherit_group(parent.parent, parent.group.output())
    }

    #[inline(never)]
    pub(super) fn class(
        &mut self,
        p: &mut impl Provider,
        words: [u32; 4],
        parameters: Parameters<'_>,
    ) -> Result<(), Error> {
        if transition(p.state()) {
            return Err(Error::Transition);
        }
        let [client, parent, handle, class] = words;
        let mut packet = match &parameters {
            Parameters::Client(i) => {
                let mut b = class_packet(client, parent, handle, class, None);
                let slot = &mut self.rows[*i].client;
                let address = core::ptr::from_mut(slot) as usize as u64;
                b[16..24].copy_from_slice(&address.to_le_bytes());
                b
            }
            Parameters::Bytes(bytes) => class_packet(client, parent, handle, class, Some(bytes)),
        };
        let object = allocation_object(self.backing, p.kind(), p.version(), || {
            p.diagnostic(self, None);
            p.version()
        });
        p.allocate(
            self,
            Class {
                packet: &mut packet,
                execution: &context(object),
                parameters,
            },
        );
        if word(&packet, 40) != 0 {
            p.diagnostic(self, Some(&mut packet));
            let status = NvStatus(word(&packet, 40));
            if status != NvStatus::OK {
                return Err(Error::Allocation(status));
            }
        }
        Ok(())
    }

    /// 14195DB50. Backing publication precedes transition checks.
    pub fn clients(
        &mut self,
        p: &mut impl Provider,
        selector: u32,
        backing: u64,
    ) -> Result<(), Error> {
        self.backing = backing;
        let mut i = 0;
        while i < self.counts().0 {
            self.class(p, [0, 0, 0, selector], Parameters::Client(i))?;
            i += 1;
        }
        Ok(())
    }

    /// 14195E290. The input handle, independent of any value returned
    /// in the synchronous allocation record, is published on success.
    pub fn device(
        &mut self,
        p: &mut impl Provider,
        index: usize,
        handle: u32,
        descriptor: &mut [u8; 56],
    ) -> Result<(), Error> {
        if index >= self.counts().0 {
            p.diagnostic(self, None);
        }
        let client = self.rows.get(index).ok_or(Error::Bounds)?.client;
        self.class(
            p,
            [client, client, handle, 0x80],
            Parameters::Bytes(descriptor),
        )?;
        self.rows[index].device = handle;
        Ok(())
    }

    /// 14195E9B0. The same four bytes are reused for the entire column.
    pub fn subdevices(&mut self, p: &mut impl Provider, base: u32) -> Result<(), Error> {
        let mut params = [0; 4];
        let mut i = 0;
        while i < self.counts().1 {
            let h = self.rows[i];
            let handle = base.wrapping_add(i as u32);
            self.class(
                p,
                [h.client, h.device, handle, 0x2080],
                Parameters::Bytes(&mut params),
            )?;
            self.rows[i].subdevice = handle;
            i += 1;
        }
        Ok(())
    }

    pub(super) fn check_client(&self, p: &mut impl Storage) {
        Source {
            has_clients: self.counts().0 != 0,
            client: self.rows[0].client,
            channel: 0,
        }
        .first_client(|| p.diagnostic(self, None));
    }

    fn handle(&self, p: &mut impl Provider, member: usize, device: bool) -> Result<u32, Error> {
        let mut read = |check: bool| {
            let n = p.adapter(member).ok_or(Error::Bounds)?.devices;
            if n != 1 && member >= usize::from(n) {
                p.diagnostic(self, None);
            }
            let a = p.adapter(member).ok_or(Error::Bounds)?;
            let row = a.rows[if a.devices == 1 { 0 } else { member }];
            let h = if device { row.device } else { row.client };
            if check && h == 0 {
                p.diagnostic(self, None);
            }
            Ok(h)
        };
        read(true)?;
        read(false)
    }

    /// 14197ED44 through 14197F032. The caller retains partial output
    /// for the normal stop path, including a failed root allocation.
    pub fn open(
        &mut self,
        p: &mut impl Provider,
        slot: crate::scheduler::matrix::Slot,
        flags: u32,
        client: u32,
        seed: u32,
    ) -> Result<(), Error> {
        use crate::scheduler::matrix::{MEMBERS, NODES};
        let member = slot.member;
        if slot.node >= NODES || member >= MEMBERS {
            return Err(Error::Bounds);
        }
        let backing = match p.process() {
            Some(owner) if p.supports_backing() && owner.active => owner.backing,
            _ => 0,
        };
        self.clients(p, (flags >> 10) & 1, backing)?;
        self.check_client(p);
        if p.cached(slot.node, member).client == self.rows[0].client {
            p.cached(slot.node, member).invalidate();
        }
        let Some(a) = p.adapter(member) else {
            p.diagnostic(self, None);
            return Err(Error::Bounds);
        };
        let number = if a.mode < 0 { a.alternate } else { a.physical };
        let mut b = [0; 56];
        put(&mut b, 0, number);
        put(
            &mut b,
            4,
            if client != 0 {
                client
            } else {
                self.handle(p, member, false)?
            },
        );
        put(&mut b, 8, self.handle(p, member, false)?);
        put(&mut b, 12, self.handle(p, member, true)?);
        put(&mut b, 16, 0x38);
        b[24..32].copy_from_slice(&(1u64 << 40).to_le_bytes());
        self.device(p, 0, seed, &mut b)?;
        self.subdevices(p, 0xff03_0000)
    }
}

#[cfg(test)]
mod tests {
    mod registration;
    use super::*;
    use crate::scheduler::matrix::{Fields, Slot};

    #[derive(Default)]
    struct Setup {
        rows: [Handles; 8],
        cache: Cache,
        calls: usize,
        fail: usize,
        stop: usize,
        diagnostics: usize,
        reports: usize,
        query_error: bool,
        skip: bool,
        controls: usize,
    }
    impl Storage for Setup {
        fn initialize_mutex(&mut self, o: &Objects) {
            assert_eq!(o.counts(), (1, 0));
            assert_eq!(o.markers, [u32::MAX; 2]);
        }
        fn diagnostic(&mut self, _: &Objects, b: Option<&mut [u8; 48]>) {
            self.diagnostics += 1;
            if let Some(b) = b {
                assert_eq!(word(b, 40), 0x51);
            }
        }
    }
    impl Provider for Setup {
        fn state(&self) -> (u8, u8) {
            if self.stop != 0 && self.stop == self.calls {
                (3, 1)
            } else {
                (0, 0)
            }
        }
        fn kind(&self) -> u32 {
            4
        }
        fn version(&self) -> u32 {
            0x2500
        }
        fn process(&mut self) -> Option<Process> {
            Some(Process {
                active: true,
                backing: 91,
            })
        }
        fn supports_backing(&mut self) -> bool {
            true
        }
        fn cached(&mut self, node: usize, member: usize) -> &mut Cache {
            assert_eq!((node, member), (12, 2));
            &mut self.cache
        }
        fn adapter(&self, member: usize) -> Option<Adapter<'_>> {
            assert_eq!(member, 2);
            Some(Adapter {
                alternate: 9,
                physical: 10,
                mode: -1,
                devices: 1,
                rows: &self.rows,
            })
        }
        fn allocate(&mut self, o: &mut Objects, c: Class<'_>) {
            self.calls += 1;
            assert_eq!(c.execution, &context(91));
            assert_eq!(word(c.packet, 40), 0x56);
            match c.parameters {
                Parameters::Client(i) => {
                    assert_eq!((i, word(c.packet, 12)), (0, 1));
                    o.rows[i].client = 101;
                }
                Parameters::Bytes(b) if b.len() == 16 => {
                    assert_eq!(word(c.packet, 0), 101);
                    if self.calls == 4 {
                        assert_eq!(word(c.packet, 4), 0xff03_0000);
                        assert_eq!(word(c.packet, 12), 0xc637);
                        assert_eq!(word(b, 8), 19);
                    } else {
                        assert_eq!(self.calls, 5);
                        assert_eq!(word(c.packet, 4), 0xff1f_0000);
                        assert_eq!(word(c.packet, 12), 0xc638);
                        assert_eq!(word(b, 8), 88);
                    }
                    put(b, 8, 444);
                }
                Parameters::Bytes(b) if b.len() == 56 => {
                    assert_eq!(word(c.packet, 8), 0xff02_0000);
                    assert_eq!(
                        (word(b, 0), word(b, 4), word(b, 8), word(b, 12)),
                        (9, 13, 11, 12)
                    );
                    assert_eq!((word(b, 16), word(b, 28)), (56, 256));
                }
                Parameters::Bytes(b) => {
                    assert_eq!(word(c.packet, 12), 0x2080);
                    assert_eq!(word(b, 0), if self.calls == 3 { 0 } else { 17 });
                    put(b, 0, 17);
                }
            }
            put(c.packet, 8, 999);
            put(c.packet, 40, if self.calls == self.fail { 0x51 } else { 0 });
        }
    }

    #[test]
    fn partial_creation_preserves_client_and_published_children() {
        for (fail, stop) in [(1, 0), (2, 0), (3, 0), (0, 3), (0, 0)] {
            let mut p = Setup {
                cache: Cache {
                    client: 101,
                    channel: 47,
                    ..Default::default()
                },
                fail,
                stop,
                ..Default::default()
            };
            p.rows[0] = Handles {
                client: 11,
                device: 12,
                subdevice: 0,
            };
            let mut o = Objects::default();
            o.initialize(&mut p, 1).unwrap();
            o.set_counts(1, 2).unwrap();
            let f = Fields {
                flags: 0x400,
                client: 13,
                ..Default::default()
            };
            let result = f.open_namespace(
                Slot {
                    node: 12,
                    member: 2,
                },
                0xff02_0000,
                &mut o,
                &mut p,
            );
            assert_eq!(o.rows[0].client, 101);
            assert_eq!(o.backing, 91);
            assert_eq!(p.cache.channel, 47);
            assert_eq!(p.cache.client, if fail == 1 { 101 } else { 0 });
            assert_eq!(
                o.rows[0].device,
                if matches!(fail, 1 | 2) {
                    0
                } else {
                    0xff02_0000
                }
            );
            assert_eq!(p.diagnostics, usize::from(fail != 0));
            if fail != 0 {
                assert_eq!(result, Err(Error::Allocation(NvStatus(0x51))));
                assert_eq!(o.rows[0].subdevice, 0);
            } else {
                assert_eq!(o.rows[0].subdevice, 0xff03_0000);
                if stop != 0 {
                    assert_eq!(result, Err(Error::Transition));
                    assert_eq!(o.rows[1].subdevice, 0);
                } else {
                    assert_eq!(result, Ok(()));
                    assert_eq!(o.rows[1].subdevice, 0xff03_0001);
                }
            }
        }
    }

    #[test]
    fn copy_sets_only_the_borrowers_bit_and_keeps_its_second_marker() {
        let mut p = Setup::default();
        let mut src = Objects::default();
        src.set_counts(3, 2).unwrap();
        src.flags = 0x1234_8000;
        src.rows[7].device = 44;
        src.markers = [1, 2];
        src.device_child = 71;
        src.client_child = 72;
        let parent = Auxiliary {
            parent: 31,
            group: group::Binding::with_output(32),
            ..Default::default()
        };
        let mut aux = Auxiliary::default();
        let mut o = Objects::default();
        o.set_counts(1, 0).unwrap();
        o.inherit(&mut p, &src, &mut aux, &parent).unwrap();
        assert_eq!((aux.parent, aux.group.output()), (31, 32));
        assert!(aux.group.shared() && o.inherited);
        assert_eq!((o.device_child, o.client_child), (71, 72));
        assert_eq!((o.flags, src.flags), (0x1234_8001, 0x1234_8000));
        assert_eq!((o.markers, o.rows[7].device), ([1, u32::MAX], 44));
        assert_eq!(o.counts(), (3, 2));
        let mut dst = Objects::default();
        dst.set_counts(1, 0).unwrap();
        dst.transfer(&mut p, &mut src);
        assert_eq!((dst.flags, src.flags), (0x1234_8000, 0x1234_8001));
    }

    use crate::rmapi::{memory::control, process::selection};

    impl selection::Policy for Setup {
        fn configured(&self) -> bool {
            true
        }
        fn suppress_child(&self) -> bool {
            self.skip
        }
    }
    impl selection::Provider for Setup {
        fn selector(&self) -> u32 {
            19
        }
        fn control(&mut self, o: &Objects, event: control::Event<'_>) -> NvStatus {
            assert_eq!(o.markers, [19, 37]);
            match event {
                control::Event::Request {
                    packet,
                    parameters,
                    context: execution,
                } => {
                    self.controls += 1;
                    assert_eq!(parameters, &[0; 364]);
                    assert_eq!(execution, &context(0));
                    assert_eq!(
                        (word(packet, 0), word(packet, 4), word(packet, 8)),
                        (101, 0xff1f_0000, 0xc6370104)
                    );
                    put(parameters, 4, 88);
                    if self.query_error {
                        return NvStatus::NOT_SUPPORTED;
                    }
                }
                control::Event::Diagnostic { level, .. } => assert_eq!(level, 4),
                control::Event::Report { command, .. } => assert_eq!(command, 0xc6370104),
            }
            NvStatus::OK
        }
        fn report(&mut self, _: &Objects, category: u32, reason: u32) {
            assert_eq!(reason, 0xb00000);
            assert_eq!(category, [0x40f54821, 0x38f54821][self.reports]);
            self.reports += 1;
        }
    }
    #[test]
    fn early_primary_commit_controls_query_failure_and_retry() {
        for (fail, query_error, skip, expected) in [
            (4, false, false, [u32::MAX, 37]),
            (0, true, false, [19, 37]),
            (5, false, false, [19, u32::MAX]),
            (0, false, true, [19, 37]),
            (0, false, false, [19, 88]),
        ] {
            let mut p = Setup {
                fail,
                query_error,
                skip,
                ..Default::default()
            };
            p.rows[0] = Handles {
                client: 11,
                device: 12,
                subdevice: 0,
            };
            let mut o = Objects::default();
            o.initialize(&mut p, 1).unwrap();
            let f = Fields {
                flags: 0x400,
                client: 13,
                ..Default::default()
            };
            f.open_namespace(
                Slot {
                    node: 12,
                    member: 2,
                },
                0xff02_0000,
                &mut o,
                &mut p,
            )
            .unwrap();
            o.markers[1] = 37;
            let failed = fail != 0 || query_error;
            assert_eq!(o.select(&mut p).is_err(), failed);
            assert_eq!(o.markers, expected);
            assert_eq!(p.controls, usize::from(!skip && fail != 4));
            assert_eq!(p.reports, if failed { 2 } else { 0 });
            if expected[0] != u32::MAX {
                let snapshot = (p.calls, p.controls, p.diagnostics);
                o.select(&mut p).unwrap();
                assert_eq!((p.calls, p.controls, p.diagnostics), snapshot);
                assert_eq!(o.markers, expected);
            }
        }
    }
}
