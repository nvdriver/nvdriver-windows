use super::super::dispatch::{Alternate, Channel, Operation, Owner, Provider};
use super::*;
struct Service {
    phase: Option<Issue>,
    writer: TestIo,
    pb: Buffer,
    ring: Ring,
    tracking: Tracking,
    opcode: u32,
    locked: bool,
    log: Vec<u32>,
    target: u8,
    bits: u8,
    bad_mapping: bool,
}
impl Service {
    fn new(opcode: u32) -> Self {
        Self {
            phase: None,
            writer: TestIo {
                sample: 1,
                ..TestIo::default()
            },
            pb: Buffer::new(0x8000, 512, 0, 0, 0).unwrap(),
            ring: Ring::new(0xc4, 8, 0, 0, 1, false).unwrap(),
            tracking: track(),
            opcode,
            locked: false,
            log: Vec::new(),
            target: 3,
            bits: 0xff,
            bad_mapping: false,
        }
    }
}
impl Provider for Service {
    fn read(&mut self, i: u32) -> Result<u64, RingError> {
        assert_eq!(i, 9);
        self.log.push(1);
        Ok((u64::from(self.opcode) << 42) | (3 << 40) | (8 << 32) | 4)
    }
    fn count(&mut self) -> u32 {
        5
    }
    fn load_fence(&mut self) {
        self.log.push(2)
    }
    fn diagnostic(&mut self) {
        self.log.push(90)
    }
    fn members(&mut self) -> u32 {
        1
    }
    fn select(&mut self, m: u32) -> bool {
        assert_eq!(m, 0);
        true
    }
    fn sequence(&mut self, key: u32) -> u32 {
        assert_eq!(key, 4);
        assert!(!self.locked);
        self.log.push(3);
        u32::MAX
    }
    fn object(&mut self, key: u32) -> bool {
        assert_eq!(key, 4);
        self.log.push(4);
        true
    }
    fn delegated(&mut self) -> bool {
        self.log.push(5);
        true
    }
    fn indirect(&mut self) -> bool {
        self.log.push(6);
        true
    }
    fn direct(&mut self) -> bool {
        panic!()
    }
    fn enabled(&mut self) -> bool {
        self.log.push(7);
        true
    }
    fn acquire(&mut self) {
        assert!(!self.locked);
        self.locked = true;
        self.log.push(8)
    }
    fn release(&mut self) {
        assert!(self.locked);
        self.locked = false;
        self.log.push(99)
    }
    fn token(&mut self, key: u32, high: bool) -> u32 {
        assert!(self.locked);
        assert_eq!(key, 4);
        self.log.push(if high { 9 } else { 10 });
        response().tokens[high as usize]
    }
    fn target_flags(&mut self) -> u8 {
        self.target
    }
    fn set_target_flags(&mut self, x: u8) {
        assert!(self.locked && self.phase.is_none());
        assert!(!self.writer.words.is_empty() && self.writer.log.is_empty());
        self.target = x;
        self.log.push(11)
    }
    fn object_bits(&mut self, wide: bool) -> u8 {
        assert_eq!(wide, self.opcode == 4);
        self.bits
    }
    fn set_object_bits(&mut self, x: u8) {
        assert!(self.locked);
        self.bits = x;
        self.log.push(12)
    }
    fn alternate_members(&mut self) -> u32 {
        1
    }
    fn argument(&mut self, i: u32) -> u64 {
        assert_eq!(i, 4);
        0x123456789
    }
    fn select_alternate(&mut self, m: u32) {
        assert_eq!(m, 0);
        self.log.push(13)
    }
}
impl Owner for Service {
    type Writer = TestIo;
    fn binding(&mut self, m: u32) -> Result<(Mapping, Binding, bool), RingError> {
        assert!(self.locked);
        assert_eq!(m, 0);
        self.log.push(14);
        let mut req = response();
        if self.bad_mapping {
            req.mapping.mapped_bytes = 0;
        }
        Ok((req.mapping, req.binding, req.cap66))
    }
    fn pending(&mut self) -> &mut Option<Issue> {
        &mut self.phase
    }
    fn channel(&mut self) -> Channel<'_, Self::Writer> {
        assert!(self.locked);
        Channel {
            buffer: &mut self.pb,
            ring: &mut self.ring,
            tracking: &mut self.tracking,
            writer: &mut self.writer,
        }
    }
    fn issue_alternate(&mut self, p: Alternate) -> Result<(), RingError> {
        assert!(self.locked);
        assert_eq!(
            p,
            Alternate {
                member: 0,
                sequence: u32::MAX,
                argument: 0x123456789
            }
        );
        self.log.push(15);
        Ok(())
    }
}
#[test]
fn flag_changes_once_after_packet_and_before_a_stalled_flush() {
    let mut io = Service::new(1);
    let mut work = Operation::new(9, 0);
    assert_eq!(work.advance(&mut io), Err(RingError::Pending));
    assert!(io.locked);
    assert_eq!(io.target, 0x23);
    assert_eq!(io.writer.log, [Event::Fence]);
    assert_eq!(io.log, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 11]);
    let words = io.writer.words.clone();
    io.writer.sample = u32::MAX;
    for _ in 0..2 {
        work.advance(&mut io).unwrap()
    }
    assert_eq!(io.writer.words, words);
    assert_eq!(io.ring.published(), 1);
    assert!(!io.locked);
    assert_eq!(io.log, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 11, 99]);
}
#[test]
fn partial_pair_retains_ownership_and_clear_does_not_replay() {
    let mut io = Service::new(4);
    io.pb = Buffer::new(0x8000, 512, 508, 500, 0).unwrap();
    let mut work = Operation::new(9, 0);
    assert_eq!(work.advance(&mut io), Err(RingError::Pending));
    assert!(io.locked && io.phase.is_some());
    assert_eq!(io.bits, 0xfe);
    io.writer.sample = u32::MAX;
    work.advance(&mut io).unwrap();
    assert_eq!(io.log, [1, 2, 3, 4, 5, 6, 7, 8, 12, 14, 99]);
    assert_eq!(io.writer.words.len(), 13);
    assert_eq!(io.ring.published(), 2);
}
#[test]
fn alternate_and_set_leave_the_selected_queue_unpublished() {
    for op in [5, 7] {
        let mut io = Service::new(op);
        io.bits = 0;
        io.pb = Buffer::new(0x8000, 512, 10, 2, 0).unwrap();
        Operation::new(9, 0).advance(&mut io).unwrap();
        assert_eq!(io.bits, u8::from(op == 5));
        assert_eq!(io.log.contains(&15), op == 7);
        assert_eq!(io.pb.pending(), 2);
        assert!(io.writer.log.is_empty() && !io.locked);
    }
}
#[test]
fn bad_service_binding_releases_exclusivity_once() {
    let mut io = Service::new(3);
    io.bad_mapping = true;
    let mut work = Operation::new(9, 0);
    for _ in 0..2 {
        assert_eq!(work.advance(&mut io), Err(RingError::InvalidInterval))
    }
    assert_eq!(io.log, [1, 2, 3, 4, 5, 6, 7, 8, 10, 14, 99]);
    assert!(!io.locked && io.writer.words.is_empty());
}
#[test]
fn traversal_keeps_the_pending_device_record_exclusive() {
    use super::super::dispatch::operate;
    let mut io = Service::new(2);
    let mut pending = None;
    assert_eq!(
        operate(&mut pending, 9, 0, &mut io),
        Err(RingError::Pending)
    );
    let original = io.log.clone();
    assert_eq!(
        operate(&mut pending, 9, 1, &mut io),
        Err(RingError::InvalidCursor)
    );
    assert_eq!(
        operate(&mut pending, 8, 0, &mut io),
        Err(RingError::InvalidCursor)
    );
    assert_eq!(io.log, original);
    io.writer.sample = u32::MAX;
    operate(&mut pending, 9, 0, &mut io).unwrap();
    assert!(pending.is_none() && !io.locked);
    assert_eq!(io.log, [1, 2, 3, 4, 5, 6, 7, 8, 10, 14, 11, 99]);
}
