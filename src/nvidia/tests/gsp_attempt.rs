//! Synthetic service inputs for the R620 GB202 register and boot paths.
//! Expected events checked against the 621.01 offline replay.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::{gsp_boot::attempt::*, registers::*};
use std::collections::VecDeque;

#[derive(Default)]
struct Boot {
    reads: VecDeque<(u32, u32)>,
    recovery: usize,
    refreshes: usize,
    bad: Vec<(u32, u32)>,
    count: u32,
    checks: u32,
    direct: bool,
    blocked: bool,
    disabled: bool,
    denial: Option<NvStatus>,
    excluded: [bool; 2],
    dependency: Option<bool>,
    special: bool,
    bypass: bool,
    fail: Option<Stage>,
    status: Option<NvStatus>,
    transfer: bool,
    inhibit: bool,
    report: bool,
    limit: Option<u32>,
    initial: Option<u32>,
    scan: Option<u32>,
    flags: u64,
    index: u32,
    single: bool,
    lost: bool,
    token_missing: bool,
    attempts: Vec<Stage>,
    events: Vec<&'static str>,
    persisted: Vec<u32>,
}

impl Boot {
    fn with_reads(values: &[u32]) -> Self {
        Self {
            reads: values.iter().map(|&v| (GB202_WPR2_HIGH, v)).collect(),
            ..Self::default()
        }
    }
    fn once(&mut self) -> (NvStatus, bool) {
        let mut again = true;
        let st = attempt(self, Some(&mut again));
        (st, again)
    }
}
impl Validation for Boot {
    fn dependent(&self) -> bool {
        false
    }
    fn blocked(&self) -> bool {
        self.blocked
    }
    fn enabled(&self) -> bool {
        !self.disabled
    }
    fn check(&mut self, _: u32) -> NvStatus {
        self.checks += 1;
        self.denial.unwrap_or(NvStatus::OK)
    }
    fn unrestricted(&self) -> bool {
        false
    }
    fn state(&self) -> u32 {
        1
    }
    fn pci_present(&mut self) -> bool {
        panic!()
    }
    fn override_active(&self) -> bool {
        panic!()
    }
    fn a44(&self) -> bool {
        panic!()
    }
    fn state_error(&mut self) {
        panic!()
    }
}

impl WindowAccess for Boot {
    fn window_enabled(&self) -> bool {
        false
    }
    fn discover(&mut self) -> Option<Window> {
        panic!()
    }
    fn extended(&self) -> bool {
        panic!()
    }
    fn mapped(&self) -> bool {
        panic!()
    }
    fn redirect_18(&self) -> bool {
        panic!()
    }
    fn above_dispatch(&mut self) -> bool {
        panic!()
    }
}

impl Aperture for Boot {
    fn redirect(&mut self, _: u32) -> Option<u32> {
        None
    }
    fn begin_read(&mut self) -> bool {
        self.count += 1;
        self.direct
    }
    fn observe(&mut self, _: u32) -> Option<u32> {
        None
    }
    fn refresh(&mut self) {
        self.refreshes += 1
    }
    fn read_window(&mut self, _: u32) -> u32 {
        panic!()
    }
    fn load(&mut self, index: u32) -> u32 {
        let offset = index << 2;
        let (want, value) = self.reads.pop_front().unwrap();
        assert_eq!(offset, want);
        self.events.push("read");
        value
    }
}
impl Recover for Boot {
    fn recover(&mut self, cause: RecoveryCause) {
        assert_eq!(cause, RecoveryCause::AllOnes);
        self.recovery += 1;
        self.events.push("recover")
    }
}
impl BadRead for Boot {
    fn report_bad(&mut self, o: u32, v: u32) {
        self.bad.push((o, v))
    }
}
impl Wpr for Boot {
    fn excluded_261(&self) -> bool {
        self.excluded[0]
    }
    fn excluded_263(&self) -> bool {
        self.excluded[1]
    }
}
impl Session for Boot {
    fn special(&mut self) -> bool {
        self.events.push("query");
        self.special
    }
    fn dependent_allows(&mut self) -> bool {
        if let Some(v) = self.dependency {
            self.events.push("dependency");
            v
        } else {
            false
        }
    }
    fn bypass_lock(&self) -> bool {
        self.bypass
    }
    fn locked(&mut self) {
        self.events.push("locked")
    }
    fn transfer(&self) -> bool {
        self.transfer
    }
    fn stage(&mut self, stage: Stage) -> NvStatus {
        self.attempts.push(stage);
        if Some(stage) == self.fail {
            self.status.unwrap_or(NvStatus::TIMEOUT)
        } else {
            NvStatus::OK
        }
    }
    fn setting(&mut self, s: Setting) -> Option<u32> {
        match s {
            Setting::RetryAttempts => self.limit,
            Setting::InitialShift => self.initial,
            Setting::ScanEndMargin => {
                self.events.push("margin");
                self.scan
            }
        }
    }
    fn shift(&self) -> u32 {
        self.index
    }
    fn set_shift(&mut self, n: u32) {
        self.index = n
    }
    fn set_metadata_flags(&mut self, mask: u64) {
        self.flags |= mask;
    }
    fn inhibit_count(&self) -> bool {
        self.inhibit
    }
    fn report_failure(&mut self) -> bool {
        self.events.push("report");
        self.report
    }
    fn persist_shift(&mut self, v: u32) {
        self.persisted.push(v)
    }
}
impl Retry for Boot {
    fn single_attempt(&self) -> bool {
        self.single
    }
    fn refresh_timing(&mut self) {
        self.events.push("timing")
    }
    fn environment_present(&mut self) -> bool {
        self.events.push("presence");
        !self.lost
    }
    fn token_held(&self) -> bool {
        !self.token_missing
    }
    fn record_device(&mut self) {
        self.events.push("device")
    }
    fn abort(&mut self) {
        self.events.push("abort")
    }
}

#[test]
fn dependency_order_and_rejection() {
    let mut b = Boot {
        dependency: Some(false),
        ..Boot::with_reads(&[16, 15])
    };
    assert_eq!(attempt(&mut b, None), NvStatus::INVALID_ARGUMENT);
    assert_eq!(b.once(), (WPR2_LOCKED, false));
    assert!(b.attempts.is_empty());
    assert_eq!(b.once(), (NvStatus::OK, false));
    assert_eq!(
        b.events,
        [
            "query",
            "query",
            "read",
            "dependency",
            "locked",
            "query",
            "read",
            "dependency"
        ]
    );
    assert_eq!(
        b.attempts,
        [
            Stage::Metadata,
            Stage::Prepare,
            Stage::Firmware,
            Stage::Launch
        ]
    );
}

#[test]
fn exclusions_and_bypasses_do_not_elide_the_read() {
    for i in 0..4 {
        let mut b = Boot {
            dependency: Some(i == 3),
            excluded: [i == 0, i == 1],
            bypass: i == 2,
            transfer: true,
            ..Boot::with_reads(&[0xffff_fff0])
        };
        assert_eq!(b.once(), (NvStatus::OK, false));
        assert_eq!(b.events, ["query", "read", "dependency"]);
        assert_eq!(b.attempts[1], Stage::Transfer);
    }
}

#[test]
fn all_ones_needs_an_independent_check() {
    for (probe, expected) in [(0u32, true), (u32::MAX, false)] {
        let mut b = Boot::default();
        b.reads.extend([
            (GB202_WPR2_HIGH, u32::MAX),
            (0, probe),
            (GB202_WPR2_HIGH, 0),
        ]);
        assert_eq!(is_wpr2_up(&mut b), expected);
        assert_eq!(b.recovery, usize::from(!expected));
        assert_eq!(b.refreshes, 1 + usize::from(!expected));
        assert_eq!(b.count, 1);
        assert_eq!(b.reads.len(), usize::from(expected));
    }
    let mut b = Boot::with_reads(&[0xbad0_0003]);
    assert!(is_wpr2_up(&mut b));
    assert_eq!(b.bad, [(GB202_WPR2_HIGH, 0xbad0_0003)]);
}

#[test]
fn precheck_and_direct_reads_skip_recovery() {
    let mut b = Boot {
        blocked: true,
        disabled: true,
        ..Boot::with_reads(&[u32::MAX])
    };
    assert_eq!(rejection(&mut b, 4), Some((NvStatus(0x10), u32::MAX)));
    b.blocked = false;
    assert_eq!(rejection(&mut b, 4), Some((NvStatus(0xf), u32::MAX)));
    assert!(is_wpr2_up(&mut b));
    b.disabled = false;
    b.denial = Some(NvStatus::TIMEOUT);
    assert!(!is_wpr2_up(&mut b));
    b.direct = true;
    assert!(is_wpr2_up(&mut b));
    assert_eq!((b.count, b.checks, b.recovery), (3, 1, 0));
    assert!(b.reads.is_empty());
}

#[test]
fn only_a_counted_launch_error_retries() {
    for stage in [
        Stage::Metadata,
        Stage::Transfer,
        Stage::Prepare,
        Stage::Firmware,
        Stage::Launch,
    ] {
        let mut b = Boot {
            transfer: stage == Stage::Transfer,
            fail: Some(stage),
            inhibit: stage == Stage::Launch,
            ..Boot::with_reads(&[0])
        };
        assert_eq!(run(&mut b), Outcome::Failed(NvStatus::TIMEOUT));
        assert_eq!(b.attempts.last(), Some(&stage));
        assert_eq!(b.events, ["query", "read", "presence", "abort"]);
        assert_eq!(b.index, 0);
    }
}

#[test]
fn shift_normalization_and_terminal_device_report() {
    let mut b = Boot {
        fail: Some(Stage::Launch),
        status: Some(NvStatus(0x1c)),
        flags: 1 << 60,
        initial: Some(5),
        limit: Some(3),
        single: true,
        ..Boot::with_reads(&[0])
    };
    assert_eq!(run(&mut b), Outcome::Failed(NvStatus(0x1c)));
    assert_eq!(
        b.events,
        ["query", "read", "margin", "report", "presence", "device", "abort"]
    );
    assert_eq!(b.flags, (1 << 60) | 8);
    assert_eq!(b.persisted, [3]);
    let mut b = Boot {
        scan: Some(0),
        fail: Some(Stage::Launch),
        ..Boot::with_reads(&[0, 0, 0, 0])
    };
    assert_eq!(run(&mut b), Outcome::Failed(NvStatus::TIMEOUT));
    assert_eq!(b.persisted, [1, 2, 3, 4]);
    assert_eq!(b.flags, 0);
    assert_eq!(b.events.iter().filter(|&&s| s == "timing").count(), 3);
}

#[test]
fn special_mode_and_context_loss() {
    let mut b = Boot {
        special: true,
        fail: Some(Stage::Launch),
        index: u32::MAX,
        ..Boot::with_reads(&[0, 0])
    };
    assert_eq!(b.once(), (NvStatus::TIMEOUT, false));
    assert_eq!(b.index, 0);
    b.report = true;
    assert_eq!(b.once(), (NvStatus::TIMEOUT, true));
    assert!(b.persisted.is_empty());
    assert_eq!(
        b.events,
        ["query", "read", "report", "query", "read", "report"]
    );
    for lost in [false, true] {
        let mut b = Boot {
            lost,
            token_missing: !lost,
            fail: lost.then_some(Stage::Launch),
            ..Boot::with_reads(&[0])
        };
        assert_eq!(run(&mut b), Outcome::ContextLost);
        assert_eq!(b.events.last(), Some(&"presence"));
        assert!(!b.events.contains(&"abort"));
    }
}

#[test]
fn zero_limit_never_divides_by_zero() {
    let mut b = Boot {
        initial: Some(1),
        limit: Some(0),
        ..Boot::default()
    };
    assert_eq!(run(&mut b), Outcome::InvalidLimit);
    assert_eq!(b.count, 0);
    b.initial = None;
    b.reads.push_back((GB202_WPR2_HIGH, 16));
    assert_eq!(run(&mut b), Outcome::Failed(WPR2_LOCKED));
}

#[test]
fn registrations_observe_prior_flags_and_last_provider_wins() {
    struct Registrations(Vec<(usize, u32)>);
    impl List for Registrations {
        type Key = usize;
        fn first(&self) -> Option<usize> {
            Some(0)
        }
        fn next(&self, k: usize) -> Option<usize> {
            (k < 6).then_some(k + 1)
        }
        fn registration(&self, k: usize) -> Registration {
            Registration {
                flags: [2, 4, 1, 1, 1, 1, 1][k],
                aperture: u32::from(k == 3),
                instance: u32::from(k == 4),
                first: 7,
                last: if k == 5 { 7 } else { 8 },
            }
        }
    }
    impl Traversal for Registrations {
        fn invoke(&mut self, k: usize, off: u32, width: u32, flags: u32) -> Option<u32> {
            assert_eq!((off, width), (8, 32));
            self.0.push((k, flags));
            Some(k as u32)
        }
    }
    let mut list = Registrations(vec![]);
    assert_eq!(observe(&mut list, 8), Some(6));
    assert_eq!(list.0, [(0, 0), (2, 2), (6, 3)]);
    assert_eq!(observe(&mut list, 9), None);
}
