use super::*;
use std::cell::RefCell;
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

/// No node has hardware queues: nothing may be announced.
fn quiet(node: u32) {
    panic!("node {node} was announced");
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
    assert!(state.service(&mut tree, quiet));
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
    assert!(!state.service(&mut tree, quiet));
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
    assert!(state.service(&mut tree, quiet));
    assert!(tree.enabled());
    assert!(state.close());
    state.mask(&mut tree);
    state.disarm();
    assert!(!tree.enabled());
    assert_eq!(tree.word(TOP_EN_SET) & NONSTALL_SUBTREE, 0);
    assert_eq!(tree.word(LEAF_EN_SET), 0);
    tree.raise(1);
    tree.writes.clear();
    assert!(!state.service(&mut tree, quiet));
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
    assert!(b.service(&mut tree_b, quiet));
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
fn trial_idle_wake_is_opt_in_even_with_the_reply_clock_enabled() {
    use crate::hw_exec::EXP_GIVEN;
    assert!(!on());
    for (mask, wake) in [
        (0, false),
        (0x2000_0000, false),
        (0x4000_0000, true),
        (0x6000_0000, true),
        (0x0800_0000, false),
        (0x6800_0000, false),
    ] {
        EXP_GIVEN.set(Some(mask));
        let state = State::new();
        unsafe { state.open() };
        state.idle_enter();
        drop(WakeAtExit(&raw const state));
        assert_eq!(state.submit_mark(), u32::from(wake), "mark {mask:x}");
        assert_eq!(unsafe { KeReadStateEvent(state.wake.get()) } != 0, wake);
        state.idle_leave();
    }
    EXP_GIVEN.set(None);
}

#[test]
fn a_returning_submission_wakes_only_an_idle_polling_thread() {
    crate::hw_exec::EXP_GIVEN.set(Some(0x4000_0000));
    // Completion by polling (the switch is off in the host tests).
    assert!(!on());
    let state = State::new();
    unsafe { state.open() };
    let set = |s: &State| unsafe { KeReadStateEvent(s.wake.get()) } != 0;
    // A busy thread: the submission is counted but sets nothing.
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
    crate::hw_exec::EXP_GIVEN.set(Some(0x4000_0000));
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
    crate::hw_exec::EXP_GIVEN.set(Some(0x4000_0000));
    let state = State::new();
    state.idle_enter();
    // No event exists yet; the wake must not touch the storage.
    drop(WakeAtExit(&raw const state));
    assert!(!state.wake_ready.load(Ordering::Relaxed));
}

/// Node 0 and 3 behind vector 0, node 1 behind vector 4, node 2 behind 5.
fn mapped() -> State {
    let state = State::new();
    let mut nodes = [0; VECTORS];
    nodes[0] = 1 << 0 | 1 << 3;
    nodes[4] = 1 << 1;
    nodes[5] = 1 << 2;
    state.map_vectors(&nodes);
    state
}

#[test]
fn a_mapped_vector_is_not_announced_before_a_node_has_hardware_queues() {
    let state = mapped();
    let mut tree = Tree::default();
    state.enable(&mut tree);
    tree.raise(0);
    assert!(state.service(&mut tree, quiet));
}

#[test]
fn only_the_nodes_with_hardware_queues_are_announced_once_each() {
    let state = mapped();
    let mut tree = Tree::default();
    state.enable(&mut tree);
    assert!(state.set_hw_nodes(1 << 0 | 1 << 1));
    // Vector 0 also stands for node 3 and vector 5 for node 2: neither has
    // hardware queues. Vector 9 stands for nothing.
    for vector in [0, 4, 5, 9] {
        tree.raise(vector);
    }
    let mut seen = Vec::new();
    assert!(state.service(&mut tree, |node| seen.push(node)));
    assert_eq!(seen, [0, 1]);
    // The thread still looks after the other nodes.
    assert_eq!(state.fired.load(Ordering::Relaxed), 1);
    // Acknowledged: a second call has nothing to announce.
    assert!(!state.service(&mut tree, quiet));
    // A vector that is pending but not enabled is not this driver's.
    tree.raise(20);
    assert!(!state.service(&mut tree, quiet));
}

/// A tree the notification can look at while the routine runs.
struct Shared<'a>(&'a RefCell<Tree>);

impl MmioAccess for Shared<'_> {
    fn read32(&self, offset: u32) -> u32 {
        self.0.borrow().read32(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.0.borrow_mut().write32(offset, value);
    }
}

#[test]
fn a_node_is_announced_after_the_acknowledge_and_before_the_rearm() {
    let state = mapped();
    let tree = RefCell::new(Tree::default());
    state.enable(&mut Shared(&tree));
    assert!(state.set_hw_nodes(1 << 1));
    tree.borrow_mut().writes.clear();
    tree.borrow_mut().raise(4);
    let mut calls = 0;
    assert!(state.service(&mut Shared(&tree), |node| {
        calls += 1;
        assert_eq!(node, 1);
        assert_eq!(tree.borrow().writes, [(LEAF, 1 << 4)]);
        // Work that ends during the notification raises the vector again.
        tree.borrow_mut().raise(4);
    }));
    assert_eq!(calls, 1);
    assert_eq!(
        tree.borrow().writes[1..],
        [
            (TOP_EN_CLEAR, NONSTALL_SUBTREE),
            (TOP_EN_SET, NONSTALL_SUBTREE)
        ]
    );
    // It is still pending for the next interrupt.
    assert!(state.service(&mut Shared(&tree), |_| calls += 1));
    assert_eq!(calls, 2);
}

#[test]
fn a_node_without_an_enabled_vector_cannot_get_hardware_queues() {
    let state = mapped();
    let mut tree = Tree::default();
    state.enable(&mut tree);
    // Node 4 has no vector. The request is refused as a whole.
    assert!(!state.set_hw_nodes(1 << 0 | 1 << 4));
    tree.raise(0);
    assert!(state.service(&mut tree, quiet));
    // Without a table there is no such node at all.
    assert!(!State::new().set_hw_nodes(1));
    assert!(State::new().set_hw_nodes(0));
}

#[test]
fn nothing_is_announced_once_the_tree_is_masked() {
    let state = mapped();
    let mut tree = Tree::default();
    state.arm();
    state.enable(&mut tree);
    assert!(state.set_hw_nodes(1));
    assert!(state.close());
    state.mask(&mut tree);
    tree.raise(0);
    assert!(!state.service(&mut tree, quiet));
}

#[test]
fn the_notification_names_the_node_where_the_wdk_puts_it() {
    let packet = super::super::monitored_fence_packet(5);
    // SAFETY: 50h bytes without padding (every gap is a named field).
    let words: [u32; 20] = unsafe { core::mem::transmute(packet) };
    let mut want = [0; 20];
    // InterruptType, MonitoredFenceSignaled.NodeOrdinal.
    (want[0], want[2]) = (11, 5);
    assert_eq!(words, want);
}

#[test]
fn scheduling_log_notification_matches_621_and_wdk() {
    for (node, engine) in [(0, 0), (3, 7), (u32::MAX, 0x8000_0000)] {
        let packet = super::super::DxgkArgCbNotifyInterruptData::scheduling_log(node, engine);
        // SAFETY: all 0x50 bytes are named fields.
        let words: [u32; 20] = unsafe { core::mem::transmute(packet) };
        let mut want = [0; 20];
        (want[0], want[2], want[3]) = (15, node, engine);
        assert_eq!(words, want);
    }
}
