//! Hardware queues (mode 0, issue #153): the records the user-mode driver
//! and Dxgkrnl exchange with the miniport, and the decisions that follow
//! from them. Pure data handling, no hardware access.
//!
//! Facts are from the stock 621.47 comparison on GB202 (RTX 5090),
//! 2026-12-26. READ = static read of the stock miniport, MEASURED = seen in
//! a capture on stock with hardware scheduling on. Nothing here has run on
//! hardware in this driver.
//!
//! The shape of the mode (MEASURED): one context per device on node 0 with
//! `HwQueueSupported`, one channel group per context, one channel per
//! hardware queue. Every queue's private data has bit 11 set: the GPFIFO
//! ring is owned by user mode, which writes its entries (and the release of
//! the queue's progress fence, inside its own command segments) before the
//! submit call. The miniport writes only the channel's put index and the
//! doorbell, inside the submit call (READ). It writes nothing for the
//! progress fence.
use super::hw_queue::NODE_CONTEXT_SCHEDULING;
use nv_win_abi::NvStatus;

/// `'ADVN'` as the dword at `+0` of every private-data record.
pub const MAGIC: u32 = u32::from_le_bytes(*b"ADVN");

/// Size of the queue-create private data (READ and MEASURED).
pub const QUEUE_PRIVATE_SIZE: usize = 0xB4;
/// Bit 11 of the queue flags at `+10h`: user-mode owned GPFIFO ring.
/// MEASURED set on every queue of every process in the capture.
pub const QUEUE_FLAG_USER_RING: u32 = 1 << 11;

/// Header size of the submit private data; the GP list starts here (READ).
pub const SUBMIT_HEADER_SIZE: usize = 0x180;
/// Submit flags at `+178h`: bit 4 = user-mode owned ring (MEASURED on every
/// submission), bit 6 = linked queues follow at `+94h` (MEASURED).
pub const SUBMIT_FLAG_USER_RING: u32 = 1 << 4;
pub const SUBMIT_FLAG_LINKED: u32 = 1 << 6;
/// Linked-queue records of 1Ch from `+98h` must end inside the header.
pub const MAX_LINKED: usize = (SUBMIT_HEADER_SIZE - 0x98 - 8) / LINKED_SIZE;
const LINKED_SIZE: usize = 0x1C;

/// `DXGK_NODEMETADATA_FLAGS` (`d3dkmddi.h`): bit 0
/// `ContextSchedulingSupported`, bits 16..31 `MaxInFlightHwQueueBuffers`.
/// MEASURED on stock with hardware scheduling on: `000C0001h` on the 3D
/// node, `00200001h` on the one copy node that takes queues, 0 elsewhere.
pub const NODE_FLAGS_3D: u32 = MAX_IN_FLIGHT_3D << 16 | NODE_CONTEXT_SCHEDULING;
pub const NODE_FLAGS_COPY: u32 = MAX_IN_FLIGHT_COPY << 16 | NODE_CONTEXT_SCHEDULING;
/// The same two limits as numbers (stock registry defaults, READ).
pub const MAX_IN_FLIGHT_3D: u32 = 0x0C;
pub const MAX_IN_FLIGHT_COPY: u32 = 0x20;

/// `DXGK_INTERRUPT_TYPE` value stock raises from the interrupt routine for
/// a hardware-queue node (READ; 192,948 times in the capture, 0 with the
/// mode off).
pub const INTERRUPT_HWQUEUE_PROGRESS: u32 = 0x0B;
/// Size of the notification record stock builds (READ).
pub const NOTIFY_RECORD_SIZE: usize = 0x50;

/// Dxgkrnl honours node flags only from this interface version (READ in
/// dxgkrnl 26300). This driver registers B004h (WDDM 2.6), which is enough
/// by the paths read; no compare against a higher version was found.
pub const MIN_INTERFACE_VERSION: u32 = 0x9000;

/// The per-channel reset stock issues from `DxgkDdiResetHwEngine` (READ):
/// control `906F0102h` on (client, channel), 10h bytes
/// `{RM engine type, subdevice instance, 0, 0}`, up to 4 tries 5 ms apart.
pub const RESET_CHANNEL_CONTROL: u32 = 0x906F_0102;
pub const RESET_CHANNEL_TRIES: u32 = 4;
pub const RESET_CHANNEL_RETRY_MS: u32 = 5;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// What the user-mode driver asks for when it creates a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueRequest {
    /// `+10h`.
    pub flags: u32,
    /// `+18h`: GPU virtual address of the ring in the context's address
    /// space. Meaningful with [`QUEUE_FLAG_USER_RING`].
    pub ring_va: u64,
    /// `+20h`: ring size in bytes (8 per entry).
    pub ring_bytes: u32,
    /// `+24h`: opaque 64-bit value copied to queue +E18h by 14191A3B0.
    pub ring_handle: u64,
}

impl QueueRequest {
    pub const fn user_ring(&self) -> bool {
        self.flags & QUEUE_FLAG_USER_RING != 0
    }
    /// Ring entries, when the size is a whole, non-zero power of two of
    /// entries (the put index wraps by mask).
    pub fn ring_entries(&self) -> Option<u32> {
        let entries = self.ring_bytes / 8;
        (self.ring_bytes.is_multiple_of(8) && entries.is_power_of_two()).then_some(entries)
    }
}

/// Record-only checks in 621.47 14191A220 and 14191B020. The adapter,
/// existing queue list, engine and reserved VA interval checks require
/// live context state and are still prerequisites for enabling submission.
///
/// `None` input (no private data) is accepted by stock; it is returned as
/// `Ok(None)` and such a queue has no user ring.
pub fn parse_queue_request(data: Option<&[u8]>) -> Result<Option<QueueRequest>, NvStatus> {
    let Some(data) = data else { return Ok(None) };
    let bad = NvStatus::INVALID_ARGUMENT;
    if data.len() != QUEUE_PRIVATE_SIZE
        || u32_at(data, 0) != Some(MAGIC)
        || u16_at(data, 6) != Some(1)
        || u32_at(data, 8) != Some(QUEUE_PRIVATE_SIZE as u32)
        || u32_at(data, 0x0C) == Some(0)
    {
        return Err(bad);
    }
    let flags = u32_at(data, 0x10).ok_or(bad)?;
    let index = flags & 0xff;
    if index > 0x40
        || flags & 0x300 == 0x300
        || (index != 0 && flags & 0x200 == 0)
        || (flags & 0x400 != 0 && index == 0)
    {
        return Err(bad);
    }
    let request = QueueRequest {
        flags,
        ring_va: u64_at(data, 0x18).ok_or(bad)?,
        ring_bytes: u32_at(data, 0x20).ok_or(bad)?,
        ring_handle: u64_at(data, 0x24).ok_or(bad)?,
    };
    if request.user_ring()
        && (request.ring_va > super::ring::ADDRESS_MASK
            || request.ring_handle == 0
            || request.ring_bytes < 0x80)
    {
        return Err(bad);
    }
    Ok(Some(request))
}

/// What the miniport writes back into the queue-create private data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueReply {
    /// `+40h`: the queue id.
    pub queue_id: u64,
    /// `+48h`: the channel group's id (result of control `A06C0106h`);
    /// MEASURED one value per context.
    pub group_id: u32,
    /// `+4Ch`: the channel's id (result of control `0080170Dh`); MEASURED
    /// one value per queue. User mode sends it back in every submission.
    pub channel_id: u32,
    /// `+50h`: ring entries per buffer in flight. MEASURED 2AAh on the 3D
    /// node and 100h on the copy node for rings of 2000h entries (TU106),
    /// the ring divided by the node's `MaxInFlightHwQueueBuffers`.
    pub usable_entries: u32,
}

/// Write the reply fields whose meaning is established. `+54h` is all
/// ones and `+A0h` zero (READ).
///
/// 141916500 also writes the mapped GPU address from 141933060 at +5Ch,
/// channel +10h at +78h, and two conditional addresses at +7Ch/+84h.
/// Leave these untouched until the backing objects exist in this driver.
pub fn write_queue_reply(data: &mut [u8], reply: &QueueReply) -> Result<(), NvStatus> {
    if data.len() != QUEUE_PRIVATE_SIZE {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    data[0x40..0x48].copy_from_slice(&reply.queue_id.to_le_bytes());
    data[0x48..0x4C].copy_from_slice(&reply.group_id.to_le_bytes());
    data[0x4C..0x50].copy_from_slice(&reply.channel_id.to_le_bytes());
    data[0x50..0x54].copy_from_slice(&reply.usable_entries.to_le_bytes());
    data[0x54..0x5C].copy_from_slice(&u64::MAX.to_le_bytes());
    data[0xA0..0xA8].copy_from_slice(&0u64.to_le_bytes());
    Ok(())
}

/// One channel to kick: user mode has already written the ring entries up
/// to `put`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kick {
    /// New put index.
    pub put: u32,
    /// GPU virtual address of the ring; must equal the queue's own.
    pub ring_va: u64,
    /// Channel id, as returned at `+4Ch` of the queue reply.
    pub channel_id: u32,
    /// Entries this submission adds, never zero in a valid kick. This is not
    /// the ring size: MEASURED 1 to 10 on rings of 2000h entries (TU106).
    pub count: u32,
}

/// A parsed user submission to a hardware queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submission {
    /// `+178h`.
    pub flags: u32,
    /// `+14h`: GP entries the kernel is to write. MEASURED 0 on every
    /// submission with a user ring.
    pub gp_count: u32,
    /// The queue's own channel.
    pub own: Kick,
    /// Further queues of the same context kicked by the same call
    /// (MEASURED: up to two, the `NoBroadcast` queues of a command queue).
    pub linked: [Kick; MAX_LINKED],
    pub linked_count: usize,
}

impl Submission {
    pub fn kicks(&self) -> impl Iterator<Item = &Kick> {
        core::iter::once(&self.own).chain(self.linked[..self.linked_count].iter())
    }
}

/// Parse the user-mode submit record (READ for the header, MEASURED for
/// the user-ring fields): `'ADVN'`, word `+6` = 1, header size `+0Ch` =
/// 180h, GP count `+14h`, flags `+178h`; with the user-ring flag: put
/// `+78h`, ring VA `+7Ch`, channel id `+8Ch`, new entries `+90h`; with the
/// linked flag: count `+94h`, then 1Ch records
/// `{put, ring VA, allocation, new put, channel id, new entries}` from `+98h`.
///
/// Zero new entries falls back as in stock (READ): the queue's own to the
/// GP count at `+14h` (`140E63755h`), a linked one to the queue's own
/// (`140E399DDh`).
///
/// Only a fixed user ring is supported. Stock resolves a nonzero allocation
/// (`+84h`, linked `+0Ch`) with `140E71D40h` and applies a second put
/// (`+88h`, linked `+10h`) on the new ring (`140E38BE0h`, `140E39980h`).
/// Refuse the whole submission before any kick until we can change rings.
pub fn parse_submission(data: &[u8]) -> Result<Submission, NvStatus> {
    let bad = NvStatus::INVALID_ARGUMENT;
    if data.len() < SUBMIT_HEADER_SIZE
        || u32_at(data, 0) != Some(MAGIC)
        || u16_at(data, 6) != Some(1)
        || u32_at(data, 0x0C) != Some(SUBMIT_HEADER_SIZE as u32)
    {
        return Err(bad);
    }
    let gp_count = u32_at(data, 0x14).ok_or(bad)?;
    let gp_bytes = (gp_count as usize).checked_mul(8).ok_or(bad)?;
    if data.len() < SUBMIT_HEADER_SIZE.checked_add(gp_bytes).ok_or(bad)? {
        return Err(bad);
    }
    let flags = u32_at(data, 0x178).ok_or(bad)?;
    if flags & SUBMIT_FLAG_USER_RING == 0 || u32_at(data, 0x84).ok_or(bad)? != 0 {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    let or = |count: u32, fallback: u32| if count != 0 { count } else { fallback };
    let own = Kick {
        put: u32_at(data, 0x78).ok_or(bad)?,
        ring_va: u64_at(data, 0x7C).ok_or(bad)?,
        channel_id: u32_at(data, 0x8C).ok_or(bad)?,
        count: or(u32_at(data, 0x90).ok_or(bad)?, gp_count),
    };
    let mut linked = [Kick::default(); MAX_LINKED];
    let mut linked_count = 0;
    if flags & SUBMIT_FLAG_LINKED != 0 {
        linked_count = u32_at(data, 0x94).ok_or(bad)? as usize;
        if linked_count > MAX_LINKED {
            return Err(bad);
        }
        for (i, slot) in linked[..linked_count].iter_mut().enumerate() {
            let at = 0x98 + i * LINKED_SIZE;
            if u32_at(data, at + 0x0C).ok_or(bad)? != 0 {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            *slot = Kick {
                put: u32_at(data, at).ok_or(bad)?,
                ring_va: u64_at(data, at + 4).ok_or(bad)?,
                channel_id: u32_at(data, at + 0x14).ok_or(bad)?,
                count: or(u32_at(data, at + 0x18).ok_or(bad)?, own.count),
            };
        }
    }
    Ok(Submission {
        flags,
        gp_count,
        own,
        linked,
        linked_count,
    })
}

/// What the miniport knows about a queue's channel when a kick arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundRing {
    pub channel_id: u32,
    pub ring_va: u64,
    pub entries: u32,
    /// The channel was reset or lost (stock: `chan+360h` bit 15).
    pub dead: bool,
}

/// Check a kick against the queue it names before anything is written.
/// A kick must name the queue's own channel and ring, a put index inside
/// the ring and between one entry and one less than the ring holds (READ,
/// `140E38FF4h` and `140E399EBh`); a foreign channel id is never written to. A dead
/// channel gets `INVALID_ARGUMENT` with nothing written and no record, as
/// stock returns `STATUS_INVALID_PARAMETER` there (READ).
pub fn check_kick(kick: &Kick, ring: &BoundRing) -> Result<u32, NvStatus> {
    if ring.dead
        || kick.channel_id != ring.channel_id
        || kick.ring_va != ring.ring_va
        || kick.count == 0
        || kick.count >= ring.entries
        || kick.put >= ring.entries
    {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    Ok(kick.put)
}

/// One GPFIFO entry for a command segment, for the submissions the kernel
/// builds itself (READ): low word = VA with the two low bits clear, high
/// word = `((bytes << 8) & FFFFFC00h) | VA[39:32]`; at most FFFFFCh bytes.
pub fn gpfifo_entry(va: u64, bytes: u32) -> Result<(u32, u32), NvStatus> {
    if va >> 40 != 0 || va & 3 != 0 || bytes == 0 || bytes & 3 != 0 || bytes > 0x00FF_FFFC {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    Ok((va as u32, ((bytes << 8) & 0xFFFF_FC00) | (va >> 32) as u32))
}

/// Only the 3D engine and the second copy engine take queues in both
/// stock captures. Match by role: the ordinal differs between adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Graphics3d,
    /// MEASURED: ordinal 4 on GB202, ordinal 3 on GB203.
    QueueCopy,
    Other,
}

/// The metadata flags word for a node. `enabled` is the answer of
/// [`may_advertise`]; with it false the word is 0, the reply of every
/// build so far and of stock with the mode off (MEASURED: all 21 words 0).
pub const fn node_flags(kind: NodeKind, enabled: bool) -> u32 {
    if !enabled {
        return 0;
    }
    match kind {
        NodeKind::Graphics3d => NODE_FLAGS_3D,
        NodeKind::QueueCopy => NODE_FLAGS_COPY,
        NodeKind::Other => 0,
    }
}

/// Unfinished submissions Dxgkrnl will leave on one queue of the node
/// (MEASURED: Steel Nomad's busiest queue peaks at exactly 12).
pub const fn max_in_flight(kind: NodeKind) -> u32 {
    match kind {
        NodeKind::Graphics3d => MAX_IN_FLIGHT_3D,
        NodeKind::QueueCopy => MAX_IN_FLIGHT_COPY,
        NodeKind::Other => 0,
    }
}

/// Everything that must hold before a node may report bit 0 (READ in
/// dxgkrnl 26300 and in stock): Windows says feature 0 is enabled (stock
/// asks at device start and never reads `HwSchMode` itself); the
/// registered interface version is at least 9000h; the node has a GPU MMU
/// (a node with bit 0 and neither MMU makes the adapter start FAIL); the
/// driver can really submit; and the trial switch asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enablement {
    pub trial_advertise: bool,
    pub submit_ready: bool,
    pub feature_enabled: bool,
    pub interface_version: u32,
    pub gpu_mmu: bool,
}

pub const fn may_advertise(e: &Enablement) -> bool {
    e.trial_advertise
        && e.submit_ready
        && e.feature_enabled
        && e.interface_version >= MIN_INTERFACE_VERSION
        && e.gpu_mmu
}

/// The notification record for finished hardware-queue work (READ): stock
/// sets only the type, the node and the engine ordinal (the physical
/// adapter index) and leaves the rest of its 50h bytes uninitialised.
/// Here the rest is zero. One record per delivered engine event, never per
/// queue (MEASURED: 0.82 per submission under load, 1 per submission when
/// they do not overlap); a DPC is queued on every run.
pub fn notify_record(node: u32, engine: u32) -> [u8; NOTIFY_RECORD_SIZE] {
    let mut r = [0u8; NOTIFY_RECORD_SIZE];
    r[0..4].copy_from_slice(&INTERRUPT_HWQUEUE_PROGRESS.to_le_bytes());
    r[8..12].copy_from_slice(&node.to_le_bytes());
    r[12..16].copy_from_slice(&engine.to_le_bytes());
    r
}

/// Parameters of [`RESET_CHANNEL_CONTROL`].
pub fn reset_channel_params(rm_engine_type: u32, subdevice_instance: u32) -> [u8; 0x10] {
    let mut p = [0u8; 0x10];
    p[0..4].copy_from_slice(&rm_engine_type.to_le_bytes());
    p[4..8].copy_from_slice(&subdevice_instance.to_le_bytes());
    p
}

/// `DxgkDdiDestroyHwQueue` on stock (READ) never waits, preempts or stops:
/// it frees the channel, and only when the queue is not idle (last
/// submitted id differs from the value at the fence's CPU address) it
/// first sends one idle request whose result it ignores.
pub const fn destroy_needs_idle_request(last_submitted: u64, fence_value: u64) -> bool {
    last_submitted != fence_value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_data(flags: u32) -> [u8; QUEUE_PRIVATE_SIZE] {
        let mut d = [0u8; QUEUE_PRIVATE_SIZE];
        d[0..4].copy_from_slice(b"ADVN");
        d[4..8].copy_from_slice(&0x1_0000u32.to_le_bytes());
        d[8..12].copy_from_slice(&0xB4u32.to_le_bytes());
        d[12..16].copy_from_slice(b"XDVN");
        d[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
        d[0x18..0x20].copy_from_slice(&0x0400_0000u64.to_le_bytes());
        d[0x20..0x24].copy_from_slice(&0x1_0000u32.to_le_bytes());
        d[0x24..0x28].copy_from_slice(&0x4000_0123u32.to_le_bytes());
        d
    }

    #[test]
    fn queue_request_as_captured_on_stock() {
        // Direct queue of a D3D12 device: flags 1900h, ring at 4000000h,
        // 10000h bytes = 2000h entries.
        let q = parse_queue_request(Some(&queue_data(0x1900)))
            .unwrap()
            .unwrap();
        assert!(q.user_ring());
        assert_eq!(q.ring_va, 0x0400_0000);
        assert_eq!(q.ring_entries(), Some(0x2000));
        // No private data is accepted, as on stock.
        assert_eq!(parse_queue_request(None), Ok(None));
    }

    #[test]
    fn queue_request_refusals() {
        let bad = Err(NvStatus::INVALID_ARGUMENT);
        let good = queue_data(0x900);
        assert_eq!(parse_queue_request(Some(&good[..0xB0])), bad);
        let mut d = good;
        d[0] = b'B';
        assert_eq!(parse_queue_request(Some(&d)), bad);
        let mut d = good;
        d[6] = 2;
        assert_eq!(parse_queue_request(Some(&d)), bad);
        let mut d = good;
        d[8] = 0xB0;
        assert_eq!(parse_queue_request(Some(&d)), bad);
        let mut d = good;
        d[12..16].fill(0);
        assert_eq!(parse_queue_request(Some(&d)), bad);
        for flags in [0xa41, 0x840, 0xb00, 0x901, 0xc00, 0xe00] {
            assert_eq!(parse_queue_request(Some(&queue_data(flags))), bad);
        }
        for flags in [0xa40, 0xe01, 0xe40, 0x100] {
            assert!(parse_queue_request(Some(&queue_data(flags))).is_ok());
        }
    }

    #[test]
    fn queue_user_ring_checks_all_eight_bytes_of_the_handle() {
        let mut d = queue_data(0x800);
        let bad = Err(NvStatus::INVALID_ARGUMENT);
        d[0x24..0x2c].fill(0);
        assert_eq!(parse_queue_request(Some(&d)), bad);
        d[0x28] = 1;
        d[0x18..0x20].copy_from_slice(&super::super::ring::ADDRESS_MASK.to_le_bytes());
        d[0x20..0x24].copy_from_slice(&0x80u32.to_le_bytes());
        let q = parse_queue_request(Some(&d)).unwrap().unwrap();
        assert_eq!(q.ring_handle, 1 << 32);
        d[0x20] = 0x7f;
        assert_eq!(parse_queue_request(Some(&d)), bad);
        d[0x20] = 0x80;
        d[0x1d] = 1;
        assert_eq!(parse_queue_request(Some(&d)), bad);
        d[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
        assert!(parse_queue_request(Some(&d)).is_ok());
    }

    #[test]
    fn ring_size_must_be_a_power_of_two_of_entries() {
        let mut q = parse_queue_request(Some(&queue_data(0x800)))
            .unwrap()
            .unwrap();
        q.ring_bytes = 0;
        assert_eq!(q.ring_entries(), None);
        q.ring_bytes = 0x1_0004;
        assert_eq!(q.ring_entries(), None);
        q.ring_bytes = 0x1_8000;
        assert_eq!(q.ring_entries(), None);
    }

    #[test]
    fn queue_reply_touches_only_the_established_fields() {
        let mut d = [0xEEu8; QUEUE_PRIVATE_SIZE];
        write_queue_reply(
            &mut d,
            &QueueReply {
                queue_id: 7,
                group_id: 0x45,
                channel_id: 0x46,
                usable_entries: 0x2AA,
            },
        )
        .unwrap();
        assert_eq!(u64_at(&d, 0x40), Some(7));
        assert_eq!(u32_at(&d, 0x48), Some(0x45));
        assert_eq!(u32_at(&d, 0x4C), Some(0x46));
        assert_eq!(u32_at(&d, 0x50), Some(0x2AA));
        assert_eq!(u64_at(&d, 0x54), Some(u64::MAX));
        assert_eq!(u64_at(&d, 0xA0), Some(0));
        // Input fields and the boundary fields are untouched.
        assert!(d[..0x40].iter().all(|&b| b == 0xEE));
        assert!(d[0x5C..0xA0].iter().all(|&b| b == 0xEE));
        assert!(d[0xA8..].iter().all(|&b| b == 0xEE));
        assert!(write_queue_reply(
            &mut d[..0x80],
            &QueueReply {
                queue_id: 0,
                group_id: 0,
                channel_id: 0,
                usable_entries: 0
            }
        )
        .is_err());
    }

    fn submit_data(flags: u32, linked: &[Kick]) -> [u8; SUBMIT_HEADER_SIZE] {
        let mut d = [0u8; SUBMIT_HEADER_SIZE];
        d[0..4].copy_from_slice(b"ADVN");
        d[4..8].copy_from_slice(&0x1_0000u32.to_le_bytes());
        d[0x0C..0x10].copy_from_slice(&0x180u32.to_le_bytes());
        d[0x78..0x7C].copy_from_slice(&7u32.to_le_bytes());
        d[0x7C..0x84].copy_from_slice(&0x0400_0000u64.to_le_bytes());
        d[0x8C..0x90].copy_from_slice(&0x46u32.to_le_bytes());
        d[0x90..0x94].copy_from_slice(&5u32.to_le_bytes());
        d[0x94..0x98].copy_from_slice(&(linked.len() as u32).to_le_bytes());
        for (i, k) in linked.iter().enumerate() {
            let at = 0x98 + i * LINKED_SIZE;
            d[at..at + 4].copy_from_slice(&k.put.to_le_bytes());
            d[at + 4..at + 12].copy_from_slice(&k.ring_va.to_le_bytes());
            d[at + 0x14..at + 0x18].copy_from_slice(&k.channel_id.to_le_bytes());
            d[at + 0x18..at + 0x1C].copy_from_slice(&k.count.to_le_bytes());
        }
        d[0x178..0x17C].copy_from_slice(&flags.to_le_bytes());
        d
    }

    #[test]
    fn submission_with_two_linked_queues_as_captured() {
        let linked = [
            Kick {
                put: 3,
                ring_va: 0x0469_4000,
                channel_id: 0x48,
                count: 3,
            },
            Kick {
                put: 1,
                ring_va: 0x046A_4000,
                channel_id: 0x47,
                count: 0,
            },
        ];
        let s = parse_submission(&submit_data(0x50, &linked)).unwrap();
        assert_eq!(s.gp_count, 0);
        assert_eq!(
            s.own,
            Kick {
                put: 7,
                ring_va: 0x0400_0000,
                channel_id: 0x46,
                count: 5
            }
        );
        // A linked record without a count takes the queue's own.
        assert_eq!((s.linked[0].count, s.linked[1].count), (3, 5));
        let ids: [u32; 3] = {
            let mut it = s.kicks().map(|k| k.channel_id);
            [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!(ids, [0x46, 0x48, 0x47]);
        // Without the linked flag the count field is not read.
        let s = parse_submission(&submit_data(0x10, &linked)).unwrap();
        assert_eq!(s.kicks().count(), 1);
    }

    #[test]
    fn ring_change_on_any_channel_refuses_the_whole_submission() {
        let mut d = submit_data(0x50, &[Kick::default(); 2]);
        let unsupported = Err(NvStatus::NOT_SUPPORTED);
        for at in [0x84, 0x98 + 0x0C, 0x98 + LINKED_SIZE + 0x0C] {
            d[at + 3] = 1;
            assert_eq!(parse_submission(&d), unsupported);
            d[at + 3] = 0;
            d[at + 4] = 1;
            assert!(parse_submission(&d).is_ok());
        }
        d[0x98 + 0x0C] = 1;
        d[0x178] = SUBMIT_FLAG_USER_RING as u8;
        assert!(parse_submission(&d).is_ok());
    }

    #[test]
    fn submission_refusals() {
        let bad = Err(NvStatus::INVALID_ARGUMENT);
        let good = submit_data(0x10, &[]);
        assert_eq!(parse_submission(&good[..0x17F]), bad);
        let mut d = good;
        d[0x0C] = 0x70;
        assert_eq!(parse_submission(&d), bad);
        // GP count beyond the buffer.
        let mut d = good;
        d[0x14] = 1;
        assert_eq!(parse_submission(&d), bad);
        // No count of its own: the GP count stands in.
        let mut d = [0u8; SUBMIT_HEADER_SIZE + 16];
        d[..SUBMIT_HEADER_SIZE].copy_from_slice(&good);
        d[0x90] = 0;
        d[0x14] = 2;
        assert_eq!(parse_submission(&d).unwrap().own.count, 2);
        // No user ring: not this module's form.
        assert_eq!(
            parse_submission(&submit_data(0, &[])),
            Err(NvStatus::NOT_SUPPORTED)
        );
        // More linked queues than fit in the header.
        let mut d = submit_data(0x50, &[]);
        d[0x94..0x98].copy_from_slice(&(MAX_LINKED as u32 + 1).to_le_bytes());
        assert_eq!(parse_submission(&d), bad);
        let mut d = submit_data(0x50, &[]);
        d[0x94..0x98].copy_from_slice(&(MAX_LINKED as u32).to_le_bytes());
        assert!(parse_submission(&d).is_ok());
    }

    #[test]
    fn a_kick_must_name_the_queues_own_ring() {
        let ring = BoundRing {
            channel_id: 0x46,
            ring_va: 0x0400_0000,
            entries: 0x2000,
            dead: false,
        };
        let kick = Kick {
            put: 0x1FFF,
            ring_va: 0x0400_0000,
            channel_id: 0x46,
            count: 1,
        };
        assert_eq!(check_kick(&kick, &ring), Ok(0x1FFF));
        for (count, ok) in [(0, false), (0x1FFF, true), (0x2000, false)] {
            assert_eq!(check_kick(&Kick { count, ..kick }, &ring).is_ok(), ok);
        }
        let bad = Err(NvStatus::INVALID_ARGUMENT);
        assert_eq!(
            check_kick(
                &Kick {
                    put: 0x2000,
                    ..kick
                },
                &ring
            ),
            bad
        );
        assert_eq!(
            check_kick(
                &Kick {
                    channel_id: 0x47,
                    ..kick
                },
                &ring
            ),
            bad
        );
        assert_eq!(
            check_kick(
                &Kick {
                    ring_va: 0x1000,
                    ..kick
                },
                &ring
            ),
            bad
        );
        assert_eq!(check_kick(&kick, &BoundRing { dead: true, ..ring }), bad);
    }

    #[test]
    fn gpfifo_entry_words() {
        assert_eq!(
            gpfifo_entry(0x046C_8000, 0x36),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(
            gpfifo_entry(0x12_046C_8000, 0x8000),
            Ok((0x046C_8000, 0x0080_0012))
        );
        assert!(gpfifo_entry(0x100_0000_0000, 4).is_err());
        assert!(gpfifo_entry(0x1002, 4).is_err());
        assert!(gpfifo_entry(0x1000, 0).is_err());
        assert!(gpfifo_entry(0x1000, 0x0100_0000).is_err());
        assert_eq!(gpfifo_entry(0x1000, 0x00FF_FFFC), Ok((0x1000, 0xFFFF_FC00)));
    }

    #[test]
    fn node_flags_and_limits() {
        assert_eq!(node_flags(NodeKind::Graphics3d, true), 0x000C_0001);
        assert_eq!(node_flags(NodeKind::QueueCopy, true), 0x0020_0001);
        assert_eq!(node_flags(NodeKind::Other, true), 0);
        for k in [NodeKind::Graphics3d, NodeKind::QueueCopy, NodeKind::Other] {
            assert_eq!(node_flags(k, false), 0);
            assert_eq!(node_flags(k, true) >> 16, max_in_flight(k));
        }
        assert!(max_in_flight(NodeKind::QueueCopy) as usize <= super::super::hw_queue::DEPTH);
    }

    #[test]
    fn every_enablement_condition_is_needed() {
        let all = Enablement {
            trial_advertise: true,
            submit_ready: true,
            feature_enabled: true,
            interface_version: 0xB004,
            gpu_mmu: true,
        };
        assert!(may_advertise(&all));
        assert!(!may_advertise(&Enablement {
            trial_advertise: false,
            ..all
        }));
        assert!(!may_advertise(&Enablement {
            submit_ready: false,
            ..all
        }));
        assert!(!may_advertise(&Enablement {
            feature_enabled: false,
            ..all
        }));
        assert!(!may_advertise(&Enablement {
            interface_version: 0x8FFF,
            ..all
        }));
        assert!(!may_advertise(&Enablement {
            gpu_mmu: false,
            ..all
        }));
    }

    #[test]
    fn notify_record_and_reset_params() {
        let r = notify_record(4, 0);
        assert_eq!(u32_at(&r, 0), Some(0x0B));
        assert_eq!(u32_at(&r, 8), Some(4));
        assert_eq!(u32_at(&r, 12), Some(0));
        assert!(r[16..].iter().all(|&b| b == 0) && r[4..8] == [0; 4]);
        assert_eq!(
            reset_channel_params(1, 0),
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert!(!destroy_needs_idle_request(9, 9));
        assert!(destroy_needs_idle_request(9, 8));
    }
}
