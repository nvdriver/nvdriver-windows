//! A bounded, read-only comparator for the ordinary 621.01 paging path.
//! Pipe verified device observations on stdin. Print aggregates and
//! relative differences only. See tools/compare_gpu_messages.md.
#[path = "compare_paging/input.rs"]
mod input;
#[path = "compare_paging/methods.rs"]
mod methods;
#[path = "compare_paging/secondary.rs"]
mod secondary;
use nv_win_core::{
    channels::GpEntry,
    scheduler::{
        copy::{Dispatch, Work},
        ring::{Controller, Event, Get, Ring},
        semaphore::Layout,
    },
};
use std::io::{self, BufRead};

#[derive(Default)]
struct Mock {
    reservation_warnings: usize,
    gp: Vec<u64>,
    payload: Vec<u32>,
    publications: Vec<u32>,
}
impl Controller for Mock {
    fn sample(&mut self, source: Get) -> u32 {
        // Input profile requires the observed tracking sentinel.
        assert_eq!(source, Get::Tracking);
        u32::MAX
    }
    fn issue(&mut self, event: Event) {
        match event {
            Event::Slot(_, GpEntry(v)) => self.gp.push(v),
            Event::Put(p) => self.publications.push(p),
            _ => {}
        }
    }
}

#[derive(Default, Debug)]
struct Summary {
    compared: usize,
    skipped: usize,
    descriptors: usize,
    consumed_markers: usize,
    methods: usize,
    groups_differ: usize,
    gp_differences: usize,
    word_differences: usize,
    first_gp: Option<usize>,
    first_word: Option<usize>,
}

fn differences<T: PartialEq>(a: &[T], b: &[T], first: &mut Option<usize>) -> usize {
    let mut n = 0;
    for i in 0..a.len().max(b.len()) {
        if a.get(i) != b.get(i) {
            first.get_or_insert(i);
            n += 1;
        }
    }
    n
}

fn compare(line: &str, total: &mut Summary) -> Option<()> {
    let input::Frame {
        topology,
        capacity_words,
        engine,
        channel,
        capacity,
        first,
        pb_base,
        cursor,
        usable,
        seq,
        work,
        markers,
        observed,
        slots,
    } = input::parse(line)?;
    let mut table = Layout::default();
    // The base portion is common to both vtables. The extension
    // retains these four targets.
    table
        .initialize(topology, capacity_words, engine.bits, None)
        .ok()?;
    let mut pb = [0; 128];
    let msg = channel
        .encode(
            engine,
            &table,
            Dispatch {
                sequence: seq,
                private_count: None,
                preamble_enabled: false,
                counter: None,
                padding: 0,
            },
            &mut pb,
        )
        .ok()?;
    let (pre, post) = msg.lengths();
    let mut device = Mock::default();
    let mut ring = Ring::new(channel.flags, capacity, first, first, capacity, true).ok()?;
    // E57E88 uses the 78h DWORD reservation for a zero inline size.
    let offset = if usable - cursor <= 120 { 0 } else { cursor };
    let address = pb_base.checked_add(4 * u64::from(offset))?;
    msg.issue(address, Work::Descriptors(&work))
        .ok()?
        .advance(&mut ring, &mut device)
        .ok()?;
    let expected = &pb[..(pre + post) as usize];
    let gp = differences(&device.gp, &slots, &mut total.first_gp);
    let methods = differences(expected, &observed, &mut total.first_word);
    total.compared += 1;
    total.consumed_markers += markers as usize;
    total.groups_differ += usize::from(gp + methods > 0);
    total.gp_differences += gp;
    total.word_differences += methods;
    total.descriptors += slots.len();
    total.methods += observed.len();
    Some(())
}

fn main() -> io::Result<()> {
    let mut totals = Summary::default();
    let mut work = methods::Report::default();
    let mut service = secondary::Secondary::default();
    for row in io::stdin().lock().lines() {
        let line = row?;
        if line.split_ascii_whitespace().next() == Some("5") {
            if service.compare(&line).is_none() {
                service.rejected += 1;
            }
        } else if matches!(line.split_ascii_whitespace().next(), Some("2" | "3" | "4")) {
            if work.row(&line).is_none() {
                work.rejected += 1;
            }
        } else if compare(&line, &mut totals).is_none() {
            totals.skipped += 1;
        }
    }
    println!("{totals:?} {work:?} {service:?}");
    if service.failed()
        || work.failed()
        || totals.compared == 0
        || totals.skipped > 0
        || totals.groups_differ > 0
    {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use input::sample;
    fn run(data: &[u64]) -> Option<Summary> {
        let mut s = Summary::default();
        compare(
            &data
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" "),
            &mut s,
        )?;
        Some(s)
    }
    #[test]
    fn consumed_markers_do_not_change_gp_order_or_authorize_other_tags() {
        let mut data = sample();
        data[26] += 2;
        data.insert(28, 0x2308_0000_0000);
        data.insert(30, 0x2308_0000_0001);
        let summary = run(&data).unwrap();
        assert_eq!((summary.consumed_markers, summary.groups_differ), (2, 0));
        for bad in [
            0x1308_0000_0000,
            0x2308_0000_0001,
            0x2307_0000_0000,
            0x2308_0000_0007,
            0x2308_8000_0000,
            0x2388_0000_0000,
        ] {
            data[28] = bad;
            assert!(run(&data).is_none());
        }
        data[28] = 0x2308_0000_0000;
        data.swap(27, 29);
        assert!(run(&data).is_none());
    }

    #[test]
    fn detects_each_changed_opcode_target_and_descriptor() {
        let mut line = sample();
        let s = run(&line).unwrap();
        assert_eq!(
            (s.compared, s.descriptors, s.methods, s.groups_differ),
            (1, 102, 28, 0)
        );
        let first = line.len() - 102;
        for i in 0..102 {
            line[first + i] ^= 4;
            let s = run(&line).unwrap();
            line[first + i] ^= 4;
            assert_eq!(
                (s.first_gp, s.gp_differences, s.groups_differ),
                (Some(i), 1, 1)
            );
        }
        for i in 0..28 {
            let at = first - 29 + i;
            line[at] ^= 1;
            let s = run(&line).unwrap();
            line[at] ^= 1;
            assert_eq!(
                (s.first_word, s.word_differences, s.groups_differ),
                (Some(i), 1, 1)
            );
        }
        for n in 0..line.len() {
            assert!(run(&line[..n]).is_none());
        }
    }
}
