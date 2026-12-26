//! Synthetic 621.01 14199d310, 1419945f0 and 140dfecec controls.
use nv_win_core::paging::{accounting::*, residency::Resident};

#[test]
fn current_and_statistics_follow_distinct_transitions() {
    for incoming in [Mode::Incoming, Mode::Fill] {
        for outgoing in [Mode::Outgoing, Mode::Discard] {
            for bytes in [0, 1, 6 << 30] {
                let mut a = Counters {
                    current: u64::MAX,
                    ..Default::default()
                };
                let mut o = a;
                let mut c = Charge::default();
                for (m, changed) in [
                    (outgoing, false),
                    (incoming, true),
                    (Mode::Local, false),
                    (incoming, false),
                    (outgoing, true),
                    (outgoing, false),
                ] {
                    assert_eq!(
                        c.update(
                            m,
                            bytes,
                            &mut a,
                            Some(Owner {
                                identity: 123,
                                counters: &mut o
                            })
                        ),
                        changed
                    );
                    assert_eq!(c.association, 123);
                    assert_eq!(a, o);
                    assert_eq!(
                        a.current,
                        u64::MAX.wrapping_add(u64::from(c.active) * bytes)
                    );
                }
                assert!(!c.active);
                let inc = u64::from(incoming == Mode::Incoming);
                let out = u64::from(outgoing == Mode::Outgoing);
                assert_eq!((a.incoming_count, a.incoming_bytes), (inc, inc * bytes));
                assert_eq!((a.outgoing_count, a.outgoing_bytes), (out, out * bytes));
            }
        }
    }
}

#[test]
fn first_identity_is_retained_but_does_not_choose_the_later_owner() {
    let mut a = Counters::default();
    let mut o = a;
    let mut c = Charge::default();
    assert!(c.update(Mode::Fill, 4096, &mut a, None));
    assert!(!c.update(
        Mode::Local,
        4096,
        &mut a,
        Some(Owner {
            identity: 31,
            counters: &mut o
        })
    ));
    assert_eq!((o.current, c.association), (0, 31));
    assert!(c.update(
        Mode::Discard,
        4096,
        &mut a,
        Some(Owner {
            identity: 77,
            counters: &mut o
        })
    ));
    assert_eq!(
        (a.current, o.current, c.association),
        (0, 0u64.wrapping_sub(4096), 31)
    );
    assert!(c.update(
        Mode::Incoming,
        4096,
        &mut a,
        Some(Owner {
            identity: 77,
            counters: &mut o
        })
    ));
    c.finalize(4096, &mut a);
    c.finalize(4096, &mut a);
    assert_eq!((a.current, o.current, c.association), (0, 0, 31));
    assert_eq!((a.outgoing_count, o.outgoing_count), (0, 0));
    assert_eq!((a.incoming_count, o.incoming_count), (1, 1));
}

#[test]
fn discard_leaves_other_members_and_the_cached_address_alone() {
    for index in 0..8 {
        for members in 0..=u8::MAX {
            let mut r = Resident {
                segment: 2,
                address: [8, 16],
                cached: 32,
                members,
            };
            let mut writes = 0;
            r.discard(index, |s, pair| {
                assert_eq!(
                    (s.members, s.segment, s.address),
                    (members & !(1 << index), 15, [8, 16])
                );
                s.address = pair;
                writes += 1;
            });
            r.discard(index, |_, _| panic!("repeated release"));
            let released = members & (1 << index) != 0;
            assert_eq!(writes, u32::from(released));
            assert_eq!(r.cached, 32);
            assert_eq!(r.members, members & !(1 << index));
            assert_eq!(
                (r.segment, r.address),
                if released { (15, [0, 0]) } else { (2, [8, 16]) }
            );
        }
    }
}
