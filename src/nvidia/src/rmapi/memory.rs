//! 621.01 private RM heap operations. The adapter calls 140E34EE0
//! directly. Only the separate 140E33650 entry requires a private range.
use super::process::transport::{release, send_memory, Single};
use crate::mmu::activation::Handles;
use nv_win_abi::NvStatus;

pub mod aliases;
pub mod control;
pub mod legacy;
pub mod local;
pub mod mapping;
pub mod objects;
pub mod padding;
pub mod public;
pub mod system;
pub mod windows;

pub type Packet = [u8; 184];

/// A page allocation, a pinned user range, or a kernel mapping created by the operating system.
pub type OsToken = u64;

/// In-place `#![no_std]` O(N log N) heapsort by key (zero allocation, matches `nvdriver`).
pub fn heapsort_by_key<T, K: Ord>(items: &mut [T], key: impl Fn(&T) -> K) {
    let n = items.len();
    let sift_down = |a: &mut [T], mut root: usize, end: usize| loop {
        let left = root * 2 + 1;
        if left >= end {
            break;
        }
        let mut largest = root;
        if key(&a[left]) > key(&a[largest]) {
            largest = left;
        }
        let right = left + 1;
        if right < end && key(&a[right]) > key(&a[largest]) {
            largest = right;
        }
        if largest == root {
            break;
        }
        a.swap(root, largest);
        root = largest;
    };
    let mut start = n / 2;
    while start > 0 {
        start -= 1;
        sift_down(items, start, n);
    }
    let mut end = n;
    while end > 1 {
        end -= 1;
        items.swap(0, end);
        sift_down(items, 0, end);
    }
}

pub const PAGE_4K: u64 = 0x1000;
pub const PAGE_64K: u64 = 0x1_0000;
pub const PAGE_128K: u64 = 0x2_0000;
pub const PAGE_2M: u64 = 0x20_0000;

/// Per-GPU MMU page geometry for RM memory allocations (`memmgrDeterminePageSize_IMPL`,
/// `memmgrAllocDetermineAlignment_GM107`, `kgmmuIsHugePageSupported`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageGeometry {
    /// Big page size in bytes (`PAGE_128K` on GM10x, `PAGE_64K` on GM20x and Pascal+).
    pub big_page: u64,
    /// Whether 2 MiB huge pages are supported (`false` on MMU v1 / Maxwell, `true` on MMU v2/v3).
    pub huge_page: bool,
}

impl PageGeometry {
    /// MMU v2/v3 default (Pascal+): 64 KiB big pages and 2 MiB huge pages.
    pub const V2_DEFAULT: Self = Self {
        big_page: PAGE_64K,
        huge_page: true,
    };
    /// GM10x (Maxwell 1) default: 128 KiB big pages, no 2 MiB huge pages.
    pub const MAXWELL_128K: Self = Self {
        big_page: PAGE_128K,
        huge_page: false,
    };
    /// GM20x (Maxwell 2) default: 64 KiB big pages, no 2 MiB huge pages.
    pub const MAXWELL_64K: Self = Self {
        big_page: PAGE_64K,
        huge_page: false,
    };
}

/// Inclusive physical byte range `[base, last]` of allocatable video memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoRegion {
    pub base: u64,
    pub last: u64,
}

pub(in crate::rmapi) fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

pub(in crate::rmapi) fn put(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

pub(in crate::rmapi) fn context(object: u64) -> [u8; 40] {
    let mut b = [0; 40];
    put(&mut b, 0, 2);
    put(&mut b, 4, 1);
    b[8..16].copy_from_slice(&object.to_le_bytes());
    b
}

// 141960260 gates the allocation context independently of the object
// passed to the release service.
pub(in crate::rmapi) fn allocation_object(
    object: u64,
    kind: u32,
    version: u32,
    reload: impl FnOnce() -> u32,
) -> u64 {
    if object == 0 || !matches!(kind, 1 | 4) {
        return 0;
    }
    let version = if version == 0 { reload() } else { version };
    if version >= 0x2500 {
        object
    } else {
        0
    }
}

/// At 141960260 the parameters stay pinned through the synchronous service
/// call. The service writes its result separately from the request.
pub(in crate::rmapi) fn class_packet(
    client: u32,
    parent: u32,
    handle: u32,
    class: u32,
    parameters: Option<&[u8]>,
) -> [u8; 48] {
    let mut packet = [0; 48];
    put(&mut packet, 0, client);
    put(&mut packet, 4, parent);
    put(&mut packet, 8, handle);
    put(&mut packet, 12, class);
    if let Some(b) = parameters {
        packet[16..24].copy_from_slice(&(b.as_ptr() as usize as u64).to_le_bytes());
    }
    put(&mut packet, 40, NvStatus::NOT_SUPPORTED.0);
    packet
}

/// 14015D530. The signed short precedes even the operation lookup.
/// No client, object or memory accounting is touched on either failure.
pub fn operation(b: &Packet) -> Result<u32, NvStatus> {
    if i16::from_le_bytes([b[16], b[17]]) > 0 {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    match word(b, 8) {
        op @ (2 | 3 | 5 | 6 | 14 | 15 | 16 | 18 | 19 | 20 | 27) => Ok(op),
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

/// The in/out arguments of the allocation callback at context slot zero.
/// The provider, not the request encoder, owns resource construction.
pub struct Allocation<'a> {
    pub client: u32,
    pub device: u32,
    pub handle: &'a mut u32,
    pub class: u32,
    pub parameters: &'a mut [u8; 128],
}

/// 14015C9D0. Invoked only for a selected operation 2. Return the actual
/// backend status to the dispatcher, which owns the status field at +14.
#[inline(never)]
pub fn allocate(b: &mut Packet, provider: impl FnOnce(Allocation<'_>) -> NvStatus) -> NvStatus {
    let flags = word(b, 0x34);
    let class = if flags & 0x80000 != 0 {
        0x50a0
    } else if word(b, 0x38) & 0x0600_0000 != 0 {
        0x3e
    } else {
        0x40
    };
    let mut p = [0; 128];
    p[0..4].copy_from_slice(&b[0x28..0x2c]);
    p[4..12].copy_from_slice(&b[0x30..0x38]);
    p[12..20].copy_from_slice(&b[0x4c..0x54]);
    p[0x18..0x1c].copy_from_slice(&b[0x38..0x3c]);
    p[0x1c..0x20].copy_from_slice(&b[0x90..0x94]);
    p[0x20..0x2c].copy_from_slice(&b[0x3c..0x48]);
    if flags & 0x20000 != 0 {
        p[0x30..0x40].copy_from_slice(&b[0x80..0x90]);
    }
    p[0x40..0x68].copy_from_slice(&b[0x58..0x80]);
    p[0x68..0x6c].copy_from_slice(&b[0x94..0x98]);
    p[0x6c..0x70].copy_from_slice(&b[0x0c..0x10]);
    p[0x78..0x7c].copy_from_slice(&b[0x98..0x9c]);
    put(b, 0x48, 0x100);
    let mut handle = if flags & 0x4000 != 0 {
        word(b, 0x2c)
    } else {
        0
    };
    let status = provider(Allocation {
        client: word(b, 0),
        device: word(b, 4),
        handle: &mut handle,
        class,
        parameters: &mut p,
    });
    // Failure still publishes the returned handle and selected fields.
    // The input at +60 (parameters +48) does not get copied back.
    put(b, 0x2c, handle);
    b[0x58..0x60].copy_from_slice(&p[0x40..0x48]);
    b[0x68..0x80].copy_from_slice(&p[0x50..0x68]);
    b[0x38..0x3c].copy_from_slice(&p[0x18..0x1c]);
    b[0x90..0x94].copy_from_slice(&p[0x1c..0x20]);
    b[0x3c..0x48].copy_from_slice(&p[0x20..0x2c]);
    b[0x94..0x98].copy_from_slice(&p[0x68..0x6c]);
    b[0x18..0x28].fill(0);
    status
}

/// 14015CF00. The parent in the request is not passed to the callback.
pub fn free(b: &Packet, provider: impl FnOnce(u32, u32) -> NvStatus) -> NvStatus {
    if word(b, 0x30) & 1 == 0 {
        return NvStatus::INVALID_ARGUMENT;
    }
    provider(word(b, 0), word(b, 0x2c))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resource {
    /// 1418C65A2, after layout initialization.
    Scheduler { mode: u32, words: u32 },
    /// 1418A82E4, the D021-clear branch with a separate DMA alias.
    Padding,
}

/// Allocation policy from the owning adapter, sampled before dispatch.
#[derive(Clone, Copy)]
pub struct Policy {
    pub capabilities: u64,
    pub global_enabled: bool,
    pub adapter_enabled: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Blocked,
    Provider(NvStatus),
}

/// The primary handle is published before mapping. Keep the returned
/// extent separate from the logical length, even on a single adapter.
#[must_use]
#[derive(Debug)]
pub struct Backing {
    owner: Handles,
    tag: u32,
    handle: u32,
    extent: u64,
}

fn heap_request(tag: u32, seed: u32, flags: u32, attributes: u32, bytes: u32) -> Packet {
    let mut b = [0; 184];
    put(&mut b, 8, 2);
    put(&mut b, 0x28, tag);
    put(&mut b, 0x2c, seed);
    put(&mut b, 0x34, flags);
    put(&mut b, 0x38, attributes);
    put(&mut b, 0x58, bytes);
    put(&mut b, 0x90, 8);
    b
}

impl Resource {
    /// 140E34EE0 with one owner row, argument four true and no auxiliary output.
    #[inline(never)]
    pub fn acquire(
        self,
        p: &mut impl Single,
        owner: Handles,
        policy: Policy,
    ) -> Result<Backing, Failure> {
        let (tag, seed, flags, mut attributes, bytes) = match self {
            Self::Scheduler { mode, words } => {
                let (flags, mut attrs) = match mode {
                    1 => (0x14004, 0),
                    0x40 => (0x4004, 0x2a00_0000),
                    _ => (0x4004, 0x4a00_0000),
                };
                if policy.capabilities & (1 << 17) != 0 {
                    attrs |= 0x80_0000;
                }
                (0x4c44_444d, 0xff00_00fa, flags, attrs, words << 2)
            }
            Self::Padding => (0xff08_000b, 0xff00_00ff, 0x1400c, 0x80_0000, 0x2000),
        };
        if policy.capabilities & (1 << 53) != 0 && policy.global_enabled && policy.adapter_enabled {
            attributes |= 0x4000;
        }
        let mut b = heap_request(tag, seed, flags, attributes, bytes);
        match send_memory(p, owner, &mut b) {
            None => Err(Failure::Blocked),
            Some(NvStatus::OK) => Ok(Backing {
                owner,
                tag,
                handle: word(&b, 0x2c),
                extent: u64::from_le_bytes(b[0x58..0x60].try_into().unwrap()),
            }),
            Some(status) => Err(Failure::Provider(status)),
        }
    }
}

impl Backing {
    pub fn handle(&self) -> u32 {
        self.handle
    }
    pub fn extent(&self) -> u64 {
        self.extent
    }

    /// 140E35910, one member. The caller must withdraw the aliases and
    /// quiesce DMA first. The separate pad DMA handle has its own release.
    pub fn release(self, p: &mut impl Single) -> Option<NvStatus> {
        self.release_inner(p)
    }

    fn release_inner(&self, p: &mut impl Single) -> Option<NvStatus> {
        release(p, core::iter::once(self.owner), self.tag, self.handle, 3)
    }
}

/// 1403D51E0 and 14015CF30. Each call operates on the caller's RM
/// namespace. The temporary's output handle starts at zero.
pub enum Info<'a> {
    Control {
        client: u32,
        object: u32,
        command: u32,
        parameters: &'a mut [u8],
    },
    Temporary {
        client: u32,
        device: u32,
        handle: &'a mut u32,
    },
    Release {
        client: u32,
        handle: u32,
    },
}

/// The owner supplies an exclusive 404h-byte control buffer. In the KMD
/// this is outside the kernel stack. The five outputs describe the same
/// query, including the values returned before a partial control failure.
#[inline(never)]
pub fn info(
    b: &mut Packet,
    scratch: &mut [u8; 0x404],
    mut send: impl FnMut(Info<'_>) -> NvStatus,
) -> NvStatus {
    let client = word(b, 0);
    let object = word(b, 4);
    let mut kind = [0; 16];
    put(&mut kind, 0, object);
    put(&mut kind, 4, 2);
    let status = send(Info::Control {
        client,
        object: client,
        command: 0xd02,
        parameters: &mut kind,
    });
    if status != NvStatus::OK {
        return status;
    }
    let (handle, temporary) = match word(&kind, 8) {
        0x2080 => (object, false),
        0x80 => {
            let mut sub = [0; 8];
            let status = send(Info::Control {
                client,
                object,
                command: 0x800293,
                parameters: &mut sub,
            });
            let h = word(&sub, 4);
            if status == NvStatus::OK && h != 0 {
                (h, false)
            } else {
                let mut handle = 0;
                let status = send(Info::Temporary {
                    client,
                    device: object,
                    handle: &mut handle,
                });
                if status != NvStatus::OK {
                    return status;
                }
                (handle, true)
            }
        }
        _ => return NvStatus::INVALID_ARGUMENT,
    };
    scratch.fill(0);
    put(scratch, 0, 6);
    for (i, id) in [0x16, 9, 0x10, 0x11, 0x12, 0x13].into_iter().enumerate() {
        put(scratch, 4 + 8 * i, id);
    }
    let status = send(Info::Control {
        client,
        object: handle,
        command: 0x20801303,
        parameters: scratch,
    });
    let bytes = |at| u64::from(word(scratch, at)) << 10;
    b[0x40..0x48].copy_from_slice(&bytes(32).to_le_bytes());
    b[0x20..0x28].copy_from_slice(&bytes(8).to_le_bytes());
    b[0x38..0x40].copy_from_slice(&bytes(40).to_le_bytes());
    b[0x18..0x20].copy_from_slice(&(bytes(16) + bytes(24)).to_le_bytes());
    b[0x30..0x38].copy_from_slice(&bytes(48).to_le_bytes());
    if temporary {
        send(Info::Release { client, handle });
    }
    status
}
