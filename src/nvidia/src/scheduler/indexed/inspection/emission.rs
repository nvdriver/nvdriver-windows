//! DA82F0. A resource update is followed by a separate completion
//! address. Each reservation can independently publish prior commands.
use crate::{
    rmapi::memory::aliases::Channel,
    scheduler::{
        push::{semaphore, Buffer, Writer},
        ring::{Ring, RingError},
        semaphore::Layout,
    },
};

pub trait Routing {
    fn flags_c2c(&self) -> u8;
    fn flags_3b6c(&self) -> u8;
    fn diagnostic(&mut self);
    fn member_mapping(&self) -> bool;
}

pub(super) fn cross_member(io: &mut impl Routing) -> bool {
    if io.flags_c2c() & 128 == 0 {
        return false;
    }
    if io.flags_3b6c() & 4 == 0 {
        io.diagnostic();
    }
    io.member_mapping()
}

pub trait Access: Routing + Writer {
    fn per_member(&mut self) -> bool;
    fn cap66(&mut self) -> bool;
}

/// The channel owner holds both VA mappings and the controller
/// exclusively through the last commit, including a stalled resume.
#[derive(Clone, Copy)]
pub struct Targets<'a> {
    pub channel: &'a Channel,
    pub layout: &'a Layout,
    pub scheduler_bytes: u64,
    pub secondary_bytes: u64,
    pub node: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Update {
    pub offset: u32,
    pub value: u32,
    pub member: u32,
    pub slot: u32,
}

enum Step {
    Data,
    Completion,
    Done,
}

#[must_use]
pub struct Emission<'a> {
    targets: Targets<'a>,
    data: u64,
    completion_offset: u64,
    mode: u32,
    value: u32,
    step: Step,
}

fn address(base: u64, offset: u64, len: u64) -> Result<u64, RingError> {
    if base == 0
        || (base | offset) & 3 != 0
        || offset.checked_add(4).is_none_or(|end| end > len)
        || base.checked_add(len - 1).is_none()
    {
        return Err(RingError::InvalidInterval);
    }
    Ok(base + offset)
}

impl<'a> Targets<'a> {
    pub fn begin(self, u: Update, io: &mut impl Access) -> Result<Emission<'a>, RingError> {
        let completion_offset = self
            .layout
            .member_completion(self.node, u.member, u.slot, self.scheduler_bytes)
            .ok_or(RingError::InvalidCursor)?;
        address(
            self.channel.scheduler,
            completion_offset,
            self.scheduler_bytes,
        )?;
        let mut base = self.channel.secondary;
        if io.per_member() && u.member != u.slot && cross_member(io) {
            base = *self
                .channel
                .members
                .get(u.slot as usize)
                .ok_or(RingError::InvalidCursor)?;
        }
        let data = address(base, u64::from(u.offset), self.secondary_bytes)?;
        Ok(Emission {
            targets: self,
            data,
            completion_offset,
            mode: if io.cap66() { 3 } else { 4 },
            value: u.value,
            step: Step::Data,
        })
    }
}

impl Emission<'_> {
    pub fn advance(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        io: &mut impl Access,
    ) -> Result<(), RingError> {
        if matches!(self.step, Step::Data) {
            buffer.reserve(ring, io, 6)?;
            let (words, n) = semaphore(ring.flags() & 4 != 0, 0, self.data, self.value, self.mode);
            buffer.commit(io, &words[..n])?;
            self.step = Step::Completion;
        }
        if matches!(self.step, Step::Completion) {
            let dest = self.targets.channel.scheduler + self.completion_offset;
            buffer.reserve(ring, io, 3)?;
            let (lo, hi) = (dest as u32, (dest >> 32) as u32);
            let words = if io.cap66() {
                [0x2002_0017, lo, hi]
            } else {
                [0x2002_0004, hi, lo]
            };
            buffer.commit(io, &words)?;
            self.step = Step::Done;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::scheduler::{
        ring::{Controller, Event, Get},
        semaphore::Topology,
    };
    use std::vec::Vec;
    #[derive(Default)]
    struct Bus {
        get: u32,
        cap: bool,
        samples: usize,
        diagnostics: usize,
        writes: Vec<(u32, Vec<u32>)>,
        fence: usize,
    }
    impl Routing for Bus {
        fn flags_c2c(&self) -> u8 {
            128
        }
        fn flags_3b6c(&self) -> u8 {
            0
        }
        fn diagnostic(&mut self) {
            self.diagnostics += 1;
        }
        fn member_mapping(&self) -> bool {
            true
        }
    }
    impl Controller for Bus {
        fn sample(&mut self, _: Get) -> u32 {
            self.get
        }
        fn issue(&mut self, e: Event) {
            if matches!(e, Event::Fence) {
                self.fence += 1;
            }
        }
    }
    impl Writer for Bus {
        fn reservation_warning(&mut self) {
            panic!("unexpected reservation warning");
        }
        fn write(&mut self, at: u32, data: &[u32]) {
            self.writes.push((at, data.to_vec()));
        }
    }
    impl Access for Bus {
        fn per_member(&mut self) -> bool {
            true
        }
        fn cap66(&mut self) -> bool {
            self.samples += 1;
            self.cap
        }
    }
    fn setup() -> (Channel, Layout) {
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 2,
                    engines: 3,
                    members: 2,
                },
                16384,
                1 << 45,
                None,
            )
            .unwrap();
        let mut c = Channel {
            scheduler: 0x8_ffff_fff0,
            secondary: 0x7_0000_0000,
            ..Default::default()
        };
        c.members[1] = 0x1_ffff_fff0;
        (c, layout)
    }
    fn targets<'a>(c: &'a Channel, l: &'a Layout) -> Targets<'a> {
        Targets {
            channel: c,
            layout: l,
            node: 1,
            scheduler_bytes: 65536,
            secondary_bytes: 64,
        }
    }
    const UPDATE: Update = Update {
        member: 0,
        slot: 1,
        value: 15,
        offset: 32,
    };

    #[test]
    fn second_reservation_stalls_before_fresh_capability_and_does_not_reissue_data() {
        let (c, l) = setup();
        let mut bus = Bus {
            get: 1,
            ..Default::default()
        };
        let mut r = Ring::new(4, 8, 0, 0, 1, false).unwrap();
        let mut b = Buffer::new(0x400000, 120, 112, 112, 8).unwrap();
        let mut op = targets(&c, &l).begin(UPDATE, &mut bus).unwrap();
        for _ in 0..2 {
            assert_eq!(
                op.advance(&mut b, &mut r, &mut bus),
                Err(RingError::Pending)
            );
            assert_eq!(
                (bus.samples, bus.diagnostics, bus.writes.len(), bus.fence),
                (1, 1, 1, 1)
            );
        }
        assert_eq!(bus.writes[0], (112, std::vec![0x20050017, 16, 2, 15, 0, 4]));
        bus.get = 4;
        bus.cap = true;
        op.advance(&mut b, &mut r, &mut bus).unwrap();
        op.advance(&mut b, &mut r, &mut bus).unwrap();
        let dest = c.scheduler + l.offsets(1, 1, 0, 65536).unwrap().completion;
        assert_eq!(
            bus.writes[1],
            (0, std::vec![0x20020017, dest as u32, (dest >> 32) as u32])
        );
        assert_eq!(
            (
                bus.samples,
                bus.diagnostics,
                bus.writes.len(),
                b.cursor(),
                b.credit()
            ),
            (2, 1, 2, 3, 0)
        );
    }

    #[test]
    fn narrow_format_reserves_six_and_completion_uses_independent_address_order() {
        let (c, l) = setup();
        let mut bus = Bus {
            cap: true,
            ..Default::default()
        };
        let mut r = Ring::new(0, 8, 0, 0, 8, false).unwrap();
        let mut b = Buffer::new(0x400000, 120, 114, 114, 0).unwrap();
        let mut op = targets(&c, &l)
            .begin(Update { slot: 0, ..UPDATE }, &mut bus)
            .unwrap();
        bus.cap = false;
        op.advance(&mut b, &mut r, &mut bus).unwrap();
        assert_eq!(bus.writes[0], (0, std::vec![0x20040004, 7, 32, 15, 3]));
        assert_eq!(
            (
                bus.writes[1].0,
                bus.writes[1].1[0],
                b.cursor(),
                bus.diagnostics
            ),
            (5, 0x20020004, 8, 0)
        );
    }

    #[test]
    fn invalid_mapping_or_rank_rejected_before_reservation() {
        let (mut c, l) = setup();
        let mut bus = Bus::default();
        assert!(targets(&c, &l)
            .begin(Update { slot: 2, ..UPDATE }, &mut bus)
            .is_err());
        assert!(targets(&c, &l)
            .begin(
                Update {
                    offset: 64,
                    ..UPDATE
                },
                &mut bus
            )
            .is_err());
        c.members[1] = 0;
        assert!(targets(&c, &l).begin(UPDATE, &mut bus).is_err());
        c.scheduler = u64::MAX - 3;
        assert!(targets(&c, &l)
            .begin(Update { slot: 0, ..UPDATE }, &mut bus)
            .is_err());
        assert_eq!(bus.samples, 0);
    }
}
