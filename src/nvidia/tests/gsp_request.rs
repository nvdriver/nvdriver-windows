//! Synthetic 621.01 request inputs, independent of the reply parser.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::gsp_boot::request::*;

const EMPTY: [u8; 8] = [8, 0, 0, 0, 0, 0, 0, 0];

fn records(bytes: &[u8]) -> Vec<(u32, u32, &[u8])> {
    let mut b = bytes;
    let mut v = Vec::new();
    while !b.is_empty() {
        let tag = u32::from_le_bytes(b[..4].try_into().unwrap());
        let count = u32::from_le_bytes(b[4..8].try_into().unwrap());
        let n = count as usize
            * match tag >> 28 {
                0 => 0,
                1 | 4 => 4,
                2 => 8,
                3 => 1,
                _ => panic!("unexpected TLV"),
            };
        let end = 8 + n.next_multiple_of(8);
        assert!(b[8 + n..end].iter().all(|&x| x == 0));
        v.push((tag, count, &b[8..8 + n]));
        b = &b[end..];
    }
    v
}

fn write(r: &Request<'_>, registry: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x5a; REQUEST_BYTES];
    let result = r.encode(registry, Some(&mut bytes), REQUEST_WORDS);
    assert_eq!(result.status, NvStatus::OK);
    let n = result.words as usize * 8;
    assert!(bytes[n..].iter().all(|&x| x == 0x5a));
    bytes.truncate(n);
    bytes
}

#[test]
fn optional_pci_machine_and_host_fields_use_their_own_sources() {
    let mut host = Host {
        predicates: [0; 40],
        values: [3, 4],
        attributes: [5, 6],
        tag_30: 7,
    };
    for byte in [0, 6, 19, 20, 36] {
        host.predicates[byte] = 2;
    }
    let mut r = Request {
        identity: [0x1234, 0x4567, 0x89],
        addresses: [9, 10, 11, 12],
        location: 0x1234_0000_0000_2345,
        bus_selector: 4,
        tag_80: [9, 10],
        tag_1050: [11, 12, 13],
        tag_1040: 14,
        ..Default::default()
    };
    let plain = write(&r, &EMPTY);
    assert_eq!(plain.len(), 41 * 8);
    let v = records(&plain);
    assert_eq!(
        v.iter().map(|x| x.0 & 0xffff).collect::<Vec<_>>(),
        [
            1, 0x1010, 0x1020, 0x70, 0x71, 0x1031, 0x78, 0xa0, 0x40, 0x80, 0x1050, 0x1040, 0x60,
            0x1000, 0x1100, 0x1101, 0x1102, 0x1110
        ]
    );
    assert_eq!(v[2].2, r.location.to_le_bytes());
    assert_eq!(v[3].1, 5);
    assert_eq!(v[10].2[16..], 13u64.to_le_bytes());
    assert_eq!(v[11].2, 14u64.to_le_bytes());
    assert_eq!(v[14].2, b"NVRM\0");
    assert_eq!(v[15].2, b"621.01\0");
    assert_eq!((v[16].1, v[17].1), (0, 3));
    r.pci = Some(Pci {
        mirror: [0x92000, 0x1000],
        tag_20: 3,
        ..Default::default()
    });
    assert_eq!(write(&r, &EMPTY).len(), 50 * 8);
    r.host = Some(&host);
    r.bus_selector = 5;
    r.tag_1021 = Some(0);
    r.tag_1022 = Some(1);
    let bytes = write(&r, &EMPTY);
    assert_eq!(bytes.len(), 62 * 8);
    let v = records(&bytes);
    assert_eq!(v[3].1, 0);
    let mask = v.iter().find(|x| x.0 == 0x20001033).unwrap();
    assert_eq!(mask.2, ((1u64 << 37) | 3).to_le_bytes());
    assert_eq!(
        v.iter().find(|x| x.0 == 0x10000090).unwrap().2,
        ((6u64 << 32) | 5).to_le_bytes()
    );
}

#[test]
fn every_capacity_preserves_whole_records_and_reports_the_logical_count() {
    let r = Request {
        pci: Some(Pci::default()),
        ..Default::default()
    };
    let bytes = write(&r, &EMPTY);
    let v = records(&bytes);
    for cap in 0..=53 {
        let expected = Outcome {
            words: 50,
            status: if cap >= 50 { NvStatus::OK } else { SHORT },
        };
        let mut buf = [0x3du8; 448];
        assert_eq!(r.encode(&EMPTY, Some(&mut buf[1..]), cap), expected);
        assert_eq!(r.encode(&EMPTY, None, cap), expected);
        assert_eq!(buf[0], 0x3d);
        let mut end = 0;
        for record in &v {
            let n = 8 + record.2.len().next_multiple_of(8);
            if end + n > cap as usize * 8 {
                break;
            }
            end += n;
        }
        assert_eq!(buf[1..1 + end], bytes[..end]);
        assert!(buf[1 + end..].iter().all(|&x| x == 0x3d));
    }
    let mut short = [0xa5; 23];
    assert_eq!(
        r.encode(&EMPTY, Some(&mut short), REQUEST_WORDS).status,
        SHORT
    );
    assert_eq!(short, [0xa5; 23]);
}

#[test]
fn feature_masks_distinguish_presence_truth_and_bit_tests() {
    let f = Features {
        gpu_a7e: true,
        gpu_a81: [true; 4],
        gpu_280f: true,
        gpu_2fa4: true,
        gpu_5473: true,
        gpu_a47: true,
        system_94: true,
        system_1a8: true,
        object_2230_2da: true,
        gpu_a76: true,
        object_2228_2c0: true,
        gpu_aa3: true,
        object_22b8_251: true,
        object_2748_280: true,
        selected_570: 2,
        object_22b8_256: true,
        object_2758_159: 2,
        gpu_45d8: [true; 3],
    };
    assert_eq!(f.words(None), [0x4f1, 0xf7, 0x5f, 7]);
    let p = Pci {
        flags_370: [true; 2],
        flag_2410: true,
        flag_23a4: true,
        ..Default::default()
    };
    let f = Features {
        selected_570: 1,
        object_2758_159: 3,
        ..f
    };
    assert_eq!(f.words(Some(&p)), [0x5ff, 0xf7, 0xff, 7]);
}

#[test]
fn indexed_records_share_scope_and_byte_length_is_rounded_down_to_dwords() {
    let g = Indexed {
        data: &[1, 2, 3, 4, 5, 6, 7],
        items: &[[[9; 3]; 3], [[10; 3]; 3]],
        ..Default::default()
    };
    let r = Request {
        indexed: Some(g),
        ..Default::default()
    };
    let buf = write(&r, &EMPTY);
    let v = records(&buf);
    let i = v.iter().position(|x| x.0 == 0x200).unwrap();
    assert_eq!(v[i + 1], (0x40000210, 1, &[1u8, 2, 3, 4][..]));
    assert_eq!(v[i + 3].1, 2);
    assert_eq!(v[i + 4].0, 0x10000240);
    assert_eq!(v[i + 7].0, 0x10010240);
    assert_eq!(v[i + 9].0, 0x10010260);
    assert_eq!(v[i + 9].2[8..], 10u32.to_le_bytes());
}

fn table(entries: &[(&[u8], u8, &[u8])]) -> Vec<u8> {
    let mut data = vec![0; 8 + 16 * entries.len()];
    data[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    for (i, &(name, kind, value)) in entries.iter().enumerate() {
        let pos = 8 + i * 16;
        let addr = data.len() as u32;
        data[pos..pos + 4].copy_from_slice(&addr.to_le_bytes());
        data[pos + 4] = kind;
        data.extend_from_slice(name);
        data.push(0);
        if kind == 1 {
            data[pos + 8..pos + 12].copy_from_slice(value)
        } else {
            let addr = data.len() as u32;
            data[pos + 8..pos + 12].copy_from_slice(&addr.to_le_bytes());
            data.extend_from_slice(value);
        }
        data[pos + 12..pos + 16].copy_from_slice(&(value.len() as u32).to_le_bytes());
    }
    let n = data.len() as u32;
    data[0..4].copy_from_slice(&n.to_le_bytes());
    data
}

#[test]
fn registry_pairs_keep_order_duplicates_nuls_and_exact_binary_extent() {
    let t = table(&[
        (b"skip", 99, b""),
        (b"mode", 1, &[0xff; 4]),
        (b"skip", 2, &[0; 4097]),
        (b"mode", 3, b"low\0rest"),
        (b"S", 3, b"unterminated"),
        (b"B", 2, &[0x33; 4096]),
    ]);
    let bytes = write(&Request::default(), &t);
    let records = records(&bytes[41 * 8..]);
    assert_eq!(records.len(), 8);
    assert_eq!(records[0], (0x30003070, 5, &b"mode\0"[..]));
    assert_eq!(records[1], (0x3071, u32::MAX, &[][..]));
    assert_eq!(records[0], records[2]);
    assert_eq!(records[3], (0x30003072, 4, &b"low\0"[..]));
    assert_eq!(records[5].2, b"unterminated\0");
    assert_eq!(records[7], (0x30003073, 4096, &[0x33; 4096][..]));
}

#[test]
fn registry_error_keeps_earlier_output_but_clears_count_and_takes_precedence() {
    let r = Request::default();
    let prefix = write(&r, &table(&[(b"A", 1, &[1; 4])]));
    for (name, kind, status) in [
        (&[1u8; 256][..], 2, NvStatus::INVALID_ARGUMENT),
        (&[1; 256][..], 4, NvStatus::INVALID_ARGUMENT),
        (&[1; 255][..], 4, BAD_TABLE),
    ] {
        let t = table(&[(b"A", 1, &[1; 4]), (name, kind, b"x")]);
        let mut bytes = vec![0x3a; prefix.len() + 8];
        assert_eq!(
            r.encode(&t, Some(&mut bytes), 44),
            Outcome { words: 0, status }
        );
        assert_eq!(&bytes[..prefix.len()], prefix);
        assert_eq!(bytes[prefix.len()..], [0x3a; 8]);
        assert_eq!(r.encode(&t, None, 0), Outcome { words: 0, status });
    }
    let mut t = table(&[(&[1; 255], 2, b"abc")]);
    assert_eq!(r.encode(&t, None, REQUEST_WORDS).status, NvStatus::OK);
    t[16..20].fill(0xff);
    assert_eq!(r.encode(&t, None, REQUEST_WORDS).status, BAD_TABLE);
    assert_eq!(r.encode(&t[..7], None, 0).status, BAD_TABLE);
}
