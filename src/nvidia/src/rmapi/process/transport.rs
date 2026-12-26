//! Lower the per-process resources to the RM messages beneath 14191F300.
//! All offsets refer to the private caller buffers seen by the RM entry
//! points, not to any firmware headers.
use super::registration::{Call, Rows};
use super::{rm_class, Handles, NvStatus, Request};

/// The provider writes response bytes in place and returns the dispatched
/// NV status. A request rejected before dispatch has no such status.
pub enum Message<'a> {
    Auxiliary(&'a mut [u8; 44]),
    Map(&'a mut [u8; 52]),
    Memory(&'a mut [u8; 184]),
    Duplicate(&'a mut [u8; 28]),
    Free(&'a mut [u8; 16]),
}

pub trait Transport: Sized {
    /// Bytes at the interface adapter's F0C and F0D.
    fn adapter_state(&self) -> (u8, u8);
    /// The synchronization object at +18 is held for the entire group,
    /// including rollback. Only used for more than one client row.
    fn synchronized<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T;
    fn send(&mut self, message: Message<'_>) -> NvStatus;
    /// When diagnostics are observational the packet status is unchanged.
    fn registration_diagnostic(&mut self, _extent: u64, status: Option<NvStatus>) -> NvStatus {
        status.unwrap_or(NvStatus::OK)
    }
}

/// The adapter's one-member calls have no group rollback or secondary lock.
/// A process transport supports this subset without changing its packets.
pub trait Single {
    fn state(&self) -> (u8, u8);
    fn heap_packet(&mut self, packet: &mut [u8; 184]) -> NvStatus;
    fn free_packet(&mut self, packet: &mut [u8; 16]) -> NvStatus;
}

impl<T: Transport> Single for T {
    fn state(&self) -> (u8, u8) {
        self.adapter_state()
    }
    fn heap_packet(&mut self, b: &mut [u8; 184]) -> NvStatus {
        self.send(Message::Memory(b))
    }
    fn free_packet(&mut self, b: &mut [u8; 16]) -> NvStatus {
        self.send(Message::Free(b))
    }
}

pub(in crate::rmapi) fn blocked(p: &impl Single) -> bool {
    transition(p.state())
}

pub(in crate::rmapi) fn transition(state: (u8, u8)) -> bool {
    matches!(state, (2 | 3, 1 | 3) | (1 | 2, 2))
}

fn get(b: &[u8], i: usize) -> u32 {
    let mut a = [0; 4];
    a.copy_from_slice(&b[i..i + 4]);
    u32::from_le_bytes(a)
}
fn wide(b: &[u8], i: usize) -> u64 {
    let mut a = [0; 8];
    a.copy_from_slice(&b[i..i + 8]);
    u64::from_le_bytes(a)
}
fn set(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}
fn set64(b: &mut [u8], i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes());
}
fn prefix(b: &mut [u8], words: &[u32]) {
    for (i, &w) in words.iter().enumerate() {
        set(b, i * 4, w);
    }
}

const PENDING: u32 = NvStatus::NOT_SUPPORTED.0;
const OK: Option<NvStatus> = Some(NvStatus::OK);

pub(in crate::rmapi) fn free_packet(client: u32, parent: u32, handle: u32) -> [u8; 16] {
    let mut b = [0; 16];
    prefix(&mut b, &[client, parent, handle, PENDING]);
    b
}

pub(in crate::rmapi) fn duplicate_packet(
    client: u32,
    parent: u32,
    handle: u32,
    source: u32,
    original: u32,
) -> [u8; 28] {
    let mut b = [0; 28];
    prefix(
        &mut b,
        &[client, parent, handle, source, original, 0, PENDING],
    );
    b
}

// 140E334A0, 140E33530, 140E34B30. Failure of any free must not
// suppress subsequent attempts. Keep the first error for the caller.
pub(in crate::rmapi) fn free(
    p: &mut impl Single,
    rows: impl Iterator<Item = Handles>,
    handle: u32,
    alias: bool,
) -> NvStatus {
    let mut result = NvStatus::OK;
    for row in rows {
        let parent = if alias { row.client } else { row.device };
        let mut b = free_packet(row.client, parent, handle);
        let status = p.free_packet(&mut b);
        if result == NvStatus::OK {
            result = status;
        }
    }
    result
}

impl<T: Transport> Rows for T {
    fn transition_state(&self) -> (u8, u8) {
        self.adapter_state()
    }
    fn issue(&mut self, extent: u64, call: Call<'_>) -> NvStatus {
        match call {
            Call::Auxiliary(b) => self.send(Message::Auxiliary(b)),
            Call::Map(b) => self.send(Message::Map(b)),
            Call::Free(b) => self.send(Message::Free(b)),
            Call::Diagnostic(st) => self.registration_diagnostic(extent, st),
        }
    }
}

// E34B30. Preserve the original creation result through all rollback
// attempts, including diagnostics on failed releases.
fn rollback(p: &mut impl Rows, rows: &[Handles], handle: u32, alias: bool, extent: u64) {
    for row in rows.iter().rev() {
        let parent = if alias { row.client } else { row.device };
        let mut b = free_packet(row.client, parent, handle);
        let status = p.issue(extent, Call::Free(&mut b));
        if status != NvStatus::OK {
            p.issue(extent, Call::Diagnostic(Some(status)));
        }
    }
}

// 14195E3C0. Adapter rejection occurs before extent invalidation.
pub(super) fn auxiliary(
    p: &mut impl Rows,
    rows: &[Handles],
    handle: u32,
    class: u32,
    flags: u32,
    extent: &mut u64,
) -> Option<NvStatus> {
    // 14195E404. The system-memory class has its own allocator.
    if class == 0x3e || rows.is_empty() {
        p.issue(*extent, Call::Diagnostic(None));
        return None;
    }
    let mut secondary = 0;
    for (i, row) in rows.iter().enumerate() {
        if handle == 0 {
            p.issue(*extent, Call::Diagnostic(None));
        }
        let status = if transition(p.transition_state()) {
            None
        } else {
            let mut b = [0; 44];
            prefix(&mut b, &[row.client, row.device, handle, class, flags]);
            set64(&mut b, 24, secondary);
            set64(&mut b, 32, *extent);
            set(&mut b, 40, PENDING);
            let status = p.issue(*extent, Call::Auxiliary(&mut b));
            if status == NvStatus::OK {
                secondary = wide(&b, 24);
                *extent = wide(&b, 32);
                continue;
            }
            secondary = 0;
            *extent = 0;
            let checked = p.issue(*extent, Call::Diagnostic(Some(status)));
            if checked == NvStatus::OK {
                continue;
            }
            Some(checked)
        };
        rollback(p, &rows[..i], handle, false, *extent);
        return status;
    }
    OK
}

pub(in crate::rmapi) fn map_packet(
    client: u32,
    alias: u32,
    flags: u32,
    source: u32,
    extent: u64,
) -> [u8; 52] {
    let mut b = [0; 52];
    prefix(&mut b, &[client, 0, alias, 2, flags, 0, source]);
    set64(&mut b, 40, extent);
    set(&mut b, 48, PENDING);
    b
}

// 14195E100. The alias is passed by value. Its parent during teardown
// is the client even though the map request itself contains zero.
pub(super) fn map(
    p: &mut impl Rows,
    rows: &[Handles],
    alias: u32,
    flags: u32,
    source: u32,
    extent: u64,
) -> Option<NvStatus> {
    for (i, row) in rows.iter().enumerate() {
        let status = if transition(p.transition_state()) {
            None
        } else {
            if alias == 0 || source == 0 || extent == 0 {
                p.issue(extent, Call::Diagnostic(None));
            }
            let mut b = map_packet(row.client, alias, flags, source, extent);
            let result = p.issue(extent, Call::Map(&mut b));
            if result == NvStatus::OK {
                OK
            } else {
                Some(p.issue(extent, Call::Diagnostic(Some(result))))
            }
        };
        if status != OK {
            rollback(p, &rows[..i], alias, true, extent);
            return status;
        }
    }
    OK
}

pub(in crate::rmapi) fn send_memory(
    p: &mut impl Single,
    row: Handles,
    b: &mut [u8; 184],
) -> Option<NvStatus> {
    if blocked(p) && !matches!(get(b, 8), 3 | 0x14) {
        return None;
    }
    prefix(b, &[row.client, row.device]);
    let st = p.heap_packet(b);
    set(b, 20, st.0);
    Some(st)
}

// 140E33920 and 140E352E3. Use one buffer for the entire release
// sequence. Even a failed row can modify what later rows receive.
#[inline(never)]
pub(in crate::rmapi) fn release(
    p: &mut impl Single,
    rows: impl Iterator<Item = Handles>,
    owner: u32,
    handle: u32,
    kind: u32,
) -> Option<NvStatus> {
    let mut b = [0; 184];
    set(&mut b, 8, kind);
    set(&mut b, 40, owner);
    set(&mut b, 44, handle);
    if kind == 3 {
        set(&mut b, 48, 1);
    }
    let mut result = OK;
    for row in rows {
        let st = send_memory(p, row, &mut b);
        if result == OK {
            result = st;
        }
    }
    result
}

// 140E3503C tests the returned type and selector. Secondary duplicates
// are ordinary Device references, so only the primary uses memory release.
fn duplicate(p: &mut impl Transport, rows: &[Handles], owner: u32, h: u32) -> Option<NvStatus> {
    for (i, row) in rows.iter().enumerate().skip(1) {
        let status = if blocked(p) {
            None
        } else {
            let mut b = duplicate_packet(row.client, row.device, h, rows[0].client, h);
            Some(p.send(Message::Duplicate(&mut b)))
        };
        if status != OK {
            free(p, rows[1..i].iter().rev().copied(), h, false);
            release(p, rows[..1].iter().copied(), owner, h, 3);
            return status;
        }
    }
    OK
}

#[inline(never)]
fn acquire(p: &mut impl Transport, rows: &[Handles], b: &mut [u8; 184]) -> Option<NvStatus> {
    let primary = send_memory(p, rows[0], b);
    if primary != OK {
        return primary;
    }
    // 140E351BF copies the returned primary just once. Secondary writes
    // must not replace the handle and VA the process will publish.
    let mut scratch = *b;
    match get(b, 8) {
        2 | 14 if get(b, 56) & 0x6000000 == 0x2000000 => {
            return duplicate(p, rows, get(b, 40), get(b, 44))
        }
        2 | 14 => {
            let flags = get(b, 52);
            set(
                &mut scratch,
                52,
                flags | 0x4000 | if flags & 0x80000 != 0 { 16 } else { 0 },
            );
        }
        0x13 => set(&mut scratch, 48, get(b, 48) | 0x4000),
        _ => return None,
    }
    for (i, &row) in rows.iter().enumerate().skip(1) {
        let status = send_memory(p, row, &mut scratch);
        if status != OK {
            let (owner, h, op) = if get(&scratch, 8) == 0x13 {
                (get(&scratch, 0x70), 0, 0x14)
            } else {
                (get(&scratch, 40), get(&scratch, 44), 3)
            };
            release(p, rows[..i].iter().rev().copied(), owner, h, op);
            return status;
        }
    }
    OK
}

fn memory(p: &mut impl Transport, rows: &[Handles], b: &mut [u8; 184]) -> Option<NvStatus> {
    let flags = get(b, 52);
    if rows.is_empty()
        || !matches!(get(b, 8), 2 | 14)
        || flags & 0x80000 == 0
        || get(b, 56) & 0x6000000 == 0x2000000
    {
        return None;
    }
    let result = if rows.len() > 1 {
        set(b, 52, (flags & !2) | 4);
        p.synchronized(|p| acquire(p, rows, b))
    } else {
        acquire(p, rows, b)
    };
    set(b, 52, flags);
    result
}

/// 14191F300 / 141926D00. Private VA allocation and association, controls
/// and locally owned space release stay with the calling namespace.
pub fn dispatch<'a, T: Transport>(
    p: &mut T,
    request: Request<'a>,
    local: impl FnOnce(&mut T, Request<'a>) -> Option<NvStatus>,
) -> Option<NvStatus> {
    match request {
        Request::Auxiliary {
            owners,
            handle,
            class,
            flags,
            extent,
        } => auxiliary(p, owners, handle, class, flags, extent),
        Request::Map {
            owners,
            alias,
            flags,
            source,
            extent,
        } => map(p, owners, *alias, flags, source, extent),
        Request::Memory { owners, packet } => memory(p, owners, packet),
        Request::ReleaseMemory {
            owners,
            owner,
            handle,
        } => {
            let f = |p: &mut T| release(p, owners.iter().copied(), owner, handle, 3);
            if owners.len() > 1 {
                p.synchronized(f)
            } else {
                f(p)
            }
        }
        Request::Unmap { owners, alias } => Some(free(p, owners.iter().copied(), alias, true)),
        Request::Free {
            owners,
            handle,
            class,
        } if class != rm_class::FERMI_VASPACE_A => {
            Some(free(p, owners.iter().copied(), handle, false))
        }
        other => local(p, other),
    }
}
