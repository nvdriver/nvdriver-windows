//! DA3D70. Selection uses a pair of keys. Unlike eligibility, the
//! newest entry is examined last and diagnosed if it matches.
pub mod slot;
use super::{
    alternate::Alternate,
    emission::{cross_member, Access, Emission, Targets, Update},
    resources::resource,
    Private, RingError,
};
use crate::scheduler::{push::Buffer, ring::Ring};
use slot::Busy;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<R> {
    pub resource: R,
    pub index: u32,
    pub slot: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Data {
    pub words: u32,
    pub value: u32,
}

/// The controller and all returned identities are pinned through resume.
/// The event provider receives the unscaled payload before DA82F0.
pub trait Device: Access + Alternate + Busy<Self::Resource> {
    fn second_key(&mut self, source: u64) -> u32;
    fn paired_key(&self, r: Self::Resource, index: u32) -> u32;
    fn member_mask(&self, r: Self::Resource, index: u32) -> u32;
    fn flags(&self, r: Self::Resource, index: u32) -> u32;
    fn report(&mut self, code: u32, reason: u32);
    fn enabled(&self, record: Record<Self::Resource>) -> bool;
    fn data(&self, record: Record<Self::Resource>) -> Data;
    fn event(&mut self, record: Record<Self::Resource>, source: Option<u64>, key: u32, value: u32);
    fn fallback_present(&self, index: u32) -> bool;
    fn fallback(&mut self, index: u32, key: u32, pair: u32, slot: u32) -> Option<Data>;
}

fn candidate<D: Device>(
    io: &mut D,
    r: D::Resource,
    key: u32,
    pair: u32,
    slot: u32,
) -> Option<Record<D::Resource>> {
    if key == 0 {
        return None;
    }
    let newest = io.head(r).wrapping_sub(1) & 63;
    let index = (1..=64)
        .map(|n| newest.wrapping_sub(n) & 63)
        .find(|&j| io.key(r, j) == key && io.paired_key(r, j) == pair)?;
    if index == newest {
        io.report(0x389ef0b8, 0x07da0000);
        return None;
    }
    if io.member_mask(r, index) & 1u32.rotate_left(slot) == 0 {
        return None;
    }
    let attributes = io.attributes(r, index);
    if attributes & 4 != 0 {
        return None;
    }
    let flags = io.flags(r, index);
    if flags & 9 == 1 && attributes & 3 == 0 {
        return None;
    }
    Some(Record {
        resource: r,
        index,
        slot,
    })
}

fn select<D: Device>(
    io: &mut D,
    r: D::Resource,
    key: u32,
    pair: u32,
    member: u32,
) -> Option<Record<D::Resource>> {
    if let Some(record) = candidate(io, r, key, pair, member) {
        return Some(record);
    }
    if io.members() <= 1 || !cross_member(io) {
        return None;
    }
    let mut slot = 0;
    while slot < io.members() {
        if slot != member {
            if let Some(record) = candidate(io, r, key, pair, slot) {
                return Some(record);
            }
        }
        slot += 1;
    }
    None
}

fn read<D: Device>(io: &mut D, record: Record<D::Resource>) -> Option<Data> {
    if !io.enabled(record) || io.busy(record) {
        return None;
    }
    Some(io.data(record))
}

#[derive(Clone, Copy)]
enum Phase<R> {
    Next,
    Alternate(R, u32),
    Done,
}

/// One activation of U.v460. Keep the cursor and an incomplete pair of
/// writes together so retries never repeat an event or a selection.
#[must_use]
pub struct Processing<'a, R> {
    targets: Targets<'a>,
    keys: [u32; 4],
    source: Option<u64>,
    pair: u32,
    member: u32,
    group: u32,
    ordinal: u32,
    phase: Phase<R>,
    pending: Option<Emission<'a>>,
}

impl<'a, R: Copy> Processing<'a, R> {
    pub fn begin(
        io: &mut impl Device<Resource = R>,
        private: &Private,
        member: u32,
        targets: Targets<'a>,
    ) -> Result<Self, RingError> {
        if member >= io.members() || io.members() > 8 {
            return Err(RingError::InvalidCursor);
        }
        let source = private.key_source;
        let pair = source.map_or(0, |id| io.second_key(id));
        let mut keys = [0; 4];
        for (i, &key) in private.resource_keys.iter().enumerate() {
            if key == 0 {
                continue;
            }
            let i = i as u32;
            for j in 0..io.count(i) {
                let dest = io.destination(i, j);
                *keys
                    .get_mut(dest as usize)
                    .ok_or(RingError::InvalidCursor)? = key;
            }
        }
        let phase = if io.destinations() != 0 {
            io.load_fence();
            Phase::Next
        } else {
            Phase::Done
        };
        Ok(Self {
            targets,
            keys,
            source,
            pair,
            member,
            group: 0,
            ordinal: 0,
            phase,
            pending: None,
        })
    }

    fn repeat(
        &self,
        io: &mut impl Device<Resource = R>,
        key: u32,
        r: R,
        slot: u32,
    ) -> Option<Data> {
        let mut selected = Some(r);
        let mut index = u32::MAX;
        if !io.alternate(self.group, &mut selected, &mut index) {
            return None;
        }
        if let Some(other) = selected {
            let record = candidate(io, other, key, self.pair, slot)?;
            return read(io, record);
        }
        if !io.fallback_present(index) {
            io.diagnostic();
            if !io.fallback_present(index) {
                return None;
            }
        }
        io.fallback(index, key, self.pair, slot)
    }

    pub fn advance(
        &mut self,
        io: &mut impl Device<Resource = R>,
        buffer: &mut Buffer,
        ring: &mut Ring,
    ) -> Result<(), RingError> {
        loop {
            if let Some(pending) = &mut self.pending {
                pending.advance(buffer, ring, io)?;
                self.pending = None;
            }
            if matches!(self.phase, Phase::Done) {
                return Ok(());
            }
            let key = *self
                .keys
                .get(self.group as usize)
                .ok_or(RingError::InvalidCursor)?;
            let (slot, data) = match self.phase {
                Phase::Next => {
                    let Some(r) = resource(io, self.group, self.ordinal) else {
                        self.group += 1;
                        self.ordinal = 0;
                        if self.group >= io.destinations() {
                            self.phase = Phase::Done;
                        }
                        continue;
                    };
                    self.ordinal += 1;
                    let Some(record) = select(io, r, key, self.pair, self.member) else {
                        continue;
                    };
                    let Some(data) = read(io, record) else {
                        continue;
                    };
                    io.event(record, self.source, key, data.value);
                    self.phase = Phase::Alternate(r, record.slot);
                    (record.slot, data)
                }
                Phase::Alternate(r, slot) => {
                    self.phase = Phase::Next;
                    let Some(data) = self.repeat(io, key, r, slot) else {
                        continue;
                    };
                    (slot, data)
                }
                Phase::Done => return Ok(()),
            };
            let update = Update {
                offset: data.words.wrapping_mul(4),
                value: data.value,
                member: self.member,
                slot,
            };
            self.pending = Some(self.targets.begin(update, io)?);
        }
    }
}

#[cfg(test)]
mod tests;
