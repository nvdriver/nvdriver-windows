extern crate std;

use super::*;
use crate::scheduler::{
    ring::{Controller, Event, Get},
    semaphore::{Extension, Layout, Topology},
};
use std::vec::Vec;

#[derive(Default)]
struct Io {
    get: u32,
    events: Vec<Event>,
    data: Vec<(u32, Vec<u32>)>,
}

impl Controller for Io {
    fn sample(&mut self, source: Get) -> u32 {
        self.events.push(Event::Sample(source));
        self.get
    }
    fn issue(&mut self, event: Event) {
        self.events.push(event);
    }
}

impl Writer for Io {
    fn reservation_warning(&mut self) {
        panic!("unexpected reservation warning");
    }
    fn write(&mut self, at: u32, words: &[u32]) {
        self.data.push((at, words.to_vec()));
    }
}

fn channel(role: u32) -> Channel {
    Channel {
        role,
        flags: 0x1023,
        descriptor_flags: 0,
        engine: 1,
        skip_compute_bind: false,
    }
}

fn objects() -> Bindings {
    Bindings {
        inline: Some(0xcd40),
        twod: Some(0x902d),
        copy: Some(0xcab5),
        graphics: Some(0xce97),
        compute: Some(0xcec0),
        software: Some(1),
    }
}

fn issue(p: &mut Program) -> (Buffer, Io) {
    let mut io = Io::default();
    let mut pb = Buffer::new(0xa000_0000, 192, 0, 0, 0).unwrap();
    let mut ring = Ring::new(0xed, 32, 0, 0, 32, true).unwrap();
    p.issue(&mut pb, &mut ring, &mut io).unwrap();
    assert!(p.done());
    p.issue(&mut pb, &mut ring, &mut io).unwrap();
    (pb, io)
}

#[test]
fn extended_view_is_a_single_complete_row_and_cannot_outlive_its_layout() {
    let mut layout = Layout::default();
    let t = Topology {
        nodes: 21,
        engines: 1,
        members: 1,
    };
    let ext = Some(Extension {
        rows: 1,
        columns: 1,
    });
    layout.initialize(t, 16384, 1 << 45, ext).unwrap();
    let notify = |l: &Layout, mode, base, bytes| l.notify_address(mode, base, bytes);
    assert_eq!(notify(&layout, 1, 0x5000, 65536), Some(0x5a00));
    assert_eq!(
        notify(&layout, 4, 0x1_ffff_f800, 0xa20),
        Some(0x2_0000_0200)
    );
    for (mode, base, bytes) in [
        (0, 4096, 65536),
        (2, 4096, 65536),
        (4, 0, 65536),
        (1, 4096, 0xa1f),
        (4, u64::MAX - 0xa00, 65536),
    ] {
        assert_eq!(notify(&layout, mode, base, bytes), None);
    }
    layout.initialize(t, 16384, 1 << 45, None).unwrap();
    assert_eq!(notify(&layout, 1, 4096, 65536), None);
    assert!(layout.initialize(t, 640, 1 << 45, ext).is_err());
    assert_eq!(notify(&layout, 1, 4096, 65536), None);
}

#[test]
fn graphics_uses_alias_and_reserves_more_than_it_writes() {
    let mut p = channel(1)
        .prepare(0, objects(), Some(0x12_0000_0a00))
        .unwrap();
    let (pb, io) = issue(&mut p);
    assert_eq!((pb.cursor(), pb.pending(), pb.credit()), (43, 43, 2));
    assert_eq!(io.data.len(), 2);
    assert_eq!(io.data[0].0, 0);
    assert_eq!(
        io.data[0].1,
        [
            0x2001_4000,
            0xcd40,
            0x2001_6000,
            0x902d,
            0x2001_6222,
            1,
            0x2001_60a4,
            0,
            0x2001_60a7,
            0,
            0x2001_60ab,
            3,
            0x2001_6201,
            0xcf,
            0x2004_6210,
            0,
            1,
            0,
            1,
            0x2004_6214,
            0,
            0,
            0,
            0,
            0x2004_6230,
            0,
            1,
            0,
            1,
            0x2001_8000,
            0xcab5,
            0x2001_0000,
            0xce97,
            0x2002_0041,
            0x12,
            0xa00,
            0x2001_2000,
            0xcec0,
            0x2002_2041,
            0x12,
            0xa00,
        ]
    );
    assert_eq!(io.data[1], (41, [0x2001_a000, 1].to_vec()));
    assert_eq!(
        io.events,
        [
            Event::Fence,
            Event::Slot(0, crate::channels::GpEntry((172u64 << 40) | 0xa000_0000)),
            Event::Fence,
            Event::Put(1),
            Event::Doorbell
        ]
    );
}

#[test]
fn disable_only_compute_binding_and_allow_independent_software_suppression() {
    let mut c = channel(0x24);
    c.flags |= 0x400;
    c.skip_compute_bind = true;
    let mut p = c
        .prepare(
            0,
            Bindings {
                compute: Some(73),
                ..Default::default()
            },
            Some(0x1234),
        )
        .unwrap();
    let (pb, io) = issue(&mut p);
    assert_eq!(io.data[0].1, [0x2002_2041, 0, 0x1234]);
    assert_eq!((pb.cursor(), pb.credit()), (3, 42));
}

#[test]
fn incomplete_bindings_reject_before_writing_and_gates_do_not_flush() {
    let mut c = channel(1);
    assert!(matches!(
        c.prepare(0, objects(), None),
        Err(Error::MissingView)
    ));
    assert!(matches!(
        c.prepare(
            0,
            Bindings {
                compute: None,
                ..objects()
            },
            Some(1)
        ),
        Err(Error::MissingBinding)
    ));
    c.role = 0x1d;
    for o in [
        Bindings {
            copy: None,
            ..objects()
        },
        Bindings {
            software: None,
            ..objects()
        },
    ] {
        assert!(matches!(c.prepare(0, o, None), Err(Error::MissingBinding)));
    }
    c.role = 0x1c;
    assert!(matches!(
        c.prepare(0, objects(), None),
        Err(Error::UnsupportedRole)
    ));
    for (engine, df, f) in [
        (0, 0, 0),
        (1, 0, 0x40),
        (1, 0x80000, 1 << 24),
        (1, 1 << 25, 1 << 24),
    ] {
        c.engine = engine;
        c.descriptor_flags = df;
        c.flags = f;
        let mut p = c.prepare(0, Bindings::default(), None).unwrap();
        let mut pb = Buffer::new(0x10000, 192, 37, 1, 5).unwrap();
        let mut ring = Ring::new(0xed, 32, 0, 0, 32, true).unwrap();
        let mut io = Io::default();
        p.issue(&mut pb, &mut ring, &mut io).unwrap();
        assert!(io.events.is_empty() && io.data.is_empty());
        assert_eq!((pb.cursor(), pb.pending(), pb.credit()), (37, 1, 5));
    }
}

#[test]
fn copy_resumes_between_two_reservations_without_repeating_the_bind() {
    let mut c = channel(0x1d);
    c.flags = 0x1826 | 0x40;
    let mut p = c
        .prepare(
            8,
            Bindings {
                copy: Some(71),
                software: Some(311),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let mut pb = Buffer::new(0x10000, 192, 188, 188, 0).unwrap();
    let mut ring = Ring::new(0xed, 32, 31, 31, 1, true).unwrap();
    let mut io = Io::default();
    assert_eq!(
        p.issue(&mut pb, &mut ring, &mut io),
        Err(RingError::Pending)
    );
    assert_eq!(io.data, [(188, [0x2001_8000, 71].to_vec())]);
    assert_eq!(pb.pending(), 188);
    io.get = 4;
    p.issue(&mut pb, &mut ring, &mut io).unwrap();
    assert!(p.done());
    assert_eq!(io.data.len(), 2);
    assert_eq!(io.data[1], (0, [0x2001_a000, 311].to_vec()));
    assert_eq!(
        io.events.iter().filter(|e| **e == Event::Doorbell).count(),
        2
    );
    assert_eq!(ring.published(), 1);
}

#[test]
fn delegated_walk_orders_wrappers_and_rejects_overfull_sets() {
    let mut slots = Delegated {
        special: Some(17),
        adapter_flags: 1 << 19,
        ..Default::default()
    };
    slots.timed[8] = Some(8);
    slots.plain[1] = Some(18);
    slots.fixed[0] = Some(22);
    let c = channel(2);
    let mut p = c.prepare_delegated(0, &slots, Some(0xa7)).unwrap();
    let (_, io) = issue(&mut p);
    assert_eq!(
        io.data[0].1,
        [
            0x2001_8000,
            8,
            0x2001_8081,
            0x18_6a00,
            0x2001_8000,
            17,
            0x2001_8081,
            0x0fff_ffff,
            0x2001_8000,
            18,
            0x2001_8000,
            22,
            0x2001_8081,
            0x18_6a00
        ]
    );
    slots.plain[2] = Some(777);
    assert!(matches!(
        c.prepare_delegated(0, &slots, Some(1)),
        Err(Error::ReservationExceeded)
    ));
}

#[test]
fn wrapped_software_token_still_has_a_binding() {
    let mut p = channel(0x1d)
        .prepare(
            0,
            Bindings {
                software: Some(0),
                ..objects()
            },
            None,
        )
        .unwrap();
    let (_, io) = issue(&mut p);
    assert_eq!(io.data[1], (2, [0x2001_a000, 0].to_vec()));
}

#[test]
fn present_zero_records_still_emit_methods_and_state() {
    let mut objects = objects();
    objects.copy = Some(0);
    objects.compute = Some(0);
    objects.twod = Some(0);
    let (_, io) = issue(&mut channel(1).prepare(0, objects, Some(1)).unwrap());
    for header in [0x2001_6000, 0x2001_8000, 0x2001_2000] {
        assert!(io.data[0].1.windows(2).any(|w| w == [header, 0]));
    }
    let (_, io) = issue(&mut channel(0x1d).prepare(2, objects, None).unwrap());
    assert_eq!(io.data[0].1, [0x2001_8000, 0]);
    let slots = Delegated {
        special: Some(0),
        ..Default::default()
    };
    let (_, io) = issue(&mut channel(2).prepare_delegated(2, &slots, Some(0)).unwrap());
    assert_eq!(io.data[0].1, [0x2001_8000, 0, 0x2001_8081, 0x0fff_ffff]);
}
