//! Submit through the initialized controller. Buffer and ring cursors are
//! exclusive to this producer. PUT records publication only.
use super::State;
use crate::scheduler::{
    bind::Program,
    push::{Buffer, Writer},
    ring::{Controller, Event, Get, Ring, RingError},
    staging::{self, Report},
};

/// The mapping owner supplies synchronous volatile accesses to its
/// pinned views, including the token and the member-specific window.
/// `fence` orders the preceding stores before subsequent publication.
pub trait Access {
    fn reservation_warning(&mut self);
    fn read(&mut self, address: u64) -> u32;
    fn write(&mut self, address: u64, value: u32);
    fn descriptor(&mut self, address: u64, value: u64);
    fn fence(&mut self);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Idle,
    Layout,
    Ring(RingError),
}

struct Cursors {
    buffer: Buffer,
    ring: Ring,
}

struct Active {
    cursors: Cursors,
    program: Program,
}

#[must_use]
pub struct Producer {
    state: State,
    active: Option<Active>,
    transferring: bool,
}

impl Producer {
    pub fn new(state: State) -> Self {
        Self {
            state,
            active: None,
            transferring: false,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn pending(&self) -> bool {
        self.active.is_some() || self.transferring
    }

    /// The owner must pin the complete GP, PB, tracking and USERD
    /// extents. Validate the corresponding address arithmetic before
    /// issuing any operation, including the first method store.
    #[inline(never)]
    fn cursors(&self) -> Result<Cursors, Error> {
        if self.pending() {
            return Err(Error::Busy);
        }
        let s = &self.state;
        let usable = s.words.checked_sub(64).ok_or(Error::Layout)?;
        let extent = 4 * u64::from(usable);
        if s.pb_cpu == 0
            || s.pb_cpu & 3 != 0
            || s.pb_cpu.checked_add(extent) != Some(s.threshold)
            || s.gp_cpu == 0
            || s.gp_cpu & 7 != 0
            || s.gp_cpu.checked_add(8 * u64::from(s.capacity)).is_none()
            || s.userd == 0
            || s.userd & 3 != 0
            || s.userd.checked_add(0x90).is_none()
            || s.capacity < 2
            || (s.flags & 0x20 != 0
                && s.doorbell != 0
                && (s.token == 0 || s.token & 3 != 0 || s.doorbell & 3 != 0))
        {
            return Err(Error::Layout);
        }
        if s.flags & 0x40 != 0 {
            tracking(s).ok_or(Error::Layout)?;
        }
        let offset = |pointer: u64| {
            if pointer < s.pb_cpu || pointer > s.threshold || pointer & 3 != 0 {
                return Err(Error::Layout);
            }
            Ok(((pointer - s.pb_cpu) / 4) as u32)
        };
        let buffer = Buffer::new(
            s.pb_gpu,
            usable,
            offset(s.cursor)?,
            offset(s.start)?,
            s.remaining,
        )
        .map_err(Error::Ring)?;
        let ring = Ring::new(
            s.flags,
            s.capacity,
            s.put,
            s.published,
            s.free,
            s.doorbell != 0,
        )
        .map_err(Error::Ring)?;
        Ok(Cursors { buffer, ring })
    }

    pub fn begin(&mut self, program: Program) -> Result<(), Error> {
        self.active = Some(Active {
            cursors: self.cursors()?,
            program,
        });
        Ok(())
    }

    /// Transfer through the same mapped queue as the binding program.
    /// The source and padding allocations must remain pinned by the
    /// caller. Dropping a partially issued transfer leaves the producer
    /// busy until channel teardown.
    #[inline(never)]
    pub fn address<'a>(&'a mut self, request: staging::Request<'a>) -> Result<Transfer<'a>, Error> {
        self.transfer(request, None)
    }

    /// E4D860 requires the inline object bound to this controller.
    pub fn nested<'a>(
        &'a mut self,
        request: staging::Request<'a>,
        inline: staging::Inline<'a>,
    ) -> Result<Transfer<'a>, Error> {
        self.transfer(request, Some(inline))
    }

    #[inline(never)]
    fn transfer<'a>(
        &'a mut self,
        request: staging::Request<'a>,
        inline: Option<staging::Inline<'a>>,
    ) -> Result<Transfer<'a>, Error> {
        let cursors = self.cursors()?;
        let s = &self.state;
        if s.gp_gpu == 0
            || s.gp_gpu.checked_add(8 * u64::from(s.capacity)).is_none()
            || ((request.reserve != 0 || inline.is_some()) && request.padding == 0)
        {
            return Err(Error::Layout);
        }
        let operation = match inline {
            None => request.address(s.gp_gpu),
            Some(input) => request.nested(s.gp_gpu, input),
        }
        .map_err(Error::Ring)?;
        Ok(Transfer {
            producer: self,
            cursors,
            operation,
        })
    }

    /// On Pending, retry this call with the same pinned views. The
    /// current program retains the wrap, flush and reservation phases.
    /// No command is reissued while waiting for a free GP entry.
    #[inline(never)]
    pub fn issue(&mut self, io: &mut impl Access) -> Result<(), Error> {
        let active = self.active.as_mut().ok_or(Error::Idle)?;
        let mut mapped = Mapped::new(&self.state, io)?;
        let result = active.program.issue(
            &mut active.cursors.buffer,
            &mut active.cursors.ring,
            &mut mapped,
        );
        active.cursors.update(&mut self.state);
        result.map_err(Error::Ring)?;
        self.active = None;
        Ok(())
    }
}

#[must_use]
pub struct Transfer<'a> {
    producer: &'a mut Producer,
    cursors: Cursors,
    operation: staging::Operation<'a>,
}

impl Transfer<'_> {
    pub fn state(&self) -> &State {
        self.producer.state()
    }

    #[inline(never)]
    pub fn advance(&mut self, io: &mut (impl Access + Report)) -> Result<Option<u32>, Error> {
        use crate::paging::table::Tracking;
        let s = &mut self.producer.state;
        let mut tracking = Tracking {
            base: s.tracking,
            rows: s.rows,
            next: s.sequence,
        };
        let mut mapped = Mapped::new(s, io)?;
        let result = self.operation.advance(
            &mut self.cursors.buffer,
            &mut self.cursors.ring,
            &mut tracking,
            &mut mapped,
        );
        self.cursors.update(s);
        s.sequence = tracking.next;
        self.producer.transferring = result.is_err();
        result.map_err(Error::Ring)
    }
}

impl<'a, I> Mapped<'a, I> {
    fn new(s: &'a State, io: &'a mut I) -> Result<Self, Error> {
        let track = if s.flags & 0x40 != 0 {
            tracking(s).ok_or(Error::Layout)?
        } else {
            0
        };
        Ok(Self {
            state: s,
            track,
            io,
        })
    }
}

impl<I: Report> Report for Mapped<'_, I> {
    fn invalid(&mut self, reason: staging::Failure) {
        self.io.invalid(reason)
    }
    fn diagnostic(&mut self) {
        self.io.diagnostic()
    }
}

impl Cursors {
    fn update(&self, s: &mut State) {
        let buffer = &self.buffer;
        let ring = &self.ring;
        s.cursor = s.pb_cpu + 4 * u64::from(buffer.cursor());
        s.start = s.pb_cpu + 4 * u64::from(buffer.pending());
        s.remaining = buffer.credit();
        s.put = ring.staged();
        s.published = ring.published();
        s.free = ring.free();
        if let Some(get) = ring.sampled() {
            s.get = get;
        }
    }
}

fn tracking(s: &State) -> Option<u64> {
    if s.tracking == 0 || s.rows <= 2 {
        return None;
    }
    let start = s.pb_cpu.checked_sub(u64::from(s.rows) * 32)?;
    (start != 0).then_some(start + 64)
}

struct Mapped<'a, I> {
    state: &'a State,
    io: &'a mut I,
    track: u64,
}
impl<I: Access> Controller for Mapped<'_, I> {
    fn sample(&mut self, source: Get) -> u32 {
        self.io.read(match source {
            Get::Userd => self.state.userd + 0x88,
            Get::Tracking => self.track,
        })
    }
    fn issue(&mut self, event: Event) {
        let s = self.state;
        match event {
            Event::Fence => self.io.fence(),
            Event::Slot(index, entry) => {
                self.io.descriptor(s.gp_cpu + 8 * u64::from(index), entry.0)
            }
            Event::Put(value) => self.io.write(s.userd + 0x8c, value),
            Event::ReadBack => {
                self.io.read(s.userd + 0x8c);
            }
            Event::Doorbell => {
                let token = self.io.read(s.token);
                self.io.write(s.doorbell, token);
            }
            Event::Sample(source) => {
                self.sample(source);
            }
        }
    }
}
impl<I: Access> Writer for Mapped<'_, I> {
    fn reservation_warning(&mut self) {
        self.io.reservation_warning();
    }
    fn write(&mut self, offset: u32, words: &[u32]) {
        let start = self.state.pb_cpu + 4 * u64::from(offset);
        for (i, &value) in words.iter().enumerate() {
            self.io.write(start + 4 * i as u64, value);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::scheduler::bind::{Bindings, Channel};
    use std::vec::Vec;

    #[derive(Default)]
    struct Bus {
        get: u32,
        ops: Vec<(u64, u64)>,
    }
    impl Access for Bus {
        fn reservation_warning(&mut self) {
            self.ops.push((u64::MAX - 2, 0));
        }
        fn read(&mut self, address: u64) -> u32 {
            let value = match address {
                0x8040 => self.get,
                0x208c => 1,
                0x1000 => 19,
                _ => panic!(),
            };
            self.ops.push((address, u64::from(value)));
            value
        }
        fn write(&mut self, a: u64, v: u32) {
            self.ops.push((a, u64::from(v)));
        }
        fn descriptor(&mut self, a: u64, v: u64) {
            self.ops.push((a, v));
        }
        fn fence(&mut self) {
            self.ops.push((0, 0));
        }
    }
    fn initial() -> State {
        State {
            flags: 0x170,
            rows: 4,
            userd: 0x2000,
            doorbell: 0x3090,
            token: 0x1000,
            words: 256,
            pb_cpu: 0x8080,
            pb_gpu: 0x750060080,
            threshold: 0x8380,
            cursor: 0x8080,
            start: 0x8080,
            capacity: 32,
            gp_cpu: 0x4000,
            tracking: 0x750060000,
            ..State::default()
        }
    }
    fn program() -> Program {
        Channel {
            role: 0x1d,
            descriptor_flags: 0x1020e,
            engine: 13,
            flags: 0x1826,
            skip_compute_bind: false,
        }
        .prepare(
            2,
            Bindings {
                copy: Some(0xcab5),
                software: Some(1),
                ..Default::default()
            },
            None,
        )
        .unwrap()
    }
    #[test]
    fn stalled_publication_preserves_cursor_and_resumes_without_reissuing() {
        let mut p = Producer::new(initial());
        let mut bus = Bus {
            get: 1,
            ..Default::default()
        };
        p.begin(program()).unwrap();
        assert_eq!(p.issue(&mut bus), Err(Error::Ring(RingError::Pending)));
        assert_eq!(
            (
                p.state().cursor,
                p.state().start,
                p.state().get,
                p.state().free
            ),
            (0x8090, 0x8080, 1, 1)
        );
        assert_eq!(p.begin(program()), Err(Error::Busy));
        bus.get = u32::MAX;
        p.issue(&mut bus).unwrap();
        assert_eq!(p.issue(&mut bus), Err(Error::Idle));
        assert_eq!(
            bus.ops,
            [
                (0x8080, 0x20018000),
                (0x8084, 0xcab5),
                (0x8088, 0x2001a000),
                (0x808c, 1),
                (0, 0),
                (0x8040, 1),
                (0x8040, 1),
                (0x8040, u64::from(u32::MAX)),
                (0x4000, 0x1007_5006_0080),
                (0, 0),
                (0x208c, 1),
                (0x208c, 1),
                (0x1000, 19),
                (0x3090, 19),
            ]
        );
        let s = p.state();
        assert_eq!(
            (s.published, s.put, s.free, s.get, s.start),
            (1, 1, 31, 0, s.cursor)
        );
    }

    #[test]
    fn missing_credit_storage_and_invalid_mapping_cannot_begin() {
        for s in [
            State {
                rows: 2,
                ..initial()
            },
            State {
                threshold: 0x8384,
                ..initial()
            },
            State {
                gp_cpu: u64::MAX - 7,
                ..initial()
            },
            State {
                token: 0,
                ..initial()
            },
            State {
                start: 0x807c,
                ..initial()
            },
        ] {
            let mut p = Producer::new(s);
            assert_eq!(p.begin(program()), Err(Error::Layout));
            assert!(!p.pending());
        }
    }
    impl Report for Bus {
        fn invalid(&mut self, why: staging::Failure) {
            let staging::Failure::Capacity {
                available,
                required,
            } = why
            else {
                panic!()
            };
            self.ops.push((
                u64::MAX - 1,
                (u64::from(available) << 32) | u64::from(required),
            ));
        }
        fn diagnostic(&mut self) {
            self.ops.push((u64::MAX, 0));
        }
    }

    fn address_request() -> staging::Request<'static> {
        staging::Request {
            source: 0x20_ffff_fff0,
            ranges: &[staging::Range { first: 0, count: 4 }],
            padding: 0x22_0000_1000,
            reserve: 4,
            descriptor_flags: 0x1020e,
        }
    }

    #[test]
    fn wrap_splits_copy_and_leaves_device_slots_unwritten() {
        let mut p = Producer::new(State {
            gp_gpu: 0x23_ffff_ffc0,
            put: 24,
            published: 24,
            free: 32,
            ..initial()
        });
        let mut bus = Bus::default();
        let mut a = p.address(address_request()).unwrap();
        assert_eq!(a.advance(&mut bus), Ok(Some(1)));
        let n = bus.ops.len();
        assert_eq!(a.advance(&mut bus), Ok(Some(1)));
        assert_eq!(bus.ops.len(), n);
        let s = a.state();
        assert_eq!((s.put, s.published, s.free), (2, 2, 22));
        let words: Vec<_> = bus
            .ops
            .iter()
            .filter_map(|&(address, v)| (0x8080..0x8380).contains(&address).then_some(v))
            .collect();
        assert_eq!(
            &words[13..23],
            &[
                0x20018106, 2, 0x20028100, 0x20, 0xfffffff0, 0x20028102, 0x24, 0xb0, 0x200180c0,
                0x586
            ]
        );
        assert_eq!(
            &words[23..33],
            &[0x20018106, 2, 0x20028100, 0x21, 0, 0x20028102, 0x23, 0xffffffc0, 0x200180c0, 0x586]
        );
        let slots: Vec<_> = bus
            .ops
            .iter()
            .filter(|&&(address, _)| (0x4000..0x4100).contains(&address))
            .map(|&(address, _)| (address - 0x4000) / 8)
            .collect();
        assert_eq!(slots, [24, 25, 26, 27, 28, 29]);
    }

    #[test]
    fn capacity_rejection_keeps_setup_and_reports_before_diagnostic() {
        let mut p = Producer::new(State {
            gp_gpu: 0x1700_0000,
            ..initial()
        });
        let mut bus = Bus::default();
        let mut request = address_request();
        request.reserve = 27;
        let mut a = p.address(request).unwrap();
        assert_eq!(a.advance(&mut bus), Ok(None));
        assert_eq!(a.state().cursor, 0x8080 + 13 * 4);
        assert_eq!(
            &bus.ops[13..],
            &[(u64::MAX - 1, (32 << 32) | 33), (u64::MAX, 0)]
        );
        assert_eq!(a.state().published, 0);
    }

    #[test]
    fn insufficient_credit_after_pb_wrap_resumes_at_the_sample() {
        let mut p = Producer::new(State {
            gp_gpu: 0x1700_0000,
            free: 10,
            cursor: 0x8380 - 22 * 4,
            start: 0x8380 - 22 * 4,
            ..initial()
        });
        let mut bus = Bus {
            get: 2,
            ..Bus::default()
        };
        let mut a = p.address(address_request()).unwrap();
        assert_eq!(a.advance(&mut bus), Err(Error::Ring(RingError::Pending)));
        let s = a.state();
        assert_eq!(
            (s.cursor, s.start, s.put, s.published, s.free, s.remaining),
            (0x8080, 0x8080, 1, 1, 1, 36)
        );
        let n = bus.ops.len();
        bus.get = u32::MAX;
        assert_eq!(a.advance(&mut bus), Ok(Some(10)));
        assert_eq!(bus.ops[n], (0x8040, u64::from(u32::MAX)));
        assert_eq!(bus.ops.iter().filter(|&&(_, v)| v == 0x20018104).count(), 1);
        assert!(!p.pending());
    }

    #[test]
    fn abandoned_pending_transfer_cannot_be_replaced_by_binding() {
        let mut p = Producer::new(State {
            gp_gpu: 0x1700_0000,
            ..initial()
        });
        let mut bus = Bus {
            get: 1,
            ..Bus::default()
        };
        assert_eq!(
            p.address(address_request()).unwrap().advance(&mut bus),
            Err(Error::Ring(RingError::Pending))
        );
        assert!(p.pending());
        assert_eq!(p.begin(program()), Err(Error::Busy));
    }
}
