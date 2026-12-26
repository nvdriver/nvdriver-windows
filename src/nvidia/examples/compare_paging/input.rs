//! Parse one independently observed primary submission. The example and
//! miniport replay use the same wire format and address selection.
use nv_win_core::{
    channels::GpEntry,
    paging::{absolute_range, paired, DESCRIPTORS},
    scheduler::{
        copy::{Channel, Engine},
        semaphore::Topology,
    },
};
use std::vec::Vec;
pub struct Frame {
    pub topology: Topology,
    pub capacity_words: u32,
    pub engine: Engine,
    pub channel: Channel,
    pub capacity: u32,
    pub first: u32,
    pub pb_base: u64,
    pub cursor: u32,
    pub usable: u32,
    pub seq: u32,
    pub work: Vec<GpEntry>,
    pub markers: u32,
    pub observed: Vec<u32>,
    pub slots: Vec<u64>,
}
pub fn parse(line: &str) -> Option<Frame> {
    // Keep the control record separate from the observed command stream.
    let mut words = line.split_ascii_whitespace();
    let mut next = || words.next()?.parse::<u64>().ok();
    macro_rules! field {
        () => {
            u32::try_from(next()?).ok()?
        };
    }
    if field!() != 1 {
        return None;
    }
    let topology = Topology {
        nodes: field!(),
        engines: field!(),
        members: field!(),
    };
    let capacity_words = field!();
    let engine = Engine {
        role: field!(),
        class: field!(),
        flags: field!(),
        preferred: match field!() {
            0 => false,
            1 => true,
            _ => return None,
        },
        bits: next()?,
        cap66: match field!() {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    let channel = Channel {
        node: field!(),
        member: field!(),
        flags: field!(),
        registered_base: next()?,
        mapped_bytes: 4 * u64::from(capacity_words),
        reserved_target: next()?,
        reserved_count: field!(),
        tracking_base: Some(next()?),
    };
    let capacity = field!();
    let first = field!();
    let pb_base = next()?;
    let cursor = field!();
    let usable = field!();
    let seq = field!();
    let start = next()?;
    let end = start.checked_add(u64::from(field!()))?;
    let count = field!() as usize;
    if !(1..=DESCRIPTORS).contains(&count)
        || !(2..=1 << 20).contains(&capacity)
        || first >= capacity
        || channel.reserved_count > capacity
        || channel.flags & 0x42 != 0x40
        || engine.flags & 0x10000 == 0
        || engine.flags & 0x4000 != 0
        || engine.bits & (1 << 61) != 0
        || cursor > usable
        || usable < 120
        || end > 1 << 40
        || end <= start
    {
        return None;
    }
    // Only already-consumed service entries are safe to project
    // out of a primary queue replay. Validate them before comparing
    // addresses. A marker may precede the submitted slice.
    const MASK: u64 = (1 << 40) - 1;
    let mut raw = Vec::with_capacity(count);
    let mut markers = 0;
    for _ in 0..count {
        let v = next()?;
        if paired::consumed(v, markers) {
            markers += 1;
            continue;
        }
        if v & (3 << 40 | 3) != 0
            || v >> 42 == 0
            || raw.last().is_some_and(|last: &u64| last & MASK >= v & MASK)
        {
            return None;
        }
        raw.push(v);
    }
    let range = absolute_range(&raw, start, end);
    let mut work = Vec::new();
    for &v in &raw[range] {
        let a = v & MASK;
        let size = (v >> 42) * 4;
        if a + size > end {
            return None;
        }
        work.push(GpEntry(v));
    }
    let actual_words = field!() as usize;
    if actual_words > 256 {
        return None;
    }
    let observed: Vec<u32> = (0..actual_words)
        .map(|_| Some(field!()))
        .collect::<Option<_>>()?;
    let actual_slots = field!() as usize;
    if actual_slots > capacity as usize {
        return None;
    }
    let slots: Vec<_> = (0..actual_slots).map(|_| next()).collect::<Option<_>>()?;
    if words.next().is_some() {
        return None;
    }

    Some(Frame {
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
    })
}

// A 364-byte span with 128 bytes of staged data. Independent
// synthetic addresses and receipt at the command-buffer wrap.
#[cfg(test)]
pub fn sample() -> Vec<u64> {
    let mut line = std::vec![
        1,
        17,
        1,
        1,
        16384,
        0x1d,
        0xcab5,
        0x1020e,
        1,
        (1 << 25) | (1 << 45),
        1,
        12,
        0,
        0xed,
        0x30000000,
        0x15000000,
        96,
        0x1fffff80,
        16384,
        16382,
        0x20000000,
        10080,
        10176,
        1,
        0x400000,
        364,
        3,
        0x400000400080,
        0x5800004000c0,
        0x540000400118,
        28,
        0x20050017,
        0x30000180,
        0,
        0,
        0,
        0x1003,
        0x20050017,
        0x30000500,
        0,
        1,
        0,
        1,
        0x20050017,
        0x300003f0,
        0,
        0xfeed,
        0,
        0x1000,
        0x2001801e,
        1,
        0x2001800d,
        0x28000000,
        0x20038090,
        0,
        0x30000180,
        1,
        0x200180c0,
        0x4c,
        102,
        0x580020000000,
        1 << 63,
    ];
    line.extend([0x040015000000; 96]);
    line.extend([
        0x400000400080,
        0x5800004000c0,
        0x540000400118,
        0x180020000058,
    ]);
    line
}
