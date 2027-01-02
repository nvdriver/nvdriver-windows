//! R620 GSP-RM (`621.47` / `GB202` RTX 5090) page-ring queue transport, `CONTINUATION_RECORD`
//! (`0x47`) fragmentation/reassembly, and end-to-end FSP Chain-of-Trust -> WPR2 -> GSP-RM boot
//! pipeline ported from `nvdriver/src/nvidia/src/gpu/gsp_transport.rs`.
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation.

use super::gsp_queue::{
    receive_plaintext, CommandQueue, MessageCursor, NoWait, Registers, NO_MESSAGE,
};
use crate::gpu::chip_arch::{ArchFamily, BootId};
use crate::gpu::fsp::{self, Fmc, COT_PACKET_BYTES, FMC_ARGS_R620_BYTES};
use crate::gpu::gsp_boot::{wpr, GspFwWprMeta, GspRadix3Layout, GB20X_PMU_RESERVED};
use crate::gpu::gsp_image::GspElfImage;
use crate::gpu::gsp_rpc::{
    event, func, pack_message_620, pack_unlock_registry, unpack_message_620, BootPhase,
    ContinuationAssembler, ContinuationSplitter, Error, GspStaticConfigInfo, GspSystemInfo,
    GspUnlockRegistryConfig, RpcHeader, GSP_SET_SYSTEM_INFO_BYTES, MSG_ELEM_HDR_620_NO_ENC,
    MSG_PAGE_BYTES, NVDM_TYPE_RM_RPC, NV_PGSP_MSGQ_TAIL_0, NV_PGSP_QUEUE_HEAD_0, RPC_HEADER_BYTES,
};
use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

pub const PRIMARY_QUEUE_ID: u32 = 0;

/// Page-ring producer/consumer indices matching `NV_PGSP_QUEUE_HEAD`/`TAIL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingIndices {
    pub tx: CommandQueue,
    pub rx: MessageCursor,
    pub next_seq: u32,
    pub phase: BootPhase,
}

impl RingIndices {
    pub const fn new(ring_pages: u32) -> Self {
        Self {
            tx: CommandQueue::new(ring_pages),
            rx: MessageCursor::new(ring_pages),
            next_seq: 0,
            phase: BootPhase::Reset,
        }
    }
}

fn copy_bytes(dst: &mut [u8], src: &[u8]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = core::hint::black_box(s);
    }
}

// Validate the entire backing before touching either destination. A truncated
// DMA ring must fail even when the first requested slot is accessible.
fn check_ring_size(ring: &[u8], ring_pages: u32) -> Result<(), Error> {
    let required = (ring_pages as usize)
        .checked_mul(MSG_PAGE_BYTES)
        .ok_or(Error::BadLength)?;
    if ring_pages == 0 || ring.len() < required {
        return Err(Error::BufferTooSmall);
    }
    Ok(())
}

/// Writes `bytes` into a page-ring buffer starting at `start_page` with wrap-around.
pub fn write_ring_pages(
    ring: &mut [u8],
    ring_pages: u32,
    start_page: u32,
    bytes: &[u8],
) -> Result<u32, Error> {
    check_ring_size(ring, ring_pages)?;
    let pages =
        u32::try_from(bytes.len().div_ceil(MSG_PAGE_BYTES)).map_err(|_| Error::BadLength)?;
    if pages == 0 || pages > ring_pages {
        return Err(Error::QueueFull);
    }
    let mut rem = bytes;
    let mut page = start_page;
    while !rem.is_empty() {
        let base = ((page % ring_pages) as usize) * MSG_PAGE_BYTES;
        let chunk = rem.len().min(MSG_PAGE_BYTES);
        copy_bytes(&mut ring[base..base + chunk], &rem[..chunk]);
        if chunk < MSG_PAGE_BYTES {
            for b in &mut ring[base + chunk..base + MSG_PAGE_BYTES] {
                *b = core::hint::black_box(0);
            }
        }
        rem = &rem[chunk..];
        page = page.wrapping_add(1);
    }
    Ok(page)
}

/// Reads `pages` contiguous logical pages from a wrap-around page-ring buffer into `out`.
pub fn read_ring_pages(
    ring: &[u8],
    ring_pages: u32,
    start_page: u32,
    pages: u32,
    out: &mut [u8],
) -> Result<usize, Error> {
    let total_bytes = (pages as usize)
        .checked_mul(MSG_PAGE_BYTES)
        .ok_or(Error::BadLength)?;
    check_ring_size(ring, ring_pages)?;
    if pages > ring_pages || out.len() < total_bytes {
        return Err(Error::BufferTooSmall);
    }
    let mut page = start_page;
    for i in 0..(pages as usize) {
        let src_base = ((page % ring_pages) as usize) * MSG_PAGE_BYTES;
        let dst_base = i * MSG_PAGE_BYTES;
        copy_bytes(
            &mut out[dst_base..dst_base + MSG_PAGE_BYTES],
            &ring[src_base..src_base + MSG_PAGE_BYTES],
        );
        page = page.wrapping_add(1);
    }
    Ok(total_bytes)
}

/// Sends one R620 MCTP+NVDM RPC frame over `cmdq_ring` and rings `NV_PGSP_QUEUE_HEAD(queue_id)`.
#[allow(clippy::too_many_arguments)]
pub fn send_rpc_620(
    io: &mut impl MmioAccess,
    indices: &mut RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
) -> Result<u32, NvStatus> {
    let mut port = Registers::commands(Some(io), queue_id)?;
    let seq = indices.next_seq;
    let rpc = RpcHeader::request(function, payload.len() as u32, seq, gfid);
    let (total_len, _) = pack_message_620(scratch, NVDM_TYPE_RM_RPC, &rpc, payload, false, None)
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    // 1401b3560..6d reserves sequence before calling the sender.
    // The page cursor still advances only on successful publication.
    indices.next_seq = seq.wrapping_add(1);
    indices
        .tx
        .send(&mut port, cmdq_ring, &scratch[..total_len], &mut NoWait)?;
    if let Some(next_phase) = indices.phase.advance(function) {
        indices.phase = next_phase;
    }
    Ok(seq)
}

/// Polls `NV_PGSP_MSGQ_HEAD(queue_id)` and unpacks the next R620 MCTP+NVDM message from `msgq_ring`.
/// Payload resides at `scratch[MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES .. +payload_len]`.
pub fn recv_rpc_620(
    io: &mut impl MmioAccess,
    indices: &mut RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
) -> Result<Option<(u8, RpcHeader, usize)>, NvStatus> {
    let mut port = Registers::messages(io, queue_id)?;
    let mut subtype = 0;
    let length =
        match receive_plaintext(&mut indices.rx, &mut port, msgq_ring, scratch, &mut subtype) {
            Ok(n) => n,
            Err(NO_MESSAGE) => return Ok(None),
            Err(e) => return Err(e),
        };
    let (nvdm_type, rpc, payload) =
        unpack_message_620(&scratch[..length], false).map_err(|_| NvStatus::INVALID_DATA)?;
    let payload_len = payload.len();
    if let Some(next_phase) = indices.phase.advance(rpc.function) {
        indices.phase = next_phase;
    }
    Ok(Some((nvdm_type, rpc, payload_len)))
}

/// Fragmented R620 RPC transmit using `CONTINUATION_RECORD` (`0x47`).
#[allow(clippy::too_many_arguments)]
pub fn send_rpc_fragmented_620(
    io: &mut impl MmioAccess,
    indices: &mut RingIndices,
    queue_id: u32,
    cmdq_ring: &mut [u8],
    scratch: &mut [u8],
    function: u32,
    payload: &[u8],
    gfid: u32,
    max_rpc_bytes: usize,
) -> Result<(u32, u32), NvStatus> {
    let start_seq = indices.next_seq;
    let mut splitter = ContinuationSplitter::new(function, payload, start_seq, gfid, max_rpc_bytes)
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    let mut packets = 0u32;
    while let Some((hdr, chunk)) = splitter.next_chunk() {
        let _ = send_rpc_620(
            io,
            indices,
            queue_id,
            cmdq_ring,
            scratch,
            hdr.function,
            chunk,
            hdr.cpu_rm_gfid,
        )
        .map_err(crate::gpu::gsp_rpc::send_status)?;
        packets += 1;
    }
    Ok((start_seq, packets))
}

/// Reassembles a primary R620 RPC response + zero or more `CONTINUATION_RECORD` (`0x47`) records.
#[allow(clippy::too_many_arguments)]
pub fn recv_rpc_reassembled_620(
    io: &mut impl MmioAccess,
    indices: &mut RingIndices,
    queue_id: u32,
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
    expected_func: u32,
    start_seq: u32,
    out_payload: &mut [u8],
) -> Result<(NvStatus, usize), NvStatus> {
    let mut asm = ContinuationAssembler::new(expected_func, start_seq, out_payload.len());
    let pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
    while !asm.is_complete() {
        let Some((_, rpc, plen)) = recv_rpc_620(io, indices, queue_id, msgq_ring, scratch)? else {
            return Err(NvStatus(0x65)); // NV_ERR_TIMEOUT
        };
        // Consume unmatched frames without appending their
        // payload to this response (1401b26de..2753).
        if !asm.matches(&rpc) {
            continue;
        }
        if rpc.function == func::GSP_RM_CONTROL && plen == 0 && rpc.rpc_result == 0x51 {
            return Ok((NvStatus(0x51), 0));
        }
        asm.push(&rpc, &scratch[pstart..pstart + plen], out_payload)
            .map_err(|_| NvStatus::INVALID_DATA)?;
    }
    Ok((asm.result(), asm.received_bytes()))
}

/// Host abstraction driving both BAR0 MMIO and synchronized DMA command/message rings.
pub trait GspBootHost: MmioAccess {
    /// Called after each TX write to `NV_PGSP_QUEUE_HEAD_0` or FSP doorbell, allowing a live
    /// hardware host to wait/delay or a fake-GSP test harness to step its state machine.
    fn step_device(&mut self, cmdq_ring: &[u8], msgq_ring: &mut [u8]);

    /// Optional callback invoked whenever GSP-RM emits `GSP_RUN_CPU_SEQUENCER` (`0x1002`)
    /// during boot. Returns the number of sequencer commands executed.
    fn on_cpu_sequencer(&mut self, payload: &[u8]) -> Result<u32, NvStatus>
    where
        Self: Sized,
    {
        struct DefaultSeqHost<'a, H: MmioAccess> {
            inner: &'a mut H,
            saved: [u32; crate::gpu::gsp_sequencer::REG_SAVE_AREA_LEN],
        }
        impl<H: MmioAccess> MmioAccess for DefaultSeqHost<'_, H> {
            fn read32(&self, offset: u32) -> u32 {
                self.inner.read32(offset)
            }
            fn write32(&mut self, offset: u32, value: u32) {
                self.inner.write32(offset, value);
            }
        }
        impl<H: MmioAccess> crate::gpu::gsp_sequencer::SequencerHost for DefaultSeqHost<'_, H> {
            fn delay_us(&mut self, _us: u32) {}
            fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
                if (index as usize) >= self.saved.len() {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                self.saved[index as usize] = value;
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }
        let mut seq_host = DefaultSeqHost {
            inner: self,
            saved: [0; crate::gpu::gsp_sequencer::REG_SAVE_AREA_LEN],
        };
        crate::gpu::gsp_sequencer::execute_rpc_sequencer(&mut seq_host, payload)
    }
}

/// Configuration for the `GB202` (RTX 5090) FSP Chain-of-Trust -> WPR2 -> R620 GSP-RM boot pipeline.
#[derive(Clone, Copy, Debug)]
pub struct Gb202BootConfig {
    pub boot_id: BootId,
    pub fb_size: u64,
    pub bootloader: wpr::Bootloader,
    pub bootloader_dma: u64,
    pub wpr: wpr::WprConfig,
    pub sysmem_flush_dma: u64,
    pub fmc_dma: u64,
    pub fmc_args_dma: u64,
    pub wpr_meta_dma: u64,
    pub libos_args_dma: u64,
    pub radix3_elf_dma: u64,
    pub signature_dma: u64,
    pub crash_report_dma: u64,
    pub ring_pages: u32,
    pub max_poll_iters: u32,
    pub confidential_compute: bool,
    pub sys_info: GspSystemInfo,
    pub unlock_cfg: GspUnlockRegistryConfig,
}

/// Outcome of a completed `GB202` FSP CoT -> GSP-RM boot sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gb202BootOutcome {
    pub radix3: GspRadix3Layout,
    pub wpr_meta: GspFwWprMeta,
    pub fmc_args: [u8; FMC_ARGS_R620_BYTES],
    pub indices: RingIndices,
    pub static_info: GspStaticConfigInfo,
    pub fsp_reply_task_id: u32,
}

/// Exercises the synthetic GB202 boot host with a legacy RPC peer:
/// `ELF64 parse + Radix3 + WPR2 -> FSP CoT -> GSP release -> GSP_SET_SYSTEM_INFO ->`
/// `SET_REGISTRY (unlocks) -> GSP_INIT_DONE -> GET_GSP_STATIC_INFO -> GSP_INIT_POST_OBJGPU -> Ready`.
#[allow(clippy::too_many_arguments)]
pub fn boot_gb202_fsp_and_gsp_rm<H: GspBootHost>(
    host: &mut H,
    fw_bytes: &[u8],
    fmc: &Fmc<'_>,
    cfg: &Gb202BootConfig,
    cmdq_ring: &mut [u8],
    msgq_ring: &mut [u8],
    scratch: &mut [u8],
) -> Result<Gb202BootOutcome, NvStatus> {
    if cfg.boot_id.arch_family() != Some(ArchFamily::Blackwell2) {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    if cfg.ring_pages == 0 || scratch.len() < MSG_PAGE_BYTES {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    // 1. Parse GSP ELF64 container and compute Radix3 + WPR2 metadata.
    let img = GspElfImage::parse(fw_bytes, ArchFamily::Blackwell2, cfg.confidential_compute)
        .map_err(|_| NvStatus::INVALID_DATA)?;
    let radix3 =
        GspRadix3Layout::compute(img.fw_image.len() as u64).ok_or(NvStatus::INVALID_DATA)?;
    let mut wpr_meta = GspFwWprMeta::zeroed();
    let mut policy = cfg.wpr;
    policy.populate(
        &mut wpr_meta,
        true,
        Some(cfg.bootloader),
        img.fw_image.len() as u64,
        &mut wpr::MappedSources {
            bootloader: cfg.bootloader_dma,
            radix3: cfg.radix3_elf_dma,
            signature: (cfg.signature_dma != 0)
                .then_some((cfg.signature_dma, img.signature.len() as u64)),
            framebuffer_bytes: || cfg.fb_size,
            crash_report: (cfg.crash_report_dma != 0).then_some((cfg.crash_report_dma, 0x1000)),
        },
    )?;

    // 2. Program FBHUB sysmem flush & verify FSP boot complete, then submit FSP CoT packet.
    fsp::program_sysmem_flush(host, cfg.sysmem_flush_dma);
    if !fsp::boot_complete(host)? || !fsp::can_send(host)? {
        return Err(NvStatus::STATE_IN_USE);
    }

    let mut fmc_args_buf = [0u8; FMC_ARGS_R620_BYTES];
    fsp::write_fmc_args_r620(&mut fmc_args_buf, cfg.wpr_meta_dma, cfg.libos_args_dma)
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    let frts_off = fsp::frts_offset_from_fb_end(GB20X_PMU_RESERVED);
    fsp::write_cot_packet(
        &mut scratch[..COT_PACKET_BYTES],
        fmc,
        cfg.fmc_dma,
        cfg.fmc_args_dma,
        frts_off,
    )
    .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    fsp::send(host, &scratch[..COT_PACKET_BYTES])?;
    host.step_device(cmdq_ring, msgq_ring);

    // 3. Poll FSP response and confirm GSP RISC-V core release.
    let mut fsp_reply = None;
    for _ in 0..cfg.max_poll_iters.max(1) {
        if let Some(reply) = fsp::take_reply(host)? {
            fsp_reply = Some(reply);
            break;
        }
        host.step_device(cmdq_ring, msgq_ring);
    }
    let reply = fsp_reply.ok_or(NvStatus(0x65))?;
    if reply.error != 0 || !fsp::gsp_released(host)? {
        return Err(NvStatus::INVALID_DATA);
    }

    // 4. Reset GSP queue pointers and send GSP_SET_SYSTEM_INFO + SET_REGISTRY (with unlocks).
    // Reuse `scratch` split (1024B payload staging + 3072B MCTP packet staging) to stay stack-light.
    let mut indices = RingIndices::new(cfg.ring_pages);
    host.write32(NV_PGSP_QUEUE_HEAD_0, 0);
    host.write32(NV_PGSP_MSGQ_TAIL_0, 0);

    {
        let (wire_slot, pkt_slot) = scratch.split_at_mut(1024);
        cfg.sys_info
            .encode(&mut wire_slot[..GSP_SET_SYSTEM_INFO_BYTES])
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        send_rpc_620(
            host,
            &mut indices,
            PRIMARY_QUEUE_ID,
            cmdq_ring,
            pkt_slot,
            func::GSP_SET_SYSTEM_INFO,
            &wire_slot[..GSP_SET_SYSTEM_INFO_BYTES],
            0,
        )?;
    }
    host.step_device(cmdq_ring, msgq_ring);

    {
        let (wire_slot, pkt_slot) = scratch.split_at_mut(1024);
        let reg_len = pack_unlock_registry(cfg.unlock_cfg, &mut wire_slot[..512])
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        send_rpc_620(
            host,
            &mut indices,
            PRIMARY_QUEUE_ID,
            cmdq_ring,
            pkt_slot,
            func::SET_REGISTRY,
            &wire_slot[..reg_len],
            0,
        )?;
    }
    host.step_device(cmdq_ring, msgq_ring);

    // 5. Wait for GSP_INIT_DONE (`0x1001`) event, executing any `GSP_RUN_CPU_SEQUENCER` (`0x1002`).
    let seq_pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
    let mut init_done = false;
    for _ in 0..cfg.max_poll_iters.max(1) {
        if let Some((_, rpc, plen)) =
            recv_rpc_620(host, &mut indices, PRIMARY_QUEUE_ID, msgq_ring, scratch)?
        {
            if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                let _ = host.on_cpu_sequencer(&scratch[seq_pstart..seq_pstart + plen])?;
            } else if rpc.function == event::GSP_INIT_DONE {
                if rpc.rpc_result != 0 {
                    return Err(NvStatus(rpc.rpc_result));
                }
                init_done = true;
                break;
            }
        }
        host.step_device(cmdq_ring, msgq_ring);
    }
    if !init_done || indices.phase != BootPhase::InitDoneReceived {
        return Err(NvStatus(0x65));
    }

    // 6. Send GET_GSP_STATIC_INFO (`0x41`) and decode `GspStaticConfigInfo` reply.
    send_rpc_620(
        host,
        &mut indices,
        PRIMARY_QUEUE_ID,
        cmdq_ring,
        scratch,
        func::GET_GSP_STATIC_INFO,
        &[],
        0,
    )?;
    host.step_device(cmdq_ring, msgq_ring);

    let pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
    let mut static_info = None;
    for _ in 0..cfg.max_poll_iters.max(1) {
        if let Some((_, rpc, plen)) =
            recv_rpc_620(host, &mut indices, PRIMARY_QUEUE_ID, msgq_ring, scratch)?
        {
            if rpc.function == func::GET_GSP_STATIC_INFO {
                if rpc.rpc_result != 0 {
                    return Err(NvStatus(rpc.rpc_result));
                }
                static_info = Some(
                    GspStaticConfigInfo::decode(&scratch[pstart..pstart + plen])
                        .map_err(|_| NvStatus::INVALID_DATA)?,
                );
                break;
            }
        }
        host.step_device(cmdq_ring, msgq_ring);
    }
    let static_info = static_info.ok_or(NvStatus(0x65))?;

    // 7. Send GSP_INIT_POST_OBJGPU (`0x4a`) and confirm `BootPhase::Ready`.
    send_rpc_620(
        host,
        &mut indices,
        PRIMARY_QUEUE_ID,
        cmdq_ring,
        scratch,
        func::GSP_INIT_POST_OBJGPU,
        &[],
        0,
    )?;
    host.step_device(cmdq_ring, msgq_ring);

    let mut post_ok = false;
    for _ in 0..cfg.max_poll_iters.max(1) {
        if let Some((_, rpc, _)) =
            recv_rpc_620(host, &mut indices, PRIMARY_QUEUE_ID, msgq_ring, scratch)?
        {
            if rpc.function == func::GSP_INIT_POST_OBJGPU {
                if rpc.rpc_result != 0 {
                    return Err(NvStatus(rpc.rpc_result));
                }
                post_ok = true;
                break;
            }
        }
        host.step_device(cmdq_ring, msgq_ring);
    }
    if !post_ok || indices.phase != BootPhase::Ready {
        return Err(NvStatus(0x65));
    }

    Ok(Gb202BootOutcome {
        fmc_args: fmc_args_buf,
        radix3,
        wpr_meta,
        indices,
        static_info,
        fsp_reply_task_id: reply.task_id,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpu::fsp::{
        FSP_EMEMC, FSP_EMEMD, FSP_MSGQ_HEAD, FSP_MSGQ_TAIL, FSP_QUEUE_HEAD, FSP_QUEUE_TAIL,
        NV_PGSP_FALCON_HWCFG2, THERM_FSP_BOOT_COMPLETE,
    };
    use crate::gpu::gsp_boot::{page_run_bytes, PageRun};
    use crate::gpu::gsp_rpc::{
        mctp_create_nvdm_header, GSP_STATIC_CONFIG_INFO_BYTES, NV_PGSP_CMDQ_TAIL_0,
        NV_PGSP_QUEUE_TAIL_0,
    };
    use core::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn short_ring_does_not_publish_a_partial_message() {
        let mut ring = vec![0x42; 3 * MSG_PAGE_BYTES - 1];
        let mut out = vec![0xee; 2 * MSG_PAGE_BYTES];
        for (start, count) in [(1, 2), (0, 1), (2, 2)] {
            assert_eq!(
                read_ring_pages(&ring, 3, start, count, &mut out),
                Err(Error::BufferTooSmall)
            );
            assert!(out.iter().all(|&b| b == 0xee));
        }
        assert_eq!(
            write_ring_pages(&mut ring, 3, 0, &[1]),
            Err(Error::BufferTooSmall)
        );
        assert!(ring.iter().all(|&b| b == 0x42));
        ring.push(0x43);
        assert_eq!(read_ring_pages(&ring, 3, 2, 2, &mut out), Ok(out.len()));
        assert_eq!(out[MSG_PAGE_BYTES - 1], 0x43);
        assert_eq!(out[MSG_PAGE_BYTES], 0x42);
    }

    struct FakeGb202Device {
        regs: BTreeMap<u32, u32>,
        emem: Vec<u32>,
        emem_cursor: Cell<usize>,
        fsp_reply_words: [u32; 5],
        ring_pages: u32,
        gsp_cmdq_tail: u32,
        gsp_msgq_head: u32,
        saw_sys_info: bool,
        saw_registry: bool,
        sent_init_done: bool,
    }

    impl FakeGb202Device {
        fn new(ring_pages: u32) -> Self {
            let mut regs = BTreeMap::new();
            regs.insert(THERM_FSP_BOOT_COMPLETE, 0xff);
            regs.insert(FSP_QUEUE_HEAD, 0);
            regs.insert(FSP_QUEUE_TAIL, 0);
            regs.insert(FSP_MSGQ_HEAD, 0);
            regs.insert(FSP_MSGQ_TAIL, 0);
            regs.insert(NV_PGSP_FALCON_HWCFG2, 0xbadf_4100);
            regs.insert(NV_PGSP_CMDQ_TAIL_0, 0);
            regs.insert(NV_PGSP_QUEUE_TAIL_0, 0);
            Self {
                regs,
                emem: Vec::new(),
                emem_cursor: Cell::new(0),
                fsp_reply_words: [
                    0xc000_0000,
                    mctp_create_nvdm_header(0x15),
                    0x101,
                    0x14,
                    0, // FSP OK
                ],
                ring_pages,
                gsp_cmdq_tail: 0,
                gsp_msgq_head: 0,
                saw_sys_info: false,
                saw_registry: false,
                sent_init_done: false,
            }
        }

        fn push_msgq(&mut self, msgq_ring: &mut [u8], rpc: &RpcHeader, payload: &[u8]) {
            let mut scratch = vec![0u8; MSG_PAGE_BYTES * 2];
            let (total, _) =
                pack_message_620(&mut scratch, NVDM_TYPE_RM_RPC, rpc, payload, false, None)
                    .unwrap();
            let new_head = write_ring_pages(
                msgq_ring,
                self.ring_pages,
                self.gsp_msgq_head,
                &scratch[..total],
            )
            .unwrap();
            self.gsp_msgq_head = new_head;
            self.regs.insert(NV_PGSP_QUEUE_TAIL_0, new_head);
        }
    }

    impl MmioAccess for FakeGb202Device {
        fn read32(&self, offset: u32) -> u32 {
            if offset == FSP_EMEMD {
                let idx = self.emem_cursor.get();
                self.emem_cursor.set((idx + 1).min(4));
                return self.fsp_reply_words[idx.min(4)];
            }
            *self.regs.get(&offset).unwrap_or(&0)
        }

        fn write32(&mut self, offset: u32, value: u32) {
            if offset == FSP_EMEMC {
                self.emem_cursor.set(0);
                if (value & (1 << 24)) != 0 {
                    self.emem.clear();
                }
                return;
            }
            if offset == FSP_EMEMD {
                self.emem.push(value);
                return;
            }
            self.regs.insert(offset, value);
            if offset == FSP_QUEUE_HEAD && !self.emem.is_empty() {
                // Simulate FSP accepting CoT packet, replying on MSGQ, and releasing GSP RISC-V.
                self.regs.insert(FSP_MSGQ_HEAD, 0);
                self.regs.insert(FSP_MSGQ_TAIL, 16);
                self.regs.insert(NV_PGSP_FALCON_HWCFG2, 0x0001_0001);
            }
        }
    }

    impl GspBootHost for FakeGb202Device {
        fn step_device(&mut self, cmdq_ring: &[u8], msgq_ring: &mut [u8]) {
            // Advance EMEM read cursor on each poll if needed; process any pending cmdq RPCs.
            let cpu_head = *self.regs.get(&NV_PGSP_QUEUE_HEAD_0).unwrap_or(&0);
            let mut rx_buf = vec![0u8; MSG_PAGE_BYTES * 2];
            while self.gsp_cmdq_tail != cpu_head {
                read_ring_pages(
                    cmdq_ring,
                    self.ring_pages,
                    self.gsp_cmdq_tail,
                    1,
                    &mut rx_buf,
                )
                .unwrap();
                let mctp_sz =
                    u32::from_le_bytes([rx_buf[4], rx_buf[5], rx_buf[6], rx_buf[7]]) as usize;
                let elems = mctp_sz.div_ceil(MSG_PAGE_BYTES) as u32;
                if elems > 1 {
                    read_ring_pages(
                        cmdq_ring,
                        self.ring_pages,
                        self.gsp_cmdq_tail,
                        elems,
                        &mut rx_buf,
                    )
                    .unwrap();
                }
                let (_, rpc, _payload) =
                    unpack_message_620(&rx_buf[..(elems as usize) * MSG_PAGE_BYTES], false)
                        .unwrap();
                self.gsp_cmdq_tail = self.gsp_cmdq_tail.wrapping_add(elems);
                self.regs.insert(NV_PGSP_CMDQ_TAIL_0, self.gsp_cmdq_tail);

                match rpc.function {
                    func::GSP_SET_SYSTEM_INFO => self.saw_sys_info = true,
                    func::SET_REGISTRY => {
                        self.saw_registry = true;
                        if self.saw_sys_info && !self.sent_init_done {
                            self.sent_init_done = true;
                            let mut evt = RpcHeader::request(event::GSP_INIT_DONE, 0, 0, 0);
                            evt.rpc_result = 0;
                            self.push_msgq(msgq_ring, &evt, &[]);
                        }
                    }
                    func::GET_GSP_STATIC_INFO => {
                        let mut name = [0u8; 64];
                        let s = b"NVIDIA GeForce RTX 5090";
                        name[..s.len()].copy_from_slice(s);
                        let info = GspStaticConfigInfo {
                            fb_length: 32u64 << 30,
                            bar1_pde_base: 0x7_f000_0000,
                            bar2_pde_base: 0x7_f800_0000,
                            vmmu_segment_size: 0x1000_0000,
                            internal_client: 0xc1d0_0001,
                            internal_device: 0x0001_0001,
                            internal_subdevice: 0x0002_0001,
                            sm_count: 170,
                            gpu_name: name,
                        };
                        let mut wire = [0u8; GSP_STATIC_CONFIG_INFO_BYTES];
                        info.encode(&mut wire).unwrap();
                        let mut rsp = RpcHeader::request(
                            func::GET_GSP_STATIC_INFO,
                            wire.len() as u32,
                            rpc.sequence,
                            0,
                        );
                        rsp.rpc_result = 0;
                        self.push_msgq(msgq_ring, &rsp, &wire);
                    }
                    func::GSP_INIT_POST_OBJGPU => {
                        let mut rsp =
                            RpcHeader::request(func::GSP_INIT_POST_OBJGPU, 0, rpc.sequence, 0);
                        rsp.rpc_result = 0;
                        self.push_msgq(msgq_ring, &rsp, &[]);
                    }
                    _ => {}
                }
            }
        }
    }

    fn build_synthetic_gb202_elf() -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut add = |s: &[u8]| -> u32 {
            let off = strtab.len() as u32;
            strtab.extend_from_slice(s);
            strtab.push(0);
            off
        };
        let n_img = add(b".fwimage");
        let n_ver = add(b".fwversion");
        let n_sig = add(b".fwsignature_gb20x");
        let n_str = add(b".shstrtab");

        let img_data = vec![0x5Au8; 0x3000];
        let ver_data = b"620.85.01\0";
        let sig_data = vec![0xA5u8; 0x1000];

        let mut blob = vec![0u8; 64];
        blob[0..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1]);
        let mut push_sec = |d: &[u8]| -> (u64, u64) {
            let o = blob.len() as u64;
            blob.extend_from_slice(d);
            (o, d.len() as u64)
        };
        let (io, isz) = push_sec(&img_data);
        let (vo, vsz) = push_sec(ver_data);
        let (so, ssz) = push_sec(&sig_data);
        let (sto, stsz) = push_sec(&strtab);

        let shoff = blob.len() as u64;
        blob[40..48].copy_from_slice(&shoff.to_le_bytes());
        blob[58..60].copy_from_slice(&64u16.to_le_bytes());
        blob[60..62].copy_from_slice(&5u16.to_le_bytes());
        blob[62..64].copy_from_slice(&4u16.to_le_bytes());

        let write_sh = |dst: &mut Vec<u8>, name: u32, off: u64, sz: u64| {
            let mut h = [0u8; 64];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[24..32].copy_from_slice(&off.to_le_bytes());
            h[32..40].copy_from_slice(&sz.to_le_bytes());
            dst.extend_from_slice(&h);
        };
        write_sh(&mut blob, 0, 0, 0);
        write_sh(&mut blob, n_img, io, isz);
        write_sh(&mut blob, n_ver, vo, vsz);
        write_sh(&mut blob, n_sig, so, ssz);
        write_sh(&mut blob, n_str, sto, stsz);
        blob
    }

    #[test]
    fn continuation_record_0x47_fragments_and_reassembles_over_r620_ring() {
        let mut dev = FakeGb202Device::new(16);
        let mut cmdq = vec![0u8; 16 * MSG_PAGE_BYTES];
        let mut msgq = vec![0u8; 16 * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_PAGE_BYTES * 2];
        let mut tx_idx = RingIndices::new(16);

        let big_payload: Vec<u8> = (0..500u32).map(|i| (i & 0xff) as u8).collect();
        let (start_seq, packets) = send_rpc_fragmented_620(
            &mut dev,
            &mut tx_idx,
            PRIMARY_QUEUE_ID,
            &mut cmdq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            &big_payload,
            0,
            200, // forces 1 primary + continuation packets
        )
        .unwrap();
        assert_eq!(start_seq, 0);
        assert_eq!(packets, 3);

        // Mirror TX ring into RX ring as a response stream to test ContinuationAssembler.
        let mut rx_idx = RingIndices::new(16);
        let mut pos = 0u32;
        for p in 0..packets {
            read_ring_pages(&cmdq, 16, pos, 1, &mut scratch).unwrap();
            let (_, mut rpc, body) = unpack_message_620(&scratch[..MSG_PAGE_BYTES], false).unwrap();
            if p == 0 {
                assert_eq!(rpc.function, func::GSP_RM_CONTROL);
            } else {
                assert_eq!(rpc.function, func::CONTINUATION_RECORD);
            }
            rpc.rpc_result = 0;
            let body_copy = body.to_vec();
            dev.push_msgq(&mut msgq, &rpc, &body_copy);
            pos = pos.wrapping_add(1);
        }

        let mut reassembled = vec![0u8; big_payload.len()];
        let (status, got_len) = recv_rpc_reassembled_620(
            &mut dev,
            &mut rx_idx,
            PRIMARY_QUEUE_ID,
            &mut msgq,
            &mut scratch,
            func::GSP_RM_CONTROL,
            start_seq,
            &mut reassembled,
        )
        .unwrap();
        assert_eq!(status, NvStatus::OK);
        assert_eq!(got_len, big_payload.len());
        assert_eq!(reassembled, big_payload);
    }

    #[test]
    fn gb202_end_to_end_fsp_cot_to_gsp_rm_ready_boot_pipeline() {
        let fmc = Fmc {
            image: &[0x90; 64],
            hash: &[0x11; 48],
            public_key: &[0x22; 97],
            signature: &[0x33; 96],
        };
        let cfg = Gb202BootConfig {
            boot_id: BootId::decode(0, (0x1b2 << 20) | (0xa << 16) | (0x1 << 12)),
            fb_size: 32u64 << 30,
            bootloader: wpr::Bootloader {
                bytes: 0x47009,
                code: 0x200,
                data: 0x1400,
                manifest: 0x80,
            },
            bootloader_dma: 0x1_0060_0000,
            wpr: wpr::WprConfig::default(),
            sysmem_flush_dma: 0x1_0000_0000,
            fmc_dma: 0x1_0010_0000,
            fmc_args_dma: 0x1_0020_0000,
            wpr_meta_dma: 0x1_0030_0000,
            libos_args_dma: 0x1_0040_0000,
            radix3_elf_dma: 0x1_0100_0000,
            signature_dma: 0x1_0400_0000,
            crash_report_dma: 0x1_0401_0000,
            ring_pages: 16,
            max_poll_iters: 16,
            confidential_compute: false,
            sys_info: GspSystemInfo {
                gpu_phys_addr: 0xf600_0000,
                gpu_phys_fb_addr: 0x10_0000_0000,
                pci_vendor_device_id: (0x2b85 << 16) | 0x10de,
                is_passthru: true,
                ..GspSystemInfo::default()
            },
            unlock_cfg: GspUnlockRegistryConfig::default(),
        };

        // Run 1: synthetic GB202 ELF + radix3 page-table build check
        let synth_fw = build_synthetic_gb202_elf();
        let mut dev = FakeGb202Device::new(16);
        let mut cmdq = vec![0u8; 16 * MSG_PAGE_BYTES];
        let mut msgq = vec![0u8; 16 * MSG_PAGE_BYTES];
        let mut scratch = vec![0u8; MSG_PAGE_BYTES * 2];

        let outcome = boot_gb202_fsp_and_gsp_rm(
            &mut dev,
            &synth_fw,
            &fmc,
            &cfg,
            &mut cmdq,
            &mut msgq,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(outcome.indices.phase, BootPhase::Ready);
        assert_eq!(&outcome.fmc_args[..6], b"FMC \x00\x01");
        assert_eq!(outcome.fmc_args[0x40], 1);
        assert_eq!(outcome.fmc_args[0x80], 2);
        assert_eq!(
            &outcome.fmc_args[0x48..0x50],
            &cfg.wpr_meta_dma.to_le_bytes()
        );
        assert_eq!(
            &outcome.fmc_args[0x88..0x90],
            &cfg.libos_args_dma.to_le_bytes()
        );
        assert_eq!(outcome.wpr_meta.gsp_fw_heap_size, 50 << 20);
        assert_eq!(outcome.wpr_meta.non_wpr_heap_size, 0x0135_0000);
        assert_eq!(outcome.wpr_meta.size_of_bootloader, 0x47009);
        assert_eq!(
            outcome.wpr_meta.sysmem_addr_of_bootloader,
            cfg.bootloader_dma
        );
        assert_eq!(outcome.static_info.fb_length, 32u64 << 30);
        assert_eq!(outcome.static_info.sm_count, 170);
        assert_eq!(outcome.fsp_reply_task_id, 0x101);

        // Verify radix3 page table builder produces valid L0/L1/L2 PTEs
        let mut pt = vec![0u8; outcome.radix3.pt_bytes as usize];
        let data_run = PageRun::new(0x1_0200_0000, outcome.radix3.num_pages * 0x1000);
        assert_eq!(
            page_run_bytes(&[data_run]),
            outcome.radix3.num_pages * 0x1000
        );
        outcome
            .radix3
            .build_page_tables(&mut pt, cfg.radix3_elf_dma, &[data_run])
            .unwrap();
        let l0_entry = u64::from_le_bytes(pt[0..8].try_into().unwrap());
        assert_eq!(l0_entry, cfg.radix3_elf_dma + outcome.radix3.lvl1_offset());
        let l2_entry0_off = outcome.radix3.lvl2_offset() as usize;
        let l2_entry0 =
            u64::from_le_bytes(pt[l2_entry0_off..l2_entry0_off + 8].try_into().unwrap());
        assert_eq!(l2_entry0, 0x1_0200_0000);

        // Run 2: real external 621.47 gsp_ga10x.bin when present on the dev machine
        let real_path =
            Path::new(r"C:\Users\Eric\nvdriver-ref\621.47\Display.Driver\gsp_ga10x.bin");
        if real_path.is_file() {
            let real_fw = std::fs::read(real_path).unwrap();
            let mut dev2 = FakeGb202Device::new(16);
            let mut cmdq2 = vec![0u8; 16 * MSG_PAGE_BYTES];
            let mut msgq2 = vec![0u8; 16 * MSG_PAGE_BYTES];
            let outcome2 = boot_gb202_fsp_and_gsp_rm(
                &mut dev2,
                &real_fw,
                &fmc,
                &cfg,
                &mut cmdq2,
                &mut msgq2,
                &mut scratch,
            )
            .unwrap();
            assert_eq!(outcome2.indices.phase, BootPhase::Ready);
            assert!(outcome2.radix3.num_pages > 4096); // > 16 MiB real 621.47 .fwimage
            assert_eq!(outcome2.radix3.lvl0_pages, 1);
            assert_eq!(outcome2.wpr_meta.size_of_signature, 0x1000);
        }
    }
}
