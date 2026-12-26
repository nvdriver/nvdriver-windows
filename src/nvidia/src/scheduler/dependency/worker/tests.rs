extern crate std;

use super::*;
use crate::scheduler::semaphore::{Layout, Topology};
use std::vec::Vec;

const BASE: u64 = 0x1000;
const PRIMARY: u64 = BASE + 4;
const EARLY: u64 = BASE + 8;
const CHANNEL: u64 = 7;
struct Bus {
    q: Queue,
    layout: Layout,
    words: [u32; 512],
    locked: bool,
    enabled: bool,
    state: u32,
    change: bool,
    disabled_on_dispatch: bool,
    signals: Vec<(Signal, bool)>,
    channel: Vec<bool>,
    diagnostics: u32,
    sync: u32,
    reports: Vec<(u32, u32, u32)>,
    fenced: bool,
    stop: bool,
    waits: Vec<Signal>,
}
fn entry(kind: u32) -> Entry {
    Entry {
        primary: PRIMARY,
        expected: 0,
        kind,
        target: CHANNEL,
        ..Entry::default()
    }
}
impl Bus {
    fn new() -> Self {
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 2,
                    engines: 1,
                    members: 4,
                },
                512,
                1 << 45,
                None,
            )
            .unwrap();
        Self {
            q: Queue::empty(),
            layout,
            words: [0; 512],
            locked: false,
            enabled: true,
            state: 3,
            change: false,
            disabled_on_dispatch: false,
            signals: Vec::new(),
            channel: Vec::new(),
            diagnostics: 0,
            sync: 0,
            reports: Vec::new(),
            fenced: false,
            stop: false,
            waits: Vec::new(),
        }
    }
    fn word(&mut self, address: u64) -> &mut u32 {
        &mut self.words[((address - BASE) / 4) as usize]
    }
}
impl Device for Bus {
    fn acquire(&mut self) {
        assert!(!self.locked);
        self.locked = true
    }
    fn release(&mut self) {
        assert!(self.locked);
        self.locked = false
    }
    fn queue(&mut self) -> &mut Queue {
        assert!(self.locked);
        &mut self.q
    }
    fn enabled(&mut self) -> bool {
        self.enabled
    }
    fn diagnostic(&mut self) {
        self.diagnostics += 1
    }
    fn clear(&mut self, which: Signal) {
        if which == Signal::Wake {
            assert!(self.locked && self.q.entries().is_empty())
        }
    }
    fn signal(&mut self, which: Signal) {
        self.signals.push((which, self.locked))
    }
    fn read(&mut self, a: u64, _: Read) -> u32 {
        assert!(self.locked);
        *self.word(a)
    }
    fn write(&mut self, a: u64, x: u32) {
        assert!(self.locked);
        *self.word(a) = x
    }
    fn state(&mut self, h: u64) -> u32 {
        assert_eq!(h, CHANNEL);
        self.state
    }
    fn transition(&mut self, h: u64, value: u32) {
        assert_eq!(h, CHANNEL);
        assert_eq!(self.locked, value == 4);
        self.state = value
    }
    fn event(&mut self, h: u64, set: bool) {
        assert!(!self.locked);
        assert_eq!(h, CHANNEL);
        self.channel.push(set)
    }
    fn preferred(&mut self, _: u64) -> u32 {
        0
    }
    fn fallback(&mut self, _: u64) -> u32 {
        42
    }
    fn class(&mut self, _: u64) -> u16 {
        1
    }
    fn token(&mut self, _: u64) -> u32 {
        22
    }
    fn member(&mut self, _: u64) -> u16 {
        3
    }
    fn dispatch(&mut self, m: u16, t: u32, p: u32) -> bool {
        assert!(!self.locked);
        assert_eq!((m, t, p), (3, 22, 42));
        assert_eq!(self.state, 4);
        assert!(self.q.entries().iter().all(|e| e.kind != 1));
        if self.change {
            self.state = 6
        }
        if self.disabled_on_dispatch {
            self.enabled = false
        }
        false
    }
    fn trace(&mut self, h: u64, ok: bool) {
        assert!(!ok);
        assert_eq!(h, CHANNEL)
    }
    fn flag2(&mut self, _: u64) -> bool {
        true
    }
    fn id(&mut self, _: u64) -> u32 {
        u32::MAX
    }
    fn role(&mut self, _: u64) -> u32 {
        2
    }
    fn report(&mut self, code: u32, reason: u32, x: u32) {
        assert!(!self.locked);
        self.reports.push((code, reason, x))
    }
    fn synchronize(&mut self) -> u32 {
        assert!(!self.locked);
        self.sync += 1;
        0xc0000001
    }
    fn load_fence(&mut self) {
        assert_eq!(self.sync, 1);
        self.fenced = true
    }
}
impl Gate for Bus {
    fn mapping(&mut self) -> (u64, u64) {
        assert!(!self.locked);
        (BASE, 2048)
    }
    fn layout(&mut self) -> &Layout {
        assert!(self.locked);
        &self.layout
    }
    fn store_fence(&mut self) {
        assert!(self.locked);
        self.fenced = true
    }
}
impl Thread for Bus {
    fn priority(&mut self, value: i32) {
        assert_eq!(value, 29)
    }
    fn wait(&mut self, signal: Signal, timeout: Option<i64>) {
        assert!(!self.locked);
        assert_eq!(timeout, (signal == Signal::Rescan).then_some(-200_000));
        self.waits.push(signal);
    }
    fn stopped(&mut self) -> bool {
        self.stop
    }
}

#[test]
fn blocked_gate_preserves_early_write_and_retries_before_checking_stop() {
    let mut b = Bus::new();
    let gate = BASE + b.layout.gate_offset(1, 3, 2048).unwrap();
    set_gate(&mut b, 1, 3, true).unwrap();
    assert!(b.fenced);
    assert_eq!(b.signals, [(Signal::Wake, false), (Signal::Rescan, false)]);
    assert_eq!(*b.word(gate), 0xf00d);
    *b.word(PRIMARY) = u32::MAX;
    *b.word(EARLY) = 5;
    assert!(b.q.append(Entry {
        gate,
        expected: u32::MAX,
        early: EARLY,
        ..entry(0)
    }));
    assert_eq!(step(&mut b, Wait::Wake), Ok(Some(Wait::Rescan)));
    assert_eq!((*b.word(EARLY), *b.word(PRIMARY), b.sync), (0, u32::MAX, 0));
    b.fenced = false;
    set_gate(&mut b, 1, 3, false).unwrap();
    assert!(b.fenced);
    assert_eq!(*b.word(gate), 0xfeed);
    assert_eq!(b.signals.len(), 2);
    b.stop = true;
    assert_eq!(step(&mut b, Wait::Rescan), Ok(Some(Wait::Wake)));
    assert_eq!(step(&mut b, Wait::Wake), Ok(None));
    assert_eq!(b.waits, [Signal::Wake, Signal::Rescan, Signal::Wake]);
    assert_eq!((*b.word(PRIMARY), b.sync), (0, 1));
}
#[test]
fn later_write_unblocks_head_and_negative_sync_does_not_requeue() {
    let mut b = Bus::new();
    assert!(b.q.append(Entry {
        expected: 1,
        ..entry(0)
    }));
    assert!(b.q.append(Entry {
        target: PRIMARY,
        extra: 0xabcd_0000_0001,
        ..entry(2)
    }));
    assert_eq!(scan(&mut b), Ok(Wait::Wake));
    assert_eq!((*b.word(PRIMARY), b.sync, b.diagnostics), (2, 1, 1));
    assert!(b.fenced && b.q.entries().is_empty());
    assert_eq!(b.reports, REPORTS.map(|code| (code, 0x1331000, 0xc0000001)));
}
#[test]
fn failed_dispatch_signals_only_if_the_channel_is_still_in_state_four() {
    for change in [false, true] {
        let mut b = Bus::new();
        b.change = change;
        assert!(b.q.append(entry(1)));
        assert_eq!(scan(&mut b), Ok(Wait::Wake));
        assert_eq!(b.sync, 0);
        assert_eq!(b.reports, REPORTS.map(|code| (code, 0xfe1000, u32::MAX)));
        assert_eq!(b.channel, &[false, true][..if change { 1 } else { 2 }]);
        assert_eq!(b.state, if change { 6 } else { 0 });
        assert_eq!(b.diagnostics, 1 + u32::from(change));
    }
}
#[test]
fn disable_after_dispatch_suppresses_earlier_progress() {
    let mut b = Bus::new();
    b.disabled_on_dispatch = true;
    assert!(b.q.append(Entry {
        primary: EARLY,
        ..entry(0)
    }));
    assert!(b.q.append(entry(1)));
    assert!(b.q.append(entry(0)));
    assert_eq!(scan(&mut b), Ok(Wait::Wake));
    assert_eq!((*b.word(EARLY), *b.word(PRIMARY), b.sync), (1, 0, 0));
    assert!(b.q.entries().is_empty() && !b.locked);
}
#[test]
fn compaction_leaves_tail_while_reset_zeroes_only_the_active_prefix() {
    let mut b = Bus::new();
    let waiting = Entry {
        expected: 0x80000000,
        ..entry(0)
    };
    assert!(b.q.append(Entry {
        gate: EARLY,
        ..entry(3)
    }));
    assert!(b.q.append(waiting));
    *b.word(EARLY) = 0xf00d;
    assert_eq!(scan(&mut b), Ok(Wait::Rescan));
    assert_eq!(b.q.entries(), [waiting]);
    reset(&mut b);
    assert!(b.q.entries().is_empty());
    assert_eq!(b.q.entries[..2], [Entry::default(), waiting]);
    assert_eq!(b.signals, [(Signal::Wake, true)]);
    assert!(!b.locked);
}
#[test]
fn malformed_backing_cannot_leak_the_lock() {
    let mut b = Bus::new();
    assert_eq!(
        set_gate(&mut b, 1, 4, true),
        Err(RingError::InvalidInterval)
    );
    assert!(b.signals.is_empty() && !b.locked);
    assert!(b.q.append(Entry {
        target: 0,
        ..entry(1)
    }));
    assert_eq!(scan(&mut b), Err(RingError::InvalidInterval));
    assert_eq!(b.q.entries().len(), 1);
    assert!(!b.locked && b.channel.is_empty());
}
