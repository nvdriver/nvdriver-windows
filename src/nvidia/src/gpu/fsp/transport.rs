//! 621.01 KernelFsp transaction path. Host storage, the active clock
//! and firmware error collection have separate owners.
pub mod diagnostics;

use super::{
    mctp_create_nvdm_header, FspReply, EMEMC_AINCR, EMEMC_AINCW, FSP_CHANNEL_BYTES, FSP_EMEMC,
    FSP_EMEMD, FSP_MSGQ_HEAD, FSP_MSGQ_TAIL, FSP_QUEUE_HEAD, FSP_QUEUE_TAIL,
    NVDM_TYPE_FSP_RESPONSE,
};
use crate::gpu::{
    gsp_boot::launch::{wait, Clock, Deadline},
    MmioAccess,
};
use nv_win_abi::NvStatus;

const ALLOC_FAILED: NvStatus = NvStatus(0x51);
const POSITION_FAILED: NvStatus = NvStatus(0x40);

pub trait Storage<I: MmioAccess> {
    /// The owner releases the scratch allocation on drop, including
    /// protocol failures. Bytes returned to the core must be initialized.
    type Buffer: AsMut<[u8]>;
    fn allocate(&mut self, bytes: usize) -> Option<Self::Buffer>;
    fn collect_error(&mut self, io: &mut I, reply: FspReply);
    fn position_error(&mut self, expected: u32, observed: u32);
}

/// A saved D+23D submission. The callback owns its context.
pub struct Pending<'a> {
    pub deadline: Deadline,
    pub output: Option<&'a mut [u8]>,
    pub completion: Option<&'a mut dyn FnMut(NvStatus)>,
}

pub struct Transport<'a, I, C, S> {
    pub io: &'a mut I,
    pub clock: &'a mut C,
    pub storage: &'a mut S,
    pub interval_ns: u64,
}

/// 140943500 → 140bb3320. Sample all four even on a busy TX queue.
pub fn idle(io: &impl MmioAccess) -> bool {
    let th = io.read32(FSP_QUEUE_HEAD);
    let tt = io.read32(FSP_QUEUE_TAIL);
    let rh = io.read32(FSP_MSGQ_HEAD);
    let rt = io.read32(FSP_MSGQ_TAIL);
    th == tt && rh == rt
}

fn available(io: &impl MmioAccess) -> bool {
    io.read32(FSP_MSGQ_HEAD) != io.read32(FSP_MSGQ_TAIL)
}

fn position(io: &impl MmioAccess) -> u32 {
    (io.read32(FSP_EMEMC) >> 2) & 0x3fff
}

/// At 140bb4c40. An unexpected position increment is diagnostic.
fn transmit<I: MmioAccess>(io: &mut I, storage: &mut impl Storage<I>, packet: &[u8]) {
    io.write32(FSP_EMEMC, EMEMC_AINCW);
    let base = position(io);
    let (full, part) = packet.as_chunks::<4>();
    for word in full {
        io.write32(FSP_EMEMD, u32::from_le_bytes(*word));
    }
    if !part.is_empty() {
        let mut word = [0; 4];
        word[..part.len()].copy_from_slice(part);
        io.write32(FSP_EMEMD, u32::from_le_bytes(word));
    }
    let count = packet.len().div_ceil(4) as u32;
    let advanced = position(io).wrapping_sub(base);
    if count != advanced {
        storage.position_error(count, advanced);
    }
    io.write32(FSP_QUEUE_TAIL, (count - 1) * 4);
    io.write32(FSP_QUEUE_HEAD, 0);
}

/// At 140bb4880. Reject impossible sizes before ACK. For a partial word
/// the reported byte count includes the suffix but the device does not
/// supply it. Preserve those initialized scratch bytes.
fn receive(io: &mut impl MmioAccess, data: &mut [u8]) -> Result<usize, NvStatus> {
    let head = io.read32(FSP_MSGQ_HEAD);
    let tail = io.read32(FSP_MSGQ_TAIL);
    let n = tail.wrapping_sub(head).wrapping_add(4) as usize;
    if !(4..=data.len()).contains(&n) {
        return Err(NvStatus::INVALID_DATA);
    }
    io.write32(FSP_EMEMC, EMEMC_AINCR);
    for word in data[..n].as_chunks_mut::<4>().0 {
        *word = io.read32(FSP_EMEMD).to_le_bytes();
    }
    let seen = position(io);
    io.write32(FSP_MSGQ_TAIL, head);
    io.write32(FSP_MSGQ_HEAD, head);
    if seen != n as u32 / 4 {
        return Err(POSITION_FAILED);
    }
    Ok(n)
}

/// 140bb3df0 and 140bb52c0. Only the first packet has an NVDM
/// header. The byte carrying the response type is part of the result.
fn parse(data: &[u8]) -> Result<(&[u8], bool, bool), NvStatus> {
    let first = data[3] & 0x80 != 0;
    let last = data[3] & 0x40 != 0;
    if first && (data.len() < 8 || data[4] & 0x7f != 0x7e || data[5..7] != [0xde, 0x10]) {
        return Err(NvStatus::INVALID_DATA);
    }
    Ok((&data[if first { 7 } else { 4 }..], first, last))
}

/// At 140bb35a0. The diagnostic collection happens at the caller.
pub const fn response_status(error: u32) -> NvStatus {
    match error {
        0 => NvStatus::OK,
        0x9e | 0xa1 => NvStatus::INVALID_DATA,
        0x9f => NvStatus::OBJECT_NOT_FOUND,
        0x1e3 => NvStatus::INVALID_ARGUMENT,
        _ => NvStatus(0xffff),
    }
}

impl<I: MmioAccess, C: Clock, S: Storage<I>> Transport<'_, I, C, S> {
    /// At 140944270. Stage once per request. Sequence wraps after four
    /// packets. Only type 17h sets bit 16 on this HAL.
    pub fn send(&mut self, kind: u8, payload: &[u8]) -> Result<(), NvStatus> {
        let size = payload.len().saturating_add(8).min(FSP_CHANNEL_BYTES);
        let mut storage = self.storage.allocate(size).ok_or(ALLOC_FAILED)?;
        let data = storage.as_mut().get_mut(..size).ok_or(ALLOC_FAILED)?;
        data.fill(0);
        let mut remaining = payload;
        let mut seq = 0u32;
        let mut first = true;
        loop {
            let header = if first { 8 } else { 4 };
            let n = remaining.len().min(size - header);
            let last = remaining.len() == n;
            let flags = u32::from(first) << 31
                | u32::from(last) << 30
                | seq << 28
                | u32::from(kind == 0x17) << 16
                | 1;
            data[..4].copy_from_slice(&flags.to_le_bytes());
            if first {
                data[4..8].copy_from_slice(&mctp_create_nvdm_header(kind).to_le_bytes());
            }
            data[header..header + n].copy_from_slice(&remaining[..n]);
            wait(self.clock, self.interval_ns, || idle(self.io))
                .map_err(|_| NvStatus::INSUFFICIENT_RESOURCES)?;
            transmit(self.io, self.storage, &data[..header + n]);
            if last {
                return Ok(());
            }
            first = false;
            seq = (seq + 1) & 3;
            remaining = &remaining[n..];
        }
    }

    /// 140bb4840 → 140bb4780. Task and command are diagnostic fields.
    fn dispatch(&mut self, data: &[u8]) -> Result<Option<FspReply>, NvStatus> {
        if !matches!(data.first(), Some(&NVDM_TYPE_FSP_RESPONSE | 0x18)) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if data.len() < 13 {
            return Err(NvStatus::INVALID_DATA);
        }
        let word = |off: usize| u32::from_le_bytes(data[off..off + 4].try_into().unwrap());
        let reply = FspReply {
            task_id: word(1),
            command: word(5),
            error: word(9),
        };
        let status = response_status(reply.error);
        match status {
            NvStatus::OK => Ok(Some(reply)),
            NvStatus::OBJECT_NOT_FOUND | NvStatus::INVALID_ARGUMENT => Err(status),
            _ => {
                self.storage.collect_error(self.io, reply);
                Err(status)
            }
        }
    }

    /// At 140943c50. A caller with no destination accepts only a single
    /// packet. A later failure leaves earlier output fragments intact.
    pub fn receive(&mut self, mut output: Option<&mut [u8]>) -> Result<Option<FspReply>, NvStatus> {
        if !available(self.io) {
            return Ok(None);
        }
        let mut storage = self
            .storage
            .allocate(FSP_CHANNEL_BYTES)
            .ok_or(ALLOC_FAILED)?;
        let data = storage
            .as_mut()
            .get_mut(..FSP_CHANNEL_BYTES)
            .ok_or(ALLOC_FAILED)?;
        let mut used = 0usize;
        loop {
            wait(self.clock, self.interval_ns, || available(self.io))?;
            let n = receive(self.io, data)?;
            let (part, first, last) = parse(&data[..n])?;
            let Some(out) = output.as_deref_mut() else {
                if !first || !last {
                    return Err(NvStatus::INSUFFICIENT_RESOURCES);
                }
                return self.dispatch(part);
            };
            let Some(dst) = out[used..].get_mut(..part.len()) else {
                return Err(NvStatus::INSUFFICIENT_RESOURCES);
            };
            dst.copy_from_slice(part);
            used += part.len();
            if last {
                return self.dispatch(&out[..used]);
            }
        }
    }

    /// At 140944180. A prior request gets its own completion before the
    /// new packet is allocated. Only the new request sets our result.
    pub fn request(
        &mut self,
        prior: &mut Option<Pending<'_>>,
        kind: u8,
        payload: &[u8],
        output: Option<&mut [u8]>,
    ) -> Result<Option<FspReply>, NvStatus> {
        if let Some(saved) = prior {
            let result = saved
                .deadline
                .poll(self.clock, || available(self.io))
                .and_then(|_| self.receive(saved.output.as_deref_mut()));
            if let Some(done) = &mut saved.completion {
                done(result.err().unwrap_or(NvStatus::OK));
            }
            *prior = None;
        }
        self.send(kind, payload)?;
        wait(self.clock, self.interval_ns, || available(self.io))?;
        self.receive(output)
    }
}
