//! Private Device 00801809 on 621.01 (140560A70). The caller holds the
//! namespace and backing references across preparation and all lookups.
//! This packet describes existing directories. It is distinct from the
//! 90F10102 packet used to install a VidMm root.
use nv_win_abi::NvStatus;

pub type Packet = [u8; 0xd0];

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    Method(NvStatus),
    /// No defined result to publish, e.g. an untranslated scatter entry
    /// or backing that was not retained. Never return a synthetic address.
    Unresolved,
}

const NO_CONTEXT: Error = Error::Method(NvStatus::INVALID_ARGUMENT);
const INVALID_STATE: Error = Error::Method(NvStatus(0x40));

/// 1400FFD60 / 1401C0A20. Non-power-of-two masks contribute *all* set
/// indices. Zero produces zero.
fn key(mut mask: u64) -> u32 {
    let mut k = 0;
    while mask != 0 {
        k |= mask.trailing_zeros();
        mask &= mask - 1;
    }
    k
}

#[derive(Clone, Copy, Debug)]
pub struct Gpu {
    pub instance: u32,
    pub alternate: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Instance<'a> {
    pub id: u32,
    pub pages: &'a [u64],
}

/// Immutable view of the memory descriptor and its retained vectors.
/// The backing owner supplies a populated alternate vector when required
/// (1401BE700) and the terminal manager's ID only when enabled.
#[derive(Clone, Copy, Debug)]
pub struct Memory<'a> {
    pub gpu: Option<Gpu>,
    pub kind: u32,
    pub attribute: u32,
    pub flags: u64,
    pub alternate_enabled: bool,
    pub count: u64,
    pub displacement: u32,
    pub chunk: u32,
    pub manager_id: u32,
    pub terminal_manager: Option<u32>,
    pub inline: &'a [u64],
    pub alternate: Option<&'a [u64]>,
    pub managed: Option<&'a [u64]>,
    pub instances: &'a [Instance<'a>],
}

impl Memory<'_> {
    fn aperture(&self) -> Result<u32, Error> {
        match self.kind {
            2 => Ok(0),
            1 => Ok(1 + u32::from(self.attribute != 0)),
            _ => Err(INVALID_STATE),
        }
    }

    // 1401C0DB0, 1401C12A0. A failed alternate acquisition does not
    // fall back to an instance or inline vector.
    fn vector(&self, selector: u64) -> Result<(&[u64], bool), Error> {
        let gpu = match self.gpu {
            Some(gpu) if matches!(selector, 1 | 2) => gpu,
            _ => return Ok((self.inline, false)),
        };
        if selector == 2
            && self.kind == 2
            && gpu.alternate
            && ((self.flags & (1 << 25) != 0 && self.alternate_enabled)
                || self.flags & (1 << 8) != 0)
        {
            return Ok((self.alternate.ok_or(Error::Unresolved)?, true));
        }
        if self.kind == 1
            && self.manager_id != u32::MAX
            && self.terminal_manager == Some(self.manager_id)
        {
            if let Some(pages) = self.managed {
                return Ok((pages, false));
            }
        }
        let pages = self
            .instances
            .iter()
            .find(|e| e.id == gpu.instance)
            .map_or(self.inline, |e| e.pages);
        Ok((pages, false))
    }

    /// 1401C09D0 / 1401C0A20. Root translation has no child-entry
    /// attribute OR. Count equality is a DWORD test, bounds use a QWORD.
    pub fn address(&self, selector: u64, offset: u64) -> Result<u64, Error> {
        let (pages, alternate) = self.vector(selector)?;
        let x = offset.wrapping_add(u64::from(self.displacement));
        let (i, delta) = if (self.flags & (1 << 10) != 0 && !alternate) || self.count as u32 == 1 {
            (0, x)
        } else {
            let i = x >> key(u64::from(self.chunk));
            if i >= self.count {
                return Err(Error::Unresolved);
            }
            (
                usize::try_from(i).map_err(|_| Error::Unresolved)?,
                x & u64::from(self.chunk.wrapping_sub(1)),
            )
        };
        Ok(pages.get(i).ok_or(Error::Unresolved)?.wrapping_add(delta))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Interval<'a> {
    pub low: u64,
    pub high: u64,
    pub less: Option<usize>,
    pub greater: Option<usize>,
    pub memory: Option<&'a Memory<'a>>,
}

/// One format node in preorder. Parents and tree children are indices,
/// never packet pointers. An empty interval tree is a valid context.
#[derive(Clone, Copy, Debug)]
pub struct Level<'a> {
    pub shift: u8,
    pub high_bit: u8,
    pub entry_bytes: u8,
    pub parent: Option<usize>,
    pub intervals: Option<&'a [Interval<'a>]>,
}

impl<'a> Level<'a> {
    // 1403D68D0 / 140849330. The first inclusive hit wins even when
    // its descriptor is absent. Bound the walk for malformed input.
    fn lookup(&self, va: u64) -> Result<Option<&'a Memory<'a>>, Error> {
        let tree = self.intervals.ok_or(NO_CONTEXT)?;
        if tree.is_empty() {
            return Ok(None);
        }
        let mut i = 0;
        for _ in 0..tree.len() {
            let item = tree.get(i).ok_or(Error::Unresolved)?;
            let next = if va < item.low {
                item.less
            } else if va > item.high {
                item.greater
            } else {
                return Ok(item.memory);
            };
            let Some(j) = next else {
                return Ok(None);
            };
            i = j;
        }
        Err(Error::Unresolved)
    }
}

pub struct Directory<'a> {
    pub levels: &'a [Level<'a>],
    pub big_mask: u64,
    pub selector: u64,
}

fn put32(b: &mut Packet, i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut Packet, i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes());
}
pub fn virtual_address(b: &Packet) -> u64 {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&b[..8]);
    u64::from_le_bytes(bytes)
}

impl Directory<'_> {
    // 14093FFC0 follows singleton contexts. At the first branch only
    // immediate children can be selected, even for a deeper format.
    fn context(&self, target: usize) -> Result<(), Error> {
        let mut current = 0;
        while current != target {
            let level = self.levels.get(current).ok_or(NO_CONTEXT)?;
            if level.intervals.is_none() {
                return Err(NO_CONTEXT);
            }
            let mut children = self
                .levels
                .iter()
                .enumerate()
                .skip(current + 1)
                .filter(|(_, n)| n.parent == Some(current));
            let (first, _) = children.next().ok_or(NO_CONTEXT)?;
            if children.next().is_some() {
                return if self.levels[target].parent == Some(current) {
                    Ok(())
                } else {
                    Err(NO_CONTEXT)
                };
            }
            current = first;
        }
        Ok(())
    }

    /// 140560B82..140560EF5, after preparation. Pack only hits. Writes
    /// preceding a failing aperture check survive. The last lookup is
    /// always the root at zero, independent of the selected leaf and VA.
    pub fn query(&self, b: &mut Packet) -> Result<(), Error> {
        let va = virtual_address(b);
        let mut pos = 0x20;
        for mask in [1 << 12, self.big_mask, 1 << 21, 1 << 29, 1 << 38] {
            let shift = key(mask);
            let Some((i, node)) = self
                .levels
                .iter()
                .enumerate()
                .find(|(_, n)| u32::from(n.shift) == shift)
            else {
                continue;
            };
            let parent = node
                .parent
                .and_then(|p| self.levels.get(p))
                .ok_or(NO_CONTEXT)?;
            self.context(i)?;
            let Some(m) = node.lookup(va)? else {
                continue;
            };
            let span = 1u64.wrapping_shl(u32::from(node.high_bit) + 1);
            if pos == 0x20 {
                put64(b, 8, va & span.wrapping_neg());
                put32(b, 0x10, u32::from(parent.entry_bytes));
            }
            put32(b, pos + 16, mask as u32);
            put64(b, pos, m.address(self.selector, 0)?);
            put32(b, pos + 12, u32::from(node.entry_bytes));
            put32(b, pos + 24, span as u32);
            put32(b, pos + 8, m.attribute);
            put32(b, pos + 20, m.aperture()?);
            pos += 32;
        }
        let root = self
            .levels
            .first()
            .ok_or(NO_CONTEXT)?
            .lookup(0)?
            .ok_or(INVALID_STATE)?;
        put64(b, 0xc0, root.address(self.selector, 0)?);
        put32(b, 0x14, root.aperture()?);
        Ok(())
    }
}
