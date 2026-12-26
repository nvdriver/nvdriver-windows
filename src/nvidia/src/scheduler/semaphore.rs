//! Shared scheduler semaphore storage in 621.01. The wire layout has
//! 32-bit intermediate products, a widened capacity check and separate
//! CPU and GPU mappings. Computing a layout grants no mapping ownership.

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Topology {
    pub nodes: u32,
    pub engines: u32,
    pub members: u32,
}

/// Dimensions supplied by the scheduler to the extended allocator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Extension {
    pub rows: u32,
    pub columns: u32,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Descriptor {
    pub base_words: u32,
    pub count: u32,
    pub stride_bytes: u32,
}

impl Descriptor {
    fn new(base_words: u32, count: u32, stride_bytes: u32) -> Self {
        Self {
            base_words,
            count,
            stride_bytes,
        }
    }

    // The multiply precedes the zero extension at 1418c7626 and
    // 1418c77d3. The optional round-up is to an eight-DWORD boundary.
    fn after(self, aligned: bool) -> u32 {
        let bytes =
            u64::from(self.base_words) * 4 + u64::from(self.count.wrapping_mul(self.stride_bytes));
        if aligned {
            ((bytes + 31) >> 2) as u32 & !7
        } else {
            (bytes >> 2) as u32
        }
    }

    fn end_words(self) -> u64 {
        u64::from(self.base_words) + u64::from(self.count) * u64::from(self.stride_bytes >> 2)
    }

    // 140dfba30 diagnoses an invalid rank but still computes this value.
    // Keep this arithmetic private. A diagnostic index cannot authorize
    // a CPU read or the construction of a GPU target.
    fn word(self, rank: u32) -> u32 {
        self.base_words
            .wrapping_add(rank.wrapping_mul(self.stride_bytes >> 2))
    }

    /// 140df9050 and 140dfba30, extended descriptor +5a8h. Reject
    /// malformed dimensions before flattening. A stride of 32 bytes
    /// and four rows per engine come from the extended layout.
    pub(crate) fn paging_offsets(
        self,
        engines: u32,
        engine: u32,
        second: bool,
        mapped_bytes: u64,
    ) -> Option<[u64; 2]> {
        if engine >= engines
            || engines.checked_mul(4)? != self.count
            || self.stride_bytes != 32
            || self.end_words() > u64::from(u32::MAX / 4)
            || self.end_words() * 4 > mapped_bytes
        {
            return None;
        }
        let first = 2 * (u32::from(second) * engines + engine);
        Some([
            self.byte_offset(first, mapped_bytes)?,
            self.byte_offset(first + 1, mapped_bytes)?,
        ])
    }

    fn byte_offset(self, rank: u32, mapped_bytes: u64) -> Option<u64> {
        if rank >= self.count {
            return None;
        }
        let byte = 4 * u64::from(self.word(rank));
        (byte + 4 <= mapped_bytes).then_some(byte)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    BaseCapacity,
    ExtensionCapacity,
}

/// Four independent DWORD byte offsets relative to the same allocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offsets {
    pub completion: u64,
    pub preemption: u64,
    pub gate: u64,
    pub early: u64,
}

#[derive(Default, Clone)]
pub struct Layout {
    descriptors: [Descriptor; 13],
    shape: Topology,
    words: u32,
    base_end: usize,
    addressable: bool,
    extended: bool,
}

impl Layout {
    /// Existing descriptor storage permits differential checks of skipped
    /// writes. Access is disabled until initialization succeeds.
    pub fn from_storage(descriptors: [Descriptor; 13]) -> Self {
        Self {
            descriptors,
            ..Self::default()
        }
    }

    pub fn descriptors(&self) -> &[Descriptor; 13] {
        &self.descriptors
    }

    /// Index selected by +500h, including after extended initialization.
    pub fn base_end(&self) -> usize {
        self.base_end
    }

    pub fn capacity_words(&self) -> u32 {
        self.words
    }

    /// 140dfb790. This is the reported length, independent of the span
    /// actually accessible through either mapping.
    pub fn capacity_bytes(&self) -> u32 {
        self.words.wrapping_mul(4)
    }

    /// 1418c75b0 followed by 1418c7770 for the derived manager. The
    /// helpers retain all writes on a capacity error. Never authorize
    /// addresses after failure or after overflow in the wire calculation.
    pub fn initialize(
        &mut self,
        shape: Topology,
        words: u32,
        caps: u64,
        extension: Option<Extension>,
    ) -> Result<(), LayoutError> {
        self.addressable = false;
        self.extended = extension.is_some();
        self.shape = shape;
        self.words = words;
        let d = &mut self.descriptors;
        let x = shape.engines;
        let y = shape.members;
        let nx = shape.nodes.wrapping_mul(x);
        let ny = shape.nodes.wrapping_mul(y);
        d[0] = Descriptor::new(0, nx, 32);
        for i in 1..4 {
            d[i] = Descriptor::new(d[i - 1].after(false), ny, 16);
        }
        self.base_end = if caps & (1 << 45) != 0 {
            d[4] = Descriptor::new(d[3].after(true), ny, 32);
            4
        } else {
            3
        };
        let last = d[self.base_end];
        if last.end_words() > u64::from(words) {
            return Err(LayoutError::BaseCapacity);
        }
        let mut exact =
            shape.nodes.checked_mul(x).is_some() && shape.nodes.checked_mul(y).is_some();
        if let Some(ext) = extension {
            let factor = match y {
                0..=3 => 1,
                4 => 2,
                _ => 4,
            };
            self.words = words.wrapping_mul(factor);
            // Descriptor +5e4h precedes +5d8h in allocation order.
            d[5] = Descriptor::new(last.after(true), x.wrapping_mul(4), 32);
            d[6] = Descriptor::new(d[5].after(false), x, 32);
            d[7] = Descriptor::new(d[6].after(false) & !7, x, 32);
            d[8] = Descriptor::new(d[7].after(false), 1, 32);
            d[10] = Descriptor::new(d[8].after(true), y, 32);
            d[9] = Descriptor::new(d[10].after(false), ny.wrapping_mul(y), 32);
            d[11] = Descriptor::new(d[9].after(false), ext.rows.wrapping_mul(ext.columns), 4);
            let tail = if caps & (1 << 19) != 0 {
                d[12] = Descriptor::new(d[11].after(true), y.wrapping_mul(2), 32);
                d[12]
            } else {
                d[11]
            };
            if tail.end_words() > u64::from(self.words) {
                return Err(LayoutError::ExtensionCapacity);
            }
            exact &= words.checked_mul(factor).is_some()
                && x.checked_mul(4).is_some()
                && ny.checked_mul(y).is_some()
                && ext.rows.checked_mul(ext.columns).is_some()
                && (caps & (1 << 19) == 0 || y.checked_mul(2).is_some())
                && d[5..12]
                    .iter()
                    .all(|s| s.end_words() <= u64::from(self.words));
        }
        self.addressable = exact
            && self.words.checked_mul(4).is_some()
            && d[..=self.base_end]
                .iter()
                .all(|s| s.end_words() <= u64::from(words));
        Ok(())
    }

    /// 1418b5273..538a, after startup admission, with stable dimensions
    /// shared by the adapter and table owner. The callback takes a DWORD
    /// index and a value. Finish the gate pass before any +538 clears.
    /// Channel creation and resume must not rerun this cold phase.
    pub fn cold_stores(&self, mapped_bytes: u64, mut write: impl FnMut(u32, u32)) -> Option<()> {
        if !self.addressable || u64::from(self.capacity_bytes()) > mapped_bytes {
            return None;
        }
        // initialize checked products and every active descriptor's end.
        // Both passes flatten node then member, independent of EF8.
        let count = self.shape.nodes * self.shape.members;
        for rank in 0..count {
            write(self.descriptors[2].word(rank), 0xfeed);
        }
        if self.base_end == 4 {
            for rank in 0..count {
                write(self.descriptors[4].word(rank), 0);
            }
        }
        Some(())
    }

    /// 140df6d80 and 140e4cae7. The channel supplies its own view of
    /// the scheduler allocation. The singleton is common to GR and
    /// compute, independent of the channel ordinal and member.
    pub fn notify_address(&self, mode: u32, view: u64, mapped_bytes: u64) -> Option<u64> {
        if !self.extended || !self.addressable || !matches!(mode, 1 | 4) || view == 0 {
            return None;
        }
        let d = self.descriptors[8];
        let bytes = mapped_bytes.min(u64::from(self.capacity_bytes()));
        if d.count != 1 || d.stride_bytes != 32 || d.end_words() * 4 > bytes {
            return None;
        }
        let offset = d.byte_offset(0, bytes)?;
        view.checked_add(offset + 31)?;
        view.checked_add(offset)
    }

    /// DA8440 uses a member as the engine column of DFB7D0. Check
    /// both domains before granting an address from the mapping.
    pub(super) fn member_completion(
        &self,
        node: u16,
        member: u32,
        slot: u32,
        mapped_bytes: u64,
    ) -> Option<u64> {
        if slot >= self.shape.members {
            return None;
        }
        self.offsets(u32::from(node), slot, member, mapped_bytes)
            .map(|o| o.completion)
    }

    /// DFB680 uses member coordinates independently of the engine count.
    pub fn gate_offset(&self, node: u32, member: u32, mapped_bytes: u64) -> Option<u64> {
        if !self.addressable || node >= self.shape.nodes || member >= self.shape.members {
            return None;
        }
        let rank = node * self.shape.members + member;
        self.descriptors[2].byte_offset(rank, mapped_bytes.min(u64::from(self.capacity_bytes())))
    }

    /// 140dfb7d0 uses the engine dimension. The other three selectors
    /// use members. Guard each coordinate before flattening so an invalid
    /// column cannot alias a valid row on the next node.
    pub fn offsets(
        &self,
        node: u32,
        engine: u32,
        member: u32,
        mapped_bytes: u64,
    ) -> Option<Offsets> {
        let t = self.shape;
        if !self.addressable || node >= t.nodes || engine >= t.engines || member >= t.members {
            return None;
        }
        let x = node * t.engines + engine;
        let y = node * t.members + member;
        let span = mapped_bytes.min(u64::from(self.capacity_bytes()));
        let d = &self.descriptors;
        Some(Offsets {
            completion: d[0].byte_offset(x, span)?,
            preemption: d[1].byte_offset(y, span)?,
            gate: self.gate_offset(node, member, span)?,
            early: d[3].byte_offset(y, span)?,
        })
    }
}
