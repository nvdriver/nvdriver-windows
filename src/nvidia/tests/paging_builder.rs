//! Controlled 621.01 paging builder fixtures. No GPU or channel.
use nv_win_core::paging::{
    builder::{Engine, Packet},
    Command, Error, DESCRIPTORS, DMA_SIZE, PRIVATE_SIZE,
};
use nv_win_core::scheduler::capabilities::Capabilities;

const SIGNAL: Command = Command::Signal {
    dst: 0x1_1000_8000,
    value: 0x2_9911_3355,
};
const FILL: Command = Command::Fill {
    format: nv_win_core::paging::fill::Format::RAW32,
    dst: 0x1_0000_4000,
    bytes: 4096,
    pattern: 1,
};

fn packet(flags: u32, virtual_context: bool, wide_signal: bool) -> Packet {
    Packet {
        device: 1,
        cursor: 0x20000,
        offset: 0,
        capacity: DMA_SIZE,
        engine: Engine {
            member: 0,
            virtual_context,
            paging_flags: flags,
            wide_signal,
        },
    }
}
fn word(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(p[at..at + 4].try_into().unwrap())
}

#[test]
fn architecture_predicate_does_not_clear_an_earlier_signal_capability() {
    for (arch, implementation, value) in [
        (0x160, 15, false),
        (0x170, 0, false),
        (0x170, 1, false),
        (0x170, 2, true),
        (0x171, 0, true),
        (0x1b0, 2, true),
    ] {
        let mut caps = Capabilities::default();
        caps.update_architecture(arch, implementation);
        assert_eq!(caps.wide_signal, value);
        caps.update_architecture(0, 0);
        assert_eq!(caps.wide_signal, value);
    }
}

#[test]
fn signal_width_changes_the_packet_independently_of_capacity_accounting() {
    for wide in [false, true] {
        for virtual_context in [false, true] {
            let mut b = packet(0x10000, virtual_context, wide);
            let mut seq = 41;
            let mut p = [0xa5; PRIVATE_SIZE];
            let mut out = [0x55; 11];
            b.capacity = 44;
            assert_eq!(
                b.write(SIGNAL, 0x400000, &mut seq, &mut out, &mut p),
                Ok(28)
            );
            let expected = if wide {
                [
                    0x20048090, 1, 0x10008000, 0x99113355, 2, 0x200180c0, 0x800004c,
                ]
            } else {
                [
                    0x20028090, 1, 0x10008000, 0x20018092, 0x99113355, 0x200180c0, 0x4c,
                ]
            };
            assert_eq!(&out[..7], &expected);
            assert_eq!(&out[7..], &[0x55; 4]);
            assert_eq!(b.capacity, if virtual_context { 16 } else { 44 });
            assert_eq!((word(&p, 4), word(&p, 0x39c), seq), (28, 42, 42));
            assert_eq!(word(&p, 0x10), 0);
        }
    }
}

#[test]
fn three_virtual_signals_need_one_hundred_bytes_even_though_they_emit_eighty_four() {
    for initial in [96, 100] {
        let mut b = packet(0x80000, true, true);
        b.capacity = initial;
        let mut p = [0; PRIVATE_SIZE];
        let mut seq = 0;
        let mut out = [0; 25];
        for i in 0..3 {
            b.offset = 28 * i;
            let result = b.write(SIGNAL, 0x400000, &mut seq, &mut out, &mut p);
            let blocked = i == 2 && initial == 96;
            assert_eq!(result, if blocked { Err(Error::Full) } else { Ok(28) });
            assert_eq!(word(&p, 4), 28);
            assert_eq!(word(&p, 0x39c), i + 1);
            assert_eq!(seq, i + u32::from(!blocked));
            assert_eq!(word(&p, 0xf0), seq);
            assert_eq!(b.capacity, initial - seq * 28);
            assert_eq!(b.cursor, 0x20000 + seq as usize * 28);
        }
    }
}

#[test]
fn paging_ordinal_reservation_is_independent_of_absolute_address_support() {
    for (flags, reserve) in [
        (0x10000, false),
        (0x80000, true),
        (0x2000000, true),
        (0x2090000, true),
    ] {
        let mut b = packet(flags, false, true);
        let mut seq = 0;
        let mut p = [0; PRIVATE_SIZE];
        let mut out = [0; 300];
        for _ in 0..DESCRIPTORS - 1 {
            let bytes = b
                .write(SIGNAL, 0x400000, &mut seq, &mut out, &mut p)
                .unwrap();
            b.offset += bytes as u32;
        }
        assert_eq!(word(&p, 0x388), 0x4000);
        let prior = b.cursor;
        let result = b.write(FILL, 0x400000, &mut seq, &mut out, &mut p);
        assert_eq!(word(&p, 0x388), 0);
        if reserve {
            assert_eq!(result, Err(Error::Full));
            assert_eq!(b.cursor, prior);
            assert_eq!(seq, 383);
            assert_eq!(word(&p, 4), 28);
            assert_eq!(word(&p, 0x39c), 384);
            assert_eq!(
                b.write(SIGNAL, 0x400000, &mut seq, &mut out, &mut p),
                Ok(28)
            );
        } else {
            assert_eq!(result, Ok(84));
        }
        assert_eq!(seq, 384);
        assert_eq!(word(&p, 0xf0), 384);
    }
}

#[test]
fn failed_followup_keeps_the_last_delta_and_unsigned_maximum() {
    let mut b = packet(0, true, true);
    let mut p = [0; PRIVATE_SIZE];
    let mut seq = u32::MAX - 1;
    let mut out = [0; 300];
    assert_eq!(b.write(FILL, 0, &mut seq, &mut out, &mut p), Ok(84));
    b.offset = 84;
    b.capacity = 40;
    let pos = b.cursor;
    assert_eq!(
        b.write(SIGNAL, 0, &mut seq, &mut out, &mut p),
        Err(Error::Full)
    );
    assert_eq!((b.cursor, b.capacity), (pos, 40));
    assert_eq!(
        [4, 0xf0, 0x388, 0x39c].map(|i| word(&p, i)),
        [84, 1, 0x4000, 0]
    );
    b.capacity = 44;
    assert_eq!(b.write(SIGNAL, 0, &mut seq, &mut out, &mut p), Ok(28));
    assert_eq!((word(&p, 4), word(&p, 0x39c), seq), (28, 0, u32::MAX));
}
