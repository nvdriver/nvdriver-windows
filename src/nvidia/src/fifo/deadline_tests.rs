use super::*;
extern crate std;
use std::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    format,
    string::String,
    vec::Vec,
};

struct Clock {
    times: VecDeque<u64>,
    trace: Vec<String>,
}

impl Timer for Clock {
    fn sample(&mut self) -> Result<u64, NvStatus> {
        self.trace.push("sample".into());
        Ok(self.times.pop_front().unwrap())
    }

    fn program(&mut self, program: Program) -> Result<(), NvStatus> {
        self.trace.push(match program {
            Program::Alarm(at) => format!("a:{at:x}"),
            Program::Countdown { delta, alternate } => {
                format!("c:{delta:x}:{:x}", u8::from(alternate))
            }
        });
        Ok(())
    }
}

struct Fifo {
    queue: Box<Queue>,
    clock: Clock,
    missing: Option<u16>,
}

impl Fifo {
    fn new(times: impl IntoIterator<Item = u64>) -> Self {
        let mut queue = Box::new(Queue::EMPTY);
        queue.initialize(4096).unwrap();
        Self {
            queue,
            clock: Clock {
                times: times.into_iter().collect(),
                trace: Vec::new(),
            },
            missing: None,
        }
    }
}

impl Owner for Fifo {
    type Timer = Clock;

    fn with_lock<R>(&mut self, operation: impl FnOnce(&mut Queue, &mut Clock) -> R) -> R {
        self.clock.trace.push("lock".into());
        let result = operation(&mut self.queue, &mut self.clock);
        self.clock.trace.push("unlock".into());
        result
    }

    fn expire(&mut self, group: u16) -> Result<(), NvStatus> {
        assert_eq!(self.queue.cancel(group), Ok(false));
        assert_eq!(self.queue.expiry_in_flight(group), Ok(true));
        self.clock.trace.push(format!("expire:{group:x}"));
        if self.missing == Some(group) {
            return Err(NvStatus(0x40));
        }
        Ok(())
    }
}

const ALARM_MODE: Mode = Mode {
    fifo_countdown: false,
    timer_alternate: false,
};

#[test]
fn service_releases_lock_before_expiry_and_resamples_before_programming() {
    let mut fifo = Fifo::new([256, 300, 330]);
    fifo.queue.schedule(0, 256, 0).unwrap();
    fifo.queue.schedule(1, 1024, 0).unwrap();
    assert_eq!(service(&mut fifo, ALARM_MODE), Ok(()));
    assert_eq!(
        fifo.clock.trace.join(" "),
        "lock sample unlock expire:0 lock sample unlock lock sample a:285a unlock"
    );
    assert_eq!(
        fifo.queue.head(),
        Some(Entry {
            group: 1,
            key: 1025
        })
    );
}

#[test]
fn missing_group_aborts_service_with_later_deadlines_still_queued() {
    let mut fifo = Fifo::new([1024]);
    fifo.queue.schedule(0, 256, 0).unwrap();
    fifo.queue.schedule(1, 512, 0).unwrap();
    fifo.missing = Some(0);
    assert_eq!(service(&mut fifo, ALARM_MODE), Err(NvStatus(0x40)));
    assert_eq!(
        fifo.clock.trace.join(" "),
        "lock sample unlock expire:0 lock unlock"
    );
    assert_eq!(fifo.queue.expiry_in_flight(0), Ok(false));
    assert_eq!(fifo.queue.head(), Some(Entry { group: 1, key: 513 }));
}

#[test]
fn equal_key_is_rejected_after_removing_previous_entry() {
    let mut fifo = Fifo::new([]);
    fifo.queue.schedule(0, 256, 0).unwrap();
    fifo.queue.schedule(256, 1024, 0).unwrap();
    assert_eq!(fifo.queue.schedule(256, 0, 0), Err(Error::DuplicateKey));
    assert_eq!(fifo.queue.cancel(256), Ok(false));
    assert_eq!(fifo.queue.head(), Some(Entry { group: 0, key: 256 }));
    fifo.queue.schedule(256, u64::MAX, 1).unwrap_err();
    assert_eq!(fifo.queue.cancel(0), Ok(true));
    fifo.queue.schedule(256, u64::MAX, 1).unwrap();
    assert_eq!(
        fifo.queue.head(),
        Some(Entry {
            group: 256,
            key: 256
        })
    );
}

#[test]
fn indexed_heap_matches_ordered_keys_across_updates_and_cancellations() {
    let mut fifo = Fifo::new([]);
    let mut expected = BTreeMap::<u64, u16>::new();
    let mut previous = [None; 4096];
    let mut bits = 11u64;
    for step in 0..20_000 {
        bits = bits.wrapping_mul(6364136223846793005).wrapping_add(1);
        let group = ((bits >> 32) & 4095) as u16;
        let old = previous[usize::from(group)].take();
        if let Some(key) = old {
            assert_eq!(expected.remove(&key), Some(group));
        }
        if step % 4 == 0 {
            assert_eq!(fifo.queue.cancel(group), Ok(old.is_some()));
        } else {
            let time = (bits >> 20) & 65535;
            let interval = step % 1024;
            let key = ((time + u64::from(interval)) & !255) + u64::from(group);
            let result = match expected.entry(key) {
                std::collections::btree_map::Entry::Occupied(_) => Err(Error::DuplicateKey),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(group);
                    previous[usize::from(group)] = Some(key);
                    Ok(())
                }
            };
            assert_eq!(fifo.queue.schedule(group, time, interval), result);
        }
        let first = expected
            .first_key_value()
            .map(|(&key, &group)| Entry { group, key });
        assert_eq!(fifo.queue.head(), first);
    }
}

#[test]
#[ignore = "requires the original FIFO rearm oracle"]
fn compare_original_fifo_rearm() {
    let path = std::env::var_os("NV_RS_GV100_FIFO_REARM_ORACLE").unwrap();
    let cases = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in cases.lines() {
        let (input, trace) = row.split_once(';').unwrap();
        let fields: Vec<_> = input.split_whitespace().collect();
        let [fifo_countdown, timer_alternate, now, key] = fields.as_slice() else {
            panic!("malformed FIFO rearm oracle");
        };
        let mode = Mode {
            fifo_countdown: *fifo_countdown == "1",
            timer_alternate: *timer_alternate == "1",
        };
        let mut fifo = Fifo::new([u64::from_str_radix(now, 16).unwrap()]);
        if *key != "-" {
            let key = u64::from_str_radix(key, 16).unwrap();
            fifo.queue
                .schedule((key & 255) as u16, key & !255, 0)
                .unwrap();
        }
        assert_eq!(rearm(&mut fifo, mode), Ok(()));
        assert_eq!(fifo.clock.trace.join(" "), trace);
        count += 1;
    }
    assert_eq!(count, 32);
}
