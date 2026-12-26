//! Synthetic record lifetimes for 621.01 140e405c0, 140e400c0, 140e50410.
use nv_win_core::{
    paging::completion::{Event, Phase, Progress, Snapshot},
    scheduler::{SubmissionRecord, Tracking, ABORTED, HOLD, REJECTED},
};

fn command(ticket: u32, fence: u32, candidate: u32) -> SubmissionRecord {
    let mut r = SubmissionRecord::new(ticket, fence, 18, true);
    r.private_kind = 0;
    r.paging = Some(Snapshot {
        directories: 0,
        sequence: candidate,
        callback: true,
    });
    r
}
fn issue(t: &mut Tracking, r: SubmissionRecord) -> u32 {
    let i = t.accept(r).unwrap();
    assert!(t.begin_issue(i, 10, 45));
    assert!(t.end_issue(i, false));
    i
}

#[test]
fn wait_for_the_prefix_then_revisit_its_sequences_in_order() {
    let mut p = Progress::default();
    p.issued[0] = 2;
    let mut t = Tracking::new();
    issue(&mut t, command(88, 49, 1));
    issue(&mut t, command(89, 55, 2));
    assert_eq!(
        t.retire_with(|r| r.fence == 55, || None, |_, _| panic!()),
        None
    );
    assert_eq!(t.cursors().outstanding, 2);
    let mut history = Vec::new();
    let mut calls = Vec::new();
    let f = t.retire_with(
        |_| true,
        || Some(74),
        |phase, r| {
            p.apply(phase, 0, r, |event| calls.push((r.fence, event)));
            history.push((phase, p.completed[0]));
        },
    );
    assert_eq!(f, Some(55));
    assert_eq!(
        history,
        [
            (Phase::Processed, 1),
            (Phase::Processed, 2),
            (Phase::Cleaned, 1),
            (Phase::Cleaned, 2)
        ]
    );
    assert_eq!(
        calls,
        [
            (49, Event::Adapter),
            (49, Event::Ready),
            (55, Event::Adapter)
        ]
    );
    let state = t.cursors();
    assert_eq!(
        (
            state.fence,
            state.cleanup_fence,
            state.last_sequence,
            state.processed,
            state.cleaned,
            state.outstanding
        ),
        (55, 55, 89, 89, 89, 0)
    );
    assert_eq!(t.retire_with(|_| panic!(), || None, |_, _| panic!()), None);
}

#[test]
fn failed_charged_and_uncharged_records_skip_both_stores_and_events() {
    for f in [ABORTED, REJECTED, ABORTED | REJECTED] {
        let mut t = Tracking::new();
        let ticket = issue(&mut t, command(1, 10, 8));
        let r = t.record(ticket).unwrap();
        r.flags = f;
        r.finished = true;
        let mut rejected = command(2, 11, 9);
        assert!(!rejected.check_channel(false, true));
        t.accept(rejected).unwrap();
        assert_eq!(
            t.retire_with(|_| panic!(), || Some(8), |_, _| panic!()),
            None
        );
        let s = t.cursors();
        assert_eq!(
            (
                t.outstanding(),
                s.outstanding,
                s.processed,
                s.cleaned,
                s.fence,
                s.cleanup_fence
            ),
            (0, 0, 1, 1, 0, 0)
        );
    }
}

#[test]
fn hold_abort_and_withdrawal_do_not_authorize_reused_channels() {
    for flag in [HOLD, ABORTED, 0] {
        let mut t = Tracking::new();
        let i = issue(&mut t, command(1, 6, 2));
        t.record(i).unwrap().flags = flag;
        if flag == 0 {
            t.withdraw(18);
        }
        assert_eq!(t.retire_with(|_| panic!(), || None, |_, _| panic!()), None);
        assert_eq!((t.outstanding(), t.cursors().outstanding), (1, 1));
        t.discard();
        assert_eq!(t.retire_with(|_| panic!(), || None, |_, _| panic!()), None);
    }
}

#[test]
fn callback_and_store_have_separate_gates() {
    let mut p = Progress::default();
    p.completed[0] = u32::MAX;
    p.issued[0] = u32::MAX;
    let mut r = command(9, 18, 0);
    r.issued = true;
    let mut events = Vec::new();
    p.apply(Phase::Cleaned, 0, &r, |ev| events.push(ev));
    assert_eq!(events, [Event::Adapter, Event::Ready]);
    assert_eq!(p.completed[0], 0);
    r.paging = Some(Snapshot {
        directories: 0,
        sequence: 45,
        callback: false,
    });
    p.apply(Phase::Cleaned, 7, &r, |_| panic!());
    assert_eq!(p.completed[7], 45);
    r.paging = Some(Snapshot {
        directories: 0,
        sequence: 99,
        callback: true,
    });
    r.private_kind = 3;
    events.clear();
    p.apply(Phase::Cleaned, 7, &r, |ev| events.push(ev));
    assert_eq!(events, [Event::Adapter]);
    assert_eq!(p.completed[7], 45);
    p.apply(Phase::Cleaned, 8, &r, |_| panic!());
    r.paging = None;
    p.apply(Phase::Cleaned, 7, &r, |_| panic!());
}

#[test]
fn directory_slots_survive_observation_and_processed_publication_until_cleanup() {
    use nv_win_core::scheduler::{SubmissionRecord, Tracking};
    let mut lane = Tracking::new();
    let mask = (1 << 2) | (1 << 63);
    let mut record = SubmissionRecord::new(1, 49, 4, true);
    record.private_kind = 0;
    record.paging = Some(Snapshot {
        sequence: 8,
        callback: true,
        directories: mask,
    });
    let ticket = lane.accept(record).unwrap();
    assert_eq!(lane.directories(), mask);
    assert!(lane.begin_issue(ticket, 4, 1));
    assert!(lane.end_issue(ticket, false));
    assert_eq!(lane.directories(), mask);
    lane.observe(|_| false);
    assert!(!lane.ready());
    lane.observe(|_| true);
    assert_eq!(lane.process_ready(1, || None, |_, _, _| {}), Some(49));
    assert_eq!(lane.directories(), mask);
    lane.cleanup(1, |_, _| {});
    assert_eq!(lane.directories(), 0);
}

#[test]
fn paging_position_writes_require_the_same_live_issue() {
    use nv_win_core::scheduler::copy::primary::Write::*;
    let mut t = Tracking::new();
    let ticket = t.accept(command(1, 49, 1)).unwrap();
    let unexpected = || panic!("repeated clock sample");
    assert!(!t.write_primary(ticket, 1, 0, First(98), unexpected));
    assert!(!t.write_primary(ticket, 1, 7, First(98), unexpected));
    assert!(!t.write_primary(ticket, 2, 7, PushStart(4), unexpected));
    assert!(t.write_primary(ticket, 1, 7, PushStart(4), || 123));
    assert!(!t.write_primary(ticket, 1, 7, PushStart(7), unexpected));
    assert!(!t.write_primary(ticket, 1, 8, Last(1), unexpected));
    assert!(t.write_primary(ticket, 1, 7, First(99), unexpected));
    assert!(t.write_primary(ticket, 1, 7, Last(100), unexpected));
    assert!(t.end_issue(ticket, false));
    assert!(!t.write_primary(ticket, 1, 7, Last(101), unexpected));
    let r = t.front().unwrap();
    assert_eq!(
        (r.issue_ticks, r.work.push_start, r.work.first, r.work.last),
        (123, 4, 99, 100)
    );
    assert!(!r.finished);
}
