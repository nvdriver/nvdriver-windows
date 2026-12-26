//! The graphics engine's stall interrupt on the host (issue #277), behind
//! `Trial\GrException` until proven. Off: no register is written.
//!
//! Measured (`nv_win_core::gpu::gr_exception`, trace of 2026-12-26): stock
//! has the engine's stall vector routed to the host (`400154h` =
//! `800000C0h`, leaf 6 bit 0, enabled) and handles graphics exceptions in
//! the host. This driver leaves the route at `400000C0h`, sees no interrupt
//! when pending work faults, and learns of the stopped channel from
//! Dxgkrnl's timeout.
//!
//! What this does (bit 0 of the value): at the point where the completion
//! thread may touch the tree it moves the route to the host, as stock has
//! it, and enables that one vector. The interrupt routine acknowledges the
//! leaf bit as stock does and then, by what `400100h` holds:
//!
//! - `10h`, a method the engine stopped at: stock's service of it, access
//!   for access (`gr_exception::service_method`), and the vector stays
//!   enabled. Measured on hardware on 2026-12-26: with the route on the
//!   host and these left pending behind a masked vector, GSP-RM stopped
//!   answering within minutes and every new context failed.
//! - an exception (`00200000h`), or any other value: the status words
//!   stock's routine reads first are kept and the vector is masked,
//!   because the engine keeps that interrupt until it is serviced or reset
//!   and this driver does neither here. The completion thread logs the
//!   status (`GrExc` for an exception, `GrIntr` for anything else,
//!   `GrExcP`) and enables the vector again once the engine has nothing
//!   pending (after the reset that Dxgkrnl's timeout asks for). While the
//!   vector is held off the thread looks every 100 ms, services a method
//!   that waits alone, and reports an exception that appears meanwhile.
//!
//! Not as stock, and the boundary of this change: stock's exception
//! service (96,982 register accesses in the traced round, see the module
//! above) is not reproduced, and the faulting channel is not reported to
//! Dxgkrnl from here. With the switch on, an exception is therefore seen
//! at once and logged with the engine's context, and recovery is still
//! the timeout path.
//!
//! What happened is kept in counters that do not depend on the kernel
//! log (`report`, `IOCTL_NV_ADMIN_GR_STATE`, `tools/gr_state.py`).
//!
//! Start, stop and the re-enable run under the interrupt lock, like the
//! completion interrupt's (`intr::State`), whose enable clears every leaf
//! enable: the thread applies this one again after it.
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use nv_win_core::gpu::gr_exception::{self as gr, Status, Vector};
use nv_win_core::gpu::MmioAccess;

const LEAF: u32 = 0x00b8_1000;
const LEAF_EN_SET: u32 = 0x00b8_1200;
const LEAF_EN_CLEAR: u32 = 0x00b8_1400;
const TOP: u32 = 0x00b8_1600;
const TOP_EN_SET: u32 = 0x00b8_1608;
const TOP_EN_CLEAR: u32 = 0x00b8_1610;

/// `Trial\GrException` at device start. Bit 0: route the vector to the
/// host, service methods and report exceptions. Bit 1 (with bit 0): at an
/// exception the thread also walks the units as stock's service does,
/// reads only (`gr_exception::scan`); stock's writes of that service are
/// not made (see there). Other bits: reserved, ignored.
pub(crate) static MODE: AtomicU32 = AtomicU32::new(0);

pub(crate) fn on() -> bool {
    MODE.load(Ordering::Relaxed) & 1 != 0
}

pub(crate) fn scans() -> bool {
    MODE.load(Ordering::Relaxed) & 3 == 3
}

/// What the start found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    /// The vector is routed to the host and enabled.
    Routed { before: u32, after: u32 },
    /// The route register holds no route: nothing was written.
    NoRoute(u32),
    /// The write did not take: the old word was written back.
    Refused { before: u32, after: u32 },
    /// The device is stopping.
    Closed,
}

/// Records of each kind per device start.
pub(crate) const LOG_LIMIT: u32 = 16;

/// The kinds of record `may_log` counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Log {
    Exception,
    Other,
    Method,
    Scan,
}

/// Interrupts of the vector the interrupt routine answers in 100 ms (the
/// thread opens a new window). Beyond it the vector is held off and the
/// thread answers, ten times a second. Stock took three in a round of 72 s.
pub(crate) const BURST: u32 = 64;

/// Words of the state report (`IOCTL_NV_ADMIN_GR_STATE`), all `u32`,
/// little endian, in this order.
pub(crate) const STATE_WORDS: usize = 50;
/// Word 0. 2: words 26..49 added.
pub(crate) const STATE_VERSION: u32 = 2;
/// Methods other than the traced one whose address and data are kept.
pub(crate) const OTHERS_KEPT: usize = 8;

// Word indices of the report that this module keeps (`State::words`).
/// 0 not tried, 1 routed, 2 refused, 3 no route, 4 device stopping.
const W_START: usize = 0;
const W_ROUTE_BEFORE: usize = 1;
const W_ROUTE_AFTER: usize = 2;
/// Interrupts of the vector taken by the interrupt routine.
const W_INTERRUPTS: usize = 3;
/// Method services with the traced method and data.
const W_METHODS: usize = 4;
/// Other methods, acknowledged without an effect.
const W_METHODS_OTHER: usize = 5;
const W_EXCEPTIONS: usize = 6;
/// Values of `400100h` that are neither.
const W_UNKNOWN: usize = 7;
/// The leaf bit with `400100h` = 0.
const W_EMPTY: usize = 8;
/// Times the vector was held off, and enabled again.
const W_HOLDS: usize = 9;
const W_REARMS: usize = 10;
/// Times the burst limit held the vector off.
const W_BURSTS: usize = 11;
/// `400100h` and `400108h` at the last hold or look.
const W_LAST_INTR: usize = 12;
const W_LAST_EXCEPTION: usize = 13;
/// `400704h` and `400708h` of the last method.
const W_LAST_METHOD: usize = 14;
const W_LAST_DATA: usize = 15;
/// The last `400100h` that was neither a method nor an exception.
const W_LAST_UNKNOWN: usize = 16;
const KEPT: usize = 17;

/// What the thread's look at a held-off vector found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rearm {
    /// Not held, not live, or stopping: nothing read.
    Idle,
    /// The engine has nothing pending: the vector is enabled again.
    Enabled,
    /// Still pending (the word), or not readable: stays held off.
    Held(u32),
    /// An exception appeared while the vector was held off for another
    /// interrupt: reported once per hold.
    Exception(Status),
}

/// One adapter's state. Zero-valid in the cleared adapter allocation.
pub(crate) struct State {
    /// The route is moved and the vector enabled. Changes under the
    /// interrupt lock only.
    live: AtomicBool,
    /// No start from here on (device stop).
    closed: AtomicBool,
    /// The completion thread has asked for the start in this device start.
    armed: AtomicBool,
    /// The exception of the current hold has been reported.
    told: AtomicBool,
    /// Records written since the device start, by `Log`.
    logged: [AtomicU32; 4],
    /// Words 26..33 of the report: the unit scans.
    scan: [AtomicU32; 8],
    /// Words 34..49: address and data of the first `OTHERS_KEPT` methods
    /// that were not the traced one.
    others: [AtomicU32; OTHERS_KEPT * 2],
    /// The counters of the report.
    words: [AtomicU32; KEPT],
    /// Interrupts answered in the current window.
    burst: AtomicU32,
    /// Method services the thread has logged.
    methods_logged: AtomicU32,
    /// The route word before the move, to put back at the stop.
    before: AtomicU32,
    /// Leaf in bits 8..15, bit in bits 0..7.
    vector: AtomicU32,
    /// The interrupt routine masked the vector and waits for the thread.
    held: AtomicBool,
    /// Exceptions taken since the start.
    taken: AtomicU32,
    /// The last one the thread reported.
    reported: AtomicU32,
    fired: AtomicBool,
    status: [AtomicU32; 4],
}

impl State {
    #[cfg(test)]
    pub(crate) const fn new() -> Self {
        Self {
            live: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            armed: AtomicBool::new(false),
            told: AtomicBool::new(false),
            logged: [const { AtomicU32::new(0) }; 4],
            scan: [const { AtomicU32::new(0) }; 8],
            others: [const { AtomicU32::new(0) }; OTHERS_KEPT * 2],
            words: [const { AtomicU32::new(0) }; KEPT],
            burst: AtomicU32::new(0),
            methods_logged: AtomicU32::new(0),
            before: AtomicU32::new(0),
            vector: AtomicU32::new(0),
            held: AtomicBool::new(false),
            taken: AtomicU32::new(0),
            reported: AtomicU32::new(0),
            fired: AtomicBool::new(false),
            status: [const { AtomicU32::new(0) }; 4],
        }
    }

    /// Device start, before the completion thread exists.
    pub(crate) fn open(&self) {
        self.held.store(false, Ordering::Relaxed);
        self.fired.store(false, Ordering::Relaxed);
        self.taken.store(0, Ordering::Relaxed);
        self.reported.store(0, Ordering::Relaxed);
        self.told.store(false, Ordering::Relaxed);
        for n in self
            .logged
            .iter()
            .chain(&self.words)
            .chain(&self.scan)
            .chain(&self.others)
        {
            n.store(0, Ordering::Relaxed);
        }
        self.burst.store(0, Ordering::Relaxed);
        self.methods_logged.store(0, Ordering::Relaxed);
        self.armed.store(false, Ordering::SeqCst);
        self.closed.store(false, Ordering::SeqCst);
    }

    /// Whether one more record of this kind may be written: `LOG_LIMIT` of
    /// each kind per device start of this adapter.
    pub(crate) fn may_log(&self, kind: Log) -> bool {
        self.logged[kind as usize].fetch_add(1, Ordering::Relaxed) < LOG_LIMIT
    }

    fn count(&self, word: usize) {
        self.words[word].fetch_add(1, Ordering::Relaxed);
    }

    fn set(&self, word: usize, value: u32) {
        self.words[word].store(value, Ordering::Relaxed);
    }

    fn word(&self, word: usize) -> u32 {
        self.words[word].load(Ordering::Relaxed)
    }

    /// The state report: `STATE_WORDS` words, or `None` for a buffer that
    /// is too small. Atomics only. `fatal`: the session's
    /// `fatal_words`, zero without a session.
    ///
    /// | word | meaning |
    /// |---|---|
    /// | 0 | version (1) |
    /// | 1 | `Trial\GrException` as read at the device start |
    /// | 2 | bit 0 live, bit 1 held off, bit 2 stopping, bit 3 armed |
    /// | 3 | start: 0 not tried, 1 routed, 2 refused, 3 no route, 4 stopping |
    /// | 4, 5 | `400154h` before and after the start |
    /// | 6 | interrupts of the vector taken |
    /// | 7 | method services (`400100h` = `10h`) with the traced method |
    /// | 8 | other methods, acknowledged without an effect |
    /// | 9 | exceptions |
    /// | 10 | other values of `400100h` |
    /// | 11 | the leaf bit with `400100h` = 0 |
    /// | 12, 13 | times held off, times enabled again |
    /// | 14 | times the burst limit held it off |
    /// | 15, 16 | `400100h` and `400108h` at the last hold or look |
    /// | 17, 18 | `400704h` and `400708h` of the last method |
    /// | 19 | the last other value of `400100h` |
    /// | 20 | GSP-RM fatal: 0 no, 1 by its own event, 2 three requests unanswered |
    /// | 21..23 | the event's function, or the three functions, newest first |
    /// | 24 | sequence number of that event or of the third request |
    /// | 25 | waits that expired since the firmware started |
    /// | 26 | unit scans run (`Trial\GrException` bit 1) |
    /// | 27 | duration of the last, microseconds |
    /// | 28 | its GPCs in bits 16.., TPCs with an exception in bits 0..15 |
    /// | 29 | its SMs read in bits 16.., SMs with an error code in bits 0..15 |
    /// | 30 | its first SM in error: GPC bits 16.., TPC bits 8..15, SM bits 0..7; bit 31: a word could not be read |
    /// | 31..33 | that SM's error word (`+30h`), second error word (`+34h`) and `+38h` |
    /// | 34..49 | `400704h`, `400708h` of the first 8 methods that were not the traced one |
    pub(crate) fn report(&self, out: &mut [u8], fatal: [u32; 6]) -> Option<usize> {
        let out = out.get_mut(..STATE_WORDS * 4)?;
        let flags = u32::from(self.live())
            | u32::from(self.held()) << 1
            | u32::from(self.closed.load(Ordering::Relaxed)) << 2
            | u32::from(self.armed.load(Ordering::Relaxed)) << 3;
        let head = [STATE_VERSION, MODE.load(Ordering::Relaxed), flags];
        let words = head
            .into_iter()
            .chain(self.words.iter().map(|w| w.load(Ordering::Relaxed)))
            .chain(fatal)
            .chain(self.scan.iter().map(|w| w.load(Ordering::Relaxed)))
            .chain(self.others.iter().map(|w| w.load(Ordering::Relaxed)));
        for (slot, word) in out.chunks_exact_mut(4).zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        Some(STATE_WORDS * 4)
    }

    /// The thread ran a unit scan that took `us` microseconds.
    pub(crate) fn note_scan(&self, scan: &gr::Scan, us: u32) {
        let words = [
            us,
            scan.gpcs << 16 | scan.tpcs & 0xffff,
            scan.sms << 16 | scan.sms_in_error & 0xffff,
            scan.first.unit | u32::from(scan.unreadable) << 31,
            scan.first.error,
            scan.first.error2,
            scan.first.pc[0],
        ];
        for (slot, word) in self.scan[1..].iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.scan[0].fetch_add(1, Ordering::Release);
    }

    /// The thread opens a new window of `BURST` interrupts.
    pub(crate) fn window(&self) {
        self.burst.store(0, Ordering::Relaxed);
    }

    /// A method service the thread has not logged yet: address, data,
    /// services with the traced method, other methods.
    pub(crate) fn take_method(&self) -> Option<(u32, u32, u32, u32)> {
        let (traced, other) = (self.word(W_METHODS), self.word(W_METHODS_OTHER));
        let n = traced.wrapping_add(other);
        if self.methods_logged.swap(n, Ordering::Relaxed) == n {
            return None;
        }
        Some((
            self.word(W_LAST_METHOD),
            self.word(W_LAST_DATA),
            traced,
            other,
        ))
    }

    /// Stock's service of a stopped method. Returns `400100h` afterwards.
    fn method(&self, bar: &mut impl MmioAccess) -> u32 {
        match gr::service_method(bar, gr::GPCS_TRACED) {
            gr::Serviced::Method(m) => {
                self.set(W_LAST_METHOD, m.addr);
                self.set(W_LAST_DATA, m.data);
                if m.traced {
                    self.count(W_METHODS);
                } else {
                    let n = self.words[W_METHODS_OTHER].fetch_add(1, Ordering::Relaxed) as usize;
                    if n < OTHERS_KEPT {
                        self.others[2 * n].store(m.addr, Ordering::Relaxed);
                        self.others[2 * n + 1].store(m.data, Ordering::Relaxed);
                    }
                }
                m.after
            }
            gr::Serviced::Not(word) => word,
        }
    }

    /// Counts what holds the vector off and keeps the words.
    fn note(&self, status: Status) {
        self.set(W_LAST_INTR, status.intr);
        self.set(W_LAST_EXCEPTION, status.exception);
        if status.exception_pending() {
            self.count(W_EXCEPTIONS);
        } else if status.intr != gr::INTR_METHOD {
            self.count(W_UNKNOWN);
            self.set(W_LAST_UNKNOWN, status.intr);
        }
    }

    /// The completion thread is about to ask for the start. Published
    /// before `enable` reads `closed`, as `close` publishes `closed` before
    /// the stop reads this: one of the two sees the other, so either the
    /// stop masks after the enable or the enable is refused.
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    /// Device stop: no start from here on. Returns whether a start may
    /// have been made, in which case the caller runs `mask` under the
    /// interrupt lock, also for a thread that could not be joined.
    pub(crate) fn close(&self) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        self.armed.load(Ordering::SeqCst)
    }

    pub(crate) fn live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    /// The vector is masked until the engine reports no exception.
    pub(crate) fn held(&self) -> bool {
        self.held.load(Ordering::Acquire)
    }

    fn where_(&self) -> Vector {
        let v = self.vector.load(Ordering::Acquire);
        Vector {
            leaf: v >> 8,
            bit: v & 0xff,
        }
    }

    /// Moves the route to the host and enables its vector. Under the
    /// interrupt lock. Also the way to apply the enables again after the
    /// completion interrupt's start cleared every leaf enable.
    pub(crate) fn enable(&self, bar: &mut impl MmioAccess) -> Start {
        if self.live() && !self.closed.load(Ordering::SeqCst) {
            let v = self.where_();
            if !self.held() {
                bar.write32(LEAF_EN_SET + 4 * v.leaf, v.mask());
            }
            bar.write32(TOP_EN_SET, v.subtree());
            let now = bar.read32(gr::ROUTE);
            return Start::Routed {
                before: self.before.load(Ordering::Relaxed),
                after: now,
            };
        }
        let start = self.start(bar);
        let (kind, before, after) = match start {
            Start::Routed { before, after } => (1, before, after),
            Start::Refused { before, after } => (2, before, after),
            Start::NoRoute(word) => (3, word, word),
            Start::Closed => (4, 0, 0),
        };
        // A refusal at the stop does not replace what the start found.
        if start != Start::Closed || self.word(W_START) == 0 {
            self.set(W_START, kind);
            self.set(W_ROUTE_BEFORE, before);
            self.set(W_ROUTE_AFTER, after);
        }
        start
    }

    fn start(&self, bar: &mut impl MmioAccess) -> Start {
        if self.closed.load(Ordering::SeqCst) {
            return Start::Closed;
        }
        let before = bar.read32(gr::ROUTE);
        let Some(v) = gr::vector(before) else {
            return Start::NoRoute(before);
        };
        let mut after = before;
        if !gr::is_host(before) {
            bar.write32(gr::ROUTE, gr::to_host(before));
            after = bar.read32(gr::ROUTE);
            if after != gr::to_host(before) {
                bar.write32(gr::ROUTE, before);
                return Start::Refused { before, after };
            }
        }
        self.before.store(before, Ordering::Relaxed);
        self.vector.store(v.leaf << 8 | v.bit, Ordering::Release);
        self.held.store(false, Ordering::Release);
        // A bit left pending from before the move is not an interrupt of
        // this start.
        bar.write32(LEAF + 4 * v.leaf, v.mask());
        bar.write32(LEAF_EN_SET + 4 * v.leaf, v.mask());
        self.live.store(true, Ordering::Release);
        bar.write32(TOP_EN_SET, v.subtree());
        Start::Routed { before, after }
    }

    /// Withdraws the enable and puts the route back. Under the interrupt
    /// lock.
    pub(crate) fn mask(&self, bar: &mut impl MmioAccess) {
        if self.live.swap(false, Ordering::AcqRel) {
            let v = self.where_();
            bar.write32(TOP_EN_CLEAR, v.subtree());
            bar.write32(LEAF_EN_CLEAR + 4 * v.leaf, v.mask());
            bar.write32(gr::ROUTE, self.before.load(Ordering::Relaxed));
            self.held.store(false, Ordering::Release);
        }
        self.armed.store(false, Ordering::SeqCst);
    }

    /// The interrupt routine's part. DIRQL: registers and atomics only.
    /// Returns whether a deferred call is wanted.
    pub(crate) fn service(&self, bar: &mut impl MmioAccess) -> bool {
        if !self.live() {
            return false;
        }
        let v = self.where_();
        let top = bar.read32(TOP);
        if top == u32::MAX || top & v.subtree() == 0 {
            return false;
        }
        let leaf = LEAF + 4 * v.leaf;
        let pending = bar.read32(leaf) & bar.read32(LEAF_EN_SET + 4 * v.leaf) & v.mask();
        if pending != 0 {
            // Held off first: the engine keeps the vector raised.
            bar.write32(LEAF_EN_CLEAR + 4 * v.leaf, v.mask());
            // Stock's first write of its service.
            bar.write32(leaf, v.mask());
            self.count(W_INTERRUPTS);
            // Not stock's: one read ahead of its sequence, to tell the
            // method service (which begins with `400500h`) from the rest.
            let mut intr = bar.read32(gr::INTR);
            let within = self.burst.fetch_add(1, Ordering::Relaxed) < BURST;
            if !within {
                self.count(W_BURSTS);
            } else if intr == gr::INTR_METHOD {
                intr = self.method(bar);
            } else if intr == 0 {
                self.count(W_EMPTY);
            }
            if within && intr == 0 {
                // Answered: the vector stays enabled.
                bar.write32(LEAF_EN_SET + 4 * v.leaf, v.mask());
            } else {
                let status = Status {
                    intr,
                    exception: bar.read32(gr::EXCEPTION),
                    gpc_pending: bar.read32(gr::GPC_PENDING),
                    current: bar.read32(gr::CURRENT),
                };
                self.status[0].store(status.intr, Ordering::Relaxed);
                self.status[1].store(status.exception, Ordering::Relaxed);
                self.status[2].store(status.gpc_pending, Ordering::Relaxed);
                self.status[3].store(status.current, Ordering::Relaxed);
                self.note(status);
                self.count(W_HOLDS);
                self.told
                    .store(status.exception_pending(), Ordering::Release);
                self.held.store(true, Ordering::Release);
                self.taken.fetch_add(1, Ordering::AcqRel);
            }
            // The thread logs both kinds.
            self.fired.store(true, Ordering::Release);
        }
        bar.write32(TOP_EN_CLEAR, v.subtree());
        bar.write32(TOP_EN_SET, v.subtree());
        pending != 0
    }

    /// The deferred call's part: whether the completion thread is to be
    /// woken. DISPATCH_LEVEL.
    pub(crate) fn deferred(&self) -> bool {
        self.fired.swap(false, Ordering::AcqRel)
    }

    /// The thread's part: the status of an exception not yet reported,
    /// with its number since the start.
    pub(crate) fn take(&self) -> Option<(u32, Status)> {
        let taken = self.taken.load(Ordering::Acquire);
        if taken == self.reported.load(Ordering::Relaxed) {
            return None;
        }
        self.reported.store(taken, Ordering::Relaxed);
        Some((
            taken,
            Status {
                intr: self.status[0].load(Ordering::Relaxed),
                exception: self.status[1].load(Ordering::Relaxed),
                gpc_pending: self.status[2].load(Ordering::Relaxed),
                current: self.status[3].load(Ordering::Relaxed),
            },
        ))
    }

    /// The thread's look at a held-off vector. Under the interrupt lock.
    /// A method that waits alone (held off by the burst limit, or stopped
    /// at after a reset) gets stock's service here. The vector is enabled
    /// again only when the engine then has nothing pending at all: what
    /// this driver does not clear would be taken again at once. A word
    /// that cannot be read keeps it held.
    pub(crate) fn rearm(&self, bar: &mut impl MmioAccess) -> Rearm {
        if !self.live() || !self.held() || self.closed.load(Ordering::SeqCst) {
            return Rearm::Idle;
        }
        let mut intr = bar.read32(gr::INTR);
        if intr == u32::MAX || intr >> 16 == 0xbadf {
            return Rearm::Held(intr);
        }
        if intr == gr::INTR_METHOD {
            intr = self.method(bar);
        }
        if intr != 0 {
            let status = Status {
                intr,
                exception: bar.read32(gr::EXCEPTION),
                gpc_pending: bar.read32(gr::GPC_PENDING),
                current: bar.read32(gr::CURRENT),
            };
            if status.exception_pending() && !self.told.swap(true, Ordering::AcqRel) {
                self.note(status);
                return Rearm::Exception(status);
            }
            return Rearm::Held(intr);
        }
        let v = self.where_();
        // What was raised while it was held off is accounted for.
        bar.write32(LEAF + 4 * v.leaf, v.mask());
        self.told.store(false, Ordering::Release);
        self.held.store(false, Ordering::Release);
        self.count(W_REARMS);
        bar.write32(LEAF_EN_SET + 4 * v.leaf, v.mask());
        bar.write32(TOP_EN_SET, v.subtree());
        Rearm::Enabled
    }
}

#[cfg(test)]
#[path = "gr_exc/tests.rs"]
mod tests;
