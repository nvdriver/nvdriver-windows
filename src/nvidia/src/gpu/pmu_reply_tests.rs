use super::*;

extern crate std;
use std::collections::VecDeque;

struct Registers {
    trace: VecDeque<(bool, u32, u32)>,
    fail_tail: bool,
}

impl RegisterIo for Registers {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let (write, address, value) = self.trace.pop_front().unwrap();
        assert_eq!((write, address), (false, offset));
        Ok(value)
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        assert_eq!(self.trace.pop_front(), Some((true, offset, value)));
        if offset == MESSAGE_TAIL && self.fail_tail {
            return Err(NvStatus(0x40));
        }
        Ok(())
    }
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap()
}

#[test]
#[ignore = "requires original GV100 runtime frame transcript"]
fn compare_original_pmu_reply_receive() {
    let path = std::env::var_os("NV_RS_PMU_REPLY_ORACLE").unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    for row in text.lines() {
        let (inputs, trace) = row.split_once(';').unwrap();
        let mut inputs = inputs.split_whitespace();
        let queue = Queue {
            index: 2,
            physical_index: 0,
            offset: hex(inputs.next().unwrap()),
            bytes: hex(inputs.next().unwrap()),
        };
        let expected = inputs.next().unwrap();
        let mut registers = Registers {
            trace: trace
                .split_whitespace()
                .map(|event| {
                    let mut parts = event.split(':');
                    (
                        parts.next().unwrap() == "w",
                        hex(parts.next().unwrap()),
                        hex(parts.next().unwrap()),
                    )
                })
                .collect(),
            fail_tail: false,
        };
        let mut scratch = [0; MAX_FRAME];
        let frame = Receiver::default()
            .receive(&mut registers, queue, &mut scratch)
            .unwrap();
        if expected == "empty" {
            assert_eq!(frame, None, "{row}");
        } else {
            let frame = frame.unwrap();
            assert_eq!(frame.len() * 2, expected.len(), "{row}");
            for (i, byte) in frame.iter().enumerate() {
                assert_eq!(u32::from(*byte), hex(&expected[i * 2..i * 2 + 2]), "{row}");
            }
            let command = expected.get(10..14) == Some("0f04");
            match (command, classify(frame).unwrap()) {
                (true, Message::Command { sequence, flags }) => {
                    assert_eq!((sequence, flags), (63, 1));
                }
                (false, Message::Event(bytes)) => assert_eq!(bytes, frame),
                _ => panic!("unexpected message classification for {row}"),
            }
        }
        assert!(registers.trace.is_empty(), "{row}");
    }
    assert_eq!(text.lines().count(), 68);
}

#[test]
#[ignore = "requires original firmware status translation"]
fn compare_original_pmu_reply_statuses() {
    let path = std::env::var_os("NV_RS_PMU_REPLY_STATUS_ORACLE").unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for (index, status) in text.split_whitespace().enumerate() {
        assert_eq!(firmware_status(index as u8).0, hex(status));
        cases += 1;
    }
    assert_eq!(cases, 256);
}

#[test]
fn short_body_and_uncertain_tail_keep_unacknowledged_state() {
    let queue = Queue {
        index: 2,
        physical_index: 0,
        offset: 0x80,
        bytes: 32,
    };
    let header = [
        (false, MESSAGE_HEAD, 0x84),
        (false, MESSAGE_TAIL, 0x80),
        (false, MESSAGE_TAIL, 0x80),
        (false, MESSAGE_HEAD, 0x84),
        (false, MESSAGE_HEAD, 0x84),
        (false, 0x10a268, 1),
        (true, 0x10a1c0, 0x02000080),
    ];
    let mut scratch = [0; MAX_FRAME];
    let mut receiver = Receiver::default();
    let mut registers = Registers {
        trace: header.into(),
        fail_tail: false,
    };
    registers
        .trace
        .extend([(false, 0x10a1c4, 0x0802), (false, MESSAGE_HEAD, 0x84)]);
    assert_eq!(
        receiver.receive(&mut registers, queue, &mut scratch),
        Err(INVALID_FRAME)
    );
    assert!(registers.trace.is_empty());

    registers.trace.extend(header);
    registers
        .trace
        .extend([(false, 0x10a1c4, 0x0402), (true, MESSAGE_TAIL, 0x84)]);
    registers.fail_tail = true;
    assert_eq!(
        receiver.receive(&mut registers, queue, &mut scratch),
        Err(NvStatus(0x40))
    );
    assert!(registers.trace.is_empty());
    assert_eq!(
        receiver.receive(&mut registers, queue, &mut scratch),
        Err(NvStatus(0x40))
    );
}
