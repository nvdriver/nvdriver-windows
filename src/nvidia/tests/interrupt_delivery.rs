//! Synthetic inputs for 621.01 registered DPC and linked adapter delivery.
use nv_win_core::{scheduler::dpc::Delivery, wddm_state::publication::Access};
use std::cell::Cell;

#[test]
fn delivery_is_linked_and_does_not_consume_unrelated_work() {
    let outer = Delivery::default();
    let target = Delivery::default();
    let access = Access::default();
    outer.published();
    target.published();
    outer.service(None, || panic!(), || panic!());
    assert!(outer.pending() && target.pending());
    assert_eq!(outer.active(), 0);
    outer.service(
        Some((&access, &target)),
        || {
            assert!(target.pending());
            assert_eq!((outer.active(), target.active()), (1, 0));
        },
        || {
            assert!(!target.pending());
            assert!(outer.pending());
            assert_eq!((outer.active(), target.active()), (1, 0));
        },
    );
    assert_eq!((outer.active(), target.active()), (0, 0));
    assert!(outer.pending() && !target.pending());
}

#[test]
fn tracking_can_publish_on_this_pass_and_a_callback_can_publish_for_the_next() {
    let a = Delivery::default();
    let state = Access::default();
    let link = Some((&state, &a));
    let count = Cell::new(0);
    a.service(
        link,
        || {
            assert!(!a.pending());
            a.published();
            a.published();
        },
        || {
            assert!(!a.pending());
            count.set(count.get() + 1);
            a.published();
        },
    );
    assert!(a.pending());
    a.service(link, || {}, || count.set(count.get() + 1));
    assert!(!a.pending());
    a.service(link, || {}, || panic!());
    assert_eq!((count.get(), a.active()), (2, 0));
}

#[test]
fn pending_survives_every_excluded_state_pair_without_consuming_the_latch() {
    let d = Delivery::default();
    let mut held = 0;
    for phase in 0..=255 {
        for reason in 0..=255 {
            let state = Access::new(false, phase, reason, u32::MAX);
            let suppress =
                [(2, 1), (3, 1), (1, 2), (2, 2), (2, 3), (3, 3)].contains(&(phase, reason));
            let tracked = Cell::new(false);
            let sent = Cell::new(false);
            d.published();
            d.service(
                Some((&state, &d)),
                || tracked.set(true),
                || {
                    assert!(tracked.get());
                    sent.set(true);
                },
            );
            assert_eq!(
                (
                    tracked.get(),
                    sent.get(),
                    d.pending(),
                    d.active(),
                    state.latch()
                ),
                (!suppress, !suppress, suppress, 0, u32::MAX)
            );
            held += u32::from(d.pending());
        }
    }
    assert_eq!(held, 6);
}

#[test]
fn publication_from_another_thread_during_notify_survives_the_exchange() {
    let d = Delivery::default();
    let state = Access::default();
    d.published();
    std::thread::scope(|scope| {
        d.service(
            Some((&state, &d)),
            || {},
            || {
                assert!(!d.pending());
                scope
                    .spawn(|| {
                        assert_eq!(d.active(), 1);
                        d.published();
                    })
                    .join()
                    .unwrap();
            },
        );
    });
    assert!(d.pending());
    assert_eq!(d.active(), 0);
}
