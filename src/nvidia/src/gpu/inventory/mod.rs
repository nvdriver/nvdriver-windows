//! RM GPU children and public class registrations for GB202, driver 621.01.
//! Creation, the four phase lists and the active class database have
//! independent order and lifetime. A class ID can have several owners.
mod gb202;

use nv_win_abi::NvStatus;

const NO_STORAGE: NvStatus = NvStatus(0x51);
const SHORT: NvStatus = NvStatus(0x3a);
pub const INACTIVE: u32 = 0xb33b1500;
pub const GPU: u32 = 0x7ef3cb00;

/// `140103740`. Return zeroed, privately owned bytes of the requested
/// length. The buffer must release its storage on drop.
pub trait Storage {
    type Buffer: AsRef<[u8]> + AsMut<[u8]>;
    fn allocate(&mut self, bytes: usize) -> Option<Self::Buffer>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Early,
    Main,
}

/// Constructor input to 140122310, including absent classes. Retain the
/// slot ordinal since construction order differs from destruction order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub key: u32,
    pub slot: u16,
    pub eligible: bool,
}

struct ChildClass {
    class: u32,
    offset: u16,
    requests: u8,
    instances: u8,
    positions: Option<[u8; 4]>,
}
impl ChildClass {
    const fn new(
        class: u32,
        offset: u16,
        requests: u8,
        instances: u8,
        positions: Option<[u8; 4]>,
    ) -> Self {
        Self {
            class,
            offset,
            requests,
            instances,
            positions,
        }
    }
}
/// 140120FD0 issues 11 requests before intermediate setup, then 187.
pub fn requests(pass: Pass) -> impl Iterator<Item = Request> {
    let (early, main) = gb202::REQUESTS.split_at(11);
    let groups = match pass {
        Pass::Early => early,
        Pass::Main => main,
    };
    groups.iter().flat_map(|class| {
        (0..class.requests).map(move |i| Request {
            key: class.class << 8 | u32::from(i),
            slot: (class.offset - 0x21d0) / 8 + u16::from(i),
            eligible: i < class.instances,
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Order {
    Initialize,
    Load,
    Unload,
    Destroy,
}
impl Order {
    const ALL: [Self; 4] = [Self::Initialize, Self::Load, Self::Unload, Self::Destroy];
    fn populate(self, bytes: &mut [u8]) {
        let slots = bytes.as_chunks_mut::<4>().0;
        for c in gb202::REQUESTS {
            let Some(order) = c.positions else { continue };
            for i in 0..c.instances {
                let index = if matches!(self, Self::Unload | Self::Destroy) {
                    c.instances - 1 - i
                } else {
                    i
                };
                let position = usize::from(order[self as usize] + index);
                slots[position] = (c.class << 8 | u32::from(i)).to_le_bytes();
            }
        }
    }
}

struct Registration {
    child: u32,
    instances: u8,
    public: &'static [u32],
}
impl Registration {
    const fn new(child: u32, instances: u8, public: &'static [u32]) -> Self {
        Self {
            child,
            instances,
            public,
        }
    }
}
fn registrations() -> impl Iterator<Item = Binding> {
    gb202::BINDINGS.iter().flat_map(|b| {
        b.public.iter().flat_map(move |&class| {
            (0..b.instances).map(move |index| Binding {
                class,
                owner: b.child << 8 | u32::from(index),
            })
        })
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub class: u32,
    pub owner: u32,
}
impl Binding {
    /// Lookup in the GB202 registration template. The caller selects the
    /// owner from the attached engine set, not from the public class ID.
    pub(crate) fn gb202(class: u32, owner: u32) -> Option<Self> {
        gb202::BINDINGS
            .iter()
            .find(|r| {
                r.child == owner >> 8 && r.instances > owner as u8 && r.public.contains(&class)
            })
            .map(|_| Self { class, owner })
    }

    /// Resolve a public class against a selected FIFO engine. The
    /// registration must match both fields (140282430).
    pub(crate) fn for_engine(class: u32, selector: u32) -> Option<Self> {
        let &(base, family, _) = ENGINES
            .iter()
            .find(|&&(base, _, n)| selector.wrapping_sub(base) < n)?;
        Self::gb202(class, (family << 8) | (selector - base))
    }

    /// 14012B3F0 searches all 57 rows, including the four rows omitted
    /// by the *enumeration* at 14012B250. No class equality is required.
    pub fn engine_selector(self) -> Option<u32> {
        let instance = self.owner & 0xff;
        for &(start, family, count) in ENGINES {
            if self.owner >> 8 == family && instance < count {
                return Some(start + instance);
            }
        }
        match self.owner {
            0x23486d00 => Some(0x33),
            0xf3d72200 => Some(0x34),
            0x8a20bf00 => Some(0x35),
            0xf3e15500 => Some(0x32),
            _ => None,
        }
    }

    fn read(bytes: &[u8; 8]) -> Self {
        let words = bytes.as_chunks::<4>().0;
        Self {
            class: u32::from_le_bytes(words[0]),
            owner: u32::from_le_bytes(words[1]),
        }
    }
    fn write(self, bytes: &mut [u8; 8]) {
        bytes[..4].copy_from_slice(&self.class.to_le_bytes());
        bytes[4..].copy_from_slice(&self.owner.to_le_bytes());
    }
    fn active(self) -> bool {
        self.class != u32::MAX && self.owner != INACTIVE
    }
}

fn allocate<S: Storage>(pool: &mut S, n: usize) -> Result<S::Buffer, NvStatus> {
    pool.allocate(n)
        .filter(|b| b.as_ref().len() == n)
        .ok_or(NO_STORAGE)
}

/// The owner of F20,F28,F30,F38,F10 and the separately filtered F48.
/// Fields drop in 140122902 and 1402823B0 order on a partial or full exit.
pub struct Inventory<B> {
    init: Option<B>,
    destroy: Option<B>,
    load: Option<B>,
    unload: Option<B>,
    raw: Option<B>,
    engines: Option<B>,
    engine_count: usize,
    active: Option<B>,
    suppressed: Option<B>,
    phase_count: usize,
    live_count: usize,
    checked: bool,
    cache_valid: bool,
}
impl<B> Default for Inventory<B> {
    fn default() -> Self {
        Self {
            init: None,
            destroy: None,
            load: None,
            unload: None,
            raw: None,
            engines: None,
            engine_count: 0,
            active: None,
            suppressed: None,
            phase_count: 0,
            live_count: 0,
            checked: false,
            cache_valid: false,
        }
    }
}
impl<B: AsRef<[u8]> + AsMut<[u8]>> Inventory<B> {
    fn array(&self, order: Order) -> Option<&B> {
        match order {
            Order::Initialize => self.init.as_ref(),
            Order::Destroy => self.destroy.as_ref(),
            Order::Load => self.load.as_ref(),
            Order::Unload => self.unload.as_ref(),
        }
    }
    fn array_mut(&mut self, order: Order) -> &mut Option<B> {
        match order {
            Order::Initialize => &mut self.init,
            Order::Destroy => &mut self.destroy,
            Order::Load => &mut self.load,
            Order::Unload => &mut self.unload,
        }
    }
    pub fn order(&self, order: Order) -> impl Iterator<Item = u32> + '_ {
        self.array(order)
            .map_or(&[][..], AsRef::as_ref)
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
    }
    pub const fn phase_count(&self) -> usize {
        self.phase_count
    }
    pub fn registered(&self) -> impl ExactSizeIterator<Item = Binding> + '_ {
        self.raw
            .as_ref()
            .map_or(&[][..], AsRef::as_ref)
            .as_chunks::<8>()
            .0
            .iter()
            .map(Binding::read)
    }
    pub fn active(&self) -> impl ExactSizeIterator<Item = Binding> + '_ {
        self.active
            .as_ref()
            .map_or(&[][..], AsRef::as_ref)
            .as_chunks::<8>()
            .0[..self.live_count]
            .iter()
            .map(Binding::read)
    }
    pub const fn cache_valid(&self) -> bool {
        self.cache_valid
    }

    /// 14011E800. All four masked GB202 counts agree. F40 is set
    /// before allocation and remains set after an allocation failure.
    pub fn build_orders(&mut self, pool: &mut impl Storage<Buffer = B>) -> Result<(), NvStatus> {
        if self.init.is_some() {
            return Err(NvStatus::STATE_IN_USE);
        }
        self.phase_count = gb202::REQUESTS
            .iter()
            .filter(|c| c.positions.is_some())
            .map(|c| usize::from(c.instances))
            .sum();
        if let Err(status) = self.allocate_lists(pool) {
            self.init = None;
            self.destroy = None;
            self.load = None;
            self.unload = None;
            return Err(status);
        }
        Ok(())
    }
    fn allocate_lists(&mut self, pool: &mut impl Storage<Buffer = B>) -> Result<(), NvStatus> {
        for order in Order::ALL {
            let mut array = allocate(pool, self.phase_count * 4)?;
            order.populate(array.as_mut());
            *self.array_mut(order) = Some(array);
        }
        let mut table = allocate(pool, registrations().count() * 8)?;
        for (slot, binding) in table
            .as_mut()
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(registrations())
        {
            binding.write(slot);
        }
        self.raw = Some(table);
        Ok(())
    }

    /// `140282170`. The caller retains the orders even on failure here.
    pub fn build_active(&mut self, pool: &mut impl Storage<Buffer = B>) -> Result<(), NvStatus> {
        if self.active.is_some() {
            return Err(NvStatus::STATE_IN_USE);
        }
        if self.raw.is_none() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let count = self.registered().filter(|r| r.active()).count();
        let mut table = allocate(pool, count * 8)?;
        for (slot, binding) in table
            .as_mut()
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(self.registered().filter(|r| r.active()))
        {
            binding.write(slot);
        }
        self.active = Some(table);
        self.live_count = count;
        self.checked = false;
        self.cache_valid = false;
        Ok(())
    }

    /// 140282280, 1402822E0 and 140282350 compact the active prefix.
    /// The original table and inactive tail stay intact.
    pub fn remove(&mut self, filter: Filter) {
        if let Some(table) = self.active.as_mut() {
            let entries = table.as_mut().as_chunks_mut::<8>().0;
            let mut next = 0;
            for i in 0..self.live_count {
                if !filter.matches(Binding::read(&entries[i])) {
                    entries[next] = entries[i];
                    next += 1;
                }
            }
            self.live_count = next;
        }
        self.cache_valid = false;
    }

    /// 140281D40/E80/FD0. A class-only restore selects the first
    /// qualifying original registration. A pair or owner restore keeps
    /// registrations of a class together, even after intermediate erases.
    pub fn restore(&mut self, filter: Filter) {
        let (Some(raw), Some(active)) = (&self.raw, &mut self.active) else {
            return;
        };
        let entries = active.as_mut().as_chunks_mut::<8>().0;
        for original in raw.as_ref().as_chunks::<8>().0 {
            let b = Binding::read(original);
            if !b.active() || !filter.matches(b) {
                continue;
            }
            let live = &entries[..self.live_count];
            let mut at = self.live_count;
            let mut found = false;
            for (i, entry) in live.iter().enumerate() {
                let old = Binding::read(entry);
                if old.class == b.class {
                    if old == b || matches!(filter, Filter::Class(_)) {
                        found = true;
                        break;
                    }
                    at = i + 1;
                }
            }
            if !found {
                // Every insertion is a previously removed original pair.
                entries.copy_within(at..self.live_count, at + 1);
                entries[at] = *original;
                self.live_count += 1;
                self.cache_valid = false;
            }
            if !matches!(filter, Filter::Owner(_)) {
                break;
            }
        }
    }

    /// 14012A24F. The callback queries RmForceGridDisplayless only
    /// when the earlier gates permit it. F80 is independent of F81.
    pub fn filter_display(&mut self, inputs: DisplayInputs, force: impl FnOnce() -> Option<u32>) {
        if inputs.has_22b8
            || inputs.child_1722 == Some(false)
            || (!inputs.flag_5d93 && force() != Some(1))
        {
            self.remove(Filter::Class(0xa083));
        }
        if inputs.f80 {
            self.remove(Filter::Class(0xde))
        }
    }

    /// 1402826D0 tests raw active membership before suppression.
    pub fn contains(&self, class: u32) -> bool {
        self.active().any(|r| r.class == class)
    }

    /// 1402824BF caches even failed attempts. The callback is the
    /// byte-oriented SuppressClassList registry query (1401709B0).
    pub fn prepare_filter(
        &mut self,
        pool: &mut impl Storage<Buffer = B>,
        query: impl FnOnce(&mut [u8]) -> bool,
    ) {
        if self.checked {
            return;
        }
        self.checked = true;
        let Ok(mut input) = allocate(pool, 256) else {
            return;
        };
        if !query(input.as_mut()) {
            return;
        }
        let bytes = input.as_ref().split(|&x| x == 0).next().unwrap_or_default();
        if bytes.is_empty() {
            return;
        }
        let count = hex_values(bytes).count() + 1;
        let Ok(mut data) = allocate(pool, count * 4) else {
            return;
        };
        let words = data.as_mut().as_chunks_mut::<4>().0;
        words[0] = (count as u32).to_le_bytes();
        for (slot, value) in words[1..].iter_mut().zip(hex_values(bytes)) {
            *slot = value.to_le_bytes();
        }
        self.suppressed = Some(data);
    }
    pub fn suppressions(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.suppressed
            .as_ref()
            .map_or(&[][..], AsRef::as_ref)
            .as_chunks::<4>()
            .0
            .iter()
            .skip(1)
            .copied()
            .map(u32::from_le_bytes)
    }

    /// 140282480, after the first-query filter setup. The wildcard
    /// selects all owners. Compare only the previous accepted class.
    pub fn classes(&self, owner: u32) -> impl Iterator<Item = u32> + '_ {
        let mut previous = 0;
        self.active().filter_map(move |binding| {
            if (owner != INACTIVE && owner != binding.owner)
                || binding.class == previous
                || self.suppressions().any(|x| x == binding.class)
            {
                return None;
            }
            previous = binding.class;
            Some(previous)
        })
    }
    pub fn enumerate(
        &self,
        owner: u32,
        count: &mut u32,
        mut output: Option<&mut [u32]>,
    ) -> NvStatus {
        let mut status = NvStatus::OK;
        let mut used = 0;
        for id in self.classes(owner) {
            if let Some(out) = &mut output {
                if used < *count && (used as usize) < out.len() {
                    out[used as usize] = id
                } else {
                    status = SHORT
                }
            }
            used += 1;
        }
        if status == NvStatus::OK {
            *count = used
        }
        status
    }

    fn mark(&mut self, order: Order, key: u32) {
        if let Some(array) = self.array_mut(order) {
            for slot in array.as_mut().as_chunks_mut::<4>().0 {
                if u32::from_le_bytes(*slot) == key {
                    *slot = INACTIVE.to_le_bytes()
                }
            }
        }
    }
    /// 1401225F0 removes only load and unload callbacks.
    pub fn disable_load(&mut self, key: u32) {
        self.remove(Filter::Owner(key));
        self.mark(Order::Load, key);
        self.mark(Order::Unload, key);
    }
    /// `140122670`. On the protected path, preserve public registration
    /// and the cache even though the child no longer receives callbacks.
    pub fn disable(
        &mut self,
        key: u32,
        f80_or_f81: bool,
        protected: impl FnOnce(u32) -> bool,
    ) -> NvStatus {
        let preserve = f80_or_f81 && protected(key);
        if !preserve {
            self.remove(Filter::Owner(key))
        }
        for order in [
            Order::Load,
            Order::Unload,
            Order::Initialize,
            Order::Destroy,
        ] {
            self.mark(order, key)
        }
        if preserve {
            NvStatus::OK
        } else {
            self.refresh_engines()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Class(u32),
    Pair(Binding),
    Owner(u32),
}
impl Filter {
    fn matches(self, b: Binding) -> bool {
        match self {
            Self::Class(c) => c == b.class,
            Self::Pair(pair) => pair == b,
            Self::Owner(k) => k == b.owner,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayInputs {
    pub has_22b8: bool,
    /// None means the 22D0 child is absent.
    pub child_1722: Option<bool>,
    pub flag_5d93: bool,
    pub f80: bool,
}

// 140335150 advances past nonhex text, then stops at the end of
// the next run. An invocation on trailing separators contributes zero.
fn hex_values(mut bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    core::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        while bytes.first().is_some_and(|x| !x.is_ascii_hexdigit()) {
            bytes = &bytes[1..]
        }
        let mut value = 0u32;
        while let Some(&x) = bytes.first() {
            let Some(digit) = char::from(x).to_digit(16) else {
                break;
            };
            value = (value << 4) | digit;
            bytes = &bytes[1..];
        }
        Some(value)
    })
}

// Enabled rows of the 57 selector records consumed at 14012B250. Map
// first selector, child family and number of instances. Disabled rows
// 33h, 34h, 35h and 32h never generate queries.
const ENGINES: &[(u32, u32, u32)] = &[
    (1, 0xd334df, 8),
    (9, 0x793ceb, 20),
    (0x1d, 0x8f99e1, 8),
    (0x2e, 0x8dd911, 1),
    (0x25, 0xe97b6c, 4),
    (0x2d, 0x95a6f5, 1),
    (0x31, 0x28c408, 1),
    (0x36, 0x2b3a54, 8),
    (0x3e, 0xdd7bab, 2),
];

impl<B: AsRef<[u8]> + AsMut<[u8]>> Inventory<B> {
    /// 140126633, separate from allocating per-engine entries at B48.
    pub fn allocate_engines(
        &mut self,
        pool: &mut impl Storage<Buffer = B>,
    ) -> Result<(), NvStatus> {
        if self.engines.is_some() {
            return Err(NvStatus::STATE_IN_USE);
        }
        self.cache_valid = false;
        self.engines = Some(allocate(pool, 57 * 4)?);
        Ok(())
    }
    /// Refresh after preparing the class filter. Invalidation preserves
    /// the old bytes until this operation rewrites the active prefix.
    pub fn refresh_engines(&mut self) -> NvStatus {
        if self.engines.is_none() {
            return NvStatus(0x40);
        }
        if self.cache_valid {
            return NvStatus::OK;
        }
        self.engine_count = 0;
        for &(start, child, count) in ENGINES {
            for i in 0..count {
                if self.classes(child << 8 | i).next().is_some() {
                    if let Some(cache) = &mut self.engines {
                        cache.as_mut().as_chunks_mut::<4>().0[self.engine_count] =
                            (start + i).to_le_bytes();
                    }
                    self.engine_count += 1;
                }
            }
        }
        self.cache_valid = true;
        NvStatus::OK
    }
    /// 140120480 allows the 546F path to inspect the previous generation.
    pub fn supports_engine(&self, selector: u32, flag_546f: bool) -> bool {
        selector < 0x54
            && (flag_546f || self.cache_valid)
            && self.engine_ids().any(|id| id == selector)
    }
    pub fn engine_ids(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.engines
            .as_ref()
            .map_or(&[][..], AsRef::as_ref)
            .as_chunks::<4>()
            .0[..self.engine_count]
            .iter()
            .copied()
            .map(u32::from_le_bytes)
    }
}
