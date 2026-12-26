//! The RM portion of WDDM process creation and withdrawal. Windows
//! reservations precede this sequence. Neither an OS handle nor a page
//! directory supplied by VidMm is the GPU root returned by 00801809.
use super::{
    process::ProcessRanges,
    root::{RootOwner, RootPolicy},
};
use crate::paging::table::Root;

pub const ASSOCIATE: u32 = 0x0080_1812;
pub const QUERY: u32 = 0x0080_1809;
pub const RESERVE: u32 = 0x90f1_0103;
pub const RELEASE: u32 = 0x90f1_0104;
const MEMORY_OWNER: u32 = 0x4c44_444d;
const AUXILIARY: u32 = 0xff00_0010;
const MEMBERS: usize = 8;

/// 14191F300 uses the first row for every GPU when the client count is
/// one. The GPU index still selects a separate root and aperture.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Handles {
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
}

/// Values from the owning adapter, separate from per-process handles.
#[derive(Debug, Clone, Copy)]
pub struct Adapter {
    pub handle_bias: u32,
    pub private_shift: u32,
    /// Bit 80 of the bitmap at A+1C0 (second QWORD, bit 16).
    pub query_root: bool,
    /// A+D558 may be updated by the auxiliary allocator.
    pub extent: u64,
    /// A+667C is read again after a successful mapping.
    pub alias: u32,
}

/// Typed calls to the process's private RM interface. Device controls use
/// the owning process's client and never an external escape namespace.
/// Each mutable packet is the actual in/out memory for that operation.
pub enum Request<'a> {
    Allocate {
        owner: Handles,
        handle: u32,
        class: u32,
        packet: &'a mut [u8; 56],
    },
    Associate {
        owner: Handles,
        command: u32,
        packet: &'a mut [u8; 4],
    },
    Control {
        client: u32,
        object: u32,
        command: u32,
        packet: &'a mut [u8],
    },
    Auxiliary {
        owners: &'a [Handles],
        handle: u32,
        class: u32,
        flags: u32,
        extent: &'a mut u64,
    },
    Map {
        owners: &'a [Handles],
        alias: &'a mut u32,
        flags: u32,
        source: u32,
        extent: u64,
    },
    Memory {
        owners: &'a [Handles],
        packet: &'a mut [u8; 0xb8],
    },
    ReleaseMemory {
        owners: &'a [Handles],
        owner: u32,
        handle: u32,
    },
    Unmap {
        owners: &'a [Handles],
        alias: u32,
    },
    Free {
        owners: &'a [Handles],
        handle: u32,
        class: u32,
    },
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Failure {
    Members,
    Allocate,
    Associate,
    Reserve,
    Auxiliary,
    Map,
    Memory,
    Query,
}

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub struct Resources {
    pub space: u32,
    pub memory: u32,
    pub key: u64,
    pub auxiliary: u32,
    pub alias: u32,
}

/// One independently owned instance of the 14191E820 process state.
/// It is deliberately not Copy. Release using the same provider even
/// after partial initialization, and only after consumers have drained.
pub struct Registration {
    owner: [Handles; MEMBERS],
    count: usize,
    clients: usize,
    ranges: ProcessRanges,
    acquired: Resources,
    roots: [Root; MEMBERS],
    active: bool,
    queried: bool,
    flags: u8,
}

fn put32(b: &mut [u8], i: usize, value: u32) {
    b[i..i + 4].copy_from_slice(&value.to_le_bytes())
}
fn put64(b: &mut [u8], i: usize, value: u64) {
    b[i..i + 8].copy_from_slice(&value.to_le_bytes())
}
fn get32(b: &[u8], i: usize) -> u32 {
    let mut buf = [0; 4];
    buf.copy_from_slice(&b[i..i + 4]);
    u32::from_le_bytes(buf)
}
fn get64(b: &[u8], i: usize) -> u64 {
    let mut buf = [0; 8];
    buf.copy_from_slice(&b[i..i + 8]);
    u64::from_le_bytes(buf)
}

impl Registration {
    pub fn new(
        rows: &[Handles],
        members: usize,
        ranges: ProcessRanges,
        flags: u8,
    ) -> Result<Self, Failure> {
        if !(1..=MEMBERS).contains(&members) || (rows.len() != 1 && rows.len() != members) {
            return Err(Failure::Members);
        }
        let mut owner = [rows[0]; MEMBERS];
        owner[..rows.len()].copy_from_slice(rows);
        Ok(Self {
            owner,
            count: members,
            clients: rows.len(),
            ranges,
            flags,
            acquired: Resources::default(),
            roots: [Root {
                address: 0,
                aperture: 0,
            }; MEMBERS],
            active: false,
            queried: false,
        })
    }

    pub fn resources(&self) -> Resources {
        self.acquired
    }
    pub fn flags(&self) -> u8 {
        self.flags
    }
    pub fn active(&self) -> bool {
        self.active
    }

    /// Diagnostic state survives withdrawal. Do not use it for submission.
    pub fn last_query(&self, member: usize) -> Option<Root> {
        (member < self.count).then(|| self.roots[member])
    }

    pub fn invalidate_root(&self, member: usize) -> Option<Root> {
        if !self.active || !self.queried {
            return None;
        }
        self.last_query(member)
    }

    pub fn directory_owner(&self, member: usize, policy: RootPolicy) -> Option<RootOwner> {
        if !self.active || member >= self.count {
            return None;
        }
        let row = self.owner[member];
        Some(RootOwner {
            client: row.client,
            device: row.device,
            subdevice: row.subdevice,
            space: self.acquired.space,
            range: self.ranges.private,
            policy,
        })
    }

    fn end(&self) -> u64 {
        let span = self.ranges.private;
        span.start.wrapping_add(span.bytes).wrapping_sub(1)
    }

    fn range(&self, shift: u32) -> [u8; 32] {
        let mut b = [0; 32];
        put64(&mut b, 8, 1u64.wrapping_shl(shift));
        put64(&mut b, 16, self.ranges.private.start);
        put64(&mut b, 24, self.end());
        b
    }

    /// 14191F300. No automatic rollback by this worker. Publish H only
    /// after all class allocations, then publish each additional resource
    /// separately at the corresponding successful boundary.
    pub fn activate(
        &mut self,
        adapter: &mut Adapter,
        mut submit: impl FnMut(Request<'_>) -> bool,
    ) -> Result<(), Failure> {
        self.active = false;
        self.queried = false;
        let rows = &self.owner[..self.count];
        let handle = adapter.handle_bias.wrapping_add(0xff00_0850);
        for &owner in rows {
            let mut packet = self.ranges.private.allocation();
            if !submit(Request::Allocate {
                owner,
                handle,
                class: 0x90f1,
                packet: &mut packet,
            }) {
                return Err(Failure::Allocate);
            }
        }
        self.acquired.space = handle;
        // 140E34480 visits each client row once, even if the preceding
        // member loop selected the same row repeatedly. In/out bytes
        // survive across rows. The stored handle is independent.
        let mut packet = handle.to_le_bytes();
        for &owner in &rows[..self.clients] {
            if !submit(Request::Associate {
                owner,
                command: ASSOCIATE,
                packet: &mut packet,
            }) {
                return Err(Failure::Associate);
            }
        }
        if self.ranges.reserve_space {
            let mut packet = self.range(adapter.private_shift);
            for row in rows {
                if !submit(Request::Control {
                    client: row.client,
                    object: handle,
                    command: RESERVE,
                    packet: &mut packet,
                }) {
                    return Err(Failure::Reserve);
                }
            }
        }
        if !submit(Request::Auxiliary {
            owners: &self.owner[..self.clients],
            handle: AUXILIARY,
            class: 0x70,
            flags: 0x10000,
            extent: &mut adapter.extent,
        }) {
            return Err(Failure::Auxiliary);
        }
        self.acquired.auxiliary = AUXILIARY;
        if !submit(Request::Map {
            owners: &self.owner[..self.clients],
            alias: &mut adapter.alias,
            flags: 0x2000_0000,
            source: AUXILIARY,
            extent: adapter.extent,
        }) {
            return Err(Failure::Map);
        }
        self.acquired.alias = adapter.alias;
        self.allocate_memory(&mut submit)?;
        if adapter.query_root {
            self.discover(&mut submit)?;
            self.queried = true;
        }
        self.active = true;
        Ok(())
    }

    /// 14191F73B..7BF, the B8h-byte internal memory request. The actual
    /// key is returned at +60 even when it happens to equal the lower bound.
    #[inline(never)]
    fn allocate_memory(
        &mut self,
        submit: &mut impl FnMut(Request<'_>) -> bool,
    ) -> Result<(), Failure> {
        let mut p = [0; 0xb8];
        put32(&mut p, 8, 14);
        put32(&mut p, 0x28, MEMORY_OWNER);
        put32(&mut p, 0x34, 0xa0102);
        put32(&mut p, 0x38, 0x800004);
        put64(&mut p, 0x50, 0x2000);
        put64(&mut p, 0x58, 0x1000);
        put64(&mut p, 0x70, self.ranges.private.start);
        put64(&mut p, 0x78, self.end());
        put32(&mut p, 0x88, 8);
        if !submit(Request::Memory {
            owners: &self.owner[..self.clients],
            packet: &mut p,
        }) {
            return Err(Failure::Memory);
        }
        self.acquired.memory = get32(&p, 0x2c);
        self.acquired.key = get64(&p, 0x60);
        Ok(())
    }

    #[inline(never)]
    fn discover(&mut self, submit: &mut impl FnMut(Request<'_>) -> bool) -> Result<(), Failure> {
        // 14191F7E2 clears once, before the member loop. +C8 starts
        // zero, resolving the earlier Device association implicitly.
        let mut packet = [0; 0xd0];
        put64(&mut packet, 0, self.acquired.key);
        for (i, row) in self.owner[..self.count].iter().enumerate() {
            if !submit(Request::Control {
                client: row.client,
                object: row.device,
                command: QUERY,
                packet: &mut packet,
            }) {
                return Err(Failure::Query);
            }
            self.roots[i] = Root {
                aperture: get32(&packet, 0x14),
                address: get64(&packet, 0xc0),
            };
        }
        Ok(())
    }

    /// 141926D00. Attempt every remaining release. The gate for 0104
    /// uses the reservation marker and H, independently of 0103 success.
    pub fn withdraw(&mut self, adapter: &Adapter, mut submit: impl FnMut(Request<'_>) -> bool) {
        self.active = false;
        self.queried = false;
        if self.acquired.memory != 0 {
            submit(Request::ReleaseMemory {
                owners: &self.owner[..self.clients],
                owner: MEMORY_OWNER,
                handle: self.acquired.memory,
            });
            self.flags &= !8;
            self.acquired.memory = 0;
            self.acquired.key = 0;
        }
        if self.acquired.alias != 0 {
            submit(Request::Unmap {
                owners: &self.owner[..self.clients],
                alias: self.acquired.alias,
            });
            self.acquired.alias = 0;
        }
        if self.acquired.auxiliary != 0 {
            submit(Request::Free {
                owners: &self.owner[..self.clients],
                handle: self.acquired.auxiliary,
                class: 0x70,
            });
            self.acquired.auxiliary = 0;
        }
        if self.acquired.space != 0 {
            if self.ranges.reserve_space {
                let mut packet = self.range(adapter.private_shift);
                for row in &self.owner[..self.count] {
                    submit(Request::Control {
                        client: row.client,
                        object: self.acquired.space,
                        command: RELEASE,
                        packet: &mut packet,
                    });
                }
            }
            submit(Request::Free {
                owners: &self.owner[..self.clients],
                handle: self.acquired.space,
                class: 0x90f1,
            });
            self.acquired.space = 0;
        }
    }
}
