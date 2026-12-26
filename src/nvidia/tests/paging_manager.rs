//! Controlled 621.01 paging dispatcher and stop observations.
use nv_win_abi::NtStatus;
use nv_win_core::paging::manager::*;
use std::cell::Cell;

#[test]
fn admissions_keep_version_signed_stop_and_status_distinct() {
    for count in [0, 1, 2, 0x7fffffff, 0x80000000, u32::MAX] {
        let owners = Stops::new(count);
        for version in [0x2600, 0x28ff, 0x2900, 0x3100] {
            for op in 0..=19 {
                let result = owners.route(op, version);
                if count as i32 > 0 {
                    assert_eq!(result, Err(INSUFFICIENT_DMA));
                    continue;
                }
                match op {
                    2 | 5 | 6 | 8..=13 | 15 | 16 => {
                        assert!(matches!(result,Ok(Route::Operation(v)) if v as u32==op))
                    }
                    14 => assert_eq!(result, Ok(Route::Reject(NtStatus::NOT_SUPPORTED))),
                    17 if version >= 0x2900 => assert_eq!(result, Ok(Route::MapAperture2)),
                    _ => assert_eq!(result, Ok(Route::Reject(NtStatus::INVALID_PARAMETER))),
                }
            }
        }
    }
    for raw in [
        0,
        1,
        0x103,
        0x7fffffff,
        0x80000000,
        0xc000000d,
        0xc01e0001,
        0xc01e0102,
        0xc01e0002,
        u32::MAX,
    ] {
        let expected = if matches!(raw, 0x80000000 | 0xc000000d | 0xc01e0002 | u32::MAX) {
            0
        } else {
            raw
        };
        assert_eq!(outer(NtStatus(raw as i32)).raw() as u32, expected);
    }
}

struct Guard<'a>(&'a Stops, &'a Cell<bool>);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        assert_eq!(self.0.count(), 1);
        self.1.set(false);
    }
}

#[test]
fn stop_wait_is_timed_outside_the_mutex_and_only_zero_keeps_ownership() {
    for (stamp, completed, issued, waited) in [
        (0, 0, 1, false),
        (1, 0, 1, true),
        (7, 3, 3, false),
        (1, u32::MAX, 0, false),
        (1, 0, u32::MAX, true),
    ] {
        for status in [0, 1, 0x80, 0x102, -1] {
            let owners = Stops::default();
            let locked = Cell::new(true);
            let mut observed = false;
            let token = owners.acquire(
                Guard(&owners, &locked),
                stamp,
                || {
                    assert!(!locked.get());
                    (completed, issued)
                },
                |delay| {
                    assert_eq!(delay, -2_500_000);
                    assert_eq!(owners.route(9, 0x2600), Err(INSUFFICIENT_DMA));
                    observed = true;
                    NtStatus(status)
                },
            );
            assert_eq!(observed, waited);
            assert_eq!(token.is_some(), !waited || status == 0);
            assert_eq!(owners.count(), u32::from(token.is_some()));
            drop(token);
            assert_eq!(owners.count(), 0);
        }
    }
}

#[test]
fn refreshed_comparison_is_retained_even_on_exhaustion() {
    for first_success in 1..=6 {
        let owners = Stops::default();
        let mut stamp = 10;
        let mut attempts = 0;
        let result = retry(
            &mut stamp,
            |value| {
                attempts += 1;
                assert_eq!(value, if attempts == 5 { 20 } else { 10 });
                owners.acquire(
                    (),
                    value,
                    || (30, 31),
                    |_| {
                        if attempts == first_success {
                            NtStatus::SUCCESS
                        } else {
                            NtStatus(0x102)
                        }
                    },
                )
            },
            || 20,
        );
        assert_eq!(stamp, if first_success >= 5 { 20 } else { 10 });
        assert_eq!(attempts, first_success.min(5));
        match result {
            Ok(owner) => {
                assert!(first_success <= 5);
                assert_eq!(owners.count(), 1);
                let other = owners
                    .acquire((), 1, || (1, 2), |_| unreachable!())
                    .unwrap();
                assert_eq!(owners.count(), 2);
                drop(owner);
                assert_eq!(owners.count(), 1);
                drop(other);
            }
            Err(code) => assert_eq!((first_success, code), (6, -48)),
        }
        assert_eq!(owners.count(), 0);
    }
}
