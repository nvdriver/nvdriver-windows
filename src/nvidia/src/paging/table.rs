//! Ordinary GB202 page-table DMA and ordered invalidation. This module
//! consumes resolved addresses. It cannot create an RM address space,
//! pin memory, or infer a physical address from a Windows root pointer.

use super::{
    builder::{Operation, Packet, Room, Span},
    Batches, Error, Identity,
};
use crate::mmu::update::{Entry, Level, Placement, Policy, Segment, Tables, Update, Written};

/// Per-member result of the implicit VA-space query at 14191f7e2.
/// The RM allocation has to outlive all commands referencing the root.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Root {
    pub address: u64,
    pub aperture: u32,
}

/// The channel's command-buffer tracking header, independent of the
/// scheduler ticket, Windows fence, and semaphore table. Access must
/// be serialized with other producers on this channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tracking {
    pub base: u64,
    pub rows: u32,
    pub next: u32,
}

/// 141995cc0, ordinary branch. Caller has already excluded the
/// service-mediated path and verified the selected member and context.
pub struct Flush<'a> {
    /// Adapter +45a8 and capabilities 66 and 69.
    pub generation: u32,
    pub extended: bool,
    pub invalidate_flag: bool,
    /// None selects the global invalidate when capability 80 is clear.
    /// A missing query result must be handled by the caller.
    pub root: Option<Root>,
    pub start: u64,
    pub end: u64,
    pub channel: &'a mut Tracking,
}

/// Resolved by the WDDM state under the producer lock. Keep the slot
/// references out of the wire representation.
pub struct ChannelFlush<'a> {
    pub(crate) directories: u64,
    pub(crate) flush: Flush<'a>,
}

impl Operation for ChannelFlush<'_> {
    fn directories(&self) -> u64 {
        self.directories
    }

    fn emit(self, room: Room, out: &mut [u32]) -> Result<Span, Error> {
        self.flush.emit(room, out)
    }
}

impl Tracking {
    pub(crate) fn target(&self) -> Result<u64, Error> {
        if self.base != 0 && self.rows > 3 {
            self.base.checked_add(0x60).ok_or(Error::Invalid)
        } else {
            Ok(0)
        }
    }

    /// Shared by invalidation and allocation synchronization. The
    /// caller reserves room for the entire command before entering.
    pub(super) fn prefix(
        &mut self,
        generation: u32,
        extended: bool,
        out: &mut [u32],
    ) -> Result<usize, Error> {
        // 140e1ea30 sets bit three at 190h. Bit two starts at 1a0h,
        // so the legacy helper cannot see bit two without bit three.
        let prefix = if generation < 0x190 {
            out[..2].copy_from_slice(&[0x2001_8014, 0]);
            2
        } else {
            // 140e1f120. Increment before writing the release/acquire.
            let address = self.target()?;
            let t = self.next;
            self.next = t.wrapping_add(1);
            let (hi, lo) = ((address >> 32) as u32, address as u32);
            out[..6].copy_from_slice(&[0x2003_8090, hi, lo, t, 0x2001_80c0, 0x0c]);
            if extended {
                out[6..12].copy_from_slice(&[0x2005_8017, lo, hi, t, 0, 0]);
                12
            } else {
                out[6..11].copy_from_slice(&[0x2004_8004, hi, lo, t, 1]);
                11
            }
        };
        Ok(prefix)
    }
}

impl Operation for Flush<'_> {
    fn emit(self, _: Room, out: &mut [u32]) -> Result<Span, Error> {
        if out.len() <= 40 {
            return Err(Error::Full);
        }
        let prefix = self.channel.prefix(self.generation, self.extended, out)?;
        // 141996e70. The order uses the truncated DWORD of the page
        // count. There is no inclusive +1 or power-of-two round-up.
        let mut req = [0, 0, 0x281, 0x4800_0000];
        if let Some(root) = self.root.filter(|r| r.address != 0) {
            let pages = (self.end.wrapping_sub(self.start) >> 12) as u32;
            req = [
                (self.start as u32 & 0xffff_f000) | pages.max(1).ilog2(),
                (self.start >> 32) as u32,
                (root.address as u32 & 0xffff_f000) | ((root.aperture & 3) << 10) | 0x280,
                0x4800_0000 | ((root.address >> 32) as u32 & 0x07ff_ffff),
            ];
        }
        req[2] |= u32::from(self.invalidate_flag) << 5;
        out[prefix..prefix + 10].copy_from_slice(&[
            0x2004_800a,
            req[0],
            req[1],
            req[2],
            req[3],
            0x2004_800a,
            0,
            0,
            0,
            0x8000_0000,
        ]);
        Ok(Span {
            data_words: 0,
            method_words: prefix + 10,
        })
    }
}

/// Physical update on a pinned single-member mapping with no secondary
/// allocation or auxiliary metadata pass. The caller resolves the table
/// base (including segment displacement), placement, and source backing.
pub struct Physical<'a, T> {
    pub table: u64,
    pub request: Update,
    pub policy: Policy,
    pub allocation: Option<Placement>,
    pub source: &'a mut T,
}

/// A short update can consume DMA and advance progress. The caller must
/// publish the new cursor and progress even when returning C01E0001h.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub struct Step {
    pub bytes: usize,
    pub written: Written,
    pub more: bool,
}

/// Staging reads the WDK entry arrays but writes only into the DMA
/// buffer. It never needs a CPU mapping of the destination page table.
pub trait Source {
    fn entry(&self, secondary: bool, index: u32) -> Entry;
    fn resolve(&self, id: u32) -> Segment;
    fn record(&mut self, address: u64, bytes: u64);
}

impl<T: Tables> Source for T {
    fn entry(&self, secondary: bool, index: u32) -> Entry {
        self.source(secondary, index)
    }
    fn resolve(&self, id: u32) -> Segment {
        self.segment(id)
    }
    fn record(&mut self, address: u64, bytes: u64) {
        self.track(address, bytes)
    }
}

struct Staging<'a, T> {
    source: &'a mut T,
    data: &'a mut [u32],
    first_word: usize,
}

impl<T: Source> Tables for Staging<'_, T> {
    fn source(&self, secondary: bool, index: u32) -> Entry {
        self.source.entry(secondary, index)
    }
    fn segment(&self, id: u32) -> Segment {
        self.source.resolve(id)
    }
    fn store(&mut self, word: usize, value: u64) {
        let i = (word - self.first_word) * 2;
        self.data[i] = value as u32;
        self.data[i + 1] = (value >> 32) as u32;
    }
    fn load(&self, word: usize) -> u64 {
        let i = (word - self.first_word) * 2;
        u64::from(self.data[i]) | (u64::from(self.data[i + 1]) << 32)
    }
    fn track(&mut self, address: u64, bytes: u64) {
        self.source.record(address, bytes)
    }
}

struct Slice<'a, T> {
    args: Physical<'a, T>,
    written: &'a mut Written,
}

impl<T: Source> Operation for Slice<'_, T> {
    fn emit(self, room: Room, out: &mut [u32]) -> Result<Span, Error> {
        let Physical {
            table,
            request,
            policy,
            allocation,
            source,
        } = self.args;
        // 14199dc30, 1419a29f0. Each entry is a QWORD, pair or bank
        // of sixteen pairs. Reserve the 512 DWORD margin even for fills.
        let width = match request.level {
            Level::Middle if policy.expanded => 64,
            Level::Middle => 4,
            _ => 2,
        };
        if room.descriptors <= 3 || out.len() <= 512 + width {
            return Err(Error::Full);
        }
        let start = request
            .start
            .checked_add(request.progress)
            .ok_or(Error::Invalid)?;
        request
            .start
            .checked_add(request.count)
            .ok_or(Error::Invalid)?;
        let stride = 4 * width as u32;
        let dst = table
            .checked_add(u64::from(start.wrapping_mul(stride)))
            .ok_or(Error::Invalid)?;
        // 14199e049..082. Only repeated L0 constants bypass staging.
        // 1419a66f0 and the 140e9fc78 table give 0/8 for zero mappings.
        let fill = if request.level == Level::Leaf && request.flags & 1 != 0 {
            let bits = source.entry(false, 0).flags;
            if bits & 1 == 0 {
                Some(0)
            } else if bits & 2 != 0 {
                Some(if request.flags & 8 != 0 { 0 } else { 8 })
            } else {
                None
            }
        } else {
            None
        };
        let remaining = request.count - request.progress;
        let count = if fill.is_some() {
            remaining
        } else {
            remaining.min(((out.len() - 512) / width) as u32)
        };
        let bytes = count.checked_mul(stride).ok_or(Error::Invalid)?;
        dst.checked_add(u64::from(bytes)).ok_or(Error::Invalid)?;
        // 14199e19b / 1419a2e3c. The physical table interval is
        // tracked even for a constant fill with no staged words.
        source.record(dst, u64::from(bytes));
        let data_words = if fill.is_some() {
            0
        } else {
            count as usize * width
        };
        let progress = request.progress + count;
        if fill.is_some() {
            self.written.progress = progress
        } else {
            // Keep source indices absolute while rebasing only destination
            // accesses into this slice of the DMA allocation.
            let first_word = start as usize * (width / 2);
            let mut stage = Staging {
                source,
                data: &mut out[..data_words],
                first_word,
            };
            *self.written = Update {
                count: progress,
                ..request
            }
            .write(&mut stage, first_word + data_words / 2, policy, allocation)
            .map_err(|_| Error::Invalid)?;
        }
        // 14199a330. Source data precedes the executable interval.
        // The physical update callers select aperture zero.
        let packet = &mut out[data_words..data_words + 16];
        packet[..3].copy_from_slice(&[0x2002_8098, 0, 0]);
        let (at, length, launch) = if let Some(lo) = fill {
            packet[3..7].copy_from_slice(&[0x2003_81c0, lo, 0, 0x0113_0054]);
            (7, bytes >> 3, 0x2586)
        } else {
            packet[10..14].copy_from_slice(&[
                0x2001_8101,
                room.address as u32,
                0x2001_8100,
                (room.address >> 32) as u32,
            ]);
            (3, bytes, 0x2186)
        };
        packet[at..at + 7].copy_from_slice(&[
            0x2006_8102,
            (dst >> 32) as u32,
            dst as u32,
            0xffff_f000,
            0xffff_f000,
            length,
            1,
        ]);
        packet[14..].copy_from_slice(&[0x2001_80c0, launch]);
        Ok(Span {
            data_words,
            method_words: 16,
        })
    }
}

impl<const N: usize> Batches<N> {
    pub fn flush_channel(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        flush: ChannelFlush<'_>,
        out: &mut [u32],
        private: &mut [u8],
    ) -> Result<usize, Error> {
        self.build(id, packet, Some(flush), out, private, || {})
    }

    pub fn flush(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        flush: Flush<'_>,
        out: &mut [u32],
        private: &mut [u8],
    ) -> Result<usize, Error> {
        self.build(id, packet, Some(flush), out, private, || {})
    }

    /// Check the retained prefix under the producer lock, then return
    /// exclusive access to the input packet without borrowing the queue.
    /// VidMm holds these extents through the whole build callback.
    pub fn prepare_table<'a>(
        &self,
        id: Identity,
        packet: &'a mut Packet,
        out: &'a mut [u32],
        private: &'a mut [u8],
    ) -> Result<TableBuffer<'a>, Error> {
        let (_, existing) = self.validate(id, packet, false, private)?;
        let available = existing.is_some() || self.batches.iter().any(|b| b.count == 0);
        let count = packet.count(id.base, private)?;
        Ok(TableBuffer {
            id,
            packet,
            out,
            private,
            available,
            count,
        })
    }

    pub fn stage<T: Source>(
        &mut self,
        id: Identity,
        packet: &mut Packet,
        args: Physical<'_, T>,
        out: &mut [u32],
        private: &mut [u8],
    ) -> Result<Step, Error> {
        self.prepare_table(id, packet, out, private)?
            .encode(args)?
            .commit(self)
    }
}

#[must_use]
pub struct TableBuffer<'a> {
    id: Identity,
    packet: &'a mut Packet,
    out: &'a mut [u32],
    private: &'a mut [u8],
    available: bool,
    count: usize,
}

impl<'a> TableBuffer<'a> {
    /// May fault on Windows source pages. Call at PASSIVE_LEVEL.
    /// The result retains the DMA borrow, never the source or queue.
    #[inline(never)]
    pub fn encode<T: Source>(self, args: Physical<'_, T>) -> Result<EncodedTable<'a>, Error> {
        let mut written = Written {
            progress: args.request.progress,
            association: None,
        };
        let count = args.request.count;
        let span = if written.progress >= count {
            None
        } else {
            if self.id.base == 0 {
                return Err(Error::Invalid);
            }
            if !self.available {
                return Err(Error::Full);
            }
            let (room, len) = self.packet.room(
                self.id.base,
                self.packet.available(self.count, false),
                self.out.len(),
            );
            let slice = Slice {
                args,
                written: &mut written,
            };
            // Preserve a short-buffer result until commit. The private
            // candidate changes even when no command could be written.
            Some(Encoded(slice.emit(room, &mut self.out[..len])))
        };
        Ok(EncodedTable {
            buffer: self,
            span,
            written,
            count,
        })
    }
}

// Only a TableBuffer may construct this operation. The exclusive borrow
// prevents a change of base, capacity, entry count, or encoded contents.
struct Encoded(Result<Span, Error>);
impl Operation for Encoded {
    fn emit(self, _: Room, _: &mut [u32]) -> Result<Span, Error> {
        self.0
    }
}

#[must_use]
pub struct EncodedTable<'a> {
    buffer: TableBuffer<'a>,
    span: Option<Encoded>,
    written: Written,
    count: u32,
}
impl EncodedTable<'_> {
    /// Back under the producer lock. Revalidate the complete private
    /// prefix and publish the executable methods and cursor together.
    pub fn commit<const N: usize>(self, queues: &mut Batches<N>) -> Result<Step, Error> {
        let TableBuffer {
            id,
            packet,
            out,
            private,
            ..
        } = self.buffer;
        let bytes = queues.build(id, packet, self.span, out, private, || {})?;
        Ok(Step {
            bytes,
            written: self.written,
            more: self.written.progress < self.count,
        })
    }
}
