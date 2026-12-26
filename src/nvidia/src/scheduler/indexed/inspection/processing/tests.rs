use super::super::{alternate::Groups, resources::View};
use super::*;
use crate::{
    rmapi::memory::aliases::Channel,
    scheduler::{
        indexed::inspection::emission::Routing,
        push::Writer,
        ring::{Controller, Event, Get},
        semaphore::{Layout, Topology},
    },
};
extern crate std;
use std::vec::Vec;

#[derive(Default)]
struct Port {
    last_only: bool,
    disabled: bool,
    mask: u32,
    get: u32,
    reports: u32,
    checks: u32,
    events: u32,
    repeats: u32,
    words: Vec<u32>,
}
impl Controller for Port {
    fn sample(&mut self, _: Get) -> u32 {
        self.get
    }
    fn issue(&mut self, _: Event) {}
}
impl Writer for Port {
    fn reservation_warning(&mut self) {
        panic!("unexpected reservation warning");
    }
    fn write(&mut self, _: u32, w: &[u32]) {
        self.words.extend_from_slice(w);
    }
}
impl Routing for Port {
    fn flags_c2c(&self) -> u8 {
        128
    }
    fn flags_3b6c(&self) -> u8 {
        4
    }
    fn diagnostic(&mut self) {
        panic!()
    }
    fn member_mapping(&self) -> bool {
        true
    }
}
impl Access for Port {
    fn per_member(&mut self) -> bool {
        true
    }
    fn cap66(&mut self) -> bool {
        true
    }
}
impl View for Port {
    type Resource = u8;
    fn flags_8a68(&self) -> u32 {
        0
    }
    fn sources(&self) -> u32 {
        4
    }
    fn count(&self, _: u32) -> u32 {
        1
    }
    fn destination(&self, _: u32, _: u32) -> u32 {
        0
    }
    fn blocked(&self, _: u32) -> u32 {
        0
    }
    fn capacity(&self) -> u32 {
        1
    }
    fn entry(&self, h: u32, _: u32) -> Option<u8> {
        assert_eq!(h, 0);
        Some(7)
    }
    fn kind(&self, _: u8) -> u32 {
        1
    }
    fn state(&self, _: u8) -> u32 {
        1
    }
    fn head(&self, _: u8) -> u32 {
        1
    }
    fn key(&self, _: u8, j: u32) -> u32 {
        if j == 0 || (!self.last_only && j >= 62) {
            11
        } else {
            0
        }
    }
    fn attributes(&self, _: u8, _: u32) -> u32 {
        8
    }
}
impl Groups for Port {
    fn destinations(&mut self) -> u32 {
        1
    }
    fn load_fence(&mut self) {}
    fn members(&self) -> u32 {
        2
    }
}
impl Alternate for Port {
    fn alternate(&mut self, g: u32, r: &mut Option<u8>, ix: &mut u32) -> bool {
        assert_eq!((g, *r, *ix), (0, Some(7), u32::MAX));
        self.repeats += 1;
        true
    }
}
impl Busy<u8> for Port {
    fn busy(&mut self, _: Record<u8>) -> bool {
        self.checks += 1;
        false
    }
}
impl Device for Port {
    fn second_key(&mut self, id: u64) -> u32 {
        assert_eq!(id, 3);
        9
    }
    fn paired_key(&self, _: u8, _: u32) -> u32 {
        9
    }
    fn member_mask(&self, _: u8, j: u32) -> u32 {
        if j == 62 {
            3
        } else {
            self.mask
        }
    }
    fn flags(&self, _: u8, _: u32) -> u32 {
        9
    }
    fn report(&mut self, c: u32, r: u32) {
        assert_eq!((c, r), (0x389ef0b8, 0x7da0000));
        self.reports += 1;
    }
    fn enabled(&self, t: Record<u8>) -> bool {
        t.slot != 0 || !self.disabled
    }
    fn data(&self, t: Record<u8>) -> Data {
        assert_eq!((t.index, t.slot), (63, 1));
        Data {
            words: 0x40000008,
            value: 17,
        }
    }
    fn event(&mut self, t: Record<u8>, src: Option<u64>, key: u32, value: u32) {
        assert_eq!((t.resource, src, key, value), (7, Some(3), 11, 17));
        self.events += 1;
    }
    fn fallback_present(&self, _: u32) -> bool {
        panic!()
    }
    fn fallback(&mut self, _: u32, _: u32, _: u32, _: u32) -> Option<Data> {
        panic!()
    }
}

fn setup() -> (Channel, Layout) {
    let mut l = Layout::default();
    l.initialize(
        Topology {
            nodes: 1,
            engines: 2,
            members: 2,
        },
        16384,
        1 << 45,
        None,
    )
    .unwrap();
    let mut c = Channel {
        scheduler: 0x7000,
        secondary: 0x8000,
        ..Default::default()
    };
    c.members[1] = 0x9000;
    (c, l)
}
fn start<'a>(p: &mut Port, c: &'a Channel, l: &'a Layout) -> Processing<'a, u8> {
    let f = Private {
        resource_keys: [5, 0, 11, 0],
        key_source: Some(3),
        ..Default::default()
    };
    Processing::begin(
        p,
        &f,
        0,
        Targets {
            layout: l,
            channel: c,
            scheduler_bytes: 65536,
            secondary_bytes: 64,
            node: 0,
        },
    )
    .unwrap()
}

#[test]
fn repeat_keeps_the_original_resource_without_replaying_the_event() {
    let (c, l) = setup();
    let mut p = Port {
        get: 1,
        mask: 2,
        ..Default::default()
    };
    let mut b = Buffer::new(0x400000, 120, 112, 112, 8).unwrap();
    let mut r = Ring::new(4, 8, 0, 0, 1, false).unwrap();
    let mut job = start(&mut p, &c, &l);
    for _ in 0..2 {
        assert_eq!(job.advance(&mut p, &mut b, &mut r), Err(RingError::Pending));
        assert_eq!((p.events, p.repeats, p.checks), (1, 0, 1));
        assert_eq!(p.words, [0x20050017, 0x9020, 0, 17, 0, 3]);
    }
    p.get = 5;
    for _ in 0..2 {
        job.advance(&mut p, &mut b, &mut r).unwrap();
    }
    assert_eq!((p.events, p.repeats, p.checks), (1, 1, 2));
    assert_eq!(p.words.len(), 18);
    assert_eq!(&p.words[..9], &p.words[9..]);
}
#[test]
fn rejected_first_pair_and_disabled_slot_do_not_fall_back_to_older_records() {
    let (c, l) = setup();
    for (mask, disabled, last_only) in [(0, false, false), (3, true, false), (3, false, true)] {
        let mut p = Port {
            mask,
            disabled,
            last_only,
            ..Default::default()
        };
        let mut b = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
        let mut r = Ring::new(4, 8, 0, 0, 8, false).unwrap();
        start(&mut p, &c, &l)
            .advance(&mut p, &mut b, &mut r)
            .unwrap();
        assert_eq!(p.reports, if last_only { 2 } else { 0 });
        assert_eq!((p.events, p.checks, b.cursor()), (0, 0, 0));
    }
}
