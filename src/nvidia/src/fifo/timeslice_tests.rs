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
