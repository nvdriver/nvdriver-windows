//! Per-process root binding and eviction. The active marker belongs to a
//! physical adapter inside an address space. Context admission is separate.
//! 621.01, 14191e820, 14191f300, 1419a16b0, 1419a23e0, 1419a29f0.
use super::wddm::AddressWidth;
use core::ops::RangeInclusive;
use nv_win_abi::NtStatus;

const QUERY_DIRECTORIES: u32 = 0x90f1_0102;
const UPDATE_DIRECTORY: u32 = 0x90f1_0106;
const INVALIDATE: u32 = 0x2080_2502;
const SET_VIRTUAL_ROOT: u32 = 0x0080_1816;
pub const DIRECTORY_QUERY_SIZE: usize = 0x2c8;
const ENTRY_SHIFT: u32 = 29;
const PAGE_ENTRIES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrivateRange {
    pub start: u64,
    pub bytes: u64,
}
impl PrivateRange {
    /// Constructor descriptor, after the WDDM flags have been translated.
    pub const fn new(descriptor: u8) -> Self {
        match descriptor & 9 {
            8 => Self {
                start: 1 << 32,
                bytes: 1 << 30,
            },
            9 => Self {
                start: 1 << 29,
                bytes: 1 << 30,
            },
            _ => Self {
                start: 0,
                bytes: 1 << 36,
            },
        }
    }
    /// Host RM 90f1h class parameters. A separately owned firmware object
    /// requires its own provider translation.
    pub fn allocation(self) -> [u8; 0x38] {
        let mut out = [0; 0x38];
        put32(&mut out, 4, 5);
        put64(&mut out, 8, self.bytes);
        put64(&mut out, 0x20, 0x10000);
        put64(&mut out, 0x28, self.start);
        out
    }
    pub fn indices(self) -> Option<RangeInclusive<u32>> {
        let hi = self.start.checked_add(self.bytes.checked_sub(1)?)? >> ENTRY_SHIFT;
        Some(u32::try_from(self.start >> ENTRY_SHIFT).ok()?..=u32::try_from(hi).ok()?)
    }
    /// The current interval is inclusive and can be only part of the update.
    pub fn notify_eviction(self, level: u32, flags: u32, first: u32, last: u32) -> bool {
        level == 2
            && flags & 4 != 0
            && self
                .indices()
                .is_some_and(|r| (first..=last).contains(r.end()))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Page {
    pub address: u64,
    pub local: bool,
}

/// An alternate backing bank can override the aperture separately from
/// the cache attributes (1419a1ccd).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Alternate {
    pub address: u64,
    pub kind: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct RootPolicy {
    pub width: AddressWidth,
    pub virtual_gpu: bool,
    pub capability_67: bool,
    pub format_v3: bool,
    pub second_bank: bool,
}
impl RootPolicy {
    const fn virtual_root(self) -> bool {
        self.virtual_gpu && !self.capability_67
    }

    /// Attributes from 1419a6640 and 14199f6c0, frame insertion from
    /// 1419a72f0 and 1419a2980. Aperture and locality are distinct inputs.
    fn entry(self, frame: u64, local: bool, aperture: u32) -> u64 {
        let ap = u64::from(aperture) << 1;
        if self.format_v3 {
            ((frame & 0xff_ffff_ffff) << 12) | (if local { 2 } else { 3 } << 3) | ap
        } else {
            ((frame & 0x1ff_ffff) << 8) | 0x20 | (u64::from(!local) << 3) | ap
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct RootOwner {
    pub policy: RootPolicy,
    pub range: PrivateRange,
    /// Resolved RM handles for this adapter, after per-array index selection.
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    pub space: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct BindRoot {
    pub segment: u32,
    pub offset: u64,
    pub channel_handles: Option<[u32; 3]>,
    pub alternate: Option<Alternate>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RootBank {
    pub active: bool,
    pub upper: Page,
    pub original_entry: u64,
    pub address: u64,
}

/// A temporary 4 KiB mapping returned by the adapter's memory provider.
pub trait DirectoryPage {
    fn read(&self, index: usize) -> u64;
    fn write(&mut self, index: usize, value: u64);
}

/// Calls target the bank's physical adapter. Successful maps must be
/// released in the same order in which they were acquired.
pub trait RootIo {
    type Mapping: DirectoryPage;
    fn segment_base(&mut self, segment: u32) -> u64;
    fn local_segment(&mut self, segment: u32) -> bool;
    fn map(&mut self, page: Page) -> Option<Self::Mapping>;
    fn unmap(&mut self, mapping: Self::Mapping);
    fn control(&mut self, client: u32, object: u32, command: u32, params: &mut [u8]) -> bool;
}

fn aperture(local: bool) -> u32 {
    if local {
        1
    } else {
        3
    }
}
fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn directory(b: &[u8; DIRECTORY_QUERY_SIZE], n: usize) -> Page {
    let at = 0x78 + 0x70 * n;
    let mut a = [0; 8];
    a.copy_from_slice(&b[at..at + 8]);
    Page {
        address: u64::from_le_bytes(a),
        local: b[at + 8..at + 12] == 1u32.to_le_bytes(),
    }
}

impl RootBank {
    /// The large request reuses caller storage so the kernel stack does not
    /// need to hold a query, three mapped-page guards and a final control.
    pub fn bind(
        &mut self,
        io: &mut impl RootIo,
        owner: RootOwner,
        request: BindRoot,
        scratch: &mut [u8; DIRECTORY_QUERY_SIZE],
    ) -> NtStatus {
        if self.active {
            return NtStatus::SUCCESS;
        }
        let root = io
            .segment_base(request.segment)
            .wrapping_add(request.offset);
        let Some(range) = owner.range.indices() else {
            return NtStatus::INVALID_PARAMETER;
        };
        if owner.policy.virtual_root() {
            let Some(handles) = request.channel_handles else {
                return NtStatus::SUCCESS;
            };
            let p = &mut scratch[..0x28];
            p.fill(0);
            put64(p, 0, root);
            for (i, v) in [
                7,
                1,
                *range.start(),
                *range.end(),
                owner.space,
                handles[0],
                handles[1],
                handles[2],
            ]
            .into_iter()
            .enumerate()
            {
                put32(p, 8 + i * 4, v);
            }
            if !io.control(owner.client, owner.device, SET_VIRTUAL_ROOT, p) {
                return NtStatus::INVALID_PARAMETER;
            }
            self.active = true;
            return NtStatus::SUCCESS;
        }
        // Every process-constructor range fits the single mapped page.
        if *range.end() as usize >= PAGE_ENTRIES {
            return NtStatus::INVALID_PARAMETER;
        }
        scratch.fill(0);
        put64(scratch, 0x10, 4096);
        if !io.control(owner.client, owner.space, QUERY_DIRECTORIES, scratch) {
            return NtStatus::INVALID_PARAMETER;
        }
        let k = 1 + usize::from(owner.policy.format_v3);
        let dst = directory(scratch, k);
        let src = directory(scratch, k + 1);
        let target = Page {
            address: root,
            local: io.local_segment(request.segment),
        };
        let Some(mut upper) = io.map(dst) else {
            return NtStatus::INVALID_PARAMETER;
        };
        let source = io.map(src);
        // The caller map is attempted even when the private source failed.
        let mut caller = io.map(target);
        let mut status = NtStatus::INVALID_PARAMETER;
        if let (Some(from), Some(to)) = (&source, &mut caller) {
            self.upper = dst;
            self.original_entry =
                owner
                    .policy
                    .entry(src.address >> 12, src.local, aperture(src.local));
            self.address = root;
            self.active = true;
            for j in range {
                to.write(j as usize, from.read(j as usize));
            }
            program(&mut upper, owner.policy, target, request.alternate);
            status = publish(io, owner, target, scratch);
        }
        io.unmap(upper);
        if let Some(v) = source {
            io.unmap(v);
        }
        if let Some(w) = caller {
            io.unmap(w);
        }
        status
    }

    /// The update worker continues to encode entries even if withdrawal
    /// fails. Only a successful withdrawal permits binding a different root.
    pub fn withdraw(&mut self, io: &mut impl RootIo, owner: RootOwner) -> NtStatus {
        if !self.active {
            return NtStatus::SUCCESS;
        }
        if owner.policy.virtual_root() {
            let mut p = [0; 0x28];
            put32(&mut p, 0x18, owner.space);
            if !io.control(owner.client, owner.device, SET_VIRTUAL_ROOT, &mut p) {
                return NtStatus::INVALID_PARAMETER;
            }
        } else {
            let Some(mut page) = io.map(self.upper) else {
                return NtStatus::INVALID_PARAMETER;
            };
            page.write(0, self.original_entry);
            for j in 1..owner.policy.width.root_pages() {
                page.write(j, 0);
            }
            io.unmap(page);
        }
        self.active = false;
        NtStatus::SUCCESS
    }
}

fn program(
    upper: &mut impl DirectoryPage,
    policy: RootPolicy,
    root: Page,
    alternate: Option<Alternate>,
) {
    let count = policy.width.root_pages();
    let write = |page: &mut _, start, addr: u64, local, ap| {
        for j in 0..count {
            DirectoryPage::write(
                page,
                start + j,
                policy.entry((addr >> 12) + j as u64, local, ap),
            );
        }
    };
    write(upper, 0, root.address, root.local, aperture(root.local));
    if policy.second_bank {
        if let Some(alt) = alternate {
            write(
                upper,
                count,
                alt.address,
                false,
                if alt.kind == 2 { 3 } else { 1 },
            );
        } else {
            write(upper, count, root.address, root.local, aperture(root.local));
        }
    }
}

fn publish(
    io: &mut impl RootIo,
    owner: RootOwner,
    root: Page,
    scratch: &mut [u8; DIRECTORY_QUERY_SIZE],
) -> NtStatus {
    let p = &mut scratch[..16];
    for (i, v) in [owner.client, owner.device, 0, owner.space]
        .into_iter()
        .enumerate()
    {
        put32(p, i * 4, v);
    }
    let _ = io.control(owner.client, owner.subdevice, INVALIDATE, p);
    let p = &mut scratch[..0xb8];
    p.fill(0);
    put64(p, 8, 4096);
    put64(p, 16, 1);
    put32(p, 0x20, 1);
    put64(p, 0x28, root.address);
    put64(p, 0x30, 4096);
    put32(p, 0x38, aperture(root.local));
    p[0x3c] = ENTRY_SHIFT as u8;
    if io.control(owner.client, owner.space, UPDATE_DIRECTORY, p) {
        NtStatus::SUCCESS
    } else {
        NtStatus::INVALID_PARAMETER
    }
}
