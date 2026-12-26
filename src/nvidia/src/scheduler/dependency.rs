//! E36A80 and the E59937 indexed dependency transition. Entries hold
//! references into pinned CPU mappings. Reading a progress value when
//! enqueuing would lose updates that occur before the worker runs.
use super::{
    indexed::dispatch::{Coordinates, Private},
    ring::RingError,
    semaphore::Layout,
    SubmissionRecord,
};

pub mod worker;

const LIMIT: usize = 32;

/// Opaque identities in the scheduler's mapping. The target and extra
/// fields depend on the operation. For kind 1 they identify the selected
/// channel and member, independently of the previous submission record.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Entry {
    pub primary: u64,
    pub expected: u32,
    pub early: u64,
    pub gate: u64,
    pub kind: u32,
    pub target: u64,
    pub extra: u64,
}
const _: () = assert!(core::mem::size_of::<Entry>() == 0x38);

/// Per-adapter storage. Initialize in the adapter allocation, outside
/// the submission stack. The caller serializes all accesses.
pub struct Queue {
    entries: [Entry; LIMIT],
    count: usize,
}
impl Queue {
    pub const fn empty() -> Self {
        const EMPTY: Entry = Entry {
            primary: 0,
            expected: 0,
            early: 0,
            gate: 0,
            kind: 0,
            target: 0,
            extra: 0,
        };
        Self {
            entries: [EMPTY; LIMIT],
            count: 0,
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries[..self.count]
    }

    #[must_use]
    pub fn append(&mut self, entry: Entry) -> bool {
        let Some(slot) = self.entries.get_mut(self.count) else {
            return false;
        };
        *slot = entry;
        self.count += 1;
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signal {
    Wake,
    Rescan,
}

/// CPU mapping returned by DFB760(D, 0), distinct from the GPU alias.
pub struct Storage<'a> {
    pub layout: &'a Layout,
    pub base: u64,
    pub bytes: u64,
}

impl Storage<'_> {
    fn entry(self, c: Coordinates) -> Result<Entry, RingError> {
        let o = self
            .layout
            .offsets(c.node, c.member, c.member, self.bytes)
            .ok_or(RingError::InvalidInterval)?;
        if self.base == 0 || self.base & 3 != 0 || self.base.checked_add(self.bytes).is_none() {
            return Err(RingError::InvalidInterval);
        }
        Ok(Entry {
            primary: self.base + o.completion,
            expected: c.sequence.wrapping_sub(1),
            early: self.base + o.early,
            gate: self.base + o.gate,
            kind: 1,
            target: c.selected,
            extra: u64::from(c.member),
        })
    }
}

/// Pin the channel and scheduler mapping through removal by the worker.
/// Retain the descriptor and sequence slot independently. Queue methods
/// and diagnostics must be nonblocking while the spin lock is held.
pub trait Access {
    fn diagnostic(&mut self);
    fn cap49(&mut self) -> bool;
    /// Read the current record's private pointer and byte 394 + member.
    fn skip(&mut self, member: u32) -> u8;
    fn storage(&mut self) -> Storage<'_>;
    fn state(&mut self) -> u32;
    fn transition(&mut self, state: u32);
    fn acquire(&mut self) -> &mut Queue;
    fn release(&mut self);
    fn capacity(&mut self, coordinate: u32) -> u32;
    /// The slot may alias the current submission after wrap.
    fn previous<'a>(
        &'a mut self,
        coordinate: u32,
        slot: u32,
        current: &'a mut SubmissionRecord,
    ) -> &'a mut SubmissionRecord;
    fn signal(&mut self, which: Signal);
    fn trace(&mut self, c: Coordinates, count: u32);
}

/// Called only after observing H.918 == 2. The original processed
/// byte and descriptor bit are snapshots from before prefix emission.
/// Queue saturation diagnoses under lock and still marks the previous
/// record and signals both events.
pub fn indexed(
    c: Coordinates,
    tracked: bool,
    processed: bool,
    record: &mut SubmissionRecord,
    private: &mut Private,
    io: &mut dyn Access,
) -> Result<(), RingError> {
    let count = private
        .dependencies
        .get_mut(c.member as usize)
        .ok_or(RingError::InvalidCursor)?;
    let coordinate = c
        .node
        .checked_mul(8)
        .and_then(|k| k.checked_add(c.member))
        .ok_or(RingError::InvalidCursor)?;
    if !io.cap49() {
        io.diagnostic()
    }
    if !tracked {
        io.diagnostic()
    }
    if !processed {
        io.diagnostic()
    }
    if io.skip(c.member) != 1 {
        io.diagnostic()
    }
    let entry = io.storage().entry(c)?;
    if io.state() != 2 {
        io.diagnostic()
    }
    io.transition(3);
    record.flags |= 0x100;
    if !io.acquire().append(entry) {
        io.diagnostic()
    }
    io.release();
    let slot = entry
        .expected
        .checked_rem(io.capacity(coordinate))
        .ok_or(RingError::InvalidCount)?;
    io.previous(coordinate, slot, record).flags |= 0x10000;
    io.signal(Signal::Wake);
    io.signal(Signal::Rescan);
    *count = count.wrapping_add(1);
    io.trace(c, *count);
    Ok(())
}
