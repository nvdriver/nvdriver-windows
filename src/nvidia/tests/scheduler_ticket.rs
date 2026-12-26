//! 621.01 legacy interrupt service using constructed tickets. A ticket
//! belongs to a registered lane. Windows fence IDs can have arbitrary gaps.
use nv_win_core::{
    paging::completion::Phase::{Cleaned, Processed},
    scheduler::{
        Observation::{Polled, Synchronized},
        Retirement::{Callback, Report},
        SubmissionRecord, TicketError, Tracking, HOLD,
    },
};

fn issue(t: &mut Tracking, sequence: u32, fence: u32) -> u32 {
    let ticket = t
        .accept(SubmissionRecord::new(sequence, fence, 5, true))
        .unwrap();
    assert!(t.begin_issue(ticket, 9, 23));
    assert!(t.end_issue(ticket, false));
    ticket
}

#[test]
fn completion_and_cleanup_have_distinct_cursor_boundaries() {
    let mut t = Tracking::new();
    issue(&mut t, 1, 700);
    issue(&mut t, 2, 900);
    issue(&mut t, 3, 3500);
    for count in 1..=2 {
        assert_eq!(
            t.retire_ticket(Polled, 0, || panic!(), |_, _, _| panic!()),
            Ok(None)
        );
        assert_eq!(t.front().unwrap().poll_count, count);
    }
    let mut events = Vec::new();
    let result = t.retire_ticket(
        Polled,
        2,
        || Some(57),
        |event, r, s| {
            events.push((
                event,
                r.poll_count,
                s.processed,
                s.outstanding,
                s.fence,
                s.last_sequence,
                s.cleaned,
            ));
        },
    );
    assert_eq!(result, Ok(Some(900)));
    assert_eq!(
        events,
        [
            (Callback(Processed), 3, 1, 2, 0, 0, 0),
            (Report, 3, 1, 2, 700, 1, 0),
            (Callback(Processed), 0, 2, 1, 700, 1, 0),
            (Report, 0, 2, 1, 900, 2, 0),
            (Callback(Cleaned), 3, 2, 1, 900, 2, 1),
            (Callback(Cleaned), 0, 2, 1, 900, 2, 2),
        ]
    );
    assert_eq!(t.front().unwrap().fence, 3500);
    assert_eq!(t.cursors().cleanup_fence, 900);
    assert_eq!(
        t.retire_ticket(Polled, 900, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Window)
    );
    assert_eq!(
        t.retire_ticket(Polled, 1, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Window)
    );
    assert_eq!(t.front().unwrap().poll_count, 0);
    assert_eq!(
        t.retire_ticket(
            Synchronized,
            3,
            || None,
            |_, r, _| assert_eq!(r.poll_count, 0)
        ),
        Ok(Some(3500))
    );
}

#[test]
fn delta_32_is_admitted_only_in_polling_service() {
    for (source, delta, valid) in [
        (Synchronized, 31, true),
        (Synchronized, 32, false),
        (Polled, 32, true),
        (Polled, 33, false),
        (Polled, u32::MAX, false),
    ] {
        let mut t = Tracking::new();
        for s in 1..=33 {
            issue(&mut t, s, s * 99);
        }
        let mut callbacks = 0;
        let result = t.retire_ticket(
            source,
            delta,
            || None,
            |e, r, _| {
                if e == Callback(Processed) {
                    callbacks += 1;
                    assert_eq!(
                        r.poll_count,
                        u32::from(matches!(source, Polled) && r.sequence == 1)
                    );
                }
            },
        );
        if valid {
            assert_eq!(result, Ok(Some(99 * delta)));
            assert_eq!(callbacks, delta);
        } else {
            assert_eq!(result, Err(TicketError::Window));
            assert_eq!(callbacks, 0);
            assert_eq!(t.front().unwrap().poll_count, 0);
            assert_eq!(t.cursors().outstanding, 33);
        }
    }
}

#[test]
fn holds_gaps_lost_owners_and_unissued_tickets_do_not_signal() {
    let mut t = Tracking::new();
    let first = issue(&mut t, 1, 700);
    issue(&mut t, 2, 900);
    t.record(first).unwrap().flags |= HOLD;
    assert_eq!(
        t.retire_ticket(Polled, 2, || panic!(), |_, _, _| panic!()),
        Ok(None)
    );
    assert_eq!(t.front().unwrap().poll_count, 1);
    t.record(first).unwrap().flags &= !HOLD;
    assert_eq!(
        t.retire_ticket(Polled, 3, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Ownership)
    );
    t.withdraw(5);
    assert_eq!(
        t.retire_ticket(Polled, 1, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Ownership)
    );
    t.clear();
    issue(&mut t, 1, 500);
    issue(&mut t, 3, 700);
    assert_eq!(
        t.retire_ticket(Polled, 2, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Ownership)
    );
    assert_eq!(t.cursors().processed, 0);
    t.clear();
    t.accept(SubmissionRecord::new(1, 700, 5, true)).unwrap();
    assert_eq!(
        t.retire_ticket(Polled, 1, || panic!(), |_, _, _| panic!()),
        Err(TicketError::Ownership)
    );
}

#[test]
fn processing_can_outpace_cleanup_without_reusing_a_record() {
    use nv_win_core::scheduler::{Cleanup, TRACKING_LIMIT};
    let mut t = Tracking::new();
    for id in 1..=TRACKING_LIMIT {
        issue(&mut t, id, 48 + id);
    }
    t.observe(|_| true);
    assert!(t.full());
    let mut reports = Vec::new();
    for _ in 0..4 {
        t.process_ready(
            32,
            || Some(77),
            |event, r, state| {
                if event == Report {
                    assert_eq!(state.processed, r.sequence);
                    assert_eq!(state.cleaned, 0);
                    assert!(r.private_present);
                    reports.push(r.fence);
                }
            },
        );
    }
    assert_eq!(reports, (49..49 + TRACKING_LIMIT).collect::<Vec<_>>());
    assert_eq!(t.pending_cleanup(), TRACKING_LIMIT);
    assert_eq!(t.cursors().outstanding, 0);
    assert!(!t.ready());
    assert!(t.full());
    assert!(t.accept(SubmissionRecord::new(129, 177, 5, true)).is_none());
    let mut phases = Vec::new();
    t.cleanup_with(1, |step, r, state| {
        assert!(r.private_present);
        phases.push((step, r.sequence, state.cleaned, state.cleanup_fence));
    });
    assert_eq!(
        phases,
        [(Cleanup::Callback, 1, 1, 0), (Cleanup::Published, 1, 1, 49)]
    );
    assert!(t.record(0).is_none());
    let next = issue(&mut t, 129, 177);
    t.cleanup(u32::MAX, |_, _| {});
    assert_eq!(t.cursors().cleanup_fence, 176);
    assert_eq!(t.outstanding(), 1);
    assert_eq!(t.pending_cleanup(), 0);
    assert!(t.record(next).unwrap().private_present);
    assert!(!t.ready());
}

#[test]
fn hold_blocks_an_observed_suffix_and_cancellation_suppresses_only_its_record() {
    use nv_win_core::scheduler::ABORTED;
    let mut t = Tracking::new();
    let mut tickets = Vec::new();
    for (i, fence) in [49, 55, 56, 56, 71].into_iter().enumerate() {
        tickets.push(issue(&mut t, i as u32 + 1, fence));
    }
    t.observe(|_| true);
    t.record(tickets[1]).unwrap().flags |= HOLD;
    t.record(tickets[4]).unwrap().flags |= ABORTED;
    let mut reports = Vec::new();
    t.process_ready(
        32,
        || None,
        |ev, r, _| {
            if ev == Report {
                reports.push(r.fence)
            }
        },
    );
    assert_eq!(reports, [49]);
    assert!(!t.ready());
    assert_eq!(t.pending_cleanup(), 1);
    t.record(tickets[1]).unwrap().flags &= !HOLD;
    t.process_ready(
        32,
        || None,
        |ev, r, _| {
            if ev == Report {
                reports.push(r.fence)
            }
        },
    );
    assert_eq!(reports, [49, 55, 56, 56]);
    assert_eq!((t.cursors().processed, t.cursors().last_sequence), (5, 4));
    let mut released = Vec::new();
    t.cleanup(5, |r, _| released.push(r.fence));
    assert_eq!(released, reports);
    assert_eq!(t.cursors().cleaned, 5);
    assert_eq!(t.cursors().cleanup_fence, 56);
    assert_eq!(t.outstanding(), 0);
}

#[test]
fn poll_is_retained_until_callback_entry_without_reporting_a_sequence_as_a_fence() {
    let mut t = Tracking::new();
    let a = issue(&mut t, 1, 709);
    let b = issue(&mut t, 2, 980);
    let c = issue(&mut t, 3, 1307);
    t.record(b).unwrap().channel = 10;
    assert_eq!(
        t.observe_ticket(Polled, 2, |r| r.channel == 9),
        Err(TicketError::Ownership)
    );
    assert!(!t.ready());
    assert!(!t.record(a).unwrap().finished);
    t.record(b).unwrap().channel = 9;
    assert_eq!(t.observe_ticket(Polled, 2, |r| r.channel == 9), Ok(2));
    assert_eq!(t.cursors().processed, 0);
    assert_eq!(t.cursors().fence, 0);
    assert!(t.ready());
    assert!(t.record(b).unwrap().finished);
    assert!(!t.record(c).unwrap().finished);
    // Synchronization failed to enter on the first attempt. The DMA
    // observation survives, with no cleanup and no need to resample.
    assert_eq!(t.pending_cleanup(), 0);
    assert_eq!(t.observe_ticket(Polled, 1, |_| true), Ok(1));
    let mut reported = Vec::new();
    assert_eq!(
        t.process_ready(
            32,
            || None,
            |e, r, _| if e == Report {
                reported.push(r.fence)
            }
        ),
        Some(980)
    );
    assert_eq!(reported, [709, 980]);
    assert_eq!(t.pending_cleanup(), 2);
    assert_eq!(t.outstanding(), 3);
    assert_eq!(
        t.observe_ticket(Polled, 1, |_| true),
        Err(TicketError::Window)
    );
    assert_eq!(
        t.observe_ticket(Polled, 4, |_| true),
        Err(TicketError::Ownership)
    );
    assert!(!t.ready());
    assert_eq!(t.cursors().cleaned, 0);
}
