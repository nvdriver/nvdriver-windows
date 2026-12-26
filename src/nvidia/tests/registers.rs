//! Synthetic singleton aperture. No device access.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::registers::*;

#[derive(Default)]
struct Bus {
    dependent: bool,
    pci_change: bool,
    late: bool,
    redirected: bool,
    active: bool,
    attempts: u32,
    checks: u32,
    refused: u32,
    first: Option<usize>,
    retired: Option<usize>,
    next: [Option<usize>; 4],
    flags: [u32; 4],
    walkers: u32,
    pending: bool,
    locked: bool,
    calls: Vec<(usize, u32)>,
    stores: Vec<(u32, u32)>,
    window: Vec<(u32, u32)>,
    barriers: u32,
    refreshes: u32,
    recoveries: u32,
    diagnostic: Vec<Diagnostic>,
    bad_window: BadWindow,
    now: u64,
    special: bool,
    queries: Vec<u32>,
    loads: Vec<u32>,
    relative: Vec<u32>,
    extended: bool,
    elevated: bool,
    redirect_18: bool,
}

impl Validation for Bus {
    fn dependent(&self) -> bool {
        self.dependent
    }
    fn blocked(&self) -> bool {
        false
    }
    fn enabled(&self) -> bool {
        true
    }
    fn check(&mut self, _: u32) -> NvStatus {
        self.checks += 1;
        self.dependent = !self.dependent;
        NvStatus::OK
    }
    fn unrestricted(&self) -> bool {
        false
    }
    fn state(&self) -> u32 {
        3
    }
    fn pci_present(&mut self) -> bool {
        self.late = self.pci_change;
        false
    }
    fn override_active(&self) -> bool {
        self.late
    }
    fn a44(&self) -> bool {
        false
    }
    fn state_error(&mut self) {
        self.refused += 1
    }
}

impl List for Bus {
    type Key = usize;
    fn first(&self) -> Option<usize> {
        self.first
    }
    fn next(&self, k: usize) -> Option<usize> {
        self.next[k]
    }
    fn registration(&self, k: usize) -> Registration {
        Registration {
            flags: self.flags[k],
            aperture: 0,
            instance: 0,
            first: 4,
            last: 8,
        }
    }
}

impl Observers for Bus {
    fn under_lock(&mut self, f: impl FnOnce(&mut Self)) {
        assert!(!self.locked);
        self.locked = true;
        f(self);
        self.locked = false;
    }
    fn walkers(&self) -> u32 {
        self.walkers
    }
    fn set_walkers(&mut self, n: u32) {
        assert!(self.locked);
        self.walkers = n
    }
    fn pending(&self) -> bool {
        self.pending
    }
    fn clear_pending(&mut self) {
        assert!(self.locked);
        self.pending = false
    }
    fn set_first(&mut self, k: Option<usize>) {
        self.first = k
    }
    fn set_next(&mut self, k: usize, n: Option<usize>) {
        self.next[k] = n
    }
    fn retired(&self) -> Option<usize> {
        self.retired
    }
    fn set_retired(&mut self, k: usize) {
        self.retired = Some(k)
    }
}

impl WriteObservers for Bus {
    fn on_write(&mut self, k: usize, off: u32, data: u32, width: u32, prior: u32) {
        assert!(!self.locked && self.walkers > 0);
        assert_eq!((off, data, width), (8, 0x1234, 32));
        self.calls.push((k, prior));
        if k == 0 {
            self.flags[0] = 6;
            self.pending = true;
        }
    }
}

impl WindowAccess for Bus {
    fn window_enabled(&self) -> bool {
        true
    }
    fn discover(&mut self) -> Option<Window> {
        Some(Window::GB202)
    }
    fn extended(&self) -> bool {
        self.extended
    }
    fn mapped(&self) -> bool {
        true
    }
    fn redirect_18(&self) -> bool {
        self.redirect_18
    }
    fn above_dispatch(&mut self) -> bool {
        self.elevated
    }
}
impl WriteAperture for Bus {
    fn scope(&mut self, start: bool) {
        assert_ne!(start, self.active);
        self.active = start
    }
    fn redirect_write(&mut self, _: u32, _: u32) -> bool {
        self.redirected
    }
    fn begin_write(&mut self) {
        assert!(self.active);
        self.attempts += 1
    }
    fn observers_disabled(&self) -> bool {
        false
    }
    fn write_window(&mut self, r: u32, v: u32) {
        self.window.push((r, v))
    }
    fn store(&mut self, i: u32, v: u32) {
        self.stores.push((i, v))
    }
    fn barrier(&mut self) {
        self.barriers += 1;
        assert_eq!(self.barriers as usize, self.stores.len())
    }
}

#[test]
fn dependent_is_saved_before_check_but_late_flags_follow_pci() {
    let mut b = Bus {
        dependent: true,
        ..Default::default()
    };
    write_gb202(&mut b, 7, 1);
    write_gb202(&mut b, 7, 2);
    assert_eq!((b.attempts, b.checks, b.refused), (2, 2, 1));
    b.dependent = false;
    b.pci_change = true;
    write_gb202(&mut b, 9, 3);
    b.redirected = true;
    write_gb202(&mut b, 9, 4);
    assert_eq!(b.stores, [(1, 1), (2, 3)]);
    assert_eq!((b.attempts, b.checks, b.refused, b.barriers), (3, 3, 1, 2));
    assert!(!b.active);
}

#[test]
fn suppression_preserves_later_callbacks_and_final_cleanup_order() {
    let mut b = Bus {
        first: Some(0),
        next: [Some(1), Some(2), Some(3), None],
        flags: [0, 1, 4, 0],
        pci_change: true,
        ..Default::default()
    };
    write_gb202(&mut b, 8, 0x1234);
    assert_eq!(b.calls, [(0, 0), (1, 6), (3, 7)]);
    assert_eq!(b.walkers, 0);
    assert!(!b.pending);
    assert_eq!((b.first, b.next[1], b.next[3]), (Some(1), Some(3), None));
    assert_eq!((b.retired, b.next[2], b.next[0]), (Some(2), Some(0), None));
    assert!(b.stores.is_empty());
    assert!(!b.active);
}

#[test]
fn window_requires_a_complete_dword_and_redirect_precedes_irql() {
    let mut b = Bus {
        pci_change: true,
        ..Default::default()
    };
    write_gb202(&mut b, 0x92018, 1);
    write_gb202(&mut b, 0x9202c, 2);
    write_gb202(&mut b, 0x9202d, 3);
    b.extended = true;
    b.elevated = true;
    write_gb202(&mut b, 0x92040, 4);
    b.redirect_18 = true;
    write_gb202(&mut b, 0x92018, 5);
    assert_eq!(b.window, [(0x18, 1), (0x2c, 2), (0x1c, 5)]);
    assert_eq!(b.stores, [(0x9202d >> 2, 3)]);
    assert_eq!(b.barriers, 1);
    let wrapped = Window {
        base: 0xffff_ff00,
        length: 0x200,
    };
    assert_eq!(wrapped.relative(0xffff_ff00, true), None);
}

impl Traversal for Bus {
    fn invoke(&mut self, key: usize, _: u32, width: u32, prior: u32) -> Option<u32> {
        assert_eq!(width, 32);
        assert!(!self.locked && self.walkers > 0);
        self.calls.push((key, prior));
        Some(u32::MAX)
    }
}

impl Aperture for Bus {
    fn redirect(&mut self, _: u32) -> Option<u32> {
        self.redirected.then_some(u32::MAX)
    }
    fn begin_read(&mut self) -> bool {
        self.attempts += 1;
        false
    }
    fn observe(&mut self, offset: u32) -> Option<u32> {
        if self.first().is_some() && !self.observers_disabled() {
            observe_read(self, offset)
        } else {
            None
        }
    }
    fn refresh(&mut self) {
        self.refreshes += 1
    }
    fn load(&mut self, index: u32) -> u32 {
        self.loads.push(index);
        if self.special {
            0xbadf_0200
        } else if self.recoveries == 0 {
            u32::MAX
        } else {
            0xbad0_5678
        }
    }
    fn read_window(&mut self, r: u32) -> u32 {
        self.relative.push(r);
        r
    }
}
impl Recover for Bus {
    fn recover(&mut self, cause: RecoveryCause) {
        if self.special {
            assert_eq!(cause, RecoveryCause::ConfirmedBad);
            assert!(!matches!(
                self.diagnostic.last(),
                Some(Diagnostic::Notify { .. })
            ));
        } else {
            assert_eq!(cause, RecoveryCause::AllOnes);
        }
        self.recoveries += 1
    }
}
impl Diagnostics for Bus {
    fn query(&mut self, selector: u32, out: &mut u32) -> NvStatus {
        self.queries.push(selector);
        assert_eq!(*out, 0);
        match selector {
            0x2b4 => {
                *out = 0x301;
                NvStatus(0x65)
            }
            0x2b8 => {
                *out = 0x0700_0000;
                NvStatus::OK
            }
            _ => panic!(),
        }
    }
    fn ticks(&mut self) -> u64 {
        self.now
    }
    fn bad_window(&mut self) -> &mut BadWindow {
        &mut self.bad_window
    }
    fn emit(&mut self, e: Diagnostic) {
        self.diagnostic.push(e)
    }
}

#[test]
fn observer_supplied_all_ones_refreshes_for_probe_retry_and_diagnostics() {
    assert_eq!(read_optional_gb202(None::<&mut Bus>, 8), 0x3d);
    let mut b = Bus {
        first: Some(0),
        flags: [1, 0, 0, 0],
        pci_change: true,
        ..Default::default()
    };
    assert_eq!(read_optional_gb202(Some(&mut b), 8), 0xbad0_5678);
    assert_eq!(
        (b.attempts, b.checks, b.refreshes, b.recoveries),
        (1, 1, 3, 1)
    );
    assert_eq!(b.calls, [(0, 0)]);
    assert_eq!(b.loads, [0, 2, 0x10f100 >> 2]);
    assert_eq!(
        b.diagnostic,
        [Diagnostic::Individual {
            offset: 8,
            value: 0xbad0_5678
        }]
    );
    assert_eq!(b.walkers, 0);
    b.redirected = true;
    assert_eq!(read_gb202(&mut b, 8), u32::MAX);
    assert_eq!((b.attempts, b.refreshes, b.recoveries), (1, 3, 1));
}

#[test]
fn read_and_write_share_window_range_remapping_and_consumption() {
    let mut b = Bus {
        pci_change: true,
        ..Default::default()
    };
    assert_eq!(read_gb202(&mut b, 0x92018), 0x18);
    b.extended = true;
    b.elevated = true;
    b.redirect_18 = true;
    assert_eq!(read_gb202(&mut b, 0x92018), 0x1c);
    assert_eq!(read_gb202(&mut b, 0x92040), 0);
    assert_eq!(b.relative, [0x18, 0x1c]);
    assert!(b.loads.is_empty());
}

#[test]
fn repeated_bad_reads_report_the_previous_window_before_reset() {
    let mut b = Bus {
        recoveries: 1,
        now: u64::MAX - 12,
        ..Default::default()
    };
    let value = 0xbad0_1234;
    for _ in 0..4 {
        b.report_bad(8, value);
    }
    b.now = b.now.wrapping_add(999_999_999);
    b.report_bad(8, value);
    assert_eq!(b.bad_window.count, 5);
    b.now += 1;
    b.report_bad(8, value);
    let single = Diagnostic::Individual { offset: 8, value };
    assert_eq!(
        b.diagnostic,
        [
            single,
            single,
            Diagnostic::Suppressed {
                offset: 8,
                value,
                count: 3
            },
            single
        ]
    );
    assert_eq!(b.bad_window.count, 1);
    assert_eq!(b.bad_window.timestamp, b.now);
}

#[test]
fn confirmed_bad_reports_both_outputs_and_recovers_without_retry() {
    let mut b = Bus {
        special: true,
        pci_change: true,
        ..Default::default()
    };
    assert_eq!(read_gb202(&mut b, 0x40), 0xbadf_0200);
    assert_eq!(b.loads, [16, 0]);
    assert_eq!((b.refreshes, b.recoveries), (1, 1));
    assert_eq!(b.queries, [0x2b4, 0x2b8]);
    let mut expected = vec![
        Diagnostic::QueryFailure {
            selector: 0x2b4,
            status: NvStatus(0x65),
        },
        Diagnostic::CheckFailure {
            site: 0x1cf,
            status: NvStatus(0x65),
        },
        Diagnostic::Words(0x301, 0x0700_0000),
    ];
    for detail in [
        Detail::FirstBit(0),
        Detail::RepeatedBitZero,
        Detail::SecondBit24,
        Detail::SecondCode(3),
    ] {
        expected.push(Diagnostic::Detail(detail));
        expected.push(Diagnostic::Report { code: 0x6e, detail });
    }
    expected.push(Diagnostic::Notify {
        event: 0xa3,
        code: 0x6e,
    });
    assert_eq!(b.diagnostic, expected);
    assert_eq!(b.bad_window, BadWindow::default());
}
