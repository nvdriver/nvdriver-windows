use super::*;
use std::collections::BTreeMap;
use std::vec::Vec;

/// The tree and the engine's words. `stuck` models a route register that
/// ignores writes.
#[derive(Default)]
struct Card {
    words: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    stuck: bool,
}

const LEAF6: u32 = LEAF + 24;
const EN6: u32 = LEAF_EN_SET + 24;
const CLR6: u32 = LEAF_EN_CLEAR + 24;

impl Card {
    fn nvdriver() -> Self {
        let mut c = Self::default();
        c.words.insert(gr::ROUTE, 0x4000_00c0);
        c
    }

    fn word(&self, offset: u32) -> u32 {
        self.words.get(&offset).copied().unwrap_or(0)
    }

    /// The fault of the trace: the engine raises its vector.
    fn fault(&mut self) {
        self.words.insert(gr::INTR, 0x0020_0000);
        self.words.insert(gr::EXCEPTION, 0x0100_0000);
        self.words.insert(gr::GPC_PENDING, 0x7ff);
        self.words.insert(gr::CURRENT, 0x807e_fbad);
        self.words.insert(LEAF6, 1);
        self.words.insert(TOP, 1 << 3);
    }

    /// The engine stops at a method, as three times in the trace.
    fn method(&mut self, addr: u32, data: u32) {
        self.words.insert(gr::INTR, gr::INTR_METHOD);
        self.words.insert(gr::METHOD_ADDR, addr);
        self.words.insert(gr::METHOD_DATA, data);
        self.words.insert(LEAF6, 1);
        self.words.insert(TOP, 1 << 3);
    }

    fn written(&self, offset: u32) -> Vec<u32> {
        self.writes
            .iter()
            .filter(|w| w.0 == offset)
            .map(|w| w.1)
            .collect()
    }
}

impl MmioAccess for Card {
    fn read32(&self, offset: u32) -> u32 {
        self.word(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.writes.push((offset, value));
        match offset {
            gr::ROUTE => {
                if !self.stuck {
                    self.words.insert(offset, value);
                }
            }
            TOP_EN_SET => *self.words.entry(TOP_EN_SET).or_default() |= value,
            TOP_EN_CLEAR => *self.words.entry(TOP_EN_SET).or_default() &= !value,
            EN6 => *self.words.entry(EN6).or_default() |= value,
            CLR6 => *self.words.entry(EN6).or_default() &= !value,
            LEAF6 => {
                // Write 1 to clear; the engine raises it again while
                // anything is pending.
                let raised = u32::from(self.word(gr::INTR) != 0);
                self.words
                    .insert(LEAF6, (self.word(LEAF6) & !value) | raised);
            }
            // Write 1 to clear; a reset is modelled by the test.
            gr::INTR => *self.words.entry(gr::INTR).or_default() &= !value,
            gr::ACCESS | gr::METHOD_EFFECT | gr::RETRIGGER => {
                self.words.insert(offset, value);
            }
            o => panic!("write to {o:#x}"),
        }
    }
}

#[test]
fn start_moves_the_route_and_enables_one_vector() {
    let mut card = Card::nvdriver();
    let state = State::new();
    assert_eq!(
        state.enable(&mut card),
        Start::Routed {
            before: 0x4000_00c0,
            after: 0x8000_00c0
        }
    );
    assert!(state.live());
    assert_eq!(card.word(gr::ROUTE), 0x8000_00c0);
    assert_eq!(card.word(EN6), 1);
    assert_eq!(card.word(TOP_EN_SET), 1 << 3);
    // The route first, the top enable last.
    assert_eq!(card.writes.first(), Some(&(gr::ROUTE, 0x8000_00c0)));
    assert_eq!(card.writes.last(), Some(&(TOP_EN_SET, 1 << 3)));
}

#[test]
fn a_route_that_is_already_stocks_is_not_written() {
    let mut card = Card::default();
    card.words.insert(gr::ROUTE, 0x8000_00c0);
    let state = State::new();
    assert!(matches!(state.enable(&mut card), Start::Routed { .. }));
    assert!(card.written(gr::ROUTE).is_empty());
    state.mask(&mut card);
    assert_eq!(card.word(gr::ROUTE), 0x8000_00c0);
}

#[test]
fn no_route_and_a_refused_write_enable_nothing() {
    for word in [u32::MAX, 0xbadf_5040, 0, 0x4000_0005] {
        let mut card = Card::default();
        card.words.insert(gr::ROUTE, word);
        let state = State::new();
        assert_eq!(state.enable(&mut card), Start::NoRoute(word));
        assert!(card.writes.is_empty());
        assert!(!state.live());
    }
    let mut card = Card::nvdriver();
    card.stuck = true;
    let state = State::new();
    assert_eq!(
        state.enable(&mut card),
        Start::Refused {
            before: 0x4000_00c0,
            after: 0x4000_00c0
        }
    );
    assert!(!state.live());
    assert_eq!(card.written(gr::ROUTE), [0x8000_00c0, 0x4000_00c0]);
    assert_eq!(card.word(EN6), 0);
    assert!(!state.service(&mut card));
}

#[test]
fn the_fault_is_acknowledged_reported_once_and_held_off() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.writes.clear();
    card.fault();
    assert!(state.service(&mut card));
    // Mask, stock's acknowledge, then the top re-arm as the last writes.
    assert_eq!(
        card.writes,
        [
            (CLR6, 1),
            (LEAF6, 1),
            (TOP_EN_CLEAR, 1 << 3),
            (TOP_EN_SET, 1 << 3)
        ]
    );
    assert!(state.held());
    assert_eq!(card.word(EN6), 0);
    // The engine still raises the vector: no second interrupt is taken.
    assert_eq!(card.word(LEAF6), 1);
    assert!(!state.service(&mut card));
    assert!(state.deferred());
    assert!(!state.deferred());
    let (n, status) = state.take().expect("one exception");
    assert_eq!(n, 1);
    assert_eq!(
        status,
        Status {
            intr: 0x0020_0000,
            exception: 0x0100_0000,
            gpc_pending: 0x7ff,
            current: 0x807e_fbad
        }
    );
    assert_eq!(status.instance(), Some(0x7_efba_d000));
    assert_eq!(state.take(), None);
}

#[test]
fn the_vector_comes_back_only_after_the_engine_is_clear() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.fault();
    state.service(&mut card);
    // Taken by the interrupt routine: not reported a second time.
    assert_eq!(state.rearm(&mut card), Rearm::Held(0x0020_0000));
    assert_eq!(card.word(EN6), 0);
    // A device that is gone, or a register that cannot be read: stay held.
    for word in [u32::MAX, 0xbadf_1100] {
        card.words.insert(gr::INTR, word);
        assert_eq!(state.rearm(&mut card), Rearm::Held(word));
    }
    // The reset cleared the engine.
    card.words.insert(gr::INTR, 0);
    assert_eq!(state.rearm(&mut card), Rearm::Enabled);
    assert!(!state.held());
    assert_eq!(card.word(EN6), 1);
    assert_eq!(card.word(LEAF6), 0);
    assert_eq!(state.rearm(&mut card), Rearm::Idle);
    // The next fault is taken again.
    card.fault();
    assert!(state.service(&mut card));
    assert_eq!(state.take().map(|t| t.0), Some(2));
}

#[test]
fn another_subtree_or_another_leaf_bit_is_not_ours() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.writes.clear();
    card.words.insert(TOP, 1);
    assert!(!state.service(&mut card));
    assert!(card.writes.is_empty());
    card.words.insert(TOP, 1 << 3);
    card.words.insert(LEAF6, 2);
    assert!(!state.service(&mut card));
    assert_eq!(card.writes, [(TOP_EN_CLEAR, 1 << 3), (TOP_EN_SET, 1 << 3)]);
    card.words.insert(TOP, u32::MAX);
    assert!(!state.service(&mut card));
}

#[test]
fn stop_puts_the_route_back_and_refuses_a_later_start() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.arm();
    state.enable(&mut card);
    card.fault();
    state.service(&mut card);
    assert!(state.close());
    state.mask(&mut card);
    assert_eq!(card.word(gr::ROUTE), 0x4000_00c0);
    assert_eq!(card.word(EN6), 0);
    assert_eq!(card.word(TOP_EN_SET), 0);
    assert!(!state.live());
    assert!(!state.held());
    assert_eq!(state.enable(&mut card), Start::Closed);
    assert!(!state.service(&mut card));
    assert_eq!(state.rearm(&mut card), Rearm::Idle);
    // The next device start opens it again.
    state.open();
    assert!(matches!(state.enable(&mut card), Start::Routed { .. }));
}

#[test]
fn the_enables_are_applied_again_after_the_completion_start_cleared_them() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    // `intr::State::enable` writes every leaf's enable clear.
    card.write32(CLR6, u32::MAX);
    assert_eq!(card.word(EN6), 0);
    card.writes.clear();
    assert!(matches!(state.enable(&mut card), Start::Routed { .. }));
    assert_eq!(card.word(EN6), 1);
    assert!(card.written(gr::ROUTE).is_empty());
    // Held off: the leaf enable stays clear.
    card.fault();
    state.service(&mut card);
    state.enable(&mut card);
    assert_eq!(card.word(EN6), 0);
}

#[test]
fn off_by_default() {
    assert!(!on());
    let mut card = Card::nvdriver();
    let state = State::new();
    assert!(!state.service(&mut card));
    state.mask(&mut card);
    assert_eq!(state.rearm(&mut card), Rearm::Idle);
    assert!(card.writes.is_empty());
}

fn report(state: &State, fatal: [u32; 6]) -> [u32; STATE_WORDS] {
    let mut bytes = [0u8; STATE_WORDS * 4];
    assert_eq!(state.report(&mut bytes, fatal), Some(STATE_WORDS * 4));
    core::array::from_fn(|i| u32::from_le_bytes(*bytes[i * 4..].first_chunk().expect("a word")))
}

/// A stopped method gets stock's service in the interrupt routine and the
/// vector stays enabled (measured: left pending behind a masked vector,
/// these end the firmware session).
#[test]
fn a_method_is_serviced_and_the_vector_stays_enabled() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    for n in 1..=3 {
        card.method(0x10b0, 1);
        card.writes.clear();
        assert!(state.service(&mut card));
        assert!(!state.held());
        assert_eq!(card.word(EN6), 1);
        assert_eq!(card.word(gr::INTR), 0);
        // Stock's writes, in its order, between the leaf acknowledge and
        // the enable.
        let engine: Vec<_> = card.writes.iter().filter(|w| w.0 < LEAF).copied().collect();
        assert_eq!(
            engine,
            [
                (gr::ACCESS, 0),
                (gr::ACCESS, 0x1_0000),
                (gr::METHOD_EFFECT, 0x4_0000),
                (gr::INTR, 0x10),
                (gr::ACCESS, 0x1_0001),
                (gr::RETRIGGER, 1),
            ]
        );
        assert_eq!(card.writes[0], (CLR6, 1));
        assert_eq!(card.writes[1], (LEAF6, 1));
        assert_eq!(state.take(), None);
        assert_eq!(state.take_method(), Some((0x10b0, 1, n, 0)));
        assert_eq!(state.take_method(), None);
        assert!(state.deferred());
    }
    let words = report(&state, [0; 6]);
    assert_eq!(words[0], STATE_VERSION);
    assert_eq!(words[2], 1);
    assert_eq!(&words[3..6], [1, 0x4000_00c0, 0x8000_00c0]);
    assert_eq!(&words[6..15], [3, 3, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&words[17..19], [0x10b0, 1]);
}

/// A method the trace does not show is acknowledged without the traced
/// effect, and counted apart.
#[test]
fn another_method_is_acknowledged_and_counted_apart() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.method(0x1234, 7);
    assert!(state.service(&mut card));
    assert!(!state.held());
    assert!(card.written(gr::METHOD_EFFECT).is_empty());
    assert_eq!(card.written(gr::ACCESS), [0, 0x1_0000, 0x1_0001]);
    assert_eq!(state.take_method(), Some((0x1234, 7, 0, 1)));
    let words = report(&state, [0; 6]);
    assert_eq!(&words[6..9], [1, 0, 1]);
    assert_eq!(&words[17..19], [0x1234, 7]);
}

/// Any other value is held off, counted and kept; an exception that
/// appears meanwhile is reported once by the thread's look.
#[test]
fn an_unknown_value_holds_the_vector_and_a_later_exception_is_still_reported() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.words.insert(gr::INTR, 0x100);
    card.words.insert(LEAF6, 1);
    card.words.insert(TOP, 1 << 3);
    assert!(state.service(&mut card));
    let (_, status) = state.take().expect("taken");
    assert!(!status.exception_pending());
    for _ in 0..3 {
        assert_eq!(state.rearm(&mut card), Rearm::Held(0x100));
        assert!(!state.service(&mut card));
    }
    assert_eq!(card.word(EN6), 0);
    assert!(card.written(gr::INTR).is_empty());
    let words = report(&state, [0; 6]);
    assert_eq!(words[2], 3);
    assert_eq!(&words[9..13], [0, 1, 0, 1]);
    assert_eq!((words[15], words[19]), (0x100, 0x100));
    // The fault arrives while the vector is held off.
    card.fault();
    card.words.insert(gr::INTR, 0x0020_0100);
    let Rearm::Exception(status) = state.rearm(&mut card) else {
        panic!("the exception is reported");
    };
    assert_eq!(status.instance(), Some(0x7_efba_d000));
    assert_eq!(state.rearm(&mut card), Rearm::Held(0x0020_0100));
    assert_eq!(state.take(), None);
    assert_eq!(report(&state, [0; 6])[9], 1);
    // Cleared by the reset: enabled, and the next exception is taken by
    // the interrupt routine again.
    card.words.insert(gr::INTR, 0);
    assert_eq!(state.rearm(&mut card), Rearm::Enabled);
    card.fault();
    assert!(state.service(&mut card));
    assert_eq!(state.rearm(&mut card), Rearm::Held(0x0020_0000));
    let words = report(&state, [0; 6]);
    assert_eq!(&words[9..14], [2, 1, 0, 2, 1]);
    assert_eq!(&words[15..17], [0x0020_0000, 0x0100_0000]);
}

/// A method beside an exception is not serviced: the exception path.
#[test]
fn a_method_beside_an_exception_is_held_with_it() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.fault();
    card.words.insert(gr::INTR, 0x0020_0010);
    assert!(state.service(&mut card));
    assert!(state.held());
    assert!(card.written(gr::ACCESS).is_empty());
    assert!(card.written(gr::INTR).is_empty());
    assert_eq!(state.take_method(), None);
    assert_eq!(state.rearm(&mut card), Rearm::Held(0x0020_0010));
    // The reset leaves a method waiting alone: the thread services it.
    card.words.insert(gr::INTR, gr::INTR_METHOD);
    card.words.insert(gr::METHOD_ADDR, 0x10b0);
    card.words.insert(gr::METHOD_DATA, 1);
    assert_eq!(state.rearm(&mut card), Rearm::Enabled);
    assert_eq!(card.written(gr::METHOD_EFFECT), [0x4_0000]);
    assert_eq!(state.take_method(), Some((0x10b0, 1, 1, 0)));
}

/// More than `BURST` in a window: held off, and the thread answers one
/// per look until the window is opened again.
#[test]
fn a_burst_is_held_off_and_answered_by_the_thread() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    for _ in 0..BURST {
        card.method(0x10b0, 1);
        assert!(state.service(&mut card));
        assert!(!state.held());
    }
    card.method(0x10b0, 1);
    assert!(state.service(&mut card));
    assert!(state.held());
    assert_eq!(card.word(EN6), 0);
    assert_eq!(card.word(gr::INTR), gr::INTR_METHOD);
    let words = report(&state, [0; 6]);
    assert_eq!((words[7], words[14], words[10]), (BURST, 1, 0));
    // The thread: a new window, the service, the enable.
    state.window();
    assert_eq!(state.rearm(&mut card), Rearm::Enabled);
    assert_eq!(card.word(gr::INTR), 0);
    card.method(0x10b0, 1);
    assert!(state.service(&mut card));
    assert!(!state.held());
    assert_eq!(report(&state, [0; 6])[7], BURST + 2);
}

/// The leaf bit with nothing in `400100h` is counted and not held.
#[test]
fn an_empty_interrupt_is_counted_and_not_held() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    card.words.insert(LEAF6, 1);
    card.words.insert(TOP, 1 << 3);
    assert!(state.service(&mut card));
    assert!(!state.held());
    assert_eq!(card.word(EN6), 1);
    assert_eq!(report(&state, [0; 6])[11], 1);
}

/// The report: its size, the fatal words at its end, and a new device
/// start clears the counters.
#[test]
fn the_report_carries_the_fatal_cause_and_starts_again_with_the_device() {
    let mut card = Card::nvdriver();
    let state = State::new();
    assert_eq!(state.report(&mut [0u8; STATE_WORDS * 4 - 1], [0; 6]), None);
    assert_eq!(report(&state, [0; 6])[1..], [0; STATE_WORDS - 1]);
    state.arm();
    state.enable(&mut card);
    card.method(0x10b0, 1);
    state.service(&mut card);
    let words = report(&state, [2, 0x4b, 0x68, 0x4c, 0x1234, 3]);
    assert_eq!(words[2], 0b1001);
    assert_eq!(&words[20..26], [2, 0x4b, 0x68, 0x4c, 0x1234, 3]);
    assert_eq!(words.len(), 50);
    // The stop keeps what the start found.
    assert!(state.close());
    state.mask(&mut card);
    assert_eq!(state.enable(&mut card), Start::Closed);
    let words = report(&state, [0; 6]);
    assert_eq!(&words[2..6], [0b100, 1, 0x4000_00c0, 0x8000_00c0]);
    assert_eq!(words[7], 1);
    state.open();
    assert_eq!(report(&state, [0; 6])[2..], [0; STATE_WORDS - 2]);
}

/// A thread that passed the stop's check and enables afterwards: the stop
/// sees it armed and masks; an enable that comes after the mask is refused.
#[test]
fn a_stop_masks_for_a_thread_that_armed_but_had_not_enabled_yet() {
    let mut card = Card::nvdriver();
    let state = State::new();
    assert!(!state.close());
    state.open();
    state.arm();
    // The stop runs before the thread's enable.
    assert!(state.close());
    state.mask(&mut card);
    assert_eq!(state.enable(&mut card), Start::Closed);
    assert!(card.writes.is_empty());
    // The other order: enabled, then the stop.
    state.open();
    state.arm();
    assert!(matches!(state.enable(&mut card), Start::Routed { .. }));
    assert!(state.close());
    state.mask(&mut card);
    assert_eq!(card.word(gr::ROUTE), 0x4000_00c0);
    assert_eq!(card.word(EN6), 0);
}

/// The record limit is per adapter, per kind and per device start.
#[test]
fn the_record_limit_is_per_adapter_kind_and_start() {
    let (a, b) = (State::new(), State::new());
    for _ in 0..LOG_LIMIT {
        assert!(a.may_log(Log::Exception));
    }
    assert!(!a.may_log(Log::Exception));
    // Another kind, and another adapter, have their own.
    assert!(a.may_log(Log::Other));
    assert!(a.may_log(Log::Method));
    assert!(b.may_log(Log::Exception));
    a.open();
    assert!(a.may_log(Log::Exception));
}

/// The first eight methods that are not the traced one are kept with
/// their data; later ones are counted only.
#[test]
fn the_first_eight_other_methods_are_kept() {
    let mut card = Card::nvdriver();
    let state = State::new();
    state.enable(&mut card);
    for n in 0..10 {
        state.window();
        card.method(0x2000 + 4 * n, 0x100 + n);
        assert!(state.service(&mut card));
        card.method(0x10b0, 1);
        assert!(state.service(&mut card));
    }
    let words = report(&state, [0; 6]);
    assert_eq!((words[7], words[8]), (10, 10));
    for n in 0..8 {
        let at = 34 + 2 * n as usize;
        assert_eq!(&words[at..at + 2], [0x2000 + 4 * n, 0x100 + n]);
    }
    state.open();
    assert_eq!(report(&state, [0; 6])[34..], [0; 16]);
}

/// A unit scan in the report.
#[test]
fn a_scan_is_counted_with_its_duration_and_first_unit() {
    let state = State::new();
    let scan = gr::Scan {
        gpc_pending: 0x7ff,
        gpcs: 11,
        tpcs: 85,
        sms: 170,
        sms_in_error: 170,
        first: gr::Sm {
            unit: 2 << 16 | 3 << 8 | 1,
            control: 0x1c01,
            error: 0x0801_0017,
            error2: 4,
            pc: [0x9f340, 0x100],
        },
        unreadable: false,
    };
    state.note_scan(&scan, 1234);
    let words = report(&state, [0; 6]);
    assert_eq!(
        &words[26..34],
        [
            1,
            1234,
            11 << 16 | 85,
            170 << 16 | 170,
            0x2_0301,
            0x0801_0017,
            4,
            0x9f340
        ]
    );
    state.note_scan(
        &gr::Scan {
            unreadable: true,
            ..gr::Scan::default()
        },
        7,
    );
    let words = report(&state, [0; 6]);
    assert_eq!((words[26], words[27], words[30]), (2, 7, 1 << 31));
}

#[test]
fn the_scan_needs_both_bits() {
    for (mode, want) in [(0, false), (1, false), (2, false), (3, true), (7, true)] {
        assert_eq!(mode & 3 == 3, want);
    }
    assert!(!scans());
}
