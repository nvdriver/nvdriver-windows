//! One 621.01 BuildPagingBuffer invocation. The DMA allocation can
//! survive several invocations and partial submissions. VidMm supplies
//! the write offset again on each call (dxgmms2 1400be568).

use super::{
    encode, get32, get64, Command, Error, DESCRIPTORS, DMA_SIZE, MASK, PRIVATE_SIZE, TABLE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine {
    /// X.V38 indexes the physical member, independently of the node.
    pub member: u32,
    /// X+70 from the context factory.
    pub virtual_context: bool,
    /// Descriptor +4 of T[T+3058], independent of X+80.
    pub paging_flags: u32,
    /// C90, passed to the command writer by 140e1eafd.
    pub wide_signal: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub cursor: usize,
    pub device: usize,
    pub offset: u32,
    pub capacity: u32,
    pub engine: Engine,
}

fn set(p: &mut [u8], at: usize, value: u32) {
    p[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Stock packs 22 bits of DWORD length after the 40-bit address
/// and two control bits. Padding belongs to the DMA span only.
pub(super) fn span_end(descriptor: u64, base: u64) -> Option<u64> {
    let offset = (descriptor & MASK).checked_sub(base)?;
    let bytes = (descriptor >> 42) * 4;
    if bytes == 0 || descriptor & (3 << 40) != 0 {
        return None;
    }
    let end = offset + bytes;
    Some(end + if end & 4095 == 0 { 8 } else { 0 })
}

/// Only trusted builders in this module can describe non-executable
/// leading data. The external contiguous-table decoder stays strict.
pub(super) trait Operation {
    /// External PDB slots referenced by this command. Only an installed
    /// directory selected for the target process can supply a dependency.
    fn directories(&self) -> u64 {
        0
    }

    fn signal(&self) -> bool {
        false
    }
    fn emit(self, room: Room, out: &mut [u32]) -> Result<Span, Error>;
}

pub(super) struct Room {
    pub address: u64,
    pub descriptors: usize,
    pub wide_signal: bool,
}

pub(super) struct Span {
    pub data_words: usize,
    pub method_words: usize,
}

impl Operation for Command {
    fn signal(&self) -> bool {
        matches!(self, Command::Signal { .. })
    }
    fn emit(self, room: Room, out: &mut [u32]) -> Result<Span, Error> {
        Ok(Span {
            data_words: 0,
            method_words: encode(self, room.wide_signal, out)?,
        })
    }
}

impl Packet {
    pub(super) fn origin(self) -> Result<usize, Error> {
        self.cursor
            .checked_sub(self.offset as usize)
            .filter(|p| p & 4095 == 0 && (self.offset == 0 || self.offset & 4095 != 0))
            .ok_or(Error::Invalid)
    }

    pub(super) fn count(&self, base: u64, p: &[u8]) -> Result<usize, Error> {
        self.origin()?;
        if self.cursor & 3 != 0
            || self.offset > DMA_SIZE
            || p.len() < PRIVATE_SIZE
            || base & 3 != 0
            || base > MASK + 1 - u64::from(DMA_SIZE)
        {
            return Err(Error::Invalid);
        }
        let count = if self.offset == 0 {
            0
        } else {
            let n = get32(p, 0xf0) as usize;
            if !(1..=DESCRIPTORS).contains(&n)
                || get32(p, 0) != 0
                || get32(p, 0x340) != 0
                || get64(p, 0x38) != base
                || span_end(get64(p, TABLE + 8 * (n - 1)), base) != Some(u64::from(self.offset))
            {
                return Err(Error::Invalid);
            }
            n
        };
        Ok(count)
    }

    /// 141994e80. Refresh the operation and candidate sequence even if
    /// admission later fails or the operation emits no DMA. The table
    /// starts at a fixed offset. The batch owner retains the CPU origin
    /// and device identity outside the byte buffer.
    pub(super) fn begin(
        &self,
        signal: bool,
        base: u64,
        sequence: u32,
        p: &mut [u8],
    ) -> Result<usize, Error> {
        let count = self.count(base, p)?;
        if self.offset == 0 {
            p[..PRIVATE_SIZE].fill(0);
            p[0x38..0x40].copy_from_slice(&base.to_le_bytes());
        }
        let flags = get32(p, 0x388) & !(1 << 14);
        set(p, 0x388, flags | (u32::from(signal) << 14));
        set(p, 0x39c, sequence.wrapping_add(1));
        Ok(count)
    }

    /// Enter and finalize an operation that needs no DMA. Only the
    /// private initialization and sequence candidate are observable.
    pub fn empty(&self, base: u64, sequence: u32, private: &mut [u8]) -> Result<usize, Error> {
        self.begin(false, base, sequence, private)?;
        Ok(0)
    }

    /// 14194b1a0. Only operation 16 may consume the reserved entry.
    pub fn available(self, count: usize, signal: bool) -> usize {
        let reserve = usize::from(!signal && self.engine.paging_flags & 0x0208_0000 != 0);
        (DESCRIPTORS - reserve).saturating_sub(count)
    }

    pub(super) fn room(self, base: u64, descriptors: usize, len: usize) -> (Room, usize) {
        let words = len.min(self.capacity.min(DMA_SIZE - self.offset) as usize / 4);
        (
            Room {
                address: base + u64::from(self.offset),
                descriptors,
                wide_signal: self.engine.wide_signal,
            },
            words,
        )
    }

    /// Write a single ordinary descriptor. On a short buffer the header
    /// changes survive, but the caller retains the original DMA cursor,
    /// available length and manager sequence.
    #[inline(never)]
    pub fn write(
        &mut self,
        command: Command,
        base: u64,
        sequence: &mut u32,
        out: &mut [u32],
        p: &mut [u8],
    ) -> Result<usize, Error> {
        self.write_with(command, base, sequence, out, p, || {})
            .map(|(bytes, _)| bytes)
    }

    #[inline(never)]
    pub(super) fn write_with(
        &mut self,
        command: impl Operation,
        base: u64,
        sequence: &mut u32,
        out: &mut [u32],
        p: &mut [u8],
        enter: impl FnOnce(),
    ) -> Result<(usize, u64), Error> {
        let signal = command.signal();
        let count = self.begin(signal, base, *sequence, p)?;
        enter();
        let descriptors = self.available(count, signal);
        if descriptors == 0 {
            return Err(Error::Full);
        }
        let (info, room) = self.room(base, descriptors, out.len());
        let address = info.address;
        let span = command.emit(info, &mut out[..room])?;
        let n = span
            .data_words
            .checked_add(span.method_words)
            .ok_or(Error::Invalid)?;
        if n > room || span.method_words == 0 {
            return Err(Error::Invalid);
        }
        let padded = (self.offset as usize + 4 * n) & 4095 == 0;
        if padded && room - n < 2 {
            return Err(Error::Full);
        }
        // 14194ab60. GP covers only the methods. Both any staged data
        // and the final page pad contribute to the consumed DMA length.
        let entry = (address + 4 * span.data_words as u64) | ((span.method_words as u64) << 42);
        let slot = TABLE + 8 * count;
        p[slot..slot + 8].copy_from_slice(&entry.to_le_bytes());
        set(p, 0xf0, count as u32 + 1);
        let mut bytes = n * 4;
        if padded {
            out[n..n + 2].fill(0);
            bytes += 8;
        }
        // 141995660. The field at +4 is the latest delta. It cannot
        // determine the beginning of the next request.
        set(p, 4, bytes as u32);
        self.cursor = self.cursor.wrapping_add(bytes);
        *sequence = (*sequence).max(get32(p, 0x39c));
        if self.engine.virtual_context {
            self.capacity -= bytes as u32;
        }
        Ok((bytes, entry))
    }
}
