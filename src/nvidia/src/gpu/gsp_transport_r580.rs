//! R580 (`580.178.04` / `582.78`, Turing/Ampere/Ada/Hopper) GSP-RM page-ring command-queue
//! and status-queue transport, ported from `nvdriver/nvdriver` `6639a059` + `6299a01b`
//! (`#276`, `#264`).
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation.
//!
//! Key stock 580.178.04 rules preserved verbatim:
//! - Command queue (`GspMsgQueueSendCommand` / `_nv000343rm`):
//!   - `indices.next_seq` (RPC header sequence) advances BEFORE the queue is tried (`_nv013989rm`).
//!   - `indices.tx_seq` (element `+0x24` `seqNum`) advances ONLY after successful submission.
//!   - Each element waits up to [`GSP_CMDQ_SPACE_TIMEOUT_US`] (1 s) for ring space before failing
//!     with `NV_ERR_BUSY_RETRY` (`0x03`) without publishing anything.
//!   - Fragmented sends (`_nv013893rm`) translate `NV_ERR_BUSY_RETRY` (`0x03`) into
//!     `NV_ERR_GENERIC` (`0xffff`).
//! - Status queue (`GspMsgQueueReceiveStatus` / `_nv000342rm`):
//!   - Up to [`GSP_MSGQ_READ_ATTEMPTS`] (3) read attempts per element.
//!   - Partial element (pages still missing after producer re-read) retries up to `max_reads`
//!     and fails with `NV_ERR_NOT_READY` (`0x55`).
//!   - Checksum failure (64-bit XOR fold over 8-byte-aligned `0x30 + rpc.length`) or `seqNum`
//!     mismatch retries up to `max_reads` and fails with `NV_ERR_INVALID_DATA` (`0x25`).
//!   - Stale element (`seq < rx_seq`) strictly closer to `rx_seq` is consumed and earns +1 read
//!     attempt (consume errors during stale skip are ignored, matching `0x619a283`).
//!   - `rpc.length` outside `0x20..=0xffd0` fails with `NV_ERR_INVALID_PARAM_STRUCT` (`0x3a`);
//!     `header_version` and `signature` are NOT checked on received status elements.
//!   - Final `msgqRxMarkConsumed` failure (missing pages or register error) returns
//!     `NV_ERR_GENERIC` (`0xffff`) and leaves `rx_seq` unchanged; otherwise `rx_seq` advances
//!     even when returning `0x25`/`0x55`/`0x3a`.
//!   - Unstaged element (> `staging` / 16 pages) or checksum span past `staging` fails with
//!     `NV_ERR_INVALID_LOCK_STATE` (`0x2f`) and leaves the element unconsumed.

use super::gsp_rpc::{
    cmdq_head_reg, event, message_checksum, msgq_head_reg, pack_message, BootPhase,
    ContinuationAssembler, ContinuationSplitter, GspPostNocatRecord, RpcHeader,
    MSG_ELEM_HEADER_BYTES, MSG_ELEM_MAX_BYTES, MSG_PAGE_BYTES, NV_PGSP_CMDQ_TAIL_0,
    NV_PGSP_MSGQ_TAIL_0, RPC_HEADER_BYTES, RPC_MAX_LENGTH,
};
use super::gsp_sequencer::{execute_rpc_sequencer, SequencerHost};
use super::gsp_transport::{read_ring_pages, write_ring_pages};
use super::registers::RegisterIo;
use super::MmioAccess;
use nv_win_abi::NvStatus;

/// `NV_ERR_BUSY_RETRY` (`0x03`).
const BUSY_RETRY: NvStatus = NvStatus(0x03);
/// `NV_ERR_GPU_IS_LOST` (`0x0f`).
const GPU_IS_LOST: NvStatus = NvStatus(0x0f);
/// `NV_ERR_INVALID_DATA` (`0x25`).
const INVALID_DATA: NvStatus = NvStatus(0x25);
/// `NV_ERR_INVALID_LOCK_STATE` (`0x2f`).
const INVALID_LOCK_STATE: NvStatus = NvStatus(0x2f);
/// `NV_ERR_INVALID_PARAM_STRUCT` (`0x3a`).
const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);
/// `NV_ERR_NOT_READY` (`0x55`).
const NOT_READY: NvStatus = NvStatus(0x55);
/// `NV_ERR_TIMEOUT` (`0x65`).
const TIMEOUT: NvStatus = NvStatus(0x65);
/// `NV_ERR_GENERIC` (`0xffff`).
const GENERIC: NvStatus = NvStatus(0xffff);

/// Per-element command-queue space timeout in microseconds (`gpuSetTimeout(..., 1_000_000)` in
/// stock `_nv000343rm` / `message_queue_cpu.c:526-533`).
pub const GSP_CMDQ_SPACE_TIMEOUT_US: u32 = 1_000_000;

/// Polling granularity while waiting for command-queue space.
pub const GSP_CMDQ_SPACE_POLL_US: u32 = 10;

/// Maximum read attempts per status element (`nMaxRetries = 3` in stock `_nv000342rm` /
/// `message_queue_cpu.c:615`).
pub const GSP_MSGQ_READ_ATTEMPTS: u32 = 3;

/// Maximum staging area size in bytes (16 pages = `0x1_0000`).
pub const MSGQ_STAGING_BYTES: usize = MSG_ELEM_MAX_BYTES;

/// R580 page-ring producer/consumer and sequence counters (`pMQCollection` / `pRpc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct R580RingIndices {
    pub ring_pages: u32,
    pub tx_head: u32,
    pub rx_tail: u32,
    /// RPC layer `pRpc->sequence` (advanced BEFORE attempting command-queue submission).
    pub next_seq: u32,
    /// Queue layer `txSeqNum` (`+0x24` `seqNum` on outbound R580 elements).
    pub tx_seq: u32,
    /// Queue layer `rxSeqNum` (expected `+0x24` `seqNum` on inbound R580 elements).
    pub rx_seq: u32,
    pub phase: BootPhase,
}

impl R580RingIndices {
    pub const fn new(ring_pages: u32) -> Self {
        Self {
            ring_pages,
            tx_head: 0,
            rx_tail: 0,
            next_seq: 0,
            tx_seq: 0,
            rx_seq: 0,
            phase: BootPhase::Reset,
        }
    }

    fn advance_phase(&mut self, function: u32) {
        if let Some(next_phase) = self.phase.advance(function) {
            self.phase = next_phase;
        }
    }

    /// Number of free TX ring pages given GSP's current `cmdq_tail` (leaving 1 sentinel page).
    pub const fn tx_free_pages(&self, cmdq_tail: u32) -> u32 {
        if self.ring_pages <= 1 {
            return 0;
        }
        let head = self.tx_head % self.ring_pages;
        let tail = cmdq_tail % self.ring_pages;
        let used = if head >= tail {
            head - tail
        } else {
            self.ring_pages - (tail - head)
        };
        (self.ring_pages - 1).saturating_sub(used)
    }

    /// Number of unread RX ring pages given GSP's current `msgq_head`.
    pub const fn rx_pending_pages(&self, msgq_head: u32) -> u32 {
        if self.ring_pages == 0 {
            return 0;
        }
        let head = msgq_head % self.ring_pages;
        let tail = self.rx_tail % self.ring_pages;
        if head >= tail {
            head - tail
        } else {
            self.ring_pages - (tail - head)
        }
    }
}

/// Decoded R580 status element whose `payload` slice covers only bytes staged from the element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceivedRpc<'a> {
    pub seq: u32,
    pub rpc: RpcHeader,
    pub payload: &'a [u8],
    pub declared_payload_len: usize,
}

/// Host MMIO, DMA cache-coherency, and delay hooks for the R580 page-ring transport.
pub trait R580QueueHost {
    fn read_reg(&mut self, offset: u32) -> Result<u32, NvStatus>;
    fn write_reg(&mut self, offset: u32, value: u32) -> Result<(), NvStatus>;
    fn delay_us(&mut self, us: u32);
    fn publish_cmdq(&mut self, _cmdq_ring: &[u8]) -> Result<(), NvStatus> {
        Ok(())
    }
    fn refresh_msgq(&mut self, _msgq_ring: &mut [u8]) -> Result<(), NvStatus> {
        Ok(())
    }
}

/// Adapts an [`MmioAccess`] + delay closure to [`R580QueueHost`].
pub struct MmioR580Host<'a, M: MmioAccess, D: FnMut(u32)> {
    pub io: &'a mut M,
    pub delay: D,
}

impl<M: MmioAccess, D: FnMut(u32)> R580QueueHost for MmioR580Host<'_, M, D> {
    fn read_reg(&mut self, offset: u32) -> Result<u32, NvStatus> {
        Ok(self.io.read32(offset))
    }

    fn write_reg(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.io.write32(offset, value);
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        (self.delay)(us);
    }
}

fn rd32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn read_queue_index(io: &mut impl R580QueueHost, reg: u32) -> Result<u32, NvStatus> {
    let value = io.read_reg(reg)?;
    if value == u32::MAX {
        return Err(GPU_IS_LOST);
    }
    Ok(value)
}

fn msgq_regs(queue_id: u32) -> Result<(u32, u32), NvStatus> {
    let head_reg = msgq_head_reg(queue_id).ok_or(NvStatus::INVALID_ARGUMENT)?;
    Ok((head_reg, NV_PGSP_MSGQ_TAIL_0 + queue_id * 8))
}

fn msgq_pending(
    io: &mut impl R580QueueHost,
    indices: &R580RingIndices,
    head_reg: u32,
) -> Result<u32, NvStatus> {
    Ok(indices.rx_pending_pages(read_queue_index(io, head_reg)?))
}

fn consume_message(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    tail_reg: u32,
    elem_count: u32,
) -> Result<(), NvStatus> {
    if indices.ring_pages == 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let new_tail = (indices.rx_tail.wrapping_add(elem_count)) % indices.ring_pages;
    io.write_reg(tail_reg, new_tail)?;
    indices.rx_tail = new_tail;
    Ok(())
}

fn mark_consumed(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    head_reg: u32,
    tail_reg: u32,
    pending: &mut u32,
    n: u32,
) -> Result<bool, NvStatus> {
    if n > *pending {
        *pending = msgq_pending(io, indices, head_reg)?;
        if n > *pending {
            return Ok(false);
        }
    }
    consume_message(io, indices, tail_reg, n)?;
    *pending -= n;
    Ok(true)
}

enum StatusRead {
    Empty,
    Partial(u32),
    Whole(u32),
    Unstaged,
}

fn read_status_element(
    io: &mut impl R580QueueHost,
    indices: &R580RingIndices,
    head_reg: u32,
    msgq_ring: &mut [u8],
    staging: &mut [u8],
    pending: &mut u32,
) -> Result<StatusRead, NvStatus> {
    let mut elem_count = 1u32;
    let mut unstaged = false;
    let mut stale = true;
    let mut i = 0u32;
    while i < elem_count {
        if i >= *pending {
            let fresh = msgq_pending(io, indices, head_reg)?;
            stale |= fresh != *pending;
            *pending = fresh;
            if i >= *pending {
                return Ok(if i == 0 {
                    StatusRead::Empty
                } else {
                    StatusRead::Partial(elem_count)
                });
            }
        }
        let at = (i as usize) * MSG_PAGE_BYTES;
        if at + MSG_PAGE_BYTES <= staging.len() {
            if stale {
                io.refresh_msgq(msgq_ring)?;
                stale = false;
            }
            read_ring_pages(
                msgq_ring,
                indices.ring_pages,
                indices.rx_tail.wrapping_add(i),
                1,
                &mut staging[at..at + MSG_PAGE_BYTES],
            )
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        } else if i == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        } else {
            unstaged = true;
        }
        if i == 0 {
            elem_count = rd32(staging, 0x28);
        }
        i += 1;
    }
    Ok(if unstaged {
        StatusRead::Unstaged
    } else {
        StatusRead::Whole(elem_count)
    })
}

/// Sends one R580 `GSP_MSG_QUEUE_ELEMENT` RPC over `cmdq_ring` and rings
/// `NV_PGSP_QUEUE_HEAD(queue_id)`.
#[allow(clippy::too_many_arguments)]
pub fn send_rpc_580(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
) -> Result<u32, NvStatus> {
    let seq = indices.next_seq;
    // `_nv013989rm`: `pRpc->sequence++` runs before attempting the command queue.
    indices.next_seq = seq.wrapping_add(1);

    let head_reg = cmdq_head_reg(queue_id).ok_or(NvStatus::INVALID_ARGUMENT)?;
    let tail_reg = NV_PGSP_CMDQ_TAIL_0 + queue_id * 8;
    let mut free = indices.tx_free_pages(read_queue_index(io, tail_reg)?);
    let rpc = RpcHeader::request(function, payload.len() as u32, seq, gfid);
    let (total_len, elem_count) = pack_message(scratch, indices.tx_seq, &rpc, payload)
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;

    // `_nv000343rm`: each element waits up to 1 s for its own slot.
    for i in 0..elem_count {
        let mut waited_us = 0u32;
        while free <= i {
            if waited_us >= GSP_CMDQ_SPACE_TIMEOUT_US {
                return Err(BUSY_RETRY);
            }
            io.delay_us(GSP_CMDQ_SPACE_POLL_US);
            waited_us = waited_us.saturating_add(GSP_CMDQ_SPACE_POLL_US);
            free = indices.tx_free_pages(read_queue_index(io, tail_reg)?);
        }
    }

    let new_head = write_ring_pages(
        cmdq_ring,
        indices.ring_pages,
        indices.tx_head,
        &scratch[..total_len],
    )
    .map_err(|_| NvStatus::INVALID_ARGUMENT)?
        % indices.ring_pages;
    io.publish_cmdq(cmdq_ring)?;
    io.write_reg(head_reg, new_head)?;
    indices.tx_head = new_head;
    indices.tx_seq = indices.tx_seq.wrapping_add(1);
    indices.advance_phase(function);
    Ok(seq)
}

/// Receives and verifies the next R580 status element from `msgq_ring` into `scratch`, matching
/// stock 580.178.04 `GspMsgQueueReceiveStatus` (`_nv000342rm`).
pub fn recv_rpc_580<'a>(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &'a mut [u8],
) -> Result<Option<ReceivedRpc<'a>>, NvStatus> {
    let (head_reg, tail_reg) = msgq_regs(queue_id)?;
    let staging = scratch.len().min(MSGQ_STAGING_BYTES);
    let mut pending = msgq_pending(io, indices, head_reg)?;
    let mut max_reads = GSP_MSGQ_READ_ATTEMPTS;
    let mut seq_mismatch_diff = u32::MAX;
    let mut reads = 0u32;

    let (elem_count, status) = loop {
        let elem_count = match read_status_element(
            io,
            indices,
            head_reg,
            msgq_ring,
            &mut scratch[..staging],
            &mut pending,
        )? {
            StatusRead::Empty => return Ok(None),
            StatusRead::Unstaged => return Err(INVALID_LOCK_STATE),
            StatusRead::Partial(elem_count) => {
                reads += 1;
                if reads >= max_reads {
                    break (elem_count, NOT_READY);
                }
                continue;
            }
            StatusRead::Whole(elem_count) => elem_count,
        };

        // `0x619a188`-`0x619a1b8`: 32-bit length + 0x30, rounded up to whole 8-byte words.
        let checked = rd32(scratch, MSG_ELEM_HEADER_BYTES + 8)
            .wrapping_add(MSG_ELEM_HEADER_BYTES as u32) as usize;
        let checked = checked.div_ceil(8) * 8;
        if checked > staging {
            return Err(INVALID_LOCK_STATE);
        }
        let seq = rd32(scratch, 0x24);
        if message_checksum(&scratch[..checked]) != 0 {
            // Fails the read below.
        } else if seq == indices.rx_seq {
            break (elem_count, NvStatus::OK);
        } else if seq < indices.rx_seq && indices.rx_seq - seq < seq_mismatch_diff {
            // Older element strictly closer to `rx_seq`: consume and earn one more read attempt;
            // consume errors are ignored here (`0x619a283` -> `0x619a33d`).
            seq_mismatch_diff = indices.rx_seq - seq;
            let _ = mark_consumed(io, indices, head_reg, tail_reg, &mut pending, elem_count);
            max_reads += 1;
        }
        reads += 1;
        if reads >= max_reads {
            break (elem_count, INVALID_DATA);
        }
    };

    let rpc = RpcHeader::read(&scratch[MSG_ELEM_HEADER_BYTES..]);
    let status = if status == NvStatus::OK
        && rpc.length.wrapping_sub(RPC_HEADER_BYTES as u32)
            > (RPC_MAX_LENGTH - RPC_HEADER_BYTES) as u32
    {
        INVALID_PARAM_STRUCT
    } else {
        status
    };

    if !matches!(
        mark_consumed(io, indices, head_reg, tail_reg, &mut pending, elem_count),
        Ok(true)
    ) {
        return Err(GENERIC);
    }
    indices.rx_seq = indices.rx_seq.wrapping_add(1);
    if status != NvStatus::OK {
        return Err(status);
    }
    indices.advance_phase(rpc.function);
    let seq = rd32(scratch, 0x24);
    let declared_payload_len = rpc.length as usize - RPC_HEADER_BYTES;
    let staged_bytes = elem_count.max(1) as usize * MSG_PAGE_BYTES;
    let payload_start = MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES;
    let payload_len = declared_payload_len.min(staged_bytes.saturating_sub(payload_start));
    Ok(Some(ReceivedRpc {
        seq,
        rpc,
        payload: &scratch[payload_start..payload_start + payload_len],
        declared_payload_len,
    }))
}

/// Sends a large R580 RPC fragmented across primary + `CONTINUATION_RECORD` (`0x47`) frames.
///
/// Translates `NV_ERR_BUSY_RETRY` (`0x03`) into `NV_ERR_GENERIC` (`0xffff`), matching stock
/// `_issueRpcLarge` (`_nv013893rm`).
#[allow(clippy::too_many_arguments)]
pub fn send_rpc_fragmented_580(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
    max_rpc_bytes: usize,
) -> Result<(u32, u32), NvStatus> {
    if max_rpc_bytes > RPC_MAX_LENGTH {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let start_seq = indices.next_seq;
    let mut splitter = ContinuationSplitter::new(function, payload, start_seq, gfid, max_rpc_bytes)
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    let mut packets = 0u32;
    while let Some((hdr, chunk)) = splitter.next_chunk() {
        let _ = send_rpc_580(
            io,
            indices,
            queue_id,
            cmdq_ring,
            scratch,
            hdr.function,
            chunk,
            gfid,
        )
        .map_err(|st| if st == BUSY_RETRY { GENERIC } else { st })?;
        packets += 1;
    }
    Ok((start_seq, packets))
}

/// Advances reassembly of an R580 RPC reply + `CONTINUATION_RECORD` (`0x47`) frames using a
/// caller-owned [`ContinuationAssembler`], dropping unmatched frames as stock
/// `_kgspRpcDrainOneEvent` does.
///
/// Returns `Ok(Some((status, bytes)))` once complete, or `Ok(None)` if the status queue is
/// currently empty so the caller can poll again without losing progress.
#[allow(clippy::too_many_arguments)]
pub fn recv_rpc_reassembled_step_580(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    asm: &mut ContinuationAssembler,
    out_payload: &mut [u8],
) -> Result<Option<(NvStatus, usize)>, NvStatus> {
    while !asm.is_complete() {
        let Some(rec) = recv_rpc_580(io, indices, queue_id, msgq_ring, scratch)? else {
            return Ok(None);
        };
        if !asm.matches(&rec.rpc) {
            continue;
        }
        asm.push(&rec.rpc, rec.payload, out_payload)
            .map_err(|_| INVALID_DATA)?;
    }
    Ok(Some((asm.result(), asm.received_bytes())))
}

/// Receives and reassembles an R580 RPC reply + zero or more `CONTINUATION_RECORD` (`0x47`)
/// frames into `out_payload`, waiting up to `timeout_us` via `io.delay_us` when records arrive
/// across multiple polls.
#[allow(clippy::too_many_arguments)]
pub fn recv_rpc_reassembled_580_timeout(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    expected_func: u32,
    start_seq: u32,
    out_payload: &mut [u8],
    timeout_us: u32,
) -> Result<(NvStatus, usize), NvStatus> {
    let mut asm = ContinuationAssembler::new(expected_func, start_seq, out_payload.len());
    let mut waited_us = 0u32;
    loop {
        if let Some(done) = recv_rpc_reassembled_step_580(
            io,
            indices,
            queue_id,
            msgq_ring,
            scratch,
            &mut asm,
            out_payload,
        )? {
            return Ok(done);
        }
        if waited_us >= timeout_us {
            return Err(TIMEOUT);
        }
        io.delay_us(GSP_CMDQ_SPACE_POLL_US);
        waited_us = waited_us.saturating_add(GSP_CMDQ_SPACE_POLL_US);
    }
}

/// Receives and reassembles an R580 RPC reply + zero or more `CONTINUATION_RECORD` (`0x47`)
/// frames into `out_payload`, waiting up to [`GSP_CMDQ_SPACE_TIMEOUT_US`] across polls.
#[allow(clippy::too_many_arguments)]
pub fn recv_rpc_reassembled_580(
    io: &mut impl R580QueueHost,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    expected_func: u32,
    start_seq: u32,
    out_payload: &mut [u8],
) -> Result<(NvStatus, usize), NvStatus> {
    recv_rpc_reassembled_580_timeout(
        io,
        indices,
        queue_id,
        msgq_ring,
        scratch,
        expected_func,
        start_seq,
        out_payload,
        GSP_CMDQ_SPACE_TIMEOUT_US,
    )
}

/// Adapts a [`SequencerHost`] + [`RegisterIo`] to [`R580QueueHost`].
pub struct SequencerR580Host<'a, H: SequencerHost + RegisterIo>(pub &'a mut H);

impl<H: SequencerHost + RegisterIo> R580QueueHost for SequencerR580Host<'_, H> {
    fn read_reg(&mut self, offset: u32) -> Result<u32, NvStatus> {
        RegisterIo::read32(self.0, offset)
    }

    fn write_reg(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        RegisterIo::write32(self.0, offset, value)
    }

    fn delay_us(&mut self, us: u32) {
        self.0.delay_us(us);
    }

    fn publish_cmdq(&mut self, cmdq_ring: &[u8]) -> Result<(), NvStatus> {
        RegisterIo::publish_cmdq(self.0, cmdq_ring)
    }

    fn refresh_msgq(&mut self, msgq_ring: &mut [u8]) -> Result<(), NvStatus> {
        RegisterIo::refresh_msgq(self.0, msgq_ring)
    }
}

/// Adapts a [`RegisterIo`] (no delay needed on receive) to [`R580QueueHost`].
pub struct RegisterR580Host<'a, H: RegisterIo>(pub &'a mut H);

impl<H: RegisterIo> R580QueueHost for RegisterR580Host<'_, H> {
    fn read_reg(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.0.read32(offset)
    }

    fn write_reg(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.0.write32(offset, value)
    }

    fn delay_us(&mut self, _us: u32) {}

    fn publish_cmdq(&mut self, cmdq_ring: &[u8]) -> Result<(), NvStatus> {
        self.0.publish_cmdq(cmdq_ring)
    }

    fn refresh_msgq(&mut self, msgq_ring: &mut [u8]) -> Result<(), NvStatus> {
        self.0.refresh_msgq(msgq_ring)
    }
}

/// Sends one R580 RPC over `cmdq_ring` through a [`SequencerHost`] + [`RegisterIo`].
#[allow(clippy::too_many_arguments)]
pub fn send_rpc(
    io: &mut (impl SequencerHost + RegisterIo),
    indices: &mut R580RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
) -> Result<u32, NvStatus> {
    let mut host = SequencerR580Host(io);
    send_rpc_580(
        &mut host, indices, queue_id, cmdq_ring, scratch, function, payload, gfid,
    )
}

/// Receives one R580 status element from `msgq_ring` through a [`RegisterIo`].
pub fn recv_rpc<'a>(
    io: &mut impl RegisterIo,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &'a mut [u8],
) -> Result<Option<ReceivedRpc<'a>>, NvStatus> {
    let mut host = RegisterR580Host(io);
    recv_rpc_580(&mut host, indices, queue_id, msgq_ring, scratch)
}

/// Sends a large R580 RPC split into primary + `CONTINUATION_RECORD` (`0x47`) frames through a
/// [`SequencerHost`] + [`RegisterIo`].
#[allow(clippy::too_many_arguments)]
pub fn send_rpc_fragmented(
    io: &mut (impl SequencerHost + RegisterIo),
    indices: &mut R580RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
    max_rpc_bytes: usize,
) -> Result<(u32, u32), NvStatus> {
    let mut host = SequencerR580Host(io);
    send_rpc_fragmented_580(
        &mut host,
        indices,
        queue_id,
        cmdq_ring,
        scratch,
        function,
        payload,
        gfid,
        max_rpc_bytes,
    )
}

/// Receives and reassembles an R580 RPC reply + zero or more `CONTINUATION_RECORD` (`0x47`) frames
/// from `msgq_ring` through a [`RegisterIo`], returning `NV_ERR_TIMEOUT` (`0x65`) if the queue runs
/// empty or exceeds 64 elements before completion.
#[allow(clippy::too_many_arguments)]
pub fn recv_rpc_reassembled(
    io: &mut impl RegisterIo,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    expected_func: u32,
    start_seq: u32,
    out_payload: &mut [u8],
) -> Result<(NvStatus, usize), NvStatus> {
    let mut asm = ContinuationAssembler::new(expected_func, start_seq, out_payload.len());
    for _ in 0..64 {
        if asm.is_complete() {
            return Ok((asm.result(), asm.received_bytes()));
        }
        let Some(received) = recv_rpc(io, indices, queue_id, msgq_ring, scratch)? else {
            return Err(TIMEOUT);
        };
        let rpc = received.rpc;
        if !asm.matches(&rpc) {
            continue;
        }
        asm.push(&rpc, received.payload, out_payload)
            .map_err(|_| INVALID_DATA)?;
        if asm.is_complete() {
            return Ok((asm.result(), asm.received_bytes()));
        }
    }
    Err(TIMEOUT)
}

/// Result of [`wait_for_rm_init_done`] (`_nv041450rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitDoneSummary {
    pub sequencer_cmds_executed: u32,
    pub nocat_records_seen: u32,
    pub last_nocat: Option<GspPostNocatRecord>,
}

/// Dispatches an inbound `GSP_RUN_CPU_SEQUENCER` (`0x1002`) payload (`0x28`-byte header followed
/// by packed `gsp_sequencer` command stream, matching `_nv041260rm`) against `host`.
pub fn dispatch_sequencer_event(
    host: &mut impl SequencerHost,
    rpc: &RpcHeader,
    payload: &[u8],
) -> Result<u32, NvStatus> {
    if rpc.function != event::GSP_RUN_CPU_SEQUENCER {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    execute_rpc_sequencer(host, payload)
}

/// Polls the R580 GSP status queue for `GSP_INIT_DONE` (`0x1001`) matching `_nv041450rm`
/// (`kgspWaitForRmInitDone` `[A]`), dispatching any intervening `GSP_RUN_CPU_SEQUENCER` (`0x1002`)
/// and decoding any `GSP_POST_NOCAT_RECORD` (`0x1020`) events.
#[inline(never)]
pub fn wait_for_rm_init_done<H: SequencerHost + RegisterIo>(
    host: &mut H,
    indices: &mut R580RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    max_polls: u32,
) -> Result<InitDoneSummary, NvStatus> {
    let mut sequencer_cmds_executed = 0u32;
    let mut nocat_records_seen = 0u32;
    let mut last_nocat = None;
    let polls = max_polls.max(1);
    for _ in 0..polls {
        match recv_rpc(host, indices, queue_id, msgq_ring, scratch)? {
            Some(received) => {
                let rpc = received.rpc;
                let payload = received.payload;
                if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                    let ran = dispatch_sequencer_event(host, &rpc, payload)?;
                    sequencer_cmds_executed = sequencer_cmds_executed.saturating_add(ran);
                } else if rpc.function == event::GSP_POST_NOCAT_RECORD {
                    if let Ok(rec) = GspPostNocatRecord::decode(payload) {
                        last_nocat = Some(rec);
                    }
                    nocat_records_seen = nocat_records_seen.saturating_add(1);
                } else if rpc.function == event::GSP_INIT_DONE {
                    if rpc.rpc_result != 0 {
                        return Err(NvStatus(rpc.rpc_result));
                    }
                    return Ok(InitDoneSummary {
                        sequencer_cmds_executed,
                        nocat_records_seen,
                        last_nocat,
                    });
                }
            }
            None => host.delay_us(10),
        }
    }
    Err(TIMEOUT)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpu::gsp_rpc::{func, NV_PGSP_QUEUE_HEAD_0, NV_PGSP_QUEUE_TAIL_0};
    use std::collections::BTreeMap;
    use std::vec;

    struct MockHost {
        regs: BTreeMap<u32, u32>,
        delayed_us: u32,
        fail_writes: bool,
        on_delay: Option<fn(&mut MockHost, u32)>,
        on_read: Option<fn(&mut MockHost, u32)>,
        reads: u32,
    }

    impl MockHost {
        fn new() -> Self {
            let mut regs = BTreeMap::new();
            regs.insert(NV_PGSP_QUEUE_HEAD_0, 0);
            regs.insert(NV_PGSP_CMDQ_TAIL_0, 0);
            regs.insert(NV_PGSP_QUEUE_TAIL_0, 0);
            regs.insert(NV_PGSP_MSGQ_TAIL_0, 0);
            Self {
                regs,
                delayed_us: 0,
                fail_writes: false,
                on_delay: None,
                on_read: None,
                reads: 0,
            }
        }

        fn push_raw_msg(&mut self, ring: &mut [u8], ring_pages: u32, bytes: &[u8]) {
            let head = *self.regs.get(&NV_PGSP_QUEUE_TAIL_0).unwrap_or(&0);
            let new_head = write_ring_pages(ring, ring_pages, head, bytes).unwrap() % ring_pages;
            self.regs.insert(NV_PGSP_QUEUE_TAIL_0, new_head);
        }

        fn push_msg(
            &mut self,
            ring: &mut [u8],
            ring_pages: u32,
            seq_num: u32,
            rpc: &RpcHeader,
            payload: &[u8],
        ) {
            let mut frame = vec![0u8; MSG_ELEM_MAX_BYTES];
            let (total, _) = pack_message(&mut frame, seq_num, rpc, payload).unwrap();
            self.push_raw_msg(ring, ring_pages, &frame[..total]);
        }
    }

    impl R580QueueHost for MockHost {
        fn read_reg(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.reads += 1;
            if let Some(f) = self.on_read {
                f(self, offset);
            }
            Ok(*self.regs.get(&offset).unwrap_or(&0))
        }

        fn write_reg(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if self.fail_writes {
                return Err(NvStatus(0x40));
            }
            self.regs.insert(offset, value);
            Ok(())
        }

        fn delay_us(&mut self, us: u32) {
            self.delayed_us = self.delayed_us.saturating_add(us);
            if let Some(f) = self.on_delay {
                f(self, us);
            }
        }
    }

    #[test]
    fn send_and_recv_roundtrip_with_wraparound() {
        let ring_pages = 4u32;
        let mut cmdq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // Send 6 small messages across a 4-page ring to force wrap-around.
        for n in 0..6u32 {
            let payload = [n as u8; 16];
            let seq = send_rpc_580(
                &mut host,
                &mut idx,
                0,
                &mut cmdq,
                &mut scratch,
                func::GSP_RM_CONTROL,
                &payload,
                0,
            )
            .unwrap();
            assert_eq!(seq, n);
            assert_eq!(idx.tx_seq, n + 1);
            // Simulate GSP consuming the command page.
            let head = host.regs[&NV_PGSP_QUEUE_HEAD_0];
            host.regs.insert(NV_PGSP_CMDQ_TAIL_0, head);

            // GSP replies on status queue.
            let mut reply = RpcHeader::request(func::GSP_RM_CONTROL, 16, seq, 0);
            reply.rpc_result = 0;
            host.push_msg(&mut msgq, ring_pages, n, &reply, &payload);
            let rec = recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch)
                .unwrap()
                .unwrap();
            assert_eq!(rec.seq, n);
            assert_eq!(rec.rpc.sequence, n);
            assert_eq!(rec.payload, &payload);
            assert_eq!(idx.rx_seq, n + 1);
        }
        // Empty queue returns None.
        assert!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn send_advances_next_seq_before_busy_retry_and_fragmented_maps_to_generic() {
        let ring_pages = 2u32;
        let mut cmdq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();
        // Fill the 1 usable slot of the 2-page ring.
        idx.tx_head = 1;
        host.regs.insert(NV_PGSP_QUEUE_HEAD_0, 1);

        let err = send_rpc_580(
            &mut host,
            &mut idx,
            0,
            &mut cmdq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            &[1, 2, 3, 4],
            0,
        )
        .unwrap_err();
        assert_eq!(err, BUSY_RETRY);
        assert_eq!(host.delayed_us, GSP_CMDQ_SPACE_TIMEOUT_US);
        // Stock `_nv013989rm`: next_seq advanced, tx_seq and tx_head unchanged.
        assert_eq!(idx.next_seq, 1);
        assert_eq!(idx.tx_seq, 0);
        assert_eq!(idx.tx_head, 1);

        // Fragmented send converts BUSY_RETRY (0x03) -> GENERIC (0xffff).
        host.delayed_us = 0;
        let err = send_rpc_fragmented_580(
            &mut host,
            &mut idx,
            0,
            &mut cmdq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            &[0u8; 64],
            0,
            64,
        )
        .unwrap_err();
        assert_eq!(err, GENERIC);
        assert_eq!(idx.next_seq, 2);
        assert_eq!(idx.tx_seq, 0);
    }

    #[test]
    fn send_waits_for_space_and_rejects_bus_loss() {
        let ring_pages = 2u32;
        let mut cmdq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        idx.tx_head = 1;
        let mut host = MockHost::new();
        host.regs.insert(NV_PGSP_QUEUE_HEAD_0, 1);
        host.on_delay = Some(|h, _| {
            if h.delayed_us >= 30 {
                h.regs.insert(NV_PGSP_CMDQ_TAIL_0, 1);
            }
        });
        let seq = send_rpc_580(
            &mut host,
            &mut idx,
            0,
            &mut cmdq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            &[9, 8, 7],
            0,
        )
        .unwrap();
        assert_eq!(seq, 0);
        assert_eq!(host.delayed_us, 30);
        assert_eq!(idx.tx_seq, 1);

        // All-ones tail register -> GPU_IS_LOST (0x0f).
        host.regs.insert(NV_PGSP_CMDQ_TAIL_0, u32::MAX);
        assert_eq!(
            send_rpc_580(
                &mut host,
                &mut idx,
                0,
                &mut cmdq,
                &mut scratch,
                func::GSP_RM_CONTROL,
                &[],
                0,
            ),
            Err(GPU_IS_LOST)
        );
    }

    #[test]
    fn recv_handles_checksum_failure_stale_skip_length_bounds_and_partial_elements() {
        let ring_pages = 8u32;
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // 1. Bad checksum retries 3 times -> INVALID_DATA (0x25), consumes element & advances rx_seq.
        let mut frame = vec![0u8; MSG_PAGE_BYTES];
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 4, 0, 0);
        let (total, _) = pack_message(&mut frame, 0, &rpc, &[1, 2, 3, 4]).unwrap();
        frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES] ^= 0xff;
        host.push_raw_msg(&mut msgq, ring_pages, &frame[..total]);
        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch),
            Err(INVALID_DATA)
        );
        assert_eq!(idx.rx_seq, 1);
        assert_eq!(idx.rx_tail, 1);

        // 2. Stale older elements (seq 0) strictly closer to rx_seq (2) are skipped and earn +1 read.
        idx.rx_seq = 2;
        host.push_msg(&mut msgq, ring_pages, 0, &rpc, &[1, 1, 1, 1]);
        host.push_msg(&mut msgq, ring_pages, 1, &rpc, &[2, 2, 2, 2]);
        host.push_msg(&mut msgq, ring_pages, 2, &rpc, &[3, 3, 3, 3]);
        let rec = recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch)
            .unwrap()
            .unwrap();
        assert_eq!(rec.seq, 2);
        assert_eq!(rec.payload, &[3, 3, 3, 3]);
        assert_eq!(idx.rx_seq, 3);

        // 3. Invalid header_version / signature is accepted on receive (stock does not check them).
        let mut weird = vec![0u8; MSG_PAGE_BYTES];
        let mut bad_sig_rpc = RpcHeader::request(func::GSP_RM_CONTROL, 4, 9, 0);
        bad_sig_rpc.header_version = 0xdead_beef;
        bad_sig_rpc.signature = 0x1234_5678;
        let (total, _) = pack_message(&mut weird, 3, &bad_sig_rpc, &[5, 6, 7, 8]).unwrap();
        host.push_raw_msg(&mut msgq, ring_pages, &weird[..total]);
        let rec = recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch)
            .unwrap()
            .unwrap();
        assert_eq!(rec.rpc.header_version, 0xdead_beef);
        assert_eq!(rec.payload, &[5, 6, 7, 8]);
        assert_eq!(idx.rx_seq, 4);

        // 4. rpc.length < RPC_HEADER_BYTES (0x20) with valid checksum -> INVALID_PARAM_STRUCT (0x3a).
        let mut short_len = vec![0u8; MSG_PAGE_BYTES];
        short_len[0x24..0x28].copy_from_slice(&4u32.to_le_bytes());
        short_len[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes());
        short_len[MSG_ELEM_HEADER_BYTES + 8..MSG_ELEM_HEADER_BYTES + 12]
            .copy_from_slice(&0x10u32.to_le_bytes());
        let checked = (MSG_ELEM_HEADER_BYTES + 0x10).div_ceil(8) * 8;
        let csum = message_checksum(&short_len[..checked]);
        short_len[0x20..0x24].copy_from_slice(&csum.to_le_bytes());
        host.push_raw_msg(&mut msgq, ring_pages, &short_len[..MSG_PAGE_BYTES]);
        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch),
            Err(INVALID_PARAM_STRUCT)
        );
        assert_eq!(idx.rx_seq, 5);

        // 5. Partial element (declares elem_count = 2, only 1 page queued) -> final consume fails -> GENERIC
        //    and rx_seq does NOT advance.
        let mut partial = vec![0u8; MSG_PAGE_BYTES];
        partial[0x24..0x28].copy_from_slice(&5u32.to_le_bytes());
        partial[0x28..0x2c].copy_from_slice(&2u32.to_le_bytes());
        let before_tail = idx.rx_tail;
        host.push_raw_msg(&mut msgq, ring_pages, &partial[..MSG_PAGE_BYTES]);
        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch),
            Err(GENERIC)
        );
        assert_eq!(idx.rx_seq, 5);
        assert_eq!(idx.rx_tail, before_tail);

        // If the 2nd page arrives right on the final mark_consumed re-read, NOT_READY (0x55) is returned
        // and rx_seq advances.
        let tail_now = idx.rx_tail;
        host.on_read = Some(|h, reg| {
            if reg == NV_PGSP_QUEUE_TAIL_0 && h.reads >= 5 {
                let cur = h.regs[&NV_PGSP_QUEUE_TAIL_0];
                h.regs.insert(NV_PGSP_QUEUE_TAIL_0, (cur + 1) % 8);
            }
        });
        host.reads = 0;
        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch),
            Err(NOT_READY)
        );
        assert_eq!(idx.rx_seq, 6);
        assert_eq!(idx.rx_tail, (tail_now + 2) % ring_pages);
    }

    #[test]
    fn recv_rejects_unstaged_or_overlong_checksum_without_consuming() {
        let ring_pages = 4u32;
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut small_scratch = vec![0u8; MSG_PAGE_BYTES]; // 1-page staging
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // 2-page element on a 1-page staging buffer -> INVALID_LOCK_STATE (0x2f), unconsumed.
        let big_payload = vec![0x42u8; MSG_PAGE_BYTES];
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, big_payload.len() as u32, 0, 0);
        host.push_msg(&mut msgq, ring_pages, 0, &rpc, &big_payload);
        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut small_scratch),
            Err(INVALID_LOCK_STATE)
        );
        assert_eq!(idx.rx_tail, 0);
        assert_eq!(idx.rx_seq, 0);
    }

    #[test]
    fn fragmented_send_and_reassembly_skip_unmatched_events() {
        let ring_pages = 16u32;
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // Queue an unrelated async event first, then primary + continuation reply.
        let async_ev = RpcHeader::request(0x1005, 4, 99, 0);
        host.push_msg(&mut msgq, ring_pages, 0, &async_ev, &[0xaa; 4]);

        let mut p1 = RpcHeader::request(func::GSP_RM_CONTROL, 6, 10, 0);
        p1.rpc_result = 0;
        host.push_msg(&mut msgq, ring_pages, 1, &p1, b"hello ");

        let mut p2 = RpcHeader::request(func::CONTINUATION_RECORD, 5, 11, 0);
        p2.rpc_result = 0;
        host.push_msg(&mut msgq, ring_pages, 2, &p2, b"world");

        let mut out = [0u8; 11];
        let (st, n) = recv_rpc_reassembled_580(
            &mut host,
            &mut idx,
            0,
            &mut msgq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            10,
            &mut out,
        )
        .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(n, 11);
        assert_eq!(&out, b"hello world");
    }

    #[test]
    fn recv_zero_elem_count_stages_first_page_matches_stock_342rm() {
        let ring_pages = 4u32;
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // Status page with elem_count == 0 at +0x28 and zeroed RPC header (length == 0):
        // stock `_nv000342rm` stages the first page, rejects `rpc.length < 0x20` with
        // `NV_ERR_INVALID_PARAM_STRUCT` (0x3a), consumes 0 pages (`rx_tail == 0`), and
        // advances `rx_seq` (message_queue_cpu.c:636-782).
        let mut bad = vec![0u8; MSG_PAGE_BYTES];
        bad[0x24..0x28].copy_from_slice(&0u32.to_le_bytes());
        bad[0x28..0x2c].copy_from_slice(&0u32.to_le_bytes());
        host.push_raw_msg(&mut msgq, ring_pages, &bad);

        assert_eq!(
            recv_rpc_580(&mut host, &mut idx, 0, &mut msgq, &mut scratch),
            Err(INVALID_PARAM_STRUCT)
        );
        assert_eq!(idx.rx_seq, 1);
        assert_eq!(idx.rx_tail, 0);
    }

    #[test]
    fn reassembly_preserves_progress_across_empty_polls_and_times_out_cleanly() {
        let ring_pages = 8u32;
        let mut msgq = vec![0u8; ring_pages as usize * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_ELEM_MAX_BYTES];
        let mut idx = R580RingIndices::new(ring_pages);
        let mut host = MockHost::new();

        // Poll 1: only primary record is queued -> step returns Ok(None) while keeping progress.
        let mut p1 = RpcHeader::request(func::GSP_RM_CONTROL, 6, 40, 0);
        p1.rpc_result = 0;
        host.push_msg(&mut msgq, ring_pages, 0, &p1, b"hello ");

        let mut asm = ContinuationAssembler::new(func::GSP_RM_CONTROL, 40, 11);
        let mut out = [0u8; 11];
        assert_eq!(
            recv_rpc_reassembled_step_580(
                &mut host,
                &mut idx,
                0,
                &mut msgq,
                &mut scratch,
                &mut asm,
                &mut out,
            ),
            Ok(None)
        );
        assert_eq!(asm.received_bytes(), 6);
        assert_eq!(&out[..6], b"hello ");

        // Poll 2: continuation arrives later -> step finishes with full 11-byte reply.
        let mut p2 = RpcHeader::request(func::CONTINUATION_RECORD, 5, 41, 0);
        p2.rpc_result = 0;
        host.push_msg(&mut msgq, ring_pages, 1, &p2, b"world");
        assert_eq!(
            recv_rpc_reassembled_step_580(
                &mut host,
                &mut idx,
                0,
                &mut msgq,
                &mut scratch,
                &mut asm,
                &mut out,
            ),
            Ok(Some((NvStatus::OK, 11)))
        );
        assert_eq!(&out, b"hello world");

        // Timeout helper returns TIMEOUT after waiting when continuation never arrives.
        let mut p3 = RpcHeader::request(func::GSP_RM_CONTROL, 4, 50, 0);
        p3.rpc_result = 0;
        host.push_msg(&mut msgq, ring_pages, 2, &p3, b"part");
        let mut incomplete = [0u8; 8];
        host.delayed_us = 0;
        assert_eq!(
            recv_rpc_reassembled_580_timeout(
                &mut host,
                &mut idx,
                0,
                &mut msgq,
                &mut scratch,
                func::GSP_RM_CONTROL,
                50,
                &mut incomplete,
                30,
            ),
            Err(TIMEOUT)
        );
        assert_eq!(host.delayed_us, 30);
    }
}
