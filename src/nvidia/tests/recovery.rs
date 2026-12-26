//! Synthetic recovery with bounded polling and an independently scripted clock.
use nv_win_abi::NvStatus;
use nv_win_core::{
    gpu::registers::{recovery::*, RecoveryCause},
    mmu::deadline::TickClock,
};

#[derive(Default)]
struct Fixture {
    state: State,
    events: Vec<&'static str>,
    reports: Vec<(Incident, bool, bool)>,
    high: bool,
    deferred: bool,
    queue_error: bool,
    try_restore: bool,
    no_buffer: bool,
    absent: bool,
    mismatch: bool,
    fail_repair: bool,
    samples: usize,
    reads: usize,
    passes: usize,
}

impl Fixture {
    fn run(&mut self) {
        self.recover(RecoveryCause::AllOnes);
    }
}
impl TickClock for Fixture {
    fn increment_ns(&mut self) -> u64 {
        100
    }
    fn now_ns(&mut self) -> u64 {
        self.samples += 1;
        match self.samples {
            1 => 123,
            2 => 1_000_000_223,
            _ => panic!("unexpected poll"),
        }
    }
}

impl Clock for Fixture {
    fn slow(&self) -> bool {
        false
    }
    fn blocked(&self) -> bool {
        false
    }
    fn check_progress(&mut self) {
        self.events.push("progress")
    }
    fn timeout_status(&mut self) -> NvStatus {
        panic!("deadline already reached")
    }
    fn maintain(&mut self) {
        self.events.push("maintain")
    }
    fn expiry(&mut self, site: u32) {
        assert_eq!(site, 0x304);
        self.events.push("expiry")
    }
    fn expected(&self) -> u32 {
        0x1234
    }
    fn probe(&mut self) -> u32 {
        assert_eq!(self.reads, 0);
        self.reads += 1;
        self.events.push("read");
        if self.mismatch {
            u32::MAX
        } else {
            0x1234
        }
    }
    fn level(&mut self) -> u8 {
        if self.high {
            3
        } else {
            0
        }
    }
    fn stall(&mut self, micros: u32) {
        assert_eq!(micros, 1000);
        self.events.push("stall")
    }
}

impl Group for Fixture {
    type Gpu = ();
    type Interface = ();
    type Signal = ();
    type Memory = ();
    fn original(&self) {}
    fn state(&mut self, _: ()) -> &mut State {
        &mut self.state
    }
    fn group(&self) -> u32 {
        if self.passes == 0 {
            0
        } else {
            32
        }
    }
    fn members(&mut self, group: u32) -> u32 {
        assert_eq!(group, 0);
        1
    }
    fn primary(&mut self) {}
    fn instance(&self, _: ()) -> u32 {
        0
    }
    fn saved(&mut self) -> bool {
        true
    }
    fn bracket(&mut self, enter: bool) {
        assert!(self.state.busy && self.state.lost);
        self.events.push(if enter { "enter" } else { "leave" });
        if !enter {
            self.passes += 1;
        }
    }
    fn set_group(&mut self, enabled: bool) {
        self.events.push(if enabled { "restore" } else { "clear" })
    }
    fn lookup(&self, _: u32) -> Option<()> {
        panic!()
    }
    fn unrestricted(&mut self, _: ()) -> bool {
        panic!()
    }
    fn a44(&self, _: ()) -> bool {
        panic!()
    }
    fn interface(&self, _: ()) {}
    fn notify(&mut self, _: (), phase: u32) {
        self.events.push(match phase {
            0 => "phase0",
            1 => "phase1",
            2 => "phase2",
            _ => panic!(),
        })
    }
    fn repair(&mut self, _: ()) -> NvStatus {
        self.events.push("repair");
        if self.fail_repair {
            NvStatus(0x42)
        } else {
            NvStatus::OK
        }
    }
    fn memory(&self, _: ()) {}
    fn signal(&self, _: ()) {}
    fn needs_signal(&self, _: ()) -> bool {
        true
    }
    fn send(&mut self, _: ()) {
        self.events.push("send")
    }
    fn defer_signal(&mut self, _: ()) {
        self.events.push("defer")
    }
    fn deactivate(&mut self, _: ()) {
        self.events.push("deactivate")
    }
    fn shutdown(&mut self, _: (), _: ()) {
        self.events.push("shutdown")
    }
    fn reset(&mut self, _: ()) {
        self.events.push("reset")
    }
}

impl Coordinator for Fixture {
    type Context = ();
    type Buffer = ();
    fn globally_deferred(&self) -> bool {
        self.deferred
    }
    fn context(&self) {}
    fn first_route(&self) -> bool {
        !self.absent
    }
    fn second_route(&self) -> bool {
        false
    }
    fn diagnostic(&mut self, _: u32) {
        assert!(self.state.busy)
    }
    fn can_restore(&mut self) -> bool {
        self.try_restore
    }
    fn restore(&mut self) -> NvStatus {
        self.events.push("restore");
        self.recover(RecoveryCause::ConfirmedBad);
        assert!(self.state.busy);
        NvStatus::OK
    }
    fn fallback(&mut self) {
        self.events.push("fallback")
    }
    fn queue(&mut self) -> NvStatus {
        assert!(self.state.pending && self.state.busy);
        self.events.push("queue");
        if self.queue_error {
            NvStatus(0x51)
        } else {
            NvStatus::OK
        }
    }
    fn allocate(&mut self, size: u32) -> Option<()> {
        assert_eq!(size, 0x400);
        self.events.push("allocate");
        (!self.no_buffer).then_some(())
    }
    fn prepare(&mut self, _: (), p: Option<()>, size: u32) {
        assert_eq!(p.is_none(), self.no_buffer);
        assert_eq!(size, 0x400);
        self.events.push("prepare")
    }
    fn free(&mut self, p: Option<()>) {
        assert_eq!(p.is_none(), self.no_buffer);
        assert_eq!(self.state.busy, self.try_restore);
        self.events.push("free")
    }
    fn report(&mut self, _: (), incident: Incident, p: Option<()>, size: u32) {
        assert_eq!(
            size,
            if incident == Incident::QueueAttempt {
                0
            } else {
                0x400
            }
        );
        if self.no_buffer {
            assert_eq!(p, None)
        }
        self.reports
            .push((incident, self.state.pending, self.state.busy));
        self.events.push("report");
    }
}

#[test]
fn reentry_precedes_deferral_and_preflight_cleanup_keeps_guard() {
    let mut f = Fixture {
        deferred: true,
        no_buffer: true,
        try_restore: true,
        ..Default::default()
    };
    f.state.busy = true;
    f.run();
    assert!(!f.state.deferred && f.state.busy);
    f.state.busy = false;
    f.run();
    assert!(f.state.deferred && !f.state.busy);
    f.deferred = false;
    f.run();
    assert_eq!(
        f.events,
        ["allocate", "prepare", "restore", "report", "free"]
    );
    assert_eq!(f.reports, [(Incident::Restored, false, true)]);
    assert!(!f.state.busy);
}

#[test]
fn queued_retry_has_one_decisive_read_and_no_regular_expiry() {
    for queue_error in [true, false] {
        let mut f = Fixture {
            high: true,
            queue_error,
            ..Default::default()
        };
        f.run();
        assert_eq!(f.reports, [(Incident::QueueAttempt, !queue_error, true)]);
        assert!(!f.state.busy);
        assert_eq!(f.state.pending, !queue_error);
        if !queue_error {
            f.high = false;
            f.run();
            assert_eq!(
                f.events,
                ["fallback", "queue", "report", "allocate", "prepare", "read", "report", "free"]
            );
            assert_eq!(f.samples, 1);
            assert_eq!(f.reports[1], (Incident::Matched, false, true));
            assert!(!f.state.pending);
        }
    }
}

#[test]
fn expiry_allows_a_match_before_the_stall() {
    let mut f = Fixture {
        no_buffer: true,
        ..Default::default()
    };
    f.run();
    assert_eq!(
        f.events,
        ["fallback", "allocate", "progress", "maintain", "expiry", "read", "report"]
    );
    assert_eq!(f.reports, [(Incident::Matched, false, true)]);
    assert!(!f.state.lost && !f.state.busy);
}

#[test]
fn failed_repair_notifies_before_deactivation_and_reset() {
    let mut f = Fixture {
        high: true,
        mismatch: true,
        fail_repair: true,
        ..Default::default()
    };
    f.state.pending = true;
    f.run();
    assert_eq!(
        f.events,
        [
            "allocate",
            "prepare",
            "read",
            "stall",
            "enter",
            "clear",
            "phase0",
            "restore",
            "leave",
            "enter",
            "repair",
            "report",
            "phase2",
            "defer",
            "deactivate",
            "shutdown",
            "reset",
            "leave",
            "free"
        ]
    );
    assert_eq!(f.reports, [(Incident::MemberFailed, true, true)]);
    assert!(f.state.lost && !f.state.pending && !f.state.busy);
}

#[test]
fn ineligible_device_releases_before_reporting_only_without_escalation() {
    for escalate in [false, true] {
        let mut f = Fixture {
            absent: true,
            ..Default::default()
        };
        f.state.pending = true;
        f.state.escalate = escalate;
        f.run();
        assert_eq!(
            f.reports,
            [(
                if escalate {
                    Incident::Escalate
                } else {
                    Incident::Ineligible
                },
                true,
                escalate
            )]
        );
        assert_eq!(f.state.pending, !escalate);
        assert!(!f.state.busy);
    }
}
