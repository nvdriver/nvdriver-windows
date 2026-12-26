//! OS-agnostic Robust Channel (RC) error-notifier, TSG-scope gating queue, and
//! `NV2080_NOTIFIERS_RC_ERROR` subdevice action table (`#251`).
//!
//! Models the CPU-RM half of `_kgspRpcRCTriggered` (`krcErrorSetNotifier_IMPL` in
//! `kernel_rc_notification.c`, `gpuNotifySubDeviceEvent_IMPL` in `gpu_rmapi.c`, and
//! `nvdriver/nvdriver@b2e8705d`) in pure `#![no_std]`, `#![forbid(unsafe_code)]`,
//! zero-allocation Rust:
//! - 16-byte `NvNotification` error-notifier record encoding (`status = 0xffff`).
//! - Fixed-capacity FIFO [`RcNotifyQueue`] with in-place channel release, TSG-scope
//!   notifier-backing gating, allocation-sequence capping, and PF/VF (`gfid`) isolation.
//! - Fixed-capacity [`SubdeviceActionTable`] for `DISABLE` / `SINGLE` / `REPEAT`
//!   subdevice notification gating without leaking slots on `DISABLE` or `SINGLE`.

/// Wire size of `NvNotification` (`cl0000.h` / `nvtypes.h`):
/// `+0x00 time_stamp (u64)`, `+0x08 info32 (u32)`, `+0x0c info16 (u16)`, `+0x0e status (u16)`.
pub const NV_NOTIFICATION_BYTES: usize = 16;

/// `notifierStatus` written to slot 0 of the channel error notifier by `krcErrorSetNotifier_IMPL`
/// (`kernel_rc_notification.c:338`).
pub const RC_NOTIFIER_STATUS: u16 = 0xffff;

/// `RC_NOTIFIER_SCOPE_CHANNEL` (`0`): notify only the faulting channel.
pub const RC_NOTIFIER_SCOPE_CHANNEL: u32 = 0;
/// `RC_NOTIFIER_SCOPE_TSG` (`1`): notify every channel in the faulting channel's TSG in
/// membership insertion order (`alloc_seq`).
pub const RC_NOTIFIER_SCOPE_TSG: u32 = 1;

/// `RC_CHANNEL_INFO_TYPE_CHANNEL_INFO` (`rc_channel_info.h`, 615.71.09+): `chid` identifies the
/// channel; any other value looks up the channel by its instance-block address and aperture.
pub const RC_CHANNEL_INFO_TYPE_CHANNEL_INFO: u32 = 0;
/// `INST_BLOCK_APERTURE_VIDEO_MEMORY` (`0`).
pub const INST_BLOCK_APERTURE_VIDEO_MEMORY: u32 = 0;

/// Encodes one 16-byte `NvNotification` error-notifier record (`krcErrorSetNotifier_IMPL`).
pub const fn encode_error_notifier(
    timestamp_ns: u64,
    except_type: u32,
    nv2080_engine_type: u16,
    status: u16,
) -> [u8; NV_NOTIFICATION_BYTES] {
    let mut out = [0u8; NV_NOTIFICATION_BYTES];
    let ts = timestamp_ns.to_le_bytes();
    let i32_b = except_type.to_le_bytes();
    let i16_b = nv2080_engine_type.to_le_bytes();
    let st = status.to_le_bytes();
    out[0] = ts[0];
    out[1] = ts[1];
    out[2] = ts[2];
    out[3] = ts[3];
    out[4] = ts[4];
    out[5] = ts[5];
    out[6] = ts[6];
    out[7] = ts[7];
    out[8] = i32_b[0];
    out[9] = i32_b[1];
    out[10] = i32_b[2];
    out[11] = i32_b[3];
    out[12] = i16_b[0];
    out[13] = i16_b[1];
    out[14] = st[0];
    out[15] = st[1];
    out
}

/// What a queued RC record retains of a channel once that channel is freed or retired on the host.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct GoneChannel {
    pub client: u32,
    /// Owning TSG handle, or `0` when the channel had no TSG.
    pub tsg: u32,
    /// Whether slot 0 of the channel's error notifier had valid backing (`krcErrorSetNotifier`
    /// would have written it instead of stopping with `NV_ERR_OBJECT_NOT_FOUND`).
    pub backed: bool,
}

/// Queued CPU-RM work for one `RC_TRIGGERED` event (`_kgspRpcRCTriggered`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RcNotify {
    /// `NV2080_ENGINE_TYPE_*` written to the notifier's `info16`.
    pub engine: u32,
    pub chid: u32,
    /// Guest function ID (`0` = PF; nonzero = VF).
    pub gfid: u32,
    /// Exception code written to the notifier's `info32` and `NV2080_NOTIFIERS_RC_ERROR`.
    pub except_type: u32,
    /// [`RC_NOTIFIER_SCOPE_CHANNEL`] or [`RC_NOTIFIER_SCOPE_TSG`].
    pub scope: u32,
    /// `rcChannelInfoType` from 615.71.09+ records (`0` = by `chid`, otherwise by `instblk`).
    pub info_type: u32,
    /// Channel instance-block physical address (when `info_type != 0`).
    pub instblk: u64,
    /// Channel instance-block aperture (`0` = video memory).
    pub instblk_aperture: u32,
    /// `partitionAttributionId`, passed as `info16` of `NV2080_NOTIFIERS_RC_ERROR`.
    pub partition: u16,
    /// True for 615.71.09+ records where CPU-RM writes PF channel error notifiers directly.
    pub handler_615: bool,
    /// Highest TSG member `alloc_seq` already processed in an earlier pass (`0` before any).
    pub tsg_done: u64,
    /// Highest TSG member `alloc_seq` eligible for this RC (`u64::MAX` until capped).
    pub tsg_limit: u64,
    /// Lowest `alloc_seq` of a TSG member freed/retired without notifier backing that this
    /// record had not yet passed (`0` = no gate). Stock stops the TSG walk there with
    /// `NV_ERR_OBJECT_NOT_FOUND`.
    pub tsg_gate: u64,
    /// True once the PF channel originally named by this record was freed or host-retired.
    pub channel_gone: bool,
    /// Retained `(client, tsg, backed)` snapshot when `channel_gone` is true.
    pub gone: GoneChannel,
}

impl Default for RcNotify {
    fn default() -> Self {
        Self {
            engine: 0,
            chid: 0,
            gfid: 0,
            except_type: 0,
            scope: RC_NOTIFIER_SCOPE_CHANNEL,
            info_type: RC_CHANNEL_INFO_TYPE_CHANNEL_INFO,
            instblk: 0,
            instblk_aperture: INST_BLOCK_APERTURE_VIDEO_MEMORY,
            partition: 0,
            handler_615: false,
            tsg_done: 0,
            tsg_limit: u64::MAX,
            tsg_gate: 0,
            channel_gone: false,
            gone: GoneChannel::default(),
        }
    }
}

impl RcNotify {
    /// Returns whether this record currently names the live PF channel `(chid, inst)`.
    ///
    /// Only PF records (`gfid == 0`) with a live channel (`!channel_gone`) match host channels;
    /// a VF's `chid` and instance-block space are independent of the PF.
    pub const fn names(&self, chid: u32, inst: u64) -> bool {
        if self.gfid != 0 || self.channel_gone {
            false
        } else if self.info_type == RC_CHANNEL_INFO_TYPE_CHANNEL_INFO {
            self.chid == chid
        } else {
            self.instblk_aperture == INST_BLOCK_APERTURE_VIDEO_MEMORY
                && self.instblk != 0
                && self.instblk == inst
        }
    }

    /// Returns whether this record is a 615.71.09+ PF TSG-scope record that reaches `(client, tsg)`.
    pub fn reaches_tsg(
        &self,
        client: u32,
        tsg: u32,
        lookup_tsg: impl FnOnce(&Self) -> Option<(u32, u32)>,
    ) -> bool {
        if !self.handler_615 || self.gfid != 0 || self.scope != RC_NOTIFIER_SCOPE_TSG || tsg == 0 {
            false
        } else if self.channel_gone {
            (self.gone.client, self.gone.tsg) == (client, tsg)
        } else {
            lookup_tsg(self) == Some((client, tsg))
        }
    }

    /// Returns whether a surviving TSG member at `alloc_seq` should still be notified by this
    /// record (strictly after `tsg_done`, at most `tsg_limit`, and strictly before any `tsg_gate`).
    pub const fn allows_tsg_member(&self, alloc_seq: u64) -> bool {
        alloc_seq > self.tsg_done
            && alloc_seq <= self.tsg_limit
            && (self.tsg_gate == 0 || alloc_seq < self.tsg_gate)
    }

    /// Returns true if a freed/retired TSG member without notifier backing stops this record's
    /// TSG walk (preventing later members and subdevice `RC_ERROR` notification).
    pub const fn halted_by_tsg_gate(&self) -> bool {
        self.tsg_gate != 0 && self.tsg_done < self.tsg_gate
    }
}

/// Fixed-capacity FIFO queue of pending [`RcNotify`] records with in-place channel release and
/// TSG-scope gating.
pub struct RcNotifyQueue<const N: usize> {
    slots: [RcNotify; N],
    head: usize,
    len: usize,
}

impl<const N: usize> RcNotifyQueue<N> {
    pub fn new() -> Self {
        Self {
            slots: [RcNotify::default(); N],
            head: 0,
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    /// Appends `rc` to the tail. Returns `false` if the queue is full (or `N == 0`).
    pub fn push(&mut self, rc: RcNotify) -> bool {
        if N == 0 || self.len >= N {
            return false;
        }
        let idx = (self.head + self.len) % N;
        self.slots[idx] = rc;
        self.len += 1;
        true
    }

    /// Borrows the oldest queued record in place.
    pub fn peek(&self) -> Option<&RcNotify> {
        if self.len == 0 {
            None
        } else {
            Some(&self.slots[self.head])
        }
    }

    /// Mutably borrows the oldest queued record in place (for resumable TSG passes).
    pub fn peek_mut(&mut self) -> Option<&mut RcNotify> {
        if self.len == 0 {
            None
        } else {
            Some(&mut self.slots[self.head])
        }
    }

    /// Removes and returns the oldest queued record.
    pub fn pop(&mut self) -> Option<RcNotify> {
        if self.len == 0 {
            return None;
        }
        let out = self.slots[self.head];
        self.head = (self.head + 1) % N;
        self.len -= 1;
        if self.len == 0 {
            self.head = 0;
        }
        Some(out)
    }

    /// Caps `tsg_limit` on every waiting TSG-scope record so channels allocated after the RC was
    /// queued (`alloc_seq > max_seq`) are never hit by it.
    pub fn cap_tsg_limit(&mut self, max_seq: u64) {
        for offset in 0..self.len {
            let slot = &mut self.slots[(self.head + offset) % N];
            if slot.scope == RC_NOTIFIER_SCOPE_TSG && slot.tsg_limit > max_seq {
                slot.tsg_limit = max_seq;
            }
        }
    }

    /// Marks every waiting PF record that names `(chid, inst)` as `channel_gone`, retaining `gone`
    /// so surviving TSG members and subdevice notifications still run as stock does. Already-gone
    /// records keep their original `GoneChannel` snapshot, and VF records are left untouched.
    pub fn release_channel(&mut self, chid: u32, inst: u64, gone: GoneChannel) {
        for offset in 0..self.len {
            let slot = &mut self.slots[(self.head + offset) % N];
            if slot.names(chid, inst) {
                slot.channel_gone = true;
                slot.gone = gone;
            }
        }
    }

    /// Sets or lowers `tsg_gate` in place on every waiting 615.71.09+ PF TSG-scope record that
    /// reaches `(client, tsg)` and has not yet passed `alloc_seq`.
    pub fn gate_tsg(
        &mut self,
        client: u32,
        tsg: u32,
        alloc_seq: u64,
        mut lookup_tsg: impl FnMut(&RcNotify) -> Option<(u32, u32)>,
    ) {
        if tsg == 0 || alloc_seq == 0 {
            return;
        }
        for offset in 0..self.len {
            let slot = &mut self.slots[(self.head + offset) % N];
            if alloc_seq <= slot.tsg_done || alloc_seq > slot.tsg_limit {
                continue;
            }
            if slot.reaches_tsg(client, tsg, &mut lookup_tsg)
                && (slot.tsg_gate == 0 || alloc_seq < slot.tsg_gate)
            {
                slot.tsg_gate = alloc_seq;
            }
        }
    }

    /// Combined channel teardown/retirement hook matching `queued_rcs_lose_channel`: releases any
    /// record naming `(chid, inst)` first so host-retired channels still reach their TSG through
    /// `gone`, then gates every waiting 615.71.09+ PF TSG-scope record of `gone.tsg` when the
    /// lost channel lacked notifier backing.
    pub fn lose_channel(
        &mut self,
        chid: u32,
        inst: u64,
        alloc_seq: u64,
        gone: GoneChannel,
        lookup_tsg: impl FnMut(&RcNotify) -> Option<(u32, u32)>,
    ) {
        self.release_channel(chid, inst, gone);
        if gone.tsg != 0 && !gone.backed {
            self.gate_tsg(gone.client, gone.tsg, alloc_seq, lookup_tsg);
        }
    }

    /// Removes every waiting PF record naming `(chid, inst)` while preserving FIFO order for all
    /// remaining records (including VF records with the same `chid`).
    pub fn purge_channel(&mut self, chid: u32, inst: u64) {
        if self.len == 0 {
            return;
        }
        let mut kept = 0usize;
        for offset in 0..self.len {
            let src = (self.head + offset) % N;
            if !self.slots[src].names(chid, inst) {
                let dst = (self.head + kept) % N;
                if dst != src {
                    self.slots[dst] = self.slots[src];
                }
                kept += 1;
            }
        }
        self.len = kept;
        if self.len == 0 {
            self.head = 0;
        }
    }
}

impl<const N: usize> Default for RcNotifyQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// `NV2080_CTRL_EVENT_SET_NOTIFICATION_ACTION_*` gating mode for one `(client, subdevice)` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NotifyAction {
    Disable = 0,
    Single = 1,
    Repeat = 2,
}

impl NotifyAction {
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Disable),
            1 => Some(Self::Single),
            2 => Some(Self::Repeat),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ActionSlot {
    client: u32,
    subdevice: u32,
    action: u8,
}

/// Fixed-capacity table of armed `(client, subdevice)` actions for a subdevice notifier such as
/// `NV2080_NOTIFIERS_RC_ERROR` (`gpuNotifySubDeviceEvent_IMPL`).
///
/// `Disable` frees the slot rather than retaining a zeroed entry, and `notify_all` unconditionally
/// disarms and frees `Single` slots after delivery, matching `gpu_rmapi.c` and
/// `nvdriver/nvdriver@b2e8705d`.
pub struct SubdeviceActionTable<const N: usize> {
    slots: [ActionSlot; N],
}

impl<const N: usize> SubdeviceActionTable<N> {
    pub const fn new() -> Self {
        Self {
            slots: [ActionSlot {
                client: 0,
                subdevice: 0,
                action: 0,
            }; N],
        }
    }

    /// Number of currently armed `(client, subdevice)` entries.
    pub fn armed_count(&self) -> usize {
        self.slots.iter().filter(|s| s.action != 0).count()
    }

    /// Returns the armed action for `(client, subdevice)`, or [`NotifyAction::Disable`] if absent.
    pub fn get(&self, client: u32, subdevice: u32) -> NotifyAction {
        for slot in &self.slots {
            if slot.action != 0 && slot.client == client && slot.subdevice == subdevice {
                return match slot.action {
                    1 => NotifyAction::Single,
                    2 => NotifyAction::Repeat,
                    _ => NotifyAction::Disable,
                };
            }
        }
        NotifyAction::Disable
    }

    /// Updates `(client, subdevice)` to `action`. `Disable` removes any existing entry and always
    /// succeeds; `Single` / `Repeat` returns `false` only if the table has no free slot.
    pub fn set_action(&mut self, client: u32, subdevice: u32, action: NotifyAction) -> bool {
        if client == 0 || subdevice == 0 {
            return false;
        }
        let mut free_idx = None;
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.action != 0 && slot.client == client && slot.subdevice == subdevice {
                if action == NotifyAction::Disable {
                    *slot = ActionSlot::default();
                } else {
                    slot.action = action as u8;
                }
                return true;
            }
            if slot.action == 0 && free_idx.is_none() {
                free_idx = Some(i);
            }
        }
        if action == NotifyAction::Disable {
            return true;
        }
        let Some(idx) = free_idx else {
            return false;
        };
        self.slots[idx] = ActionSlot {
            client,
            subdevice,
            action: action as u8,
        };
        true
    }

    /// Delivers the event to every armed `(client, subdevice)` and unconditionally disarms/frees
    /// every `Single` entry (matching `gpuNotifySubDeviceEvent_IMPL`).
    pub fn notify_all(&mut self, mut deliver: impl FnMut(u32, u32)) {
        for slot in &mut self.slots {
            if slot.action == 0 {
                continue;
            }
            let client = slot.client;
            let subdevice = slot.subdevice;
            let single = slot.action == NotifyAction::Single as u8;
            if single {
                *slot = ActionSlot::default();
            }
            deliver(client, subdevice);
        }
    }

    /// Removes all entries belonging to `client` (on client teardown).
    pub fn remove_client(&mut self, client: u32) {
        for slot in &mut self.slots {
            if slot.action != 0 && slot.client == client {
                *slot = ActionSlot::default();
            }
        }
    }

    /// Removes the entry for `(client, subdevice)` (on subdevice teardown).
    pub fn remove_subdevice(&mut self, client: u32, subdevice: u32) {
        for slot in &mut self.slots {
            if slot.action != 0 && slot.client == client && slot.subdevice == subdevice {
                *slot = ActionSlot::default();
            }
        }
    }
}

impl<const N: usize> Default for SubdeviceActionTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn pf_chid(chid: u32) -> RcNotify {
        RcNotify {
            chid,
            info_type: RC_CHANNEL_INFO_TYPE_CHANNEL_INFO,
            handler_615: true,
            ..RcNotify::default()
        }
    }

    #[test]
    fn error_notifier_encodes_exact_16_byte_nv_notification() {
        let bytes = encode_error_notifier(0x0102_0304_0506_0708, 31, 0x0001, RC_NOTIFIER_STATUS);
        assert_eq!(bytes.len(), 16);
        assert_eq!(
            u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            0x0102_0304_0506_0708
        );
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 31);
        assert_eq!(u16::from_le_bytes(bytes[12..14].try_into().unwrap()), 1);
        assert_eq!(
            u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
            0xffff
        );
    }

    #[test]
    fn release_keeps_gone_channel_once_and_ignores_vf_records() {
        let mut q: RcNotifyQueue<8> = RcNotifyQueue::new();
        assert!(q.push(pf_chid(3)));
        assert!(q.push(pf_chid(4)));
        assert!(q.push(RcNotify {
            chid: 9,
            info_type: 1,
            instblk: 0x7_0000_4000,
            instblk_aperture: INST_BLOCK_APERTURE_VIDEO_MEMORY,
            handler_615: true,
            ..RcNotify::default()
        }));
        assert!(q.push(RcNotify {
            gfid: 1,
            ..pf_chid(4)
        }));

        let first = GoneChannel {
            client: 0xc1,
            tsg: 0x10,
            backed: true,
        };
        let second = GoneChannel {
            client: 0xc2,
            tsg: 0x20,
            backed: false,
        };
        q.release_channel(4, 0x7_0000_4000, first);
        // Second release on the same channel (e.g. final free after host retirement) must not
        // overwrite the original GoneChannel snapshot.
        q.release_channel(4, 0x7_0000_4000, second);

        let mut got = Vec::new();
        while let Some(rc) = q.pop() {
            assert!(!rc.names(4, 0x7_0000_4000));
            got.push((rc.chid, rc.gfid, rc.channel_gone, rc.gone));
        }
        let none = GoneChannel::default();
        assert_eq!(
            got,
            [
                (3, 0, false, none),
                (4, 0, true, first),
                (9, 0, true, first),
                (4, 1, false, none),
            ]
        );
    }

    #[test]
    fn lose_channel_gates_all_615_tsg_records_and_respects_resumed_pass() {
        let mut q: RcNotifyQueue<8> = RcNotifyQueue::new();
        // Record 0: names member A (chid 10), TSG scope, not yet started.
        assert!(q.push(RcNotify {
            scope: RC_NOTIFIER_SCOPE_TSG,
            ..pf_chid(10)
        }));
        // Record 1: names member A (chid 10), already passed member B (seq 20).
        assert!(q.push(RcNotify {
            scope: RC_NOTIFIER_SCOPE_TSG,
            tsg_done: 25,
            ..pf_chid(10)
        }));
        // Record 2: channel-scope record on member A — must not get a TSG gate.
        assert!(q.push(RcNotify {
            scope: RC_NOTIFIER_SCOPE_CHANNEL,
            ..pf_chid(10)
        }));
        // Record 3: pre-615 TSG record — handler_615 == false, not gated.
        assert!(q.push(RcNotify {
            scope: RC_NOTIFIER_SCOPE_TSG,
            handler_615: false,
            ..pf_chid(10)
        }));

        // Cap before channel D (seq 40) is allocated.
        q.cap_tsg_limit(30);

        // First member A (seq 10, backed) is freed, then member B (seq 20, unbacked) is freed.
        q.lose_channel(
            10,
            0,
            10,
            GoneChannel {
                client: 0xc1,
                tsg: 0x77,
                backed: true,
            },
            |_| None,
        );
        q.lose_channel(
            11,
            0,
            20,
            GoneChannel {
                client: 0xc1,
                tsg: 0x77,
                backed: false,
            },
            |_| None,
        );

        let r0 = q.pop().unwrap();
        assert!(r0.channel_gone);
        assert_eq!(r0.tsg_gate, 20);
        assert_eq!(r0.tsg_limit, 30);
        assert!(r0.allows_tsg_member(15));
        assert!(!r0.allows_tsg_member(20));
        assert!(!r0.allows_tsg_member(25));
        assert!(r0.halted_by_tsg_gate());

        let r1 = q.pop().unwrap();
        assert_eq!(
            r1.tsg_gate, 0,
            "pass already past seq 20 must not be gated by seq 20"
        );
        assert!(r1.allows_tsg_member(30));
        assert!(!r1.allows_tsg_member(31));
        assert!(!r1.halted_by_tsg_gate());

        let r2 = q.pop().unwrap();
        assert_eq!(r2.tsg_gate, 0);

        let r3 = q.pop().unwrap();
        assert_eq!(r3.tsg_gate, 0);
    }

    #[test]
    fn purge_preserves_order_and_keeps_vf_and_other_instblk() {
        let mut q: RcNotifyQueue<8> = RcNotifyQueue::new();
        assert!(q.push(pf_chid(1)));
        assert!(q.push(pf_chid(2)));
        assert!(q.push(RcNotify {
            gfid: 2,
            ..pf_chid(2)
        }));
        assert!(q.push(RcNotify {
            chid: 99,
            info_type: 1,
            instblk: 0x9000,
            ..pf_chid(99)
        }));
        assert!(q.push(pf_chid(3)));

        q.purge_channel(2, 0x8000);
        let mut out = Vec::new();
        while let Some(r) = q.pop() {
            out.push((r.chid, r.gfid, r.instblk));
        }
        assert_eq!(out, [(1, 0, 0), (2, 2, 0), (99, 0, 0x9000), (3, 0, 0)]);
        assert!(q.is_empty());
    }

    #[test]
    fn purge_channel_preserves_order_across_wrapped_ring_boundary() {
        let mut q: RcNotifyQueue<5> = RcNotifyQueue::new();
        // Fill slots 0..5, then pop 3 so head advances to 3.
        for chid in [10, 20, 30, 40, 50] {
            assert!(q.push(pf_chid(chid)));
        }
        assert!(!q.push(pf_chid(60)));
        assert_eq!(q.pop().unwrap().chid, 10);
        assert_eq!(q.pop().unwrap().chid, 20);
        assert_eq!(q.pop().unwrap().chid, 30);
        assert_eq!(q.head, 3);

        // Push 3 more so live entries span slots [3, 4, 0, 1, 2] across the wrap boundary,
        // with matching chid 40 at slot 3 (pre-wrap) and slot 1 (post-wrap).
        assert!(q.push(pf_chid(70)));
        assert!(q.push(pf_chid(40)));
        assert!(q.push(pf_chid(80)));
        assert_eq!(q.len(), 5);

        q.purge_channel(40, 0);
        assert_eq!(q.len(), 3);
        let mut out = Vec::new();
        while let Some(r) = q.pop() {
            out.push(r.chid);
        }
        assert_eq!(out, [50, 70, 80]);
        assert!(q.is_empty());
        assert_eq!(q.head, 0);
    }

    #[test]
    fn subdevice_action_table_frees_on_disable_and_single_delivery() {
        let mut tbl: SubdeviceActionTable<2> = SubdeviceActionTable::new();
        assert!(tbl.set_action(0xc1, 0x2080_0001, NotifyAction::Single));
        assert!(tbl.set_action(0xc2, 0x2080_0002, NotifyAction::Repeat));
        assert_eq!(tbl.armed_count(), 2);
        // Full table rejects a third distinct entry.
        assert!(!tbl.set_action(0xc3, 0x2080_0003, NotifyAction::Repeat));

        // First fire delivers to both and frees the Single slot immediately.
        let mut delivered = Vec::new();
        tbl.notify_all(|c, s| delivered.push((c, s)));
        assert_eq!(delivered, [(0xc1, 0x2080_0001), (0xc2, 0x2080_0002)]);
        assert_eq!(tbl.armed_count(), 1);
        assert_eq!(tbl.get(0xc1, 0x2080_0001), NotifyAction::Disable);
        assert_eq!(tbl.get(0xc2, 0x2080_0002), NotifyAction::Repeat);

        // Freed slot can now be reused by a new client.
        assert!(tbl.set_action(0xc3, 0x2080_0003, NotifyAction::Repeat));
        assert_eq!(tbl.armed_count(), 2);

        // Disabling frees the slot cleanly.
        assert!(tbl.set_action(0xc2, 0x2080_0002, NotifyAction::Disable));
        assert_eq!(tbl.armed_count(), 1);
        assert_eq!(tbl.get(0xc2, 0x2080_0002), NotifyAction::Disable);

        // Client removal clears remaining entries.
        tbl.remove_client(0xc3);
        assert_eq!(tbl.armed_count(), 0);
    }
}
