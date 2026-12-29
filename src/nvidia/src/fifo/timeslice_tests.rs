use super::*;
extern crate std;
use std::{format, vec::Vec};

#[test]
fn unchanged_member_can_require_a_switch() {
    let mut member = Member {
        eligible: true,
        remaining: 0,
        threshold: 2,
        limit: 3,
        selected_flag: false,
        current_flag: false,
        force_switch: false,
        runtime: 0,
        usage: 0,
        debt: 0,
    };
    let mut selected = 0;
    select_round_robin(&mut selected, core::slice::from_mut(&mut member));
    assert_eq!(selected, 0);
    assert_eq!(member.remaining, 2);
    assert!(member.selected_flag);
    assert_eq!(needs_switch(0, selected, &[member]), Ok(true));
}

fn member(eligible: bool, runtime: u64, usage: u64, debt: u64) -> Member {
    Member {
        eligible,
        remaining: 0,
        threshold: 1,
        limit: 3,
        selected_flag: false,
        current_flag: false,
        force_switch: false,
        runtime,
        usage,
        debt,
    }
}

fn selection(current: u32) -> Selection {
    Selection {
        current,
        fixed: 0,
        elapsed: 0,
        charge: 0,
        usage_limit: 100,
        use_usage_scan: false,
        use_fallback: false,
        fallback_cursor: u32::MAX,
    }
}

#[test]
fn select_member_policies_fixed_default_and_round_robin() {
    let mut members = [member(false, 0, 0, 0), member(true, 0, 0, 0)];
    members[1].limit = 1;
    members[1].selected_flag = true;
    let mut fallback = member(true, 0, 0, 0);
    let mut state = selection(0);
    state.fixed = 7;

    select_member(4, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 7);

    select_member(99, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 0);

    select_member(1, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 1);
    assert!(!members[1].selected_flag);
}

#[test]
fn select_member_least_runtime_respects_policy_eligibility_and_quota() {
    // Policy 2 skips ineligible slot 0, adds `elapsed` only to current slot 1 (10 + 25 = 35),
    // and therefore selects slot 2 (runtime 20) and reloads its quota.
    let mut members = [
        member(false, 1, 0, 0),
        member(true, 10, 0, 0),
        member(true, 20, 0, 0),
    ];
    let mut fallback = member(true, 0, 0, 0);
    let mut state = selection(1);
    state.elapsed = 25;

    select_member(2, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 2);
    assert_eq!(members[2].remaining, 2);
    assert!(members[2].selected_flag);

    // Policy 3 includes ineligible slot 0 (runtime 1) as the least-runtime candidate.
    select_member(3, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 0);
    assert_eq!(members[0].remaining, 2);
    assert!(members[0].selected_flag);

    // Out-of-bounds `current` when no candidate is eligible returns INVALID_ARGUMENT.
    let mut all_ineligible = [member(false, 0, 0, 0)];
    let mut bad_state = selection(5);
    assert_eq!(
        select_member(
            2,
            &mut bad_state,
            &mut all_ineligible,
            &mut fallback,
            |_| {}
        ),
        Err(NvStatus::INVALID_ARGUMENT)
    );
}

#[test]
fn select_member_usage_scan_normalizes_and_reports_diagnostics() {
    // Both eligible members start >= usage_limit (100): scan records OverUsage and charges
    // skip debit, then normalizes usages (subtracting min eligible usage, zeroing ineligible),
    // and selects slot 1 on the post-normalization scan.
    let mut members = [
        member(false, 0, 500, 0),
        member(true, 0, 120, 0),
        member(true, 0, 150, 0),
    ];
    let mut fallback = member(true, 0, 0, 0);
    let mut state = selection(0);
    state.use_usage_scan = true;
    state.usage_limit = 100;
    state.charge = 10;

    let mut events = Vec::new();
    select_member(2, &mut state, &mut members, &mut fallback, |ev| {
        events.push(ev)
    })
    .unwrap();
    assert_eq!(state.current, 1);
    assert_eq!(members[0].usage, 0);
    assert_eq!(members[1].usage, 0);
    assert_eq!(members[2].usage, 30);
    assert_eq!(
        events,
        std::vec![
            Diagnostic::OverUsage {
                member: 1,
                fallback_scan: false,
            },
            Diagnostic::OverUsage {
                member: 2,
                fallback_scan: false,
            },
            Diagnostic::NormalizeUsage,
        ]
    );

    // When usage_limit is 0, even normalized 0 usage is >= limit, so NoCandidate fires.
    let mut members = [member(true, 0, 0, 0)];
    let mut state = selection(0);
    state.use_usage_scan = true;
    state.usage_limit = 0;
    let mut events = Vec::new();
    select_member(2, &mut state, &mut members, &mut fallback, |ev| {
        events.push(ev)
    })
    .unwrap();
    assert!(events.contains(&Diagnostic::NormalizeUsage));
    assert!(events.contains(&Diagnostic::NoCandidate {
        fallback_scan: false,
    }));
}

#[test]
fn select_member_fallback_scan_distributes_debt_and_selects_fallback() {
    // 1. Pre-existing fallback debt >= 1_000_000 immediately selects the extra fallback slot.
    let mut members = [member(true, 0, 0, 0), member(true, 0, 0, 0)];
    let mut fallback = member(true, 0, 0, 1_000_000);
    let mut state = selection(0);
    state.use_fallback = true;
    select_member(2, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    assert_eq!(state.current, 2);

    // 2. Skipping an ineligible member with a large charge overflows 0x50eaf7 distribution cap,
    //    sending the remainder to `fallback.debt` and selecting the fallback slot mid-scan.
    let mut members = [member(false, 0, 0, 8_000_000), member(true, 0, 0, 0)];
    let mut fallback = member(true, 0, 0, 0);
    let mut state = selection(0);
    state.use_fallback = true;
    state.charge = 100;
    select_member(2, &mut state, &mut members, &mut fallback, |_| {}).unwrap();
    // debt = 8_000_100; discounted = debt - (debt >> 3) = 7_000_088; distributed = 0x50eaf7 (5_303_031);
    // fallback receives 7_000_088 - 5_303_031 = 1_697_057 >= 1_000_000 -> selects fallback (2).
    assert_eq!(state.current, 2);
    assert_eq!(state.fallback_cursor, 0);
    assert_eq!(fallback.debt, 1_697_057);
    let share = 0x50eaf7 / 2;
    assert_eq!(members[0].debt, share);
    assert_eq!(members[1].debt, share);

    // 3. No eligible candidate under fallback scan selects fallback slot and emits NoCandidate.
    let mut members = [member(false, 0, 0, 0)];
    let mut fallback = member(true, 0, 0, 0);
    let mut state = selection(0);
    state.use_fallback = true;
    let mut events = Vec::new();
    select_member(2, &mut state, &mut members, &mut fallback, |ev| {
        events.push(ev)
    })
    .unwrap();
    assert_eq!(state.current, 1);
    assert_eq!(
        events,
        std::vec![
            Diagnostic::NormalizeUsage,
            Diagnostic::NoCandidate {
                fallback_scan: true,
            },
        ]
    );
}

#[test]
fn needs_switch_checks_index_change_force_switch_and_bounds() {
    let mut members = [member(true, 0, 0, 0), member(true, 0, 0, 0)];
    assert_eq!(needs_switch(0, 1, &members), Ok(true));
    assert_eq!(needs_switch(0, 0, &members), Ok(false));
    members[0].force_switch = true;
    assert_eq!(needs_switch(0, 0, &members), Ok(true));
    members[0].force_switch = false;
    members[0].current_flag = true;
    assert_eq!(needs_switch(0, 0, &members), Ok(true));
    assert_eq!(
        needs_switch(3, 3, &members),
        Err(NvStatus::INVALID_ARGUMENT)
    );
}

#[test]
#[ignore = "requires the original FIFO channel rotation oracle"]
fn compare_original_fifo_rotation() {
    let path = std::env::var_os("NV_RS_GV100_FIFO_ROTATION_ORACLE").unwrap();
    let vectors = std::fs::read_to_string(path).unwrap();
    let numbers = |part: &str| -> Vec<u32> {
        part.split_whitespace()
            .map(|s| u32::from_str_radix(s, 16).unwrap())
            .collect()
    };
    let mut cases = 0;
    for row in vectors.lines() {
        let (inputs, expected) = row.split_once(';').unwrap();
        let inputs = numbers(inputs);
        let expected = numbers(expected);
        let [count, initial, previous, fields @ ..] = inputs.as_slice() else {
            panic!("invalid input");
        };
        let (members, remainder) = fields.as_chunks::<7>();
        assert!(remainder.is_empty());
        let mut members: Vec<_> = members
            .iter()
            .map(|member| Member {
                eligible: member[0] != 0,
                remaining: member[1],
                threshold: member[2],
                limit: member[3],
                selected_flag: member[4] != 0,
                current_flag: member[5] != 0,
                force_switch: member[6] != 0,
                runtime: 0,
                usage: 0,
                debt: 0,
            })
            .collect();
        assert_eq!(members.len() as u32, *count);
        let mut selected = *initial;
        select_round_robin(&mut selected, &mut members);
        assert_eq!(selected, expected[0], "{row}");
        if expected[1] != 2 {
            assert_eq!(
                needs_switch(*previous, selected, &members),
                Ok(expected[1] != 0),
                "{row}"
            );
        }
        let (outputs, remainder) = expected[2..].as_chunks::<2>();
        assert!(remainder.is_empty());
        assert_eq!(outputs.len(), members.len());
        for (member, expected) in members.iter().zip(outputs) {
            assert_eq!(member.remaining, expected[0], "{row}");
            assert_eq!(u32::from(member.selected_flag), expected[1], "{row}");
        }
        cases += 1;
    }
    assert_eq!(cases, 312);
}

#[test]
#[ignore = "requires the original weighted FIFO selection oracle"]
fn compare_original_fifo_weighted() {
    let path = std::env::var_os("NV_RS_GV100_FIFO_WEIGHTED_ORACLE").unwrap();
    let vectors = std::fs::read_to_string(path).unwrap();
    let numbers = |part: &str| -> Vec<u64> {
        part.split_whitespace()
            .map(|s| u64::from_str_radix(s, 16).unwrap())
            .collect()
    };
    let mut cases = 0;
    for row in vectors.lines() {
        let (inputs, output) = row.split_once(';').unwrap();
        let (outputs, diagnostics) = output.split_once(';').unwrap();
        let inputs = numbers(inputs);
        let outputs = numbers(outputs);
        let [policy, scan, fallback_enabled, count, current, fixed, elapsed, charge, limit, cursor, fields @ ..] =
            inputs.as_slice()
        else {
            panic!("invalid input");
        };
        let (members, remainder) = fields.as_chunks::<8>();
        assert!(remainder.is_empty());
        let mut members: Vec<_> = members
            .iter()
            .map(|member| Member {
                eligible: member[0] != 0,
                runtime: member[1],
                usage: member[2],
                debt: member[3],
                remaining: member[4] as u32,
                threshold: member[5] as u32,
                limit: member[6] as u32,
                selected_flag: member[7] != 0,
                current_flag: false,
                force_switch: false,
            })
            .collect();
        let mut fallback = members.pop().unwrap();
        assert_eq!(members.len() as u64, *count);
        let mut state = Selection {
            current: *current as u32,
            fixed: *fixed as u32,
            elapsed: *elapsed as u32,
            charge: *charge as u32,
            usage_limit: *limit,
            use_usage_scan: *scan != 0,
            use_fallback: *fallback_enabled != 0,
            fallback_cursor: *cursor as u32,
        };
        let mut events = Vec::new();
        select_member(
            *policy as u32,
            &mut state,
            &mut members,
            &mut fallback,
            |event| {
                events.push(match event {
                    Diagnostic::NormalizeUsage => "8910000".into(),
                    Diagnostic::OverUsage {
                        member,
                        fallback_scan: true,
                    } => format!("13d11122:{member:x}"),
                    Diagnostic::OverUsage {
                        member,
                        fallback_scan: false,
                    } => format!("13851122:{member:x}"),
                    Diagnostic::NoCandidate {
                        fallback_scan: true,
                    } => "14120000".into(),
                    Diagnostic::NoCandidate {
                        fallback_scan: false,
                    } => "13b50000".into(),
                });
            },
        )
        .unwrap();
        assert_eq!(u64::from(state.current), outputs[0], "{row}");
        assert_eq!(u64::from(state.fallback_cursor), outputs[1], "{row}");
        members.push(fallback);
        let (outputs, remainder) = outputs[2..].as_chunks::<4>();
        assert!(remainder.is_empty());
        assert_eq!(outputs.len(), members.len());
        for (member, expected) in members.iter().zip(outputs) {
            assert_eq!(member.usage, expected[0], "{row}");
            assert_eq!(member.debt, expected[1], "{row}");
            assert_eq!(u64::from(member.remaining), expected[2], "{row}");
            assert_eq!(u64::from(member.selected_flag), expected[3], "{row}");
        }
        assert_eq!(events.join(" "), diagnostics, "{row}");
        cases += 1;
    }
    assert_eq!(cases, 1280);
}
