extern crate std;
use super::*;
use std::{vec, vec::Vec};
struct Case {
    primary: i32,
    fallback: i32,
    pointer: u16,
    device: u16,
    pci: u16,
    status: u32,
    rom_device: u16,
    second_offset: usize,
}
include!("pf_pcirom_vectors.rs");
fn image(length: i32, pointer: u16, device: u16) -> Option<Vec<u8>> {
    if length < 0 {
        return None;
    }
    let mut bytes = vec![0xa5; length as usize];
    for (offset, value) in [
        (6, 0x4242),
        (0x18, pointer),
        (usize::from(pointer) + 6, device),
    ] {
        if offset + 2 <= bytes.len() {
            bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    Some(bytes)
}
#[test]
fn original_comparison_getter_and_format_reader_match_all_instruction_vectors() {
    assert_eq!(PCIROM_CASES.len(), 540);
    for (index, c) in PCIROM_CASES.iter().enumerate() {
        let primary = image(c.primary, c.pointer, c.device);
        let fallback = image(c.fallback, c.pointer, c.device);
        let views = Images {
            primary: primary.as_deref(),
            fallback: fallback.as_deref(),
            read_disabled_50: false,
        };
        assert_eq!(
            compare(c.pci, views),
            Ok(Comparison {
                rom_device: c.rom_device,
                status: NvStatus(c.status)
            }),
            "case{index}"
        );
        let selected = views.primary.or(views.fallback).unwrap();
        assert_eq!(
            usize::from(word_or_zero(selected, 0x18)) + 6,
            c.second_offset,
            "case{index}"
        );
    }
}
#[test]
fn first_read_range_error_still_reads_word_six_and_present_empty_primary_wins() {
    let short = [0, 0, 0, 0, 0, 0, 0x34, 0x12];
    let views = Images {
        primary: Some(&short),
        fallback: None,
        read_disabled_50: false,
    };
    assert_eq!(device_id(views), Ok(0x1234));
    let views = Images {
        primary: Some(&[]),
        fallback: Some(&short),
        ..views
    };
    assert_eq!(device_id(views), Ok(0));
    assert_eq!(
        device_id(Images {
            primary: None,
            ..views
        }),
        Ok(0x1234)
    );
}
#[test]
fn undefined_original_scratch_states_are_not_fabricated_as_valid_device_ids() {
    let views = Images {
        primary: None,
        fallback: None,
        read_disabled_50: false,
    };
    assert_eq!(device_id(views), Err(NvStatus(0x57)));
    assert_eq!(
        device_id(Images {
            primary: Some(&[0; 128]),
            read_disabled_50: true,
            ..views
        }),
        Err(NvStatus(0x6d))
    );
}
