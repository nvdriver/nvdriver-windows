//! R620 621.01, 1401b9dad, 14064a0e0, 1401b4170 and 14067a750.
//! Synthetic messages. No identifiers read from a device.
use nv_win_core::gpu::gsp_rpc::{Error, GspStaticConfigInfo as Info};

fn field(tag: u16, kind: u8, index: u16, count: u32) -> Vec<u8> {
    (u64::from(tag) | (u64::from(index) << 16) | (u64::from(kind) << 28) | (u64::from(count) << 32))
        .to_le_bytes()
        .to_vec()
}
fn bytes(payload: &[u8]) -> Vec<u8> {
    let mut buf = field(0x2002, 3, 0, payload.len() as u32);
    buf.extend_from_slice(payload);
    buf.resize(buf.len().next_multiple_of(8), 0xa5);
    buf
}
fn parse(buf: &[u8]) -> Result<Info, Error> {
    Info::decode_r620_gsp_init_tlv(buf)
}

#[test]
fn rejects_invalid_identity_descriptors() {
    for mut bad in [
        field(0x2002, 0, 0, 16),
        field(0x2002, 3, 1, 0),
        bytes(&[7; 257]),
    ] {
        assert!(parse(&bad).is_err());
        bad.extend_from_slice(&bytes(&[9; 16]));
        assert!(parse(&bad).is_err());
    }
    for (kind, n) in [(1, 4), (2, 8), (4, 4), (5, 8)] {
        let mut value = field(0x2002, kind, 0, 1);
        value.extend_from_slice(&[0x31; 8]);
        assert!(parse(&value).is_err(), "{kind} width {n}");
    }
}

#[test]
fn truncated_byte_record_fails_before_the_callback() {
    let mut msg = bytes(&[0x27; 16]);
    msg.pop();
    assert_eq!(parse(&msg), Err(Error::BadLength));
    let mut oversized = field(0x2002, 3, 0, u32::MAX);
    oversized.extend([0xff; 16]);
    assert_eq!(parse(&oversized), Err(Error::BadLength));
}

#[test]
fn malformed_reply_is_not_a_partial_success() {
    let mut wire = field(0xff0, 0, 0, 0x6201);
    wire.extend_from_slice(&bytes(&[3; 16]));
    wire.extend_from_slice(&field(0x2002, 3, 1, 0));
    assert!(parse(&wire).is_err());
}

use nv_win_core::gpu::gsp_rpc::{InitEffect, R620StaticConfig};

fn array(tag: u16, scope: u16, words: &[u64]) -> Vec<u8> {
    let mut v = field(tag, 5, scope, words.len() as u32);
    for word in words {
        v.extend(word.to_le_bytes());
    }
    v
}
fn text(tag: u16, value: &[u8]) -> Vec<u8> {
    let mut v = field(tag, 3, 0, value.len() as u32);
    v.extend(value);
    v.resize(v.len().next_multiple_of(8), 0xa5);
    v
}

#[test]
fn uuid_is_a_prefix_within_one_reply_only() {
    let mut storage = R620StaticConfig::default();
    let mut message = bytes(&[0x33; 256]);
    message.extend(bytes(&[0, 0x11]));
    message.extend(bytes(&[]));
    storage.decode(&message, |_| unreachable!()).unwrap();
    let mut expected = [0x33; 16];
    expected[..2].copy_from_slice(&[0, 0x11]);
    assert_eq!(storage.uuid(), Some(expected));
    assert_eq!(storage.as_bytes()[0x10b], 0x33);
    storage
        .decode(&bytes(&[0; 16]), |_| unreachable!())
        .unwrap();
    assert!(storage.uuid().is_none());
    assert_eq!(storage.as_bytes()[0x10b], 0);
    storage.decode(&bytes(&[1]), |_| unreachable!()).unwrap();
    assert_eq!(storage.uuid().unwrap()[0], 1);
    storage.decode(&[], |_| unreachable!()).unwrap();
    assert!(storage.uuid().is_none());
}

#[test]
fn effects_and_partial_writes_stop_at_the_first_error() {
    let mut storage = R620StaticConfig::default();
    let mut calls = Vec::new();
    let mut m = field(0x210, 0, 0, 7);
    m.extend(array(0x1050, 0, &[0x2_0000_0000]));
    m.extend(field(0x210, 0, 0, 9));
    m.extend(field(0xff1, 0, 0, 0x11));
    // A complete array carrying the wrong number of elements.
    m.extend(array(0x1040, 0, &[1, 2, 3]));
    m.extend(field(0x210, 0, 0, 0x77));
    m.extend(field(0xff2, 0, 0, 0x22));
    assert_eq!(
        storage.decode(&m, |e| calls.push(e)),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        calls,
        [
            InitEffect::Provider210(7),
            InitEffect::Owner1050(0x2_0000_0000),
            InitEffect::Provider210(9)
        ]
    );
    assert_eq!(storage.info().internal_device, 0x11);
    assert_eq!(storage.info().internal_subdevice, 0);
    // Framing errors take precedence over validation of the first element.
    let mut m = field(0x210, 1, 2, 3);
    m.extend([0; 8]);
    assert_eq!(
        storage.decode(&m, |_| unreachable!()),
        Err(Error::BadLength)
    );
    assert_eq!(storage.info().internal_device, 0);
}

#[test]
fn indexed_descriptors_follow_the_current_count() {
    let mut storage = R620StaticConfig::default();
    for bad in [
        field(0x10, 0, 0, 17),
        field(0x10, 0, 1, 0),
        field(0x11, 0, 0, 1),
        array(0x1013, 0, &[1]),
    ] {
        assert_eq!(
            storage.decode(&bad, |_| unreachable!()),
            Err(Error::InvalidArgument)
        );
    }
    let mut m = field(0x10, 0, 0, 16);
    m.extend(field(0x13, 0, 15, 0x715));
    m.extend(field(0x10, 0, 0, 1));
    m.extend(field(0x13, 0, 15, 0xdead));
    assert_eq!(
        storage.decode(&m, |_| unreachable!()),
        Err(Error::InvalidArgument)
    );
    let at = 0x17c + 15 * 0x38;
    assert_eq!(&storage.as_bytes()[at..at + 4], &0x715u32.to_le_bytes());
}

#[test]
fn singleton_arrays_and_repeated_strings() {
    let mut m = field(0xff0, 4, 0, 1);
    m.extend(0xfefe_0000_0123_4567u64.to_le_bytes());
    m.extend(array(0x1010, 0, &[32 << 30]));
    m.extend(text(0x2000, b"abcdef"));
    m.extend(text(0x2000, b"Z\0ignored"));
    let info = parse(&m).unwrap();
    assert_eq!(info.internal_client, 0x0123_4567);
    assert_eq!(info.fb_length, 32 << 30);
    assert_eq!(&info.gpu_name[..7], b"Z\0cde\0\0");
    assert_eq!(parse(&text(0x2001, &[])), Err(Error::InvalidArgument));
    let name = parse(&text(0x2000, &[b'a'; 95])).unwrap().gpu_name;
    assert_eq!(&name[..63], &[b'a'; 63]);
    assert_eq!(name[63], 0);
}

#[test]
fn mask_accumulation_and_mixed_array_encodings() {
    let mut data = array(0x1100, 0, &[0, 1, 1, 0, 0xf]);
    data.extend(array(0x1100, 18, &[0, 3]));
    data.extend(array(0x1100, 1, &[8]));
    data.extend(array(0x1040, 0, &[1, 2]));
    data.extend(array(0x1040, 0, &[5]));
    data.extend(array(0x1040, 0, &[]));
    let mut store = R620StaticConfig::default();
    store.decode(&data, |_| unreachable!()).unwrap();
    let raw = store.as_bytes();
    assert_eq!(
        &raw[0x52c..0x534],
        &(0x212u64 | (15 << 37) | (3 << 62)).to_le_bytes()
    );
    assert_eq!(&raw[0x620..0x628], &5u64.to_le_bytes());
    assert_eq!(&raw[0x628..0x630], &2u64.to_le_bytes());
}

#[test]
fn complete_621_static_configuration_fixture() {
    // [E] 621.01 14064a0e0 + 1401b35a0, cleared 0x650-byte destination.
    // Synthetic input exercises each of the 47 tags. The 0x210 provider is
    // intercepted at its call boundary. No device data or firmware required.
    let tags = [
        1u16, 2, 3, 4, 5, 0x10, 0x11, 0x12, 0x13, 0x20, 0x30, 0x31, 0x50, 0x51, 0x52, 0x53, 0x200,
        0x210, 0xff0, 0xff1, 0xff2, 0x1000, 0x1001, 0x1002, 0x1010, 0x1011, 0x1012, 0x1013, 0x1020,
        0x1021, 0x1040, 0x1050, 0x1080, 0x1081, 0x1100, 0x1200, 0x1201, 0x1202, 0x2000, 0x2001,
        0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
    ];
    let mut message = Vec::new();
    for t in tags {
        let i = if matches!(t,0x11..=0x13|0x1011..=0x1013) {
            15
        } else {
            0
        };
        message.extend(match t {
            0x10 => field(t, 0, 0, 16),
            0x20 | 0x1000..=0x1202 => array(t, i, &[0xabcd_9887_3366_964b ^ u64::from(t)]),
            0x2000..=0x2008 => text(t, b"ab"),
            _ => field(t, 0, i, 0x104a_b633 ^ u32::from(t)),
        });
    }
    message.extend(array(0x1100, 0, &[0, 1, 1, 0, 0xff]));
    message.extend(bytes(&(0x37..0x57).collect::<Vec<_>>()));
    assert_eq!(message.len(), 680);
    let mut store = R620StaticConfig::default();
    let mut calls = Vec::new();
    store.decode(&message, |e| calls.push(e)).unwrap();
    assert_eq!(
        calls,
        [
            InitEffect::Provider210(0x104a_b423),
            InitEffect::Owner1050(0xabcd_9887_3366_861b)
        ]
    );
    let digest = store
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, b| {
            (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
    assert_eq!(digest, 0xf6d5_90fb_2a90_63b7);
}

#[test]
fn both_interfaces_are_rebound_when_the_version_decreases() {
    use nv_win_core::gpu::gsp_rpc::R620Interfaces;
    let mut t = R620Interfaces::default();
    assert_eq!(t.version(), 0x300b0000);
    assert_eq!(t.primary(0x38), Some(0x300));
    assert_eq!(t.primary(0xc0), Some(0x3008));
    assert_eq!(t.primary(0x698), Some(0x2e0d));
    assert_eq!(t.secondary(0x210), Some(0x3004));
    for (v, p, s) in [
        (0x3007ffff, 0x1d06, 0),
        (0x1a070000, 0, 0),
        (0x1a06ffff, 0, 0x1807),
        (0x18070000, 0, 0x1807),
        (0x1806ffff, 0, 0),
        (0x30080000, 0x3008, 0),
    ] {
        t.bind(v);
        assert_eq!(t.version(), v);
        assert_eq!(t.primary(0xc0), Some(p));
        assert_eq!(t.secondary(0xa0), Some(s));
    }
    for offset in [0, 0x30, 0x39, 0x6a0, usize::MAX] {
        assert_eq!(t.primary(offset), None);
    }
    for offset in [0, 9, 0x218, usize::MAX] {
        assert_eq!(t.secondary(offset), None);
    }
}
