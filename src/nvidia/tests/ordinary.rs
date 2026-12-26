//! Synthetic E37C80 transitions. Slot and cursor events never count as retirement.
use nv_win_core::{
    channels::GpEntry,
    scheduler::{
        copy::ordinary::*,
        push::Buffer,
        ring::{Controller, Event, Get, Ring, RingError},
    },
};

const fn marker(kind: u64, count: u64, index: u64) -> u64 {
    (count << 42) | (3 << 40) | (kind << 32) | index
}

#[derive(Default)]
struct Bus {
    words: Vec<u64>,
    reads: Vec<u32>,
    events: Vec<Event>,
    cursors: Vec<u32>,
    initial: Vec<u32>,
    samples: Vec<u32>,
    modes: Vec<bool>,
    released: Vec<u32>,
    operated: Vec<u32>,
    diagnostic: usize,
    fences: usize,
    starts: usize,
    ends: usize,
    owner_missing: bool,
    fail: bool,
    bytes: u64,
    blocked: bool,
}
impl Controller for Bus {
    fn sample(&mut self, g: Get) -> u32 {
        self.events.push(Event::Sample(g));
        self.samples.pop().unwrap()
    }
    fn issue(&mut self, e: Event) {
        self.events.push(e)
    }
}
impl Device for Bus {
    fn member(&mut self) -> u32 {
        3
    }
    fn engine(&mut self) -> Option<u8> {
        Some(1)
    }
    fn enabled(&mut self) -> bool {
        self.modes.pop().unwrap_or(true)
    }
    fn base(&mut self) -> u64 {
        0x400000
    }
    fn start(&mut self) -> u32 {
        self.starts += 1;
        4
    }
    fn end(&mut self) -> u32 {
        self.ends += 1;
        84
    }
    fn count(&mut self) -> u32 {
        self.words.len() as u32
    }
    fn read(&mut self, i: u32) -> Result<u64, RingError> {
        self.reads.push(i);
        self.words
            .get(i as usize)
            .copied()
            .ok_or(RingError::InvalidInterval)
    }
    fn write(&mut self, i: u32, x: u64) {
        self.words[i as usize] = x
    }
    fn initial(&mut self, n: u32) {
        self.initial.push(n)
    }
    fn cursor(&mut self, n: u32) {
        self.cursors.push(n)
    }
    fn load_fence(&mut self) {
        self.fences += 1
    }
    fn diagnostic(&mut self) {
        self.diagnostic += 1
    }
    fn absolute_flag(&mut self) -> bool {
        true
    }
    fn manager(&mut self) -> bool {
        true
    }
    fn cap51(&mut self) -> bool {
        true
    }
    fn global(&mut self) -> bool {
        true
    }
    fn slot(&mut self, _: u32, g: u32) -> Result<Slot, RingError> {
        assert_eq!(g, 3);
        Ok(Slot {
            mode: 4,
            owned: !self.owner_missing,
        })
    }
    fn ready(&mut self, _: u32) -> bool {
        true
    }
    fn resolve(&mut self, _: u32, _: u32) -> Resolution {
        assert!(!self.owner_missing);
        Resolution {
            status: if self.fail { 0xc01e0001 } else { 0 },
            base: 0x2000,
            extent: 128,
            offset: 7,
            bytes: self.bytes,
        }
    }
    fn release(&mut self, i: u32) {
        self.released.push(i)
    }
    fn operate(&mut self, i: u32, g: u32) -> Result<(), RingError> {
        assert_eq!(g, 3);
        if self.blocked {
            return Err(RingError::Pending);
        }
        self.operated.push(i);
        self.words[i as usize] ^= 0xfeed;
        Ok(())
    }
}
fn buffer() -> Buffer {
    Buffer::new(0x800000, 512, 0, 0, 0).unwrap()
}

#[test]
fn absolute_and_relative_limits_are_rechecked_and_have_distinct_stops() {
    let mut io = Bus {
        words: vec![
            0x540000400051,
            0,
            0x40000000004,
            0x80000000050,
            0x40000000054,
            marker(8, 2, 0),
        ],
        modes: vec![false, false, false, true, true, true],
        ..Bus::default()
    };
    let mut ring = Ring::new(0, 8, 7, 7, 8, false).unwrap();
    Walk::begin(&mut io)
        .advance(&mut buffer(), &mut ring, &mut io)
        .unwrap();
    assert_eq!(io.initial, [7]);
    assert_eq!(io.cursors, [7, 0, 0]);
    assert_eq!(io.reads, [0, 1, 2, 3, 4]);
    assert_eq!((io.starts, io.ends, io.fences), (3, 8, 3));
    assert_eq!(
        io.events,
        [
            Event::Slot(7, GpEntry(0x540000400050)),
            Event::Slot(0, GpEntry(0x40000400004))
        ]
    );
    assert_eq!((ring.staged(), ring.published()), (1, 7));
}

#[test]
fn slot_release_precedes_wait_and_marker_follows_insertion() {
    let mut io = Bus {
        words: vec![marker(7, 0, 2)],
        bytes: 21,
        samples: vec![3, 4],
        ..Bus::default()
    };
    let mut op = Walk::begin(&mut io);
    let mut ring = Ring::new(0, 8, 3, 3, 1, false).unwrap();
    let mut b = buffer();
    assert_eq!(
        op.advance(&mut b, &mut ring, &mut io),
        Err(RingError::Pending)
    );
    assert_eq!(io.released, [2]);
    assert_eq!(io.words, [marker(7, 0, 2)]);
    io.words[0] = marker(7, 5, 9);
    for _ in 0..2 {
        op.advance(&mut b, &mut ring, &mut io).unwrap()
    }
    assert_eq!(io.released, [2]);
    assert_eq!(io.initial, [3]);
    assert_eq!(io.cursors, [3]);
    assert_eq!(io.words, [marker(7, 1, 9)]);
    assert_eq!(io.reads, [0, 0]);
    assert_eq!(
        io.events,
        [
            Event::Sample(Get::Userd),
            Event::Sample(Get::Userd),
            Event::Slot(3, GpEntry(0x140000002004)),
            Event::Fence
        ]
    );
}

#[test]
fn failed_resource_and_deferred_operation_each_mark_once() {
    let mut io = Bus {
        words: vec![
            marker(7, 0, 1),
            marker(7, 1, 1),
            marker(8, 8, 1),
            marker(0x87, 0, 1),
            marker(8, 4, 2),
        ],
        fail: true,
        bytes: 32,
        blocked: true,
        ..Bus::default()
    };
    let mut op = Walk::begin(&mut io);
    let mut ring = Ring::new(0, 8, 7, 7, 8, false).unwrap();
    let mut b = buffer();
    assert_eq!(
        op.advance(&mut b, &mut ring, &mut io),
        Err(RingError::Pending)
    );
    assert_eq!(io.events, [Event::Fence]);
    assert_eq!(io.words[0], marker(7, 1, 1));
    assert!(io.cursors.is_empty());
    io.blocked = false;
    op.advance(&mut b, &mut ring, &mut io).unwrap();
    assert_eq!(io.events, [Event::Fence, Event::Fence]);
    assert_eq!(io.words[4], marker(8, 8, 2 ^ 0xfeed));
    assert_eq!(io.operated, [4]);
    assert_eq!(io.reads, [0, 0, 1, 2, 3, 4, 4]);
    assert_eq!(io.released, [1]);
}

#[test]
fn empty_result_overrides_inner_status_after_owner_cleanup() {
    let mut io = Bus {
        fail: true,
        ..Bus::default()
    };
    assert_eq!(
        consume(&mut io, 1, 3).unwrap(),
        Resolved {
            address: 0x2007,
            bytes: 0,
            status: 0xc0000001
        }
    );
    io.owner_missing = true;
    assert_eq!(
        consume(&mut io, 2, 3).unwrap(),
        Resolved {
            address: 0,
            bytes: 0,
            status: 0xc0000001
        }
    );
    assert_eq!(io.released, [1, 2]);
    assert_eq!(io.diagnostic, 1);
}

#[test]
fn changed_tracking_sentinel_cannot_grant_unbounded_credit() {
    let mut io = Bus {
        samples: vec![u32::MAX, 0],
        ..Bus::default()
    };
    let mut ring = Ring::new(0x40, 32, 31, 31, 1, false).unwrap();
    assert_eq!(
        ring.append(&mut io, GpEntry(0x100000800000)),
        Err(RingError::InvalidCursor)
    );
    assert_eq!(ring.sampled(), Some(u32::MAX));
    assert_eq!((ring.free(), ring.staged(), ring.published()), (1, 31, 31));
    assert_eq!(io.events, [Event::Sample(Get::Tracking); 2]);
}
