//! GB202 CPU page-table updates. The WDDM sources are descriptors containing
//! page numbers. Only the destination contains hardware translation words.
//! References are to the 621.01 Windows build, preferred base 140000000h.

use super::pool::PoolPages;

/// Layout shared with DXGK_PTE in the x64 adapter.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Entry {
    pub flags: u64,
    /// Page number in 4 KiB units, including in the 64 KiB source.
    pub page_address: u64,
}
impl Entry {
    fn segment(self) -> u32 {
        (self.flags as u32 >> 5) & 31
    }
    fn valid(self) -> bool {
        self.flags & 1 != 0
    }
    fn zero(self) -> bool {
        self.flags & 2 != 0
    }
    fn large(self) -> bool {
        self.flags & 0x400 != 0
    }
    fn read_only(self) -> bool {
        self.flags & 8 != 0
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Segment {
    pub base: u64,
    pub directory_local: bool,
    pub leaf_local: bool,
}
impl Segment {
    /// 140df82d0, 140df81f0 and 1419b4d00. The separate provider slot
    /// is classified as local only by the leaf builder.
    pub const fn resolve(id: u32, count: u32, special: u32, flags: u32, base: u64) -> Self {
        let present = id != 15 && id <= count;
        let selected = present && id == special;
        let directory_local = id != 0 && id != 15 && (!present || flags & 1 == 0) && !selected;
        Self {
            base: if present { base } else { 0 },
            directory_local,
            leaf_local: directory_local || selected,
        }
    }
    fn frame(self, entry: Entry) -> u64 {
        entry
            .page_address
            .wrapping_add(((self.base as i64) >> 12) as u64)
    }
}

/// Values read by 1419a4db0 and the allocation virtuals at +128/+288/+2b8.
/// The two kinds may differ after placement. No allocation and a placed
/// allocation with kind zero are distinct.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Placement {
    pub kind: u8,
    pub alternate_kind: u8,
    pub masks: u8,
    pub flags2: u64,
    pub cache: u32,
    pub has_records: bool,
    pub track_run: bool,
    pub alternate: bool,
    pub metadata: bool,
    pub special: bool,
    pub instances: i32,
}
impl Placement {
    /// An allocation as `DxgkDdiCreateAllocation` keeps it: B+7c..7e, whether it asked for compression, its usage word and
    /// its cache attribute (B+1ec).
    ///
    /// 1419a8160: the GPU keeps a system-memory page in its L2 cache only when bits 3:2 of the attribute are 1. The two
    /// inputs that allow the non-coherent aperture (B+75/76 and bit 36 of B+e0) are not derived yet, so a page that
    /// Windows marks CacheCoherent stays coherent here. On bare metal the GPU skips the CPU caches otherwise.
    pub fn of(kinds: [u8; 3], compressed: bool, usage: u32, attribute: u32) -> Self {
        Self {
            kind: kinds[2],
            alternate_kind: kinds[1],
            alternate: compressed,
            special: usage & (1 << 25) != 0,
            cache: attribute,
            masks: 0x40,
            ..Self::default()
        }
    }

    fn eligible(self, policy: Policy, local: bool, size: u32) -> bool {
        local
            && !policy.cap88
            && self.alternate
            && if self.special {
                policy.special_enabled
            } else {
                size != 4096 && (policy.cap55 || self.metadata)
            }
    }
    /// 1419a4cc0/4ac0 and the GB202 rows of the kind lookup.
    pub fn kind(self, policy: Policy, local: bool, size: u32, protection: u64) -> u8 {
        let eligible = self.eligible(policy, local, size);
        if policy.system {
            return if eligible { 9 } else { 6 };
        }
        let tag = (protection as u32) >> 28;
        if protection & 1 == 0 || tag > 1 {
            return if eligible {
                self.alternate_kind
            } else {
                self.kind
            };
        }
        if tag == 0 {
            return (protection >> 8) as u8;
        }
        let mut row = ((protection >> 8) & 15) as u8;
        let mut mode = if eligible {
            ((protection >> 2) & 3) as u8
        } else {
            0
        };
        if self.special && self.flags2 & (1 << 14) != 0 && self.instances > 1
            || eligible && mode == 0
        {
            mode = 2;
        }
        if row >= 6 {
            row = 0;
        }
        if mode >= 3 {
            mode = 0;
        }
        if row != 0 && mode == 1 {
            mode = 2;
        }
        if policy.cap88 {
            mode = 0;
        }
        [6, 8, 9][usize::from(mode)]
    }
}

/// Single-GPU v3 path. Context flags are independent of CPU update mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Policy {
    /// Process flags +20 bit 0.
    pub system: bool,
    /// +198 bit 1.
    pub relax_read_only: bool,
    pub cap55: bool,
    pub cap88: bool,
    pub special_enabled: bool,
    /// Combined capability 53 and global switch for unallocated local pages.
    pub default_alternate: bool,
    /// 1419a0ad5. Sixteen hardware pairs per logical entry.
    pub expanded: bool,
    /// Optional adapter address adjustments, in pages, after the qualifying checks.
    pub leaf_bias: u64,
    pub directory_bias: u64,
    pub large_bias: u64,
}
impl Policy {
    /// 621.47 1418c1dee: adapter +C18C is 5 when bit 0 of +C2D and capability 37h are set and 58h is clear. Then the memory
    /// of Vulkan's images (usage bit 25) can be compressed like any other. Observed: the stock driver answers 5 at +cca0 of
    /// the private data on a bare-metal GB203, as in the GB202 capture, and clears such images as fast as compressed ones.
    pub const CARD: Self = Self {
        system: false,
        relax_read_only: false,
        cap55: true,
        cap88: false,
        special_enabled: true,
        default_alternate: false,
        expanded: false,
        leaf_bias: 0,
        directory_bias: 0,
        large_bias: 0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    Leaf,
    Middle,
    Upper,
}

/// The caller owns the source and destination storage. Indices are relative
/// to the original source pointers and absolute within the destination table.
/// No borrowed slice of a page table spans a volatile write.
pub trait Tables {
    fn source(&self, secondary: bool, index: u32) -> Entry;
    fn segment(&self, id: u32) -> Segment;
    fn store(&mut self, word: usize, value: u64);
    fn load(&self, word: usize) -> u64;
    /// 14199b600. One call for each physical run passed to the tracker.
    fn track(&mut self, address: u64, bytes: u64);
}

/// Candidate passed to 14199d760 after a large page at allocation offset 0.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Association {
    pub entry: Entry,
    pub address: u64,
    pub snapshot: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Update {
    pub level: Level,
    pub start: u32,
    pub count: u32,
    pub progress: u32,
    pub flags: u32,
    pub protection: u64,
    pub allocation_offset: u64,
    pub first_va: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Written {
    pub progress: u32,
    pub association: Option<Association>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Bounds,
    MissingAllocation,
}

const INVALID_DIRECTORY: u64 = 0x10;
const ZERO: u64 = 8;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;

fn leaf(frame: u64, kind: u8, ap: u8, cache: bool, ro: bool) -> u64 {
    // 1419a66f0/66d0. Only the low 40 PFN bits survive.
    ((frame << 12) & ADDRESS_MASK)
        | (u64::from(kind & 15) << 8)
        | (u64::from(ro) << 5)
        | (u64::from(!cache) << 3)
        | (u64::from(ap) << 1)
        | 1
}
fn directory(frame: u64, local: bool) -> u64 {
    ((frame << 12) & ADDRESS_MASK) | if local { 0x12 } else { 0x1e }
}

impl Update {
    fn source_index(self, i: u32) -> u32 {
        if self.flags & 1 != 0 {
            0
        } else {
            i
        }
    }

    /// First CPU pass of 14199dc30 and 1419a29f0. The caller publishes
    /// progress after any ordered tracking and association work completes.
    /// Validate the complete destination interval before issuing a store.
    pub fn write(
        self,
        tables: &mut impl Tables,
        capacity: usize,
        policy: Policy,
        allocation: Option<Placement>,
    ) -> Result<Written, Error> {
        self.write_pages(tables, capacity, policy, allocation, None)
    }

    /// As [`Self::write`], with the page states of the allocation. Without them no memory pool is compressed.
    pub fn write_pages(
        self,
        tables: &mut impl Tables,
        capacity: usize,
        policy: Policy,
        allocation: Option<Placement>,
        pages: Option<&PoolPages>,
    ) -> Result<Written, Error> {
        let mut result = Written {
            progress: self.progress,
            association: None,
        };
        if self.progress >= self.count {
            return Ok(result);
        }
        let end = self.start.checked_add(self.count).ok_or(Error::Bounds)?;
        let pairs = if policy.expanded { 16 } else { 1 };
        let stride = if self.level == Level::Middle {
            2 * pairs
        } else {
            1
        };
        if end as usize > capacity / stride {
            return Err(Error::Bounds);
        }
        // 1419a0480 assumes a live allocation for every large mapping.
        // Reject an unsupported batch before touching even the first bank.
        if self.level == Level::Middle && allocation.is_none() {
            for i in self.progress..self.count {
                let index = self.source_index(i);
                for secondary in [true, false] {
                    let entry = tables.source(secondary, index);
                    if entry.valid() && entry.large() {
                        return Err(Error::MissingAllocation);
                    }
                }
                if self.flags & 1 != 0 {
                    break;
                }
            }
        }
        match self.level {
            Level::Leaf => self.leaves(tables, policy, allocation, pages),
            Level::Middle => {
                result.association = self.middle(tables, policy, allocation, pages, pairs)?
            }
            Level::Upper => self.upper(tables, policy),
        }
        result.progress = self.count;
        Ok(result)
    }

    /// 1419b23b0. The kind of the page or pages of 64 KiB of entry `i`. In a memory pool a compressible kind is only for pages that
    /// hold a compressed image. Architecture 1B0h has kind 6 for all others.
    fn pool_kind(
        self,
        kind: u8,
        i: u32,
        size: u32,
        policy: Policy,
        allocation: Option<Placement>,
        pages: Option<&PoolPages>,
    ) -> u8 {
        let Some(a) = allocation.filter(|a| a.special) else {
            return kind;
        };
        if !policy.cap55 || policy.system || !a.eligible(policy, true, size) {
            return kind;
        }
        let at = self
            .allocation_offset
            .wrapping_add(u64::from(self.source_index(i)) * u64::from(size));
        let (first, count) = ((at >> 16) as usize, (size >> 16).max(1) as usize);
        match pages {
            Some(p) if p.map(first, count, self.protection) => kind,
            _ => 6,
        }
    }

    // 14199ac10. Only the PFN advances. Attributes, zero and invalid
    // classification apply to the entire remaining interval.
    fn leaves(
        self,
        io: &mut impl Tables,
        policy: Policy,
        allocation: Option<Placement>,
        pages: Option<&PoolPages>,
    ) {
        let first = io.source(false, self.source_index(self.progress));
        if !first.valid() || first.zero() {
            let value = if first.valid() { ZERO } else { 0 };
            for i in self.progress..self.count {
                io.store((self.start + i) as usize, value);
            }
            return;
        }
        let size = if self.flags & 8 != 0 { 65536 } else { 4096 };
        let segment = io.segment(first.segment());
        let local = segment.leaf_local;
        let mut ap = if local {
            0
        } else if first.flags & 4 != 0 {
            2
        } else {
            3
        };
        let mut cache = local;
        let mut ro = first.read_only();
        let kind = if let Some(a) = allocation {
            if !local {
                cache = !policy.system && a.cache & 12 == 4;
                if ap == 2 && !policy.system && a.masks & 0x40 == 0 && a.flags2 & (1 << 36) == 0 {
                    ap = 3;
                }
            }
            ro &= !policy.relax_read_only || !a.has_records;
            a.kind(policy, local, size, self.protection)
        } else if policy.default_alternate && local && policy.system {
            9
        } else {
            6
        };
        let bias = if local {
            segment
                .frame(Entry::default())
                .wrapping_add(policy.leaf_bias)
        } else {
            0
        };
        let bulk = local && allocation.is_some_and(|a| a.track_run);
        if bulk {
            let n = if self.flags & 1 != 0 {
                1
            } else {
                self.count - self.progress
            };
            io.track(
                first.page_address.wrapping_add(bias) << 12,
                u64::from(n) * u64::from(size),
            );
        }
        for i in self.progress..self.count {
            let frame = io
                .source(false, self.source_index(i))
                .page_address
                .wrapping_add(bias);
            let kind = if local {
                self.pool_kind(kind, i, size, policy, allocation, pages)
            } else {
                kind
            };
            io.store((self.start + i) as usize, leaf(frame, kind, ap, cache, ro));
            if local && !bulk {
                io.track(frame << 12, u64::from(size));
            }
        }

        // 14199b481..507 and 1419a7190. A second, ordered pass can
        // replace the kind of an already tracked leaf. Only four bits change.
        let replacement = (self.protection >> 16) as u8;
        if !policy.cap55
            && !policy.cap88
            && allocation.is_some_and(|a| a.special && a.eligible(policy, local, size))
            && self.protection & 5 == 5
            && (self.protection as u32) >> 28 <= 1
            && replacement != 7
        {
            for i in self.progress..self.count {
                let word = (self.start + i) as usize;
                let value = (io.load(word) & !0xf00) | (u64::from(replacement & 15) << 8);
                io.store(word, value);
            }
        }
    }

    // 1419a1440. One tracking range starts at the first ordinary mapping.
    fn upper(self, io: &mut impl Tables, policy: Policy) {
        let mut tracked = false;
        for i in self.progress..self.count {
            let e = io.source(false, self.source_index(i));
            let word = if !e.valid() {
                INVALID_DIRECTORY
            } else if e.zero() {
                ZERO
            } else {
                let s = io.segment(e.segment());
                let frame = s.frame(e).wrapping_add(policy.directory_bias);
                if !tracked {
                    io.track(frame << 12, u64::from(self.count - self.progress) << 12);
                    tracked = true;
                }
                directory(frame, s.directory_local)
            };
            io.store((self.start + i) as usize, word);
        }
    }

    // 1419a0a00. Each pair is processed low then high. In particular the
    // primary zero overwrites the previous low write, even for an invalid
    // secondary. Large entries are PTEs in the low word.
    fn middle(
        self,
        io: &mut impl Tables,
        policy: Policy,
        allocation: Option<Placement>,
        pages: Option<&PoolPages>,
        pairs: usize,
    ) -> Result<Option<Association>, Error> {
        let mut tracked = [false; 2];
        let mut association = None;
        let n = u64::from(self.count - self.progress) * pairs as u64;
        let low_ro = io
            .source(true, self.source_index(self.progress))
            .read_only();
        for i in self.progress..self.count {
            let base = (self.start + i) as usize * 2 * pairs;
            for (bank, seen) in tracked.iter_mut().enumerate() {
                let secondary = bank == 0;
                let e = io.source(secondary, self.source_index(i));
                if !e.valid() {
                    for j in 0..pairs {
                        io.store(base + 2 * j + bank, INVALID_DIRECTORY);
                    }
                } else if e.large() {
                    let a = allocation.ok_or(Error::MissingAllocation)?;
                    let s = io.segment(e.segment());
                    let frame = s.frame(e).wrapping_add(policy.large_bias);
                    let ro = if secondary {
                        low_ro && !(policy.relax_read_only && a.has_records)
                    } else {
                        e.read_only()
                    };
                    let kind = a.kind(policy, true, 1 << 21, self.protection);
                    let kind = self.pool_kind(kind, i, 1 << 21, policy, allocation, pages);
                    let value = leaf(frame, kind, 0, true, ro);
                    io.store(base, value);
                    let delta = u64::from(i << 21);
                    if self.allocation_offset.wrapping_add(delta) == 0 && !policy.system {
                        association = Some(Association {
                            entry: e,
                            address: self.first_va.wrapping_add(delta),
                            snapshot: value,
                        });
                    }
                    if !secondary {
                        for j in 0..pairs {
                            io.store(base + 2 * j + 1, INVALID_DIRECTORY);
                        }
                    }
                } else if e.zero() {
                    for j in 0..pairs {
                        io.store(base + 2 * j, ZERO);
                        if !secondary {
                            io.store(base + 2 * j + 1, 0);
                        }
                    }
                } else {
                    let s = io.segment(e.segment());
                    let frame = s.frame(e).wrapping_add(policy.directory_bias);
                    if !*seen {
                        io.track(frame << 12, n * if secondary { 256 } else { 4096 });
                        *seen = true;
                    }
                    let step = if secondary { 256 } else { 4096 };
                    for j in 0..pairs {
                        let value = directory(frame, s.directory_local);
                        let address = (value & ADDRESS_MASK).wrapping_add(j as u64 * step)
                            & 0x000f_ffff_ffff_ff00;
                        io.store(base + 2 * j + bank, address | (value & !ADDRESS_MASK));
                    }
                }
            }
        }
        Ok(association)
    }
}
