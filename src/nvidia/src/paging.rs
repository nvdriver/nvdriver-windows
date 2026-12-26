//! WDDM paging DMA for the GB202 copy engine. Build uses the CPU cursor.
//! Relative descriptors acquire their GPU base at SubmitCommandVirtual.
//! 621.01 141994e80, 14194ab60, 141995660, 140e3807c and 140e2ff30.
pub mod accounting;
pub mod builder;
pub mod completion;
pub mod fill;
pub mod manager;
pub mod paired;
pub mod residency;
pub mod table;
use builder::Packet;

use crate::channels::{GpEntry, HostFormat};
// 621.01 14194abb7. Independent of the UMD inline list size.
pub const DESCRIPTORS: usize = 384;

pub const DMA_SIZE: u32 = 0x20000;
pub const PRIVATE_SIZE: usize = 0x1190;
const TABLE: usize = 0x590;
const STRIDE: u64 = 0xffff_f000;
const MASK: u64 = (1 << 40) - 1;
const _: () = assert!(TABLE + DESCRIPTORS * 8 == PRIVATE_SIZE);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Full,
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Fill {
        format: fill::Format,
        dst: u64,
        bytes: u64,
        pattern: u32,
    },
    Transfer {
        src: u64,
        dst: u64,
        bytes: u64,
        direction: u32,
    },
    Signal {
        dst: u64,
        value: u64,
    },
}

fn checked_range(va: u64, bytes: u64) -> Result<(), Error> {
    if va == 0
        || bytes == 0
        || (va | bytes) & 3 != 0
        || va.checked_add(bytes).is_none_or(|end| end > 1 << 47)
    {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}

#[inline(never)]
fn encode(command: Command, wide_signal: bool, out: &mut [u32]) -> Result<usize, Error> {
    // Admission checks precede every write. Slot 4 already holds CAB5.
    match command {
        Command::Fill {
            dst,
            bytes,
            pattern,
            format,
        } => fill::encode(dst, bytes, pattern, format, out),
        Command::Transfer {
            src,
            dst,
            bytes,
            direction,
        } => {
            checked_range(src, bytes)?;
            checked_range(dst, bytes)?;
            if direction > 2 {
                return Err(Error::Invalid);
            }
            if out.len() <= 36 {
                return Err(Error::Full);
            }
            // 141999110..141999522, ordinary copy. Both pitches are
            // fixed even when the last line is shorter than STRIDE.
            let rows = u32::try_from(bytes / STRIDE).map_err(|_| Error::Invalid)?;
            let mut n = 0;
            let tail = (bytes % STRIDE) as u32;
            for (offset, length, count) in
                [(0, STRIDE as u32, rows), (bytes - u64::from(tail), tail, 1)]
            {
                if count == 0 || length == 0 {
                    continue;
                }
                let (s, d) = (src + offset, dst + offset);
                out[n..n + 11].copy_from_slice(&[
                    0x2008_8100,
                    (s >> 32) as u32,
                    s as u32,
                    (d >> 32) as u32,
                    d as u32,
                    STRIDE as u32,
                    STRIDE as u32,
                    length,
                    count,
                    0x2001_80c0,
                    0x0400_0186 | (u32::from(count > 1) << 9),
                ]);
                n += 11;
            }
            Ok(n)
        }
        Command::Signal { dst, value } => {
            checked_range(dst, 8)?;
            if dst & 7 != 0 {
                return Err(Error::Invalid);
            }
            if out.len() <= 10 {
                return Err(Error::Full);
            }
            // 14199c40f, 140e1ec40..ed51. C90 selects the value
            // width, independently of the 7-DWORD packet length.
            let high = (dst >> 32) as u32;
            out[..7].copy_from_slice(&if wide_signal {
                [
                    0x2004_8090,
                    high,
                    dst as u32,
                    value as u32,
                    (value >> 32) as u32,
                    0x2001_80c0,
                    0x0800_004c,
                ]
            } else {
                [
                    0x2002_8090,
                    high,
                    dst as u32,
                    0x2001_8092,
                    value as u32,
                    0x2001_80c0,
                    0x4c,
                ]
            });
            Ok(7)
        }
    }
}

fn get32(p: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(p[i..i + 4].try_into().unwrap())
}
fn get64(p: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(p[i..i + 8].try_into().unwrap())
}

/// Validate all ranges before the caller publishes the queue slot.
/// Never execute a buffer with gaps, a truncated range or stale metadata.
#[inline(never)]
pub fn resolve(
    private: &[u8],
    base: u64,
    size: u32,
    gp: &mut [u64; DESCRIPTORS],
) -> Result<usize, Error> {
    if private.len() < PRIVATE_SIZE || size > DMA_SIZE || get32(private, 0) != 0 {
        return Err(Error::Invalid);
    }
    checked_range(base, u64::from(size))?;
    let count = get32(private, 0xf0) as usize;
    let built = get64(private, 0x38);
    if !(1..=gp.len()).contains(&count) || (built != 0 && built != base) {
        return Err(Error::Invalid);
    }
    let mut cursor = 0u64;
    for (i, slot) in gp[..count].iter_mut().enumerate() {
        let raw = get64(private, TABLE + 8 * i);
        let bytes = (raw >> 42) as u32 * 4;
        if (raw & ((1 << 42) - 1)) != built + cursor
            || bytes == 0
            || cursor + u64::from(bytes) > u64::from(size)
        {
            return Err(Error::Invalid);
        }
        *slot = GpEntry::encode(
            HostFormat::Hopper { segment_base: 0 },
            base + cursor,
            bytes,
            false,
        )
        .map_err(|_| Error::Invalid)?
        .0;
        let previous = cursor;
        cursor = builder::span_end(raw, built).ok_or(Error::Invalid)?;
        if i + 1 == count && cursor - previous != u64::from(get32(private, 4)) {
            return Err(Error::Invalid);
        }
    }
    if cursor != u64::from(size) {
        return Err(Error::Invalid);
    }
    Ok(count)
}

/// Executable subrange of an ordered type-zero table on the absolute
/// path (140e3802b..075). The producer validates nonempty descriptors
/// and their ownership. Compare starting addresses only, without clipping
/// a command whose end lies beyond the requested end. Submission applies
/// an independent check against the owned build boundaries.
pub fn absolute_range(entries: &[u64], start: u64, end: u64) -> core::ops::Range<usize> {
    let first = entries.partition_point(|v| v & MASK < start);
    let count = entries[first..].partition_point(|v| v & MASK < end);
    first..first + count
}

/// VidMm reuses a fixed private block and reports a cursor delta at submit.
/// Keep only an opaque allocation identity. In particular, never dereference
/// the submit pointer with an inferred extent when the reported size is zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub context: usize,
    pub private: usize,
    pub base: u64,
}

#[derive(Clone, Copy)]
struct Batch {
    id: Identity,
    // P+8, P+140 and P+148 are internal identities. The adapter owns
    // this batch. Never transfer kernel pointers to command memory.
    cpu_origin: usize,
    last_bytes: u32,
    sequence: u32,
    member: u32,
    device: usize,
    size: u32,
    count: usize,
    // The build retains a conservative union through partial submission.
    // Once fully submitted, lifetime transfers entirely to the snapshots.
    directories: u64,
    submitted: [u64; DESCRIPTORS / 64],
    gp: [u64; DESCRIPTORS],
}

/// Per-adapter, zero-initialized, serialized by the WDDM state lock.
/// Build state survives a partial flush. Retire individual ranges on
/// submission. Reuse starts a new generation at offset zero.
/// A DMA buffer remains owned by VidMm until the submitted fence retires.
pub struct Batches<const N: usize> {
    batches: [Batch; N],
    pub progress: completion::Progress,
}

// Small fixture instances can be built by value. The miniport keeps
// the complete adapter array in a zero-initialized nonpaged allocation.
impl<const N: usize> Default for Batches<N> {
    fn default() -> Self {
        Batches {
            progress: completion::Progress::default(),
            batches: [Batch {
                cpu_origin: 0,
                last_bytes: 0,
                sequence: 0,
                member: 0,
                device: 0,
                id: Identity {
                    context: 0,
                    private: 0,
                    base: 0,
                },
                size: 0,
                count: 0,
                directories: 0,
                submitted: [0; DESCRIPTORS / 64],
                gp: [0; DESCRIPTORS],
            }; N],
        }
    }
}

impl<const N: usize> Batches<N> {
    /// Resolve while the WDK guarantees both extents. The two-segment
    /// profile maps the entire paging buffer at build time. On operations
    /// with no DMA, only the private initialization is required.
    #[inline(never)]
    pub fn issue(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        command: Option<Command>,
        out: &mut [u32],
        private: &mut [u8],
    ) -> Result<usize, Error> {
        self.issue_with(id, packet, command, out, private, || {})
    }

    /// The first-pass accounting entry runs after private validation
    /// but before testing descriptor/word space. It survives a retry.
    #[inline(never)]
    pub fn issue_with(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        command: Option<Command>,
        out: &mut [u32],
        private: &mut [u8],
        enter: impl FnOnce(),
    ) -> Result<usize, Error> {
        self.build(id, packet, command, out, private, enter)
    }

    // Check both the VidMm handle and our retained copy of every
    // executable interval. Staging drops the scheduler lock between
    // this initial check and build, which repeats it before publication.
    fn validate(
        &self,
        id: Identity,
        packet: &Packet,
        emits: bool,
        private: &[u8],
    ) -> Result<(usize, Option<usize>), Error> {
        let offset = packet.offset;
        let origin = packet.origin()?;
        if id.context == 0
            || id.private == 0
            || (id.base == 0 && emits)
            || id.base & 4095 != 0
            || private.len() < PRIVATE_SIZE
        {
            return Err(Error::Invalid);
        }
        self.progress
            .issued
            .get(packet.engine.member as usize)
            .ok_or(Error::Invalid)?;
        let existing = self
            .batches
            .iter()
            .position(|b| b.count != 0 && b.id.private == id.private);
        if offset != 0 {
            let b = &self.batches[existing.ok_or(Error::Invalid)?];
            if b.id != id
                || origin != b.cpu_origin
                || packet.device != b.device
                || b.size != offset
                || packet.engine.member!=b.member
                || get32(private,4)!=b.last_bytes
                || get32(private, 0xf0) as usize != b.count
                // With a mapped base and a type-zero descriptor the GP
                // encoding is identical. Check the retained prefix before
                // exposing a new cursor, even after a partial submission.
                || b.gp[..b.count].iter().enumerate().any(|(i,entry)|
                    *entry != get64(private,TABLE+8*i))
            {
                return Err(Error::Invalid);
            }
        }
        Ok((origin, existing))
    }

    #[inline(never)]
    fn build(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        command: Option<impl builder::Operation>,
        out: &mut [u32],
        private: &mut [u8],
        enter: impl FnOnce(),
    ) -> Result<usize, Error> {
        let offset = packet.offset;
        let (origin, existing) = self.validate(id, packet, command.is_some(), private)?;
        let sequence = &mut self.progress.issued[packet.engine.member as usize];
        if offset == 0 {
            // Reinitializing the same allocation supersedes a cancelled build.
            if let Some(i) = existing {
                self.batches[i].count = 0;
            }
        }
        let Some(command) = command else {
            packet.empty(id.base, *sequence, private)?;
            enter();
            if offset != 0 {
                self.batches[existing.ok_or(Error::Invalid)?].sequence = get32(private, 0x39c);
            }
            return Ok(0);
        };
        let i = existing
            .or_else(|| self.batches.iter().position(|b| b.count == 0))
            .ok_or(Error::Full)?;
        let batch = &mut self.batches[i];
        if offset == 0 {
            batch.submitted.fill(0);
            batch.directories = 0;
        }
        let directories = command.directories();
        let result = packet.write_with(command, id.base, sequence, out, private, enter);
        // begin writes the next candidate before checking room. A short
        // continuation can still be followed by a flush of the prefix.
        if result.is_ok() || (offset != 0 && result == Err(Error::Full)) {
            batch.sequence = get32(private, 0x39c);
        }
        // Keep the entry produced by this invocation. Do not infer
        // executable bytes from untrusted gaps in the private table.
        // All previous entries were checked against our retained copy.
        let (n, entry) = result?;
        let end = offset + n as u32;
        let index = batch.count;
        batch.count = 0;
        if index >= DESCRIPTORS
            || get32(private, 0xf0) as usize != index + 1
            || get64(private, TABLE + 8 * index) != entry
            || (entry & MASK) < id.base + u64::from(offset)
            || builder::span_end(entry, id.base) != Some(u64::from(end))
        {
            return Err(Error::Invalid);
        }
        batch.gp[index] = entry;
        batch.directories |= directories;
        let count = index + 1;
        batch.id = id;
        batch.cpu_origin = origin;
        batch.last_bytes = n as u32;
        batch.member = packet.engine.member;
        batch.device = packet.device;
        batch.size = end;
        batch.count = count;
        Ok(n)
    }

    #[inline(never)]
    pub fn take_snapshot(
        &mut self,
        id: Identity,
        size: u32,
        private_used: u32,
        out: &mut [u64; DESCRIPTORS],
    ) -> Result<(usize, completion::Snapshot), Error> {
        if private_used != 0 && (private_used as usize) != PRIVATE_SIZE {
            return Err(Error::Invalid);
        }
        // SubmitCommandVirtual carries the slice start, not necessarily
        // the allocation base. VidMm may flush between two appends without
        // retiring the buffer (dxgmms2 1400b5865..899, 1400b5a11..ac6).
        let b = self
            .batches
            .iter_mut()
            .find(|b| b.count != 0 && b.id.context == id.context && b.id.private == id.private)
            .ok_or(Error::Invalid)?;
        let start = id.base;
        let end = start.checked_add(u64::from(size)).ok_or(Error::Invalid)?;
        if size == 0 || start < b.id.base || end > b.id.base + u64::from(b.size) {
            return Err(Error::Invalid);
        }
        // The mapping contains both data and instructions. 14199a330
        // places table data BEFORE a physical copy. The end of the
        // previous operation (including any page pad) sets the next
        // build boundary, even if its descriptor starts much later.
        let entries = &b.gp[..b.count];
        let core::ops::Range {
            start: first,
            end: last,
        } = absolute_range(entries, start, end);
        let boundary = |i: usize| -> Option<u64> {
            if i == 0 {
                return Some(b.id.base);
            }
            let bytes = builder::span_end(entries[i - 1], b.id.base)?;
            b.id.base.checked_add(bytes)
        };
        if first == last || boundary(first) != Some(start) || boundary(last) != Some(end) {
            return Err(Error::Invalid);
        }
        let n = last - first;
        if (first..last).any(|i| b.submitted[i / 64] & (1u64 << (i % 64)) != 0) {
            return Err(Error::Invalid);
        }
        let directories = b.directories;
        out[..n].copy_from_slice(&entries[first..last]);
        for i in first..last {
            b.submitted[i / 64] |= 1u64 << (i % 64);
        }
        if directories != 0
            && b.submitted
                .iter()
                .map(|v| v.count_ones() as usize)
                .sum::<usize>()
                == b.count
        {
            b.directories = 0;
        }
        Ok((
            n,
            completion::Snapshot {
                directories,
                sequence: b.sequence,
                callback: true,
            },
        ))
    }

    pub fn directories(&self) -> u64 {
        self.batches
            .iter()
            .filter(|b| b.count != 0)
            .fold(0, |mask, batch| mask | batch.directories)
    }

    pub fn discard_context(&mut self, context: usize) {
        for b in &mut self.batches {
            if b.id.context == context {
                b.count = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(cursor: usize, offset: u32) -> Packet {
        Packet {
            cursor,
            offset,
            device: 7,
            capacity: DMA_SIZE - offset,
            engine: builder::Engine {
                member: 0,
                virtual_context: false,
                paging_flags: 0x10000,
                wide_signal: true,
            },
        }
    }
    // These fixtures use a page-aligned synthetic CPU allocation. The
    // live callback obtains the cumulative offset from VidMm.
    fn build(
        command: Command,
        cursor: usize,
        base: u64,
        out: &mut [u32],
        p: &mut [u8],
    ) -> Result<usize, Error> {
        let offset = if cursor & 4095 == 0 {
            0
        } else {
            let n = get32(p, 0xf0) as usize;
            builder::span_end(get64(p, TABLE + 8 * (n - 1)), base).unwrap() as u32
        };
        packet(cursor, offset).write(command, base, &mut 0, out, p)
    }

    impl<const N: usize> Batches<N> {
        fn take(
            &mut self,
            id: Identity,
            size: u32,
            private_used: u32,
            out: &mut [u64; DESCRIPTORS],
        ) -> Result<usize, Error> {
            self.take_snapshot(id, size, private_used, out)
                .map(|(n, _)| n)
        }

        fn append(
            &mut self,
            id: Identity,
            offset: u32,
            command: Command,
            cursor: usize,
            out: &mut [u32],
            p: &mut [u8],
        ) -> Result<usize, Error> {
            self.issue(id, &mut packet(cursor, offset), Some(command), out, p)
        }
    }

    const FILL: Command = Command::Fill {
        format: fill::Format::RAW32,
        dst: 0x1_0040_0000,
        bytes: 4096,
        pattern: 0,
    };
    const COPY: Command = Command::Transfer {
        src: 0x1_0001_0000,
        dst: 0x2_0002_0000,
        bytes: 8192,
        direction: 0,
    };
    const FENCE: Command = Command::Signal {
        dst: 0x3_0000_8000,
        value: 0x4_0000_0042,
    };
    #[test]
    fn zero_build_va_is_relocated_at_submit() {
        let mut p = [0x55; PRIVATE_SIZE];
        let mut w = [0x1234_5678; 512];
        let mut gp = [0; DESCRIPTORS];
        let n = build(FILL, 0x5000, 0, &mut w, &mut p).unwrap();
        assert_eq!(n, 84);
        assert_eq!(
            &w[..21],
            &[
                0x20048100, 1, 0x400000, 1, 0x400000, 0x200381c0, 0, 0, 0x30004, 0x20048100, 1,
                0x400000, 1, 0x400000, 0x20048104, 4096, 4096, 1024, 1, 0x200180c0, 0x04000586
            ]
        );
        assert_eq!(get64(&p, TABLE), 21 << 42);
        assert_eq!(build(COPY, 0x5054, 0, &mut w[21..], &mut p), Ok(44));
        assert_eq!(
            &w[21..32],
            &[
                0x20088100, 1, 0x10000, 2, 0x20000, 0xfffff000, 0xfffff000, 8192, 1, 0x200180c0,
                0x4000186
            ]
        );
        assert_eq!(build(FENCE, 0x5080, 0, &mut w[32..], &mut p), Ok(28));
        assert_eq!(
            &w[32..39],
            &[0x20048090, 3, 0x8000, 0x42, 4, 0x200180c0, 0x0800004c]
        );
        assert_eq!(w[39], 0x12345678);
        assert_eq!(resolve(&p, 0x2_0004_0000, 156, &mut gp), Ok(3));
        assert_eq!(
            &gp[..3],
            &[
                (21 << 42) | 0x2_0004_0000,
                (11 << 42) | 0x2_0004_0054,
                (7 << 42) | 0x2_0004_0080
            ]
        );
        assert_eq!(resolve(&p, 0, 156, &mut gp), Err(Error::Invalid));
        assert_eq!(resolve(&p, 0x10000, 152, &mut gp), Err(Error::Invalid));
        p[0] = 2;
        assert_eq!(resolve(&p, 0x10000, 156, &mut gp), Err(Error::Invalid));
        p[0] = 0;
        p[TABLE + 8] ^= 4;
        assert_eq!(resolve(&p, 0x10000, 156, &mut gp), Err(Error::Invalid));
    }

    #[test]
    fn no_partial_publication_on_full_or_invalid() {
        let mut w = [42; 300];
        let mut p = [17; PRIVATE_SIZE];
        for (op, threshold) in [(FILL, 256), (COPY, 36), (FENCE, 10)] {
            assert_eq!(
                build(op, 4096, 0, &mut w[..threshold], &mut p),
                Err(Error::Full)
            );
        }
        assert_eq!(
            build(FILL, 4096, 0, &mut w, &mut p[..PRIVATE_SIZE - 1]),
            Err(Error::Invalid)
        );
        assert_eq!(
            build(
                Command::Transfer {
                    src: 4096,
                    dst: 8192,
                    bytes: 4,
                    direction: 3
                },
                4096,
                0,
                &mut w,
                &mut p
            ),
            Err(Error::Invalid)
        );
        assert_eq!(
            build(
                Command::Fill {
                    format: fill::Format::RAW32,
                    dst: u64::MAX - 3,
                    bytes: 4,
                    pattern: 0
                },
                4096,
                0,
                &mut w,
                &mut p
            ),
            Err(Error::Invalid)
        );
        // Even unsuccessful first calls run the private initializer.
        assert_eq!(get32(&p, 0xf0), 0);
        assert_eq!(get32(&p, 4), 0);
        assert_eq!(get32(&p, 0x39c), 1);
        assert_eq!(get32(&p, 0x388), 0);
        assert_eq!(w, [42; 300]);
        for i in 0..DESCRIPTORS {
            assert_eq!(build(FENCE, 4096 + i * 28, 0, &mut w, &mut p), Ok(28));
        }
        assert_eq!(
            build(FILL, 4096 + DESCRIPTORS * 28, 0, &mut w, &mut p),
            Err(Error::Full)
        );
        assert_eq!(get32(&p, 0xf0), DESCRIPTORS as u32);
    }

    #[test]
    fn private_addresses_and_padding_are_bounded() {
        let mut gp = [0; DESCRIPTORS];
        let mut p = [0; PRIVATE_SIZE];
        let mut w = [42; 300];
        let base = 0x80000;
        build(FILL, 4096, base, &mut w, &mut p).unwrap();
        assert_eq!(resolve(&p, base, 84, &mut gp), Ok(1));
        assert_eq!(gp[0], base | (21 << 42));
        assert_eq!(resolve(&p, base + 4096, 84, &mut gp), Err(Error::Invalid));
        // 43 fills, 11 copies = 4096 bytes. Padding is outside the GP spans.
        let mut cursor = 84;
        for i in 1..54 {
            cursor += build(
                if i < 43 { FILL } else { COPY },
                4096 + cursor,
                base,
                &mut w,
                &mut p,
            )
            .unwrap();
        }
        assert_eq!(cursor, 4104);
        assert_eq!(&w[11..13], &[0, 0]);
        assert_eq!(resolve(&p, base, cursor as u32, &mut gp), Ok(54));
    }

    #[test]
    fn full_row_and_tail_cross_the_high_dword() {
        let mut p = [0; PRIVATE_SIZE];
        let mut w = [42; 300];
        let cmd = Command::Fill {
            format: fill::Format::RAW32,
            dst: 0x2_0000,
            bytes: STRIDE + 4096,
            pattern: 0,
        };
        assert_eq!(build(cmd, 4096, 0, &mut w, &mut p), Ok(112));
        assert_eq!(w[15], 0x04000786);
        assert_eq!(&w[16..21], &[0x20048100, 1, 0x1f000, 1, 0x1f000]);
        assert_eq!(w[27], 0x04000586);
    }
    fn empty<const N: usize>() -> Batches<N> {
        Batches::default()
    }
    #[test]
    fn paging_private_cursor_is_not_a_capacity() {
        let mut batches = empty::<2>();
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x180000,
        };
        let mut w = [0; 512];
        let mut p = [0; PRIVATE_SIZE];
        let mut gp = [0; DESCRIPTORS];
        let missing = Identity { base: 0, ..id };
        // 2453 KD 0x119. Missing base fails before any cursor advancement.
        assert_eq!(
            batches.append(missing, 0, FILL, 4096, &mut w, &mut p),
            Err(Error::Invalid)
        );
        assert_eq!(batches.take(missing, 84, 0, &mut gp), Err(Error::Invalid));
        assert_eq!(batches.append(id, 0, FILL, 4096, &mut w, &mut p), Ok(84));
        assert_eq!(batches.take(id, 84, 4, &mut gp), Err(Error::Invalid));
        assert_eq!(batches.take(id, 80, 0, &mut gp), Err(Error::Invalid));
        for other in [
            Identity { context: 3, ..id },
            Identity { base: 4096, ..id },
            Identity { private: 4, ..id },
        ] {
            assert_eq!(batches.take(other, 84, 0, &mut gp), Err(Error::Invalid));
        }
        p.fill(0xcc);
        assert_eq!(batches.take(id, 84, 0, &mut gp), Ok(1));
        assert_eq!(gp[0], id.base | (21 << 42));
        assert_eq!(batches.take(id, 84, 0, &mut gp), Err(Error::Invalid));
    }

    #[test]
    fn fixed_batches_preserve_ranges_and_drop_cancelled_work() {
        let mut batches = empty::<1>();
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x180000,
        };
        let mut w = [0; 512];
        let mut p = [0; PRIVATE_SIZE];
        let mut gp = [0; DESCRIPTORS];
        assert_eq!(batches.append(id, 0, FILL, 4096, &mut w, &mut p), Ok(84));
        assert_eq!(
            batches.append(id, 80, COPY, 4176, &mut w, &mut p),
            Err(Error::Invalid)
        );
        assert_eq!(batches.append(id, 84, COPY, 4180, &mut w, &mut p), Ok(44));
        let other = Identity { private: 3, ..id };
        assert_eq!(
            batches.append(other, 0, FILL, 4096, &mut w, &mut p),
            Err(Error::Full)
        );
        assert_eq!(batches.take(id, 128, 0, &mut gp), Ok(2));
        assert_eq!(gp[..2], [id.base | (21 << 42), (id.base + 84) | (11 << 42)]);
        assert_eq!(batches.append(id, 0, FILL, 4096, &mut w, &mut p), Ok(84));
        assert_eq!(batches.append(id, 0, COPY, 4096, &mut w, &mut p), Ok(44));
        assert_eq!(batches.take(id, 84, 0, &mut gp), Err(Error::Invalid));
        batches.discard_context(id.context);
        assert_eq!(batches.take(id, 44, 0, &mut gp), Err(Error::Invalid));
        assert_eq!(batches.append(other, 0, FILL, 4096, &mut w, &mut p), Ok(84));
    }
    #[test]
    fn two_fills_across_a_partial_flush_replay_both_2456_dumps() {
        for submit_first in [true, false] {
            let mut b = empty::<1>();
            let id = Identity {
                context: 1,
                private: 2,
                base: 0x420000,
            };
            let mut p = [0; PRIVATE_SIZE];
            let mut gp = [0; DESCRIPTORS];
            let mut w = [0; 512];
            let fill = Command::Fill {
                format: fill::Format::RAW32,
                dst: 0x440000,
                bytes: 0x100000,
                pattern: 0,
            };
            assert_eq!(b.append(id, 0, fill, 0x10000, &mut w, &mut p), Ok(84));
            if submit_first {
                assert_eq!(b.take(id, 84, 0, &mut gp), Ok(1));
            }
            let next = Identity {
                base: id.base + 84,
                ..id
            };
            assert_eq!(
                b.append(id, 84, fill, 0x10054, &mut w[21..], &mut p),
                Ok(84)
            );
            if !submit_first {
                assert_eq!(b.take(id, 84, 0, &mut gp), Ok(1));
            }
            assert_eq!(gp[0], id.base | (21 << 42));
            assert_eq!(b.take(id, 168, 0, &mut gp), Err(Error::Invalid));
            assert_eq!(b.take(next, 84, 0, &mut gp), Ok(1));
            assert_eq!(gp[0], next.base | (21 << 42));
            assert_eq!(b.take(next, 84, 0, &mut gp), Err(Error::Invalid));
        }
    }

    #[test]
    fn disjoint_slices_preserve_padding_and_exact_full_capacity() {
        let mut b = empty::<1>();
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x420000,
        };
        let mut p = [0; PRIVATE_SIZE];
        let mut gp = [0; DESCRIPTORS];
        let mut w = [0; 512];
        let mut offset = 0;
        for i in 0..64 {
            let cmd = if i < 43 { FILL } else { COPY };
            let step = b
                .append(id, offset, cmd, 4096 + offset as usize, &mut w, &mut p)
                .unwrap();
            offset += step as u32;
            if i == 53 {
                assert_eq!(offset, 4104);
            }
        }
        assert_eq!(b.take(id, 4096, 0, &mut gp), Err(Error::Invalid));
        assert_eq!(
            b.take(
                Identity {
                    base: id.base + 4096,
                    ..id
                },
                8,
                0,
                &mut gp
            ),
            Err(Error::Invalid)
        );
        assert_eq!(
            b.take(
                Identity {
                    base: id.base + 4104,
                    ..id
                },
                440,
                0,
                &mut gp
            ),
            Ok(10)
        );
        assert_eq!(b.take(id, 4104, 0, &mut gp), Ok(54));
        assert_eq!(gp[53], (id.base + 4052) | (11 << 42));
        for i in 0..384 {
            b.append(id, i * 84, FILL, 4096 + i as usize * 84, &mut w, &mut p)
                .unwrap();
        }
        assert_eq!(
            b.append(id, 384 * 84, FILL, 4096 + 384 * 84, &mut w, &mut p),
            Err(Error::Full)
        );
        assert_eq!(b.take(id, 384 * 84, 0, &mut gp), Ok(384));
    }
    #[test]
    fn continuation_requires_the_same_origin_and_device_and_preserves_the_prefix() {
        let mut b = empty::<1>();
        let mut p = [0; PRIVATE_SIZE];
        let mut dma = [0; 300];
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x400000,
        };
        let mut first = packet(0x3000, 0);
        b.issue(id, &mut first, Some(FILL), &mut dma, &mut p)
            .unwrap();
        let mut next = packet(0x3054, 84);
        b.issue(id, &mut next, Some(FENCE), &mut dma, &mut p)
            .unwrap();
        assert_eq!(get32(&p, 4), 28);
        let prefix = p;
        for reason in 0..4 {
            let mut bad = packet(0x3070, 112);
            match reason {
                0 => bad.cursor += 4096,
                1 => bad.device += 1,
                2 => p[TABLE] ^= 4,
                _ => p[4] ^= 4,
            }
            let before = p;
            let prev = dma;
            assert_eq!(
                b.issue(id, &mut bad, Some(COPY), &mut dma, &mut p),
                Err(Error::Invalid)
            );
            assert_eq!(p, before);
            assert_eq!(dma, prev);
            assert_eq!(b.progress.issued[0], 2);
            p = prefix;
        }
        let mut gp = [0; DESCRIPTORS];
        assert_eq!(b.take(id, 112, 0, &mut gp), Ok(2));
        assert_eq!(gp[..2], [id.base | (21 << 42), (id.base + 84) | (7 << 42)]);
    }

    #[test]
    fn empty_operations_refresh_the_header_and_leave_the_member_sequence_unissued() {
        let mut b = empty::<2>();
        let mut p = [0; PRIVATE_SIZE];
        let mut dma = [0; 300];
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x400000,
        };
        let mut first = packet(0x3000, 0);
        first.engine.member = 3;
        b.issue(id, &mut first, Some(FENCE), &mut dma, &mut p)
            .unwrap();
        let mut next = packet(0x301c, 28);
        next.engine.member = 3;
        assert_eq!(b.issue(id, &mut next, None, &mut [], &mut p), Ok(0));
        assert_eq!(
            (get32(&p, 4), get32(&p, 0x39c), get32(&p, 0x388)),
            (28, 2, 0)
        );
        assert_eq!(b.progress.issued, [0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(b.issue(id, &mut next, Some(FILL), &mut dma, &mut p), Ok(84));
        assert_eq!(b.progress.issued, [0, 0, 0, 2, 0, 0, 0, 0]);
        let mut fresh = packet(0x3000, 0);
        assert_eq!(b.issue(id, &mut fresh, None, &mut [], &mut p), Ok(0));
        assert_eq!((get32(&p, 4), get32(&p, 0x39c), get32(&p, 0xf0)), (0, 1, 0));
        let mut gp = [0; DESCRIPTORS];
        assert_eq!(b.take(id, 112, 0, &mut gp), Err(Error::Invalid));
    }

    #[test]
    fn snapshot_captures_the_last_header_even_when_only_a_prefix_fits() {
        for next_command in [None, Some(FILL)] {
            let mut b = empty::<1>();
            let id = Identity {
                context: 1,
                private: 2,
                base: 0x400000,
            };
            let mut p = [0; PRIVATE_SIZE];
            let mut dma = [0; 512];
            assert_eq!(b.append(id, 0, FENCE, 0x3000, &mut dma, &mut p), Ok(28));
            let mut next = packet(0x301c, 28);
            let rc = b.issue(id, &mut next, next_command, &mut [], &mut p);
            assert_eq!(
                rc,
                if next_command.is_none() {
                    Ok(0)
                } else {
                    Err(Error::Full)
                }
            );
            assert_eq!(b.progress.issued[0], 1);
            assert_eq!(get32(&p, 0x39c), 2);
            let mut gp = [0; DESCRIPTORS];
            p.fill(0xba);
            assert_eq!(
                b.take_snapshot(id, 28, 0, &mut gp),
                Ok((
                    1,
                    completion::Snapshot {
                        directories: 0,
                        sequence: 2,
                        callback: true
                    }
                ))
            );
        }
    }

    #[test]
    fn staged_paging_data_is_not_a_descriptor() {
        // 621.01 physical table copy, flush, fill. One recorded 364B
        // request started 128 bytes before the first executable method.
        let mut batches = empty::<1>();
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x400000,
        };
        let batch = &mut batches.batches[0];
        batch.id = id;
        batch.size = 364;
        batch.count = 3;
        let entries = [
            (64u64 << 40) | (id.base + 128),
            (88u64 << 40) | (id.base + 192),
            (84u64 << 40) | (id.base + 280),
        ];
        batch.gp[..3].copy_from_slice(&entries);
        let mut slots = [0; DESCRIPTORS];
        assert_eq!(batches.take(id, 364, 0, &mut slots), Ok(3));
        assert_eq!(slots[..3], entries);
    }

    #[test]
    fn retained_boundaries_include_interleaved_sources_and_page_padding() {
        let id = Identity {
            context: 1,
            private: 2,
            base: 0x400000,
        };
        let mut batches = empty::<1>();
        let b = &mut batches.batches[0];
        b.id = id;
        // 128 bytes data, 64 copy, 3840 data, 64 copy ending at page
        // boundary, 8 pad, 8 data, 64 copy and 88 flush.
        b.size = 4264;
        b.count = 4;
        let records = [
            (64u64 << 40) | (id.base + 128),
            (64u64 << 40) | (id.base + 4032),
            (64u64 << 40) | (id.base + 4112),
            (88u64 << 40) | (id.base + 4176),
        ];
        b.gp[..4].copy_from_slice(&records);
        let mut slots = [0; DESCRIPTORS];
        assert_eq!(
            absolute_range(&records, id.base + 192, id.base + 4040),
            1..2
        );
        assert_eq!(
            absolute_range(&records, id.base + 192, id.base + 4032),
            1..1
        );
        // Owned submissions must include complete operations. Neither
        // a payload-only nor a partial copy can consume a record.
        for (offset, size) in [
            (0, 128),
            (128, 64),
            (0, 188),
            (192, 3904),
            (4096, 168),
            (4104, 4),
        ] {
            assert_eq!(
                batches.take(
                    Identity {
                        base: id.base + offset,
                        ..id
                    },
                    size,
                    0,
                    &mut slots
                ),
                Err(Error::Invalid)
            );
        }
        assert_eq!(slots, [0; DESCRIPTORS]);
        for (offset, size, expected) in [
            (0, 192, &records[..1]),
            (192, 3912, &records[1..2]),
            (4104, 160, &records[2..]),
        ] {
            let sub = Identity {
                base: id.base + offset,
                ..id
            };
            assert_eq!(batches.take(sub, size, 0, &mut slots), Ok(expected.len()));
            assert_eq!(&slots[..expected.len()], expected);
            assert_eq!(batches.take(sub, size, 0, &mut slots), Err(Error::Invalid));
        }
    }
}
