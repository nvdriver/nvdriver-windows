use nv_win_core::channels::GpEntry;
use nv_win_core::scheduler::ring::{Controller, Event, Get, Interval, Ring, RingError};

#[derive(Default)]
struct Device {
    reads: std::collections::VecDeque<u32>,
    events: Vec<Event>,
}
impl Controller for Device {
    fn sample(&mut self, source: Get) -> u32 {
        self.events.push(Event::Sample(source));
        self.reads.pop_front().expect("unexpected GET")
    }
    fn issue(&mut self, event: Event) {
        self.events.push(event);
    }
}

#[test]
fn stock_621_interval_length_uses_all_22_bits() {
    let first = 0x0112_34ab_cd00;
    let mut v = Interval::new(first, first + 0x0100_0000).unwrap();
    assert_eq!(v.next(), Some(GpEntry(0xffff_fc12_34ab_cd00)));
    assert_eq!(v.next(), Some(GpEntry(0x0000_0412_35ab_ccfc)));
    assert_eq!(v.next(), None);
    assert_eq!(Interval::new(first, first).unwrap().next(), None);
    assert_eq!(
        Interval::new(first, first + 0x80_0000).unwrap().next(),
        Some(GpEntry(0x8000_0012_34ab_cd00))
    );
    assert_eq!(
        Interval::new(first + 3, first + 10).unwrap().next(),
        Some(GpEntry(0x0000_0412_34ab_cd00))
    );
    assert!(Interval::new(20, 19).is_err());
}

#[test]
fn staged_prefix_control_bulk_and_two_distinct_cursors() {
    let mut io = Device::default();
    io.reads.push_back(u32::MAX);
    let mut q = Ring::new(0xed, 16384, 22, 22, 16384, true).unwrap();
    q.append(&mut io, GpEntry(0x580000123400)).unwrap();
    q.publish(&mut io);
    q.append(&mut io, GpEntry(1 << 63)).unwrap();
    q.reserve(&mut io, 0x7699234000, 96).unwrap();
    assert_eq!(
        (q.published(), q.staged(), q.free(), q.sampled()),
        (23, 120, 16288, Some(24))
    );
    assert_eq!(
        io.events[..6],
        [
            Event::Slot(22, GpEntry(0x580000123400)),
            Event::Fence,
            Event::Put(23),
            Event::Doorbell,
            Event::Slot(23, GpEntry(1 << 63)),
            Event::Sample(Get::Tracking)
        ]
    );
    for index in 24..120 {
        assert_eq!(
            io.events[(index - 24 + 6) as usize],
            Event::Slot(index, GpEntry(0x047699234000))
        );
    }
}

#[test]
fn blocked_credit_refresh_never_publishes_or_replays_an_entry() {
    let mut io = Device::default();
    io.reads.extend([7, 7, 7, 0, 7, 2]);
    let mut q = Ring::new(0x170, 8, 6, 6, 1, true).unwrap();
    let e = GpEntry(0);
    assert_eq!(q.append(&mut io, e), Err(RingError::Pending));
    assert_eq!((q.staged(), q.published(), q.free()), (6, 6, 1));
    q.append(&mut io, e).unwrap();
    q.publish(&mut io);
    q.reserve(&mut io, 0x3c00, 3).unwrap();
    assert_eq!((q.staged(), q.published(), q.free()), (2, 7, 0));
    let sample = Event::Sample(Get::Tracking);
    assert_eq!(
        io.events[..10],
        [
            sample,
            sample,
            sample,
            sample,
            Event::Slot(6, e),
            Event::Fence,
            Event::Put(7),
            Event::ReadBack,
            Event::Doorbell,
            sample
        ]
    );
    assert_eq!(
        io.events[10..],
        [
            sample,
            Event::Slot(7, GpEntry(0x40000003c00)),
            Event::Slot(0, GpEntry(0x40000003c00)),
            Event::Slot(1, GpEntry(0x40000003c00))
        ]
    );
}

#[test]
fn control_bulk_suppression_and_cached_threshold_are_separate() {
    let mut io = Device::default();
    io.reads.extend([5, 6, 0]);
    let mut q = Ring::new(2, 8, 1, 1, 1, false).unwrap();
    q.append(&mut io, GpEntry(1 << 63)).unwrap();
    q.publish(&mut io);
    assert_eq!(io.events, [Event::Fence]);
    q.reserve(&mut io, 0x500, 4).unwrap();
    assert_eq!((q.staged(), q.free()), (5, 0));
    q.reserve(&mut io, 0, 0).unwrap();
    assert_eq!((q.staged(), q.free(), q.sampled()), (5, 1, Some(6)));
    assert!(Ring::new(0, 8, 8, 1, 8, true).is_err());
    let mut q = Ring::new(0, 8, 7, 7, 1, false).unwrap();
    assert_eq!(q.append(&mut io, GpEntry(1)), Err(RingError::Pending));
    assert_eq!(q.staged(), 7);
    assert_eq!(io.events.last(), Some(&Event::Sample(Get::Userd)));
}
