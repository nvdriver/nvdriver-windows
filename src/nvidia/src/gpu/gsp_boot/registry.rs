//! R620 registry table for GSP_INIT. 621.01 1400F1B90, 1400F2450,
//! 1400F2630 and 1401B73F4. Only the Windows provider touches the registry.
//! Lengths here are bytes, including the header, independent of TLV units.

use super::request::{BAD_TABLE, SHORT};
use nv_win_abi::NvStatus;

pub const OPEN_FAILED: NvStatus = NvStatus(0xffff);
pub const MISSING_PATH: NvStatus = NvStatus(0x3e);
pub const METADATA_FAILED: NvStatus = NvStatus(0x42);
pub const ALLOCATION_FAILED: NvStatus = NvStatus(0x51);
pub const EMPTY: NvStatus = NvStatus(0x10006);
const TOO_SMALL: i32 = 0xc000_0023_u32 as i32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {
    AdapterPath,
    ServicePath,
    Device,
    Persistent,
    Parameters,
}

#[derive(Clone, Copy, Debug)]
pub struct Sources {
    pub modern: bool,
    pub adapter_path: bool,
    pub service_path: bool,
    pub device: bool,
}

impl Sources {
    fn order(self) -> Result<&'static [Root], NvStatus> {
        use Root::*;
        if !self.adapter_path || !self.service_path {
            return Err(MISSING_PATH);
        }
        if !self.modern {
            return Ok(&[AdapterPath, ServicePath]);
        }
        if !self.device {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(&[Device, Persistent, Parameters])
    }
}

/// Native Zw status and ResultLength, also on the null-buffer probe.
#[derive(Clone, Copy, Debug)]
pub struct Query {
    pub status: i32,
    pub length: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Storage {
    /// Short-lived KEY_FULL_INFORMATION or KEY_VALUE_FULL_INFORMATION.
    Query,
    /// The allocation retained across request construction.
    Table,
}

/// Keys close and allocations free themselves on Drop. A None buffer
/// requests a length probe. The provider supplies initialized storage.
pub trait Registry {
    type Key;
    type Buffer: AsRef<[u8]> + AsMut<[u8]>;

    fn sources(&self) -> Sources;
    fn open(&mut self, root: Root) -> Option<Self::Key>;
    fn allocate(&mut self, kind: Storage, bytes: u32) -> Option<Self::Buffer>;
    fn metadata(&mut self, key: &Self::Key, buffer: Option<&mut [u8]>) -> Query;
    fn value(&mut self, key: &Self::Key, index: u32, buffer: Option<&mut [u8]>) -> Query;
}

fn word(data: &[u8], at: usize) -> Result<u32, NvStatus> {
    let b = data.get(at..at + 4).ok_or(BAD_TABLE)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn allocate<R: Registry>(r: &mut R, kind: Storage, size: u32) -> Result<R::Buffer, NvStatus> {
    r.allocate(kind, size)
        .filter(|b| b.as_ref().len() >= size as usize)
        .ok_or(ALLOCATION_FAILED)
}

struct Entry<'a> {
    raw: &'a [u8],
    kind: u8,
    name: usize,
    bytes: usize,
}

impl<'a> Entry<'a> {
    fn parse(raw: &'a [u8]) -> Result<Option<Self>, NvStatus> {
        let ty = word(raw, 4)?;
        let len = word(raw, 12)? as usize;
        let (kind, bytes) = match ty {
            4 => (1, 0),
            3 if len != 0 => (2, len),
            1 if len != 0 => (3, len / 2),
            _ => return Ok(None),
        };
        Ok(Some(Self {
            raw,
            kind,
            bytes,
            name: word(raw, 16)? as usize / 2,
        }))
    }

    fn extent(&self) -> usize {
        self.name + 1 + self.bytes
    }

    fn write(&self, table: &mut [u8], i: usize, cursor: usize) -> Result<(), NvStatus> {
        let start = word(self.raw, 8)? as usize;
        let name = self.raw.get(20..20 + 2 * self.name).ok_or(BAD_TABLE)?;
        let value = self.raw.get(start..).ok_or(BAD_TABLE)?;
        let offset = cursor + self.name + 1;
        let (data, length) = if self.kind == 1 {
            // A DWORD is inline regardless of DataLength. Refuse a read
            // beyond the provider's actual buffer.
            (word(value, 0)?, 4)
        } else {
            (offset as u32, self.bytes as u32)
        };

        let pos = 8 + i * 16;
        let entry = &mut table[pos..pos + 16];
        entry[0..4].copy_from_slice(&(cursor as u32).to_le_bytes());
        entry[4] = self.kind;
        entry[8..12].copy_from_slice(&data.to_le_bytes());
        entry[12..16].copy_from_slice(&length.to_le_bytes());
        narrow(&mut table[cursor..offset - 1], name)?;
        table[offset - 1] = 0;
        let payload = &mut table[offset..offset + self.bytes];
        match self.kind {
            2 => payload.copy_from_slice(value.get(..self.bytes).ok_or(BAD_TABLE)?),
            3 => narrow(payload, value)?,
            _ => (),
        }
        Ok(())
    }
}

fn narrow(output: &mut [u8], utf16: &[u8]) -> Result<(), NvStatus> {
    let input = utf16.get(..2 * output.len()).ok_or(BAD_TABLE)?;
    for (dest, source) in output.iter_mut().zip(input.as_chunks::<2>().0) {
        *dest = source[0];
    }
    Ok(())
}

#[inline(never)]
fn walk<R: Registry>(
    r: &mut R,
    roots: &[Option<(R::Key, u32)>],
    mut visit: impl FnMut(Entry<'_>) -> Result<(), NvStatus>,
) -> Result<(), NvStatus> {
    for (key, count) in roots.iter().rev().flatten() {
        for index in 0..*count {
            let probe = r.value(key, index, None);
            if probe.status < 0 && probe.status != TOO_SMALL {
                continue;
            }
            let mut buffer = allocate(r, Storage::Query, probe.length)?;
            let raw = &mut buffer.as_mut()[..probe.length as usize];
            if r.value(key, index, Some(raw)).status < 0 {
                continue;
            }
            if let Some(entry) = Entry::parse(raw)? {
                visit(entry)?;
            }
        }
    }
    Ok(())
}

/// 1400F1B90. A null destination measures even an empty table. With
/// storage the count pass runs again before any header bytes are written.
/// Keep the changed size and partial writes if enumeration later fails.
#[inline(never)]
pub fn materialize<R: Registry>(
    r: &mut R,
    output: Option<&mut [u8]>,
    size: Option<&mut u32>,
) -> Result<(), NvStatus> {
    let size = size.ok_or(NvStatus::INVALID_ARGUMENT)?;
    let order = r.sources().order()?;
    // Separate arrays preserve the two cleanup groups at 1400F23C3.
    // Install each owner before the next potentially failing operation.
    let mut keys = [None, None, None];
    let mut metadata = [None, None, None];
    for (i, root) in order.iter().enumerate() {
        let (key, count) = keys[i].insert((r.open(*root).ok_or(OPEN_FAILED)?, 0));
        let probe = r.metadata(key, None);
        if probe.status != TOO_SMALL || probe.length == 0 {
            return Err(METADATA_FAILED);
        }
        let scratch = metadata[i].insert(allocate(r, Storage::Query, probe.length)?);
        let raw = &mut scratch.as_mut()[..probe.length as usize];
        let result = r.metadata(key, Some(raw));
        if result.status < 0 || result.length == 0 {
            return Err(METADATA_FAILED);
        }
        *count = word(raw, 0x20).map_err(|_| METADATA_FAILED)?;
    }

    let mut count = 0usize;
    let mut total = 8usize;
    walk(r, &keys, |entry| {
        total = total.checked_add(16 + entry.extent()).ok_or(BAD_TABLE)?;
        count += 1;
        Ok(())
    })?;
    let length = u32::try_from(total).map_err(|_| BAD_TABLE)?;
    let Some(output) = output else {
        *size = length;
        return Ok(());
    };
    if count == 0 {
        return Err(EMPTY);
    }
    if length > *size || total > output.len() {
        return Err(SHORT);
    }
    let table = &mut output[..total];
    table[..4].copy_from_slice(&length.to_le_bytes());
    *size = length;
    table[4..8].copy_from_slice(&(count as u32).to_le_bytes());
    let mut index = 0;
    let mut cursor = 8 + 16 * count;
    walk(r, &keys, |entry| {
        if index >= count || entry.extent() > total - cursor {
            return Err(BAD_TABLE);
        }
        entry.write(table, index, cursor)?;
        index += 1;
        cursor += entry.extent();
        Ok(())
    })?;
    if index != count || cursor != total {
        return Err(BAD_TABLE);
    }
    Ok(())
}

/// Retain the backing allocation for the entire request lifetime. Its
/// initialized table can shrink between the two calls.
pub struct Table<B> {
    allocation: B,
    length: usize,
}

impl<B: AsRef<[u8]>> AsRef<[u8]> for Table<B> {
    fn as_ref(&self) -> &[u8] {
        &self.allocation.as_ref()[..self.length]
    }
}

/// 1401B73F4..1401B745D. The length remains available to the caller even
/// when allocation or fill fails. Never grow and retry on changed values.
pub fn prepare<R: Registry>(r: &mut R, size: &mut u32) -> Result<Table<R::Buffer>, NvStatus> {
    materialize(r, None, Some(size))?;
    let mut allocation = allocate(r, Storage::Table, *size)?;
    materialize(r, Some(allocation.as_mut()), Some(size))?;
    Ok(Table {
        allocation,
        length: *size as usize,
    })
}
