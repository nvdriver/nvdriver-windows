//! Clean-room GSP-RM RPC framing, large-RPC continuation protocol, GA100 PCE-LCE mapping,
//! media engine descriptors, and MMU v3 page-table walkers.
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`; mirrors `nvdriver/nvdriver`'s `ga10x_gsp.rs`
//! queue/RPC/MMU v3 helpers for shared Windows/Linux GSP-RM parity.

use super::ga10x_gsp::{align_up, copy, rd32, rd64, span, wr32, zero, Error, Result, GSP_PAGE};
use super::gsp_rpc::{
    mctp_header_version, nvdm_header_vendor_id, GspAbiVersion, RpcHeader, MCTP_HEADER_VERSION_1,
    MCTP_MAGIC, MCTP_MSG_HEADER_VENDOR_ID_NV, MSG_ELEM_HDR_620_NO_ENC, NVDM_TYPE_RM_RPC,
};

/// `GSP_MSG_QUEUE_ELEMENT` header size in the R580 GSP-RM ABI.
pub const ELEMENT_HEADER_BYTES: usize = 48;
/// `rpc_message_header_v`: header version, signature, length, function, rpc_result,
/// rpc_result_private, sequence, spare/gfid.
pub const RPC_HEADER_BYTES: usize = 32;
/// The largest element this code sends or accepts: 16 pages.
pub const MAX_ELEMENT_BYTES: usize = 16 * GSP_PAGE as usize;
/// Largest RPC payload in one R580 command-queue element.
pub const MAX_RPC_PAYLOAD: usize = MAX_ELEMENT_BYTES - ELEMENT_HEADER_BYTES - RPC_HEADER_BYTES;

/// Builds one R580 command-queue element in `buf` (zeroed first by the caller, at least the
/// returned length): the RPC header with `payload_len` payload bytes already at
/// `ELEMENT_HEADER_BYTES + RPC_HEADER_BYTES`, the element header with `elem_seq`, and the XOR
/// checksum over the whole page-padded element. Returns the element length (pages * 4 KiB).
pub fn frame_element(
    buf: &mut [u8],
    function: u32,
    payload_len: usize,
    rpc_seq: u32,
    elem_seq: u32,
) -> Result<usize> {
    if payload_len > MAX_RPC_PAYLOAD {
        return Err(Error::BadLayout);
    }
    let rpc_len = RPC_HEADER_BYTES + payload_len;
    let len = align_up((ELEMENT_HEADER_BYTES + rpc_len) as u64, GSP_PAGE) as usize;
    if len > MAX_ELEMENT_BYTES || buf.len() < len {
        return Err(Error::BadLayout);
    }
    let r = ELEMENT_HEADER_BYTES;
    RpcHeader::request(function, payload_len as u32, rpc_seq, 0)
        .encode(&mut buf[r..r + RPC_HEADER_BYTES])
        .map_err(|_| Error::BadLayout)?;
    wr32(buf, 32, 0)?;
    wr32(buf, 36, elem_seq)?;
    wr32(buf, 40, (len / GSP_PAGE as usize) as u32)?;
    wr32(buf, 44, 0)?;
    let mut sum = 0u64;
    for i in 0..len / 8 {
        sum ^= rd64(buf, i * 8)?;
    }
    wr32(buf, 32, (sum >> 32) as u32 ^ sum as u32)?;
    Ok(len)
}

// ---- element framing per GSP-RM wire ABI ----
//
// R580 (Turing/GA100/GA10x/AD10x) puts a 48-byte `GSP_MSG_QUEUE_ELEMENT` header in front of the
// RPC and page-pads the element; R620 uses a 24-byte (`0x18`) MCTP + NVDM header and is not
// page-padded on the wire. The queue advances by `div_ceil(length, 4 KiB)` pages in both cases.

/// Element header bytes in front of the RPC header for `abi` (48 for R580, 24 for R620).
pub const fn element_header_bytes(abi: GspAbiVersion) -> usize {
    match abi {
        GspAbiVersion::R620 => MSG_ELEM_HDR_620_NO_ENC,
        GspAbiVersion::R580 => ELEMENT_HEADER_BYTES,
    }
}

/// Largest RPC payload a single element carries for `abi`.
pub const fn max_rpc_payload(abi: GspAbiVersion) -> usize {
    MAX_ELEMENT_BYTES - element_header_bytes(abi) - RPC_HEADER_BYTES
}

/// Records of one RPC with a `len`-byte payload and `max_payload` bytes per record, as stock
/// `rpc.c` `_issueRpcLarge` splits it: one per `max_payload` bytes, at least one. Records after
/// the first are `CONTINUATION_RECORD`s. Returns `usize::MAX` when `max_payload == 0` and `len > 0`.
pub const fn rpc_records_for(len: usize, max_payload: usize) -> usize {
    if len == 0 {
        1
    } else if max_payload == 0 {
        usize::MAX
    } else {
        len.div_ceil(max_payload)
    }
}

/// Records of one RPC with a `len`-byte payload, as stock `rpc.c` `_issueRpcLarge` splits it:
/// one per [`max_rpc_payload`] bytes, at least one.
pub const fn rpc_records(len: usize, abi: GspAbiVersion) -> usize {
    rpc_records_for(len, max_rpc_payload(abi))
}

/// The payload bytes of record `k` of [`rpc_records_for`].
pub fn rpc_record_span_for(len: usize, k: usize, max_payload: usize) -> core::ops::Range<usize> {
    let start = k.saturating_mul(max_payload).min(len);
    start..start.saturating_add(max_payload).min(len)
}

/// The payload bytes of record `k` of [`rpc_records`].
pub fn rpc_record_span(len: usize, k: usize, abi: GspAbiVersion) -> core::ops::Range<usize> {
    rpc_record_span_for(len, k, max_rpc_payload(abi))
}

/// Function id of record `k` of [`rpc_records`]: `function` for the first,
/// `CONTINUATION_RECORD` (`0x47`) after it.
pub const fn rpc_record_function(function: u32, k: usize) -> u32 {
    if k == 0 {
        function
    } else {
        super::gsp_rpc::func::CONTINUATION_RECORD
    }
}

/// Where a reply record lands in a `buf_len`-byte reply buffer with `got` bytes already joined.
pub fn rpc_reply_slot(buf_len: usize, got: usize) -> core::ops::Range<usize> {
    got.min(buf_len)..buf_len
}

/// Records on the queue whose replies are no longer waited for when the send stops at record `k`.
pub fn rpc_large_dropped(records: usize, k: usize, pushed: bool) -> core::ops::Range<usize> {
    if pushed {
        k.saturating_add(1).min(records)..records
    } else {
        0..k.min(records)
    }
}

/// Most records a large RPC may use: half of the stale ring.
pub const RPC_LARGE_MAX_RECORDS: usize = 4;
/// Slots of the transport's stale ring: `(function, sequence)` of replies dropped on arrival.
pub const RPC_STALE_SLOTS: usize = 8;

/// What the receive of a large RPC does after reply record `k` of `n` payload bytes lands at `got`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LargeReply {
    /// Wait for record `k + 1`; this many bytes are joined.
    Next(usize),
    /// The reply is complete with this many bytes.
    Done(usize),
    /// The record does not fit the buffer: the reply bytes it needs (at most `usize::MAX`).
    Overflow(usize),
}

/// Why a large RPC failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LargeRpcErr {
    /// More records than [`RPC_LARGE_MAX_RECORDS`].
    TooLarge,
    /// The send of a record failed: errno, and whether an earlier record is on the queue.
    Push(i32, bool),
    /// The wait for a reply record failed.
    Wait(i32),
    /// A reply record does not fit the buffer: the reply bytes it needs.
    Overflow(usize),
}

/// Returns the control result, or permits native fallback for an unsupported or unsent request.
pub fn route_control_reply<T>(
    reply: core::result::Result<(u32, Option<T>), (i32, bool)>,
) -> Option<core::result::Result<T, u32>> {
    use crate::rmapi::status::{INVALID_STATE, NOT_SUPPORTED};
    match reply {
        Ok((0, body)) => Some(body.ok_or(NOT_SUPPORTED.0)),
        Ok((st, _)) if st == NOT_SUPPORTED.0 => None,
        Ok((st, _)) => Some(Err(st)),
        Err((_, false)) => None,
        Err((_, true)) => Some(Err(INVALID_STATE.0)),
    }
}

/// A successful control with no parameters needs only the reply header.
pub fn route_control_copyback(
    reply: core::result::Result<(u32, bool), (i32, bool)>,
    params_len: usize,
) -> Option<core::result::Result<bool, u32>> {
    let reply = reply.map(|(st, copied)| (st, (copied || params_len == 0).then_some(copied)));
    route_control_reply(reply)
}

/// Returns `true` when a reply's parameters are copied back although the control failed.
///
/// Shares [`super::gsp_rpc::control_request_flags`]'s `RMCTRL_FLAGS_COPYOUT_ON_ERROR` (`0x800`)
/// command table (`bit 0`). `NOT_SUPPORTED` is excluded so [`route_control_reply`] can let a
/// native handler inspect the request parameters unmodified.
pub const fn control_copies_params_on_error(cmd: u32, st: u32) -> bool {
    (super::gsp_rpc::control_request_flags(cmd, 0) & 1) != 0
        && st != 0
        && st != crate::rmapi::status::NOT_SUPPORTED.0
}

/// Transport interface used by [`rpc_large_for`] and [`rpc_large`].
pub trait LargeRpcIo {
    /// Takes the next RPC sequence.
    fn take_seq(&mut self) -> u32;
    /// Sends one record.
    fn push_record(
        &mut self,
        function: u32,
        payload: &[u8],
        seq: u32,
    ) -> core::result::Result<(), i32>;
    /// Waits for the reply record and copies up to `rx.len()` payload bytes into `rx`.
    /// Returns `(rpc_result, payload bytes of the record)`. On error, `(function, seq)` has
    /// already been marked stale.
    fn wait_record(
        &mut self,
        function: u32,
        seq: u32,
        rx: &mut [u8],
    ) -> core::result::Result<(u32, usize), i32>;
    /// Marks `(function, seq)` stale so its reply is dropped when it arrives.
    fn mark_stale_record(&mut self, function: u32, seq: u32);
    /// Notes a reply that ended before `tx_len` bytes were joined.
    fn note_early_end(&mut self, function: u32, joined: usize, tx_len: usize);
}

/// Receive step of a large RPC with `max_payload` payload bytes per record, matching `rpc.c`
/// `_issueRpcLarge`. The reply ends when joined bytes reach the request, on a short record, or
/// on the last record.
pub fn rpc_large_reply_for(
    records: usize,
    tx_len: usize,
    buf_len: usize,
    k: usize,
    got: usize,
    n: usize,
    max_payload: usize,
) -> LargeReply {
    let Some(joined) = got.checked_add(n).filter(|&j| j <= buf_len) else {
        return LargeReply::Overflow(got.saturating_add(n));
    };
    if joined >= tx_len || n < max_payload || k + 1 >= records {
        LargeReply::Done(joined)
    } else {
        LargeReply::Next(joined)
    }
}

/// Receive step of a large RPC for `abi`, matching `rpc.c` `_issueRpcLarge`.
pub fn rpc_large_reply(
    records: usize,
    tx_len: usize,
    buf_len: usize,
    k: usize,
    got: usize,
    n: usize,
    abi: GspAbiVersion,
) -> LargeReply {
    rpc_large_reply_for(records, tx_len, buf_len, k, got, n, max_rpc_payload(abi))
}

/// Sends and receives a request in `buf[..tx_len]` with up to `max_payload` payload bytes per
/// record, matching stock `rpc.c` `_issueRpcLarge`: record 0 carries `function`, records
/// `1..records` carry `CONTINUATION_RECORD` (`0x47`), each with its own sequence.
pub fn rpc_large_for<T: LargeRpcIo>(
    io: &mut T,
    function: u32,
    buf: &mut [u8],
    tx_len: usize,
    max_payload: usize,
) -> core::result::Result<(u32, usize), LargeRpcErr> {
    if max_payload == 0 {
        return Err(LargeRpcErr::TooLarge);
    }
    let tx_len = tx_len.min(buf.len());
    let records = rpc_records_for(tx_len, max_payload);
    if records > RPC_LARGE_MAX_RECORDS {
        return Err(LargeRpcErr::TooLarge);
    }
    let mut first = 0u32;
    for k in 0..records {
        let f = rpc_record_function(function, k);
        let span = rpc_record_span_for(tx_len, k, max_payload);
        let seq = io.take_seq();
        if k == 0 {
            first = seq;
        }
        if let Err(e) = io.push_record(f, &buf[span], seq) {
            for j in rpc_large_dropped(records, k, false) {
                io.mark_stale_record(
                    rpc_record_function(function, j),
                    first.wrapping_add(j as u32),
                );
            }
            return Err(LargeRpcErr::Push(e, k > 0));
        }
    }

    let mut got = 0usize;
    let mut result = 0u32;
    let mut k = 0usize;
    while k < records {
        let f = rpc_record_function(function, k);
        let seq = first.wrapping_add(k as u32);
        let slot = rpc_reply_slot(buf.len(), got);
        match io.wait_record(f, seq, &mut buf[slot]) {
            Ok((res, n)) => {
                result = res;
                if function == super::gsp_rpc::func::ALLOC_MEMORY {
                    // `_issuePteDescRpc` sends with `bBidirectional == false`: only record 0 is answered.
                    for j in rpc_large_dropped(records, k, true) {
                        io.mark_stale_record(
                            rpc_record_function(function, j),
                            first.wrapping_add(j as u32),
                        );
                    }
                    return Ok((result, n.min(buf.len())));
                }
                match rpc_large_reply_for(records, tx_len, buf.len(), k, got, n, max_payload) {
                    LargeReply::Next(joined) => {
                        got = joined;
                        k += 1;
                    }
                    LargeReply::Done(joined) => {
                        if joined < tx_len {
                            io.note_early_end(function, joined, tx_len);
                        }
                        for j in rpc_large_dropped(records, k, true) {
                            io.mark_stale_record(
                                rpc_record_function(function, j),
                                first.wrapping_add(j as u32),
                            );
                        }
                        return Ok((result, joined));
                    }
                    LargeReply::Overflow(len) => {
                        for j in rpc_large_dropped(records, k, true) {
                            io.mark_stale_record(
                                rpc_record_function(function, j),
                                first.wrapping_add(j as u32),
                            );
                        }
                        return Err(LargeRpcErr::Overflow(len));
                    }
                }
            }
            Err(e) => {
                for j in rpc_large_dropped(records, k, true) {
                    io.mark_stale_record(
                        rpc_record_function(function, j),
                        first.wrapping_add(j as u32),
                    );
                }
                return Err(LargeRpcErr::Wait(e));
            }
        }
    }
    Ok((result, got))
}

/// Sends and receives a multi-record RPC for `abi` using [`rpc_large_for`].
pub fn rpc_large<T: LargeRpcIo>(
    io: &mut T,
    function: u32,
    buf: &mut [u8],
    tx_len: usize,
    abi: GspAbiVersion,
) -> core::result::Result<(u32, usize), LargeRpcErr> {
    rpc_large_for(io, function, buf, tx_len, max_rpc_payload(abi))
}

/// `NV2080_CTRL_CMD_CE_UPDATE_PCE_LCE_MAPPINGS_V2` (`ctrl2080ce.h`): `pceLceMap[32]`,
/// `grceConfig[4]` at `0x80`, `exposeCeMask` `0x90`, `bUpdateNvlinkPceLce` `0x94`,
/// `shimInstance` `0x98`.
pub const CE_UPDATE_PCE_LCE_V2: u32 = 0x2080_2a0d;
pub const CE_PCE_LCE_V2_BYTES: usize = 0x9c;
/// `NV2080_CTRL_CMD_CE_GET_HUB_PCE_MASK_V2` (`ctrl2080ce.h`): `connectingHubPceMasks[32]`,
/// `fbhubPceMask` `0x80`, `shimInstance` `0x84`.
pub const CE_GET_HUB_PCE_MASK_V2: u32 = 0x2080_2a0e;
pub const CE_HUB_PCE_V2_BYTES: usize = 0x88;
/// `NV2080_CTRL_CMD_INTERNAL_HSHUB_GET_NUM_UNITS` (`ctrl2080internal.h`): `numHshubs`.
pub const HSHUB_GET_NUM_UNITS: u32 = 0x2080_0a8b;

/// Computes the GA100 single-PCIe (no NVLink peer) PCE-to-LCE mapping (`kceGetMappings_GA100`)
/// from a `GET_HUB_PCE_MASK_V2` reply into `UPDATE_PCE_LCE_MAPPINGS_V2` params.
/// Returns `exposeCeMask`.
pub fn ga100_pce_lce_map(hub: &[u8], num_hshubs: u32, gen4: bool, out: &mut [u8]) -> Result<u32> {
    const NONE: u32 = 0xf;
    const PCES: usize = 18; // NV_CE_PCE2LCE_CONFIG__SIZE_1 (ga100 dev_ce.h)
    const PCE_MASK: u32 = (1 << PCES) - 1;
    if hub.len() < CE_HUB_PCE_V2_BYTES || out.len() < CE_PCE_LCE_V2_BYTES {
        return Err(Error::Truncated);
    }
    // CE_GET_LOWEST_AVAILABLE_IDX: no bit -> 0xffffffff; a bit of an index >= 32 wraps as on x86.
    let low = |x: u32| {
        if x == 0 || x == u32::MAX {
            u32::MAX
        } else {
            x.trailing_zeros()
        }
    };
    let bit = |i: u32| 1u32.wrapping_shl(i);
    let fb = rd32(hub, 0x80)? & PCE_MASK;
    let mut map = [NONE; 32];
    let mut taken = 0u32;

    // A. sysmem over PCIe: FBHUB PCEs to LCE 2, 3 (NV_CE_SYS_ALLOWED_LCE_MASK)
    let mut expose = 0x0cu32;
    let (mut lces, mut f) = (0x0cu32, fb);
    while f != 0 && lces != 0 {
        map[low(f) as usize] = low(lces);
        f &= f - 1;
        lces &= lces.wrapping_sub(1);
    }

    // B. no peer: first even async LCE (4) on NV_CE_NUM_DEFAULT_PCES = 2 PCEs of hub 0
    let h0 = rd32(hub, 0)? & PCE_MASK;
    for _ in 0..2 {
        let p = low(h0 & !taken);
        taken |= bit(p);
        map[(p & 31) as usize] = 4;
    }
    expose |= 1 << 4;

    // C. GRCEs (NV_CE_GRCE_ALLOWED_LCE_MASK) on the FBHUB PCEs
    let mut lces = 0x3u32;
    expose |= lces;
    let mut f = fb;
    let mut grce = [0u32; 2];
    for g in grce.iter_mut() {
        if f == 0 {
            break;
        }
        let p = low(f) as usize;
        f &= !bit(p as u32);
        let l = map[p];
        if bit(l) & expose != 0 {
            *g = (1 << 30) | (l & 0xf);
            if gen4 && (bit(l) & 0x8) != 0 {
                for h in 0..num_hshubs.min(32) as usize {
                    let free = rd32(hub, 4 * h)? & PCE_MASK & !taken;
                    if free != 0 {
                        let q = low(free);
                        taken |= bit(q);
                        map[q as usize] = l;
                        map[p] = NONE;
                        break;
                    }
                }
            }
        } else {
            let l = low(lces);
            map[p] = l;
            lces &= !bit(l);
        }
    }

    for (i, &m) in map.iter().enumerate() {
        wr32(out, 4 * i, if i < PCES { m } else { NONE })?;
    }
    wr32(out, 0x80, grce[0])?;
    wr32(out, 0x84, grce[1])?;
    wr32(out, 0x88, NONE)?;
    wr32(out, 0x8c, NONE)?;
    wr32(out, 0x90, expose)?;
    wr32(out, 0x94, 1)?;
    wr32(out, 0x98, 0)?;
    Ok(expose)
}

/// Builds one command-queue element for `abi`, zeroing the bytes it uses.
///
/// - R580: element header + RPC header + payload, page padded, XOR checksummed ([`frame_element`]).
/// - R620: MCTP + NVDM frame around the same RPC header and payload
///   ([`super::gsp_rpc::pack_message_620`]).
pub fn frame_element_abi(
    buf: &mut [u8],
    function: u32,
    payload: &[u8],
    rpc_seq: u32,
    elem_seq: u32,
    abi: GspAbiVersion,
) -> Result<usize> {
    if payload.len() > max_rpc_payload(abi) {
        return Err(Error::BadLayout);
    }
    match abi {
        GspAbiVersion::R580 => {
            let hdr = element_header_bytes(abi);
            let total =
                align_up((hdr + RPC_HEADER_BYTES + payload.len()) as u64, GSP_PAGE) as usize;
            if total > MAX_ELEMENT_BYTES || buf.len() < total {
                return Err(Error::BadLayout);
            }
            zero(&mut buf[..total]);
            copy(
                &mut buf[hdr + RPC_HEADER_BYTES..hdr + RPC_HEADER_BYTES + payload.len()],
                payload,
            );
            frame_element(buf, function, payload.len(), rpc_seq, elem_seq)
        }
        GspAbiVersion::R620 => {
            let rpc = RpcHeader::request(function, payload.len() as u32, rpc_seq, 0);
            let (total, _pages) =
                super::gsp_rpc::pack_message_620(buf, NVDM_TYPE_RM_RPC, &rpc, payload, false, None)
                    .map_err(|_| Error::BadLayout)?;
            Ok(total)
        }
    }
}

/// RPC header of a received element, read from the first byte of the element in the queue.
pub fn parse_reply_abi(head: &[u8], abi: GspAbiVersion) -> Result<RpcReply> {
    match abi {
        GspAbiVersion::R580 => {
            if head.len() < ELEMENT_HEADER_BYTES + RPC_HEADER_BYTES {
                return Err(Error::Truncated);
            }
            RpcReply::parse(&head[ELEMENT_HEADER_BYTES..])
        }
        GspAbiVersion::R620 => {
            if head.len() < MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES {
                return Err(Error::Truncated);
            }
            if rd32(head, 0)? != MCTP_MAGIC {
                return Err(Error::BadMagic);
            }
            if mctp_header_version(rd32(head, 8)?) != MCTP_HEADER_VERSION_1 as u8 {
                return Err(Error::BadLayout);
            }
            if nvdm_header_vendor_id(rd32(head, 12)?) != MCTP_MSG_HEADER_VENDOR_ID_NV as u16 {
                return Err(Error::BadMagic);
            }
            let rpc = RpcHeader::decode(&head[MSG_ELEM_HDR_620_NO_ENC..])
                .map_err(|_| Error::BadLayout)?;
            if (rpc.length as usize) < RPC_HEADER_BYTES {
                return Err(Error::BadLayout);
            }
            let mctp_bytes = rd32(head, 4)? as usize;
            let nvdm_bytes = rd32(head, 0x10)? as usize;
            if MSG_ELEM_HDR_620_NO_ENC.checked_add(nvdm_bytes) != Some(mctp_bytes)
                || mctp_bytes > MAX_ELEMENT_BYTES
                || nvdm_bytes < RPC_HEADER_BYTES
                || rpc.length as usize > nvdm_bytes
            {
                return Err(Error::BadLayout);
            }
            Ok(RpcReply {
                length: rpc.length,
                function: rpc.function,
                result: rpc.rpc_result,
                result_private: rpc.rpc_result_private,
                sequence: rpc.sequence,
            })
        }
    }
}

/// Pages an element occupies in the queue for `abi`, taken from its own header.
pub fn element_pages(head: &[u8], abi: GspAbiVersion) -> Result<u32> {
    match abi {
        GspAbiVersion::R580 => rd32(head, 40),
        GspAbiVersion::R620 => {
            let mctp = rd32(head, 4)? as usize;
            let nvdm = rd32(head, 0x10)? as usize;
            if MSG_ELEM_HDR_620_NO_ENC.checked_add(nvdm) != Some(mctp)
                || mctp == 0
                || mctp > MAX_ELEMENT_BYTES
            {
                return Err(Error::BadLayout);
            }
            Ok(mctp.div_ceil(GSP_PAGE as usize) as u32)
        }
    }
}

/// The RPC header of a received message (the bytes from `rpc_message_header_v` on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcReply {
    pub length: u32,
    pub function: u32,
    pub result: u32,
    pub result_private: u32,
    pub sequence: u32,
}

impl RpcReply {
    pub fn parse(rpc: &[u8]) -> Result<Self> {
        span(rpc, 0, RPC_HEADER_BYTES)?;
        let length = rd32(rpc, 8)?;
        if (length as usize) < RPC_HEADER_BYTES {
            return Err(Error::BadLayout);
        }
        Ok(Self {
            length,
            function: rd32(rpc, 12)?,
            result: rd32(rpc, 16)?,
            result_private: rd32(rpc, 20)?,
            sequence: rd32(rpc, 24)?,
        })
    }

    pub const fn payload_len(&self) -> usize {
        self.length as usize - RPC_HEADER_BYTES
    }
}

/// RPC function and event numbers (`rpc_global_enums.h`).
pub mod function {
    pub const FREE: u32 = 10;
    pub const DUP_OBJECT: u32 = 21;
    pub const UNLOADING_GUEST_DRIVER: u32 = 47;
    pub const GET_GSP_STATIC_INFO: u32 = 65;
    pub const GSP_SET_SYSTEM_INFO: u32 = 72;
    pub const SET_REGISTRY: u32 = 73;
    pub const GSP_RM_CONTROL: u32 = 76;
    pub const GSP_RM_ALLOC: u32 = 103;
    pub const EVENT_GSP_INIT_DONE: u32 = 0x1001;
    pub const EVENT_RUN_CPU_SEQUENCER: u32 = 0x1002;
    pub const EVENT_POST_EVENT: u32 = 0x1003;
    pub const EVENT_RC_TRIGGERED: u32 = 0x1004;
    pub const EVENT_MMU_FAULT_QUEUED: u32 = 0x1005;
    pub const EVENT_OS_ERROR_LOG: u32 = 0x1006;
    pub const EVENT_UCODE_LIBOS_PRINT: u32 = 0x100c;
    pub const EVENT_PERF_BRIDGELESS_INFO_UPDATE: u32 = 0x100f;
    pub const EVENT_GSP_LOCKDOWN_NOTICE: u32 = 0x101c;
    pub const EVENT_GSP_POST_NOCAT_RECORD: u32 = 0x1020;
}

/// Converts a client `NV2080_ENGINE_TYPE_*` value (`cl2080_notification.h`) into GSP-RM's
/// internal `RM_ENGINE_TYPE_*` enum (`gpu_engine_type.h` / `gpuGetRmEngineType_IMPL`)
/// used to index `GspStaticConfigInfo.engineCaps` / `runlist[]`.
pub const fn nv2080_to_rm_engine_type(nv2080: u32) -> Option<usize> {
    let rm = match nv2080 {
        0x00..=0x12 => nv2080,                 // NULL, GR0..7, COPY0..9
        0x13..=0x1a => nv2080 + 0x0a,          // NVDEC0..7 -> 0x1d..0x24
        0x1b..=0x1d => nv2080 + 0x0a,          // NVENC0..2 -> 0x25..0x27
        0x1e..=0x2a => nv2080 + 0x0b,          // VP..FBFLCN -> 0x29..0x35
        0x2b..=0x32 => nv2080 + 0x0b,          // NVJPEG0..7 -> 0x36..0x3d
        0x33 => 0x3e,                          // OFA0
        0x34..=0x3d => nv2080 - 0x21,          // COPY10..19 -> 0x13..0x1c
        0x3e => 0x3f,                          // OFA1
        0x3f => 0x28,                          // NVENC3
        0x40..=0x53 => (nv2080 - 0x40) + 0x09, // COMP_DECOMP_COPY0..19 -> COPY0..19
        _ => return None,
    };
    Some(rm as usize)
}

/// Maps `NV2080_ENGINE_TYPE_*` for video/media Falcons to `ENGDESCRIPTOR`
/// (`MKENGDESC(classId(OBJ*), inst)` from `g_eng_desc_nvoc.h`).
pub const fn media_eng_desc(nv2080_engine: u32) -> Option<u32> {
    match nv2080_engine {
        0x13..=0x1a => Some((0x8f_99e1 << 8) | (nv2080_engine - 0x13)), // ENG_NVDEC(0..7)
        0x1b..=0x1d => Some((0xe9_7b6c << 8) | (nv2080_engine - 0x1b)), // ENG_NVENC(0..2)
        0x3f => Some((0xe9_7b6c << 8) | 3),                             // ENG_NVENC(3)
        0x2b..=0x32 => Some((0x2b_3a54 << 8) | (nv2080_engine - 0x2b)), // ENG_NVJPG(0..7)
        0x33 => Some(0xdd_7bab << 8),                                   // ENG_OFA(0)
        0x3e => Some((0xdd_7bab << 8) | 1),                             // ENG_OFA(1)
        _ => None,
    }
}

/// Multi-generation GSP-RM media/video engine classes (Turing through Blackwell):
/// NVDEC (`*b0`), NVENC (`*b7`), NVJPG (`*d1`), and OFA (`*fa`).
pub const fn is_gsp_media_class(class: u32) -> bool {
    matches!(
        class,
        // NVDEC
        0xb8b0
            | 0xc4b0
            | 0xc6b0
            | 0xc7b0
            | 0xc9b0
            | 0xcdb0
            | 0xceb0
            | 0xcfb0
            | 0xd1b0
            // NVENC
            | 0xb4b7
            | 0xc4b7
            | 0xc7b7
            | 0xc9b7
            | 0xceb7
            | 0xcfb7
            | 0xd0b7
            | 0xd1b7
            // NVJPG
            | 0xb8d1
            | 0xc4d1
            | 0xc9d1
            | 0xcdd1
            | 0xcfd1
            // OFA
            | 0xb8fa
            | 0xc6fa
            | 0xc7fa
            | 0xc9fa
            | 0xcdfa
            | 0xcefa
            | 0xcffa
            | 0xd1fa
    )
}

/// Read-only lookup of `va`'s small-page entry: `dirs` are its entry offsets from the root down
/// (the last one the small half of a dual PD0 entry), `child` a directory entry's table.
/// Returns `(levels resolved, last entry read, PD0 big half)`; the PD0 big half is read only
/// when the walk stops at the small half (`off >= 8`), and is `0` otherwise.
pub fn walk_4k(
    dirs: &[u64],
    root: u64,
    va: u64,
    rd: impl Fn(u64) -> u64,
    child: impl Fn(u64) -> Option<u64>,
) -> (u32, u64, u64) {
    let mut t = root;
    for (i, &off) in dirs.iter().enumerate() {
        let e = rd(t + off);
        match child(e) {
            Some(c) => t = c,
            None if i + 1 == dirs.len() => {
                let big = if off >= 8 { rd(t + off - 8) } else { 0 };
                return (i as u32, e, big);
            }
            None => return (i as u32, e, 0),
        }
    }
    (dirs.len() as u32, rd(t + ((va >> 12) & 0x1ff) * 8), 0)
}

/// Video/system memory holding an MMU version 3 page tree, as [`v3_set_4k`], [`v3_sparsify`],
/// and [`v3_unsparsify`] read, write, and grow it.
pub trait V3Tables {
    fn rd64(&self, pa: u64) -> u64;
    fn wr64(&mut self, pa: u64, v: u64);
    /// Allocates a zeroed 4 KiB table; returns `None` when out of room.
    fn alloc_table(&mut self) -> Option<u64>;
    /// `true` when page directory/table allocations reside in local VRAM
    /// (`PDE_APERTURE_VIDEO_MEMORY`), `false` on `ZERO_FB` SoC GPUs where tables reside in
    /// coherent system memory.
    fn tables_in_vidmem(&self) -> bool {
        true
    }
}

/// `va`'s entry in each MMU version 3 directory from the root down, as byte offsets:
/// PD4 (VA 56), PD3 (55:47), PD2 (46:38), PD1 (37:29), and the small-page half of its PD0 dual
/// entry (28:21).
pub const fn v3_dirs(va: u64) -> [u64; 5] {
    [
        ((va >> 56) & 1) * 8,
        ((va >> 47) & 0x1ff) * 8,
        ((va >> 38) & 0x1ff) * 8,
        ((va >> 29) & 0x1ff) * 8,
        ((va >> 21) & 0xff) * 16 + 8,
    ]
}

/// Splits a sparse MMU v3 PDE at `(t_pa, off)` (at directory level `depth`: `0 = PD4..4 = PD0`)
/// into a freshly allocated 4 KiB child table pre-filled with sparse entries for the child level.
fn v3_split_sparse_pde<T: V3Tables>(t: &mut T, t_pa: u64, off: u64, depth: usize) -> Option<u64> {
    use crate::uvm::mmu_v3;
    let child = t.alloc_table()?;
    let fill = if depth == 4 {
        mmu_v3::make_sparse_pte()
    } else {
        mmu_v3::make_sparse_single_pde(false)
    };
    for idx in 0..512u64 {
        t.wr64(child + idx * 8, fill);
    }
    if depth == 4 && mmu_v3::is_sparse_single_pde(t.rd64(t_pa + off - 8)) {
        // Clear the sparse 64 KiB big-page half of the PD0 dual entry before pointing the
        // small half at the new 4 KiB page table; preserve any populated 64 KiB page table.
        t.wr64(t_pa + off - 8, 0);
    }
    let vidmem = t.tables_in_vidmem();
    t.wr64(
        t_pa + off,
        mmu_v3::make_single_pde(Some((child, vidmem)), false),
    );
    Some(child)
}

/// Sets the `n` 4 KiB entries from `va` in the version 3 space `root` to
/// `entry(page index, old entry)`.
///
/// When `create` is `true`, missing directories and page tables are allocated (and sparse PDEs
/// are split into sparse-filled child tables so sibling pages remain sparse); otherwise pages
/// without a page table are skipped. A valid leaf PTE above the page table is never replaced.
/// On failure, `Err` carries the number of pages already updated.
pub fn v3_set_4k<T: V3Tables>(
    t: &mut T,
    root: u64,
    va: u64,
    n: u64,
    create: bool,
    mut entry: impl FnMut(u64, u64) -> u64,
) -> core::result::Result<(), u64> {
    use crate::uvm::mmu_v3;
    let vidmem = t.tables_in_vidmem();
    let mut pt_for = (u64::MAX, None);
    for i in 0..n {
        let cur = i
            .checked_mul(GSP_PAGE)
            .and_then(|off| va.checked_add(off))
            .ok_or(i)?;
        if cur >> 21 != pt_for.0 {
            let mut table = Some(root);
            for (depth, off) in v3_dirs(cur).into_iter().enumerate() {
                let Some(t_pa) = table else { break };
                if depth == 4 && (t.rd64(t_pa + off - 8) & mmu_v3::PTE_VALID_TRUE) != 0 {
                    if create {
                        return Err(i);
                    }
                    table = None;
                    break;
                }
                let e = t.rd64(t_pa + off);
                table = match mmu_v3::pde_child(e) {
                    Some(child) => Some(child),
                    None if e & mmu_v3::PTE_VALID_TRUE != 0 && create => return Err(i),
                    None if !create => None,
                    None if mmu_v3::is_sparse_single_pde(e) => {
                        Some(v3_split_sparse_pde(t, t_pa, off, depth).ok_or(i)?)
                    }
                    None => {
                        let child = t.alloc_table().ok_or(i)?;
                        t.wr64(
                            t_pa + off,
                            mmu_v3::make_single_pde(Some((child, vidmem)), false),
                        );
                        Some(child)
                    }
                };
            }
            pt_for = (cur >> 21, table);
        }
        if let Some(pt) = pt_for.1 {
            let a = pt + ((cur >> 12) & 0x1ff) * 8;
            let old = t.rd64(a);
            t.wr64(a, entry(i, old));
        }
    }
    Ok(())
}

/// Ensures the directory at `target_depth` (`3 = PD1`, `4 = PD0`) exists for `va`.
/// Returns `Ok(Some(dir_pa))` on success, `Ok(None)` when an ancestor is already sparse or a
/// valid leaf PTE, or `Err(())` when table allocation fails.
fn v3_ensure_dir<T: V3Tables>(
    t: &mut T,
    root: u64,
    va: u64,
    target_depth: usize,
) -> core::result::Result<Option<u64>, ()> {
    use crate::uvm::mmu_v3;
    let vidmem = t.tables_in_vidmem();
    let dirs = v3_dirs(va);
    let mut table = root;
    for &off in &dirs[..target_depth] {
        let e = t.rd64(table + off);
        if let Some(child) = mmu_v3::pde_child(e) {
            table = child;
        } else if mmu_v3::is_sparse_single_pde(e) || (e & mmu_v3::PTE_VALID_TRUE) != 0 {
            return Ok(None);
        } else {
            let child = t.alloc_table().ok_or(())?;
            t.wr64(
                table + off,
                mmu_v3::make_single_pde(Some((child, vidmem)), false),
            );
            table = child;
        }
    }
    Ok(Some(table))
}

/// Marks all unmapped entries in `[va, va + pages_n * 4 KiB)` as MMU v3 sparse, using 512 MiB
/// PD1 and 2 MiB PD0 sparse PDEs wherever aligned so multi-gigabyte sparse pools allocate O(1)
/// tables.
pub fn v3_sparsify<T: V3Tables>(
    t: &mut T,
    root: u64,
    va: u64,
    pages_n: u64,
) -> core::result::Result<(), u64> {
    use crate::uvm::mmu_v3;
    let sparse_pde = mmu_v3::make_sparse_single_pde(false);
    let sparse_pte = mmu_v3::make_sparse_pte();
    let mut done = 0u64;
    while done < pages_n {
        let cur = done
            .checked_mul(GSP_PAGE)
            .and_then(|off| va.checked_add(off))
            .ok_or(done)?;
        let rem = pages_n - done;

        // Fast path 1: 512 MiB aligned PD1 sparse entry.
        if (cur & 0x1fff_ffff) == 0 && rem >= (1 << 17) {
            match v3_ensure_dir(t, root, cur, 3).map_err(|_| done)? {
                None => {
                    done += 1 << 17;
                    continue;
                }
                Some(pd1) => {
                    let off = v3_dirs(cur)[3];
                    let e = t.rd64(pd1 + off);
                    if e == 0 {
                        t.wr64(pd1 + off, sparse_pde);
                        done += 1 << 17;
                        continue;
                    } else if mmu_v3::is_sparse_single_pde(e) || (e & mmu_v3::PTE_VALID_TRUE) != 0 {
                        done += 1 << 17;
                        continue;
                    }
                }
            }
        }

        // Fast path 2: 2 MiB aligned PD0 sparse dual entry.
        let pd0 = match v3_ensure_dir(t, root, cur, 4).map_err(|_| done)? {
            Some(p) => p,
            None => {
                let pd1_rem = (0x2000_0000 - (cur & 0x1fff_ffff)) >> 12;
                done += rem.min(pd1_rem);
                continue;
            }
        };
        let slot_off = ((cur >> 21) & 0xff) * 16;
        let big = t.rd64(pd0 + slot_off);
        let small = t.rd64(pd0 + slot_off + 8);
        if (cur & 0x1f_ffff) == 0 && rem >= 512 {
            if big == 0 && small == 0 {
                t.wr64(pd0 + slot_off, sparse_pde);
                t.wr64(pd0 + slot_off + 8, sparse_pde);
                done += 512;
                continue;
            } else if mmu_v3::is_sparse_single_pde(small)
                && (big == 0 || mmu_v3::is_sparse_single_pde(big))
            {
                done += 512;
                continue;
            }
        }

        let pt_idx = (cur >> 12) & 0x1ff;
        let chunk = rem.min(512 - pt_idx);
        if (mmu_v3::is_sparse_single_pde(small) && (big == 0 || mmu_v3::is_sparse_single_pde(big)))
            || (big & mmu_v3::PTE_VALID_TRUE) != 0
        {
            done += chunk;
            continue;
        }
        v3_set_4k(t, root, cur, chunk, true, |_, old| {
            if old == 0 {
                sparse_pte
            } else {
                old
            }
        })
        .map_err(|k| done + k)?;
        done += chunk;
    }
    Ok(())
}

/// Clears sparse and valid entries in `[va, va + pages_n * 4 KiB)` back to `0` (`INVALID`).
///
/// Whole 512 MiB / 2 MiB sparse PDEs and valid large-page leaves are cleared without allocating;
/// partial clears of sparse PDEs split cleanly, while partial clears of valid large-page leaves
/// return `Err(done)` without leaving an active mapping unreported.
pub fn v3_unsparsify<T: V3Tables>(
    t: &mut T,
    root: u64,
    va: u64,
    pages_n: u64,
) -> core::result::Result<(), u64> {
    use crate::uvm::mmu_v3;
    let mut done = 0u64;
    while done < pages_n {
        let cur = done
            .checked_mul(GSP_PAGE)
            .and_then(|off| va.checked_add(off))
            .ok_or(done)?;
        let rem = pages_n - done;
        let dirs = v3_dirs(cur);
        let pd1_rem = (0x2000_0000 - (cur & 0x1fff_ffff)) >> 12;

        // Walk PD4 -> PD3 -> PD2 without allocating.
        let mut table = Some(root);
        for &off in &dirs[..3] {
            let Some(t_pa) = table else { break };
            let e = t.rd64(t_pa + off);
            if (e & mmu_v3::PTE_VALID_TRUE) != 0 {
                return Err(done);
            }
            table = mmu_v3::pde_child(e);
        }
        let Some(pd1) = table else {
            done += rem.min(pd1_rem);
            continue;
        };

        let pd1_off = dirs[3];
        let mut pd1_e = t.rd64(pd1 + pd1_off);
        if pd1_e == 0 {
            done += rem.min(pd1_rem);
            continue;
        }
        if (pd1_e & mmu_v3::PTE_VALID_TRUE) != 0 {
            if (cur & 0x1fff_ffff) == 0 && rem >= (1 << 17) {
                t.wr64(pd1 + pd1_off, 0);
                done += 1 << 17;
                continue;
            }
            return Err(done);
        }
        if mmu_v3::is_sparse_single_pde(pd1_e) {
            if (cur & 0x1fff_ffff) == 0 && rem >= (1 << 17) {
                t.wr64(pd1 + pd1_off, 0);
                done += 1 << 17;
                continue;
            }
            v3_split_sparse_pde(t, pd1, pd1_off, 3).ok_or(done)?;
            pd1_e = t.rd64(pd1 + pd1_off);
        }
        let Some(pd0) = mmu_v3::pde_child(pd1_e) else {
            done += rem.min(pd1_rem);
            continue;
        };

        let slot_off = ((cur >> 21) & 0xff) * 16;
        let pt_idx = (cur >> 12) & 0x1ff;
        let step = rem.min(512 - pt_idx);
        let big = t.rd64(pd0 + slot_off);
        let small = t.rd64(pd0 + slot_off + 8);
        if (big & mmu_v3::PTE_VALID_TRUE) != 0 || (small & mmu_v3::PTE_VALID_TRUE) != 0 {
            if (cur & 0x1f_ffff) == 0 && step == 512 {
                t.wr64(pd0 + slot_off, 0);
                t.wr64(pd0 + slot_off + 8, 0);
                done += 512;
                continue;
            }
            return Err(done);
        }
        if mmu_v3::pde_child(big).is_some() {
            return Err(done);
        }
        if mmu_v3::is_sparse_single_pde(small) || (small == 0 && mmu_v3::is_sparse_single_pde(big))
        {
            if (cur & 0x1f_ffff) == 0 && step == 512 {
                t.wr64(pd0 + slot_off, 0);
                t.wr64(pd0 + slot_off + 8, 0);
            } else {
                let pt = v3_split_sparse_pde(t, pd0, slot_off + 8, 4).ok_or(done)?;
                for idx in pt_idx..pt_idx + step {
                    t.wr64(pt + idx * 8, 0);
                }
            }
            done += step;
            continue;
        }
        if let Some(pt) = mmu_v3::pde_child(small) {
            for idx in pt_idx..pt_idx + step {
                t.wr64(pt + idx * 8, 0);
            }
        }
        done += step;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::ga10x_gsp::v3_range_pte;
    use super::*;
    use crate::uvm::mmu_v3;

    #[test]
    fn frame_element_and_parse_reply_for_r580_and_r620() {
        let mut buf = [0u8; 2 * GSP_PAGE as usize];
        let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

        // R580 framing + checksum + page count + reply parse
        let len580 = frame_element_abi(
            &mut buf,
            function::GSP_RM_CONTROL,
            &payload,
            7,
            9,
            GspAbiVersion::R580,
        )
        .unwrap();
        assert_eq!(len580, GSP_PAGE as usize);
        assert_eq!(element_pages(&buf, GspAbiVersion::R580).unwrap(), 1);
        let mut xor = 0u64;
        for i in 0..len580 / 8 {
            xor ^= rd64(&buf, i * 8).unwrap();
        }
        assert_eq!((xor >> 32) as u32 ^ xor as u32, 0);
        let rep580 = parse_reply_abi(&buf, GspAbiVersion::R580).unwrap();
        assert_eq!(rep580.function, function::GSP_RM_CONTROL);
        assert_eq!(rep580.sequence, 7);
        assert_eq!(rep580.result, 0xffff_ffff);
        assert_eq!(rep580.result_private, 0xffff_ffff);
        assert_eq!(rep580.payload_len(), payload.len());

        // R580 CONTINUATION_RECORD matches RpcHeader::request/continuation (zero result fields)
        let cont580 = frame_element_abi(
            &mut buf,
            super::super::gsp_rpc::func::CONTINUATION_RECORD,
            &payload,
            8,
            10,
            GspAbiVersion::R580,
        )
        .unwrap();
        assert_eq!(cont580, GSP_PAGE as usize);
        let cont_rep = parse_reply_abi(&buf, GspAbiVersion::R580).unwrap();
        assert_eq!(
            cont_rep.function,
            super::super::gsp_rpc::func::CONTINUATION_RECORD
        );
        assert_eq!(cont_rep.result, 0);
        assert_eq!(cont_rep.result_private, 0);
        assert_eq!(
            frame_element(&mut buf, function::GSP_RM_CONTROL, usize::MAX, 1, 1),
            Err(Error::BadLayout)
        );

        // R620 framing + page count + reply parse + malformed header checks
        let len620 = frame_element_abi(
            &mut buf,
            function::GSP_RM_ALLOC,
            &payload,
            42,
            0,
            GspAbiVersion::R620,
        )
        .unwrap();
        assert_eq!(
            len620,
            MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES + payload.len()
        );
        assert_eq!(element_pages(&buf, GspAbiVersion::R620).unwrap(), 1);
        let rep620 = parse_reply_abi(&buf, GspAbiVersion::R620).unwrap();
        assert_eq!(rep620.function, function::GSP_RM_ALLOC);
        assert_eq!(rep620.sequence, 42);
        assert_eq!(rep620.payload_len(), payload.len());

        // Corrupt MCTP length vs NVDM length -> BadLayout
        let mut bad = [0u8; 128];
        bad[..len620].copy_from_slice(&buf[..len620]);
        wr32(&mut bad, 4, (len620 as u32) + 4).unwrap();
        assert_eq!(
            parse_reply_abi(&bad, GspAbiVersion::R620),
            Err(Error::BadLayout)
        );
        assert_eq!(
            element_pages(&bad, GspAbiVersion::R620),
            Err(Error::BadLayout)
        );

        // Overflowing NVDM length -> BadLayout
        wr32(&mut bad, 0x10, u32::MAX).unwrap();
        assert_eq!(
            parse_reply_abi(&bad, GspAbiVersion::R620),
            Err(Error::BadLayout)
        );
        assert_eq!(
            element_pages(&bad, GspAbiVersion::R620),
            Err(Error::BadLayout)
        );

        // Bad MCTP magic -> BadMagic
        wr32(&mut bad, 0, 0xdead_beef).unwrap();
        assert_eq!(
            parse_reply_abi(&bad, GspAbiVersion::R620),
            Err(Error::BadMagic)
        );
    }

    struct MockLargeIo {
        next_seq: u32,
        pushed: [(u32, u32, usize); 8],
        pushed_n: usize,
        stale: [(u32, u32); 8],
        stale_n: usize,
        early_end: Option<(u32, usize, usize)>,
        fail_push_at: Option<usize>,
        fail_wait_at: Option<usize>,
        replies: [([u8; 16], usize, u32); 4],
        wait_idx: usize,
    }

    impl MockLargeIo {
        fn new() -> Self {
            Self {
                next_seq: 10,
                pushed: [(0, 0, 0); 8],
                pushed_n: 0,
                stale: [(0, 0); 8],
                stale_n: 0,
                early_end: None,
                fail_push_at: None,
                fail_wait_at: None,
                replies: [([0u8; 16], 0, 0); 4],
                wait_idx: 0,
            }
        }
    }

    impl LargeRpcIo for MockLargeIo {
        fn take_seq(&mut self) -> u32 {
            let s = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            s
        }

        fn push_record(
            &mut self,
            function: u32,
            payload: &[u8],
            seq: u32,
        ) -> core::result::Result<(), i32> {
            let idx = self.pushed_n;
            if self.fail_push_at == Some(idx) {
                return Err(-11);
            }
            self.pushed[idx] = (function, seq, payload.len());
            self.pushed_n += 1;
            Ok(())
        }

        fn wait_record(
            &mut self,
            _function: u32,
            _seq: u32,
            rx: &mut [u8],
        ) -> core::result::Result<(u32, usize), i32> {
            let idx = self.wait_idx;
            self.wait_idx += 1;
            if self.fail_wait_at == Some(idx) {
                return Err(-110);
            }
            let (data, n, status) = self.replies[idx];
            let copy_n = n.min(rx.len()).min(data.len());
            rx[..copy_n].copy_from_slice(&data[..copy_n]);
            Ok((status, n))
        }

        fn mark_stale_record(&mut self, function: u32, seq: u32) {
            self.stale[self.stale_n] = (function, seq);
            self.stale_n += 1;
        }

        fn note_early_end(&mut self, function: u32, joined: usize, tx_len: usize) {
            self.early_end = Some((function, joined, tx_len));
        }
    }

    #[test]
    fn rpc_large_continuation_reassembly_and_error_paths() {
        // 3-record bidirectional request & reassembly
        let mut io = MockLargeIo::new();
        io.replies[0] = ([0xa1; 16], 8, 0);
        io.replies[1] = ([0xb2; 16], 8, 0);
        io.replies[2] = ([0xc3; 16], 4, 0);
        let mut buf = [0x55u8; 20];
        let (res, n) = rpc_large_for(&mut io, function::GSP_RM_CONTROL, &mut buf, 20, 8).unwrap();
        assert_eq!((res, n), (0, 20));
        assert_eq!(io.pushed_n, 3);
        assert_eq!(io.pushed[0], (function::GSP_RM_CONTROL, 10, 8));
        assert_eq!(
            io.pushed[1],
            (super::super::gsp_rpc::func::CONTINUATION_RECORD, 11, 8)
        );
        assert_eq!(
            io.pushed[2],
            (super::super::gsp_rpc::func::CONTINUATION_RECORD, 12, 4)
        );
        assert_eq!(&buf[..8], &[0xa1; 8]);
        assert_eq!(&buf[8..16], &[0xb2; 8]);
        assert_eq!(&buf[16..20], &[0xc3; 4]);
        assert_eq!(io.stale_n, 0);
        assert_eq!(io.early_end, None);

        // Unidirectional ALLOC_MEMORY waits only for record 0 and marks records 1.. stale
        let mut io_alloc = MockLargeIo::new();
        io_alloc.replies[0] = ([0x77; 16], 4, 0);
        let mut abuf = [0u8; 20];
        let (res, n) = rpc_large_for(
            &mut io_alloc,
            super::super::gsp_rpc::func::ALLOC_MEMORY,
            &mut abuf,
            20,
            8,
        )
        .unwrap();
        assert_eq!((res, n), (0, 4));
        assert_eq!(io_alloc.wait_idx, 1);
        assert_eq!(io_alloc.stale_n, 2);
        assert_eq!(
            io_alloc.stale[0],
            (super::super::gsp_rpc::func::CONTINUATION_RECORD, 11)
        );
        assert_eq!(
            io_alloc.stale[1],
            (super::super::gsp_rpc::func::CONTINUATION_RECORD, 12)
        );

        // Early short reply triggers note_early_end and marks remaining records stale
        let mut io_early = MockLargeIo::new();
        io_early.replies[0] = ([0x12; 16], 6, 0);
        let mut ebuf = [0u8; 20];
        let (_, n) =
            rpc_large_for(&mut io_early, function::GSP_RM_CONTROL, &mut ebuf, 20, 8).unwrap();
        assert_eq!(n, 6);
        assert_eq!(io_early.early_end, Some((function::GSP_RM_CONTROL, 6, 20)));
        assert_eq!(io_early.stale_n, 2);

        // Push failure at record 1 marks record 0 stale
        let mut io_push = MockLargeIo::new();
        io_push.fail_push_at = Some(1);
        let mut pbuf = [0u8; 20];
        assert_eq!(
            rpc_large_for(&mut io_push, function::GSP_RM_CONTROL, &mut pbuf, 20, 8),
            Err(LargeRpcErr::Push(-11, true))
        );
        assert_eq!(io_push.stale_n, 1);
        assert_eq!(io_push.stale[0], (function::GSP_RM_CONTROL, 10));

        // Wait failure at record 1 marks record 2 stale
        let mut io_wait = MockLargeIo::new();
        io_wait.replies[0] = ([0x11; 16], 8, 0);
        io_wait.fail_wait_at = Some(1);
        let mut wbuf = [0u8; 20];
        assert_eq!(
            rpc_large_for(&mut io_wait, function::GSP_RM_CONTROL, &mut wbuf, 20, 8),
            Err(LargeRpcErr::Wait(-110))
        );
        assert_eq!(io_wait.stale_n, 1);
        assert_eq!(
            io_wait.stale[0],
            (super::super::gsp_rpc::func::CONTINUATION_RECORD, 12)
        );

        // Overflow & TooLarge guards
        let mut io_ovf = MockLargeIo::new();
        io_ovf.replies[0] = ([0; 16], 16, 0);
        io_ovf.replies[1] = ([0; 16], 16, 0);
        let mut obuf = [0u8; 20];
        assert_eq!(
            rpc_large_for(&mut io_ovf, function::GSP_RM_CONTROL, &mut obuf, 20, 8),
            Err(LargeRpcErr::Overflow(32))
        );
        assert_eq!(
            rpc_large_for(&mut io_ovf, function::GSP_RM_CONTROL, &mut obuf, 20, 0),
            Err(LargeRpcErr::TooLarge)
        );
        assert_eq!(
            rpc_large_for(&mut io_ovf, function::GSP_RM_CONTROL, &mut obuf, 20, 4),
            Err(LargeRpcErr::TooLarge)
        );
    }

    #[test]
    fn control_routing_and_engine_maps_match_stock() {
        use crate::rmapi::status::{INVALID_STATE, NOT_SUPPORTED};
        assert_eq!(route_control_copyback(Ok((0, false)), 0), Some(Ok(false)));
        assert_eq!(
            route_control_copyback(Ok((0, false)), 16),
            Some(Err(NOT_SUPPORTED.0))
        );
        assert_eq!(
            route_control_copyback(Ok((NOT_SUPPORTED.0, false)), 16),
            None
        );
        assert_eq!(route_control_copyback(Err((-11, false)), 16), None);
        assert_eq!(
            route_control_copyback(Err((-110, true)), 16),
            Some(Err(INVALID_STATE.0))
        );

        assert!(control_copies_params_on_error(0x0073_1341, 0x65));
        assert!(control_copies_params_on_error(0x0073_137d, 0x65));
        assert!(!control_copies_params_on_error(0x0073_1341, 0));
        assert!(!control_copies_params_on_error(
            0x0073_1341,
            NOT_SUPPORTED.0
        ));
        assert!(!control_copies_params_on_error(0x2080_0102, 0x65));

        assert_eq!(nv2080_to_rm_engine_type(0x01), Some(0x01)); // GR0
        assert_eq!(nv2080_to_rm_engine_type(0x13), Some(0x1d)); // NVDEC0
        assert_eq!(nv2080_to_rm_engine_type(0x3f), Some(0x28)); // NVENC3
        assert_eq!(nv2080_to_rm_engine_type(0x34), Some(0x13)); // COPY10
        assert_eq!(nv2080_to_rm_engine_type(0x40), Some(0x09)); // COMP_DECOMP_COPY0
        assert_eq!(nv2080_to_rm_engine_type(0x54), None);

        assert_eq!(media_eng_desc(0x13), Some(0x8f_99e1 << 8));
        assert_eq!(media_eng_desc(0x3f), Some((0xe9_7b6c << 8) | 3));
        assert_eq!(media_eng_desc(0x3e), Some((0xdd_7bab << 8) | 1));
        assert_eq!(media_eng_desc(0x01), None);

        assert!(is_gsp_media_class(0xcfb0)); // NVDEC Blackwell
        assert!(is_gsp_media_class(0xd1b7)); // NVENC Blackwell
        assert!(is_gsp_media_class(0xcfd1)); // NVJPG Blackwell
        assert!(is_gsp_media_class(0xd1fa)); // OFA Blackwell
        assert!(!is_gsp_media_class(0xcbc0)); // compute class, not media
    }

    #[test]
    fn ga100_pce_lce_map_handles_gen3_and_gen4_relocation() {
        let mut hub = [0u8; CE_HUB_PCE_V2_BYTES];
        // Hub 0 has PCEs 2, 3, 4; FBHUB has PCEs 0, 1
        wr32(&mut hub, 0x00, (1 << 2) | (1 << 3) | (1 << 4)).unwrap();
        wr32(&mut hub, 0x80, (1 << 0) | (1 << 1)).unwrap();

        // Gen3: LCE 2 on PCE 0, LCE 3 on PCE 1, async LCE 4 on PCEs 2 & 3
        let mut out_gen3 = [0xffu8; CE_PCE_LCE_V2_BYTES];
        let expose3 = ga100_pce_lce_map(&hub, 1, false, &mut out_gen3).unwrap();
        assert_eq!(expose3, 0x1f);
        assert_eq!(rd32(&out_gen3, 0).unwrap(), 2);
        assert_eq!(rd32(&out_gen3, 4).unwrap(), 3);
        assert_eq!(rd32(&out_gen3, 8).unwrap(), 4);
        assert_eq!(rd32(&out_gen3, 12).unwrap(), 4);
        assert_eq!(rd32(&out_gen3, 16).unwrap(), 0xf);
        assert_eq!(rd32(&out_gen3, 0x80).unwrap(), (1 << 30) | 2);
        assert_eq!(rd32(&out_gen3, 0x84).unwrap(), (1 << 30) | 3);
        assert_eq!(rd32(&out_gen3, 0x90).unwrap(), 0x1f);
        assert_eq!(rd32(&out_gen3, 0x94).unwrap(), 1);
        assert_eq!(rd32(&out_gen3, 0x98).unwrap(), 0);

        // Gen4: shared LCE 3 moves from FBHUB PCE 1 to lowest free HSHUB PCE (PCE 4)
        let mut out_gen4 = [0xffu8; CE_PCE_LCE_V2_BYTES];
        let expose4 = ga100_pce_lce_map(&hub, 1, true, &mut out_gen4).unwrap();
        assert_eq!(expose4, 0x1f);
        assert_eq!(rd32(&out_gen4, 4).unwrap(), 0xf);
        assert_eq!(rd32(&out_gen4, 16).unwrap(), 3);

        let mut short = [0u8; 8];
        assert_eq!(
            ga100_pce_lce_map(&hub, 1, false, &mut short),
            Err(Error::Truncated)
        );
    }

    struct MockV3 {
        pages: [[u64; 512]; 12],
        next: usize,
        vidmem: bool,
    }

    impl MockV3 {
        fn new(vidmem: bool) -> Self {
            Self {
                pages: [[0u64; 512]; 12],
                next: 1, // page 0 is root (PA 0x1000)
                vidmem,
            }
        }

        fn root(&self) -> u64 {
            GSP_PAGE
        }
    }

    impl V3Tables for MockV3 {
        fn rd64(&self, pa: u64) -> u64 {
            let pg = (pa / GSP_PAGE) as usize - 1;
            let idx = ((pa % GSP_PAGE) / 8) as usize;
            self.pages[pg][idx]
        }

        fn wr64(&mut self, pa: u64, v: u64) {
            let pg = (pa / GSP_PAGE) as usize - 1;
            let idx = ((pa % GSP_PAGE) / 8) as usize;
            self.pages[pg][idx] = v;
        }

        fn alloc_table(&mut self) -> Option<u64> {
            if self.next >= self.pages.len() {
                return None;
            }
            let pg = self.next;
            self.next += 1;
            self.pages[pg] = [0u64; 512];
            Some(((pg + 1) as u64) * GSP_PAGE)
        }

        fn tables_in_vidmem(&self) -> bool {
            self.vidmem
        }
    }

    #[test]
    fn v3_sparsify_set_walk_and_unsparsify_round_trip() {
        let mut mem = MockV3::new(true);
        let root = mem.root();
        let va_512m = 0x2000_0000u64;

        // Fast path 1: sparsify an entire 512 MiB region using O(1) tables (PD3, PD2, PD1 only)
        v3_sparsify(&mut mem, root, va_512m, 1 << 17).unwrap();
        assert_eq!(mem.next, 4);

        // Mapping 1 4 KiB page inside that 512 MiB sparse region splits PD1 -> PD0 -> PT cleanly
        // while keeping sibling pages sparse.
        let pte = v3_range_pte(0x8000_0000, false, 0, false, false);
        v3_set_4k(&mut mem, root, va_512m + GSP_PAGE, 1, true, |_, _| pte).unwrap();
        let dirs = v3_dirs(va_512m + GSP_PAGE);
        assert_eq!(
            walk_4k(
                &dirs,
                root,
                va_512m + GSP_PAGE,
                |pa| mem.rd64(pa),
                mmu_v3::pde_child
            ),
            (5, pte, 0)
        );
        let dirs_sib = v3_dirs(va_512m);
        assert_eq!(
            walk_4k(
                &dirs_sib,
                root,
                va_512m,
                |pa| mem.rd64(pa),
                mmu_v3::pde_child
            ),
            (5, mmu_v3::make_sparse_pte(), 0)
        );

        // Fast path 2: 2 MiB sparse PDE at 0x4020_0000, then partial unsparsify splits PD0 -> PT
        let va_2m = 0x4020_0000u64;
        v3_sparsify(&mut mem, root, va_2m, 512).unwrap();
        let dirs_2m = v3_dirs(va_2m);
        let (lvl, small_e, big_e) =
            walk_4k(&dirs_2m, root, va_2m, |pa| mem.rd64(pa), mmu_v3::pde_child);
        assert_eq!(lvl, 4);
        assert!(mmu_v3::is_sparse_single_pde(small_e));
        assert!(mmu_v3::is_sparse_single_pde(big_e));

        // Partial unsparsify clears pages 2..4 while leaving page 0 sparse
        v3_unsparsify(&mut mem, root, va_2m + 2 * GSP_PAGE, 2).unwrap();
        assert_eq!(
            walk_4k(
                &v3_dirs(va_2m + 2 * GSP_PAGE),
                root,
                va_2m + 2 * GSP_PAGE,
                |pa| mem.rd64(pa),
                mmu_v3::pde_child,
            ),
            (5, 0, 0)
        );
        assert_eq!(
            walk_4k(&dirs_2m, root, va_2m, |pa| mem.rd64(pa), mmu_v3::pde_child),
            (5, mmu_v3::make_sparse_pte(), 0)
        );

        // Whole 512 MiB sparse PDE clears back to 0 without allocating any new tables
        let va_1g = 0x8000_0000u64;
        v3_sparsify(&mut mem, root, va_1g, 1 << 17).unwrap();
        let before = mem.next;
        v3_unsparsify(&mut mem, root, va_1g, 1 << 17).unwrap();
        assert_eq!(mem.next, before);
        let (lvl_cleared, cleared_e, _) = walk_4k(
            &v3_dirs(va_1g),
            root,
            va_1g,
            |pa| mem.rd64(pa),
            mmu_v3::pde_child,
        );
        assert_eq!((lvl_cleared, cleared_e), (3, 0));

        // ZERO_FB mode encodes sysmem aperture in allocated PDEs
        let mut soc = MockV3::new(false);
        let sroot = soc.root();
        v3_set_4k(&mut soc, sroot, 0, 1, true, |_, _| pte).unwrap();
        let pd4_e = soc.rd64(sroot);
        assert_eq!(
            pd4_e & mmu_v3::PDE_APERTURE_SYSTEM_COHERENT_MEMORY,
            mmu_v3::PDE_APERTURE_SYSTEM_COHERENT_MEMORY
        );

        // Active 2 MiB leaf in PD0 low half: v3_set_4k(create=true) must return Err(0) without
        // allocating a small-page table; partial v3_unsparsify must return Err(0); whole 2 MiB
        // v3_unsparsify clears both halves.
        let va_2m_leaf = 0x4040_0000u64;
        let pd0_pa = v3_ensure_dir(&mut mem, root, va_2m_leaf, 4)
            .unwrap()
            .unwrap();
        let slot_2m = ((va_2m_leaf >> 21) & 0xff) * 16;
        let leaf_2m = v3_range_pte(0x9000_0000, false, 0, false, false);
        mem.wr64(pd0_pa + slot_2m, leaf_2m);
        mem.wr64(pd0_pa + slot_2m + 8, 0);
        let tables_before = mem.next;
        assert_eq!(
            v3_set_4k(&mut mem, root, va_2m_leaf, 1, true, |_, _| pte),
            Err(0)
        );
        assert_eq!(mem.next, tables_before);
        assert_eq!(mem.rd64(pd0_pa + slot_2m + 8), 0);
        assert_eq!(v3_unsparsify(&mut mem, root, va_2m_leaf, 1), Err(0));
        assert_eq!(mem.rd64(pd0_pa + slot_2m), leaf_2m);
        v3_unsparsify(&mut mem, root, va_2m_leaf, 512).unwrap();
        assert_eq!(mem.rd64(pd0_pa + slot_2m), 0);
        assert_eq!(mem.rd64(pd0_pa + slot_2m + 8), 0);

        // Active 512 MiB leaf in PD1: partial v3_unsparsify returns Err(0), whole 512 MiB clears it.
        let va_512m_leaf = 0xa000_0000u64;
        let pd1_pa = v3_ensure_dir(&mut mem, root, va_512m_leaf, 3)
            .unwrap()
            .unwrap();
        let pd1_off = v3_dirs(va_512m_leaf)[3];
        let leaf_512m = v3_range_pte(0xc000_0000, false, 0, false, false);
        mem.wr64(pd1_pa + pd1_off, leaf_512m);
        assert_eq!(v3_unsparsify(&mut mem, root, va_512m_leaf, 512), Err(0));
        assert_eq!(mem.rd64(pd1_pa + pd1_off), leaf_512m);
        v3_unsparsify(&mut mem, root, va_512m_leaf, 1 << 17).unwrap();
        assert_eq!(mem.rd64(pd1_pa + pd1_off), 0);

        // Populated 64 KiB big-page table in PD0 low half + sparse small half: v3_set_4k must
        // split the sparse small half without clearing the existing 64 KiB big-table pointer.
        let mut big_mem = MockV3::new(true);
        let broot = big_mem.root();
        let va_dual = 0x4060_0000u64;
        let bpd0 = v3_ensure_dir(&mut big_mem, broot, va_dual, 4)
            .unwrap()
            .unwrap();
        let bslot = ((va_dual >> 21) & 0xff) * 16;
        let big_pt = big_mem.alloc_table().unwrap();
        let big_pde = mmu_v3::make_single_pde(Some((big_pt, true)), false);
        big_mem.wr64(bpd0 + bslot, big_pde);
        big_mem.wr64(bpd0 + bslot + 8, mmu_v3::make_sparse_single_pde(false));
        v3_set_4k(&mut big_mem, broot, va_dual + GSP_PAGE, 1, true, |_, _| pte).unwrap();
        assert_eq!(big_mem.rd64(bpd0 + bslot), big_pde);
        assert_eq!(
            walk_4k(
                &v3_dirs(va_dual + GSP_PAGE),
                broot,
                va_dual + GSP_PAGE,
                |pa| big_mem.rd64(pa),
                mmu_v3::pde_child,
            ),
            (5, pte, 0)
        );
        assert_eq!(
            walk_4k(
                &v3_dirs(va_dual),
                broot,
                va_dual,
                |pa| big_mem.rd64(pa),
                mmu_v3::pde_child,
            ),
            (5, mmu_v3::make_sparse_pte(), 0)
        );
        assert_eq!(v3_unsparsify(&mut big_mem, broot, va_dual, 1), Err(0));
    }
}
