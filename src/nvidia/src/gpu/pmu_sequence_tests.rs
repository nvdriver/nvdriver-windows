use super::*;
use crate::gpu::pmu_init::Queue;

extern crate std;
use std::vec::Vec;

fn init() -> Init {
    Init {
        queues: [Queue {
            index: 0,
            physical_index: 0,
            offset: 0x80,
            bytes: 32,
        }; 3],
        command_memory: CommandMemory::new(0x400, 4096).unwrap(),
        falcon_value: 0,
        timer_config: None,
    }
}

struct Io {
    head: u32,
    tail: u32,
    fail_head: bool,
    writes: Vec<(u32, u32)>,
}

#[test]
fn command_keeps_its_sequence_and_staged_buffer_across_both_waits() {
    let mut init = init();
    let mut publisher = Publisher::default();
    let mut sequences = Sequences::default();
    let mut io = Io {
        head: 0x80,
        tail: 0x84,
        fail_head: false,
        writes: Vec::new(),
    };
    assert_eq!(
        init.command_memory.allocate(4096),
        Allocation::Allocated { offset: 0x400 }
    );
    let pending = sequences
        .begin(
            &publisher,
            Request {
                queue: 0,
                payload: &[2, 8, 0, 0, 1, 2, 3, 4],
                output_bytes: 24,
            },
        )
        .unwrap();
    assert_eq!(
        sequences.stage(&mut init.command_memory, &mut io, &pending),
        Err(Error::MemoryBusy)
    );
    assert!(io.writes.is_empty());
    init.command_memory.release(0x400).unwrap();
    sequences
        .stage(&mut init.command_memory, &mut io, &pending)
        .unwrap();
    let writes = io.writes.len();
    assert_eq!(
        sequences.publish(&init, &mut publisher, &mut io, &pending),
        Err(Error::QueueFull)
    );
    assert_eq!(io.writes.len(), writes);
    assert!(init.command_memory.contains_command(0x400, 32));
    io.tail = io.head;
    let submitted = sequences
        .publish(&init, &mut publisher, &mut io, &pending)
        .unwrap();
    assert_eq!(
        submitted.ticket,
        Ticket {
            sequence: 1,
            cookie: 0
        }
    );
    assert_eq!(submitted.offset, 0x400);
    sequences.cancel(submitted.ticket).unwrap();
    assert!(!sequences.reply_retired(submitted.ticket));
    assert!(init.command_memory.contains_command(0x400, 32));
    sequences
        .retire(&mut init.command_memory, 1, |_| Ok(()))
        .unwrap();
    assert!(sequences.reply_retired(submitted.ticket));
    assert_eq!(init.command_memory.largest_free_bytes(), 4096);
}

impl RegisterIo for Io {
    fn read32(&mut self, address: u32) -> Result<u32, NvStatus> {
        match address {
            0x10a800 | 0x10a804 => Ok(self.head),
            0x10a820 | 0x10a824 => Ok(self.tail),
            0x10a268 => Ok(0xff),
            _ => panic!("unexpected register {address:x}"),
        }
    }

    fn write32(&mut self, address: u32, value: u32) -> Result<(), NvStatus> {
        self.writes.push((address, value));
        if address == 0x10a800 && self.fail_head {
            return Err(NvStatus(0xffff));
        }
        Ok(())
    }
}

#[test]
fn submit_and_retire_preserve_the_command_across_failure_paths() {
    let mut init = init();
    let mut io = Io {
        head: 0x80,
        tail: 0x84,
        fail_head: false,
        writes: Vec::new(),
    };
    let mut sequences = Sequences::default();
    let mut publisher = Publisher::default();
    let request = || Request {
        queue: 0,
        payload: &[2, 16, 3, 4],
        output_bytes: 61,
    };

    assert_eq!(
        sequences.submit(&mut init, &mut publisher, &mut io, request()),
        Err(Error::QueueFull)
    );
    assert_eq!(init.command_memory.largest_free_bytes(), 4096);
    assert!(sequences
        .retire(&mut init.command_memory, 1, |_| panic!())
        .is_err());
    io.tail = 0x80;
    io.fail_head = true;
    let uncertain = sequences.submit(&mut init, &mut publisher, &mut io, request());
    let entry = Submitted {
        ticket: Ticket {
            sequence: 2,
            cookie: 1,
        },
        offset: 0x400,
    };
    assert_eq!(
        uncertain,
        Err(Error::HeadUncertain(entry, NvStatus(0xffff)))
    );
    assert!(init.command_memory.contains_command(0x400, 65));
    assert_eq!(io.writes.last(), Some(&(0x10a800, 0x8c)));
    let writes = io.writes.len();
    assert_eq!(
        sequences.submit(&mut init, &mut publisher, &mut io, request()),
        Err(Error::PublisherFaulted(NvStatus(0xffff)))
    );
    assert_eq!(io.writes.len(), writes);

    let status = NvStatus(0x40);
    assert_eq!(
        sequences.retire(&mut init.command_memory, 2, |_| Err(status)),
        Err(status)
    );
    assert!(init.command_memory.contains_command(0x400, 65));
    sequences
        .retire(&mut init.command_memory, 2, |command| {
            assert_eq!(command, entry);
            Ok(())
        })
        .unwrap();
    assert_eq!(init.command_memory.largest_free_bytes(), 4096);
    for unknown in [2, 64, 255] {
        assert!(sequences
            .retire(&mut init.command_memory, unknown, |_| panic!())
            .is_err());
    }
}

#[test]
#[ignore = "requires original GV100 sequence and descriptor traces"]
fn compare_original_pmu_sequence_and_descriptor() {
    let path = std::env::var_os("NV_RS_PMU_SEQUENCE_ORACLE").unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    let hex = |field| u32::from_str_radix(field, 16).unwrap();
    for row in text.lines() {
        let mut fields = row.split_whitespace();
        let mask = u64::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let start = hex(fields.next().unwrap()) as u8;
        let cookie = hex(fields.next().unwrap());
        let queue = hex(fields.next().unwrap()) as u8;
        let unit = hex(fields.next().unwrap()) as u8;
        let size = hex(fields.next().unwrap()) as u8;
        let offset = hex(fields.next().unwrap());
        let expected = fields.next().unwrap();
        let mut sequences = Sequences {
            last: start,
            next_cookie: cookie,
            ..Sequences::default()
        };
        for (index, entry) in sequences.entries.iter_mut().enumerate() {
            if mask & (1 << index) != 0 {
                entry.phase = Phase::Published;
            }
        }
        if expected == "full" {
            assert!(sequences.reserve().is_none(), "{row}");
        } else {
            let sequence = hex(expected) as u8;
            let mut io = Io {
                head: 0x80,
                tail: 0x80,
                fail_head: false,
                writes: Vec::new(),
            };
            let mut init = init();
            init.queues[usize::from(queue)].index = queue;
            init.queues[usize::from(queue)].physical_index = queue;
            init.command_memory = CommandMemory::new(offset, 128).unwrap();
            let command = sequences
                .submit(
                    &mut init,
                    &mut Publisher::default(),
                    &mut io,
                    Request {
                        queue,
                        payload: &[unit, size, 0, 0],
                        output_bytes: 32,
                    },
                )
                .unwrap();
            assert_eq!(
                command,
                Submitted {
                    ticket: Ticket { sequence, cookie },
                    offset
                },
                "{row}"
            );
            let expected_writes = fields.map(hex).collect::<Vec<_>>();
            assert_eq!(
                io.writes.last(),
                Some(&(0x10a800 + u32::from(queue) * 4, 0x8c))
            );
            let writes = io
                .writes
                .iter()
                .rev()
                .skip(1)
                .take(3)
                .rev()
                .map(|&(address, value)| {
                    assert_eq!(address, 0x10a1c4);
                    value
                })
                .collect::<Vec<_>>();
            assert_eq!(writes, expected_writes, "{row}");
        }
        count += 1;
    }
    assert_eq!(count, 160);
}

#[test]
#[ignore = "requires original GV100 sequence retirement traces"]
fn compare_original_pmu_sequence_retirement() {
    let path = std::env::var_os("NV_RS_PMU_RETIRE_ORACLE").unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    for row in text.lines() {
        let (fields, actions) = row.split_once(';').unwrap();
        let mut fields = fields
            .split_whitespace()
            .map(|field| u32::from_str_radix(field, 16).unwrap());
        let sequence = fields.next().unwrap() as u8;
        let cookie = fields.next().unwrap();
        let published = fields.next().unwrap() == 2;
        let callback = fields.next().unwrap() != 0;
        let status = fields.next().unwrap();
        let mut sequences = Sequences::default();
        let mut memory = CommandMemory::new(0x400, 64).unwrap();
        if published {
            assert_eq!(memory.allocate(64), Allocation::Allocated { offset: 0x400 });
            sequences.entries[usize::from(sequence)] = Entry {
                cookie,
                offset: 0x400,
                input_bytes: 64,
                phase: Phase::Published,
            };
        }
        let mut observed = Vec::new();
        let result = sequences.retire(&mut memory, sequence, |command| {
            assert!(published);
            assert_eq!(command.ticket, Ticket { sequence, cookie });
            if callback {
                observed.push("callback");
            }
            Ok(())
        });
        assert_eq!(result.err().map_or(0, |status| status.0), status, "{row}");
        if published {
            assert_eq!(memory.largest_free_bytes(), 64);
            observed.push("reclaim");
            assert!(sequences
                .retire(&mut memory, sequence, |_| panic!())
                .is_err());
            observed.push("release");
        }
        assert_eq!(observed.join(" "), actions, "{row}");
    }
    assert_eq!(text.lines().count(), 24);
}
