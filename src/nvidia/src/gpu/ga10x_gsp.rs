//! Pure `#![no_std]` GA10x/TU10x/AD10x/GB20x GSP-RM boot layout helpers:
//! BAR1 identity extent, GR main-context sizing, VBIOS FWSEC locator, and LIBOS2/3 args.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/ga10x_gsp.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::chip_arch::ArchFamily;
use crate::gpu::gsp_boot::{
    GspFirmwareChipFamily, LibosMemoryRegionInitArgument, LibosMemoryRegionKind,
    LibosMemoryRegionLoc,
};

pub const GSP_PAGE: u64 = 0x1000;
/// Span covered by one BAR1 PD0 page: 256 PTEs of 2 MiB = 512 MiB.
pub const BAR1_PD0_SPAN: u64 = 512 << 20;
/// Standard LibOS3 log ring size (64 KiB: first u64 put pointer + PTE array).
pub const LIBOS_LOG_BYTES: u64 = 0x1_0000;
/// `sizeof(msgqTxHeader)` (`0x20` bytes, followed immediately by `msgqRxHeader`).
pub const MSGQ_TX_HEADER_BYTES: u64 = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    Truncated,
    BadMagic,
    Unsupported,
    NotFound,
    BadLayout,
}

pub const fn is_turing(family: ArchFamily) -> bool {
    matches!(family, ArchFamily::Turing)
}

/// Returns `true` for GSP firmware families that boot through Turing-style falcons and LibOS2
/// (`Tu10x`, `Tu11x`, `Ga100`).
pub const fn uses_tu_falcons(family: GspFirmwareChipFamily) -> bool {
    matches!(
        family,
        GspFirmwareChipFamily::Tu10x | GspFirmwareChipFamily::Tu11x | GspFirmwareChipFamily::Ga100
    )
}

pub const fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

pub const fn align_down(v: u64, a: u64) -> u64 {
    v & !(a - 1)
}

/// Computes the 1:1 BAR1 video-memory identity window `(bytes, pd0_pages)` capped at 512 GiB.
pub const fn bar1_identity_extent(bar1_size: u64, fb_length: u64) -> Option<(u64, usize)> {
    let fb = align_up(fb_length, BAR1_PD0_SPAN);
    let len = if bar1_size < fb { bar1_size } else { fb };
    if len == 0 || len > (512 << 30) {
        return None;
    }
    Some((len, len.div_ceil(BAR1_PD0_SPAN) as usize))
}

/// Computes the main GR context buffer size (`kgraphicsGetMainCtxBufferSize_IMPL`).
pub const fn main_ctx_buffer_size(base_size: u32, max_subctx: u32, per_subctx_header: bool) -> u64 {
    let base = base_size as u64;
    if per_subctx_header {
        align_up(base, GSP_PAGE) + ((max_subctx as u64) << 12)
    } else {
        base
    }
}

/// Packed `LIBOS_MEMORY_REGION_INIT_ARGUMENTS` table (up to 12 entries covering R620's 10 regions:
/// `LOGINIT`, `LOGINTR`, `LOGRM`, `LOGMNOC`, `LOGDBG`, `LOGROOT`, `LOGRMON`, `LOGKRNL`, `RMARGS`,
/// `OOMRPT`) matching live `621.01` GSP-RM LibOS3 handoff layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosInitArgsTable {
    pub count: usize,
    pub entries: [LibosMemoryRegionInitArgument; 12],
}

impl LibosInitArgsTable {
    pub const fn empty() -> Self {
        let z = LibosMemoryRegionInitArgument {
            id8: 0,
            pa: 0,
            size: 0,
            kind: 0,
            loc: 0,
            reserved: [0; 6],
        };
        Self {
            count: 0,
            entries: [z; 12],
        }
    }

    pub fn push(
        &mut self,
        entry: LibosMemoryRegionInitArgument,
    ) -> core::result::Result<(), LayoutError> {
        if self.count >= self.entries.len() {
            return Err(LayoutError::BadLayout);
        }
        self.entries[self.count] = entry;
        self.count += 1;
        Ok(())
    }

    /// Serializes all populated `LibosMemoryRegionInitArgument` entries (`32` bytes each) into `out`.
    pub fn write_le_bytes(&self, out: &mut [u8]) -> core::result::Result<usize, LayoutError> {
        let total = self.count * 32;
        if out.len() < total {
            return Err(LayoutError::Truncated);
        }
        for (i, e) in self.entries.iter().enumerate().take(self.count) {
            let base = i * 32;
            out[base..base + 8].copy_from_slice(&e.id8.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&e.pa.to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&e.size.to_le_bytes());
            out[base + 24] = e.kind;
            out[base + 25] = e.loc;
            out[base + 26..base + 32].copy_from_slice(&e.reserved);
        }
        Ok(total)
    }
}

/// Builds the canonical `LOGINIT` / `LOGINTR` / `LOGRM` / `CMDQ` / `MSGQ` LibOS3 init-args table.
pub fn build_libos3_args(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    cmdq_pa: u64,
    msgq_pa: u64,
    queue_size: u64,
) -> LibosInitArgsTable {
    let mut table = LibosInitArgsTable::empty();
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINIT\0",
        log_init_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINTR\0",
        log_intr_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGRM\0\0\0",
        log_rm_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"CMDQ\0\0\0\0",
        cmdq_pa,
        queue_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"MSGQ\0\0\0\0",
        msgq_pa,
        queue_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    table
}

/// Builds the canonical `LOGINIT` / `LOGINTR` / `LOGRM` / `RMARGS` LibOS3 init-args table
/// matching `kgspSetupLibosInitArgs` (`nvdriver/src/nvidia/kernel/ga10x_gsp.rs`).
pub fn build_libos3_rmargs(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    rmargs_pa: u64,
) -> LibosInitArgsTable {
    build_libos3_rmargs_r620(
        log_init_pa,
        log_intr_pa,
        log_rm_pa,
        log_size,
        rmargs_pa,
        0,
        0,
    )
}

/// Builds the R620 (`621.01` `0x1401ba110`) LibOS3 init-args table with optional `OOMRPT`
/// (`0x4000` bytes) region after `RMARGS`.
pub fn build_libos3_rmargs_r620(
    log_init_pa: u64,
    log_intr_pa: u64,
    log_rm_pa: u64,
    log_size: u64,
    rmargs_pa: u64,
    oom_report_pa: u64,
    oom_report_size: u64,
) -> LibosInitArgsTable {
    let mut table = LibosInitArgsTable::empty();
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINIT\0",
        log_init_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGINTR\0",
        log_intr_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"LOGRM\0\0\0",
        log_rm_pa,
        log_size,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    let _ = table.push(LibosMemoryRegionInitArgument::new(
        *b"RMARGS\0\0",
        rmargs_pa,
        GSP_PAGE,
        LibosMemoryRegionKind::Contiguous,
        LibosMemoryRegionLoc::Sysmem,
    ));
    if oom_report_pa != 0 && oom_report_size != 0 {
        let _ = table.push(LibosMemoryRegionInitArgument::new(
            *b"OOMRPT\0\0",
            oom_report_pa,
            oom_report_size,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        ));
    }
    table
}

/// Full 10-region R620 (`621.01`) LibOS3 init-args physical addresses verified live on RTX 5090 `[H]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosR620InitArgs {
    pub log_init_pa: u64,
    pub log_intr_pa: u64,
    pub log_rm_pa: u64,
    pub log_mnoc_pa: u64,
    pub log_dbg_pa: u64,
    pub log_root_pa: u64,
    pub log_rmon_pa: u64,
    pub log_krnl_pa: u64,
    pub rmargs_pa: u64,
    pub oom_report_pa: u64,
    pub log_size: u64,
    pub small_log_size: u64,
    pub oom_report_size: u64,
}

/// Writes the exact 10-entry (`0x140`-byte) R620 (`621.01`) `LibosInitArgs` table directly into
/// `out` without staging a large table on the kernel stack.
pub fn write_libos3_rmargs_r620_full(
    out: &mut [u8],
    a: &LibosR620InitArgs,
) -> core::result::Result<usize, LayoutError> {
    let entries: [([u8; 8], u64, u64); 10] = [
        (*b"LOGINIT\0", a.log_init_pa, a.log_size),
        (*b"LOGINTR\0", a.log_intr_pa, a.log_size),
        (*b"LOGRM\0\0\0", a.log_rm_pa, a.log_size),
        (*b"LOGMNOC\0", a.log_mnoc_pa, a.log_size),
        (*b"LOGDBG\0\0", a.log_dbg_pa, a.log_size),
        (*b"LOGROOT\0", a.log_root_pa, a.small_log_size),
        (*b"LOGRMON\0", a.log_rmon_pa, a.small_log_size),
        (*b"LOGKRNL\0", a.log_krnl_pa, a.log_size),
        (*b"RMARGS\0\0", a.rmargs_pa, GSP_PAGE),
        (*b"OOMRPT\0\0", a.oom_report_pa, a.oom_report_size),
    ];
    let total = entries.len() * 32;
    if out.len() < total {
        return Err(LayoutError::Truncated);
    }
    for (i, &(tag, pa, size)) in entries.iter().enumerate() {
        let e = LibosMemoryRegionInitArgument::new(
            tag,
            pa,
            size,
            LibosMemoryRegionKind::Contiguous,
            LibosMemoryRegionLoc::Sysmem,
        );
        let base = i * 32;
        out[base..base + 8].copy_from_slice(&e.id8.to_le_bytes());
        out[base + 8..base + 16].copy_from_slice(&e.pa.to_le_bytes());
        out[base + 16..base + 24].copy_from_slice(&e.size.to_le_bytes());
        out[base + 24] = e.kind;
        out[base + 25] = e.loc;
        out[base + 26..base + 32].copy_from_slice(&e.reserved);
    }
    Ok(total)
}

/// Populates a LibOS3 log buffer header: first u64 is the put pointer (0), followed by the
/// 4 KiB page physical addresses of the log buffer itself (`write_log_ptes`).
pub fn write_log_ptes(buf: &mut [u8], dma: u64, len: u64) -> core::result::Result<(), LayoutError> {
    let pages = len / GSP_PAGE;
    let needed = (8 + pages * 8) as usize;
    if buf.len() < needed || (dma & 0xfff) != 0 {
        return Err(LayoutError::Truncated);
    }
    buf[0..8].copy_from_slice(&0u64.to_le_bytes());
    for i in 0..pages {
        let off = (8 + i * 8) as usize;
        buf[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
    }
    Ok(())
}

/// Inputs to 621.01 1406482A0. Encrypted layout selection only describes
/// the wire format. It cannot enable protected traffic by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct R620QueueConfig {
    pub enlarged: bool,
    pub status_kib: Option<u32>,
    pub encrypted: bool,
}

impl R620QueueConfig {
    /// Preserve the 32-bit shift, clamp, then rounding, including a possible
    /// wrap to zero. The RX connector rejects a queue smaller than one element.
    pub const fn status_bytes(self) -> u32 {
        match self.status_kib {
            None => 0x8_0000,
            Some(kib) => {
                let bytes = kib << 10;
                let bounded = if bytes < 0x1_0000 { 0x1_0000 } else { bytes };
                bounded.wrapping_add(0xfff) & !0xfff
            }
        }
    }
}

/// Shared-memory layout of the GSP page table, command and status queues.
/// TX and RX have independent byte capacities and independent cursor moduli.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queues {
    pub ptes: u64,
    pub ptes_bytes: u64,
    pub cmdq: u64,
    pub msgq: u64,
    pub cmdq_bytes: u64,
    pub msgq_bytes: u64,
    pub command_count: u32,
    pub message_count: u32,
    pub message_offset: u32,
    pub encrypted: bool,
}

impl Queues {
    /// Symmetric geometry for the legacy protocol.
    pub const fn new(queue_bytes: u64) -> Self {
        Self::layout(queue_bytes, queue_bytes, false)
    }

    pub const fn r620(config: R620QueueConfig) -> Self {
        Self::layout(
            if config.enlarged { 0x18_0000 } else { 0x4_0000 },
            config.status_bytes() as u64,
            config.encrypted,
        )
    }

    const fn layout(cmdq_bytes: u64, msgq_bytes: u64, encrypted: bool) -> Self {
        let pages = (cmdq_bytes + msgq_bytes) / GSP_PAGE;
        // 14064841B counts entries using data pages. Table storage is then
        // rounded separately. At 512 data pages there are 513 entries but
        // 514 allocated pages. Do not invent an extra firmware-visible PTE.
        let ptes = pages + (pages * 8).div_ceil(GSP_PAGE);
        let ptes_bytes = align_up(ptes * 8, GSP_PAGE);
        Self {
            ptes,
            ptes_bytes,
            cmdq: ptes_bytes,
            msgq: ptes_bytes + cmdq_bytes,
            cmdq_bytes,
            msgq_bytes,
            command_count: (cmdq_bytes.saturating_sub(GSP_PAGE) / GSP_PAGE) as u32,
            message_count: (msgq_bytes.saturating_sub(GSP_PAGE) / GSP_PAGE) as u32,
            message_offset: GSP_PAGE as u32,
            encrypted,
        }
    }

    pub const fn total_bytes(&self) -> u64 {
        self.msgq + self.msgq_bytes
    }

    pub const fn frame_header_bytes(&self) -> u32 {
        if self.encrypted {
            0x28
        } else {
            0x18
        }
    }

    /// R620 fields at W+30..4F and W+0, serialized at RMARGS+30.
    pub const fn r620_parameters(&self) -> [u32; 6] {
        [
            self.frame_header_bytes(),
            GSP_PAGE as u32,
            0x1_0000,
            4,
            12,
            self.ptes as u32,
        ]
    }

    /// CPU command-queue write pointer offset inside `shm`.
    pub const fn cmdq_write_ptr(&self) -> u64 {
        self.cmdq + 0x10
    }

    /// GSP command-queue read pointer offset inside `shm` (in status queue's `msgqRxHeader`).
    pub const fn cmdq_read_ptr(&self) -> u64 {
        self.msgq + MSGQ_TX_HEADER_BYTES
    }

    /// GSP status-queue write pointer offset inside `shm`.
    pub const fn msgq_write_ptr(&self) -> u64 {
        self.msgq + 0x10
    }

    /// CPU status-queue read pointer offset inside `shm` (in command queue's `msgqRxHeader`).
    pub const fn msgq_read_ptr(&self) -> u64 {
        self.cmdq + MSGQ_TX_HEADER_BYTES
    }

    pub const fn cmdq_entry(&self, index: u32) -> u64 {
        self.cmdq + GSP_PAGE + (index as u64) * GSP_PAGE
    }

    pub const fn msgq_entry(&self, index: u32) -> u64 {
        self.msgq + self.message_offset as u64 + (index as u64) * GSP_PAGE
    }

    /// Writes the `shm` PTE array and `cmdq` `msgqTxHeader` into the head of `shm` (R580 V0 layout).
    pub fn write_headers(&self, shm: &mut [u8], dma: u64) -> core::result::Result<(), LayoutError> {
        let need = (self.cmdq + GSP_PAGE) as usize;
        if shm.len() < need || (dma & 0xfff) != 0 {
            return Err(LayoutError::Truncated);
        }
        for i in 0..self.ptes {
            let off = (i * 8) as usize;
            shm[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
        }
        let tx = self.cmdq as usize;
        shm[tx..tx + 4].copy_from_slice(&0u32.to_le_bytes()); // version
        shm[tx + 4..tx + 8].copy_from_slice(&(self.cmdq_bytes as u32).to_le_bytes()); // size
        shm[tx + 8..tx + 12].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // msgSize
        shm[tx + 12..tx + 16].copy_from_slice(&self.command_count.to_le_bytes()); // msgCount
        shm[tx + 16..tx + 20].copy_from_slice(&0u32.to_le_bytes()); // writePtr
        shm[tx + 20..tx + 24].copy_from_slice(&1u32.to_le_bytes()); // flags
        shm[tx + 24..tx + 28].copy_from_slice(&(MSGQ_TX_HEADER_BYTES as u32).to_le_bytes()); // rxHdrOff
        shm[tx + 28..tx + 32].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // entryOff
        Ok(())
    }

    /// Writes the `shm` PTE array and R620 (`621.01` `msgqTxCreate` `0x14095bf90`) Version 2
    /// `cmdq` `msgqTxHeader` (`version=2, size, msgSize, msgCount, entryOff=0x1000`) into `shm`.
    /// Under R620 Version 2, head/tail pointers are monotonic `u32` BAR0 MMIO registers
    /// (`NV_PGSP_QUEUE_HEAD/TAIL`, verified in `621.01` `0x140284780` & live RTX 5090 `[H]`).
    pub fn write_headers_r620(
        &self,
        shm: &mut [u8],
        dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        let need = (self.cmdq + GSP_PAGE) as usize;
        if shm.len() < need || (dma & 0xfff) != 0 {
            return Err(LayoutError::Truncated);
        }
        for i in 0..self.ptes {
            let off = (i * 8) as usize;
            shm[off..off + 8].copy_from_slice(&(dma + i * GSP_PAGE).to_le_bytes());
        }
        let tx = self.cmdq as usize;
        shm[tx..tx + 32].fill(0);
        shm[tx..tx + 4].copy_from_slice(&2u32.to_le_bytes()); // version = 2
        shm[tx + 4..tx + 8].copy_from_slice(&(self.cmdq_bytes as u32).to_le_bytes()); // size
        shm[tx + 8..tx + 12].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // msgSize
        shm[tx + 12..tx + 16].copy_from_slice(&self.command_count.to_le_bytes()); // msgCount
        shm[tx + 16..tx + 20].copy_from_slice(&(GSP_PAGE as u32).to_le_bytes()); // entryOff
        Ok(())
    }

    /// Writes `GSP_ARGUMENTS_CACHED` (`RMARGS`) into a 4 KiB page (R580 legacy layout).
    pub fn write_rm_args(
        &self,
        page: &mut [u8],
        shm_dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        if page.len() < 0x38 {
            return Err(LayoutError::Truncated);
        }
        page[0..8].copy_from_slice(&shm_dma.to_le_bytes());
        page[8..12].copy_from_slice(&(self.ptes as u32).to_le_bytes());
        page[0x10..0x18].copy_from_slice(&self.cmdq.to_le_bytes());
        page[0x18..0x20].copy_from_slice(&self.msgq.to_le_bytes());
        page[0x30] = 1; // bDmemStack
        Ok(())
    }

    /// Ordinary fresh R620 arguments without optional backing.
    pub fn write_rm_args_r620(
        &self,
        page: &mut [u8],
        shm_dma: u64,
    ) -> core::result::Result<(), LayoutError> {
        self.write_rm_args_r620_ext(page, shm_dma, 0, 0, 0, 0)
    }

    /// Convenience API for callers with physical addresses and no reset
    /// state. Zero addresses here mean absent buffers. Native callers can
    /// pass descriptor presence independently via `RmBoot::write`.
    pub fn write_rm_args_r620_ext(
        &self,
        page: &mut [u8],
        shm_dma: u64,
        shared_page_pa: u64,
        shared_page_size: u64,
        ucodes_radix3_pa: u64,
        ucodes_size: u64,
    ) -> core::result::Result<(), LayoutError> {
        use crate::gpu::gsp_boot::arguments::{Region, RmBoot, RmBuffers, RmQueues};
        let supplied =
            |source, bytes| (source != 0 && bytes != 0).then_some(Region { source, bytes });
        let buffers = RmBuffers {
            shared_page: supplied(shared_page_pa, shared_page_size),
            ucodes: supplied(ucodes_radix3_pa, ucodes_size),
            ..Default::default()
        };
        RmBoot::default().write(
            page,
            &RmQueues::new(self, shm_dma),
            &buffers,
            || None,
            core::convert::identity,
        )
    }
}

/// Parses an external GSP RISC-V bootloader firmware blob (`nvfw_bin_hdr` + `RM_RISCV_UCODE_DESC`
/// container or flat RISC-V image), returning `(image, code_offset, data_offset, manifest_offset)`.
pub fn parse_riscv_bootloader(
    bytes: &[u8],
) -> core::result::Result<(&[u8], u32, u32, u32), LayoutError> {
    if bytes.is_empty() {
        return Err(LayoutError::Truncated);
    }
    let rd32 = |o: usize| -> core::result::Result<u32, LayoutError> {
        let end = o.checked_add(4).ok_or(LayoutError::Truncated)?;
        let s = bytes.get(o..end).ok_or(LayoutError::Truncated)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    if bytes.len() >= 4 && rd32(0)? == 0x10de {
        let version = rd32(4)?;
        if version != 1 {
            return Err(LayoutError::Unsupported);
        }
        let hdr_off = rd32(12)? as usize;
        let data_off = rd32(16)? as usize;
        let data_len = rd32(20)? as usize;
        if data_len == 0 {
            return Err(LayoutError::BadLayout);
        }
        let end = data_off
            .checked_add(data_len)
            .ok_or(LayoutError::Truncated)?;
        let img = bytes.get(data_off..end).ok_or(LayoutError::Truncated)?;
        if hdr_off != 0 && hdr_off.checked_add(0x34).is_some_and(|e| e <= data_off) {
            let desc_ver = rd32(hdr_off)?;
            if desc_ver >= 5 {
                let manifest_offset = rd32(hdr_off + 0x20)?;
                let data_offset = rd32(hdr_off + 0x28)?;
                let code_offset = rd32(hdr_off + 0x30)?;
                if manifest_offset as usize >= data_len
                    || data_offset as usize >= data_len
                    || code_offset as usize >= data_len
                {
                    return Err(LayoutError::BadLayout);
                }
                return Ok((img, code_offset, data_offset, manifest_offset));
            }
        }
        return Ok((img, 0, 0, 0));
    }
    Ok((bytes, 0, 0, 0))
}

/// Locates the PCI expansion ROM signature (`0xAA55`) and BIT (`"BIT\0"`) header in a VBIOS slice.
pub fn find_vbios_bit_offset(vbios: &[u8]) -> core::result::Result<usize, LayoutError> {
    if vbios.len() < 0x100 || vbios[0] != 0x55 || vbios[1] != 0xAA {
        return Err(LayoutError::BadMagic);
    }
    let scan_limit = vbios.len().min(0x10000);
    let mut i = 2usize;
    while i + 6 <= scan_limit {
        if vbios[i] == 0xFF
            && vbios[i + 1] == 0xB8
            && vbios[i + 2] == b'B'
            && vbios[i + 3] == b'I'
            && vbios[i + 4] == b'T'
            && vbios[i + 5] == 0x00
        {
            return Ok(i);
        }
        i += 1;
    }
    Err(LayoutError::NotFound)
}

/// Bounds-checked codec errors for GA10x/GSP-RM wire structures.
pub type Error = LayoutError;

pub type Result<T> = core::result::Result<T, Error>;

pub fn rd8(b: &[u8], off: usize) -> Result<u8> {
    b.get(off).copied().ok_or(Error::Truncated)
}

pub fn rd32(b: &[u8], off: usize) -> Result<u32> {
    crate::le::get::u32(b, off).ok_or(Error::Truncated)
}

pub fn rd64(b: &[u8], off: usize) -> Result<u64> {
    crate::le::get::u64(b, off).ok_or(Error::Truncated)
}

pub fn wr8(b: &mut [u8], off: usize, v: u8) -> Result<()> {
    *b.get_mut(off).ok_or(Error::Truncated)? = v;
    Ok(())
}

pub fn wr16(b: &mut [u8], off: usize, v: u16) -> Result<()> {
    let end = off.checked_add(2).ok_or(Error::Truncated)?;
    let s = b.get_mut(off..end).ok_or(Error::Truncated)?;
    let v = v.to_le_bytes();
    s[0] = v[0];
    s[1] = v[1];
    Ok(())
}

pub fn wr32(b: &mut [u8], off: usize, v: u32) -> Result<()> {
    let end = off.checked_add(4).ok_or(Error::Truncated)?;
    let s = b.get_mut(off..end).ok_or(Error::Truncated)?;
    let v = v.to_le_bytes();
    s[0] = v[0];
    s[1] = v[1];
    s[2] = v[2];
    s[3] = v[3];
    Ok(())
}

pub fn wr64(b: &mut [u8], off: usize, v: u64) -> Result<()> {
    wr32(b, off, v as u32)?;
    wr32(
        b,
        off.checked_add(4).ok_or(Error::Truncated)?,
        (v >> 32) as u32,
    )
}

pub fn span(b: &[u8], off: usize, len: usize) -> Result<&[u8]> {
    b.get(off..off.checked_add(len).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}

pub fn span_mut(b: &mut [u8], off: usize, len: usize) -> Result<&mut [u8]> {
    b.get_mut(off..off.checked_add(len).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}

pub use crate::le::idx::{copy, zero};

/// Maps an `NV2080_ENGINE_TYPE_*` value to an internal `RM_ENGINE_TYPE_*` index.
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

/// Default packed registry keys sent to GSP-RM at init.
pub const REGISTRY: [(&[u8], u32); 3] = [
    (b"RMSecBusResetEnable\0", 1),
    (b"RMForcePcieConfigSave\0", 1),
    (b"RMDevidCheckIgnore\0", 1),
];

pub const LOGON_RC: (&[u8], u32) = (b"RmLogonRC\0", 1);

/// Stock 580 `osRmInitRm` registry keys enabled when PCIe relaxed ordering mode is requested.
pub const PCIE_RELAXED_ORDERING_REGISTRY: [(&[u8], u32); 2] = [
    (b"EnablePCIERelaxedOrderingMode\0", 1),
    (b"RmSetPCIERelaxedOrdering\0", 1),
];

/// Decoded static GPU configuration reported by GSP-RM (`GET_GSP_STATIC_INFO` / `GMCAPI_CMD_GSP_INIT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticInfo {
    pub fb_length: u64,
    pub bar1_pde: u64,
    pub bar2_pde: u64,
    pub split_vas: bool,
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    pub engine_caps: [u32; 3],
    pub uuid: Option<[u8; 16]>,
    pub heap_base: u64,
    pub heap_limit: u64,
    pub pma: crate::gpu::fb_heap_gmc::PmaRegions,
    pub is_tesla: bool,
    pub is_mobile: bool,
    pub gcx: GcxSupport,
    pub mig_supported: bool,
}

/// `PDB_PROP_GPU_RTD3_GC6_SUPPORTED`, `_RTD3_GCOFF_SUPPORTED`, and `_LEGACY_GCOFF_SUPPORTED`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcxSupport {
    pub gc6_rtd3: bool,
    pub gcoff_rtd3: bool,
    pub gcoff_legacy: bool,
}

impl GcxSupport {
    pub const fn gc6(self) -> bool {
        self.gc6_rtd3
    }

    pub const fn gcoff(self) -> bool {
        self.gcoff_rtd3 || self.gcoff_legacy
    }
}

/// `NV_UFLUSH_FB_FLUSH` (`0x7_0000`) framebuffer write-posting flush register.
pub const UFLUSH_FB_FLUSH: u32 = 0x7_0000;

/// Wire size of `GSP_SET_SYSTEM_INFO` (`0x3a8` bytes).
pub const SYSTEM_INFO_BYTES: usize = 0x3a8;

/// `HYPERVISOR_UNKNOWN` (`nv-hypervisor.h`).
pub const HYPERVISOR_UNKNOWN: u32 = 4;

/// Offsets inside `GET_GSP_STATIC_INFO` (`GspStaticConfigInfo`, `0x700` bytes).
pub mod static_info {
    pub const BYTES: usize = 0x700;
    pub const GID: usize = 0x18;
    pub const FB_REGIONS: usize = 0x158;
    pub const FB_REGION_BYTES: usize = 0x38;
    pub const ENGINE_CAPS: usize = 0x534;
    pub const FB_LENGTH: usize = 0x548;
    pub const BAR1_PDE: usize = 0x680;
    pub const BAR2_PDE: usize = 0x688;
    pub const IS_MOBILE: usize = 0x674;
    pub const GC6_RTD3: usize = 0x675;
    pub const GCOFF_RTD3: usize = 0x677;
    pub const GCOFF_LEGACY: usize = 0x678;
    pub const MIG_SUPPORTED: usize = 0x679;
    pub const SPLIT_VAS: usize = 0x69d;
    pub const INTERNAL_CLIENT: usize = 0x6c0;
    pub const INTERNAL_DEVICE: usize = 0x6c4;
    pub const INTERNAL_SUBDEVICE: usize = 0x6c8;
    pub const NON_WPR_HEAP_OFFSET: usize = 0x6e8;
    pub const FRTS_OFFSET: usize = 0x6f0;
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes a `gidInfo` payload (either 16-byte binary UUID or ASCII `"GPU-xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"`).
pub fn decode_gid_uuid(length: usize, data: &[u8]) -> Option<[u8; 16]> {
    if length > 256 || data.len() < length {
        return None;
    }
    let slice = &data[..length];
    if length == 16 {
        let mut u = [0u8; 16];
        u.copy_from_slice(slice);
        return Some(u);
    }
    if length >= 40 && slice[0] == b'G' && slice[1] == b'P' && slice[2] == b'U' && slice[3] == b'-'
    {
        if slice[12] != b'-' || slice[17] != b'-' || slice[22] != b'-' || slice[27] != b'-' {
            return None;
        }
        for &c in &slice[40..] {
            if c != 0 {
                return None;
            }
        }
        let mut u = [0u8; 16];
        let mut n = 0usize;
        let mut idx = 4usize;
        while idx < 40 {
            if idx == 12 || idx == 17 || idx == 22 || idx == 27 {
                idx += 1;
                continue;
            }
            let v = hex_digit(slice[idx])?;
            u[n / 2] |= v << if n & 1 == 0 { 4 } else { 0 };
            n += 1;
            idx += 1;
        }
        return Some(u);
    }
    None
}

/// `BUSINFO` (`g_chipset_nvoc.h:220-227`): PCI IDs of first host bridge (`+0x8a`) and chipset (`+0x94`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusInfo {
    pub device_id: u16,
    pub vendor_id: u16,
    pub subdevice_id: u16,
    pub subvendor_id: u16,
    pub revision_id: u8,
}

/// What `GSP_SET_SYSTEM_INFO` carries from the PCI device (`rpcGspSetSystemInfo_v17_00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemInfo {
    pub bar0: u64,
    pub bar1: u64,
    pub bar3: u64,
    pub io: u64,
    pub bdf: u64,
    pub console_mem_size: u64,
    pub max_user_va: u64,
    pub pci_config_mirror_base: u32,
    pub pci_config_mirror_size: u32,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u8,
    pub oor_arch: u8,
    pub cl_pdb_properties: u64,
    pub chipset: u32,
    pub chipset_l1ss_enable: u32,
    pub behind_bridge: bool,
    pub flr_supported: bool,
    pub bar0_64b: bool,
    pub upstream_l0s_unsupported: bool,
    pub upstream_l1_unsupported: bool,
    pub upstream_address_valid: bool,
    pub fhb_bus_info: BusInfo,
    pub chipset_id_info: BusInfo,
    pub hypervisor_type: u32,
    pub is_passthru: bool,
    pub link_cap: u32,
    pub host_page_size: u64,
}

impl Default for SystemInfo {
    fn default() -> Self {
        Self {
            bar0: 0,
            bar1: 0,
            bar3: 0,
            io: 0,
            bdf: 0,
            console_mem_size: 0,
            max_user_va: 0,
            pci_config_mirror_base: 0,
            pci_config_mirror_size: 0,
            vendor: 0,
            device: 0,
            subsystem_vendor: 0,
            subsystem_device: 0,
            revision: 0,
            oor_arch: 0,
            cl_pdb_properties: 1,
            chipset: 0,
            chipset_l1ss_enable: 0,
            behind_bridge: false,
            flr_supported: false,
            bar0_64b: false,
            upstream_l0s_unsupported: false,
            upstream_l1_unsupported: false,
            upstream_address_valid: false,
            fhb_bus_info: BusInfo::default(),
            chipset_id_info: BusInfo::default(),
            hypervisor_type: HYPERVISOR_UNKNOWN,
            is_passthru: false,
            link_cap: 0,
            host_page_size: 0,
        }
    }
}

fn write_bus_info(out: &mut [u8], off: usize, b: &BusInfo) -> Result<()> {
    wr16(out, off, b.device_id)?;
    wr16(out, off + 2, b.vendor_id)?;
    wr16(out, off + 4, b.subdevice_id)?;
    wr16(out, off + 6, b.subvendor_id)?;
    wr8(out, off + 8, b.revision_id)
}

pub fn write_system_info(out: &mut [u8], s: &SystemInfo) -> Result<()> {
    span(out, 0, SYSTEM_INFO_BYTES)?;
    wr64(out, 0x00, s.bar0)?;
    wr64(out, 0x08, s.bar1)?;
    wr64(out, 0x10, s.bar3)?;
    wr64(out, 0x18, s.io)?;
    wr64(out, 0x20, s.bdf)?;
    wr64(out, 0x40, s.console_mem_size)?;
    wr64(out, 0x48, s.max_user_va)?;
    wr32(out, 0x50, s.pci_config_mirror_base)?;
    wr32(out, 0x54, s.pci_config_mirror_size)?;
    wr32(out, 0x58, u32::from(s.device) << 16 | u32::from(s.vendor))?;
    wr32(
        out,
        0x5c,
        u32::from(s.subsystem_device) << 16 | u32::from(s.subsystem_vendor),
    )?;
    wr32(out, 0x60, u32::from(s.revision))?;
    wr8(out, 0x68, s.oor_arch)?;
    wr64(out, 0x70, s.cl_pdb_properties)?;
    wr32(out, 0x78, s.chipset)?;
    wr8(out, 0x7c, u8::from(s.behind_bridge))?;
    wr8(out, 0x7d, u8::from(s.flr_supported))?;
    wr8(out, 0x7e, u8::from(s.bar0_64b))?;
    wr32(out, 0x80, s.chipset_l1ss_enable)?;
    wr8(out, 0x84, u8::from(s.upstream_l0s_unsupported))?;
    wr8(out, 0x85, u8::from(s.upstream_l1_unsupported))?;
    wr8(out, 0x89, u8::from(s.upstream_address_valid))?;
    write_bus_info(out, 0x8a, &s.fhb_bus_info)?;
    write_bus_info(out, 0x94, &s.chipset_id_info)?;
    wr32(out, 0x344, s.hypervisor_type)?;
    wr8(out, 0x34a, u8::from(s.is_passthru))?;
    wr32(out, 0x384, s.link_cap)?;
    wr64(out, 0x398, s.host_page_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar1_extent_main_ctx_and_libos3_args_match_expected() {
        // 32 GiB RTX 5090 with Resizable BAR enabled (32 GiB BAR1): 64 PD0 pages.
        assert_eq!(
            bar1_identity_extent(32u64 << 30, 32u64 << 30),
            Some((32u64 << 30, 64))
        );
        // 256 MiB non-ReBAR BAR1 -> 1 partial PD0 page.
        assert_eq!(
            bar1_identity_extent(256u64 << 20, 32u64 << 30),
            Some((256u64 << 20, 1))
        );
        assert_eq!(
            main_ctx_buffer_size(0x12340, 64, true),
            0x13000 + (64 << 12)
        );

        let tbl = build_libos3_args(0x1000, 0x2000, 0x3000, 0x10000, 0x40000, 0x50000, 0x10000);
        assert_eq!(tbl.count, 5);
        let mut raw = [0u8; 256];
        let written = tbl.write_le_bytes(&mut raw).unwrap();
        assert_eq!(written, 160);
        assert_eq!(
            u64::from_le_bytes(raw[0..8].try_into().unwrap()),
            crate::gpu::gsp_boot::encode_libos_id8(b"LOGINIT")
        );
        assert_eq!(u64::from_le_bytes(raw[8..16].try_into().unwrap()), 0x1000);

        let full = LibosR620InitArgs {
            log_init_pa: 0x1_0000,
            log_intr_pa: 0x2_0000,
            log_rm_pa: 0x3_0000,
            log_mnoc_pa: 0x4_0000,
            log_dbg_pa: 0x5_0000,
            log_root_pa: 0x6_0000,
            log_rmon_pa: 0x7_0000,
            log_krnl_pa: 0x8_0000,
            rmargs_pa: 0x9_0000,
            oom_report_pa: 0xa_0000,
            log_size: LIBOS_LOG_BYTES,
            small_log_size: GSP_PAGE,
            oom_report_size: 0x4000,
        };
        let mut full_raw = [0u8; 0x200];
        assert_eq!(
            write_libos3_rmargs_r620_full(&mut full_raw, &full),
            Ok(0x140)
        );
        // Verify exact stock 621.01 id8 ordering (LOGMNOC @ +0x60, LOGKRNL @ +0xe0, RMARGS @ +0x100, OOMRPT @ +0x120)
        assert_eq!(
            u64::from_le_bytes(full_raw[0x60..0x68].try_into().unwrap()),
            0x004c_4f47_4d4e_4f43
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0xe0..0xe8].try_into().unwrap()),
            0x004c_4f47_4b52_4e4c
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0x100..0x108].try_into().unwrap()),
            0x0000_524d_4152_4753
        );
        assert_eq!(
            u64::from_le_bytes(full_raw[0x120..0x128].try_into().unwrap()),
            0x0000_4f4f_4d52_5054
        );

        let q = Queues::new(0x4_0000);
        let mut shm_v2 = [0u8; 0x2000];
        q.write_headers_r620(&mut shm_v2, 0x4_7317_f000).unwrap();
        let tx = q.cmdq as usize;
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx..tx + 4].try_into().unwrap()),
            2
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 4..tx + 8].try_into().unwrap()),
            0x4_0000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 8..tx + 12].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 12..tx + 16].try_into().unwrap()),
            0x3f
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 16..tx + 20].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u32::from_le_bytes(shm_v2[tx + 20..tx + 24].try_into().unwrap()),
            0
        );

        let mut rmargs = [0u8; 0x100];
        q.write_rm_args_r620_ext(
            &mut rmargs,
            0x4_7a17_f000,
            0x4_7fec_d000,
            0x1000,
            0x3_00bb_7000,
            0x0358_7400,
        )
        .unwrap();
        assert_eq!(
            u64::from_le_bytes(rmargs[0x00..0x08].try_into().unwrap()),
            0x0000_00c8_2050_5347
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x18..0x20].try_into().unwrap()),
            0x4_7a17_f000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x88..0x90].try_into().unwrap()),
            0x4_7fec_d000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x90..0x98].try_into().unwrap()),
            0x1000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0x98..0xa0].try_into().unwrap()),
            0x3_00bb_7000
        );
        assert_eq!(
            u64::from_le_bytes(rmargs[0xa0..0xa8].try_into().unwrap()),
            0x0358_7400
        );
    }
}
