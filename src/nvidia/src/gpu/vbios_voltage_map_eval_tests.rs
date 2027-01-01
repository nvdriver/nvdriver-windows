#![allow(dead_code)]

use super::super::vbios_voltage_map::{voltage_map20_entry, voltage_map20_header};
use super::*;

include!("vbios_voltage_map_eval_vectors.rs");

fn slice_map<'a>(
    rom: &'a [u8],
    table: u32,
    header: VoltageMapHeader,
    calibration: VoltageMapCalibration,
    mode2_enabled: bool,
) -> Option<VoltageMap<impl FnMut(u8) -> Option<VoltageMapEntry> + 'a>> {
    VoltageMap::new(&header, calibration, mode2_enabled, move |index| {
        voltage_map20_entry(rom, table, &header, index)
    })
}

fn temperature(select: u8, reading: i32) -> Temperature {
    match select {
        0 => Temperature::Reading(reading),
        1 => Temperature::Fixed,
        _ => Temperature::None,
    }
}

#[test]
fn synthetic_entries_fall_back_to_midpoint_when_fuse_version_differs() {
    let rom = synthetic_rom();
    let header = voltage_map20_header(&rom, 4).unwrap();
    // Header byte 4 is 1, fuse version is 0, and header word 10 is 0 -> midpoint fallback.
    let calibration = VoltageMapCalibration::new(&header, 1609, 0);
    assert!(!calibration.evaluates());
    let mut map = slice_map(&rom, 4, header, calibration, false).unwrap();
    for index in 0..SYNTH_COUNT as u8 {
        let entry = voltage_map20_entry(&rom, 4, &header, index).unwrap();
        let expected = entry.min.wrapping_add(entry.max) / 2;
        assert_eq!(
            map.entry_uv(index, Temperature::Reading(30 * 256)),
            Some(expected),
            "index {index}"
        );
    }
    assert_eq!(map.entry_uv(SYNTH_COUNT as u8, Temperature::None), None);
    assert_eq!(map.chain_uv(SYNTH_COUNT as u8, Temperature::None), None);
}

const SYNTH_COUNT: usize = 11;
const SYNTH_ROM: usize = 4 + 13 + SYNTH_COUNT * 0x22;

/// A version `0x20` table of the synthetic entries at offset 4: header 13 bytes, entry 0x22 bytes.
fn synthetic_rom() -> [u8; SYNTH_ROM] {
    assert_eq!(SYNTH_ENTRIES.len(), SYNTH_COUNT);
    let mut rom = [0u8; SYNTH_ROM];
    let count = SYNTH_COUNT as u8;
    rom[4..17].copy_from_slice(&[0x20, 13, 0x22, count, 1, 0, 0, 0xff, 0xff, 0xff, 0, 0, 0xff]);
    for (index, (mode, link, dwords)) in SYNTH_ENTRIES.iter().enumerate() {
        let at = 17 + index * 0x22;
        rom[at] = *mode;
        rom[at + 1] = *link;
        for (k, dword) in dwords.iter().enumerate() {
            rom[at + 2 + 4 * k..at + 6 + 4 * k].copy_from_slice(&dword.to_le_bytes());
        }
    }
    rom
}

#[test]
fn synthetic_entries_match_original_instructions() {
    let rom = synthetic_rom();
    let header = voltage_map20_header(&rom, 4).unwrap();
    for case in SYNTH_CASES {
        let calibration = VoltageMapCalibration::new(&header, case.speedo, 1);
        let mut map = slice_map(&rom, 4, header, calibration, case.gate == Some(true)).unwrap();
        let t = temperature(case.select, case.temperature);
        for index in 0..SYNTH_COUNT as u8 {
            let i = usize::from(index);
            let at = (case.speedo, case.temperature, case.gate, case.select, index);
            assert_eq!(map.entry_uv(index, t), Some(case.entry[i]), "{at:?}");
            let chain = map.chain_uv(index, t).unwrap();
            assert_eq!(chain, case.chain[i], "{at:?}");
            assert_eq!(
                round_up_to_level(chain, SYNTH_LEVELS, true),
                case.bounded[i],
                "{at:?}"
            );
            assert_eq!(
                round_up_to_level(chain, SYNTH_LEVELS, false),
                case.unbounded[i],
                "{at:?}"
            );
        }
    }
}

#[test]
fn header_speedo_replaces_fuse_and_enables_evaluation() {
    let mut rom = synthetic_rom();
    rom[4 + 10..4 + 12].copy_from_slice(&1609u16.to_le_bytes());
    let header = voltage_map20_header(&rom, 4).unwrap();
    // Fuse version 0 differs from header byte 4 (1), but the header supplied the speedo.
    let calibration = VoltageMapCalibration::new(&header, 77, 0);
    assert_eq!(calibration.speedo(), 1609);
    assert!(calibration.evaluates());
}

#[test]
fn long_or_open_chains_are_refused() {
    let mut rom = synthetic_rom();
    let header = voltage_map20_header(&rom, 4).unwrap();
    let calibration = VoltageMapCalibration::new(&header, 1609, 1);
    let link = |rom: &mut [u8], from: usize, to: u8| rom[17 + from * 0x22 + 1] = to;
    // Five entries in a chain are accepted (3 -> 4 is already one link).
    link(&mut rom, 4, 0);
    link(&mut rom, 0, 5);
    link(&mut rom, 5, 8);
    assert!(slice_map(&rom, 4, header, calibration, false).is_some());
    // A sixth entry is refused, as stock refuses the table.
    link(&mut rom, 8, 1);
    assert!(slice_map(&rom, 4, header, calibration, false).is_none());
    // So is a cycle.
    link(&mut rom, 8, 3);
    assert!(slice_map(&rom, 4, header, calibration, false).is_none());
    // A link past the entry count names no entry.
    link(&mut rom, 8, SYNTH_COUNT as u8);
    assert!(slice_map(&rom, 4, header, calibration, false).is_none());
}

#[test]
fn mode3_nesting_is_bounded() {
    let mut rom = synthetic_rom();
    let header = voltage_map20_header(&rom, 4).unwrap();
    let calibration = VoltageMapCalibration::new(&header, 1609, 1);
    // Entry 6 (mode 3) names itself: stock would recurse without end.
    rom[17 + 6 * 0x22 + 10] = 6;
    let mut map = slice_map(&rom, 4, header, calibration, false).unwrap();
    assert_eq!(map.entry_uv(6, Temperature::None), None);
}

/// Entries in a table of `levels` mode 3 levels: one root, then `levels` chains of five, the last
/// of mode 0. Every mode 3 entry names the start of the next chain in both halves of its pair.
const NESTED_MAX: usize = 1 + 5 * 8;
const NESTED_ROM: usize = 4 + 13 + NESTED_MAX * 0x22;

fn nested_rom(levels: usize) -> [u8; NESTED_ROM] {
    let count = 1 + 5 * levels;
    let mut rom = [0u8; NESTED_ROM];
    rom[4..17].copy_from_slice(&[
        0x20,
        13,
        0x22,
        count as u8,
        1,
        0,
        0,
        0xff,
        0xff,
        0xff,
        0,
        0,
        0xff,
    ]);
    for index in 0..count {
        let at = 17 + index * 0x22;
        // Chain k (k >= 1) holds entries 1 + 5 * (k - 1) ..= 5 * k; the root is chain 0.
        let chain = if index == 0 { 0 } else { (index - 1) / 5 + 1 };
        let last_in_chain = index == 0 || index % 5 == 0;
        rom[at] = if chain < levels { 3 } else { 0 };
        rom[at + 1] = if last_in_chain {
            0xff
        } else {
            (index + 1) as u8
        };
        rom[at + 6..at + 10].copy_from_slice(&0x001f_ffffu32.to_le_bytes()); // max limit
        if chain < levels {
            let next = (1 + 5 * chain) as u8;
            rom[at + 10] = next;
            rom[at + 11] = next;
        }
    }
    rom
}

#[test]
fn mode3_evaluation_work_is_bounded() {
    // Two levels: 1 + 10 * (1 + 10) = 111 entry evaluations, within the bound.
    let rom = nested_rom(2);
    let header = voltage_map20_header(&rom, 4).unwrap();
    let calibration = VoltageMapCalibration::new(&header, 1609, 1);
    let mut map = slice_map(&rom, 4, header, calibration, false).unwrap();
    assert!(map.entry_uv(0, Temperature::None).is_some());
    assert!(map.chain_uv(0, Temperature::None).is_some());
    // Three levels nest well within the depth bound but need 1 + 10 * 111 = 1,111 evaluations:
    // refused by the work bound alone.
    for (levels, entries) in [(3, 16), (8, 41)] {
        // Eight levels are the 41-entry table from the #1444 review: about 1.1 * 10^8 evaluations
        // without the work bound.
        let rom = nested_rom(levels);
        let header = voltage_map20_header(&rom, 4).unwrap();
        assert_eq!(usize::from(header.entry_count), entries);
        let mut map = slice_map(&rom, 4, header, calibration, false).unwrap();
        assert_eq!(map.entry_uv(0, Temperature::None), None, "{levels} levels");
        assert_eq!(map.chain_uv(0, Temperature::None), None, "{levels} levels");
    }
}

#[test]
fn round_up_without_levels_keeps_the_value() {
    assert_eq!(round_up_to_level(123, [], true), 123);
    assert_eq!(round_up_to_level(150, [100, 200], true), 200);
    assert_eq!(round_up_to_level(200, [100, 200], true), 200);
    assert_eq!(round_up_to_level(250, [100, 200], true), 200);
    assert_eq!(round_up_to_level(50, [100, 200], true), 100);
    // Unsorted levels still pick the smallest level >= uv (or max when above all).
    assert_eq!(round_up_to_level(150, [300, 100, 200], true), 200);
    assert_eq!(round_up_to_level(50, [300, 100, 200], false), 50);
    assert_eq!(round_up_to_level(350, [300, 100, 200], false), 350);
}
