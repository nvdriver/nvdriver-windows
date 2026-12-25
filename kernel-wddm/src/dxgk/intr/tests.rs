use super::*;
use std::collections::BTreeMap;
use std::vec::Vec;

/// The enable registers of one tree: a set register reads the enables, a
/// write to set or clear changes them; the leaf is write 1 to clear.
#[derive(Default)]
struct Tree {
    words: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
}

impl Tree {
    fn word(&self, offset: u32) -> u32 {
        self.words.get(&offset).copied().unwrap_or(0)
    }

    fn raise(&mut self, vector: u32) {
        *self.words.entry(LEAF).or_default() |= 1 << vector;
        *self.words.entry(TOP).or_default() |= NONSTALL_SUBTREE;
    }

    fn enabled(&self) -> bool {
        self.word(TOP_EN_SET) & NONSTALL_SUBTREE != 0 && self.word(LEAF_EN_SET) != 0
    }
}

impl MmioAccess for Tree {
    fn read32(&self, offset: u32) -> u32 {
        self.word(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.writes.push((offset, value));
        let (target, set) = match offset {
            TOP_EN_SET => (TOP_EN_SET, true),
            TOP_EN_CLEAR => (TOP_EN_SET, false),
            o if (LEAF_EN_SET..LEAF_EN_SET + 4 * LEAVES).contains(&o) => (o, true),
            o if (LEAF_EN_CLEAR..LEAF_EN_CLEAR + 4 * LEAVES).contains(&o) => {
                (o - LEAF_EN_CLEAR + LEAF_EN_SET, false)
            }
            o if (LEAF..LEAF + 4 * LEAVES).contains(&o) => (o, false),
            o => panic!("write to {o:#x}"),
        };
        let word = self.words.entry(target).or_default();
        if set {
            *word |= value;
        } else {
            *word &= !value;
        }
        if target == LEAF && *word == 0 {
            self.words.insert(TOP, 0);
        }
    }
}

#[test]
fn ticks_are_converted_with_the_counters_frequency() {
    // 10 MHz, the frequency Windows reports on this guest: one tick is
    // one unit.
    assert_eq!(to_100ns(150, 10_000_000), 150);
    assert_eq!(from_100ns(2_000, 10_000_000), 2_000);
    // The ACPI timer (3,579,545 Hz): 200 us is 716 ticks, not 2,000.
    assert_eq!(from_100ns(2_000, 3_579_545), 716);
    assert_eq!(to_100ns(716, 3_579_545), 2_000);
    assert_eq!(to_100ns(3_579_545, 3_579_545), 10_000_000);
    // A 2.4 GHz counter: 200 us is 480,000 ticks; 36,000 ticks are 15 us.
    assert_eq!(from_100ns(2_000, 2_400_000_000), 480_000);
    assert_eq!(to_100ns(36_000, 2_400_000_000), 150);
    // Rounding: a window never ends early, an elapsed time never grows.
    assert_eq!(from_100ns(1, 3_579_545), 1);
    assert_eq!(to_100ns(1, 3_579_545), 2);
    assert_eq!(to_100ns(1, 2_400_000_000), 0);
    // Long intervals do not overflow.
    assert_eq!(
        to_100ns(2_400_000_000 * 86_400, 2_400_000_000),
        864_000_000_000
    );
    assert_eq!(to_100ns(u64::MAX, 1), u64::MAX);
    // No frequency reported: the units of the system clock.
    assert_eq!(to_100ns(77, 0), 77);
    assert_eq!(from_100ns(77, 0), 77);
    assert_eq!(elapsed_100ns(100, 36_100, 2_400_000_000), 150);
    assert_eq!(elapsed_100ns(100, 50, 10_000_000), 0);
}

#[test]
fn enable_writes_stocks_start_for_the_non_stall_subtree() {
    let state = State::new();
    let mut tree = Tree::default();
    assert!(state.enable(&mut tree));
    assert!(state.live());
    let n = tree.writes.len();
    assert_eq!(n, LEAVES as usize + 2);
    assert!(tree.writes[..LEAVES as usize]
        .iter()
        .enumerate()
        .all(|(i, w)| *w == (LEAF_EN_CLEAR + 4 * i as u32, u32::MAX)));
    assert_eq!(
        tree.writes[n - 2..],
        [
            (LEAF_EN_SET, NONSTALL_VECTORS),
            (TOP_EN_SET, NONSTALL_SUBTREE)
        ]
    );
}

#[test]
fn the_routine_acknowledges_then_rearms_and_asks_for_the_deferred_call() {
    let state = State::new();
    let mut tree = Tree::default();
    state.enable(&mut tree);
    tree.writes.clear();
    tree.raise(10);
    assert!(state.service(&mut tree));
    assert_eq!(
        tree.writes,
        [
            (LEAF, 1 << 10),
            (TOP_EN_CLEAR, NONSTALL_SUBTREE),
            (TOP_EN_SET, NONSTALL_SUBTREE)
        ]
    );
    assert_eq!(state.fired.load(Ordering::Relaxed), 1);
    // Nothing pending: not this adapter's interrupt.
    tree.writes.clear();
    assert!(!state.service(&mut tree));
    assert!(tree.writes.is_empty());
}

#[test]
fn a_mask_after_the_routine_leaves_the_tree_masked() {
    // The order the stop guarantees by running the mask under the
    // interrupt lock: the routine's TOP_EN_SET comes first, or the routine
    // finds the state not live and writes nothing.
    let state = State::new();
    let mut tree = Tree::default();
    state.arm();
    state.enable(&mut tree);
    tree.raise(0);
    assert!(state.service(&mut tree));
    assert!(tree.enabled());
    assert!(state.close());
    state.mask(&mut tree);
    state.disarm();
    assert!(!tree.enabled());
    assert_eq!(tree.word(TOP_EN_SET) & NONSTALL_SUBTREE, 0);
    assert_eq!(tree.word(LEAF_EN_SET), 0);
    tree.raise(1);
    tree.writes.clear();
    assert!(!state.service(&mut tree));
    assert!(tree.writes.is_empty());
    assert!(!tree.enabled());
}

#[test]
fn a_thread_that_enables_after_the_stop_began_is_refused() {
    // The completion thread had passed the publication check when the
    // adapter was withdrawn: its enable and its re-arm come after `close`.
    let state = State::new();
    let mut tree = Tree::default();
    assert!(!state.close(), "nothing was armed: nothing to mask");
    state.arm();
    assert!(!state.enable(&mut tree));
    state.rearm(&mut tree);
    assert!(tree.writes.is_empty());
    assert!(!state.live());
    assert!(!tree.enabled());
}

#[test]
fn a_stop_that_finds_the_thread_armed_masks_what_it_enabled() {
    // The other order: the thread armed and enabled before `close`.
    let state = State::new();
    let mut tree = Tree::default();
    state.arm();
    assert!(state.enable(&mut tree));
    assert!(state.close(), "the stop must run the mask");
    state.mask(&mut tree);
    assert!(!tree.enabled());
    assert!(!state.live());
    // A second stop (RemoveDevice after StopDevice) has nothing to do.
    state.disarm();
    assert!(!state.close());
}

#[test]
fn rearm_restores_cleared_enables_only_while_live() {
    let state = State::new();
    let mut tree = Tree::default();
    state.rearm(&mut tree);
    assert!(tree.writes.is_empty());
    state.enable(&mut tree);
    tree.write32(TOP_EN_CLEAR, NONSTALL_SUBTREE);
    tree.write32(LEAF_EN_CLEAR, u32::MAX);
    state.rearm(&mut tree);
    assert!(tree.enabled());
    assert_eq!(tree.word(LEAF_EN_SET), NONSTALL_VECTORS);
}

#[test]
fn one_adapters_stop_leaves_the_other_adapters_interrupt_serviced() {
    let (a, b) = (State::new(), State::new());
    let (mut tree_a, mut tree_b) = (Tree::default(), Tree::default());
    a.arm();
    b.arm();
    a.enable(&mut tree_a);
    b.enable(&mut tree_b);
    assert!(a.close());
    a.mask(&mut tree_a);
    assert!(!a.live() && b.live());
    tree_b.raise(3);
    assert!(b.service(&mut tree_b));
    assert_eq!(tree_b.word(LEAF), 0, "acknowledged");
    assert!(tree_b.enabled());
    // The request for the deferred call and for a poll stay with B.
    assert_eq!(
        (
            a.fired.load(Ordering::Relaxed),
            b.fired.load(Ordering::Relaxed)
        ),
        (0, 1)
    );
    b.need_poll(WHY_PAGING);
    assert!(!a.take_poll());
    assert!(b.take_poll());
}

#[test]
fn a_guard_release_is_asked_for_by_the_adapter_that_waits() {
    let (a, b) = (State::new(), State::new());
    let word = AtomicU32::new(7);
    // What `guard_busy` records with the switch on (the switch belongs to
    // the driver and is left alone here).
    a.guard_wanted.store(true, Ordering::SeqCst);
    assert!(a.guard_wait(&word));
    assert!(!b.guard_wait(&word));
    // The events are not initialized: the release must not touch B's, and
    // A's request is consumed (no wake before `open`).
    b.guard_released();
    assert!(a.guard_wanted.load(Ordering::Relaxed));
    a.guard_released();
    assert!(!a.guard_wanted.load(Ordering::Relaxed));
}

#[test]
fn a_returning_submission_wakes_only_an_idle_polling_thread() {
    // Completion by polling (the switch is off in the host tests).
    assert!(!on());
    let state = State::new();
    unsafe { state.open() };
    let set = |s: &State| unsafe { KeReadStateEvent(s.wake.get()) } != 0;
    // A busy thread: the submission costs one load and sets nothing.
    drop(WakeAtExit(&raw const state));
    assert!(!set(&state));
    // The thread raised the flag before its last look at the queue.
    state.idle_enter();
    assert!(state.idle_waiting());
    drop(WakeAtExit(&raw const state));
    assert!(set(&state));
    state.idle_leave();
    assert!(!state.idle_waiting());
    // A null adapter context: nothing.
    drop(WakeAtExit(core::ptr::null()));
}

#[test]
fn a_direct_submission_between_the_scan_and_the_wait_is_not_slept_through() {
    assert!(!on());
    let state = State::new();
    unsafe { state.open() };
    // The thread reads the count, scans the fences and finds nothing.
    let mark = state.submit_mark();
    // A legacy submission issues its work without a queue entry and
    // returns while the flag is still down: no wake.
    drop(WakeAtExit(&raw const state));
    assert_eq!(unsafe { KeReadStateEvent(state.wake.get()) }, 0);
    // The thread raises the flag; the count tells it not to wait.
    state.idle_enter();
    assert!(!state.idle_may_wait(mark));
    state.idle_leave();
    // The next pass, with nothing returned in between, may wait.
    let mark = state.submit_mark();
    state.idle_enter();
    assert!(state.idle_may_wait(mark));
    // A submission returning now sees the flag and sets the event.
    drop(WakeAtExit(&raw const state));
    assert_ne!(unsafe { KeReadStateEvent(state.wake.get()) }, 0);
    state.idle_leave();
}

#[test]
fn an_idle_flag_before_open_wakes_nothing() {
    let state = State::new();
    state.idle_enter();
    // No event exists yet; the wake must not touch the storage.
    drop(WakeAtExit(&raw const state));
    assert!(!state.wake_ready.load(Ordering::Relaxed));
}
