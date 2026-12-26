use super::*;
use crate::scheduler::{dependency::*, indexed::dispatch::*, SubmissionRecord};

pub(super) struct Fixture {
    state: u32,
    queue: Queue,
    map: Layout,
    logged: Vec<u32>,
    prior: SubmissionRecord,
    locked: bool,
    messages: Vec<Signal>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            state: 2,
            queue: Queue::empty(),
            map: layout(),
            logged: Vec::new(),
            prior: SubmissionRecord::new(u32::MAX, 0, 0, true),
            locked: false,
            messages: Vec::new(),
        }
    }
}

impl Access for Fixture {
    fn diagnostic(&mut self) {
        self.logged.push(if self.locked { 70 } else { 71 })
    }
    fn cap49(&mut self) -> bool {
        true
    }
    fn skip(&mut self, m: u32) -> u8 {
        assert_eq!(m, 0);
        1
    }
    fn storage(&mut self) -> Storage<'_> {
        Storage {
            layout: &self.map,
            base: 0x800000,
            bytes: 65536,
        }
    }
    fn state(&mut self) -> u32 {
        self.state
    }
    fn transition(&mut self, v: u32) {
        self.logged.push(1);
        self.state = v
    }
    fn acquire(&mut self) -> &mut Queue {
        assert_eq!(self.state, 3);
        assert!(!self.locked);
        self.locked = true;
        self.logged.push(2);
        &mut self.queue
    }
    fn release(&mut self) {
        assert!(self.locked);
        self.locked = false;
        self.logged.push(3)
    }
    fn capacity(&mut self, k: u32) -> u32 {
        assert_eq!(k, 96);
        7
    }
    fn previous<'a>(
        &'a mut self,
        k: u32,
        i: u32,
        current: &'a mut SubmissionRecord,
    ) -> &'a mut SubmissionRecord {
        assert_eq!(k, 96);
        assert_eq!(i, u32::MAX % 7);
        assert_ne!(current.flags & 0x100, 0);
        assert!(!self.locked);
        self.logged.push(4);
        &mut self.prior
    }
    fn signal(&mut self, which: Signal) {
        assert_eq!(self.prior.flags, 0x10000);
        self.messages.push(which);
    }
    fn trace(&mut self, c: Coordinates, n: u32) {
        assert_eq!((c.sequence, n), (0, 0));
        assert_eq!(self.messages, [Signal::Wake, Signal::Rescan]);
        self.logged.push(5)
    }
}

#[test]
fn full_queue_diagnoses_inside_lock_and_still_wakes_previous() {
    let mut f = Fixture::new();
    for _ in 0..32 {
        assert!(f.queue.append(Entry::default()))
    }
    let c = Coordinates {
        node: 12,
        member: 0,
        selected: 9,
        sequence: 0,
        inspect: false,
    };
    let mut record = SubmissionRecord::new(0, 18, 0, true);
    let mut private = Private::default();
    private.dependencies[0] = u32::MAX;
    indexed(c, true, true, &mut record, &mut private, &mut f).unwrap();
    assert_eq!(f.logged, [1, 2, 70, 3, 4, 5]);
    assert_eq!(private.dependencies[0], 0);
    assert_eq!(f.queue.entries(), &[Entry::default(); 32]);
    assert_eq!(f.prior.flags, 0x10000);
    assert_eq!(record.flags, 0x100);
}

#[test]
fn indexed_retry_preserves_transition_and_distinct_cpu_references() {
    let map = layout();
    let mut bus = Bus {
        dependency: Some(Fixture::new()),
        sample: 3,
        ..Default::default()
    };
    let mut r = Ring::new(4, 8, 0, 0, 3, false).unwrap();
    let mut b = Buffer::new(0x400000, 120, 0, 0, 0).unwrap();
    let mut record = SubmissionRecord::new(0, 18, 0, true);
    let mut private = Private {
        kind: 1,
        flags: 64,
        ..Default::default()
    };
    private.dependencies[0] = u32::MAX;
    let mut cursors = Cursors::default();
    let setup = Initial {
        binding: binding(&map),
        cache: &Cache::default(),
        buffer: &b,
        ring: &r,
    };
    let Route::Indexed(mut op) = input(true)
        .route(
            &mut bus,
            setup,
            &mut record,
            Some(&mut private),
            &mut cursors,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        op.advance(&mut b, &mut r, &mut bus),
        Err(RingError::Pending)
    );
    bus.sample = 6;
    for _ in 0..2 {
        assert_eq!(op.advance(&mut b, &mut r, &mut bus), Ok(0))
    }
    let f = bus.dependency.unwrap();
    assert_eq!(f.logged, [71, 71, 1, 2, 3, 4, 5]);
    let offsets = map.offsets(12, 0, 0, 65536).unwrap();
    assert_eq!(
        f.queue.entries(),
        &[Entry {
            primary: 0x800000 + offsets.completion,
            expected: u32::MAX,
            early: 0x800000 + offsets.early,
            gate: 0x800000 + offsets.gate,
            kind: 1,
            target: 9,
            extra: 0
        }]
    );
    assert_eq!(record.flags, 0x100);
    assert_eq!(private.dependencies[0], 0);
    assert_eq!(private.processed[0], 1);
    assert_eq!(bus.finishes, 1);
}
