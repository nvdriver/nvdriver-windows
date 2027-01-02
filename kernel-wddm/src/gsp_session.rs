//! NonPagedPool live GSP-RM DMA session (`shm` cmdq/msgq, Radix3, WPR2, LibOS3, FSP CoT,
//! R620 GMCAPI initialization, and clean teardown) for `DxgkDdiStartDevice` and `DxgkDdiStopDevice`.

use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
use crate::firmware::{
    load_driver_store_bootloader_gb202, load_driver_store_fmc_gb202, load_driver_store_gsp,
    load_driver_store_ucodes_ga10x,
};
use crate::klog;
use crate::nt::{
    ExAllocatePool2, ExFreePoolWithTag, KeDelayExecutionThread, KeQueryUnbiasedInterruptTime,
    NVWIN_POOL_TAG, POOL_FLAG_NON_PAGED,
};
use crate::pci::MappedBar0;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_abi::NvStatus;
use nv_win_core::gpu::chip_arch::ArchFamily;
use nv_win_core::gpu::fault_notice;
use nv_win_core::gpu::fsp::{self, COT_PACKET_BYTES, FRTS_BYTES};
use nv_win_core::gpu::ga10x_gsp::{
    align_up, parse_riscv_bootloader, write_libos3_rmargs_r620_full, LibosR620InitArgs, Queues,
    R620QueueConfig, GSP_PAGE, LIBOS_LOG_BYTES,
};
use nv_win_core::gpu::gsp_boot::{
    arguments::{FmcDescriptors, FmcPolicy, Region, RmBoot, RmBuffers, RmQueues},
    is_wpr2_up, poll_gh100_bcr_boot_done, wpr, GspFwWprMeta, GspRadix3Layout, PageRun,
    GB20X_PMU_RESERVED, NV_PFB_PRI_MMU_WPR2_ADDR_HI, NV_PFB_PRI_MMU_WPR2_ADDR_LO,
    NV_PGSP_FALCON_HWCFG2, NV_PGSP_FALCON_MAILBOX0, NV_PGSP_FALCON_MAILBOX1, NV_PGSP_FALCON_OS,
    NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_ACTIVE, RISCV_CPUCTL_HALTED,
};
use nv_win_core::gpu::gsp_image::GspElfImage;
use nv_win_core::gpu::gsp_live::{ConfidentialComputeState, LibosLogCursor, NV_PFB_PRI_MMU_CC_CTL};
use nv_win_core::gpu::gsp_queue::{
    receive_plaintext, CommandPages, CommandQueue, MessageCursor, PageWait, ReceivePages,
    Registers, NO_MESSAGE,
};
use nv_win_core::gpu::gsp_rpc::{
    event, func, gmcapi_cmd, pack_gmcapi_620, pack_message_620, pack_rpc_chunk_620, unpack_raw_620,
    BootPhase, Error as RpcError, EventAction, GmcApiHeader, GspStaticConfigInfo, GspSystemInfo,
    InitEffect, R620Interfaces, R620StaticConfig, RecoveryEvent, RpcHeader, GMCAPI_HEADER_BYTES,
    MCTP_MAGIC_SEEN, MSG_ELEM_HDR_620_NO_ENC, MSG_PAGE_BYTES, NVDM_TYPE_GMCAPI, NVDM_TYPE_RM_RPC,
    NV_PGSP_CMDQ_TAIL_0, NV_PGSP_MSGQ_TAIL_0, NV_PGSP_QUEUE_HEAD_0, NV_PGSP_QUEUE_TAIL_0,
    RPC_HEADER_BYTES,
};
use nv_win_core::gpu::reply_wait::{ReplyWait, Step as ReplyStep, REPLY_PAUSES};
use nv_win_core::gpu::{MmioAccess, ProbedIdentity};
use nv_win_core::rmapi::rusd;
use nv_win_core::rmapi::{dispatch_escape_with_gsp, RmServer};

/// Values captured from this PDO before the GSP session starts.
pub(crate) struct BootBoard {
    pub location: u64,
    pub identity: [u32; 3],
    pub passthrough: bool,
    pub platform: nv_win_core::gpu::gsp_boot::request::PlatformRecord,
}

/// Maximum coherent DMA chunks for `.fwimage` (`24 * 1 MiB = 24 MiB` > 18 MiB `gsp_ga10x.bin`).
const MAX_IMAGE_RUNS: usize = 24;
/// Maximum coherent DMA chunks for `ucodes_ga10x.bin` (`64 * 1 MiB = 64 MiB` > 53.5 MiB).
const MAX_UCODES_RUNS: usize = 64;
const IMAGE_RUN_BYTES: usize = 0x10_0000;
/// Maximum single R620 RPC element size staged in NonPagedPool scratch (64 KiB = 16 pages).
const SCRATCH_BYTES: usize = 16 * MSG_PAGE_BYTES;
/// Polling time of a reply wait before its first sleep, in microseconds.
/// `Trial\ReplySpinUs` at device start replaces the default.
pub static REPLY_SPIN_US: AtomicU32 = AtomicU32::new(nv_win_core::gpu::reply_wait::REPLY_SPIN_US);

/// IRQL-safe microsecond delay: uses `ntoskrnl.exe!KeDelayExecutionThread` at `PASSIVE_LEVEL`
/// and a bounded timestamp spin-wait at `>= DISPATCH_LEVEL`.
#[inline(never)]
pub(crate) fn sleep_us(us: u64) {
    if us <= 500 || crate::sync::SpinLock::at_or_above_dpc() {
        let mut rem = us.min(500) as u32;
        while rem > 0 {
            let step = rem.min(50);
            unsafe { crate::nt::KeStallExecutionProcessor(step) };
            rem -= step;
        }
        return;
    }
    let ticks_100ns = -((us.max(1) as i64).saturating_mul(10));
    unsafe {
        let _ = KeDelayExecutionThread(0, 0, &ticks_100ns);
    }
}

/// Returns current kernel interrupt time in microseconds (`ntoskrnl.exe!KeQueryUnbiasedInterruptTime`).
#[inline]
pub(crate) fn now_us() -> u64 {
    unsafe { KeQueryUnbiasedInterruptTime() / 10 }
}

/// Microseconds of the performance counter: the clock of a reply wait's
/// polling time. The interrupt time behind `now_us` advances at timer
/// ticks, which can be longer than the polling time itself.
#[inline]
fn spin_clock_us() -> Option<u64> {
    static HZ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let mut hz = HZ.load(Ordering::Relaxed);
    // SAFETY: callable at any IRQL; the frequency is a resident local.
    let count = if hz == 0 {
        let mut reported = 0i64;
        let count = unsafe { crate::nt::KeQueryPerformanceCounter(&mut reported) };
        hz = reported.max(0) as u64;
        HZ.store(hz, Ordering::Relaxed);
        count
    } else {
        unsafe { crate::nt::KeQueryPerformanceCounter(core::ptr::null_mut()) }
    };
    nv_win_core::gpu::reply_wait::counter_us(count.max(0) as u64, hz)
}

/// Volatile byte copy to coherent DMA memory (avoids SIMD/CRT memcpy).
#[inline(never)]
unsafe fn copy_to_dma(dst: *mut u8, src: &[u8]) {
    let mut i = 0usize;
    while i < src.len() {
        unsafe { ptr::write_volatile(dst.add(i), src[i]) };
        i += 1;
    }
}

/// The queue state machine lives in the safe core. Keep only the checked
/// coherent-memory boundary here, including a single aligned SEEN store.
struct QueueDma<'a> {
    shm: &'a mut DmaAllocation,
    layout: Queues,
}

// Firmware owns the contents. Never form a Rust slice over its live writes.
struct SharedReadings<'a>(&'a DmaAllocation);

impl rusd::SectionAccess for SharedReadings<'_> {
    fn timestamp(&mut self, offset: u64) -> Result<u64, NvStatus> {
        let off = offset as usize;
        if off & 7 != 0 || off.checked_add(8).is_none_or(|end| end > self.0.size()) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        // SAFETY: the live page is aligned and the full timestamp is in bounds.
        Ok(unsafe { ptr::read_volatile(self.0.as_ptr().add(off).cast::<u64>()) })
    }

    fn copy(&mut self, offset: u64, out: &mut [u8]) -> NvStatus {
        let off = offset as usize;
        if off
            .checked_add(out.len())
            .is_none_or(|end| end > self.0.size())
        {
            return NvStatus::INVALID_ARGUMENT;
        }
        for (i, byte) in out.iter_mut().enumerate() {
            // SAFETY: checked above; read_section checks the timestamp again.
            *byte = unsafe { ptr::read_volatile(self.0.as_ptr().add(off + i)) };
        }
        NvStatus::OK
    }
}

impl QueueDma<'_> {
    fn offset(&self, slot: u32, tx: bool) -> Result<usize, NvStatus> {
        let capacity = if tx {
            self.layout.command_count
        } else {
            self.layout.message_count
        };
        if slot >= capacity {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let offset = if tx {
            self.layout.cmdq_entry(slot)
        } else {
            self.layout.msgq_entry(slot)
        } as usize;
        if offset
            .checked_add(MSG_PAGE_BYTES)
            .is_none_or(|end| end > self.shm.size())
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(offset)
    }
}

impl CommandPages for QueueDma<'_> {
    #[inline(never)]
    fn write_page(&mut self, slot: u32, bytes: &[u8]) -> Result<(), NvStatus> {
        let off = self.offset(slot, true)?;
        if bytes.len() > MSG_PAGE_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        // SAFETY: the command cursor reserved this complete page. Keep any
        // scratch bytes from earlier replies out of the unused suffix.
        unsafe {
            let dst = self.shm.as_mut_ptr().add(off);
            copy_to_dma(dst, bytes);
            for i in bytes.len()..MSG_PAGE_BYTES {
                ptr::write_volatile(dst.add(i), 0);
            }
        }
        Ok(())
    }
}

impl ReceivePages for QueueDma<'_> {
    #[inline(never)]
    fn copy_page(&self, slot: u32, page: &mut [u8]) -> Result<(), NvStatus> {
        let off = self.offset(slot, false)?;
        if page.len() != MSG_PAGE_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        for (i, byte) in page.iter_mut().enumerate() {
            // SAFETY: offset covers a full published page in this live allocation.
            *byte = unsafe { ptr::read_volatile(self.shm.as_ptr().add(off + i)) };
        }
        Ok(())
    }

    fn mark_seen(&mut self, slot: u32) -> Result<(), NvStatus> {
        let off = self.offset(slot, false)?;
        // SAFETY: the allocation and the message page are both DWORD-aligned.
        unsafe {
            ptr::write_volatile(
                self.shm.as_mut_ptr().add(off).cast::<u32>(),
                MCTP_MAGIC_SEEN,
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct SlotTimer {
    deadline: u64,
}

impl PageWait for SlotTimer {
    fn start(&mut self, _previous_failure: bool) {
        // 1406480e2 starts the normal 1,000,000 us timer for each slot.
        // The previous failure flag affects diagnostics, not the input duration.
        self.deadline = now_us().saturating_add(1_000_000);
    }
    fn retry(&mut self) -> bool {
        if now_us() >= self.deadline {
            return false;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // The pause thunk at 1401c7672 has twenty PAUSE instructions.
        for _ in 0..20 {
            core::hint::spin_loop();
        }
        true
    }
}

/// Where the temperatures of a firmware session come from.
#[derive(Clone, Copy)]
pub enum ThermalSource {
    /// Not decided yet.
    Unprobed,
    Channels(nv_win_core::gpu::thermal_channels::ThermalChannelMap),
    /// The single read only.
    Single,
}

impl ThermalSource {
    /// The firmware this driver starts on the supported cards is the 620 one.
    const LAYOUT: nv_win_core::gpu::thermal_channels::ChannelLayout =
        nv_win_core::gpu::thermal_channels::ChannelLayout::R620;
    /// Size of the buffer [`GspRuntimeSession::poll_thermal`] needs.
    pub const BUFFER: usize = Self::LAYOUT.buffer_size();
    /// Time all requests of one [`GspRuntimeSession::poll_thermal`] may take together.
    /// Half of the 500 ms after which the watchdog counts the sensor as lost, so that a
    /// silent firmware is seen as missing readings and not as a stalled thread. The time
    /// a healthy firmware takes for the channel requests is not measured yet.
    pub const POLL_BUDGET_US: u64 = 250_000;
}

/// One poll of the temperatures.
#[derive(Clone, Copy, Default)]
pub struct ThermalSample {
    pub reading: nv_win_core::gpu::thermal_channels::ThermalReading,
    /// [`Self::CHANNELS`], [`Self::SINGLE`] or 0 when nothing could be read.
    pub source: u8,
}

impl ThermalSample {
    pub const CHANNELS: u8 = 1;
    pub const SINGLE: u8 = 2;
}

/// Volatile zero-fill (avoids SIMD/CRT memset).
#[inline(never)]
fn zero_bytes(buf: &mut [u8]) {
    let mut i = 0usize;
    while i < buf.len() {
        buf[i] = 0;
        i += 1;
    }
}

// 1401b9d6f. Applies to both staging and response validation.
const INIT_REPLY_CAPACITY: u32 = 0xc000;

/// Decoded R620 incoming `msgq` element (either RM RPC `0x25` or GMCAPI `0x26`).
enum Msg620 {
    Rpc(RpcHeader, usize),
    GmcApi(GmcApiHeader, usize),
}

/// What the session keeps from an event.
enum Kept {
    Nothing,
    Lockdown(bool),
    Recovery(u32, bool),
    Hotplug { data: u32 },
}

/// Records an event the way the 621.47 dispatcher (1401b1e70) treats it,
/// in whatever receive consumed it: a reply wait or the drain. Stock
/// dispatches from both; the Xid text of OS_ERROR_LOG used to be recorded
/// by the drain only, so one that arrived during a reply wait was lost.
///
/// TRIGGER_BUGCHECK and FECS_ERROR are recorded and not acted on: what
/// stock's handlers (1400e84e0, work item 1401b3660) do was not read.
#[inline(never)]
fn note_event(rpc: &RpcHeader, payload: &[u8]) -> Kept {
    use nv_win_core::gpu::gsp_event::{decode_620, Event620, NV2080_NOTIFIERS_HOTPLUG};
    let function = u64::from(rpc.function);
    match decode_620(rpc.function, payload) {
        Event620::PostEvent {
            client,
            event,
            notify_index,
            data,
            info16,
            status,
            ..
        } => {
            klog::record(
                b"GspPost",
                u64::from(client) | (u64::from(event) << 32),
                u64::from(notify_index),
                u64::from(data) | (u64::from(info16) << 32),
                u64::from(status),
            );
            if notify_index == NV2080_NOTIFIERS_HOTPLUG {
                Kept::Hotplug { data }
            } else {
                Kept::Nothing
            }
        }
        Event620::OsErrorLog {
            exception,
            previous,
            words,
            text,
        } => {
            klog::record(
                b"GspXid",
                u64::from(exception),
                u64::from(words[0]),
                u64::from(words[1]),
                u64::from(previous),
            );
            klog::record_str(b"GspErr", text);
            Kept::Nothing
        }
        Event620::Lockdown { engaging } => {
            klog::record(
                b"GspLock",
                u64::from(engaging),
                u64::from(rpc.sequence),
                0,
                0,
            );
            Kept::Lockdown(engaging)
        }
        Event620::RecoveryAction { kind, value } => Kept::Recovery(kind, value),
        Event620::TriggerBugcheck { code } => {
            klog::record(b"GspBugCk", u64::from(code), u64::from(rpc.sequence), 0, 0);
            Kept::Nothing
        }
        Event620::FecsError { gr, kind } => {
            klog::record(b"GspFecs", u64::from(gr), u64::from(kind), 0, 0);
            Kept::Nothing
        }
        Event620::Truncated => {
            klog::record(b"GspEvShort", function, payload.len() as u64, 0, 0);
            Kept::Nothing
        }
        Event620::Other => Kept::Nothing,
    }
}

/// Evidence about the candidate handle on our delegated transport.
/// 621.01 0x1402fd728 and 0x1402fd7be can report a payload field even
/// after a transport failure. Only a correlated reply proves refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AllocReceipt {
    Accepted,
    Absent(NvStatus),
    Unresolved(NvStatus),
}

impl AllocReceipt {
    pub(crate) fn status(self) -> NvStatus {
        match self {
            Self::Accepted => NvStatus::OK,
            Self::Absent(s) | Self::Unresolved(s) => s,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExternalClockControl {
    None,
    Offsets {
        gpc_delta: Option<i32>,
        mem_delta: Option<i32>,
    },
    CeilingReset,
}

/// NonPagedPool-allocated coherent DMA state for an active live `GB202` GSP-RM session.
/// Kept strictly off the kernel stack to preserve `largest_stack <= 1024`.
pub struct GspRuntimeSession {
    pub ready: bool,
    pub fsp_sent: bool,
    pub phase: BootPhase,
    pub queues: Queues,
    commands: CommandQueue,
    messages: MessageCursor,
    pub rpc_seq: u32,
    /// Unanswered requests and the fatal state of this GSP-RM.
    pub health: nv_win_core::gpu::gsp_rpc::SessionHealth,
    /// Set by the surprise-removal notification, read by every wait.
    pub gone: core::sync::atomic::AtomicBool,
    /// ECC acknowledgements not yet published: the command ring was full
    /// when the event arrived. Sent, without a wait, from the next receive.
    pub ecc_acks_owed: u8,
    /// What RECOVERY_ACTION events have asked for since GSP-RM started.
    pub recovery: nv_win_core::gpu::gsp_event::RecoveryFlags,
    /// The last GSP_LOCKDOWN_NOTICE (621.47 keeps the same byte).
    pub lockdown: bool,
    /// Sample the live switch once per request, including all its wait slices.
    reply_spin: bool,
    /// Zero also covers an opted-in request with no usable counter.
    reply_spin_until_us: u64,
    pub log_cursor: LibosLogCursor,
    pub cc_state: ConfidentialComputeState,
    pub static_info: GspStaticConfigInfo,
    init_sequence: u32,
    config: R620StaticConfig,
    interfaces: R620Interfaces,
    sizing_unit: u64,
    /// Startup snapshot for GR discovery on this internal subdevice.
    pub r620_engines: Option<nv_win_core::rmapi::engines::EngineInventory>,
    pub internal_subdevice: u32,
    /// `NV01_EVENT_KERNEL_CALLBACK_EX` (`0x007e`) handle allocated under
    /// `(internal_client, internal_subdevice)` for `NV2080_NOTIFIERS_HOTPLUG` (`#250`).
    pub hotplug_event_handle: u32,
    hotplug_event_unresolved: bool,
    /// True once `NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION` (`ACTION_REPEAT`) succeeded for hotplug.
    pub hotplug_registered: bool,
    /// Display hotplug `POST_EVENT` (`NV2080_NOTIFIERS_HOTPLUG`) notices received, wrapping.
    pub hotplug_events: u32,
    /// `data` (`info32`) word carried by the most recent hotplug `POST_EVENT`.
    pub last_hotplug_data: u32,
    /// Lazily allocated `NV04_DISPLAY_COMMON` (`0x0073`) handle under `(internal_client, internal_device)`.
    pub internal_disp_common: u32,
    /// Set when `NV04_DISPLAY_COMMON` allocation went unresolved so the single-instance class
    /// is not allocated a second time on the same firmware session.
    disp_common_unresolved: bool,
    /// Lazily allocated `GF100_ZBC_CLEAR` (`0x9096`) handle under `(internal_client, internal_subdevice)`.
    pub internal_zbc_clear: u32,
    /// Set when `GF100_ZBC_CLEAR` allocation went unresolved so the fixed internal handle
    /// is not allocated a second time on the same firmware session.
    zbc_clear_unresolved: bool,
    /// Lazily allocated `NV40_I2C` (`0x402c`) handle under `(internal_client, internal_subdevice)`.
    pub internal_i2c: u32,
    /// Set when `NV40_I2C` allocation went unresolved so the single-instance class
    /// is not allocated a second time on the same firmware session.
    i2c_unresolved: bool,
    /// Recovery events (`RC_TRIGGERED`) received since the session was
    /// allocated, wrapping. The firmware answers the requests it left
    /// unanswered for a hung channel after this event.
    pub rc_events: u32,
    /// Open for a while after a fault notice: events without a decoder are
    /// logged raw in it (issue 277). Zero-valid.
    fault_window: nv_win_core::gpu::fault_notice::EventWindow,
    /// Power limit range the firmware reported, once a query of the policy table succeeded.
    power_range: Option<nv_win_core::rmapi::set_gate::PowerRange>,
    /// The default power limit the policy table of this firmware session reports (the
    /// table's value does not follow a set: measured on the RTX 5090).
    power_default_mw: Option<u32>,
    /// A power limit set passed the range check since the start of the firmware.
    power_set_seen: bool,
    /// The power limit may be above the default: the last set the firmware accepted was,
    /// or a set above it went unanswered since. Only then does a back off send the
    /// default: it never raises a limit.
    power_raised: bool,
    /// Whether the power limit set that passed the range check last, and whose outcome has
    /// not been noted yet, asks for more than the default.
    power_pending_raises: Option<bool>,
    /// Cached programmable GPCCLK/MCLK ranges discovered via `0x2080_9029` (`#266`).
    clk_domains: Option<nv_win_core::gpu::gsp_clk_offset::ProgDomains>,
    /// Host-owned GPCCLK offset tracker (`0x2080_9030` -> `0x2080_d031`, zero-valid).
    clk_gpc_tracker: nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker,
    /// Host-owned MCLK offset tracker (`0x2080_9030` -> `0x2080_d031`, zero-valid).
    clk_mem_tracker: nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker,
    /// Confirmed host-applied GPCCLK ceiling (`0x2080_e0af`, MHz; `0` = cleared).
    applied_gpc_max_mhz: u32,
    /// Set when a `0x2080_e0af`/`0x2080_206f` RPC ended ambiguously so clear-to-zero retries.
    gpc_max_uncertain: bool,
    /// Monotonic count of RPC chunks actually published into the device-visible `cmdq` ring.
    /// Unlike `rpc_seq` (which increments before enqueue), this only advances on `Ok(())` from
    /// `enqueue_scratch_cmdq_timed`.
    cmdq_published_chunks: u64,
    /// Longest time one thermal poll took in this firmware session, in microseconds.
    thermal_poll_max_us: u32,
    /// Where the temperatures of this firmware session come from.
    thermal: ThermalSource,
    thermal_misses: u8,
    /// While non-zero: no live control waits for its reply past this time (microseconds
    /// of unbiased interrupt time), and none is sent after it. Set only for the span of
    /// one thermal poll, so that a firmware that stopped answering cannot hold the
    /// completion thread for a full reply wait per request.
    control_deadline_us: u64,
    pub shm_dma: Option<DmaAllocation>,
    rusd_dma: Option<DmaAllocation>,
    rusd_polling: bool,
    pub rmargs_dma: Option<DmaAllocation>,
    pub rmargs_shared_page_dma: Option<DmaAllocation>,
    pub libos_args_dma: Option<DmaAllocation>,
    pub log_init_dma: Option<DmaAllocation>,
    pub log_intr_dma: Option<DmaAllocation>,
    pub log_rm_dma: Option<DmaAllocation>,
    pub log_mnoc_dma: Option<DmaAllocation>,
    pub log_dbg_dma: Option<DmaAllocation>,
    pub log_root_dma: Option<DmaAllocation>,
    pub log_rmon_dma: Option<DmaAllocation>,
    pub log_krnl_dma: Option<DmaAllocation>,
    pub radix3_dma: Option<DmaAllocation>,
    pub signature_dma: Option<DmaAllocation>,
    pub bootloader_dma: Option<DmaAllocation>,
    pub wpr_meta_dma: Option<DmaAllocation>,
    pub fmc_dma: Option<DmaAllocation>,
    pub fmc_args_dma: Option<DmaAllocation>,
    pub sysmem_flush_dma: Option<DmaAllocation>,
    pub oom_report_dma: Option<DmaAllocation>,
    pub crash_report_dma: Option<DmaAllocation>,
    pub frts_sysmem_dma: Option<DmaAllocation>,
    pub ucodes_radix3_dma: Option<DmaAllocation>,
    pub ucodes_runs: [Option<DmaAllocation>; MAX_UCODES_RUNS],
    pub ucodes_run_count: usize,
    pub ucodes_page_runs: [PageRun; MAX_UCODES_RUNS],
    pub image_runs: [Option<DmaAllocation>; MAX_IMAGE_RUNS],
    pub image_run_count: usize,
    pub page_runs: [PageRun; MAX_IMAGE_RUNS],
    pub scratch: [u8; SCRATCH_BYTES],
    pub wire_buf: [u8; 131_072],
}

impl GspRuntimeSession {
    /// 14067a750 projects the UUID from this session's resident reply.
    /// Never expose a partial response from a failed negotiation.
    pub(crate) fn ordinary_uuid(&self) -> Option<[u8; 16]> {
        if self.ready && self.phase == BootPhase::Ready {
            self.config.uuid()
        } else {
            None
        }
    }

    /// `branding_is_mobile` (bit 6 of `0x1000`) from this session's negotiated static config.
    pub(crate) fn is_mobile(&self) -> bool {
        self.ready && self.phase == BootPhase::Ready && self.config.is_mobile()
    }

    /// 621.47 1401ba91d refuses a send to a GSP-RM marked fatal, and
    /// 1401ba10e..86 ends a wait on a GPU that is gone. `None` while
    /// requests may be sent.
    pub(crate) fn refusal(&self) -> Option<NvStatus> {
        if self.gone.load(core::sync::atomic::Ordering::Acquire) {
            return Some(NvStatus::GPU_IS_LOST);
        }
        self.health.gate().err()
    }

    /// From `DxgkDdiNotifySurpriseRemoval`, without the session lock: a
    /// wait in progress reads it on its next pass.
    ///
    /// Takes a pointer and touches only the atomic: the waiter holds an
    /// exclusive reference to the session, so no reference to the whole
    /// of it may be formed here.
    ///
    /// # Safety
    /// `session` points to a live session.
    pub(crate) unsafe fn mark_gone(session: *const Self) {
        let gone = unsafe { &*core::ptr::addr_of!((*session).gone) };
        gone.store(true, core::sync::atomic::Ordering::Release);
    }

    /// A request went unanswered. The third in a row marks GSP-RM fatal,
    /// except for requests to a channel known hung (`expect_silence`),
    /// which are recorded with d = 1 and not counted.
    #[inline(never)]
    fn wait_expired(&mut self, function: u32, sequence: u32) -> NvStatus {
        let expected = self.health.silence_expected();
        klog::record(
            b"GspTmo",
            u64::from(function),
            u64::from(sequence),
            u64::from(self.health.unanswered()) + u64::from(!expected),
            u64::from(expected),
        );
        if self.health.timed_out() {
            klog::record(b"GspFatal", 2, u64::from(function), u64::from(sequence), 0);
        }
        NvStatus::TIMEOUT
    }

    /// Allocates and zero-initializes a `GspRuntimeSession` in NonPagedPool.
    ///
    /// # Safety
    ///
    /// Must be called at `IRQL <= DISPATCH_LEVEL`. Any non-null pointer returned
    /// is owned by the caller and must eventually be freed via [`Self::destroy`].
    #[inline(never)]
    pub unsafe fn alloc_uninit() -> *mut Self {
        let raw =
            unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size_of::<Self>(), NVWIN_POOL_TAG) };
        if raw.is_null() {
            return ptr::null_mut();
        }
        let ptr = raw.cast::<Self>();
        unsafe {
            ptr::write_bytes(ptr, 0, 1);
            (*ptr).phase = BootPhase::Reset;
            (*ptr).r620_engines = None;
            ptr::addr_of_mut!((*ptr).rusd_dma).write(None);
            (*ptr).hotplug_event_handle = 0;
            (*ptr).hotplug_event_unresolved = false;
            (*ptr).hotplug_registered = false;
            (*ptr).hotplug_events = 0;
            (*ptr).last_hotplug_data = 0;
            (*ptr).internal_disp_common = 0;
            (*ptr).disp_common_unresolved = false;
            (*ptr).internal_zbc_clear = 0;
            (*ptr).zbc_clear_unresolved = false;
            (*ptr).internal_i2c = 0;
            (*ptr).i2c_unresolved = false;
            (*ptr).power_range = None;
            (*ptr).power_default_mw = None;
            (*ptr).power_set_seen = false;
            (*ptr).power_raised = false;
            (*ptr).power_pending_raises = None;
            (*ptr).thermal_poll_max_us = 0;
            (*ptr).thermal = ThermalSource::Unprobed;
            (*ptr).thermal_misses = 0;
            (*ptr).control_deadline_us = 0;
            ptr::addr_of_mut!((*ptr).clk_domains).write(None);
            ptr::addr_of_mut!((*ptr).clk_gpc_tracker)
                .write(nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker::default());
            ptr::addr_of_mut!((*ptr).clk_mem_tracker)
                .write(nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker::default());
            (*ptr).applied_gpc_max_mhz = 0;
            (*ptr).gpc_max_uncertain = false;
            (*ptr).cmdq_published_chunks = 0;
            let queues = Queues::r620(R620QueueConfig::default());
            (*ptr).queues = queues;
            (*ptr).commands = CommandQueue::new(queues.command_count);
            (*ptr).messages = MessageCursor::new(queues.message_count);
            (*ptr).log_cursor = LibosLogCursor::new();
            (*ptr).cc_state = ConfidentialComputeState::new();
            (*ptr).static_info = GspStaticConfigInfo::default();
            (*ptr).interfaces.bind(R620Interfaces::INITIAL);
        }
        ptr
    }

    /// Drains any pending async GSP-RM `msgq` events (e.g. Xid / MMU fault / RC_TRIGGERED) and logs them.
    #[inline(never)]
    pub fn drain_async_events(&mut self, bar0: &mut MappedBar0) {
        if !self.ready {
            return;
        }
        let mut n = 0u32;
        while n < 16 {
            match self.recv_msg_620(bar0, 0) {
                // The common receive path observes exceptions before
                // scratch reuse. The second tuple member is a length.
                Ok(Some(Msg620::Rpc(_, _))) => {}
                Ok(Some(Msg620::GmcApi(hdr, _))) => {
                    klog::record(b"GspGmc", u64::from(hdr.command), hdr.sequence, 0, 0);
                }
                _ => break,
            }
            n += 1;
        }
    }

    /// An observation for the DPC. Only a real consumer may update the cache.
    pub fn msgq_used(&self, bar0: &MappedBar0) -> u32 {
        let mut snapshot = self.messages;
        if snapshot.capacity() != 0 {
            snapshot.refresh(bar0.read32(NV_PGSP_QUEUE_TAIL_0));
        }
        snapshot.available()
    }

    /// Enqueue all pages or leave the device-visible head unchanged.
    #[inline(never)]
    fn enqueue_scratch_cmdq(
        &mut self,
        bar0: Option<&mut MappedBar0>,
        total: usize,
        pages: u32,
    ) -> Result<(), NvStatus> {
        // A failed send or a one-way ECC acknowledgement cannot renew this wait.
        self.enqueue_scratch_cmdq_timed(bar0, total, pages, true)?;
        self.cmdq_published_chunks = self.cmdq_published_chunks.wrapping_add(1);
        self.reply_spin = crate::hw_exec::wait_trial(crate::hw_exec::EXP_REPLY_SPIN);
        self.reply_spin_until_us = if self.reply_spin {
            nv_win_core::gpu::reply_wait::spin_until(
                spin_clock_us(),
                REPLY_SPIN_US.load(Ordering::Relaxed),
            )
        } else {
            0
        };
        Ok(())
    }

    /// `wait` false: a full ring is reported at once instead of after the
    /// one-second slot timer.
    fn enqueue_scratch_cmdq_timed(
        &mut self,
        bar0: Option<&mut MappedBar0>,
        total: usize,
        pages: u32,
        wait: bool,
    ) -> Result<(), NvStatus> {
        if pages == 0 || total.div_ceil(MSG_PAGE_BYTES) != pages as usize {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let frame = self
            .scratch
            .get(..total)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        let mut dma = QueueDma {
            shm: self
                .shm_dma
                .as_mut()
                .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?,
            layout: self.queues,
        };
        let mut port = Registers::commands(bar0, 0)?;
        let result = if wait {
            self.commands
                .send(&mut port, &mut dma, frame, &mut SlotTimer::default())
        } else {
            self.commands.send(
                &mut port,
                &mut dma,
                frame,
                &mut nv_win_core::gpu::gsp_queue::NoWait,
            )
        };
        if result == Err(NvStatus(3)) && self.commands.failures() == 1 {
            klog::record(
                b"GspTxWait",
                u64::from(pages),
                u64::from(self.commands.cursor().position()),
                u64::from(self.commands.cursor().cached_peer()),
                0,
            );
        }
        result
    }

    /// Enqueues one R620 MCTP+NVDM RM RPC into `shm` `cmdq` and optionally advances `NV_PGSP_QUEUE_HEAD_0`.
    #[inline(never)]
    fn push_rpc(
        &mut self,
        bar0: Option<&mut MappedBar0>,
        function: u32,
        payload: &[u8],
    ) -> Result<u32, NvStatus> {
        let seq = self.rpc_seq;
        let rpc = RpcHeader::request(function, payload.len() as u32, seq, 0);
        let (total, pages) = pack_message_620(
            &mut self.scratch,
            NVDM_TYPE_RM_RPC,
            &rpc,
            payload,
            false,
            None,
        )
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        // 1401b3550 commits the sequence before 1401b9e90, even
        // when an occupied ring prevents publication.
        self.rpc_seq = seq.wrapping_add(1);
        self.enqueue_scratch_cmdq(bar0, total, pages)?;
        Ok(seq)
    }

    /// Publish the ECC acknowledgements that are owed (621.47 1401b1f84 ->
    /// 1402fe090: function 0xCA, empty, no reply wait), one per event.
    /// Nothing is sent to a GSP-RM that is fatal or to a GPU that is gone:
    /// what is owed is dropped. The send never waits for a slot, so a receive
    /// with a zero or short timeout keeps its bound; with the ring full
    /// the acknowledgement stays owed and the next receive tries again.
    /// Uses the scratch page: call only when nothing in it is still read.
    #[inline(never)]
    fn flush_ecc_acks(&mut self, bar0: &mut MappedBar0) {
        while self.ecc_acks_owed != 0 {
            if self.refusal().is_some() {
                klog::record(b"GspEccDrop", u64::from(self.ecc_acks_owed), 0, 0, 0);
                self.ecc_acks_owed = 0;
                return;
            }
            let seq = self.rpc_seq;
            let rpc = RpcHeader::request(func::ECC_NOTIFIER_WRITE_ACK, 0, seq, 0);
            let sent =
                pack_message_620(&mut self.scratch, NVDM_TYPE_RM_RPC, &rpc, &[], false, None)
                    .map_err(|_| NvStatus::INVALID_ARGUMENT)
                    .and_then(|(total, pages)| {
                        self.enqueue_scratch_cmdq_timed(Some(bar0), total, pages, false)
                    });
            if sent.is_err() {
                // Not published: the sequence number is not spent.
                return;
            }
            self.rpc_seq = seq.wrapping_add(1);
            self.ecc_acks_owed -= 1;
            klog::record(b"GspEccAck", u64::from(seq), 1, 0, 0);
        }
    }

    /// Receives one R620 MCTP+NVDM message (`NVDM_TYPE_RM_RPC` or `NVDM_TYPE_GMCAPI`) from `shm`
    /// `msgq` into `self.scratch`.
    #[inline(never)]
    fn recv_msg_620(
        &mut self,
        bar0: &mut MappedBar0,
        timeout_us: u64,
    ) -> Result<Option<Msg620>, NvStatus> {
        // Before anything is received into the scratch page.
        if self.ecc_acks_owed != 0 {
            self.flush_ecc_acks(bar0);
        }
        let mut spun_us = 0u32;
        // The polling time belongs to the request, not to this slice of
        // its wait: callers wait in slices of at most 25 ms.
        let wait = ReplyWait::slice(now_us(), timeout_us, self.reply_spin_until_us);
        let mut dma = QueueDma {
            shm: self
                .shm_dma
                .as_mut()
                .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?,
            layout: self.queues,
        };
        let mut port = Registers::messages(bar0, 0)?;
        let mut subtype = 0;
        let length = loop {
            match receive_plaintext(
                &mut self.messages,
                &mut port,
                &mut dma,
                &mut self.scratch,
                &mut subtype,
            ) {
                Ok(n) if matches!(subtype, NVDM_TYPE_RM_RPC | NVDM_TYPE_GMCAPI) => break n,
                // 1401b2670 continues after an unhandled subtype. The page
                // is already consumed, including on later decode failures.
                Ok(_) => {
                    if wait.expired(now_us()) {
                        return Ok(None);
                    }
                    continue;
                }
                Err(NO_MESSAGE) => {}
                Err(status) => return Err(status),
            }
            if !self.reply_spin {
                // Default: 2 ms of 5 us stalls, then 1 ms sleeps.
                if wait.expired(now_us()) {
                    return Ok(None);
                }
                if spun_us < 2000 {
                    unsafe { crate::nt::KeStallExecutionProcessor(5) };
                    spun_us += 5;
                } else {
                    sleep_us(1000);
                }
                continue;
            }
            if timeout_us == 0 {
                return Ok(None);
            }
            match wait.step_at(now_us(), spin_clock_us().unwrap_or(u64::MAX)) {
                ReplyStep::Expired => return Ok(None),
                ReplyStep::Spin => {
                    // 1401b9f40: 1401c8122 (20 PAUSE), then 14011a300 before re-poll.
                    for _ in 0..REPLY_PAUSES {
                        core::hint::spin_loop();
                    }
                    if wait.expired(now_us()) {
                        return Ok(None);
                    }
                }
                ReplyStep::Sleep => sleep_us(1000),
            }
        };
        let msg = match unpack_raw_620(&self.scratch[..length], false) {
            Ok((NVDM_TYPE_RM_RPC, body)) => match RpcHeader::decode(body) {
                Ok(rpc) => {
                    let plen = (rpc.length as usize)
                        .saturating_sub(RPC_HEADER_BYTES)
                        .min(body.len().saturating_sub(RPC_HEADER_BYTES));
                    // All consumers, including intervening events received
                    // while waiting for synchronous RM replies, pass here.
                    // 1401b1500 / 1401b1557. These older event IDs
                    // fall through diagnostics in both dispatch modes.
                    if matches!(
                        rpc.function,
                        event::GSP_INIT_DONE | event::GSP_RUN_CPU_SEQUENCER
                    ) {
                        klog::record(
                            b"GspEvent",
                            u64::from(rpc.function),
                            u64::from(rpc.sequence),
                            u64::from(rpc.rpc_result),
                            0,
                        );
                    }
                    match RecoveryEvent::decode(&rpc, body) {
                        Ok(Some(fault)) => {
                            self.rc_events = self.rc_events.wrapping_add(1);
                            klog::record(
                                b"GspRc",
                                u64::from(fault.engine),
                                u64::from(fault.channel),
                                u64::from(fault.exception),
                                u64::from(rpc.sequence),
                            );
                            // The whole event, raw: which channel the
                            // firmware blamed, for which error, and the
                            // fault block where it carries one (issue 277).
                            let payload = &body[RPC_HEADER_BYTES..RPC_HEADER_BYTES + plen];
                            let w: [u32; 3] = fault_notice::words(payload);
                            klog::record(
                                b"GspRcA",
                                plen as u64,
                                u64::from(w[0]),
                                u64::from(w[1]),
                                u64::from(w[2]),
                            );
                            // The rest, three words a record: `GspRcW`
                            // with the index of its first word.
                            for (n, chunk) in payload
                                .chunks(12)
                                .enumerate()
                                .skip(1)
                                .take(fault_notice::RC_EXTRA_RECORDS)
                            {
                                let w: [u32; 3] = fault_notice::words(chunk);
                                klog::record(
                                    b"GspRcW",
                                    n as u64 * 3,
                                    u64::from(w[0]),
                                    u64::from(w[1]),
                                    u64::from(w[2]),
                                );
                            }
                            if fault.exception == 31 {
                                klog::record(
                                    b"GspFlt",
                                    fault.address,
                                    fault.address >> 32,
                                    u64::from(fault.fault_type),
                                    u64::from(fault.channel),
                                );
                            }
                        }
                        Err(_) => klog::record(
                            b"GspRcBad",
                            u64::from(rpc.sequence),
                            u64::from(rpc.length),
                            body.len() as u64,
                            0,
                        ),
                        Ok(None) if rpc.function == event::MMU_FAULT_QUEUED => {
                            klog::record(b"GspMmu", u64::from(rpc.sequence), plen as u64, 0, 0);
                            log_fault_registers(bar0);
                            self.fault_window.open(now_us());
                        }
                        Ok(None) => {}
                    }
                    let payload = &body[RPC_HEADER_BYTES..RPC_HEADER_BYTES + plen];
                    // An event no decoder reads, soon after a fault notice
                    // (issue 277): its id and first words, a bounded number.
                    if rpc.function != event::RC_TRIGGERED
                        && rpc.function != event::MMU_FAULT_QUEUED
                        && fault_notice::raw_worthy(rpc.function)
                        && matches!(
                            nv_win_core::gpu::gsp_event::decode_620(rpc.function, payload),
                            nv_win_core::gpu::gsp_event::Event620::Other
                        )
                        && self.fault_window.take(now_us())
                    {
                        let w: [u32; 2] = fault_notice::words(payload);
                        klog::record(
                            b"GspEvRaw",
                            u64::from(rpc.function),
                            plen as u64,
                            u64::from(w[0]),
                            u64::from(w[1]),
                        );
                    }
                    let kept = note_event(&rpc, payload);
                    match kept {
                        Kept::Lockdown(on) => self.lockdown = on,
                        Kept::Recovery(kind, value) => {
                            let known = self.recovery.apply(kind, value);
                            klog::record(
                                b"GspRecov",
                                u64::from(kind),
                                u64::from(value),
                                u64::from(self.recovery.action()),
                                u64::from(known),
                            );
                        }
                        Kept::Hotplug { data } => {
                            self.hotplug_events = self.hotplug_events.wrapping_add(1);
                            self.last_hotplug_data = data;
                        }
                        Kept::Nothing => {}
                    }
                    match nv_win_core::gpu::gsp_rpc::event_action(rpc.function) {
                        EventAction::None => Msg620::Rpc(rpc, plen),
                        EventAction::Fatal => {
                            if !self.health.fatal() {
                                klog::record(
                                    b"GspFatal",
                                    1,
                                    u64::from(rpc.function),
                                    u64::from(rpc.sequence),
                                    0,
                                );
                            }
                            self.health.set_fatal();
                            Msg620::Rpc(rpc, plen)
                        }
                        EventAction::AckEcc => {
                            // One acknowledgement per event, published
                            // from within the receive path with no reply
                            // wait and no wait for a ring slot. The send
                            // reuses the scratch page, so the event is
                            // returned without its payload.
                            self.ecc_acks_owed = self.ecc_acks_owed.saturating_add(1);
                            self.flush_ecc_acks(bar0);
                            Msg620::Rpc(rpc, 0)
                        }
                    }
                }
                Err(_) => {
                    klog::record(b"GspRpcEr", body.len() as u64, 0, 0, 0);
                    return Err(NvStatus::INVALID_DATA);
                }
            },
            Ok((NVDM_TYPE_GMCAPI, body)) => match GmcApiHeader::decode(body) {
                Ok(hdr) => {
                    let plen =
                        (hdr.size as usize).min(body.len().saturating_sub(GMCAPI_HEADER_BYTES));
                    // Diagnostic only (issue 277): what the fault notice
                    // carried and what the fault registers hold. Nothing
                    // is written and no consumer changes its course.
                    if let Some(notice) = fault_notice::decode(
                        hdr.command_id(),
                        hdr.is_response(),
                        hdr.size,
                        &body[GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + plen],
                    ) {
                        let w = notice.words;
                        klog::record(
                            b"GspMmuQ",
                            u64::from(notice.size),
                            u64::from(w[0]),
                            u64::from(w[1]),
                            u64::from(w[2]),
                        );
                        klog::record(
                            b"GspMmuQ2",
                            u64::from(w[3]),
                            u64::from(w[4]),
                            u64::from(w[5]),
                            u64::from(w[6]),
                        );
                        log_fault_registers(bar0);
                        self.fault_window.open(now_us());
                    } else if !hdr.is_response() && self.fault_window.take(now_us()) {
                        // Any other unsolicited GMCAPI message in the window.
                        let w: [u32; 2] = fault_notice::words(
                            &body[GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + plen],
                        );
                        klog::record(
                            b"GspGmcRaw",
                            u64::from(hdr.command_id()),
                            u64::from(hdr.size),
                            u64::from(w[0]),
                            u64::from(w[1]),
                        );
                    }
                    Msg620::GmcApi(hdr, plen)
                }
                Err(_) => {
                    klog::record(b"GspGmcBad", body.len() as u64, 0, 0, 0);
                    return Err(NvStatus::INVALID_DATA);
                }
            },
            _ => return Err(NvStatus::INVALID_DATA),
        };
        Ok(Some(msg))
    }

    /// Writes the raw LibOS `LOGINIT` / `LOGINTR` / `LOGRM` rings to
    /// `\SystemRoot\Temp\nvwin_gsplog_{init,intr,rm}.bin` for offline decoding
    /// (`tools/decode_gsp_logs.py`). Must run before the DMA buffers are released.
    #[inline(never)]
    fn dump_libos_logs(&self) {
        const INIT: &[u16] = &klog::ascii_utf16(b"\\SystemRoot\\Temp\\nvwin_gsplog_init.bin\0");
        const INTR: &[u16] = &klog::ascii_utf16(b"\\SystemRoot\\Temp\\nvwin_gsplog_intr.bin\0");
        const RM: &[u16] = &klog::ascii_utf16(b"\\SystemRoot\\Temp\\nvwin_gsplog_rm.bin\0");
        let mut st = [1i32; 3];
        for (i, (path, buf)) in [
            (INIT, self.log_init_dma.as_ref()),
            (INTR, self.log_intr_dma.as_ref()),
            (RM, self.log_rm_dma.as_ref()),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(d) = buf {
                st[i] =
                    unsafe { klog::write_blob_to_file(path, d.as_ptr(), LIBOS_LOG_BYTES as usize) };
            }
        }
        klog::record(
            b"GspLogDmp",
            u64::from(st[0] as u32),
            u64::from(st[1] as u32),
            u64::from(st[2] as u32),
            LIBOS_LOG_BYTES,
        );
    }

    /// Dumps key FSP / GSP / WPR2 / queue / log diagnostic registers to `klog`.
    #[inline(never)]
    fn log_hw_state(&self, tag: &[u8], bar0: &mut MappedBar0) {
        let cmd_w = u64::from(bar0.read32(NV_PGSP_QUEUE_HEAD_0));
        let cmd_r = u64::from(bar0.read32(NV_PGSP_CMDQ_TAIL_0));
        let msg_w = u64::from(bar0.read32(NV_PGSP_QUEUE_TAIL_0));
        let msg_r = u64::from(bar0.read32(NV_PGSP_MSGQ_TAIL_0));
        klog::record(
            tag,
            u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
            u64::from(bar0.read32(NV_PGSP_FALCON_HWCFG2)),
            u64::from(bar0.read32(NV_PGSP_FALCON_MAILBOX0)),
            u64::from(bar0.read32(NV_PGSP_FALCON_MAILBOX1)),
        );
        klog::record(
            b"GspWprQ",
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_LO)),
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_HI)),
            (cmd_r << 16) | cmd_w,
            (msg_r << 16) | msg_w,
        );
        // Log LibOS LOGINIT / LOGRM put pointers (first u64 of each log buffer).
        let log_init_put = self.log_init_dma.as_ref().map_or(0u64, |d| unsafe {
            ptr::read_volatile(d.as_ptr().cast::<u64>())
        });
        let log_rm_put = self.log_rm_dma.as_ref().map_or(0u64, |d| unsafe {
            ptr::read_volatile(d.as_ptr().cast::<u64>())
        });
        klog::record(
            b"GspLogPut",
            log_init_put,
            log_rm_put,
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2)),
            u64::from(bar0.read32(0x0011_0804)),
        );
        if log_init_put > 0
            && let Some(d) = self.log_init_dma.as_ref()
        {
            let p = d.as_ptr();
            // Contiguous LOGINIT ring starts at +0x0008 right after the put pointer (+0x0000).
            let w0 = unsafe { ptr::read_volatile(p.add(0x0008).cast::<u64>()) };
            let w1 = unsafe { ptr::read_volatile(p.add(0x0010).cast::<u64>()) };
            let w2 = unsafe { ptr::read_volatile(p.add(0x0018).cast::<u64>()) };
            let w3 = unsafe { ptr::read_volatile(p.add(0x0020).cast::<u64>()) };
            klog::record_u64x2(b"GspLogI0", w0, w1);
            klog::record_u64x2(b"GspLogI1", w2, w3);
        }
        if let Some(wm) = self.wpr_meta_dma.as_ref() {
            let p = wm.as_ptr();
            let wpr_start = unsafe { ptr::read_volatile(p.add(0x70).cast::<u64>()) };
            let wpr_end = unsafe { ptr::read_volatile(p.add(0xa8).cast::<u64>()) };
            let fb_sz = unsafe { ptr::read_volatile(p.add(0xb0).cast::<u64>()) };
            let verified = unsafe { ptr::read_volatile(p.add(0xf8).cast::<u64>()) };
            let frts_off_out = unsafe { ptr::read_volatile(p.add(0x98).cast::<u64>()) };
            let gsp_off_out = unsafe { ptr::read_volatile(p.add(0x88).cast::<u64>()) };
            klog::record_u64x2(b"GspWm0", wpr_start, wpr_end);
            klog::record_u64x2(b"GspWm1", fb_sz, verified);
            klog::record_u64x2(b"GspWm2", gsp_off_out, frts_off_out);
        }
        if let Some(fs) = self.frts_sysmem_dma.as_ref() {
            let p = fs.as_ptr();
            let q0 = unsafe { ptr::read_volatile(p.cast::<u64>()) };
            let q1 = unsafe { ptr::read_volatile(p.add(8).cast::<u64>()) };
            let mut nz = 0u64;
            let mut off = 0usize;
            while off < fs.size() {
                if unsafe { ptr::read_volatile(p.add(off).cast::<u64>()) } != 0 {
                    nz += 1;
                }
                off += 8;
            }
            klog::record_u64x2(b"GspFrts0", q0, q1);
            klog::record_u64x2(b"GspFrts1", fs.phys_addr(), nz);
        }
        klog::record(
            b"GspDbg0",
            u64::from(bar0.read32(0x0011_165c)), // NV_PGSP_RISCV_BR_RETCODE
            u64::from(bar0.read32(0x0011_0094)), // NV_PGSP_FALCON_DEBUGINFO
            u64::from(bar0.read32(0x0011_00d0)), // NV_PGSP_FALCON_EXCI
            u64::from(bar0.read32(0x0011_0240)), // NV_PGSP_FALCON_SCTL
        );
        klog::record(
            b"GspFspSc",
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2)),
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 4)),
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 8)),
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 12)),
        );
        klog::record(
            b"GspScr0",
            u64::from(bar0.read32(0x0011_0804)),
            u64::from(bar0.read32(0x0011_0808)),
            u64::from(bar0.read32(0x0011_080c)),
            u64::from(bar0.read32(0x0011_0810)),
        );
        klog::record(
            b"GspErr0",
            u64::from(bar0.read32(0x0000_14dc)), // NV_PBUS_VBIOS_SCRATCH (kfspDumpDebugState)
            u64::from(bar0.read32(0x0000_14fc)), // NV_PBUS_VBIOS_SCRATCH
            u64::from(bar0.read32(0x0011_0040)),
            u64::from(bar0.read32(0x0011_0044)),
        );
        // Dump first 4 telemetry words from 0x8aa374/0x8aa378 (`kfspDumpDebugState_GB202` 0x140bb5e83).
        let mut t = [0u32; 4];
        for (i, slot) in t.iter_mut().enumerate() {
            bar0.write32(0x008a_a374, 0x50 + (i as u32));
            *slot = bar0.read32(0x008a_a378);
        }
        klog::record(
            b"GspTel0",
            u64::from(t[0]),
            u64::from(t[1]),
            u64::from(t[2]),
            u64::from(t[3]),
        );
        klog::record(
            b"GspPmc0",
            u64::from(bar0.read32(0x0000_0600)),
            u64::from(bar0.read32(0x0000_0604)),
            u64::from(bar0.read32(0x0011_0080)), // NV_PGSP_FALCON_OS
            u64::from(bar0.read32(0x0011_1660)),
        );
        if let Some(bl) = self.bootloader_dma.as_ref() {
            let b0 = unsafe { ptr::read_volatile(bl.as_ptr().cast::<u64>()) };
            let s0 = self.signature_dma.as_ref().map_or(0, |s| unsafe {
                ptr::read_volatile(s.as_ptr().cast::<u64>())
            });
            klog::record_u64x2(b"GspBlSig", b0, s0);
        }
        klog::record(
            b"GspCcatQ",
            u64::from(bar0.read32(0x0011_0c38)),
            u64::from(bar0.read32(0x0011_0c3c)),
            u64::from(bar0.read32(0x0011_0108)), // NV_PGSP_FALCON_HWCFG
            u64::from(bar0.read32(0x0011_012c)), // NV_PGSP_FALCON_HWCFG1
        );
        if let Some(cr) = self.crash_report_dma.as_ref() {
            let p = cr.as_ptr();
            let c0 = unsafe { ptr::read_volatile(p.cast::<u64>()) };
            let c1 = unsafe { ptr::read_volatile(p.add(8).cast::<u64>()) };
            let c2 = unsafe { ptr::read_volatile(p.add(16).cast::<u64>()) };
            let c3 = unsafe { ptr::read_volatile(p.add(24).cast::<u64>()) };
            klog::record_u64x2(b"GspCr0", c0, c1);
            klog::record_u64x2(b"GspCr1", c2, c3);
        }
    }

    /// Cleanly tears down a live `GB202` GSP-RM session (`UNLOADING_GUEST_DRIVER` -> wait HALTED)
    /// and frees DMA only once GSP RISC-V is confirmed halted (preventing DMA-after-free).
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding exclusive ownership of `self`
    /// (GSP lock held, no concurrent RPC senders) with a valid mapped or unmapped `bar0`.
    #[inline(never)]
    pub unsafe fn stop_live(&mut self, bar0: &mut MappedBar0) {
        if !self.fsp_sent && !self.ready {
            self.release_dma();
            return;
        }
        // A failed start or earlier Stop may already have unmapped
        // BAR0. The fallback all-ones read is not a removal observation.
        if !bar0.contains32(0) {
            return;
        }
        if bar0.read32(0) == u32::MAX {
            self.ready = false;
            self.fsp_sent = false;
            self.release_dma();
            return;
        }
        let cpuctl = bar0.read32(NV_PGSP_RISCV_CPUCTL);
        let gsp_active = cpuctl != u32::MAX && (cpuctl & RISCV_CPUCTL_ACTIVE) != 0;
        self.stop_readings(bar0);
        let refused = self.refusal();
        if let Some(status) = refused {
            // Nothing is sent to a GSP-RM marked fatal or to a GPU that
            // is gone; the halt check below still decides about the DMA.
            klog::record(b"GspUnlSkip", u64::from(status.0), 0, 0, 0);
            self.ready = false;
        }
        if refused.is_none()
            && (self.ready || (self.fsp_sent && self.shm_dma.is_some() && gsp_active))
        {
            // R620 (`621.01` `0x1401ba4eb`): `GMCAPI_CMD_GSP_UNLOAD (0x0001_0004)` with 8-byte
            // `0u64` flags payload cleanly shuts down GSP-RM, tears down WPR2, and halts RISC-V.
            zero_bytes(&mut self.wire_buf[..8]);
            let unloading = self.push_wire_gmcapi(Some(bar0), gmcapi_cmd::GSP_UNLOAD, 8, 0);
            let dl = now_us().saturating_add(5_000_000);
            while now_us() < dl {
                if let Ok(Some(Msg620::GmcApi(hdr, _))) = self.recv_msg_620(bar0, 5000)
                    && hdr.command_id() == gmcapi_cmd::GSP_UNLOAD
                    && unloading == Ok(hdr.sequence)
                {
                    klog::record(
                        b"GspUnlRx",
                        u64::from(hdr.command),
                        u64::from(hdr.param),
                        hdr.sequence,
                        0,
                    );
                }
                let cpuctl = bar0.read32(NV_PGSP_RISCV_CPUCTL);
                if cpuctl != u32::MAX && (cpuctl & RISCV_CPUCTL_HALTED) != 0 {
                    break;
                }
                sleep_us(2_000);
            }
            self.ready = false;
        }
        let mut halted = false;
        let dl = now_us().saturating_add(2_000_000);
        while now_us() < dl {
            let cpuctl = bar0.read32(NV_PGSP_RISCV_CPUCTL);
            if cpuctl != u32::MAX && (cpuctl & RISCV_CPUCTL_HALTED) != 0 {
                halted = true;
                break;
            }
            sleep_us(2_000);
        }
        klog::record(
            b"GspUnload",
            u64::from(halted),
            u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_LO)),
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_HI)),
        );
        self.ecc_acks_owed = 0;
        if halted {
            // The next start boots GSP-RM again and begins a new count.
            // A processor that did not stop is still the same firmware:
            // its fatal state stays, so nothing more is sent to it.
            self.health = nv_win_core::gpu::gsp_rpc::SessionHealth::new();
            self.recovery = nv_win_core::gpu::gsp_event::RecoveryFlags::new();
            self.lockdown = false;
            fsp::program_sysmem_flush(bar0, 0);
            self.fsp_sent = false;
            self.release_dma();
        } else {
            // Keep DMA pinned rather than freeing memory while GSP could still touch it.
            klog::record(b"GspLeakDm", 1, 0, 0, 0);
            self.phase = BootPhase::Reset;
        }
    }

    /// GSP-RM unload for a shutdown or restart (621.47 140123820 ->
    /// 1401badc0 with mode 0): `GSP_UNLOAD` with flags 8 is sent and no
    /// reply is waited for; the only wait is for the processor to report
    /// itself suspended (mailbox 0 bit 31, 14096fff0) or halted, and it is
    /// bounded. A failure is recorded and never returned: the power DDI
    /// succeeds whatever GSP-RM does. The DMA stays allocated; a later
    /// StopDevice releases it through `stop_live` once the halt is seen.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding exclusive ownership of `self`
    /// (GSP lock held) during system shutdown/power-down with a valid `bar0`.
    #[inline(never)]
    pub unsafe fn shutdown_unload(&mut self, bar0: &mut MappedBar0) {
        const SUSPENDED: u32 = 1 << 31;
        const WAIT_US: u64 = 3_000_000;
        if !self.ready {
            return;
        }
        if !bar0.contains32(0) {
            self.ready = false;
            return;
        }
        if bar0.read32(0) == u32::MAX {
            unsafe { Self::mark_gone(self) };
        }
        self.stop_readings(bar0);
        self.ready = false;
        if let Some(status) = self.refusal() {
            klog::record(b"GspShutSkip", u64::from(status.0), 0, 0, 0);
            return;
        }
        let before = bar0.read32(NV_PGSP_FALCON_MAILBOX0);
        let flags = nv_win_core::gpu::gsp_rpc::gmcapi_cmd::UNLOAD_SHUTDOWN;
        self.wire_buf[..8].copy_from_slice(&flags.to_le_bytes());
        let sent = self.push_wire_gmcapi(Some(bar0), gmcapi_cmd::GSP_UNLOAD, 8, 0);
        let start = now_us();
        let dl = start.saturating_add(WAIT_US);
        let mut done = 0u64;
        while sent.is_ok() && now_us() < dl {
            // Events keep arriving until the processor stops; reading
            // them keeps the ring from filling.
            let _ = self.recv_msg_620(bar0, 2000);
            let cpuctl = bar0.read32(NV_PGSP_RISCV_CPUCTL);
            let mailbox = bar0.read32(NV_PGSP_FALCON_MAILBOX0);
            if cpuctl == u32::MAX && mailbox == u32::MAX {
                done = 3;
                break;
            }
            if cpuctl != u32::MAX && cpuctl & RISCV_CPUCTL_HALTED != 0 {
                done = 2;
                break;
            }
            // A value that was already set before the request proves
            // nothing about this unload.
            if mailbox != u32::MAX && mailbox & SUSPENDED != 0 && before & SUSPENDED == 0 {
                done = 1;
                break;
            }
            sleep_us(2_000);
        }
        klog::record(
            b"GspShut",
            done | (u64::from(sent.is_err()) << 8),
            u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
            (u64::from(before) << 32) | u64::from(bar0.read32(NV_PGSP_FALCON_MAILBOX0)),
            now_us().saturating_sub(start),
        );
    }

    /// Releases the temporary `ucodes_ga10x.bin` Radix3 DMA buffers (freed right after
    /// configuration binding at 1401b9e39, or on full session teardown).
    #[inline(never)]
    fn release_ucodes_dma(&mut self) {
        let mut i = 0usize;
        while i < MAX_UCODES_RUNS {
            if let Some(mut d) = self.ucodes_runs[i].take() {
                d.free();
            }
            self.ucodes_page_runs[i] = PageRun::new(0, 0);
            i += 1;
        }
        self.ucodes_run_count = 0;
        if let Some(mut d) = self.ucodes_radix3_dma.take() {
            d.free();
        }
    }

    /// Drop incomplete host staging only while the device cannot own it.
    /// A failed StartDevice can be followed by another StartDevice without
    /// intervening RemoveDevice.
    pub(crate) fn release_inactive(&mut self) {
        if !self.fsp_sent && !self.ready {
            self.release_dma();
        }
    }

    #[inline(never)]
    fn release_dma(&mut self) {
        self.ready = false;
        self.forget_session_facts();
        self.fsp_sent = false;
        self.phase = BootPhase::Reset;
        self.static_info = GspStaticConfigInfo::default();
        self.internal_subdevice = 0;
        self.hotplug_event_handle = 0;
        self.hotplug_event_unresolved = false;
        self.hotplug_registered = false;
        self.hotplug_events = 0;
        self.last_hotplug_data = 0;
        self.internal_disp_common = 0;
        self.disp_common_unresolved = false;
        self.internal_zbc_clear = 0;
        self.zbc_clear_unresolved = false;
        self.internal_i2c = 0;
        self.i2c_unresolved = false;
        self.r620_engines = None;
        self.config.clear();
        self.commands = CommandQueue::new(0);
        self.messages = MessageCursor::new(0);
        self.release_ucodes_dma();
        let mut i = 0usize;
        while i < MAX_IMAGE_RUNS {
            if let Some(mut d) = self.image_runs[i].take() {
                d.free();
            }
            self.page_runs[i] = PageRun::new(0, 0);
            i += 1;
        }
        self.image_run_count = 0;
        if let Some(mut d) = self.shm_dma.take() {
            d.free();
        }
        self.rusd_polling = false;
        self.rusd_dma = None;
        if let Some(mut d) = self.rmargs_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.rmargs_shared_page_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.libos_args_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_init_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_intr_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_rm_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_mnoc_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_dbg_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_root_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_rmon_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.log_krnl_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.radix3_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.signature_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.bootloader_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.wpr_meta_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.fmc_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.fmc_args_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.sysmem_flush_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.oom_report_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.crash_report_dma.take() {
            d.free();
        }
        if let Some(mut d) = self.frts_sysmem_dma.take() {
            d.free();
        }
    }

    /// Destroys a NonPagedPool `GspRuntimeSession` pointer safely.
    ///
    /// # Safety
    ///
    /// `ptr` must be null or a pointer returned by [`Self::alloc_uninit`] with no
    /// remaining aliases or in-flight callers; must be called at `IRQL <= DISPATCH_LEVEL`.
    #[inline(never)]
    pub unsafe fn destroy(ptr: *mut Self) {
        if !ptr.is_null() {
            unsafe {
                // Only free DMA if `stop_live` already cleared `fsp_sent`.
                if !(*ptr).fsp_sent {
                    (*ptr).release_dma();
                }
                ExFreePoolWithTag(ptr.cast(), NVWIN_POOL_TAG);
            }
        }
    }

    /// Live `GB202` (RTX 5090) FSP CoT -> WPR2 -> LibOS3 -> R620 MCTP -> GSP-RM bring-up.
    #[inline(never)]
    pub(crate) unsafe fn try_start_live(
        &mut self,
        bar0: &mut MappedBar0,
        identity: ProbedIdentity,
        bar0_info: PciResourceBar,
        bar1_info: PciResourceBar,
        bar2_info: PciResourceBar,
        board: &BootBoard,
    ) -> Result<(), NvStatus> {
        if self.fsp_sent || self.ready {
            return Err(NvStatus::STATE_IN_USE);
        }
        self.release_dma();
        self.health = nv_win_core::gpu::gsp_rpc::SessionHealth::new();
        self.reply_spin = false;
        self.reply_spin_until_us = 0;
        self.ecc_acks_owed = 0;
        self.recovery = nv_win_core::gpu::gsp_event::RecoveryFlags::new();
        self.lockdown = false;
        self.gone
            .store(false, core::sync::atomic::Ordering::Release);

        // Pre-flight WPR2 guard (`kgspIsWpr2Up_GH100`, `621.01` `0x140955850`): if WPR2 is
        // already locked from an abnormal prior shutdown, FSP will refuse a second CoT.
        if identity.gsp_firmware.is_none() || identity.arch_family != ArchFamily::Blackwell2 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if is_wpr2_up(bar0) {
            klog::record(
                b"GspWprUp",
                u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_LO)),
                u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_HI)),
                u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
                u64::from(bar0.read32(NV_PGSP_FALCON_HWCFG2)),
            );
            return Err(NvStatus::STATE_IN_USE);
        }

        // Consumer/workstation `GB202` (`ArchFamily::Blackwell2`) does not run Hopper/Blackwell1
        // hardware Confidential Compute mode; select `.fwsignature_gb20x` (non-CC).
        let _ = bar0.read32(NV_PFB_PRI_MMU_CC_CTL);
        self.cc_state.hw_cc_enabled = false;

        // 1. Load staged DriverStore firmware blobs (gsp_ga10x.bin, bootloader_gb202.bin, fmc_gb202.bin).
        let fw_buf = match unsafe { load_driver_store_gsp(identity.arch_family) } {
            Ok(b) => b,
            Err(nt) => {
                klog::record(b"GspNoFw", u64::from(nt.raw() as u32), 1, 0, 0);
                return Err(NvStatus::OBJECT_NOT_FOUND);
            }
        };
        let bl_buf = match unsafe { load_driver_store_bootloader_gb202() } {
            Ok(b) => b,
            Err(nt) => {
                klog::record(b"GspNoFw", u64::from(nt.raw() as u32), 2, 0, 0);
                return Err(NvStatus::OBJECT_NOT_FOUND);
            }
        };
        let fmc_buf = match unsafe { load_driver_store_fmc_gb202() } {
            Ok(b) => b,
            Err(nt) => {
                klog::record(b"GspNoFw", u64::from(nt.raw() as u32), 3, 0, 0);
                return Err(NvStatus::OBJECT_NOT_FOUND);
            }
        };

        let img = GspElfImage::parse(
            fw_buf.as_slice(),
            ArchFamily::Blackwell2,
            self.cc_state.hw_cc_enabled,
        )
        .map_err(|_| NvStatus::INVALID_DATA)?;
        let (bl_img, bl_code_off, bl_data_off, bl_manifest_off) =
            parse_riscv_bootloader(bl_buf.as_slice()).map_err(|_| NvStatus::INVALID_DATA)?;
        let loader = wpr::Bootloader {
            bytes: u32::try_from(bl_img.len()).map_err(|_| NvStatus::INVALID_DATA)?,
            code: bl_code_off,
            data: bl_data_off,
            manifest: bl_manifest_off,
        };
        let fmc = fsp::parse_fmc(fmc_buf.as_slice()).map_err(|_| NvStatus::INVALID_DATA)?;

        klog::record(
            b"GspFwOk",
            img.fw_image.len() as u64,
            img.signature.len() as u64,
            bl_img.len() as u64,
            fmc.image.len() as u64,
        );

        // 2. Allocate & program sysmem flush page (`FBHUB0_FLUSH_SYSMEM_HI/LO`).
        let boot_max_phys = 0xffff_ffffu64;
        self.sysmem_flush_dma = unsafe {
            DmaAllocation::alloc_coherent(GSP_PAGE as usize, boot_max_phys)
                .or_else(|| DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS))
        };
        let Some(flush_dma) = self.sysmem_flush_dma.as_ref().map(|d| d.phys_addr()) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };
        fsp::program_sysmem_flush(bar0, flush_dma);

        // 3. Stage RISC-V bootloader into coherent DMA.
        let bl_alloc_len = align_up(bl_img.len() as u64, GSP_PAGE) as usize;
        self.bootloader_dma = unsafe {
            DmaAllocation::alloc_coherent(bl_alloc_len, boot_max_phys)
                .or_else(|| DmaAllocation::alloc_coherent(bl_alloc_len, DEFAULT_DMA_MAX_PHYS))
        };
        let Some(bl_dma_addr) = self.bootloader_dma.as_mut().map(|d| {
            unsafe { copy_to_dma(d.as_mut_ptr(), bl_img) };
            d.phys_addr()
        }) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };

        // 4. Stage `.fwimage` (~18 MiB) in 1 MiB coherent runs + build 3-level Radix3 page tables.
        let radix3 =
            GspRadix3Layout::compute(img.fw_image.len() as u64).ok_or(NvStatus::INVALID_DATA)?;
        let runs = img.fw_image.len().div_ceil(IMAGE_RUN_BYTES);
        if runs == 0 || runs > MAX_IMAGE_RUNS {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        for run in 0..runs {
            let off = run * IMAGE_RUN_BYTES;
            let raw_len = (img.fw_image.len() - off).min(IMAGE_RUN_BYTES);
            let alloc_len = align_up(raw_len as u64, GSP_PAGE) as usize;
            let Some(mut d) = (unsafe {
                DmaAllocation::alloc_coherent(alloc_len, boot_max_phys)
                    .or_else(|| DmaAllocation::alloc_coherent(alloc_len, DEFAULT_DMA_MAX_PHYS))
            }) else {
                klog::record(b"GspImgOom", run as u64, alloc_len as u64, 0, 0);
                self.release_dma();
                return Err(NvStatus::INSUFFICIENT_RESOURCES);
            };
            unsafe { copy_to_dma(d.as_mut_ptr(), &img.fw_image[off..off + raw_len]) };
            self.page_runs[run] = PageRun::new(d.phys_addr(), alloc_len as u64);
            self.image_runs[run] = Some(d);
            self.image_run_count = run + 1;
        }
        self.radix3_dma = unsafe {
            DmaAllocation::alloc_coherent(radix3.pt_bytes as usize, boot_max_phys).or_else(|| {
                DmaAllocation::alloc_coherent(radix3.pt_bytes as usize, DEFAULT_DMA_MAX_PHYS)
            })
        };
        let Some(radix3_addr) = self.radix3_dma.as_mut().and_then(|d| {
            let phys = d.phys_addr();
            radix3
                .build_page_tables(
                    unsafe { d.as_bytes_mut() },
                    phys,
                    &self.page_runs[..self.image_run_count],
                )
                .map(|()| phys)
        }) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };

        // 5. Stage `.fwsignature_gb20x` (4 KiB) into coherent DMA.
        let sig_len = align_up(img.signature.len() as u64, 256);
        let sig_alloc_len = align_up(sig_len, GSP_PAGE) as usize;
        self.signature_dma = unsafe {
            DmaAllocation::alloc_coherent(sig_alloc_len, boot_max_phys)
                .or_else(|| DmaAllocation::alloc_coherent(sig_alloc_len, DEFAULT_DMA_MAX_PHYS))
        };
        let Some(sig_addr) = self.signature_dma.as_mut().map(|d| {
            unsafe { copy_to_dma(d.as_mut_ptr(), img.signature) };
            d.phys_addr()
        }) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };

        // 5b. Stage optional R620 `ucodes_ga10x.bin` (~53.5 MiB) into 1 MiB coherent runs + Radix3
        // (`RMARGS + 0x98/+0xa0`, matching `621.01` `0x1401b1335`, released after successful binding).
        let (ucodes_radix3_addr, ucodes_size) = self.stage_ucodes_radix3();

        let mut policy = wpr::WprConfig::default();
        let (wpr_meta_addr, libos_pa) = self.stage_libos_and_wpr_meta(
            img.fw_image.len() as u64,
            radix3_addr,
            bl_dma_addr,
            loader,
            sig_addr,
            sig_len,
            bar0,
            &mut policy,
            ucodes_radix3_addr,
            ucodes_size,
        )?;

        // 8. Stage GSP-FMC image + `GSP_FMC_BOOT_PARAMS` (256 B) into coherent DMA.
        let fmc_alloc_len = align_up(fmc.image.len() as u64, GSP_PAGE) as usize;
        self.fmc_dma =
            unsafe { DmaAllocation::alloc_coherent(fmc_alloc_len, DEFAULT_DMA_MAX_PHYS) };
        self.fmc_args_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        let (Some(image), Some(args)) = (self.fmc_dma.as_mut(), self.fmc_args_dma.as_mut()) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };
        let fmc_addr = image.phys_addr();
        let fmc_args_addr = args.phys_addr();
        // SAFETY: newly allocated, still private to the startup thread.
        unsafe { copy_to_dma(image.as_mut_ptr(), fmc.image) };
        // This is the fresh A00/A88 path. The session has no optional
        // FMC providers yet. Preserve the writer's status on rejection.
        if let Err(status) = FmcPolicy::default().write(
            true,
            Some(unsafe { args.as_bytes_mut() }),
            FmcDescriptors::ordinary(wpr_meta_addr, libos_pa),
            core::convert::identity,
            None::<fn() -> u64>,
        ) {
            self.release_dma();
            return Err(status);
        }

        // 9. Pre-queue R620 `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`) into `shm` `cmdq`.
        self.queue_boot_sysinfo_and_registry(bar0, bar0_info, bar1_info, bar2_info, board)?;

        // Start the GSP and bind the R620 GMCAPI initialization response.
        let res = self.execute_fsp_and_gsp_handshake(bar0, &fmc, fmc_addr, fmc_args_addr);
        if res.is_err() && self.fsp_sent {
            // Immediately attempt clean GSP-RM unload (`UNLOADING_GUEST_DRIVER`) so a partial
            // boot never leaves WPR2 locked on the GPU.
            unsafe { self.stop_live(bar0) };
        }
        res
    }

    /// Stages `\SystemRoot\System32\drivers\ucodes_ga10x.bin` into 1 MiB coherent DMA runs and a
    /// 3-level Radix3 page table (`RMARGS + 0x98/+0xa0`), returning `(radix3_pa, bytes)` or `(0, 0)`.
    #[inline(never)]
    fn stage_ucodes_radix3(&mut self) -> (u64, u64) {
        let Ok(uc_buf) = (unsafe { load_driver_store_ucodes_ga10x() }) else {
            klog::record(b"GspUcNo", 0, 0, 0, 0);
            return (0, 0);
        };
        let bytes = uc_buf.as_slice();
        let Some(r3) = GspRadix3Layout::compute(bytes.len() as u64) else {
            return (0, 0);
        };
        let runs = bytes.len().div_ceil(IMAGE_RUN_BYTES);
        if runs == 0 || runs > MAX_UCODES_RUNS {
            return (0, 0);
        }
        for run in 0..runs {
            let off = run * IMAGE_RUN_BYTES;
            let raw_len = (bytes.len() - off).min(IMAGE_RUN_BYTES);
            let alloc_len = align_up(raw_len as u64, GSP_PAGE) as usize;
            let Some(mut d) =
                (unsafe { DmaAllocation::alloc_coherent(alloc_len, DEFAULT_DMA_MAX_PHYS) })
            else {
                klog::record(b"GspUcOom", run as u64, alloc_len as u64, 0, 0);
                self.release_ucodes_dma();
                return (0, 0);
            };
            unsafe { copy_to_dma(d.as_mut_ptr(), &bytes[off..off + raw_len]) };
            self.ucodes_page_runs[run] = PageRun::new(d.phys_addr(), alloc_len as u64);
            self.ucodes_runs[run] = Some(d);
            self.ucodes_run_count = run + 1;
        }
        self.ucodes_radix3_dma =
            unsafe { DmaAllocation::alloc_coherent(r3.pt_bytes as usize, DEFAULT_DMA_MAX_PHYS) };
        let Some(r3_pa) = self.ucodes_radix3_dma.as_mut().and_then(|d| {
            let phys = d.phys_addr();
            r3.build_page_tables(
                unsafe { d.as_bytes_mut() },
                phys,
                &self.ucodes_page_runs[..self.ucodes_run_count],
            )
            .map(|()| phys)
        }) else {
            self.release_ucodes_dma();
            return (0, 0);
        };
        klog::record_u64x2(b"GspUcOk", r3_pa, bytes.len() as u64);
        (r3_pa, bytes.len() as u64)
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn stage_libos_and_wpr_meta(
        &mut self,
        fw_image_len: u64,
        radix3_addr: u64,
        bl_dma_addr: u64,
        loader: wpr::Bootloader,
        sig_addr: u64,
        sig_len: u64,
        bar0: &MappedBar0,
        policy: &mut wpr::WprConfig,
        ucodes_radix3_addr: u64,
        ucodes_size: u64,
    ) -> Result<(u64, u64), NvStatus> {
        // 6. Allocate & populate all 8 R620 LibOS3 contiguous log rings (`LOGINIT`/`LOGINTR`/
        // `LOGRM`/`LOGMNOC`/`LOGDBG`/`LOGROOT`/`LOGRMON`/`LOGKRNL`), `shm` queues, `RMARGS`,
        // `OOMRPT`, and `libos_args` (exact 10-entry table matching live `621.01`).
        self.log_init_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.log_intr_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.log_rm_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.log_mnoc_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.log_dbg_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.log_root_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.log_rmon_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.log_krnl_dma = unsafe {
            DmaAllocation::alloc_coherent(LIBOS_LOG_BYTES as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.queues = Queues::r620(R620QueueConfig::default());
        self.commands = CommandQueue::new(self.queues.command_count);
        self.messages = MessageCursor::new(self.queues.message_count);
        self.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(self.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        self.rmargs_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.rmargs_shared_page_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.libos_args_dma =
            unsafe { DmaAllocation::alloc_uncached(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.oom_report_dma =
            unsafe { DmaAllocation::alloc_coherent(0x4000, DEFAULT_DMA_MAX_PHYS) };
        self.crash_report_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };

        let (
            Some(log_init),
            Some(log_intr),
            Some(log_rm),
            Some(log_mnoc),
            Some(log_dbg),
            Some(log_root),
            Some(log_rmon),
            Some(log_krnl),
        ) = (
            self.log_init_dma.as_ref(),
            self.log_intr_dma.as_ref(),
            self.log_rm_dma.as_ref(),
            self.log_mnoc_dma.as_ref(),
            self.log_dbg_dma.as_ref(),
            self.log_root_dma.as_ref(),
            self.log_rmon_dma.as_ref(),
            self.log_krnl_dma.as_ref(),
        )
        else {
            klog::record(b"GspShmOom", LIBOS_LOG_BYTES, 1, 0, 0);
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };
        let (
            Some(shm),
            Some(rmargs),
            Some(rmargs_shared_page),
            Some(libos_args),
            Some(oom_report),
            Some(crash_report),
        ) = (
            self.shm_dma.as_mut(),
            self.rmargs_dma.as_mut(),
            self.rmargs_shared_page_dma.as_ref(),
            self.libos_args_dma.as_mut(),
            self.oom_report_dma.as_ref(),
            self.crash_report_dma.as_ref(),
        )
        else {
            klog::record(b"GspShmOom", self.queues.total_bytes(), 0, 0, 0);
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };

        let log_init_pa = log_init.phys_addr();
        let log_intr_pa = log_intr.phys_addr();
        let log_rm_pa = log_rm.phys_addr();
        let log_mnoc_pa = log_mnoc.phys_addr();
        let log_dbg_pa = log_dbg.phys_addr();
        let log_root_pa = log_root.phys_addr();
        let log_rmon_pa = log_rmon.phys_addr();
        let log_krnl_pa = log_krnl.phys_addr();
        let shm_pa = shm.phys_addr();
        let rmargs_pa = rmargs.phys_addr();

        let libos_pa = libos_args.phys_addr();
        let oom_pa = oom_report.phys_addr();
        let crash_pa = crash_report.phys_addr();

        let buffers = RmBuffers {
            shared_page: Some(Region {
                source: rmargs_shared_page.phys_addr(),
                bytes: GSP_PAGE,
            }),
            ucodes: self.ucodes_radix3_dma.as_ref().map(|_| Region {
                source: ucodes_radix3_addr,
                bytes: ucodes_size,
            }),
            ..Default::default()
        };
        if self
            .queues
            .write_headers_r620(unsafe { shm.as_bytes_mut() }, shm_pa)
            .is_err()
            || RmBoot::default()
                .write(
                    unsafe { rmargs.as_bytes_mut() },
                    &RmQueues::new(&self.queues, shm_pa),
                    &buffers,
                    || None,
                    core::convert::identity,
                )
                .is_err()
        {
            self.release_dma();
            return Err(NvStatus::INVALID_ARGUMENT);
        }

        let r620_libos = LibosR620InitArgs {
            log_init_pa,
            log_intr_pa,
            log_rm_pa,
            log_mnoc_pa,
            log_dbg_pa,
            log_root_pa,
            log_rmon_pa,
            log_krnl_pa,
            rmargs_pa,
            oom_report_pa: oom_pa,
            log_size: LIBOS_LOG_BYTES,
            small_log_size: GSP_PAGE,
            oom_report_size: 0x4000,
        };
        if write_libos3_rmargs_r620_full(unsafe { libos_args.as_bytes_mut() }, &r620_libos).is_err()
        {
            self.release_dma();
            return Err(NvStatus::INVALID_ARGUMENT);
        }

        // S+7E8, 140957F20. Publish the image length, not the page
        // allocation size. Query usable framebuffer only on demand.
        let mut wpr_meta = GspFwWprMeta::zeroed();
        if let Err(status) = policy.populate(
            &mut wpr_meta,
            true,
            Some(loader),
            fw_image_len,
            &mut wpr::MappedSources {
                bootloader: bl_dma_addr,
                radix3: radix3_addr,
                signature: Some((sig_addr, sig_len)),
                framebuffer_bytes: || u64::from(bar0.read32(wpr::USABLE_FB_MIB)) << 20,
                crash_report: Some((crash_pa, GSP_PAGE as u32)),
            },
        ) {
            self.release_dma();
            return Err(status);
        }
        self.wpr_meta_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        let Some(wpr_meta_addr) = self.wpr_meta_dma.as_mut().and_then(|d| {
            wpr_meta
                .write_le_bytes(unsafe { d.as_bytes_mut() })
                .map(|_| d.phys_addr())
        }) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };
        Ok((wpr_meta_addr, libos_pa))
    }

    #[inline(never)]
    fn queue_boot_sysinfo_and_registry(
        &mut self,
        bar0: &MappedBar0,
        bar0_info: PciResourceBar,
        bar1_info: PciResourceBar,
        bar2_info: PciResourceBar,
        board: &BootBoard,
    ) -> Result<(), NvStatus> {
        // Probe BAR0 PCI config mirror (`NV_EP_PCFGM_BASE`): Hopper/Blackwell (`GB202`) uses
        // `0x0009_2000` (`621.01` `0x1409b5880`); legacy pre-Hopper uses `0x0008_8000` (`0x140616780`).
        // On GB202 `0x8802c` PRI-faults (`0xbadf1100`) while `0x92000..0x92fff` mirrors full 4 KiB
        // PCIe config space, so prefer `0x0009_2000` whenever it carries vendor ID `0x10de`.
        let pcfg_92 = bar0.read32(0x0009_2000);
        let pcfg_92_sub = bar0.read32(0x0009_202c);
        let pcfg_88 = bar0.read32(0x0008_8000);
        let pci_cfg_base = if (pcfg_92 & 0xffff) == 0x10de {
            0x0009_2000
        } else if (pcfg_88 & 0xffff) == 0x10de {
            0x0008_8000
        } else {
            0x0009_2000
        };
        klog::record(
            b"GspPcfg",
            u64::from(pcfg_92),
            u64::from(pcfg_92_sub),
            u64::from(pcfg_88),
            u64::from(pci_cfg_base),
        );
        self.rpc_seq = 0;
        self.interfaces.bind(R620Interfaces::INITIAL);
        let sys_info = GspSystemInfo {
            gpu_phys_addr: bar0_info.physical_address,
            gpu_phys_fb_addr: bar1_info.physical_address,
            gpu_phys_inst_addr: bar2_info.physical_address,
            gpu_phys_io_addr: 0,
            nv_domain_bus_device_func: board.location,
            max_user_va: 0x0000_7fff_ffff_0000,
            // Linux nvdriver PR #776: GB202..GB207 uses (0x92000, 0x1000); keep Rubin (arch 0x1c) at (0, 0).
            pci_config_mirror_base: if ((bar0.read32(0) >> 24) & 0x1f) == 0x1c {
                0
            } else {
                pci_cfg_base
            },
            pci_config_mirror_size: if ((bar0.read32(0) >> 24) & 0x1f) == 0x1c {
                0
            } else {
                0x1000
            },
            pci_vendor_device_id: board.identity[0],
            pci_sub_id: board.identity[1],
            pci_rev_id: board.identity[2],
            cl_pdb_properties: 1,
            behind_bridge: true,
            flr_supported: true,
            bar0_64b: true,
            is_passthru: board.passthrough,
            link_cap: 0,
            host_page_size: 0x1000,
            ..GspSystemInfo::default()
        };
        // R620 (`621.01` `0x1401b9d66` -> `0x1401272e6`) boots GSP-RM with `NVDM_TYPE_GMCAPI`
        // (`0x26`) `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`, `max_response_size = 0xc000`) carrying
        // the 64-bit TLV stream built at `0x1401adba0`.
        let tlv_len = sys_info
            .encode_r620_gsp_init_tlv(board.platform, &mut self.wire_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        self.init_sequence =
            self.push_wire_gmcapi(None, gmcapi_cmd::GSP_INIT, tlv_len, INIT_REPLY_CAPACITY)? as u32;
        self.phase = BootPhase::RegistrySent;
        Ok(())
    }

    #[inline(never)]
    fn execute_fsp_and_gsp_handshake(
        &mut self,
        bar0: &mut MappedBar0,
        fmc: &fsp::Fmc<'_>,
        fmc_addr: u64,
        fmc_args_addr: u64,
    ) -> Result<(), NvStatus> {
        // 10. Wait for FSP secure boot complete & queue idle, then submit 868B `NVDM_TYPE_COT`.
        let dl_fsp = now_us().saturating_add(5_000_000);
        loop {
            match fsp::boot_complete(bar0) {
                Ok(true) => break,
                Ok(false) => {
                    if now_us() >= dl_fsp {
                        klog::record(
                            b"GspFspTo",
                            u64::from(bar0.read32(fsp::THERM_FSP_BOOT_COMPLETE)),
                            0,
                            0,
                            0,
                        );
                        self.release_dma();
                        return Err(NvStatus::TIMEOUT);
                    }
                    sleep_us(2_000);
                }
                Err(e) => {
                    klog::record(
                        b"GspFspErr",
                        u64::from(e.0),
                        u64::from(bar0.read32(fsp::THERM_FSP_BOOT_COMPLETE)),
                        0,
                        0,
                    );
                    self.release_dma();
                    return Err(e);
                }
            }
        }
        let dl_can = now_us().saturating_add(1_000_000);
        loop {
            match fsp::can_send(bar0) {
                Ok(true) => break,
                Ok(false) => {
                    if now_us() >= dl_can {
                        klog::record(
                            b"GspFspBsy",
                            u64::from(bar0.read32(fsp::FSP_QUEUE_HEAD)),
                            u64::from(bar0.read32(fsp::FSP_QUEUE_TAIL)),
                            u64::from(bar0.read32(fsp::FSP_MSGQ_HEAD)),
                            u64::from(bar0.read32(fsp::FSP_MSGQ_TAIL)),
                        );
                        self.release_dma();
                        return Err(NvStatus::STATE_IN_USE);
                    }
                    sleep_us(1_000);
                }
                Err(e) => {
                    klog::record(
                        b"GspFspBsy",
                        u64::from(e.0),
                        u64::from(bar0.read32(fsp::FSP_QUEUE_HEAD)),
                        u64::from(bar0.read32(fsp::FSP_MSGQ_HEAD)),
                        0,
                    );
                    self.release_dma();
                    return Err(e);
                }
            }
        }

        // 621.01 `kfspCreateAndPopulateCotPayload_GB202` (`0x140bb4218` + `0x140bb426f`):
        // Probe FSP capability for NVDM type 0x20 via 0x16([0x20]), then send 0x20([0x01]).
        if let Ok(len16) = fsp::write_nvdm_byte_packet(
            &mut self.wire_buf[..16],
            fsp::NVDM_TYPE_FSP_QUERY_CAPS,
            fsp::NVDM_TYPE_FSP_R620_INIT,
        ) && fsp::send(bar0, &self.wire_buf[..len16]).is_ok()
        {
            let mut rep16 = None;
            let dl16 = now_us().saturating_add(1_000_000);
            while now_us() < dl16 {
                match fsp::take_reply(bar0) {
                    Ok(Some(r)) => {
                        rep16 = Some(r);
                        break;
                    }
                    Ok(None) => sleep_us(1_000),
                    Err(_) => break,
                }
            }
            if let Some(r16) = rep16 {
                klog::record(
                    b"GspFsp16",
                    u64::from(r16.task_id),
                    u64::from(r16.command),
                    u64::from(r16.error),
                    0,
                );
                if r16.error == 0 {
                    let dl_c2 = now_us().saturating_add(1_000_000);
                    let mut c2_ready = false;
                    while now_us() < dl_c2 {
                        match fsp::can_send(bar0) {
                            Ok(true) => {
                                c2_ready = true;
                                break;
                            }
                            Ok(false) => sleep_us(1_000),
                            Err(e) => {
                                self.release_dma();
                                return Err(e);
                            }
                        }
                    }
                    if c2_ready
                        && let Ok(len20) = fsp::write_nvdm_byte_packet(
                            &mut self.wire_buf[..16],
                            fsp::NVDM_TYPE_FSP_R620_INIT,
                            1,
                        )
                        && fsp::send(bar0, &self.wire_buf[..len20]).is_ok()
                    {
                        let dl20 = now_us().saturating_add(1_000_000);
                        while now_us() < dl20 {
                            match fsp::take_reply(bar0) {
                                Ok(Some(r20)) => {
                                    klog::record(
                                        b"GspFsp20",
                                        u64::from(r20.task_id),
                                        u64::from(r20.command),
                                        u64::from(r20.error),
                                        0,
                                    );
                                    break;
                                }
                                Ok(None) => sleep_us(1_000),
                                Err(_) => break,
                            }
                        }
                    }
                }
            }
        }
        let dl_can_cot = now_us().saturating_add(1_000_000);
        while now_us() < dl_can_cot {
            match fsp::can_send(bar0) {
                Ok(true) => break,
                Ok(false) => sleep_us(1_000),
                Err(e) => {
                    self.release_dma();
                    return Err(e);
                }
            }
        }

        // 621.01 `kfspCreateAndPopulateCotPayload_GB202` (`0x140bb43f7..0x140bb4607`):
        // Allocate 1 MiB zeroed FRTS sysmem buffer, program `NV_PBUS_SW_SCRATCH(61..63)`
        // (`0x14f4`/`0x14f8`/`0x14fc = 0x0001_0100`), and populate both `frtsSysmemOffset`
        // and `frtsVidmemOffset`: on `GB202`, `KernelFsp + 0x1c0` (`0x14181c7b6` -> `0x140006210`)
        // returns `0`, so `frtsVidmemOffset = align_up(vgaWorkspaceSize(0x20000) + pmuReserved(0x900000), 0x20000) = 0x00920000`.
        self.frts_sysmem_dma =
            unsafe { DmaAllocation::alloc_coherent(FRTS_BYTES as usize, DEFAULT_DMA_MAX_PHYS) };
        let Some(frts_sysmem_pa) = self.frts_sysmem_dma.as_ref().map(|d| d.phys_addr()) else {
            self.release_dma();
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        };
        fsp::program_frts_sysmem_scratch(bar0, frts_sysmem_pa, FRTS_BYTES);
        let frts_off = (0x02_0000u64 + GB20X_PMU_RESERVED + 0x1_ffff) & !0x1_ffff;
        fsp::write_cot_packet_with_frts_sysmem(
            &mut self.wire_buf[..COT_PACKET_BYTES],
            fmc,
            fmc_addr,
            fmc_args_addr,
            frts_off,
            frts_sysmem_pa,
        )
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;

        // Clear `NV_PBUS_SW_SCRATCH(55)` (`0x14dc`, matching `gpuClearGspFmcErrorCode_GH100`
        // `0x140687660`), CrashCat queue 7, and any stale MAILBOX0/1 before sending FSP CoT.
        bar0.write32(0x0000_14dc, 0);
        bar0.write32(0x0011_0c38, 0);
        bar0.write32(0x0011_0c3c, 0);
        bar0.write32(NV_PGSP_FALCON_MAILBOX0, 0);
        bar0.write32(NV_PGSP_FALCON_MAILBOX1, 0);
        let clr_mb0 = bar0.read32(NV_PGSP_FALCON_MAILBOX0);
        klog::record(
            b"GspClrMb",
            u64::from(clr_mb0),
            u64::from(bar0.read32(NV_PGSP_FALCON_HWCFG2)),
            u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
            0,
        );

        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.fsp_sent = true;
        fsp::send(bar0, &self.wire_buf[..COT_PACKET_BYTES])?;

        // Poll FSP reply up to 5 seconds.
        let mut reply = None;
        let dl_rep = now_us().saturating_add(5_000_000);
        while now_us() < dl_rep {
            match fsp::take_reply(bar0) {
                Ok(Some(r)) => {
                    reply = Some(r);
                    break;
                }
                Ok(None) => sleep_us(1_000),
                Err(e) => {
                    klog::record(b"GspRepErr", u64::from(e.0), 0, 0, 0);
                    return Err(e);
                }
            }
        }
        let Some(r) = reply else {
            klog::record(
                b"GspRepTo",
                u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2)),
                u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 4)),
                u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 8)),
                u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2 + 12)),
            );
            return Err(NvStatus::TIMEOUT);
        };
        klog::record(
            b"GspFspRep",
            u64::from(r.task_id),
            u64::from(r.command),
            u64::from(r.error),
            u64::from(bar0.read32(fsp::FSP_SCRATCH_GROUP_2)),
        );
        if r.error != 0 {
            return Err(NvStatus::INVALID_DATA);
        }

        // 11. Wait for GSP target mask release & FMC BCR boot completion.
        let dl_rel = now_us().saturating_add(5_000_000);
        loop {
            match fsp::gsp_released(bar0) {
                Ok(true) => break,
                Ok(false) => {
                    if now_us() >= dl_rel {
                        self.log_hw_state(b"GspRelTo", bar0);
                        return Err(NvStatus::TIMEOUT);
                    }
                    sleep_us(1_000);
                }
                Err(e) => {
                    self.log_hw_state(b"GspRelErr", bar0);
                    return Err(e);
                }
            }
        }
        let t_rel = now_us();
        let rel_mb0 = bar0.read32(NV_PGSP_FALCON_MAILBOX0);
        // Wait for GSP-FMC to finish (only apply stale-mailbox grace if MAILBOX0 was still
        // non-zero at release time).
        let stale_grace_dl = now_us().saturating_add(200_000);
        let dl_bcr = now_us().saturating_add(5_000_000);
        let mut bcr_done = false;
        while now_us() < dl_bcr {
            match poll_gh100_bcr_boot_done(bar0, fmc_args_addr) {
                Ok(true) => {
                    bcr_done = true;
                    break;
                }
                Ok(false) => sleep_us(1_000),
                Err(mb0) => {
                    if rel_mb0 != 0 && mb0 == rel_mb0 && now_us() < stale_grace_dl {
                        sleep_us(2_000);
                        continue;
                    }
                    klog::record(
                        b"GspBcrErr",
                        u64::from(mb0),
                        now_us().saturating_sub(t_rel),
                        u64::from(bar0.read32(NV_PGSP_FALCON_HWCFG2)),
                        u64::from(bar0.read32(NV_PGSP_RISCV_CPUCTL)),
                    );
                    self.log_hw_state(b"GspBcrSt", bar0);
                    return Err(NvStatus::INVALID_DATA);
                }
            }
        }
        if !bcr_done {
            self.log_hw_state(b"GspBcrTo", bar0);
            return Err(NvStatus::TIMEOUT);
        }
        bar0.write32(NV_PGSP_FALCON_OS, 0);
        let cpuctl = bar0.read32(NV_PGSP_RISCV_CPUCTL);
        klog::record(
            b"GspRiscv",
            u64::from(cpuctl),
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_LO)),
            u64::from(bar0.read32(NV_PFB_PRI_MMU_WPR2_ADDR_HI)),
            u64::from(bar0.read32(NV_PGSP_FALCON_HWCFG2)),
        );
        if cpuctl == u32::MAX || (cpuctl & RISCV_CPUCTL_ACTIVE) == 0 {
            return Err(NvStatus::INVALID_DATA);
        }

        // 12. Publish pre-staged command head (`GMCAPI_CMD_GSP_INIT`) to BAR0
        // `NV_PGSP_QUEUE_HEAD_0` (`0x110c00`) and wait up to 10s for the GMCAPI response
        // from this command, independently of unsolicited events.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        bar0.write32(NV_PGSP_MSGQ_TAIL_0, self.messages.position());
        bar0.write32(NV_PGSP_QUEUE_HEAD_0, self.commands.cursor().position());
        // Keep a bounded host deadline until the per-GPU timer provider
        // is available. The completion condition is independent of timing.
        self.wait_for_init(bar0, self.init_sequence, 10_000_000)
    }

    /// R620 1401b2670 and 14012732e. Event 1001h cannot acknowledge a
    /// GMCAPI request. The sequence in the response is a full QWORD.
    #[inline(never)]
    fn wait_for_init(
        &mut self,
        bar0: &mut MappedBar0,
        expected: u32,
        timeout_us: u64,
    ) -> Result<(), NvStatus> {
        self.ready = false;
        self.forget_session_facts();
        let deadline = now_us().saturating_add(timeout_us);
        let mut nocat = 0u64;
        loop {
            let left = deadline.saturating_sub(now_us());
            match self.recv_msg_620(bar0, left.min(250_000))? {
                Some(Msg620::Rpc(h, _)) if h.function == event::GSP_POST_NOCAT_RECORD => {
                    nocat = nocat.saturating_add(1);
                }
                Some(Msg620::GmcApi(h, available)) => {
                    klog::record(
                        b"GspGmcRx",
                        u64::from(h.command),
                        u64::from(h.param),
                        available as u64,
                        nocat,
                    );
                    if h.command_id() == gmcapi_cmd::GSP_INIT && h.sequence == u64::from(expected) {
                        if !h.is_response() {
                            klog::record(b"GspNoRsp", u64::from(h.command), h.sequence, 0, 0);
                        }
                        if h.size > INIT_REPLY_CAPACITY {
                            return Err(NvStatus(0x9e));
                        }
                        if h.param != 0 {
                            self.log_hw_state(b"GspGmcEr", bar0);
                            return Err(NvStatus(h.param));
                        }
                        // Never consume a prefix clamped by the outer MCTP
                        // length, nor use bytes left over from the request.
                        if available != h.size as usize {
                            return Err(NvStatus::INVALID_DATA);
                        }
                        return self.bind_init(available);
                    }
                }
                _ => {}
            }
            // 1401b9687 tests completion before consuming expiry.
            if now_us() >= deadline {
                self.log_hw_state(b"GspInitTo", bar0);
                self.dump_libos_logs();
                return Err(NvStatus::TIMEOUT);
            }
        }
    }

    /// 1401b9dad..1401b9e51. External effects apply in stream order and
    /// survive a later bad record. Publish the projection only on success.
    #[inline(never)]
    fn bind_init(&mut self, len: usize) -> Result<(), NvStatus> {
        let start = MSG_ELEM_HDR_620_NO_ENC + GMCAPI_HEADER_BYTES;
        let bytes = self
            .scratch
            .get(start..start + len)
            .ok_or(NvStatus::INVALID_DATA)?;
        self.config
            .decode(bytes, |action| match action {
                InitEffect::Provider210(version) => self.interfaces.bind(version),
                InitEffect::Owner1050(bytes) => self.sizing_unit = bytes,
            })
            .map_err(|err| match err {
                RpcError::BadLength => NvStatus(0x5b),
                RpcError::BadVersion => NvStatus(0x24),
                RpcError::InvalidArgument => NvStatus::INVALID_ARGUMENT,
                _ => NvStatus::INVALID_DATA,
            })?;
        self.static_info = self.config.info();
        self.internal_subdevice = self.static_info.internal_subdevice;
        self.phase = BootPhase::Ready;
        // Bounds of an earlier start are not trusted: read them from this firmware instance.
        self.forget_session_facts();
        self.ready = true;
        self.release_ucodes_dma();
        klog::record(
            b"GspReady",
            self.static_info.fb_length,
            u64::from(self.static_info.internal_client),
            u64::from(self.static_info.internal_device),
            u64::from(self.internal_subdevice),
        );
        Ok(())
    }

    /// 1402e3ed0. The plaintext provider sets C=10000h-18h in
    /// 1401b53a5. Each RPC, including every continuation, uses 20h
    /// bytes of C before the body. Zero-length requests still send once.
    #[inline(never)]
    fn push_wire_rpc(
        &mut self,
        mut bar0: Option<&mut MappedBar0>,
        function: u32,
        len: usize,
    ) -> Result<u32, NvStatus> {
        use nv_win_core::gpu::gsp_rpc::{send_status, RPC_MAX_LENGTH_620};
        if len > self.wire_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut off = 0;
        let first = self.rpc_seq;
        loop {
            let n = (len - off).min(RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES);
            let op = if off == 0 {
                function
            } else {
                func::CONTINUATION_RECORD
            };
            let header = RpcHeader::request(op, n as u32, self.rpc_seq, 0);
            let (total, pages) = pack_rpc_chunk_620(
                &mut self.scratch,
                NVDM_TYPE_RM_RPC,
                &header,
                &self.wire_buf[off..off + n],
            )
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
            self.rpc_seq = self.rpc_seq.wrapping_add(1);
            self.enqueue_scratch_cmdq(bar0.as_deref_mut(), total, pages)
                .map_err(send_status)?;
            off += n;
            if off == len {
                return Ok(first);
            }
        }
    }

    /// Helper that encodes `self.wire_buf[..len]` as an R620 `NVDM_TYPE_GMCAPI` (`0x26`) command
    /// into `self.scratch` and enqueues it onto `cmdq`.
    #[inline(never)]
    fn push_wire_gmcapi(
        &mut self,
        bar0: Option<&mut MappedBar0>,
        command: u32,
        len: usize,
        max_response_size: u32,
    ) -> Result<u64, NvStatus> {
        let seq = u64::from(self.rpc_seq);
        self.rpc_seq = self.rpc_seq.wrapping_add(1);
        let hdr = GmcApiHeader::request(command, len as u32, seq, max_response_size);
        let (total, pages) = pack_gmcapi_620(&mut self.scratch, &hdr, &self.wire_buf[..len])
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        self.enqueue_scratch_cmdq(bar0, total, pages)?;
        Ok(seq)
    }

    /// Sends one synchronous R620 RM RPC (`NVDM_TYPE_RM_RPC`) over the live `cmdq`/`msgq` ring,
    /// pumping async events until the matching sequence reply arrives or `timeout_us` expires.
    #[inline(never)]
    pub fn send_live_rpc(
        &mut self,
        bar0: &mut MappedBar0,
        function: u32,
        payload: &mut [u8],
        timeout_us: u64,
    ) -> Result<NvStatus, NvStatus> {
        if !self.ready || self.shm_dma.is_none() {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        let seq = self.push_rpc(Some(bar0), function, payload)?;
        let dl = now_us().saturating_add(timeout_us);
        while now_us() < dl {
            let left = dl.saturating_sub(now_us());
            match self.recv_msg_620(bar0, left.min(25_000))? {
                None => {}
                Some(Msg620::Rpc(rpc, plen)) if rpc.function == function && rpc.sequence == seq => {
                    let pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
                    let n = plen.min(payload.len());
                    if pstart + n <= self.scratch.len() {
                        payload[..n].copy_from_slice(&self.scratch[pstart..pstart + n]);
                    }
                    self.health.answered();
                    return Ok(NvStatus(rpc.rpc_result));
                }
                _ => {}
            }
            if let Some(status) = self.refusal() {
                return Err(status);
            }
        }
        Err(self.wait_expired(function, seq))
    }

    /// Forwards one flat RM control live to RTX 5090 GSP-RM targeting an arbitrary `(client, object)`.
    #[inline(never)]
    pub fn forward_rm_control_obj_live(
        &mut self,
        bar0: &mut MappedBar0,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        self.forward_rm_control_obj_flags_live(bar0, client, object, cmd, 0, params)
    }

    /// Forwards one RM control live to RTX 5090 GSP-RM targeting `(client, object)` with explicit
    /// `NVOS54_FLAGS_*` (`effective_flags`, e.g. `0x4` for `NVOS54_FLAGS_FINN_SERIALIZED`).
    #[inline(never)]
    pub fn forward_rm_control_obj_flags_live(
        &mut self,
        bar0: &mut MappedBar0,
        client: u32,
        object: u32,
        cmd: u32,
        effective_flags: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::gsp_rpc::{RmControlHeader, RM_CONTROL_HEADER_BYTES};
        if !self.ready || client == 0 || object == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > self.wire_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        // A caller's budget that is already spent: nothing is sent.
        let budget = self.control_deadline_us;
        if budget != 0 && now_us() >= budget {
            return Err(NvStatus::TIMEOUT);
        }
        let req_hdr =
            RmControlHeader::request(client, object, cmd, params.len() as u32, effective_flags);
        let encoded_len = req_hdr
            .encode(params, &mut self.wire_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let seq = self.push_wire_rpc(Some(bar0), func::GSP_RM_CONTROL, encoded_len)?;
        let mut dl = now_us().saturating_add(500_000);
        if budget != 0 {
            dl = dl.min(budget);
        }
        use nv_win_core::gpu::gsp_rpc::{rpc_status, ContinuationAssembler, RPC_MAX_LENGTH_620};
        let fragmented = total > RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES;
        let mut parts = ContinuationAssembler::new(func::GSP_RM_CONTROL, seq, total);
        while now_us() < dl {
            let left = dl.saturating_sub(now_us());
            match self.recv_msg_620(bar0, left.min(25_000))? {
                Some(Msg620::Rpc(rpc, plen)) if parts.matches(&rpc) => {
                    self.health.answered();
                    let start = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
                    let data = self
                        .scratch
                        .get(start..start + plen)
                        .ok_or(NvStatus::INVALID_DATA)?;
                    if !fragmented {
                        let status = rpc_status(rpc.rpc_result, false);
                        // A smaller returned length field cannot shrink a
                        // flat caller buffer. Physically short replies are
                        // never permission to read past received storage.
                        return RmControlHeader::finish_flat(status, data, params)
                            .map_err(|_| NvStatus::INVALID_DATA);
                    }
                    // 1402e41ad. This primary ends the entire exchange.
                    if rpc.function == func::GSP_RM_CONTROL
                        && rpc.length == RPC_HEADER_BYTES as u32
                        && rpc.rpc_result == 0x51
                    {
                        return Ok(NvStatus(0x51));
                    }
                    if rpc.length as usize > RPC_MAX_LENGTH_620
                        || rpc.length as usize != plen + RPC_HEADER_BYTES
                    {
                        return Err(NvStatus(0x40));
                    }
                    if parts
                        .push(&rpc, data, &mut self.wire_buf)
                        .map_err(|_| NvStatus::INVALID_DATA)?
                    {
                        // The terminal transport result precedes any
                        // inspection of the assembled RM return status.
                        let status = parts.result();
                        return RmControlHeader::finish_flat(
                            status,
                            &self.wire_buf[..parts.received_bytes()],
                            params,
                        )
                        .map_err(|_| NvStatus::INVALID_DATA);
                    }
                }
                _ => {}
            }
            if let Some(status) = self.refusal() {
                return Err(status);
            }
        }
        Err(self.wait_expired(func::GSP_RM_CONTROL, seq))
    }

    /// Class ID of `NV04_DISPLAY_COMMON` (`0x0073`), allocated once per internal device
    /// for forwarding flat `0x0073_xxxx` display controls live to GSP-RM (`#280`).
    pub const INTERNAL_DISP_COMMON_CLASS: u32 = 0x0073;
    /// Dedicated internal handle for `NV04_DISPLAY_COMMON` under `(internal_client, internal_device)`,
    /// disjoint from `hw_exec`'s `0x7700_0001..` dynamic handle range.
    pub const INTERNAL_DISP_COMMON_HANDLE: u32 = 0x0073_0001;
    /// Class ID of `GF100_ZBC_CLEAR` (`0x9096`), allocated once per internal subdevice
    /// for forwarding flat `0x9096_xxxx` ZBC table controls live to GSP-RM (`#297`).
    pub const INTERNAL_ZBC_CLEAR_CLASS: u32 = 0x9096;
    /// Dedicated internal handle for `GF100_ZBC_CLEAR` under `(internal_client, internal_subdevice)`,
    /// disjoint from `hw_exec`'s `0x7700_0001..` dynamic handle range.
    pub const INTERNAL_ZBC_CLEAR_HANDLE: u32 = 0x0096_0001;
    /// Class ID of `NV40_I2C` (`0x402c`), allocated once per internal subdevice
    /// for forwarding flat `0x402c_xxxx` and FINN-serialized `0x402c_0105` controls (`#268`).
    pub const INTERNAL_I2C_CLASS: u32 = 0x402c;
    /// Dedicated internal handle for `NV40_I2C` under `(internal_client, internal_subdevice)`,
    /// disjoint from `hw_exec`'s `0x7700_0001..` dynamic handle range.
    pub const INTERNAL_I2C_HANDLE: u32 = 0x0040_2c01;

    /// Forwards one flat `NV0073`, `NV0080`, `NV2080`, `NV40_I2C` (`0x402c`), or
    /// `GF100_ZBC_CLEAR` (`0x9096`) RM control live to RTX 5090 GSP-RM using the internal GSP
    /// shadow handles `(internal_client, internal_disp_common / internal_device / internal_subdevice / internal_i2c / internal_zbc_clear)`.
    #[inline(never)]
    pub fn forward_rm_control_live(
        &mut self,
        bar0: &mut MappedBar0,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        if cmd == 0x2080_9004 && params.len() >= 8 {
            return self.query_clocks_9004_via_1037(bar0, params);
        }
        if cmd == nv_win_core::rmapi::kernel_graphics::CMD_GET_SM_ISSUE_THROTTLE_CTRL {
            return self.query_sm_issue_throttle_ctrl(bar0, params);
        }
        if cmd == nv_win_core::rmapi::controls::cmd::NV2080_CTRL_CMD_CE_GET_CAPS_V2 {
            return self.query_ce_caps_v2(bar0, params);
        }
        if cmd == nv_win_core::gpu::fb_heap_gmc::CMD_FB_STATS_GET {
            return self.query_fb_stats_get(bar0, params);
        }
        if cmd == nv_win_core::gpu::cuda_limit::CMD_PERF_CUDA_LIMIT_SET_CONTROL {
            // Caller-owned 0x0080 refcounting requires `(h_client, h_object)` via
            // `set_cuda_limit_for_caller`; never forward untranslated 0x0080_1909 flat.
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let target_obj = match cmd >> 16 {
            0x0073 => {
                let total = nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES
                    .checked_add(params.len())
                    .ok_or(NvStatus::INVALID_ARGUMENT)?;
                if total > self.wire_buf.len() {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                match self.ensure_internal_disp_common(bar0)? {
                    Ok(handle) => handle,
                    Err(rm_status) => return Ok(rm_status),
                }
            }
            0x0080 => self.static_info.internal_device,
            0x2080 => self.internal_subdevice,
            0x402c => {
                if matches!(
                    cmd,
                    0x402c_0102 | nv_win_core::gpu::hwmon_12vhpwr::CMD_I2C_TRANSACTION
                ) {
                    return Err(NvStatus::NOT_SUPPORTED);
                }
                let total = nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES
                    .checked_add(params.len())
                    .ok_or(NvStatus::INVALID_ARGUMENT)?;
                if total > self.wire_buf.len() {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                match self.ensure_internal_i2c(bar0)? {
                    Ok(handle) => handle,
                    Err(rm_status) => return Ok(rm_status),
                }
            }
            0x9096 => {
                let total = nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES
                    .checked_add(params.len())
                    .ok_or(NvStatus::INVALID_ARGUMENT)?;
                if total > self.wire_buf.len() {
                    return Err(NvStatus::INVALID_ARGUMENT);
                }
                match self.ensure_internal_zbc_clear(bar0)? {
                    Ok(handle) => handle,
                    Err(rm_status) => return Ok(rm_status),
                }
            }
            _ => return Err(NvStatus::NOT_SUPPORTED),
        };
        let ext_clock = self.classify_external_clock_control(cmd, params);
        let published_before = self.cmdq_published_chunks;
        let res = self.forward_rm_control_obj_live(
            bar0,
            self.static_info.internal_client,
            target_obj,
            cmd,
            params,
        );
        self.reconcile_external_clock_control(
            ext_clock,
            &res,
            self.cmdq_published_chunks != published_before,
        );
        res
    }

    /// Sends one single-chunk, input-only flat RM control (such as `0x0080_2009` or `0x0080_2004`),
    /// distinguishing pre-publication errors (`NotPublished`) from post-publication outcomes
    /// (`Published`) and accepting header-only `NV_OK` replies without parameter echo-back (`#253`).
    #[inline(never)]
    fn forward_input_only_control_staged(
        &mut self,
        bar0: &mut MappedBar0,
        client: u32,
        object: u32,
        cmd: u32,
        params: &[u8],
    ) -> Result<NvStatus, nv_win_core::gpu::cuda_limit::TransportFailure> {
        use nv_win_core::gpu::cuda_limit::TransportFailure;
        use nv_win_core::gpu::gsp_rpc::{
            rpc_status, RmControlHeader, RM_CONTROL_HEADER_BYTES, RPC_MAX_LENGTH_620,
        };
        if !self.ready || client == 0 || object == 0 {
            return Err(TransportFailure::NotPublished(NvStatus::NOT_SUPPORTED));
        }
        if let Some(status) = self.refusal() {
            return Err(TransportFailure::NotPublished(status));
        }
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(TransportFailure::NotPublished(NvStatus::INVALID_ARGUMENT))?;
        if total > self.wire_buf.len() || total > RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES {
            return Err(TransportFailure::NotPublished(NvStatus::INVALID_ARGUMENT));
        }
        let budget = self.control_deadline_us;
        if budget != 0 && now_us() >= budget {
            return Err(TransportFailure::NotPublished(NvStatus::TIMEOUT));
        }
        let req_hdr = RmControlHeader::request(client, object, cmd, params.len() as u32, 0);
        let encoded_len = req_hdr
            .encode(params, &mut self.wire_buf)
            .map_err(|_| TransportFailure::NotPublished(NvStatus::INVALID_ARGUMENT))?;
        let seq = self
            .push_wire_rpc(Some(bar0), func::GSP_RM_CONTROL, encoded_len)
            .map_err(TransportFailure::NotPublished)?;
        let mut dl = now_us().saturating_add(500_000);
        if budget != 0 {
            dl = dl.min(budget);
        }
        while now_us() < dl {
            let left = dl.saturating_sub(now_us());
            match self
                .recv_msg_620(bar0, left.min(25_000))
                .map_err(TransportFailure::Published)?
            {
                Some(Msg620::Rpc(rpc, plen))
                    if rpc.function == func::GSP_RM_CONTROL && rpc.sequence == seq =>
                {
                    self.health.answered();
                    let start = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
                    let data = self
                        .scratch
                        .get(start..start + plen)
                        .ok_or(TransportFailure::Published(NvStatus::INVALID_DATA))?;
                    let status = rpc_status(rpc.rpc_result, false);
                    return RmControlHeader::finish_input_only(status, data)
                        .map_err(|_| TransportFailure::Published(NvStatus::INVALID_DATA));
                }
                _ => {}
            }
            if let Some(status) = self.refusal() {
                return Err(TransportFailure::Published(status));
            }
        }
        Err(TransportFailure::Published(
            self.wait_expired(func::GSP_RM_CONTROL, seq),
        ))
    }

    /// `NV0080_CTRL_CMD_PERF_CUDA_LIMIT_SET_CONTROL` (`0x0080_1909`, 1 B):
    /// host-refcounts `bCudaLimit` on the caller's own `NV01_DEVICE_0` (`0x0080`) object in
    /// `rm_server`, checks `refusal()` before local completion, drains any queued teardown
    /// disables, and translates `0 <-> 1` GPU-wide transitions into
    /// `NV0080_CTRL_CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL` (`0x0080_2009`) on
    /// `(internal_client, internal_device)` (`kern_cuda_limit.c`, `#253`).
    #[inline(never)]
    pub fn set_cuda_limit_for_caller(
        &mut self,
        bar0: &mut MappedBar0,
        rm_server: &mut RmServer,
        h_client: u32,
        h_object: u32,
        params: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::cuda_limit::TransportFailure;
        use nv_win_core::rmapi::CudaLimitPlan;
        let client = self.static_info.internal_client;
        let device = self.static_info.internal_device;
        if !self.ready || client == 0 || device == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if rm_server.has_pending_cuda_limit_disables() {
            self.drain_cuda_limit_disables_live(bar0, rm_server);
            if let Some(status) = self.refusal() {
                return Err(status);
            }
        }
        let plan = match rm_server.cuda_limit_plan(h_client, h_object, params) {
            Ok(plan) => plan,
            Err(st) => return Ok(st),
        };
        match plan {
            CudaLimitPlan::CompleteLocally(st) => Ok(st),
            CudaLimitPlan::Forward {
                object_index,
                wire_cmd,
                rollback,
                was_confirmed_active,
            } => {
                let staged =
                    self.forward_input_only_control_staged(bar0, client, device, wire_cmd, params);
                rm_server.cuda_limit_reconcile(
                    object_index,
                    rollback,
                    was_confirmed_active,
                    staged,
                );
                staged.map_err(|err| match err {
                    TransportFailure::NotPublished(st) | TransportFailure::Published(st) => st,
                })
            }
        }
    }

    /// Issues a single `NV0080_CTRL_CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE` (`0x0080_2004`, 0 B)
    /// RPC on `(internal_client, internal_device)` without borrowing `RmServer`, so kernel
    /// callers can drop `state_lock` and run the GSP wait at `PASSIVE_LEVEL`.
    #[inline(never)]
    pub fn send_cuda_limit_disable_rpc(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> Option<Result<NvStatus, nv_win_core::gpu::cuda_limit::TransportFailure>> {
        use nv_win_core::gpu::cuda_limit::CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE;
        let client = self.static_info.internal_client;
        let device = self.static_info.internal_device;
        if !self.ready || client == 0 || device == 0 || self.refusal().is_some() {
            return None;
        }
        Some(self.forward_input_only_control_staged(
            bar0,
            client,
            device,
            CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
            &[],
        ))
    }

    /// Drains any queued `0x0080_2004` (`INTERNAL_PERF_CUDA_LIMIT_DISABLE`, 0 B) obligations
    /// left by freed or exited caller `0x0080` devices (`#253`).
    #[inline(never)]
    pub fn drain_cuda_limit_disables_live(
        &mut self,
        bar0: &mut MappedBar0,
        rm_server: &mut RmServer,
    ) {
        use nv_win_core::gpu::cuda_limit::CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE;
        let client = self.static_info.internal_client;
        let device = self.static_info.internal_device;
        if !self.ready
            || client == 0
            || device == 0
            || self.refusal().is_some()
            || !rm_server.has_pending_cuda_limit_disables()
        {
            return;
        }
        rm_server.drain_cuda_limit_disables(client, device, |c, d| {
            self.forward_input_only_control_staged(
                bar0,
                c,
                d,
                CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
                &[],
            )
        });
    }

    /// `NV2080_CTRL_CMD_CE_GET_CAPS_V2` (`0x2080_2a03`, 8 B):
    /// CPU-RM validates the copy-engine type, normalizes `COMP_DECOMP_COPY*` to
    /// `NV2080_ENGINE_TYPE_COPY*`, and queries GSP-RM's `NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS`
    /// (`0x2080_2a07`) with the same 8-byte layout (`kernel_ce.c:557-579`, `#280`).
    #[inline(never)]
    fn query_ce_caps_v2(
        &mut self,
        bar0: &mut MappedBar0,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::rmapi::controls::{
            cmd, normalize_ce_engine_type, NV2080_CTRL_CE_GET_CAPS_V2_BYTES,
        };
        if !self.ready || self.static_info.internal_client == 0 || self.internal_subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if params.len() != NV2080_CTRL_CE_GET_CAPS_V2_BYTES {
            return Ok(NvStatus(0x3a));
        }
        let ce_engine = u32::from_le_bytes([params[0], params[1], params[2], params[3]]);
        let Some(phys_engine) = normalize_ce_engine_type(ce_engine) else {
            return Ok(NvStatus::NOT_SUPPORTED);
        };
        params[4] = 0;
        params[5] = 0;
        let mut physical_caps = [0u8; NV2080_CTRL_CE_GET_CAPS_V2_BYTES];
        physical_caps[0..4].copy_from_slice(&phys_engine.to_le_bytes());
        let st = self.forward_rm_control_obj_live(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            cmd::NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS,
            &mut physical_caps,
        )?;
        if st == NvStatus::OK {
            params[4] = physical_caps[4];
            params[5] = physical_caps[5];
        }
        Ok(st)
    }

    /// Dedicated internal handle for `NV01_EVENT_KERNEL_CALLBACK_EX` (`0x007e`) under
    /// `(internal_client, internal_subdevice)` for display hotplug notifications (`#250`),
    /// disjoint from `hw_exec`'s `0x7700_0001..` dynamic handle range.
    pub const INTERNAL_HOTPLUG_EVENT_HANDLE: u32 = 0x007e_0001;

    /// Registers `NV2080_NOTIFIERS_HOTPLUG` (1) on GSP-RM by allocating
    /// `NV01_EVENT_KERNEL_CALLBACK_EX` (`0x007e`) below `internal_subdevice` and enabling
    /// `NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION` (`0x2080_0301`) with `ACTION_REPEAT` (2),
    /// matching `nvkms-rm.c` / `nvdriver/nvdriver@27e8a7b7` (`#250`).
    #[inline(never)]
    pub fn register_hotplug_event_live(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::gsp_event::{
            encode_event_alloc_params, encode_event_set_notification, EVENT_ACTION_REPEAT,
            NV01_EVENT_KERNEL_CALLBACK_EX, NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION,
            NV2080_NOTIFIERS_HOTPLUG,
        };
        if self.hotplug_registered {
            return Ok(NvStatus::OK);
        }
        let client = self.static_info.internal_client;
        let subdevice = self.internal_subdevice;
        if !self.ready || client == 0 || subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if self.hotplug_event_handle == 0 {
            if self.hotplug_event_unresolved {
                return Err(NvStatus(0x40));
            }
            let mut alloc_params = encode_event_alloc_params(
                client,
                0,
                NV01_EVENT_KERNEL_CALLBACK_EX,
                NV2080_NOTIFIERS_HOTPLUG,
                0,
            );
            match self.forward_rm_alloc_live(
                bar0,
                client,
                subdevice,
                Self::INTERNAL_HOTPLUG_EVENT_HANDLE,
                NV01_EVENT_KERNEL_CALLBACK_EX,
                &mut alloc_params,
            ) {
                AllocReceipt::Accepted => {
                    self.hotplug_event_handle = Self::INTERNAL_HOTPLUG_EVENT_HANDLE;
                }
                AllocReceipt::Absent(st) => {
                    if let Some(refusal) = self.refusal() {
                        return Err(refusal);
                    }
                    return Ok(st);
                }
                AllocReceipt::Unresolved(e) => {
                    self.hotplug_event_unresolved = true;
                    return Err(e);
                }
            }
        }
        let mut notify_params = encode_event_set_notification(
            NV2080_NOTIFIERS_HOTPLUG,
            EVENT_ACTION_REPEAT,
            false,
            0,
            0,
        );
        let st = self.forward_rm_control_obj_live(
            bar0,
            client,
            subdevice,
            NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION,
            &mut notify_params,
        )?;
        if st == NvStatus::OK {
            self.hotplug_registered = true;
        }
        Ok(st)
    }

    /// Lazily allocates one `NV04_DISPLAY_COMMON` (`0x0073`) object under
    /// `(internal_client, internal_device)` with 0-byte params and caches its handle for the
    /// lifetime of the current GSP-RM session (`#280`).
    #[inline(never)]
    fn ensure_internal_disp_common(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> Result<Result<u32, NvStatus>, NvStatus> {
        let client = self.static_info.internal_client;
        let device = self.static_info.internal_device;
        if !self.ready || client == 0 || device == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if self.internal_disp_common != 0 {
            return Ok(Ok(self.internal_disp_common));
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if self.disp_common_unresolved {
            return Err(NvStatus(0x40));
        }
        if self.control_deadline_us != 0 && now_us() >= self.control_deadline_us {
            return Err(NvStatus::TIMEOUT);
        }
        match self.forward_rm_alloc_live(
            bar0,
            client,
            device,
            Self::INTERNAL_DISP_COMMON_HANDLE,
            Self::INTERNAL_DISP_COMMON_CLASS,
            &mut [],
        ) {
            AllocReceipt::Accepted => {
                self.internal_disp_common = Self::INTERNAL_DISP_COMMON_HANDLE;
                Ok(Ok(Self::INTERNAL_DISP_COMMON_HANDLE))
            }
            AllocReceipt::Absent(st) => {
                if let Some(refusal) = self.refusal() {
                    Err(refusal)
                } else {
                    Ok(Err(st))
                }
            }
            AllocReceipt::Unresolved(e) => {
                self.disp_common_unresolved = true;
                Err(e)
            }
        }
    }

    /// Lazily allocates one `GF100_ZBC_CLEAR` (`0x9096`) object under
    /// `(internal_client, internal_subdevice)` with 0-byte params and caches its handle for the
    /// lifetime of the current GSP-RM session (`#297`).
    #[inline(never)]
    fn ensure_internal_zbc_clear(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> Result<Result<u32, NvStatus>, NvStatus> {
        let client = self.static_info.internal_client;
        let subdevice = self.internal_subdevice;
        if !self.ready || client == 0 || subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if self.internal_zbc_clear != 0 {
            return Ok(Ok(self.internal_zbc_clear));
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if self.zbc_clear_unresolved {
            return Err(NvStatus(0x40));
        }
        if self.control_deadline_us != 0 && now_us() >= self.control_deadline_us {
            return Err(NvStatus::TIMEOUT);
        }
        match self.forward_rm_alloc_live(
            bar0,
            client,
            subdevice,
            Self::INTERNAL_ZBC_CLEAR_HANDLE,
            Self::INTERNAL_ZBC_CLEAR_CLASS,
            &mut [],
        ) {
            AllocReceipt::Accepted => {
                self.internal_zbc_clear = Self::INTERNAL_ZBC_CLEAR_HANDLE;
                Ok(Ok(Self::INTERNAL_ZBC_CLEAR_HANDLE))
            }
            AllocReceipt::Absent(st) => {
                if let Some(refusal) = self.refusal() {
                    Err(refusal)
                } else {
                    Ok(Err(st))
                }
            }
            AllocReceipt::Unresolved(e) => {
                self.zbc_clear_unresolved = true;
                Err(e)
            }
        }
    }

    /// Lazily allocates one `NV40_I2C` (`0x402c`) object under
    /// `(internal_client, internal_subdevice)` with 0-byte params and caches its handle for the
    /// lifetime of the current GSP-RM session (`#268`).
    #[inline(never)]
    fn ensure_internal_i2c(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> Result<Result<u32, NvStatus>, NvStatus> {
        let client = self.static_info.internal_client;
        let subdevice = self.internal_subdevice;
        if !self.ready || client == 0 || subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if self.internal_i2c != 0 {
            return Ok(Ok(self.internal_i2c));
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if self.i2c_unresolved {
            return Err(NvStatus(0x40));
        }
        if self.control_deadline_us != 0 && now_us() >= self.control_deadline_us {
            return Err(NvStatus::TIMEOUT);
        }
        match self.forward_rm_alloc_live(
            bar0,
            client,
            subdevice,
            Self::INTERNAL_I2C_HANDLE,
            Self::INTERNAL_I2C_CLASS,
            &mut [],
        ) {
            AllocReceipt::Accepted => {
                self.internal_i2c = Self::INTERNAL_I2C_HANDLE;
                Ok(Ok(Self::INTERNAL_I2C_HANDLE))
            }
            AllocReceipt::Absent(st) => {
                if let Some(refusal) = self.refusal() {
                    Err(refusal)
                } else {
                    Ok(Err(st))
                }
            }
            AllocReceipt::Unresolved(e) => {
                self.i2c_unresolved = true;
                Err(e)
            }
        }
    }

    /// Forwards one FINN-serialized `0x402c_0105` (`NV402C_CTRL_CMD_I2C_TRANSACTION`,
    /// `transType = I2C_BUFFER_RW`) transaction live to GSP-RM using the lazily allocated
    /// internal `NV40_I2C` (`0x402c`) object (`#268`).
    ///
    /// For writes, `msg_buf` carries the caller's outbound bytes. For reads, `msg_buf` is
    /// populated only when GSP-RM returns `NV_OK`; on any non-OK status (such as `0x14`
    /// `NV_ERR_I2C_ERROR`), `msg_buf` is left untouched.
    #[inline(never)]
    pub fn forward_i2c_buffer_rw_live(
        &mut self,
        bar0: &mut MappedBar0,
        req: &nv_win_core::gpu::hwmon_12vhpwr::I2cBufferRwRequest,
        msg_buf: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES;
        use nv_win_core::gpu::hwmon_12vhpwr as i2c;
        if msg_buf.is_empty()
            || msg_buf.len() != req.message_length as usize
            || msg_buf.len() > i2c::NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let finn_len = i2c::finn_i2c_buffer_rw_size(msg_buf.len());
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(finn_len)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > self.wire_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let handle = match self.ensure_internal_i2c(bar0)? {
            Ok(h) => h,
            Err(rm_st) => return Ok(rm_st),
        };
        let raw = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, finn_len, NVWIN_POOL_TAG) };
        if raw.is_null() {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let finn_buf = unsafe { core::slice::from_raw_parts_mut(raw.cast::<u8>(), finn_len) };
        let res =
            match i2c::encode_i2c_buffer_rw_finn(req, req.write.then_some(&*msg_buf), finn_buf) {
                Some(written) if written == finn_len => {
                    let sent = self.forward_rm_control_obj_flags_live(
                        bar0,
                        self.static_info.internal_client,
                        handle,
                        i2c::CMD_I2C_TRANSACTION,
                        i2c::NVOS54_FLAGS_FINN_SERIALIZED,
                        finn_buf,
                    );
                    match sent {
                        Ok(NvStatus::OK) if !req.write => {
                            match i2c::decode_i2c_buffer_read_finn(finn_buf, msg_buf) {
                                Some(n) if n == msg_buf.len() => Ok(NvStatus::OK),
                                _ => Err(NvStatus::INVALID_DATA),
                            }
                        }
                        other => other,
                    }
                }
                _ => Err(NvStatus::INVALID_ARGUMENT),
            };
        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
        res
    }
    /// `NV2080_CTRL_CMD_GR_GET_SM_ISSUE_THROTTLE_CTRL` (`0x2080_123d`, 2,044 B):
    /// CPU-RM answers from the GR0 static list returned by internal GSP-RM control
    /// `0x2080_0b05` (`kgraphicsLoadStaticInfo_KERNEL`, #209 / `nvdriver/nvdriver#2836`).
    #[inline(never)]
    fn query_sm_issue_throttle_ctrl(
        &mut self,
        bar0: &mut MappedBar0,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::rmapi::kernel_graphics as kgr;
        if !self.ready || self.static_info.internal_client == 0 || self.internal_subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if params.len() != kgr::SM_ISSUE_THROTTLE_LIST_BYTES {
            return Ok(NvStatus(0x3a));
        }
        let raw = unsafe {
            ExAllocatePool2(
                POOL_FLAG_NON_PAGED,
                kgr::INTERNAL_STATIC_SM_ISSUE_THROTTLE_BYTES,
                NVWIN_POOL_TAG,
            )
        };
        if raw.is_null() {
            return Ok(NvStatus(0x51));
        }
        let table = unsafe {
            core::slice::from_raw_parts_mut(
                raw.cast::<u8>(),
                kgr::INTERNAL_STATIC_SM_ISSUE_THROTTLE_BYTES,
            )
        };
        zero_bytes(table);
        let reply = self.forward_rm_control_obj_live(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            kgr::CMD_INTERNAL_STATIC_GET_SM_ISSUE_THROTTLE_CTRL,
            table,
        );
        let st = match reply {
            Ok(NvStatus::OK) => {
                let gr0 = &table[..kgr::SM_ISSUE_THROTTLE_LIST_BYTES];
                kgr::sm_issue_throttle_ctrl(params, Some(gr0))
            }
            Ok(NvStatus::NOT_SUPPORTED) => kgr::sm_issue_throttle_ctrl(params, None),
            _ => NvStatus(0x40),
        };
        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
        Ok(st)
    }

    /// `NV2080_CTRL_CMD_FB_STATS_GET` (`0x2080_132f`, 9,728 B):
    /// writes the global totals and CPU-RM entry from the decoded static config's FB regions
    /// (`subdeviceCtrlCmdFbStatsGet_IMPL`, 615+), then queries GSP-RM's entry via internal
    /// control `NV2080_CTRL_CMD_GSP_FB_STATS_GET` (`0x2080_132a`, 4,848 B).
    #[inline(never)]
    fn query_fb_stats_get(
        &mut self,
        bar0: &mut MappedBar0,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::fb_heap_gmc;
        if !self.ready || self.static_info.internal_client == 0 || self.internal_subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if params.len() != fb_heap_gmc::FB_STATS_BYTES {
            return Ok(NvStatus(0x3a));
        }
        let stats = self.config.fb_stats(
            !self.config.is_tesla(),
            true,
            0,
            fb_heap_gmc::GB20X_CLIENT_CONTEXT_RESERVE,
            0,
        );
        if !stats.write(params) {
            return Ok(NvStatus(0xffff));
        }
        zero_bytes(&mut params[fb_heap_gmc::FB_STATS_GSP_ENTRY..]);
        self.forward_rm_control_obj_live(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            fb_heap_gmc::CMD_GSP_FB_STATS_GET,
            &mut params[fb_heap_gmc::FB_STATS_GSP_ENTRY..],
        )
    }

    /// Translates `0x2080_9004` (`NV2080_CTRL_CMD_CLK_GET_INFO_V2`, stride `0x30`) to
    /// R620 `0x2080_1037` (`0x1788` B, REA 1030 `clocks1030.out:37`) so live hardware
    /// GPC/MCLK/VIDEO frequencies are reported directly from GSP-RM.
    #[inline(never)]
    fn query_clocks_9004_via_1037(
        &mut self,
        bar0: &mut MappedBar0,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        const CLK_1037_SIZE: usize = 0x1788;
        let raw = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, CLK_1037_SIZE, NVWIN_POOL_TAG) };
        if raw.is_null() {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(raw.cast::<u8>(), CLK_1037_SIZE) };
        zero_bytes(buf);
        buf[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
        let res = self.forward_rm_control_obj_live(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            0x2080_1037,
            buf,
        );
        if matches!(res, Ok(NvStatus::OK)) {
            let gpc_khz = nv_win_core::le::idx::u32(buf, 0x20);
            let mclk_khz = nv_win_core::le::idx::u32(buf, 0x24);
            let vid_khz = nv_win_core::le::idx::u32(buf, 0x28);
            let count = nv_win_core::le::idx::u32(params, 4).min(32) as usize;
            for i in 0..count {
                let base = 8 + i * 0x30;
                if base + 0x30 > params.len() {
                    break;
                }
                let rm_dom = nv_win_core::le::idx::u32(params, base + 4);
                let freq = match rm_dom {
                    0x0000_0001 | 0x0000_1000 => gpc_khz,
                    0x0000_0010 => mclk_khz,
                    0x0010_0000 => vid_khz,
                    _ => 0,
                };
                nv_win_core::le::idx::put_u32(params, base + 8, freq);
            }
        }
        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
        res
    }

    /// Allocates an RM object live on RTX 5090 GSP-RM (`func::GSP_RM_ALLOC = 0x67`, `RmAllocHeader`).
    #[inline(never)]
    pub(crate) fn forward_rm_alloc_live(
        &mut self,
        bar0: &mut MappedBar0,
        client: u32,
        parent: u32,
        object: u32,
        class: u32,
        params: &mut [u8],
    ) -> AllocReceipt {
        use nv_win_core::gpu::gsp_rpc::{RmAllocHeader, RPC_MAX_LENGTH_620};
        if !self.ready || client == 0 {
            return AllocReceipt::Absent(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return AllocReceipt::Absent(status);
        }
        let req = RmAllocHeader {
            client,
            parent,
            object,
            class,
            status: 0,
            params_size: params.len() as u32,
        };
        let Ok(len) = req.encode(params, &mut self.wire_buf) else {
            return AllocReceipt::Absent(NvStatus::INVALID_ARGUMENT);
        };
        let seq = match self.push_wire_rpc(Some(bar0), func::GSP_RM_ALLOC, len) {
            Ok(seq) => seq,
            // A failed single-chunk send never published its cursor.
            // Earlier chunks may have escaped on a segmented send.
            Err(e) if len <= RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES => {
                return AllocReceipt::Absent(e);
            }
            Err(e) => return AllocReceipt::Unresolved(e),
        };
        match self.alloc_reply(bar0, seq, req, params) {
            Ok(NvStatus::OK) => AllocReceipt::Accepted,
            Ok(s) => AllocReceipt::Absent(s),
            Err(e) => AllocReceipt::Unresolved(e),
        }
    }

    #[inline(never)]
    fn alloc_reply(
        &mut self,
        bar0: &mut MappedBar0,
        seq: u32,
        request: nv_win_core::gpu::gsp_rpc::RmAllocHeader,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::gsp_rpc::{rpc_status, RmAllocHeader, RM_ALLOC_HEADER_BYTES};
        let dl = now_us().saturating_add(500_000);
        while now_us() < dl {
            let left = dl.saturating_sub(now_us());
            match self.recv_msg_620(bar0, left.min(25_000))? {
                None => {}
                Some(Msg620::Rpc(rpc, plen))
                    if rpc.function == func::GSP_RM_ALLOC && rpc.sequence == seq =>
                {
                    let pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
                    self.health.answered();
                    if rpc.rpc_result != 0 {
                        // The reply to this request, carrying a refusal:
                        // the object does not exist, as after a status in
                        // the reply's own header. The control and FREE
                        // paths return this word as their status too.
                        // Build 2560 took it for a request without a known
                        // outcome, which kept the channel of a refused
                        // sibling or object from ever being released.
                        let status = rpc_status(rpc.rpc_result, false);
                        return if status == NvStatus::OK {
                            Err(NvStatus::INVALID_DATA)
                        } else {
                            Ok(status)
                        };
                    }
                    if plen < RM_ALLOC_HEADER_BYTES || pstart + plen > self.scratch.len() {
                        return Err(NvStatus::INVALID_DATA);
                    }
                    let (rep_hdr, rep_params) =
                        RmAllocHeader::decode(&self.scratch[pstart..pstart + plen])
                            .map_err(|_| NvStatus::INVALID_DATA)?;
                    // 518a/b verified this tuple before admitting each
                    // ALLOC pair. Preserve inputs on a foreign response.
                    if rep_hdr.client != request.client
                        || rep_hdr.parent != request.parent
                        || rep_hdr.object != request.object
                        || rep_hdr.class != request.class
                    {
                        return Err(NvStatus::INVALID_DATA);
                    }
                    let copy_len = rep_params.len().min(params.len());
                    params[..copy_len].copy_from_slice(&rep_params[..copy_len]);
                    return Ok(NvStatus(rep_hdr.status));
                }
                _ => {}
            }
            if let Some(status) = self.refusal() {
                return Err(status);
            }
        }
        Err(self.wait_expired(func::GSP_RM_ALLOC, seq))
    }

    /// Frees an RM object live on RTX 5090 GSP-RM (`func::FREE = 0x0a`, `FreePayload`).
    #[inline(never)]
    pub fn forward_rm_free_live(
        &mut self,
        bar0: &mut MappedBar0,
        client: u32,
        parent: u32,
        object: u32,
    ) -> Result<NvStatus, NvStatus> {
        use nv_win_core::gpu::gsp_rpc::{FreePayload, FREE_PAYLOAD_BYTES};
        if !self.ready || client == 0 || object == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        let req = FreePayload {
            client,
            parent,
            object,
            status: 0,
        };
        let encoded_len = req
            .encode(&mut self.wire_buf[..FREE_PAYLOAD_BYTES])
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let seq = self.push_wire_rpc(Some(bar0), func::FREE, encoded_len)?;
        let dl = now_us().saturating_add(500_000);
        while now_us() < dl {
            let left = dl.saturating_sub(now_us());
            match self.recv_msg_620(bar0, left.min(25_000))? {
                None => {}
                Some(Msg620::Rpc(rpc, _)) if rpc.function == func::FREE && rpc.sequence == seq => {
                    // 1402fa1c2 and 1402fe2b4 preserve the common
                    // synchronous result, including on a header-only
                    // response. P+0c at 1402fe2cf is diagnostic only.
                    self.health.answered();
                    return Ok(nv_win_core::gpu::gsp_rpc::rpc_status(rpc.rpc_result, false));
                }
                _ => {}
            }
            if let Some(status) = self.refusal() {
                return Err(status);
            }
        }
        Err(self.wait_expired(func::FREE, seq))
    }

    /// PASSIVE_LEVEL, one R620 internal subdevice per firmware start.
    /// 621.47 1402d9900, 1402d9635, 141946c10, 1402d9161.
    #[inline(never)]
    pub(crate) unsafe fn start_readings(&mut self, bar0: &mut MappedBar0) -> Result<(), NvStatus> {
        use nv_win_core::gpu::cuda_limit::TransportFailure;
        if self.rusd_dma.is_some() || !self.ready {
            return Err(nv_win_core::rmapi::status::INVALID_STATE);
        }
        let page =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) }
                .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        let init = rusd::init_params(true, page.phys_addr());
        // Even a lost INIT reply can leave firmware writing. Release only with the queue DMA.
        self.rusd_dma = Some(page);
        let mut send = |cmd, params: &[u8]| match self.forward_input_only_control_staged(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            cmd,
            params,
        ) {
            Ok(NvStatus::OK) => Ok(()),
            Ok(s) | Err(TransportFailure::Published(s) | TransportFailure::NotPublished(s)) => {
                Err(s)
            }
        };
        send(rusd::CMD_INIT_USER_SHARED_DATA, &init)?;
        // The initial subscription has no objects. WDDM then opens class DE with mask 5Fh.
        for mask in [0, rusd::WDDM_POLL_MASK] {
            let request = rusd::PollRequest {
                mask,
                interval_ms: nv_win_core::profile::v620_85_02::PROFILE
                    .rusd
                    .poll_interval_default_ms,
            };
            send(
                rusd::CMD_SET_DATA_POLL,
                &rusd::set_data_poll_params(request),
            )?;
        }
        self.rusd_polling = true;
        Ok(())
    }

    // 621.47 1402d96b0 detaches even after partial setup. Keep DMA until halt.
    fn stop_readings(&mut self, bar0: &mut MappedBar0) {
        self.rusd_polling = false;
        if self.rusd_dma.is_none() || !self.ready || self.refusal().is_some() {
            return;
        }
        let result = self.forward_input_only_control_staged(
            bar0,
            self.static_info.internal_client,
            self.internal_subdevice,
            rusd::CMD_INIT_USER_SHARED_DATA,
            &rusd::init_params(false, 0),
        );
        if !matches!(result, Ok(NvStatus::OK)) {
            klog::record(b"RusdStopFail", 0, 0, 0, 0);
        }
    }

    fn readings(&self) -> Option<SharedReadings<'_>> {
        if !self.ready || !self.rusd_polling || self.refusal().is_some() {
            return None;
        }
        self.rusd_dma.as_ref().map(SharedReadings)
    }

    /// Valid until the worker has joined and admin users have drained at stop.
    pub(crate) fn readings_source(&self) -> Option<*const u8> {
        Some(self.readings()?.0.as_ptr())
    }

    pub(crate) fn shared_clocks(&self) -> Option<(u32, u32, u32)> {
        rusd::wddm_clocks(&mut self.readings()?)
    }

    pub(crate) fn shared_temperature(&self) -> Option<u32> {
        rusd::wddm_temperature(&mut self.readings()?)
    }

    pub(crate) fn shared_power_deci_pct(&self) -> Option<u32> {
        rusd::wddm_power_deci_pct(&mut self.readings()?)
    }

    /// Queries live GPU temperature in deci-Celsius (`1 = 0.1 C`, matching `DXGK_ADAPTER_PERFDATA`)
    /// from the live RTX 5090 GSP-RM via `NV2080_CTRL_CMD_THERM_POLICY_GET_STATUS` (`0x2080_852b`,
    /// `0xcfc` B). Uses caller-provided NonPagedPool `params_buf` to keep stack usage minimal.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding exclusive ownership of `self`
    /// (GSP lock held) with a valid mapped `bar0` and nonpaged `params_buf`.
    #[inline(never)]
    pub unsafe fn query_live_temp_deci_c(
        &mut self,
        bar0: &mut MappedBar0,
        params_buf: &mut [u8],
    ) -> Option<u32> {
        const THERM_POLICY_STATUS_CMD: u32 = 0x2080_852b;
        const THERM_POLICY_STATUS_LEN: usize = 0xcfc;
        const TJMAX_24_8: i32 = 90 * 256; // 90.0 C GB202 TjMax (T.Limit reference)

        if !self.ready || params_buf.len() < THERM_POLICY_STATUS_LEN {
            return None;
        }
        let buf = &mut params_buf[..THERM_POLICY_STATUS_LEN];
        zero_bytes(buf);
        nv_win_core::le::idx::put_u32(buf, 0, 0x3);
        match self.forward_rm_control_live(bar0, THERM_POLICY_STATUS_CMD, buf) {
            Ok(NvStatus::OK) => {
                let t_limit_24_8 = nv_win_core::le::idx::u32(buf, 0x2e0) as i32;
                if t_limit_24_8 <= 0 || t_limit_24_8 > 100 * 256 {
                    return None;
                }
                let temp_24_8 = TJMAX_24_8.saturating_sub(t_limit_24_8);
                let deci_c = ((i64::from(temp_24_8) * 10 + 128) / 256).clamp(0, 1250) as u32;
                Some(deci_c)
            }
            _ => None,
        }
    }

    /// What is known only for one start of the firmware: the power limit range and default,
    /// and the thermal channel map.
    fn forget_session_facts(&mut self) {
        self.hotplug_event_handle = 0;
        self.hotplug_event_unresolved = false;
        self.hotplug_registered = false;
        self.hotplug_events = 0;
        self.last_hotplug_data = 0;
        self.internal_disp_common = 0;
        self.disp_common_unresolved = false;
        self.internal_zbc_clear = 0;
        self.zbc_clear_unresolved = false;
        self.internal_i2c = 0;
        self.i2c_unresolved = false;
        self.power_range = None;
        self.power_default_mw = None;
        self.power_set_seen = false;
        self.power_raised = false;
        self.power_pending_raises = None;
        self.clk_domains = None;
        self.clk_gpc_tracker = nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker::default();
        self.clk_mem_tracker = nv_win_core::gpu::gsp_clk_offset::ClkDomainTracker::default();
        self.applied_gpc_max_mhz = 0;
        self.gpc_max_uncertain = false;
        self.thermal_poll_max_us = 0;
        self.thermal = ThermalSource::Unprobed;
        self.thermal_misses = 0;
    }

    /// The default power limit, whether a set was forwarded since the start of the
    /// firmware, and whether the limit may be above the default now.
    pub fn power_default(&self) -> (Option<u32>, bool, bool) {
        (
            self.power_default_mw,
            self.power_set_seen,
            self.power_raised,
        )
    }

    /// Longest time one [`Self::poll_thermal`] took in this firmware session, microseconds.
    pub fn thermal_poll_max_us(&self) -> u32 {
        self.thermal_poll_max_us
    }

    /// GPU, hotspot and memory junction temperature in one request (`0x2080_853b`), or the
    /// single read (`0x2080_852b`) when the firmware refuses the channels, their list does not
    /// have the known layout, or the GPU channel disagrees with the single read.
    ///
    /// The record layout of `0x2080_853b` on this firmware is INFERRED (see
    /// `nv_win_core::gpu::thermal_channels`). The channels are therefore used only after their
    /// GPU temperature agreed with the single read once (klog `ThermMap`, `ThermRaw`), and are
    /// given up after three replies in a row without a plausible GPU temperature (`ThermSrc`).
    ///
    /// All requests of one poll share one deadline of [`ThermalSource::POLL_BUDGET_US`]: a
    /// request is not sent after it and no reply is awaited past it, so a firmware that
    /// stopped answering costs the caller at most that long per poll and the reading is
    /// reported missing (klog `ThermSlow`: time spent in microseconds, source state).
    ///
    /// `buf` is non-paged and at least `ThermalSource::BUFFER` bytes. PASSIVE_LEVEL, GSP owner held.
    ///
    /// # Safety
    ///
    /// Must be called at `PASSIVE_LEVEL` while holding the GSP owner lock and
    /// exclusive access to `self`, with a valid mapped `bar0` and nonpaged `buf`.
    #[inline(never)]
    pub unsafe fn poll_thermal(&mut self, bar0: &mut MappedBar0, buf: &mut [u8]) -> ThermalSample {
        if !self.ready || buf.len() < ThermalSource::BUFFER {
            return ThermalSample::default();
        }
        let start = now_us();
        self.control_deadline_us = start.saturating_add(ThermalSource::POLL_BUDGET_US).max(1);
        let sample = unsafe { self.poll_thermal_within(bar0, buf) };
        let end = self.control_deadline_us;
        self.control_deadline_us = 0;
        let now = now_us();
        let spent = u32::try_from(now.saturating_sub(start)).unwrap_or(u32::MAX);
        self.thermal_poll_max_us = self.thermal_poll_max_us.max(spent);
        if sample.reading.gpu_mc.is_none() && now >= end {
            klog::record(
                b"ThermSlow",
                now.saturating_sub(start),
                u64::from(matches!(self.thermal, ThermalSource::Channels(_))),
                0,
                0,
            );
        }
        sample
    }

    /// The requests of [`Self::poll_thermal`], under the deadline it set.
    #[inline(never)]
    unsafe fn poll_thermal_within(
        &mut self,
        bar0: &mut MappedBar0,
        buf: &mut [u8],
    ) -> ThermalSample {
        let mut sample = ThermalSample::default();
        if matches!(self.thermal, ThermalSource::Unprobed) {
            let verdict = unsafe { self.probe_thermal_channels(bar0, buf) };
            if now_us() >= self.control_deadline_us {
                // The budget ended inside the probe: its verdict says nothing about the
                // channels. Ask again on the next poll, three times at most, then keep
                // to the single read (klog `ThermSrc` 3).
                self.thermal_misses = self.thermal_misses.saturating_add(1);
                if self.thermal_misses >= 3 {
                    self.thermal = ThermalSource::Single;
                    self.thermal_misses = 0;
                    klog::record(b"ThermSrc", 3, 0, 0, 0);
                }
                return sample;
            }
            self.thermal = verdict;
            self.thermal_misses = 0;
        }
        if let ThermalSource::Channels(map) = self.thermal {
            let reading = self.read_thermal_channels(bar0, &map, buf);
            if reading.gpu_mc.is_some() {
                self.thermal_misses = 0;
                sample.reading = reading;
                sample.source = ThermalSample::CHANNELS;
                return sample;
            }
            self.thermal_misses = self.thermal_misses.saturating_add(1);
            if self.thermal_misses >= 3 {
                self.thermal = ThermalSource::Single;
                klog::record(b"ThermSrc", 2, u64::from(self.thermal_misses), 0, 0);
            }
        }
        if let Some(deci_c) = unsafe { self.query_live_temp_deci_c(bar0, buf) } {
            sample.reading.gpu_mc = Some(deci_c as i32 * 100);
            sample.source = ThermalSample::SINGLE;
        }
        sample
    }

    #[inline(never)]
    fn read_thermal_channels(
        &mut self,
        bar0: &mut MappedBar0,
        map: &nv_win_core::gpu::thermal_channels::ThermalChannelMap,
        buf: &mut [u8],
    ) -> nv_win_core::gpu::thermal_channels::ThermalReading {
        use nv_win_core::gpu::thermal_channels as tc;
        if !map.encode_status_request(&ThermalSource::LAYOUT, buf) {
            return tc::ThermalReading::default();
        }
        let request = &mut buf[..ThermalSource::LAYOUT.status_size];
        match self.forward_rm_control_live(bar0, tc::CMD_THERMAL_CHANNEL_GET_STATUS, request) {
            Ok(NvStatus::OK) => map.decode_status(&ThermalSource::LAYOUT, request),
            _ => tc::ThermalReading::default(),
        }
    }

    /// Decides once per firmware session whether the channels can be trusted.
    /// klog `ThermMap`: verdict (1 channels, 2 single read) and the step that decided
    /// (1 list refused, 2 list not understood, 3 no GPU temperature, 4 no single read,
    /// 5 disagreement, 0 agreed); channel indices (`0xff` absent); GPU temperature of the
    /// channel and of the single read in millidegrees. `ThermRaw`: the GPU status record.
    #[inline(never)]
    unsafe fn probe_thermal_channels(
        &mut self,
        bar0: &mut MappedBar0,
        buf: &mut [u8],
    ) -> ThermalSource {
        use nv_win_core::gpu::thermal_channels as tc;
        let layout = &ThermalSource::LAYOUT;
        let single = |why: u64, indices: u64, gpu: Option<i32>, other: Option<i32>| {
            klog::record(
                b"ThermMap",
                2 | why << 8,
                indices,
                gpu.map_or(u64::MAX, |mc| mc as u32 as u64),
                other.map_or(u64::MAX, |mc| mc as u32 as u64),
            );
            ThermalSource::Single
        };
        let list = &mut buf[..layout.info_size];
        zero_bytes(list);
        if self.forward_rm_control_live(bar0, tc::CMD_THERMAL_CHANNEL_GET_INFO, list)
            != Ok(NvStatus::OK)
        {
            return single(1, 0, None, None);
        }
        let Some(map) = tc::ThermalChannelMap::from_info(layout, list) else {
            return single(2, 0, None, None);
        };
        let index = |ch: Option<tc::Channel>| ch.map_or(0xff, |ch| u64::from(ch.index));
        let indices = index(Some(map.gpu)) | index(map.hotspot) << 8 | index(map.memory) << 16;
        let reading = self.read_thermal_channels(bar0, &map, buf);
        if let Some(raw) = map.gpu_record(layout, buf) {
            klog::record(
                b"ThermRaw",
                u64::from(raw[0]),
                u64::from(raw[1]),
                u64::from(raw[2]),
                u64::from(raw[3]),
            );
        }
        let Some(gpu_mc) = reading.gpu_mc else {
            return single(3, indices, None, None);
        };
        let Some(deci_c) = (unsafe { self.query_live_temp_deci_c(bar0, buf) }) else {
            return single(4, indices, Some(gpu_mc), None);
        };
        let other_mc = deci_c as i32 * 100;
        if !tc::agrees(gpu_mc, other_mc) {
            return single(5, indices, Some(gpu_mc), Some(other_mc));
        }
        klog::record(
            b"ThermMap",
            1,
            indices,
            u64::from(gpu_mc as u32),
            u64::from(other_mc as u32),
        );
        ThermalSource::Channels(map)
    }

    /// Restores the power limit to the default of this firmware session through the same
    /// range check as any other set. Nothing is sent unless the limit may be ABOVE the
    /// default ([`Self::note_set_result`]): a limit the user lowered stays where it is, because a back off must never raise a limit (measured on
    /// the RTX 5090: 500 W restored to 575 W heated the card into a stop).
    /// klog `OcPwrDef`: milliwatts, status.
    /// PASSIVE_LEVEL, GSP owner held.
    #[inline(never)]
    pub fn restore_power_default(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> nv_win_core::gpu::oc_watchdog::Restored {
        use nv_win_core::gpu::oc_watchdog::Restored;
        use nv_win_core::rmapi::set_gate;
        let (Some(mw), true) = (self.power_default_mw, self.power_raised) else {
            return Restored::NothingToRestore;
        };
        let mut request = set_gate::power_limit_request(mw);
        let sent = self
            .vet_set_control(bar0, set_gate::POWER_LIMIT_SET, &request)
            .and_then(|()| {
                self.forward_rm_control_live(bar0, set_gate::POWER_LIMIT_SET, &mut request)
            });
        // The request is the default, so an accepted one clears `power_raised`.
        self.note_set_result(set_gate::POWER_LIMIT_SET, &sent);
        let status = match sent {
            Ok(st) | Err(st) => st,
        };
        klog::record(b"OcPwrDef", u64::from(mw), u64::from(status.0), 0, 0);
        if sent == Ok(NvStatus::OK) {
            Restored::Done
        } else {
            Restored::Failed
        }
    }

    /// Snapshot of host-owned clock override state `(gpc_offset_mhz, mem_offset_mhz, gpc_max_mhz)`.
    pub fn clock_override_state(&self) -> (i32, i32, u32) {
        (
            self.clk_gpc_tracker.applied_mhz,
            self.clk_mem_tracker.applied_mhz,
            self.applied_gpc_max_mhz,
        )
    }

    fn classify_external_clock_control(&self, cmd: u32, params: &[u8]) -> ExternalClockControl {
        use nv_win_core::gpu::gsp_clk_offset as co;
        match cmd {
            co::CMD_PERF_LIMITS_SET_STATUS_V2 => {
                if co::perf_limits_mentions_gpc_max(params) {
                    ExternalClockControl::CeilingReset
                } else {
                    ExternalClockControl::None
                }
            }
            co::CMD_PERF_LOCKED_CLOCKS_RESET => {
                if co::is_nvml_locked_clocks_control(params) {
                    ExternalClockControl::CeilingReset
                } else {
                    ExternalClockControl::None
                }
            }
            co::CMD_CLK_DOMAINS_SET_CONTROL => {
                let Some(domains) = self.clk_domains else {
                    return ExternalClockControl::None;
                };
                let gpc_delta = domains
                    .gpc
                    .and_then(|d| co::read_control_domain_delta_khz(params, d.index));
                let mem_delta = domains
                    .mclk
                    .and_then(|d| co::read_control_domain_delta_khz(params, d.index));
                if gpc_delta.is_some() || mem_delta.is_some() {
                    ExternalClockControl::Offsets {
                        gpc_delta,
                        mem_delta,
                    }
                } else {
                    ExternalClockControl::None
                }
            }
            _ => ExternalClockControl::None,
        }
    }

    fn reconcile_external_clock_control(
        &mut self,
        ext: ExternalClockControl,
        res: &Result<NvStatus, NvStatus>,
        published: bool,
    ) {
        use nv_win_core::gpu::gsp_clk_offset::ExternalDeltaMatch;
        match ext {
            ExternalClockControl::None => {}
            ExternalClockControl::CeilingReset => match res {
                Ok(NvStatus::OK) => {
                    self.applied_gpc_max_mhz = 0;
                    self.gpc_max_uncertain = false;
                }
                Ok(_) => {}
                Err(_) if published => {
                    if self.applied_gpc_max_mhz != 0 {
                        self.gpc_max_uncertain = true;
                    }
                }
                Err(_) => {}
            },
            ExternalClockControl::Offsets {
                gpc_delta,
                mem_delta,
            } => match res {
                Ok(NvStatus::OK) => {
                    if let Some(khz) = gpc_delta {
                        match self.clk_gpc_tracker.classify_external_delta(khz, 0) {
                            ExternalDeltaMatch::Changed => self.clk_gpc_tracker.yield_ownership(),
                            ExternalDeltaMatch::Inconclusive => {
                                self.clk_gpc_tracker.mark_external_ambiguous_delta(khz);
                            }
                            ExternalDeltaMatch::Unchanged => {}
                        }
                    }
                    if let Some(khz) = mem_delta {
                        match self.clk_mem_tracker.classify_external_delta(khz, 0) {
                            ExternalDeltaMatch::Changed => self.clk_mem_tracker.yield_ownership(),
                            ExternalDeltaMatch::Inconclusive => {
                                self.clk_mem_tracker.mark_external_ambiguous_delta(khz);
                            }
                            ExternalDeltaMatch::Unchanged => {}
                        }
                    }
                }
                Ok(_) => {}
                Err(_) if published => {
                    if let Some(khz) = gpc_delta {
                        self.clk_gpc_tracker.mark_external_ambiguous_delta(khz);
                    }
                    if let Some(khz) = mem_delta {
                        self.clk_mem_tracker.mark_external_ambiguous_delta(khz);
                    }
                }
                Err(_) => {}
            },
        }
    }

    /// Applies opt-in `GPCCLK` / `MCLK` offsets (MHz) via GSP-RM's `0x2080_9029` (`GET_INFO`) ->
    /// `0x2080_9030` (`GET_CONTROL`) -> `0x2080_d031` (`SET_CONTROL`) sequence, clamped to VBIOS
    /// bounds (`#266`). Uses NonPagedPool scratch to stay well below the 1 KiB kernel stack budget.
    /// `PASSIVE_LEVEL`, GSP owner held.
    #[inline(never)]
    pub fn apply_clock_offsets_live(
        &mut self,
        bar0: &mut MappedBar0,
        gpc_mhz: i32,
        mem_mhz: i32,
    ) -> Result<nv_win_core::gpu::gsp_clk_offset::AppliedOffsets, NvStatus> {
        self.apply_clock_offsets_filtered(bar0, gpc_mhz, mem_mhz, true, true)
    }

    #[inline(never)]
    fn apply_clock_offsets_filtered(
        &mut self,
        bar0: &mut MappedBar0,
        gpc_mhz: i32,
        mem_mhz: i32,
        allow_gpc: bool,
        allow_mem: bool,
    ) -> Result<nv_win_core::gpu::gsp_clk_offset::AppliedOffsets, NvStatus> {
        use nv_win_core::gpu::gsp_clk_offset as co;

        if !self.ready || self.static_info.internal_client == 0 || self.internal_subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        if allow_gpc {
            self.clk_gpc_tracker
                .clear_suppression_if_target_changed(gpc_mhz);
        }
        if allow_mem {
            self.clk_mem_tracker
                .clear_suppression_if_target_changed(mem_mhz);
        }
        let need_gpc = allow_gpc && self.clk_gpc_tracker.needs_sync(gpc_mhz);
        let need_mem = allow_mem && self.clk_mem_tracker.needs_sync(mem_mhz);
        if !need_gpc && !need_mem {
            return Ok(co::AppliedOffsets::default());
        }

        let raw =
            unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, co::CONTROL_BYTES, NVWIN_POOL_TAG) };
        if raw.is_null() {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let result = (|| -> Result<co::AppliedOffsets, NvStatus> {
            let buf =
                unsafe { core::slice::from_raw_parts_mut(raw.cast::<u8>(), co::CONTROL_BYTES) };
            let client = self.static_info.internal_client;
            let subdev = self.internal_subdevice;

            let domains = match self.clk_domains {
                Some(d) => d,
                None => {
                    zero_bytes(&mut buf[..co::GET_INFO_BYTES_R620]);
                    let st = self.forward_rm_control_obj_live(
                        bar0,
                        client,
                        subdev,
                        co::CMD_CLK_DOMAINS_GET_INFO,
                        &mut buf[..co::GET_INFO_BYTES_R620],
                    )?;
                    if st != NvStatus::OK {
                        return Err(st);
                    }
                    let parsed = co::parse_prog_domains_r620(&buf[..co::GET_INFO_BYTES_R620])
                        .ok_or(NvStatus::NOT_SUPPORTED)?;
                    self.clk_domains = Some(parsed);
                    parsed
                }
            };

            if need_gpc && domains.gpc.is_none() {
                self.clk_gpc_tracker.yield_ownership();
            }
            if need_mem && domains.mclk.is_none() {
                self.clk_mem_tracker.yield_ownership();
            }
            let eff_gpc = need_gpc && domains.gpc.is_some();
            let eff_mem = need_mem && domains.mclk.is_some();
            if !eff_gpc && !eff_mem {
                return Ok(co::AppliedOffsets::default());
            }

            co::prepare_get_control(&domains, buf);
            let get_st = self.forward_rm_control_obj_live(
                bar0,
                client,
                subdev,
                co::CMD_CLK_DOMAINS_GET_CONTROL,
                buf,
            )?;
            if get_st != NvStatus::OK {
                return Err(get_st);
            }

            let req_gpc = if eff_gpc { gpc_mhz } else { 0 };
            let req_mem = if eff_mem { mem_mhz } else { 0 };
            let force_gpc_zero = eff_gpc && gpc_mhz == 0;
            let force_mem_zero = eff_mem && mem_mhz == 0;
            let applied = co::patch_control_offsets_with_reset(
                &domains,
                buf,
                req_gpc,
                req_mem,
                force_gpc_zero,
                force_mem_zero,
            );
            if applied.patched_mask == 0 {
                if eff_gpc && !force_gpc_zero {
                    self.clk_gpc_tracker.clear_uncertain();
                }
                if eff_mem && !force_mem_zero {
                    self.clk_mem_tracker.clear_uncertain();
                }
                return Ok(applied);
            }

            let published_before = self.cmdq_published_chunks;
            let set_res = self.forward_rm_control_obj_live(
                bar0,
                client,
                subdev,
                co::CMD_CLK_DOMAINS_SET_CONTROL,
                buf,
            );
            match set_res {
                Ok(NvStatus::OK) => {
                    if (applied.patched_mask & 1) != 0 {
                        self.clk_gpc_tracker
                            .record_confirmed(gpc_mhz, applied.gpc_khz);
                    }
                    if (applied.patched_mask & 2) != 0 {
                        self.clk_mem_tracker
                            .record_confirmed(mem_mhz, applied.mclk_khz);
                    }
                    klog::record(
                        b"OcClkOff",
                        u64::from(applied.gpc_khz as u32),
                        u64::from(applied.mclk_khz as u32),
                        u64::from(applied.patched_mask),
                        0,
                    );
                    Ok(applied)
                }
                Ok(rm_err) => {
                    klog::record(
                        b"OcClkOff",
                        u64::from(applied.gpc_khz as u32),
                        u64::from(applied.mclk_khz as u32),
                        u64::from(applied.patched_mask),
                        u64::from(rm_err.0),
                    );
                    Err(rm_err)
                }
                Err(transport_err) => {
                    if self.cmdq_published_chunks != published_before {
                        if (applied.patched_mask & 1) != 0 {
                            self.clk_gpc_tracker.record_ambiguous(applied.gpc_khz);
                        }
                        if (applied.patched_mask & 2) != 0 {
                            self.clk_mem_tracker.record_ambiguous(applied.mclk_khz);
                        }
                    }
                    Err(transport_err)
                }
            }
        })();
        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
        result
    }

    /// Applies or clears a host `GPCCLK` frequency ceiling (MHz) via `0x2080_e0af`
    /// (`PERF_LIMITS_SET_STATUS_V2`, 80,904 B) and companion `0x2080_206f`
    /// (`PERF_LOCKED_CLOCKS_RESET`, 12 B) when clearing back to `0` (`#266`).
    /// `PASSIVE_LEVEL`, GSP owner held.
    #[inline(never)]
    pub fn apply_gpc_clk_max_live(
        &mut self,
        bar0: &mut MappedBar0,
        max_mhz: u32,
    ) -> Result<u32, NvStatus> {
        use nv_win_core::gpu::gsp_clk_offset as co;

        if !self.ready || self.static_info.internal_client == 0 || self.internal_subdevice == 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if let Some(status) = self.refusal() {
            return Err(status);
        }
        let target = co::clamp_gpc_clk_max_mhz(max_mhz);
        if target == self.applied_gpc_max_mhz && !self.gpc_max_uncertain {
            return Ok(target.saturating_mul(1_000));
        }

        let raw = unsafe {
            ExAllocatePool2(
                POOL_FLAG_NON_PAGED,
                co::PERF_LIMITS_SET_STATUS_V2_BYTES,
                NVWIN_POOL_TAG,
            )
        };
        if raw.is_null() {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        let buf = unsafe {
            core::slice::from_raw_parts_mut(raw.cast::<u8>(), co::PERF_LIMITS_SET_STATUS_V2_BYTES)
        };
        let Some(freq_khz) = co::encode_gpc_clk_max_ceiling(buf, target) else {
            unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
            return Err(NvStatus::INVALID_ARGUMENT);
        };
        let client = self.static_info.internal_client;
        let subdev = self.internal_subdevice;
        let published_before = self.cmdq_published_chunks;
        let res = self.forward_rm_control_obj_live(
            bar0,
            client,
            subdev,
            co::CMD_PERF_LIMITS_SET_STATUS_V2,
            buf,
        );
        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };

        match res {
            Ok(NvStatus::OK) => {
                if target == 0 {
                    let mut rst = [0u8; co::PERF_LOCKED_CLOCKS_RESET_BYTES];
                    co::encode_gpc_clk_lock_reset(&mut rst);
                    match self.forward_rm_control_obj_live(
                        bar0,
                        client,
                        subdev,
                        co::CMD_PERF_LOCKED_CLOCKS_RESET,
                        &mut rst,
                    ) {
                        Ok(NvStatus::OK) => {}
                        Ok(rm_err) => {
                            self.gpc_max_uncertain = true;
                            klog::record(
                                b"OcClkMax",
                                u64::from(target),
                                u64::from(freq_khz),
                                0,
                                u64::from(rm_err.0),
                            );
                            return Err(rm_err);
                        }
                        Err(transport_err) => {
                            self.gpc_max_uncertain = true;
                            klog::record(
                                b"OcClkMax",
                                u64::from(target),
                                u64::from(freq_khz),
                                0,
                                u64::from(transport_err.0),
                            );
                            return Err(transport_err);
                        }
                    }
                }
                self.applied_gpc_max_mhz = target;
                self.gpc_max_uncertain = false;
                klog::record(b"OcClkMax", u64::from(target), u64::from(freq_khz), 0, 0);
                Ok(freq_khz)
            }
            Ok(rm_err) => {
                klog::record(
                    b"OcClkMax",
                    u64::from(target),
                    u64::from(freq_khz),
                    u64::from(rm_err.0),
                    0,
                );
                Err(rm_err)
            }
            Err(transport_err) => {
                if self.cmdq_published_chunks != published_before {
                    self.gpc_max_uncertain = true;
                }
                Err(transport_err)
            }
        }
    }

    /// Restores raised or possibly-raised host clock offsets back to `0` during a watchdog
    /// back-off. Never raises a confirmed negative underclock or clears a lowered GPC frequency
    /// ceiling (matching `docs/OVERCLOCK_DESIGN.md` 4.1 "a back off never raises anything").
    /// `PASSIVE_LEVEL`, GSP owner held.
    #[inline(never)]
    pub fn restore_clocks_default(
        &mut self,
        bar0: &mut MappedBar0,
    ) -> nv_win_core::gpu::oc_watchdog::Restored {
        use nv_win_core::gpu::oc_watchdog::Restored;

        let need_gpc = self.clk_gpc_tracker.may_be_raised();
        let need_mem = self.clk_mem_tracker.may_be_raised();
        if !need_gpc && !need_mem {
            return Restored::NothingToRestore;
        }
        let res = self.apply_clock_offsets_filtered(bar0, 0, 0, need_gpc, need_mem);
        let status = match res {
            Ok(_) => NvStatus::OK,
            Err(st) => st,
        };
        let still_raised =
            self.clk_gpc_tracker.may_be_raised() || self.clk_mem_tracker.may_be_raised();
        klog::record(
            b"OcClkDef",
            u64::from(need_gpc) | (u64::from(need_mem) << 1),
            u64::from(status.0),
            u64::from(still_raised),
            0,
        );
        if res.is_ok() && !still_raised {
            Restored::Done
        } else {
            Restored::Failed
        }
    }

    /// Drains any pending asynchronous GSP-RM events from `msgq` and logs them to `klog`
    /// (exposes `MMU_FAULT_QUEUED 0x1005`, `RC_TRIGGERED 0x1004`, `OS_ERROR_LOG 0x1006`).
    #[inline(never)]
    pub fn drain_events_to_klog(&mut self, bar0: &mut MappedBar0) {
        if !self.ready {
            return;
        }
        let mut n = 0u32;
        while n < 128 {
            match self.recv_msg_620(bar0, 0) {
                Ok(Some(Msg620::Rpc(rpc, plen))) => {
                    let pstart = MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
                    let rd = |off: usize| -> u32 {
                        let Some(end) = off.checked_add(4) else {
                            return 0;
                        };
                        if plen < end {
                            return 0;
                        }
                        pstart
                            .checked_add(off)
                            .and_then(|at| nv_win_core::le::get::u32(&self.scratch, at))
                            .unwrap_or(0)
                    };
                    if rpc.function != event::GSP_POST_NOCAT_RECORD {
                        klog::record(
                            b"GspEvt",
                            u64::from(rpc.function),
                            u64::from(rd(0)),
                            u64::from(rd(4)),
                            u64::from(rd(8)),
                        );
                    } else if plen > 0x58 && pstart + plen <= self.scratch.len() {
                        let tag = &self.scratch[pstart + 0x18..pstart + 0x20];
                        if tag[0] == b'G' && tag[1] == b'R' && tag[2] == 0 {
                            let mut off = 0x58usize;
                            while off + 16 <= plen.min(0x118) {
                                klog::record(
                                    b"GrNoc",
                                    u64::from(rd(off)),
                                    u64::from(rd(off + 4)),
                                    u64::from(rd(off + 8)),
                                    u64::from(rd(off + 12)),
                                );
                                off += 16;
                            }
                        } else if tag[0] == b'G' && tag[1] == b'E' && tag[2] == b'N' {
                            let mut off = 0x58usize;
                            while off + 16 <= plen.min(0xd8) {
                                klog::record(
                                    b"GeNoc",
                                    u64::from(rd(off)),
                                    u64::from(rd(off + 4)),
                                    u64::from(rd(off + 8)),
                                    u64::from(rd(off + 12)),
                                );
                                off += 16;
                            }
                        }
                    }
                }
                Ok(Some(Msg620::GmcApi(hdr, plen))) => {
                    klog::record(
                        b"GspGmc",
                        u64::from(hdr.command),
                        plen as u64,
                        u64::from(hdr.param),
                        0,
                    );
                }
                _ => break,
            }
            n += 1;
        }
    }

    /// The outcome of forwarding a set that [`Self::vet_set_control`] admitted; call it after
    /// every such forward. Tracks whether the power limit may be above its default:
    ///
    /// - accepted by the firmware: the limit is what was asked for, so a lower request after
    ///   a raised one leaves nothing to take back;
    /// - refused or unanswered: a request above the default may have taken effect, a request
    ///   at or below it changes nothing that is known.
    pub fn note_set_result(&mut self, cmd: u32, sent: &Result<NvStatus, NvStatus>) {
        if cmd != nv_win_core::rmapi::set_gate::POWER_LIMIT_SET {
            return;
        }
        let Some(raises) = self.power_pending_raises.take() else {
            return;
        };
        if *sent == Ok(NvStatus::OK) {
            self.power_raised = raises;
        } else {
            self.power_raised |= raises;
        }
    }

    /// Host half of `GPU_GET_INFO_V2` (`1404ad0d0`): the final status when host RM answers
    /// the whole list, `None` when the list has to go to the firmware (its entries are then
    /// marked) or names a case that is not derived. Shared by the KMT escape and the
    /// `NvAdminDevice` path. IRQL <= `DISPATCH_LEVEL`.
    #[inline(never)]
    pub fn gpu_info_host_pass(
        &mut self,
        bar0: &mut MappedBar0,
        params: &mut [u8],
        uptime_s: u32,
    ) -> Option<NvStatus> {
        use nv_win_core::rmapi::gpu_info::{host_pass, pdi_registers, Outcome, Static, BOOT_0};
        let mut config = Static::read(self.config.as_bytes());
        config.uptime_s = uptime_s;
        // Indices 0x23 / 0x24 are two register reads in host RM (#157). Only on a chip
        // whose register pair is known; a word that reads as a bus error pattern is not
        // an identifier, so the pair then goes to the firmware as before.
        config.pdi = pdi_registers(bar0.read32(BOOT_0)).and_then(|[lo, hi]| {
            let words = [bar0.read32(lo), bar0.read32(hi)];
            words
                .iter()
                .all(|&w| w != u32::MAX && w >> 16 != 0xbadf)
                .then_some(words)
        });
        let outcome = host_pass(params, config, |cmd, word| {
            self.forward_rm_control_live(bar0, cmd, word)
                .unwrap_or_else(|e| e)
        });
        match outcome {
            Outcome::Done(st) => Some(st),
            Outcome::Physical | Outcome::Undecoded => None,
        }
    }

    /// Host check of a set control before it is forwarded (issue #204). Only the power limit
    /// set has one: its value must lie inside the range the firmware reports in the power
    /// policy table. The table is read once per start of the firmware. IRQL <= `DISPATCH_LEVEL`.
    #[inline(never)]
    pub fn vet_set_control(
        &mut self,
        bar0: &mut MappedBar0,
        cmd: u32,
        params: &[u8],
    ) -> Result<(), NvStatus> {
        use nv_win_core::rmapi::set_gate;
        if cmd != set_gate::POWER_LIMIT_SET {
            return Ok(());
        }
        if self.power_range.is_none() {
            let size = set_gate::POWER_POLICY_TABLE_SIZE;
            // SAFETY: plain non-paged allocation, freed below.
            let raw = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size, NVWIN_POOL_TAG) };
            if !raw.is_null() {
                // SAFETY: `raw` is `size` zeroed bytes owned by this function.
                let table = unsafe { core::slice::from_raw_parts_mut(raw.cast::<u8>(), size) };
                if self.forward_rm_control_live(bar0, set_gate::POWER_POLICY_TABLE, table)
                    == Ok(NvStatus::OK)
                {
                    self.power_range = set_gate::PowerRange::from_table(table);
                    self.power_default_mw = set_gate::power_default_in_table(table);
                }
                // SAFETY: allocated above with the same tag.
                unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
            }
        }
        let vetted = set_gate::check_power_limit(params, self.power_range);
        self.power_set_seen |= vetted.is_ok();
        // Judged here, before the request is sent: the reply may overwrite the block.
        self.power_pending_raises = vetted
            .is_ok()
            .then(|| set_gate::power_limit_raises(params, self.power_default_mw));
        if let Err(st) = vetted {
            let mw = params
                .get(4..8)
                .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let (min_mw, max_mw) = self
                .power_range
                .map_or((0, 0), |range| (range.min_mw, range.max_mw));
            klog::record(
                b"SetRange",
                u64::from(cmd),
                u64::from(mw),
                (u64::from(max_mw) << 32) | u64::from(min_mw),
                u64::from(st.0),
            );
        }
        vetted
    }

    /// Dispatches a WDDM escape through `RmServer`, forwarding flat `NV0080`/`NV2080`
    /// `RM_CONTROL_INLINE` (`0x0500_002b`) controls directly over the live `GB202` GSP-RM ring
    /// using GSP's pre-allocated shadow handles and multi-record `CONTINUATION_RECORD` framing.
    ///
    /// # Safety
    ///
    /// Must be called at `IRQL <= DISPATCH_LEVEL` while holding exclusive access
    /// to `self` and `rm_server` (e.g., under the GSP owner lock and `state_lock`),
    /// with a valid mapped `bar0` and a caller-staged nonpaged `buf`. This method
    /// does not copy embedded user-mode pointers (`MmCopyVirtualMemory`); callers
    /// must stage/copy out any user-mode buffers at `PASSIVE_LEVEL` before and
    /// after calling `dispatch_escape`.
    #[inline(never)]
    pub unsafe fn dispatch_escape(
        &mut self,
        bar0: &mut MappedBar0,
        rm_server: &mut RmServer,
        identity: Option<ProbedIdentity>,
        buf: &mut [u8],
    ) -> Result<usize, NvStatus> {
        use nv_win_abi::wddm::{
            esc_id, NvlEscapeHeader, RmControlInlineHeader, NVL_ESC_HEADER_BYTES,
            NVL_ESC_STATUS_SUCCESS,
        };
        use nv_win_abi::Wire;
        use nv_win_core::gpu::gsp_pointer_controls;
        use nv_win_core::gpu::gsp_rpc::GspAbiVersion;

        if self.ready
            && buf.len() >= NVL_ESC_HEADER_BYTES
            && let Ok(hdr) = NvlEscapeHeader::decode(&buf[..NVL_ESC_HEADER_BYTES])
        {
            let total_size = hdr.size as usize;
            if hdr.is_valid_signature()
                && hdr.escape_id == esc_id::RM_CONTROL_INLINE
                && total_size >= NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE
                && total_size <= buf.len()
            {
                let payload = &mut buf[NVL_ESC_HEADER_BYTES..total_size];
                if let Ok(mut ch) =
                    RmControlInlineHeader::decode(&payload[..RmControlInlineHeader::SIZE])
                {
                    if let Err(st) = rm_server.check_control_handles(ch.h_client, ch.h_object) {
                        ch.status = st.0;
                        let _ = ch.encode(&mut payload[..RmControlInlineHeader::SIZE]);
                        buf[0x2c..0x30].copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
                        return Ok(total_size);
                    }
                    let abi = identity.map_or(GspAbiVersion::R620, |id| id.gsp_abi);
                    let is_cpu_local = matches!(
                        ch.cmd,
                        0x0080_0289 // Device role from host RM
                            | 0x2080_0142 // CPU-side timer/OS info
                            | 0x2080_0406 // TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO
                    );
                    let need = RmControlInlineHeader::SIZE.saturating_add(ch.params_size as usize);
                    // 1404ad0d0 walks the list in host RM. Only a list holding
                    // firmware-owned entries reaches GSP, with those marked.
                    if ch.cmd == nv_win_core::rmapi::gpu_info::CMD && need <= payload.len() {
                        let params = &mut payload[RmControlInlineHeader::SIZE..need];
                        let uptime_s = rm_server.uptime_seconds();
                        if let Some(st) = self.gpu_info_host_pass(bar0, params, uptime_s) {
                            ch.status = st.0;
                            let _ = ch.encode(&mut payload[..RmControlInlineHeader::SIZE]);
                            buf[0x2c..0x30].copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
                            return Ok(total_size);
                        }
                    }
                    if !is_cpu_local
                        && need <= payload.len()
                        && gsp_pointer_controls::forwards_flat(abi, ch.cmd)
                        && !nv_win_core::rmapi::stock_local::keeps_local_for(identity, ch.cmd)
                    {
                        let params = &mut payload[RmControlInlineHeader::SIZE..need];
                        let sent = if ch.cmd
                            == nv_win_core::gpu::cuda_limit::CMD_PERF_CUDA_LIMIT_SET_CONTROL
                        {
                            self.set_cuda_limit_for_caller(
                                bar0,
                                rm_server,
                                ch.h_client,
                                ch.h_object,
                                params,
                            )
                        } else {
                            nv_win_core::rmapi::stock_local::prepare_forward(ch.cmd, params);
                            let vetted = self.vet_set_control(bar0, ch.cmd, params);
                            let sent = vetted
                                .and_then(|()| self.forward_rm_control_live(bar0, ch.cmd, params));
                            self.note_set_result(ch.cmd, &sent);
                            sent
                        };
                        match sent {
                            Ok(st) => {
                                let st = if ch.cmd == 0x2080_1823 {
                                    nv_win_core::rmapi::controls::finish_bus_info(
                                        st,
                                        rm_server.gpu_id(),
                                        params,
                                    )
                                } else {
                                    st
                                };
                                ch.status = st.0;
                                let _ = ch.encode(&mut payload[..RmControlInlineHeader::SIZE]);
                                buf[0x2c..0x30]
                                    .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
                                return Ok(total_size);
                            }
                            Err(NvStatus::NOT_SUPPORTED) => {}
                            Err(e) => {
                                ch.status = e.0;
                                let _ = ch.encode(&mut payload[..RmControlInlineHeader::SIZE]);
                                buf[0x2c..0x30]
                                    .copy_from_slice(&NVL_ESC_STATUS_SUCCESS.to_le_bytes());
                                return Ok(total_size);
                            }
                        }
                    }
                }
            }
        }
        rm_server.set_recovery_action(self.recovery.action());
        let res = dispatch_escape_with_gsp(rm_server, identity, None, buf);
        if self.ready && rm_server.has_pending_cuda_limit_disables() {
            self.drain_cuda_limit_disables_live(bar0, rm_server);
        }
        res
    }
}

/// The non-replayable fault buffer's pointers, as one record. Reads only:
/// none of these registers clears on read. `GspMmuR` is GET, PUT, status,
/// info. The address and instance registers are not logged any more
/// (`GspMmuA` until build 20.0.16.2627): measured on the RTX 5090 they hold
/// the same values before the first fault of a boot and after each one.
#[inline(never)]
fn log_fault_registers(bar0: &MappedBar0) {
    let r = fault_notice::Registers::vf_window();
    klog::record(
        b"GspMmuR",
        u64::from(bar0.read32(r.get)),
        u64::from(bar0.read32(r.put)),
        u64::from(bar0.read32(r.status)),
        u64::from(bar0.read32(r.info)),
    );
}

#[cfg(test)]
#[path = "../../tests/miniport/gsp.rs"]
mod tests;
