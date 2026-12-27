//! `NV00DE_RUSD` (RM User Shared Data) protocol, lockless seqlock reader/writer, R580-to-R620
//! shadow block copier, and GMCAPI RUSD telemetry freshness decoder (`#262`, `#280`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/rmapi/rusd.rs` and
//! `src/nvidia/src/gpu/hwmon_telemetry.rs` (`bc682389`, Linux PR #1570) and verified against
//! `cl00de.h`, `gpu_user_shared_data.c`, and `620.85.02`/`621.73.03` profile offsets.
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation.

use core::sync::atomic::{fence, Ordering};
use nv_win_abi::NvStatus;

/// `RM_USER_SHARED_DATA` class ID (`0x00de`).
pub const CLASS: u32 = 0x00de;
/// `NV00DE_CTRL_CMD_REQUEST_DATA_POLL` (`{ NvU64 polledDataMask }`).
pub const CMD_REQUEST_DATA_POLL: u32 = 0x00de_0001;
/// `NV00DE_CTRL_CMD_REQUEST_POLL_INTERVAL` (`{ NvU32 pollingIntervalMs }`).
pub const CMD_REQUEST_POLL_INTERVAL: u32 = 0x00de_0002;
/// `NV2080_CTRL_CMD_INTERNAL_INIT_USER_SHARED_DATA`.
pub const CMD_INIT_USER_SHARED_DATA: u32 = 0x2080_0afe;
/// `NV2080_CTRL_CMD_INTERNAL_USER_SHARED_DATA_SET_DATA_POLL`.
pub const CMD_SET_DATA_POLL: u32 = 0x2080_0aff;
/// `NV2080_CTRL_CMD_RUSD_GET_SUPPORTED_FEATURES` on R620/R615.
pub const CMD_GET_SUPPORTED_FEATURES_620: u32 = 0x2080_01ea;
/// `NV2080_CTRL_CMD_RUSD_GET_SUPPORTED_FEATURES` on R580.
pub const CMD_GET_SUPPORTED_FEATURES_580: u32 = 0x2080_81ea;

/// `RUSD_FEATURE_NON_POLLING | RUSD_FEATURE_POLLING` reported for bare-metal GSP clients.
pub const FEATURES_GSP_CLIENT: u32 = 0x1 | 0x2;

/// `sizeof(NV00DE_SHARED_DATA)` in R580 (`580.178.04` / `582.78`).
pub const SHARED_DATA_BYTES_580: usize = 2608;
/// `sizeof(NV00DE_SHARED_DATA)` in R620 (`620.85.02` / `621.47`).
pub const SHARED_DATA_BYTES_620: usize = 3184;

/// Active profile's `sizeof(NV00DE_SHARED_DATA)` in bytes.
pub fn shared_data_bytes() -> u64 {
    u64::from(crate::profile::current().rusd.shared_data_bytes)
}

/// Shadow buffer geometry: offset 0 holds the R620 copy mapped by userspace, offset `0x1000`
/// holds the R580 buffer written by GSP-RM 580.
pub const SHADOW_PAGES: u64 = 2;
pub const SHADOW_GSP_OFFSET: usize = 0x1000;

/// RUSD polling interval defaults (`nvrm_registry.h`).
pub const POLL_INTERVAL_DEFAULT_MS_620: u32 = 250;
pub const POLL_INTERVAL_DEFAULT_MS_580: u32 = 500;
pub const POLL_INTERVAL_MIN_MS: u32 = 100;
pub const POLL_INTERVAL_TESLA_MS: u32 = 100;

/// Default telemetry poll mask (`CLOCK | PERF | POWER | THERMAL`).
pub const HWMON_POLL_MASK: u64 = 0x1b;

/// Both internal RUSD RPC parameter blocks are 16 bytes.
pub const INTERNAL_PARAMS_BYTES: usize = 16;

/// `RUSD_TIMESTAMP_INVALID` (`cl00de.h`).
pub const TIMESTAMP_INVALID: u64 = 0;
/// `RUSD_TIMESTAMP_WRITE_IN_PROGRESS` (`cl00de.h`).
pub const TIMESTAMP_WRITE_IN_PROGRESS: u64 = u64::MAX;
/// `RUSD_SEQ_START` (`cl00de.h`).
pub const SEQ_START: u64 = 0xff00_0000_0000_0000;

/// `RUSD_READ_DATA_ATTEMPTS` (`cl00de.h`).
pub const READ_ATTEMPTS: u32 = 10;

/// Attempts [`refresh_shadow`] makes per block when GSP-RM concurrently updates it.
const SHADOW_COPY_ATTEMPTS: u32 = 3;

/// `offsetof(NV00DE_SHARED_DATA, bar1MemoryInfo)` (identical across R580, R615, R620).
pub const BAR1_MEMORY_INFO: usize = 0;
/// `offsetof(NV00DE_SHARED_DATA, pmaMemoryInfo)` (identical across R580, R615, R620).
pub const PMA_MEMORY_INFO: usize = 16;

/// Largest polled RUSD section [`sample_from_rusd`] reads (`RUSD_CLK_PUBLIC_DOMAIN_INFOS`, 40 B).
pub const RUSD_SECTION_MAX: usize = 64;
/// Number of polled telemetry sections tracked by [`RusdFreshness`].
pub const RUSD_SECTIONS: usize = 5;

/// Valid-channel bitmask flags for [`RusdTelemetrySample`].
pub const VALID_TEMP: u32 = 1 << 0;
pub const VALID_POWER: u32 = 1 << 1;
pub const VALID_POWER_CAP: u32 = 1 << 2;
pub const VALID_GPC_CLK: u32 = 1 << 3;
pub const VALID_MEM_CLK: u32 = 1 << 4;
pub const VALID_PSTATE: u32 = 1 << 5;
pub const VALID_LIMITS_LIVE: u32 = 1 << 14;
pub const VALID_SOURCE_AGE: u32 = 1 << 15;

/// `RUSD_SEQ_DATA_VALID` / `RusdIsSeqValid`: nonzero timestamp below `SEQ_START`, or an even
/// sequence number at or above `SEQ_START` (odd indicates a write in progress).
#[inline]
pub const fn seq_valid(seq: u64) -> bool {
    if seq >= SEQ_START {
        (seq & 1) == 0
    } else {
        seq != TIMESTAMP_INVALID
    }
}

/// DMA address given to GSP-RM 580 for a two-page shadow buffer starting at `base`.
#[inline]
pub const fn shadow_gsp_dma(base: u64) -> u64 {
    base.wrapping_add(SHADOW_GSP_OFFSET as u64)
}

/// Encodes `NV2080_CTRL_INTERNAL_INIT_USER_SHARED_DATA_PARAMS` (`bInit` at +0, `physAddr` at +8).
pub fn init_params(init: bool, phys_addr: u64) -> [u8; INTERNAL_PARAMS_BYTES] {
    let mut p = [0u8; INTERNAL_PARAMS_BYTES];
    p[0] = u8::from(init);
    p[8..16].copy_from_slice(&phys_addr.to_le_bytes());
    p
}

/// Poll request sent to GSP-RM via `NV2080_CTRL_CMD_INTERNAL_USER_SHARED_DATA_SET_DATA_POLL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollRequest {
    pub mask: u64,
    pub interval_ms: u32,
}

/// Encodes `NV2080_CTRL_INTERNAL_USER_SHARED_DATA_SET_DATA_POLL_PARAMS` (`mask` +0, `interval_ms` +8).
pub fn set_data_poll_params(req: PollRequest) -> [u8; INTERNAL_PARAMS_BYTES] {
    let mut p = [0u8; INTERNAL_PARAMS_BYTES];
    p[0..8].copy_from_slice(&req.mask.to_le_bytes());
    p[8..12].copy_from_slice(&req.interval_ms.to_le_bytes());
    p
}

/// The 18 `NV00DE_SHARED_DATA` blocks whose wire type matches between R580 (`2608` B) and R620
/// (`3184` B): `(r580_offset, r620_offset, byte_len)`, each starting with its 8-byte timestamp.
pub const SHADOW_BLOCKS: [(usize, usize, usize); 18] = [
    (40, 40, 16),      // shadowErrCont
    (56, 56, 16),      // grInfo
    (96, 112, 1880),   // clkThrottleInfo
    (1976, 1992, 48),  // perfDevUtil
    (2024, 2040, 240), // memEcc
    (2264, 2280, 16),  // perfCurrentPstate
    (2280, 2296, 16),  // powerLimitGpu
    (2296, 2312, 16),  // temperatures[GPU]
    (2312, 2328, 16),  // temperatures[MEMORY]
    (2328, 2344, 16),  // temperatures[BOARD]
    (2344, 2360, 16),  // temperatures[POWER_SUPPLY]
    (2360, 2376, 16),  // temperatures[HBM]
    (2376, 2392, 48),  // memRowRemap
    (2424, 2472, 24),  // avgPowerUsage
    (2448, 2496, 24),  // instPowerUsage
    (2472, 2520, 16),  // powerPolicyStatus
    (2488, 2536, 48),  // pciBusData
    (2536, 2584, 72),  // fanCoolerStatus
];

/// Aligned 8-byte volatile loads and stores into a RUSD page buffer.
pub trait ShadowIo {
    fn load(&self, offset: usize) -> u64;
    fn store(&mut self, offset: usize, value: u64);
}

/// `offsetof(NV00DE_SHARED_DATA, clkPublicDomainInfos)` in R580 (`2608` B) and R620 (`3184` B)
/// (`cl00de.h`): R580 stores `{ targetClkMHz }`, R620 stores `{ targetClkMHz, actualClkKHz }`,
/// four domains each (`GRAPHICS`, `MEMORY`, `VIDEO`, `SM`) following the 8-byte timestamp.
pub const CLK_PUBLIC_DOMAIN_INFOS_580: usize = 72;
pub const CLK_PUBLIC_DOMAIN_INFOS_620: usize = 72;
pub const CLK_PUBLIC_DOMAIN_INFOS_BYTES_580: usize = 24;
pub const CLK_PUBLIC_DOMAIN_INFOS_BYTES_620: usize = 40;
/// `RUSD_CLK_PUBLIC_DOMAIN_MAX_TYPE`.
pub const CLK_PUBLIC_DOMAINS: usize = 4;
/// Sentinel `actualClkKHz` (`0xffff_ffff`) telling R620 NVML to fall back to `CLK_GET_INFO_V2`.
pub const CLK_ACTUAL_UNAVAILABLE: u32 = u32::MAX;

/// Widens one R580 `RUSD_CLK_PUBLIC_DOMAIN_INFO` (`targetClkMHz`) into the R620 64-bit word
/// (`targetClkMHz` low 32 bits, `actualClkKHz` high 32 bits).
///
/// R580 GSP-RM publishes only `targetClkMHz`; `0`, `u32::MAX`, or any value overflowing
/// `target_mhz * 1000` maps `actualClkKHz` to [`CLK_ACTUAL_UNAVAILABLE`] so R620 userspace
/// falls back to `CLK_GET_INFO_V2` rather than displaying 0 MHz.
pub const fn clk_public_domain_620(target_mhz: u32) -> u64 {
    let actual_khz = match target_mhz {
        0 | u32::MAX => CLK_ACTUAL_UNAVAILABLE,
        mhz => match mhz.checked_mul(1000) {
            Some(khz) => khz,
            None => CLK_ACTUAL_UNAVAILABLE,
        },
    };
    (target_mhz as u64) | ((actual_khz as u64) << 32)
}

fn publish_block<I: ShadowIo>(
    io: &mut I,
    src: usize,
    dst: usize,
    copy: impl Fn(&mut I, usize, usize),
) -> bool {
    for _ in 0..SHADOW_COPY_ATTEMPTS {
        let seq = io.load(src);
        fence(Ordering::Acquire);
        if !seq_valid(seq) || seq == io.load(dst) {
            return false;
        }
        io.store(dst, TIMESTAMP_WRITE_IN_PROGRESS);
        fence(Ordering::Release);
        copy(io, src, dst);
        fence(Ordering::Acquire);
        if io.load(src) == seq {
            fence(Ordering::Release);
            io.store(dst, seq);
            return true;
        }
    }
    false
}

/// Copies updated R580 GSP-RM blocks from `SHADOW_GSP_OFFSET + src` into the R620 shadow at `dst`,
/// maintaining `RusdReadData` seqlock consistency. Widens `clkPublicDomainInfos` via
/// [`clk_public_domain_620`] and copies [`SHADOW_BLOCKS`] word for word. Returns the number of
/// newly published blocks.
pub fn refresh_shadow(io: &mut impl ShadowIo) -> u32 {
    let mut published = u32::from(publish_block(
        io,
        SHADOW_GSP_OFFSET + CLK_PUBLIC_DOMAIN_INFOS_580,
        CLK_PUBLIC_DOMAIN_INFOS_620,
        |io, src, dst| {
            let mut i = 0usize;
            while i < CLK_PUBLIC_DOMAINS {
                let pair = io.load(src + 8 + 8 * (i / 2));
                let target_mhz = (pair >> (32 * (i % 2))) as u32;
                io.store(dst + 8 + 8 * i, clk_public_domain_620(target_mhz));
                i += 1;
            }
        },
    ));
    for &(src_off, dst, bytes) in &SHADOW_BLOCKS {
        published += u32::from(publish_block(
            io,
            SHADOW_GSP_OFFSET + src_off,
            dst,
            |io, src, dst| {
                let mut i = 8usize;
                while i < bytes {
                    let v = io.load(src + i);
                    io.store(dst + i, v);
                    i += 8;
                }
            },
        ));
    }
    published
}

/// `RUSD_BAR1_MEMORY_INFO` (`bar1Size` and `bar1AvailSize`, KiB, at +8 and +12).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar1MemoryInfo {
    pub size_kib: u32,
    pub avail_kib: u32,
}

/// `RUSD_PMA_MEMORY_INFO` (`totalPmaMemory` and `freePmaMemory`, bytes, at +8 and +16).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PmaMemoryInfo {
    pub total: u64,
    pub free: u64,
}

fn write_section(io: &mut impl ShadowIo, offset: usize, words: &[u64]) -> bool {
    let seq = io.load(offset);
    if seq >= SEQ_START
        && seq_valid(seq)
        && words
            .iter()
            .enumerate()
            .all(|(i, &w)| io.load(offset + 8 + 8 * i) == w)
    {
        return false;
    }
    let open = if !(SEQ_START..u64::MAX - 1).contains(&seq) {
        SEQ_START + 1
    } else {
        seq.wrapping_add(1) | 1
    };
    io.store(offset, open);
    fence(Ordering::Release);
    for (i, &w) in words.iter().enumerate() {
        io.store(offset + 8 + 8 * i, w);
    }
    fence(Ordering::Release);
    io.store(offset, open.wrapping_add(1));
    fence(Ordering::Release);
    true
}

/// Publishes `bar1MemoryInfo` using the CPU-RM non-polled seqlock protocol.
/// Returns `false` if the section is already published with identical values.
pub fn write_bar1_memory_info(io: &mut impl ShadowIo, info: Bar1MemoryInfo) -> bool {
    let word = u64::from(info.size_kib) | (u64::from(info.avail_kib) << 32);
    write_section(io, BAR1_MEMORY_INFO, &[word])
}

/// Publishes `pmaMemoryInfo` using the CPU-RM non-polled seqlock protocol.
/// Returns `false` if the section is already published with identical values.
pub fn write_pma_memory_info(io: &mut impl ShadowIo, info: PmaMemoryInfo) -> bool {
    write_section(io, PMA_MEMORY_INFO, &[info.total, info.free])
}

/// Ordered access to a GPU's RUSD buffer for [`read_section`].
///
/// Implementations must preserve the seqlock read order for the underlying mapped memory
/// (coherent DMA or MMIO):
/// 1. The opening [`SectionAccess::timestamp`] load must complete before any payload byte is read
///    by [`SectionAccess::copy`].
/// 2. All payload reads inside [`SectionAccess::copy`] must complete before the closing
///    [`SectionAccess::timestamp`] load.
///
/// [`read_section`] emits [`Ordering::Acquire`] fences between these phases, but implementations
/// over non-atomic or device-mapped memory must still perform volatile reads and any additional
/// bus/DMA read barriers required so neither the compiler nor hardware reorders timestamp and
/// payload loads across each other.
pub trait SectionAccess {
    /// Aligned 64-bit load of a section's `lastModifiedTimestamp`.
    fn timestamp(&mut self, offset: u64) -> Result<u64, NvStatus>;
    /// Copies `out.len()` bytes starting at `offset` (timestamp included).
    fn copy(&mut self, offset: u64, out: &mut [u8]) -> NvStatus;
}

/// Lockless `RusdReadData` (`cl00de.h`) reader over one RUSD section.
///
/// Fills `out` from a consistent snapshot whose opening and closing timestamps match and satisfy
/// [`seq_valid`], emitting acquire fences between the opening timestamp, payload copy, and closing
/// timestamp. Returns `false` for buffers shorter than 8 bytes, unwritten sections
/// (`TIMESTAMP_INVALID`), persistent write contention beyond [`READ_ATTEMPTS`], or access failures.
pub fn read_section(buf: &mut impl SectionAccess, ts_offset: u64, out: &mut [u8]) -> bool {
    if out.len() < 8 {
        return false;
    }
    let Ok(mut second) = buf.timestamp(ts_offset) else {
        return false;
    };
    for _ in 0..READ_ATTEMPTS {
        let first = second;
        if first == TIMESTAMP_INVALID {
            break;
        }
        if !seq_valid(first) {
            match buf.timestamp(ts_offset) {
                Ok(ts) => second = ts,
                Err(_) => return false,
            }
            continue;
        }
        fence(Ordering::Acquire);
        if buf.copy(ts_offset, out) != NvStatus::OK {
            return false;
        }
        fence(Ordering::Acquire);
        match buf.timestamp(ts_offset) {
            Ok(ts) => second = ts,
            Err(_) => return false,
        }
        if second == first {
            return true;
        }
    }
    false
}

/// Profile-specific RUSD telemetry section offsets (`620.85.02` / `621.47` R620 layout).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RusdTelemetryLayout {
    pub temp_gpu: u32,
    pub temp_gpu_bytes: u32,
    pub temp_gpu_value: u32,
    pub inst_power: u32,
    pub inst_power_bytes: u32,
    pub inst_power_gpu_mw: u32,
    pub power_limit: u32,
    pub power_limit_bytes: u32,
    pub power_limit_enforced_mw: u32,
    pub clk: u32,
    pub clk_bytes: u32,
    pub clk_graphics_khz: u32,
    pub clk_memory_khz: u32,
    pub pstate: u32,
    pub pstate_bytes: u32,
    pub pstate_current: u32,
}

impl RusdTelemetryLayout {
    /// Verified R620 (`620.85.02` / `621.47`) `NV00DE_SHARED_DATA` (`0xc70` B) telemetry offsets.
    pub const R620: Self = Self {
        temp_gpu: 0x908,
        temp_gpu_bytes: 0x10,
        temp_gpu_value: 0x910,
        inst_power: 0x9c0,
        inst_power_bytes: 0x18,
        inst_power_gpu_mw: 0x9c8,
        power_limit: 0x8f8,
        power_limit_bytes: 0x10,
        power_limit_enforced_mw: 0x904,
        clk: 0x48,
        clk_bytes: 0x28,
        clk_graphics_khz: 0x54,
        clk_memory_khz: 0x5c,
        pstate: 0x8e8,
        pstate_bytes: 0x10,
        pstate_current: 0x8f0,
    };
}

/// Per-section freshness tracker for [`sample_from_rusd`].
///
/// A section GSP-RM stopped updating retains a valid timestamp forever. Each section is served
/// only while its timestamp has changed within `max_age_ns`, dating every observed change to the
/// previous read of that section so its age is never understated. The first valid timestamp seen
/// after [`RusdFreshness::new`] establishes a baseline of unknown age and is not served until it
/// changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RusdFreshness {
    seq: [Option<u64>; RUSD_SECTIONS],
    changed_ns: [Option<u64>; RUSD_SECTIONS],
    read_ns: [u64; RUSD_SECTIONS],
}

impl RusdFreshness {
    pub const fn new() -> Self {
        Self {
            seq: [None; RUSD_SECTIONS],
            changed_ns: [None; RUSD_SECTIONS],
            read_ns: [0; RUSD_SECTIONS],
        }
    }

    fn fresh(&mut self, i: usize, seq: u64, now_ns: u64, max_age_ns: u64) -> Option<u64> {
        match self.seq[i] {
            Some(last) if last == seq => {}
            Some(_) => {
                self.seq[i] = Some(seq);
                self.changed_ns[i] = Some(self.read_ns[i]);
            }
            None => self.seq[i] = Some(seq),
        }
        self.read_ns[i] = now_ns;
        self.changed_ns[i]
            .map(|t| now_ns.saturating_sub(t))
            .filter(|&age| age <= max_age_ns)
    }
}

/// Telemetry snapshot decoded from a GPU's RUSD shared buffer (`#262`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RusdTelemetrySample {
    pub valid_mask: u32,
    /// GPU die temperature in millidegrees Celsius (`VALID_TEMP`).
    pub temp_mc: i32,
    /// Instantaneous GPU power in microwatts (`VALID_POWER`).
    pub power_uw: u64,
    /// Enforced GPU power cap in microwatts (`VALID_POWER_CAP`).
    pub power_cap_uw: u64,
    /// Graphics clock in MHz (`VALID_GPC_CLK`).
    pub gpc_mhz: u32,
    /// Memory clock in MHz (`VALID_MEM_CLK`).
    pub mem_mhz: u32,
    /// Active P-state index `0..=15` (`VALID_PSTATE`).
    pub pstate: u32,
    /// Low 32 bits of monotonic millisecond timestamp of the oldest served section (`VALID_SOURCE_AGE`).
    pub source_time_ms: u32,
    /// Low 32 bits of monotonic millisecond expiry deadline (`source_time + max_age`, `VALID_SOURCE_AGE`).
    pub source_deadline_ms: u32,
}

#[inline]
pub const fn monotonic_ms(ns: u64) -> u32 {
    (ns / 1_000_000) as u32
}

fn rd32(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn temp_millic(raw: i32) -> Option<i32> {
    let mc = (i64::from(raw) * 1000) >> 8;
    if (-40_000..=150_000).contains(&mc) && mc != 0 {
        Some(mc as i32)
    } else {
        None
    }
}

fn power_uw(mw: u32) -> Option<u64> {
    (1..=2_000_000).contains(&mw).then(|| u64::from(mw) * 1000)
}

fn power_cap_uw(mw: u32) -> Option<u64> {
    (1_000..=2_000_000)
        .contains(&mw)
        .then(|| u64::from(mw) * 1000)
}

fn clock_mhz(khz: u32) -> Option<u32> {
    if khz == CLK_ACTUAL_UNAVAILABLE {
        return None;
    }
    let mhz = khz / 1000;
    (mhz > 0).then_some(mhz)
}

fn pstate_index(mask: u32) -> Option<u32> {
    if mask == 0 {
        return None;
    }
    let idx = mask.trailing_zeros();
    (idx <= 15).then_some(idx)
}

struct RusdClock<'a> {
    fresh: &'a mut RusdFreshness,
    now_ns: u64,
    max_age_ns: u64,
    earliest_ns: Option<u64>,
}

impl RusdClock<'_> {
    fn served(&mut self, measured: u64) {
        self.earliest_ns = Some(self.earliest_ns.map_or(measured, |e| e.min(measured)));
    }
}

fn rusd_fields<const N: usize>(
    access: &mut impl SectionAccess,
    buf: &mut [u8; RUSD_SECTION_MAX],
    clock: &mut RusdClock<'_>,
    index: usize,
    section: u32,
    bytes: u32,
    at: [u32; N],
) -> ([Option<u32>; N], u64) {
    let mut out = [None; N];
    let Some(len) = usize::try_from(bytes)
        .ok()
        .filter(|n| (8..=RUSD_SECTION_MAX).contains(n))
    else {
        return (out, 0);
    };
    let data = &mut buf[..len];
    if !read_section(access, u64::from(section), data) {
        return (out, 0);
    }
    let seq = rd64(data, 0);
    let Some(age) = clock
        .fresh
        .fresh(index, seq, clock.now_ns, clock.max_age_ns)
    else {
        return (out, 0);
    };
    for (slot, off) in out.iter_mut().zip(at) {
        *slot = off
            .checked_sub(section)
            .and_then(|rel| usize::try_from(rel).ok())
            .and_then(|rel| rd32(data, rel));
    }
    (out, clock.now_ns.saturating_sub(age))
}

/// Decodes a live telemetry sample from a GPU's RUSD shared buffer using `layout` and `fresh`.
pub fn sample_from_rusd(
    access: &mut impl SectionAccess,
    layout: &RusdTelemetryLayout,
    fresh: &mut RusdFreshness,
    now_ns: u64,
    max_age_ns: u64,
) -> RusdTelemetrySample {
    let mut buf = [0u8; RUSD_SECTION_MAX];
    let mut clock = RusdClock {
        fresh,
        now_ns,
        max_age_ns,
        earliest_ns: None,
    };
    let mut s = RusdTelemetrySample {
        valid_mask: VALID_LIMITS_LIVE,
        ..RusdTelemetrySample::default()
    };

    let ([temp], at) = rusd_fields(
        access,
        &mut buf,
        &mut clock,
        0,
        layout.temp_gpu,
        layout.temp_gpu_bytes,
        [layout.temp_gpu_value],
    );
    if let Some(mc) = temp.and_then(|raw| temp_millic(raw as i32)) {
        s.temp_mc = mc;
        s.valid_mask |= VALID_TEMP;
        clock.served(at);
    }

    let ([power], at) = rusd_fields(
        access,
        &mut buf,
        &mut clock,
        1,
        layout.inst_power,
        layout.inst_power_bytes,
        [layout.inst_power_gpu_mw],
    );
    if let Some(uw) = power.and_then(power_uw) {
        s.power_uw = uw;
        s.valid_mask |= VALID_POWER;
        clock.served(at);
    }

    let ([cap], at) = rusd_fields(
        access,
        &mut buf,
        &mut clock,
        2,
        layout.power_limit,
        layout.power_limit_bytes,
        [layout.power_limit_enforced_mw],
    );
    if let Some(uw) = cap.and_then(power_cap_uw) {
        s.power_cap_uw = uw;
        s.valid_mask |= VALID_POWER_CAP;
        clock.served(at);
    }

    let ([gpc, mem], at) = rusd_fields(
        access,
        &mut buf,
        &mut clock,
        3,
        layout.clk,
        layout.clk_bytes,
        [layout.clk_graphics_khz, layout.clk_memory_khz],
    );
    if let Some(m) = gpc.and_then(clock_mhz) {
        s.gpc_mhz = m;
        s.valid_mask |= VALID_GPC_CLK;
        clock.served(at);
    }
    if let Some(m) = mem.and_then(clock_mhz) {
        s.mem_mhz = m;
        s.valid_mask |= VALID_MEM_CLK;
        clock.served(at);
    }

    let ([pstate], at) = rusd_fields(
        access,
        &mut buf,
        &mut clock,
        4,
        layout.pstate,
        layout.pstate_bytes,
        [layout.pstate_current],
    );
    if let Some(ps) = pstate.and_then(pstate_index) {
        s.pstate = ps;
        s.valid_mask |= VALID_PSTATE;
        clock.served(at);
    }

    if let Some(measured) = clock.earliest_ns {
        s.valid_mask |= VALID_SOURCE_AGE;
        s.source_time_ms = monotonic_ms(measured);
        s.source_deadline_ms = monotonic_ms(measured.saturating_add(max_age_ns));
    }
    s
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    struct MemShadow {
        bytes: Vec<u8>,
        /// Optional hook invoked on load to simulate concurrent GSP writes.
        bump_on_load: Option<(usize, u32)>,
        loads: u32,
    }

    impl MemShadow {
        fn new(size: usize) -> Self {
            Self {
                bytes: vec![0u8; size],
                bump_on_load: None,
                loads: 0,
            }
        }

        fn put_u32(&mut self, off: usize, v: u32) {
            self.bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }

        fn put_u64(&mut self, off: usize, v: u64) {
            self.bytes[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    impl ShadowIo for MemShadow {
        fn load(&self, offset: usize) -> u64 {
            rd64(&self.bytes, offset)
        }

        fn store(&mut self, offset: usize, value: u64) {
            self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
            if let Some((src, remaining)) = self.bump_on_load {
                if remaining > 0 && offset != src && value == TIMESTAMP_WRITE_IN_PROGRESS {
                    let cur = rd64(&self.bytes, src);
                    self.put_u64(src, cur.wrapping_add(2));
                    self.bump_on_load = Some((src, remaining - 1));
                }
            }
            self.loads += 1;
        }
    }

    struct MemAccess {
        bytes: Vec<u8>,
        /// Mutate timestamp at `offset` on the first `n` copy calls to simulate writer races.
        race_copies: u32,
        fail_copy: bool,
    }

    impl MemAccess {
        fn new(size: usize) -> Self {
            Self {
                bytes: vec![0u8; size],
                race_copies: 0,
                fail_copy: false,
            }
        }

        fn put_u32(&mut self, off: usize, v: u32) {
            self.bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }

        fn put_u64(&mut self, off: usize, v: u64) {
            self.bytes[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    impl SectionAccess for MemAccess {
        fn timestamp(&mut self, offset: u64) -> Result<u64, NvStatus> {
            let off = offset as usize;
            if off + 8 > self.bytes.len() {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            Ok(rd64(&self.bytes, off))
        }

        fn copy(&mut self, offset: u64, out: &mut [u8]) -> NvStatus {
            if self.fail_copy {
                return NvStatus::INVALID_ARGUMENT;
            }
            let off = offset as usize;
            if off + out.len() > self.bytes.len() {
                return NvStatus::INVALID_ARGUMENT;
            }
            out.copy_from_slice(&self.bytes[off..off + out.len()]);
            if self.race_copies > 0 {
                self.race_copies -= 1;
                let cur = rd64(&self.bytes, off);
                self.put_u64(off, cur.wrapping_add(2));
            }
            NvStatus::OK
        }
    }

    #[test]
    fn seq_valid_and_internal_rpc_encoders_match_cl00de() {
        assert!(!seq_valid(TIMESTAMP_INVALID));
        assert!(!seq_valid(TIMESTAMP_WRITE_IN_PROGRESS));
        assert!(seq_valid(1));
        assert!(seq_valid(SEQ_START - 1));
        assert!(seq_valid(SEQ_START));
        assert!(!seq_valid(SEQ_START + 1));
        assert!(seq_valid(SEQ_START + 2));

        let init = init_params(true, 0x1_2345_6000);
        assert_eq!(init[0], 1);
        assert_eq!(rd64(&init, 8), 0x1_2345_6000);

        let poll = set_data_poll_params(PollRequest {
            mask: HWMON_POLL_MASK,
            interval_ms: POLL_INTERVAL_DEFAULT_MS_620,
        });
        assert_eq!(rd64(&poll, 0), HWMON_POLL_MASK);
        assert_eq!(rd32(&poll, 8), Some(POLL_INTERVAL_DEFAULT_MS_620));
        assert_eq!(shadow_gsp_dma(0x4000_0000), 0x4000_1000);
    }

    #[test]
    fn bar1_and_pma_seqlock_writes_advance_even_seq_and_skip_unchanged() {
        let mut mem = MemShadow::new(0x100);
        assert!(write_bar1_memory_info(
            &mut mem,
            Bar1MemoryInfo {
                size_kib: 262_144,
                avail_kib: 200_000,
            }
        ));
        assert_eq!(mem.load(BAR1_MEMORY_INFO), SEQ_START + 2);
        assert_eq!(rd32(&mem.bytes, 8), Some(262_144));
        assert_eq!(rd32(&mem.bytes, 12), Some(200_000));

        // Identical write is skipped.
        assert!(!write_bar1_memory_info(
            &mut mem,
            Bar1MemoryInfo {
                size_kib: 262_144,
                avail_kib: 200_000,
            }
        ));
        assert_eq!(mem.load(BAR1_MEMORY_INFO), SEQ_START + 2);

        // Updated avail_kib advances seq by 2.
        assert!(write_bar1_memory_info(
            &mut mem,
            Bar1MemoryInfo {
                size_kib: 262_144,
                avail_kib: 180_000,
            }
        ));
        assert_eq!(mem.load(BAR1_MEMORY_INFO), SEQ_START + 4);
        assert_eq!(rd32(&mem.bytes, 12), Some(180_000));

        assert!(write_pma_memory_info(
            &mut mem,
            PmaMemoryInfo {
                total: 32 << 30,
                free: 30 << 30,
            }
        ));
        assert_eq!(mem.load(PMA_MEMORY_INFO), SEQ_START + 2);
        assert_eq!(mem.load(PMA_MEMORY_INFO + 8), 32 << 30);
        assert_eq!(mem.load(PMA_MEMORY_INFO + 16), 30 << 30);
    }

    #[test]
    fn refresh_shadow_copies_updated_blocks_and_handles_contention() {
        let mut mem = MemShadow::new(SHADOW_GSP_OFFSET + 0x1000);
        // Publish R580 temperatures[GPU] (src=2296 -> dst=2312, 16 B) and instPowerUsage (src=2448 -> dst=2496, 24 B).
        mem.put_u64(SHADOW_GSP_OFFSET + 2296, 100);
        mem.put_u32(SHADOW_GSP_OFFSET + 2296 + 8, (65i32 << 8) as u32);
        mem.put_u64(SHADOW_GSP_OFFSET + 2448, 200);
        mem.put_u32(SHADOW_GSP_OFFSET + 2448 + 8, 350_000);
        // Leave grInfo in-progress -> must be skipped.
        mem.put_u64(SHADOW_GSP_OFFSET + 56, TIMESTAMP_WRITE_IN_PROGRESS);

        assert_eq!(refresh_shadow(&mut mem), 2);
        assert_eq!(mem.load(2312), 100);
        assert_eq!(rd32(&mem.bytes, 2312 + 8), Some((65i32 << 8) as u32));
        assert_eq!(mem.load(2496), 200);
        assert_eq!(rd32(&mem.bytes, 2496 + 8), Some(350_000));
        assert_eq!(mem.load(56), 0);

        // Second pass with no changes publishes 0.
        assert_eq!(refresh_shadow(&mut mem), 0);

        // Persistent writer contention exhausts 3 attempts and leaves dst marked in-progress.
        mem.put_u64(SHADOW_GSP_OFFSET + 2296, 102);
        mem.bump_on_load = Some((SHADOW_GSP_OFFSET + 2296, 5));
        assert_eq!(refresh_shadow(&mut mem), 0);
        assert_eq!(mem.load(2312), TIMESTAMP_WRITE_IN_PROGRESS);
    }

    #[test]
    fn refresh_shadow_widens_clk_public_domain_infos_580_to_620() {
        assert_eq!(clk_public_domain_620(210), 210u64 | (210_000u64 << 32));
        assert_eq!(
            clk_public_domain_620(0),
            u64::from(CLK_ACTUAL_UNAVAILABLE) << 32
        );
        assert_eq!(
            clk_public_domain_620(u32::MAX),
            u64::from(u32::MAX) | (u64::from(CLK_ACTUAL_UNAVAILABLE) << 32)
        );
        assert_eq!(
            clk_public_domain_620(5_000_000),
            5_000_000u64 | (u64::from(CLK_ACTUAL_UNAVAILABLE) << 32)
        );

        let mut mem = MemShadow::new(SHADOW_GSP_OFFSET + 0x1000);
        let src = SHADOW_GSP_OFFSET + CLK_PUBLIC_DOMAIN_INFOS_580;
        mem.put_u64(src, 300);
        // R580 domains: GRAPHICS=210, MEMORY=405, VIDEO=0 (unavailable), SM=u32::MAX (unavailable).
        mem.put_u32(src + 8, 210);
        mem.put_u32(src + 12, 405);
        mem.put_u32(src + 16, 0);
        mem.put_u32(src + 20, u32::MAX);

        assert_eq!(refresh_shadow(&mut mem), 1);
        assert_eq!(mem.load(CLK_PUBLIC_DOMAIN_INFOS_620), 300);
        assert_eq!(
            mem.load(CLK_PUBLIC_DOMAIN_INFOS_620 + 8),
            210u64 | (210_000u64 << 32)
        );
        assert_eq!(
            mem.load(CLK_PUBLIC_DOMAIN_INFOS_620 + 16),
            405u64 | (405_000u64 << 32)
        );
        assert_eq!(
            mem.load(CLK_PUBLIC_DOMAIN_INFOS_620 + 24),
            u64::from(CLK_ACTUAL_UNAVAILABLE) << 32
        );
        assert_eq!(
            mem.load(CLK_PUBLIC_DOMAIN_INFOS_620 + 32),
            u64::from(u32::MAX) | (u64::from(CLK_ACTUAL_UNAVAILABLE) << 32)
        );
        // Must not spill into clkThrottleInfo at R620 offset 112.
        assert_eq!(mem.load(112), 0);
        // Unchanged timestamp publishes 0 on second pass.
        assert_eq!(refresh_shadow(&mut mem), 0);

        // Decode a widened R620 shadow through sample_from_rusd: valid graphics clock (210 MHz)
        // is reported, while an unavailable memory clock (0 or u32::MAX -> CLK_ACTUAL_UNAVAILABLE)
        // must NOT set VALID_MEM_CLK.
        let mut acc = MemAccess::new(SHARED_DATA_BYTES_620);
        let mut fresh = RusdFreshness::new();
        let max_age_ns = 2_000_000_000u64;
        // First snapshot establishes baseline freshness; second advances the sequence.
        acc.bytes[..SHARED_DATA_BYTES_620].copy_from_slice(&mem.bytes[..SHARED_DATA_BYTES_620]);
        let _ = sample_from_rusd(
            &mut acc,
            &RusdTelemetryLayout::R620,
            &mut fresh,
            1_000,
            max_age_ns,
        );

        mem.put_u64(src, 302);
        mem.put_u32(src + 8, 210); // GRAPHICS valid
        mem.put_u32(src + 12, 0); // MEMORY unavailable -> actualClkKHz = u32::MAX
        assert_eq!(refresh_shadow(&mut mem), 1);
        acc.bytes[..SHARED_DATA_BYTES_620].copy_from_slice(&mem.bytes[..SHARED_DATA_BYTES_620]);
        let s = sample_from_rusd(
            &mut acc,
            &RusdTelemetryLayout::R620,
            &mut fresh,
            2_000,
            max_age_ns,
        );
        assert_eq!(s.valid_mask & VALID_GPC_CLK, VALID_GPC_CLK);
        assert_eq!(s.gpc_mhz, 210);
        assert_eq!(s.valid_mask & VALID_MEM_CLK, 0);
        assert_eq!(s.mem_mhz, 0);

        mem.put_u64(src, 304);
        mem.put_u32(src + 8, u32::MAX); // GRAPHICS unavailable -> actualClkKHz = u32::MAX
        mem.put_u32(src + 12, 405); // MEMORY valid
        assert_eq!(refresh_shadow(&mut mem), 1);
        acc.bytes[..SHARED_DATA_BYTES_620].copy_from_slice(&mem.bytes[..SHARED_DATA_BYTES_620]);
        let s2 = sample_from_rusd(
            &mut acc,
            &RusdTelemetryLayout::R620,
            &mut fresh,
            3_000,
            max_age_ns,
        );
        assert_eq!(s2.valid_mask & VALID_GPC_CLK, 0);
        assert_eq!(s2.gpc_mhz, 0);
        assert_eq!(s2.valid_mask & VALID_MEM_CLK, VALID_MEM_CLK);
        assert_eq!(s2.mem_mhz, 405);
    }

    #[test]
    fn read_section_retries_races_and_rejects_unwritten_or_stuck_writer() {
        let mut acc = MemAccess::new(0x1000);
        let mut out = [0u8; 16];
        // Unwritten (0) -> false.
        assert!(!read_section(&mut acc, 0x100, &mut out));

        // Valid snapshot with 2 races succeeds on attempt 3.
        acc.put_u64(0x100, 10);
        acc.put_u32(0x108, 0x1234_5678);
        acc.race_copies = 2;
        assert!(read_section(&mut acc, 0x100, &mut out));
        assert_eq!(rd32(&out, 8), Some(0x1234_5678));

        // Persistent races past READ_ATTEMPTS -> false.
        acc.race_copies = READ_ATTEMPTS + 2;
        assert!(!read_section(&mut acc, 0x100, &mut out));

        // Copy failure -> false.
        acc.race_copies = 0;
        acc.fail_copy = true;
        assert!(!read_section(&mut acc, 0x100, &mut out));
    }

    #[test]
    fn sample_from_rusd_enforces_baseline_freshness_and_plausibility() {
        let layout = RusdTelemetryLayout::R620;
        let mut acc = MemAccess::new(SHARED_DATA_BYTES_620);
        let mut fresh = RusdFreshness::new();
        let max_age_ns = 2_000_000_000u64; // 2 s

        let write_all = |acc: &mut MemAccess,
                         seq: u64,
                         temp_c: i32,
                         mw: u32,
                         cap_mw: u32,
                         gpc: u32,
                         mem: u32,
                         ps_mask: u32| {
            acc.put_u64(layout.temp_gpu as usize, seq);
            acc.put_u32(layout.temp_gpu_value as usize, (temp_c << 8) as u32);
            acc.put_u64(layout.inst_power as usize, seq);
            acc.put_u32(layout.inst_power_gpu_mw as usize, mw);
            acc.put_u64(layout.power_limit as usize, seq);
            acc.put_u32(layout.power_limit_enforced_mw as usize, cap_mw);
            acc.put_u64(layout.clk as usize, seq);
            acc.put_u32(layout.clk_graphics_khz as usize, gpc);
            acc.put_u32(layout.clk_memory_khz as usize, mem);
            acc.put_u64(layout.pstate as usize, seq);
            acc.put_u32(layout.pstate_current as usize, ps_mask);
        };

        // Read 1 at t=1.0s: baseline only (unknown age), nothing served yet.
        write_all(
            &mut acc,
            100,
            62,
            420_000,
            575_000,
            2_850_000,
            14_000_000,
            1 << 0,
        );
        let s1 = sample_from_rusd(&mut acc, &layout, &mut fresh, 1_000_000_000, max_age_ns);
        assert_eq!(s1.valid_mask, VALID_LIMITS_LIVE);

        // Read 2 at t=1.5s with updated timestamps: served and dated to previous read (t=1.0s).
        write_all(
            &mut acc,
            200,
            64,
            430_000,
            575_000,
            2_910_000,
            14_000_000,
            1 << 2,
        );
        let s2 = sample_from_rusd(&mut acc, &layout, &mut fresh, 1_500_000_000, max_age_ns);
        assert_eq!(
            s2.valid_mask,
            VALID_LIMITS_LIVE
                | VALID_TEMP
                | VALID_POWER
                | VALID_POWER_CAP
                | VALID_GPC_CLK
                | VALID_MEM_CLK
                | VALID_PSTATE
                | VALID_SOURCE_AGE
        );
        assert_eq!(s2.temp_mc, 64_000);
        assert_eq!(s2.power_uw, 430_000_000);
        assert_eq!(s2.power_cap_uw, 575_000_000);
        assert_eq!(s2.gpc_mhz, 2910);
        assert_eq!(s2.mem_mhz, 14000);
        assert_eq!(s2.pstate, 2);
        assert_eq!(s2.source_time_ms, 1000);
        assert_eq!(s2.source_deadline_ms, 3000);

        // Read 3 at t=2.9s without timestamp change: still <= 2s from t=1.0s, still served.
        let s3 = sample_from_rusd(&mut acc, &layout, &mut fresh, 2_900_000_000, max_age_ns);
        assert_ne!(s3.valid_mask & VALID_TEMP, 0);

        // Read 4 at t=3.1s without timestamp change: expired (> 2s since t=1.0s) -> not served.
        let s4 = sample_from_rusd(&mut acc, &layout, &mut fresh, 3_100_000_000, max_age_ns);
        assert_eq!(s4.valid_mask, VALID_LIMITS_LIVE);

        // Plausibility filter rejects bogus values (0°C, 0 mW, cap < 1W, 0 MHz, pstate bit 16).
        write_all(&mut acc, 300, 0, 0, 500, 500, 0, 1 << 16);
        let s5 = sample_from_rusd(&mut acc, &layout, &mut fresh, 3_200_000_000, max_age_ns);
        assert_eq!(s5.valid_mask, VALID_LIMITS_LIVE);
    }
}
