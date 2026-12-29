//! Pure `#![no_std]` GSP-RM clock-offset and GPC clock-ceiling codec (`#267`).
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_clk_offset.rs` (`8cab6735`,
//! `#![forbid(unsafe_code)]`).
//!
//! Wire layouts verified against stock 580.178.04 / 620.x GSP-RM:
//! - `0x2080_9029` (`NV2080_CTRL_CMD_CLK_CLK_DOMAINS_GET_INFO`, 904 B on R580 / 908 B on R620
//!   with an extra 4-byte field at `+0x08` shifting records to `+0x0c`): discovers programmable
//!   `GPCCLK` (`0x1`) and `MCLK` (`0x10`) slots and their VBIOS `[min_khz, max_khz]` bounds.
//! - `0x2080_9030` (`GET_CONTROL`, 1544 B) / `0x2080_d031` (`SET_CONTROL`, 1544 B): reads and
//!   patches per-domain signed kHz offsets, including explicit zero-reset patching.
//! - `0x2080_e0af` (`PERF_LIMITS_SET_STATUS_V2`, 80,904 B) and `0x2080_206f`
//!   (`PERF_LOCKED_CLOCKS_RESET`, 12 B): encodes/classifies `CLIENT_LOCKED_CLOCKS_MAX` (`0x76`)
//!   GPCCLK frequency ceilings and NVML locked-clocks resets.

use crate::gpu::hbm_clock::{parse_bdf_clock_override_bytes, parse_bdf_signed_override_bytes};

pub const CMD_CLK_DOMAINS_GET_INFO: u32 = 0x2080_9029;
pub const CMD_CLK_DOMAINS_GET_CONTROL: u32 = 0x2080_9030;
pub const CMD_CLK_DOMAINS_SET_CONTROL: u32 = 0x2080_d031;
pub const CMD_PERF_LIMITS_SET_STATUS_V2: u32 = 0x2080_e0af;
pub const CMD_PERF_LOCKED_CLOCKS_RESET: u32 = 0x2080_206f;

pub const GET_INFO_BYTES: usize = 904;
/// R620 (`621.47`) `0x2080_9029` reply size: 12-byte header (4-byte field at `+0x08`) + 32 x 28 B.
pub const GET_INFO_BYTES_R620: usize = 908;
pub const CONTROL_BYTES: usize = 1544;
pub const PERF_LIMITS_SET_STATUS_V2_BYTES: usize = 80_904;
pub const PERF_LIMIT_ENTRY_STRIDE: usize = 0x13c;
pub const PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX: u32 = 0x76;
pub const PERF_LIMIT_INPUT_TYPE_DISABLED: u32 = 0;
pub const PERF_LIMIT_INPUT_TYPE_FREQ: u32 = 2;
pub const PERF_LOCKED_CLOCKS_RESET_BYTES: usize = 12;
/// `NV2080_CTRL_PERF_SET_LOCKED_CLOCKS_MODE` client ID used by NVML (`nvidia-smi -rgc`).
pub const PERF_LOCKED_CLOCKS_RESET_CLIENT_NVML: u32 = 2;

/// Minimum non-zero GPC frequency ceiling accepted for `gpc_clk_max_mhz` (MHz).
pub const MIN_GPC_CLK_MAX_MHZ: u32 = 210;
/// Maximum non-zero GPC frequency ceiling accepted for `gpc_clk_max_mhz` (MHz).
pub const MAX_GPC_CLK_MAX_MHZ: u32 = 5_000;

const HEADER_BYTES: usize = 8;
const HEADER_BYTES_R620: usize = 12;
const MAX_DOMAINS: usize = 32;
const INFO_STRIDE: usize = 28;
const CTRL_STRIDE: usize = 48;

pub const CLK_DOMAIN_GPCCLK: u32 = 0x0000_0001;
pub const CLK_DOMAIN_MCLK: u32 = 0x0000_0010;
pub const CLK_DOMAIN_GPC2CLK: u32 = 0x0000_1000;

fn rd_u32(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let b = buf.get(off..end)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn wr_u32(buf: &mut [u8], off: usize, v: u32) -> bool {
    let Some(end) = off.checked_add(4) else {
        return false;
    };
    let Some(dst) = buf.get_mut(off..end) else {
        return false;
    };
    dst.copy_from_slice(&v.to_le_bytes());
    true
}

// GV100 (`CLK_DOMAIN_GPCCLK`) and Tesla Pascal P4/P40 (`CLK_DOMAIN_GPC2CLK`) expose the graphics
// and memory domains through the client VF controls with static zero offset bounds.
const PRE_GSP_DOMAIN_COUNT: usize = 2;
const PRE_GSP_PROG_MASK: u32 = (1 << PRE_GSP_DOMAIN_COUNT) - 1;
const PRE_GSP_GROUP_TYPE: u8 = 0xff;
const DOMAIN_PRESENT: u16 = 0x0101;

/// Pre-GSP client clock-domain info (`_nv057515rm`, `0x20809029`), in the 580 layout, or the 620
/// one for a block of the 620 size (`r620_translate::SIZE_620_CLK_CLIENT_DOMAINS_INFO`).
#[inline(never)]
pub fn pre_gsp_clk_domains_info(gpc_domain: u32, params: &mut [u8]) -> nv_win_abi::NvStatus {
    use crate::le::idx;
    use crate::rmapi::status;
    if params.len() < GET_INFO_BYTES {
        return status::INVALID_PARAM_STRUCT;
    }
    params[0] = PRE_GSP_GROUP_TYPE;
    idx::put_u32(params, 4, PRE_GSP_PROG_MASK);
    let domains = [(gpc_domain, 1u32), (CLK_DOMAIN_MCLK, 4u32)];
    for (index, (domain, clock)) in domains.into_iter().enumerate() {
        let start = HEADER_BYTES + index * INFO_STRIDE;
        idx::put_u16(params, start, DOMAIN_PRESENT);
        idx::put_u32(params, start + 4, domain);
        idx::put_u32(params, start + 8, clock);
        idx::put_u32(params, start + 16, 0);
        idx::put_u32(params, start + 20, 0);
        // There are no linked client VF points (stock divergence SD-281).
        idx::put_u16(params, start + 24, u16::MAX);
    }
    // A 620 caller's block (908 B) has its records 4 bytes further on, and the byte at +0x08 says
    // whether the offsets go through the client controls (`0x2080_9030`).
    crate::rmapi::r620_translate::clk_client_domains_info_580_to_620(params);
    crate::rmapi::r620_translate::clk_client_domains_info_set_client_path(params, true);
    status::OK
}

/// Pre-GSP client clock-domain offsets (`_nv057514rm`, `0x20809030`).
#[inline(never)]
pub fn pre_gsp_clk_domains_control(params: &mut [u8]) -> nv_win_abi::NvStatus {
    use crate::le::idx;
    use crate::rmapi::status;
    if params.len() < CONTROL_BYTES {
        return status::INVALID_PARAM_STRUCT;
    }
    params[0] = PRE_GSP_GROUP_TYPE;
    let mask = idx::u32(params, 4);
    if mask & !PRE_GSP_PROG_MASK != 0 {
        return status::INVALID_DATA;
    }
    for index in 0..PRE_GSP_DOMAIN_COUNT {
        if mask & (1 << index) != 0 {
            let start = HEADER_BYTES + index * CTRL_STRIDE;
            idx::put_u16(params, start, DOMAIN_PRESENT);
            idx::put_u64(params, start + 4, 0);
        }
    }
    status::OK
}

/// One programmable clock domain entry extracted from `0x2080_9029`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainRange {
    pub index: u8,
    pub min_khz: i32,
    pub max_khz: i32,
}

impl DomainRange {
    /// Clamps `target_khz` to the VBIOS-advertised `[min_khz, max_khz]` range.
    #[inline]
    pub fn clamp_khz(self, target_khz: i64) -> i32 {
        let lo = i64::from(self.min_khz);
        let hi = i64::from(self.max_khz);
        if lo > hi {
            return 0;
        }
        target_khz.clamp(lo, hi) as i32
    }
}

/// Discovered programmable `GPCCLK` and `MCLK` slots from `0x2080_9029`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgDomains {
    pub prog_mask: u32,
    pub gpc: Option<DomainRange>,
    pub mclk: Option<DomainRange>,
}

/// Result of patching a `0x2080_9030` control buffer for `0x2080_d031`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppliedOffsets {
    pub gpc_khz: i32,
    pub mclk_khz: i32,
    /// Bit 0 = GPCCLK patched, bit 1 = MCLK patched.
    pub patched_mask: u32,
}

#[inline(never)]
fn parse_prog_domains_with_header(
    info: &[u8],
    header_bytes: usize,
    min_bytes: usize,
) -> Option<ProgDomains> {
    if info.len() < min_bytes {
        return None;
    }
    let obj_mask = rd_u32(info, 0)?;
    let prog_mask = rd_u32(info, 4)? & obj_mask;
    let mut out = ProgDomains {
        prog_mask,
        gpc: None,
        mclk: None,
    };
    let mut i = 0usize;
    while i < MAX_DOMAINS {
        if (prog_mask & (1u32 << i)) != 0 {
            let base = header_bytes + i * INFO_STRIDE;
            let domain = rd_u32(info, base + 0x04)?;
            let max_khz = rd_u32(info, base + 0x10)? as i32;
            let min_khz = rd_u32(info, base + 0x14)? as i32;
            if min_khz <= max_khz {
                let range = DomainRange {
                    index: i as u8,
                    min_khz,
                    max_khz,
                };
                if domain == CLK_DOMAIN_GPCCLK && out.gpc.is_none() {
                    out.gpc = Some(range);
                } else if domain == CLK_DOMAIN_MCLK && out.mclk.is_none() {
                    out.mclk = Some(range);
                }
            }
        }
        i += 1;
    }
    Some(out)
}

/// Parses an R580 `0x2080_9029` (`GET_INFO`, 904 B, records at `+0x08`) reply and returns
/// programmable GPCCLK/MCLK ranges.
#[inline(never)]
pub fn parse_prog_domains(info: &[u8]) -> Option<ProgDomains> {
    parse_prog_domains_with_header(info, HEADER_BYTES, GET_INFO_BYTES)
}

/// Parses an R620 `0x2080_9029` (`GET_INFO`, 908 B, 4-byte field at `+0x08`, records at `+0x0c`)
/// reply and returns programmable GPCCLK/MCLK ranges (`#267`).
#[inline(never)]
pub fn parse_prog_domains_r620(info: &[u8]) -> Option<ProgDomains> {
    parse_prog_domains_with_header(info, HEADER_BYTES_R620, GET_INFO_BYTES_R620)
}

/// Prepares a `0x2080_9030` (`GET_CONTROL`, 1544 B) request buffer with the
/// `progMask` from `0x2080_9029` at offset `+0x04` (required input for GSP-RM).
#[inline(never)]
pub fn prepare_get_control(domains: &ProgDomains, control: &mut [u8]) {
    crate::le::idx::zero(control);
    let _ = wr_u32(control, 4, domains.prog_mask);
}

/// Effective per-GPU GSP-RM clock tuning targets resolved from global module parameters
/// and optional per-PCI-BDF override maps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockOverrideTargets {
    pub gpc_offset_mhz: i32,
    pub mem_offset_mhz: i32,
    pub gpc_max_mhz: u32,
}

/// Clamps a requested `gpc_clk_max_mhz` ceiling (`0` = unlocked/clear, non-zero clamped to
/// `[MIN_GPC_CLK_MAX_MHZ, MAX_GPC_CLK_MAX_MHZ]`).
#[inline]
pub const fn clamp_gpc_clk_max_mhz(raw_mhz: u32) -> u32 {
    if raw_mhz == 0 {
        0
    } else if raw_mhz < MIN_GPC_CLK_MAX_MHZ {
        MIN_GPC_CLK_MAX_MHZ
    } else if raw_mhz > MAX_GPC_CLK_MAX_MHZ {
        MAX_GPC_CLK_MAX_MHZ
    } else {
        raw_mhz
    }
}

/// Resolves per-GPU effective clock offset and ceiling targets from global defaults and
/// per-PCI-BDF override maps.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn resolve_clock_override_targets(
    domain: u16,
    bus: u8,
    dev: u8,
    func: u8,
    global_gpc_offset_mhz: i32,
    gpc_offset_map: &[u8],
    global_mem_offset_mhz: i32,
    mem_offset_map: &[u8],
    global_gpc_max_mhz: u32,
    gpc_max_map: &[u8],
) -> ClockOverrideTargets {
    let gpc_offset_mhz = parse_bdf_signed_override_bytes(gpc_offset_map, domain, bus, dev, func)
        .unwrap_or(global_gpc_offset_mhz);
    let mem_offset_mhz = parse_bdf_signed_override_bytes(mem_offset_map, domain, bus, dev, func)
        .unwrap_or(global_mem_offset_mhz);
    let raw_max = parse_bdf_clock_override_bytes(gpc_max_map, domain, bus, dev, func)
        .unwrap_or(global_gpc_max_mhz);
    ClockOverrideTargets {
        gpc_offset_mhz,
        mem_offset_mhz,
        gpc_max_mhz: clamp_gpc_clk_max_mhz(raw_max),
    }
}

/// Patches a `0x2080_9030` (`GET_CONTROL`, 1544 B) reply buffer in place for `0x2080_d031`.
///
/// - `gpc_offset_mhz`: core offset in MHz (`1 MHz = 1000 kHz`).
/// - `mem_offset_mhz`: effective memory offset in MHz matching NVML
///   `nvmlDeviceSetMemClkVfOffset` (`1 MHz effective = 500 kHz` real MCLK).
///
/// A zero offset leaves that domain untouched unless `force_*_zero` is set (used when
/// reverting a previously applied live offset back to `0`). Non-zero offsets are clamped to
/// the VBIOS `[min_khz, max_khz]` range discovered from `0x2080_9029`.
#[inline(never)]
pub fn patch_control_offsets_with_reset(
    domains: &ProgDomains,
    control: &mut [u8],
    gpc_offset_mhz: i32,
    mem_offset_mhz: i32,
    force_gpc_zero: bool,
    force_mem_zero: bool,
) -> AppliedOffsets {
    let mut out = AppliedOffsets::default();
    if control.len() < CONTROL_BYTES {
        return out;
    }
    let obj_mask = rd_u32(control, 0).unwrap_or(0);
    let prog_mask = rd_u32(control, 4).unwrap_or(0) & obj_mask;
    if gpc_offset_mhz != 0 || force_gpc_zero {
        if let Some(gpc) = domains.gpc {
            let idx = usize::from(gpc.index);
            if idx < MAX_DOMAINS && (prog_mask & (1u32 << idx)) != 0 {
                let delta_off = HEADER_BYTES + idx * CTRL_STRIDE + 0x08;
                if gpc_offset_mhz == 0 {
                    // Explicit zero reset: write 0 only if firmware's reported range admits 0.
                    if gpc.min_khz <= 0 && 0 <= gpc.max_khz {
                        let _ = wr_u32(control, delta_off, 0);
                        out.gpc_khz = 0;
                        out.patched_mask |= 1;
                    } else {
                        // The range refuses 0: report the offset that stays, so a refused
                        // clear does not look like an applied one to the caller.
                        out.gpc_khz = rd_u32(control, delta_off).unwrap_or(0) as i32;
                    }
                } else {
                    let khz = gpc.clamp_khz(i64::from(gpc_offset_mhz).saturating_mul(1000));
                    if khz != 0 || force_gpc_zero || gpc.min_khz != 0 || gpc.max_khz != 0 {
                        let _ = wr_u32(control, delta_off, khz as u32);
                        out.gpc_khz = khz;
                        out.patched_mask |= 1;
                    }
                }
            }
        }
    }
    if mem_offset_mhz != 0 || force_mem_zero {
        if let Some(mclk) = domains.mclk {
            let idx = usize::from(mclk.index);
            if idx < MAX_DOMAINS && (prog_mask & (1u32 << idx)) != 0 {
                let delta_off = HEADER_BYTES + idx * CTRL_STRIDE + 0x08;
                if mem_offset_mhz == 0 {
                    if mclk.min_khz <= 0 && 0 <= mclk.max_khz {
                        let _ = wr_u32(control, delta_off, 0);
                        out.mclk_khz = 0;
                        out.patched_mask |= 2;
                    } else {
                        // Refused clear: report the offset that stays (as for GPCCLK).
                        out.mclk_khz = rd_u32(control, delta_off).unwrap_or(0) as i32;
                    }
                } else {
                    let khz = mclk.clamp_khz(i64::from(mem_offset_mhz).saturating_mul(500));
                    if khz != 0 || force_mem_zero || mclk.min_khz != 0 || mclk.max_khz != 0 {
                        let _ = wr_u32(control, delta_off, khz as u32);
                        out.mclk_khz = khz;
                        out.patched_mask |= 2;
                    }
                }
            }
        }
    }
    out
}

/// The `(min_khz, max_khz)` bounds that kept a requested offset from being applied in full,
/// `(0, 0)` if the clock domain is not programmable; `None` if all of it was applied.
pub fn limited_by(
    range: Option<DomainRange>,
    asked_khz: i64,
    applied_khz: i32,
) -> Option<(i32, i32)> {
    if asked_khz == i64::from(applied_khz) {
        return None;
    }
    Some(range.map_or((0, 0), |r| (r.min_khz, r.max_khz)))
}

/// Patches a `0x2080_9030` (`GET_CONTROL`, 1544 B) reply buffer in place for `0x2080_d031`,
/// leaving zero-offset domains untouched.
#[inline(never)]
pub fn patch_control_offsets(
    domains: &ProgDomains,
    control: &mut [u8],
    gpc_offset_mhz: i32,
    mem_offset_mhz: i32,
) -> AppliedOffsets {
    patch_control_offsets_with_reset(
        domains,
        control,
        gpc_offset_mhz,
        mem_offset_mhz,
        false,
        false,
    )
}

/// Reads the signed `delta_khz` for `domain_idx` from a `0x2080_d031` (`SET_CONTROL`) payload
/// when `control` covers `CONTROL_BYTES` and `domain_idx` is selected by `progMask` (masked by
/// `objMask` when non-zero). Returns `None` if `domain_idx` is not targeted by this request.
#[inline(never)]
pub fn read_control_domain_delta_khz(control: &[u8], domain_idx: u8) -> Option<i32> {
    let idx = usize::from(domain_idx);
    if control.len() < CONTROL_BYTES || idx >= MAX_DOMAINS {
        return None;
    }
    let obj_mask = rd_u32(control, 0)?;
    let prog_mask = rd_u32(control, 4)?;
    let eff_mask = if obj_mask != 0 {
        prog_mask & obj_mask
    } else {
        prog_mask
    };
    if (eff_mask & (1u32 << idx)) == 0 {
        return None;
    }
    Some(rd_u32(control, HEADER_BYTES + idx * CTRL_STRIDE + 0x08)? as i32)
}

/// External `0x2080_e0af` action targeting `PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX` (`0x76`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalCeilingAction {
    /// Payload does not touch `0x76`.
    None,
    /// Payload disables `0x76` (`INPUT_TYPE_DISABLED`) or is malformed (fail-safe yield).
    Disable,
    /// Payload installs an active `0x76` ceiling (`inputType != INPUT_TYPE_DISABLED`).
    SetActive,
}

/// Classifies whether a `0x2080_e0af` (`PERF_LIMITS_SET_STATUS_V2`) payload touches
/// `PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX` (`0x76`) and whether it disables or installs an active
/// ceiling.
#[inline(never)]
pub fn perf_limits_gpc_max_action(params: &[u8]) -> ExternalCeilingAction {
    if params.len() < 8 {
        return ExternalCeilingAction::Disable;
    }
    let num_limits = match rd_u32(params, 0) {
        Some(n) => usize::try_from(n).unwrap_or(usize::MAX),
        None => return ExternalCeilingAction::Disable,
    };
    if num_limits > 256 {
        return ExternalCeilingAction::Disable;
    }
    let Some(needed) = num_limits
        .checked_mul(PERF_LIMIT_ENTRY_STRIDE)
        .and_then(|n| n.checked_add(8))
    else {
        return ExternalCeilingAction::Disable;
    };
    if params.len() < needed {
        return ExternalCeilingAction::Disable;
    }
    let mut action = ExternalCeilingAction::None;
    let mut i = 0usize;
    while i < num_limits {
        let off = 8 + i * PERF_LIMIT_ENTRY_STRIDE;
        match rd_u32(params, off) {
            Some(id) if id == PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX => {
                action = match rd_u32(params, off + 4) {
                    Some(PERF_LIMIT_INPUT_TYPE_DISABLED) | None => ExternalCeilingAction::Disable,
                    Some(_) => ExternalCeilingAction::SetActive,
                };
            }
            Some(_) => {}
            None => return ExternalCeilingAction::Disable,
        }
        i += 1;
    }
    action
}

/// Returns `true` if a `0x2080_e0af` (`PERF_LIMITS_SET_STATUS_V2`) payload includes a
/// `PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX` (`0x76`) entry, or cannot be validated (fail-safe).
#[inline(never)]
pub fn perf_limits_mentions_gpc_max(params: &[u8]) -> bool {
    perf_limits_gpc_max_action(params) != ExternalCeilingAction::None
}

/// Returns `true` if a `0x2080_206f` (`PERF_LOCKED_CLOCKS_RESET`) payload targets the NVML
/// locked-clocks client (`client == 2`).
#[inline]
pub fn is_nvml_locked_clocks_control(params: &[u8]) -> bool {
    params.len() >= PERF_LOCKED_CLOCKS_RESET_BYTES
        && rd_u32(params, 0) == Some(PERF_LOCKED_CLOCKS_RESET_CLIENT_NVML)
}

/// Encodes `0x2080_e0af` (`NV2080_CTRL_CMD_PERF_LIMITS_SET_STATUS_V2`, 80,904 B) to apply or
/// clear the `CLIENT_LOCKED_CLOCKS_MAX` (`0x76`) GPCCLK frequency ceiling.
///
/// - `max_mhz == 0`: encodes `INPUT_TYPE_DISABLED` (`0`) to clear the ceiling and returns `Some(0)`.
/// - `max_mhz > 0`: clamps to `[MIN_GPC_CLK_MAX_MHZ, MAX_GPC_CLK_MAX_MHZ]`, encodes
///   `INPUT_TYPE_FREQ` (`2`) for `CLK_DOMAIN_GPCCLK` (`0x1`), and returns `Some(freq_khz)`.
/// - Returns `None` if `buf.len() < PERF_LIMITS_SET_STATUS_V2_BYTES`.
#[inline(never)]
pub fn encode_gpc_clk_max_ceiling(buf: &mut [u8], max_mhz: u32) -> Option<u32> {
    if buf.len() < PERF_LIMITS_SET_STATUS_V2_BYTES {
        return None;
    }
    crate::le::idx::zero(&mut buf[..PERF_LIMITS_SET_STATUS_V2_BYTES]);
    let _ = wr_u32(buf, 0x00, 1);
    let _ = wr_u32(buf, 0x04, 0);
    // Entry 0 at +0x08 (`NV2080_CTRL_PERF_LIMIT_SET_STATUS`, stride 0x13c):
    let _ = wr_u32(buf, 0x08, PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX);
    let clamped = clamp_gpc_clk_max_mhz(max_mhz);
    if clamped == 0 {
        let _ = wr_u32(buf, 0x0c, PERF_LIMIT_INPUT_TYPE_DISABLED);
        return Some(0);
    }
    let freq_khz = clamped.saturating_mul(1_000);
    let _ = wr_u32(buf, 0x0c, PERF_LIMIT_INPUT_TYPE_FREQ);
    let _ = wr_u32(buf, 0x08 + 0x0c, freq_khz);
    let _ = wr_u32(buf, 0x08 + 0x10, CLK_DOMAIN_GPCCLK);
    Some(freq_khz)
}

/// Encodes the 12-byte `0x2080_206f` locked-clocks reset companion (`client=2, mode=0, flags=0`)
/// matching `nvidia-smi -rgc` / `nvmlDeviceResetGpuLockedClocks`.
#[inline(never)]
pub fn encode_gpc_clk_lock_reset(buf: &mut [u8]) -> bool {
    if buf.len() < PERF_LOCKED_CLOCKS_RESET_BYTES {
        return false;
    }
    crate::le::idx::zero(&mut buf[..PERF_LOCKED_CLOCKS_RESET_BYTES]);
    let _ = wr_u32(buf, 0x00, PERF_LOCKED_CLOCKS_RESET_CLIENT_NVML);
    let _ = wr_u32(buf, 0x04, 0);
    let _ = wr_u32(buf, 0x08, 0);
    true
}

/// Classification of an external `0x2080_d031` (`SET_CONTROL`) domain delta against the
/// host-owned tracked domain state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalDeltaMatch {
    /// External delta matches our applied value or a recorded uncertain candidate (echo only).
    Unchanged,
    /// External delta differs from every possible host state (definite external change).
    Changed,
    /// Uncertain-attempt buffer overflowed and `delta_khz` did not match the tracked subset;
    /// caller must reconcile against authoritative firmware `GET_CONTROL` state before yielding.
    Inconclusive,
}

/// Tracks host clock-offset ownership and all uncertain attempted kHz values for one clock
/// domain so read-modify-write external `SET_CONTROL` calls that echo any prior host candidate
/// never clear ownership (valid all-zero).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClkDomainTracker {
    pub applied_mhz: i32,
    pub applied_khz: i32,
    pub uncertain: bool,
    overflow: bool,
    external_raised_uncertain: bool,
    attempt_len: u8,
    attempts_khz: [i32; 4],
    suppressed_valid: bool,
    suppressed_target_mhz: i32,
}

impl ClkDomainTracker {
    /// True when the host owns this domain (nonzero confirmed offset or unsettled uncertain state).
    #[inline]
    pub const fn is_owned(&self) -> bool {
        self.applied_mhz != 0 || self.uncertain
    }

    /// True when the domain is confirmed raised (`> 0`) or has an uncertain state that may have
    /// raised the clock (`> 0` host candidate, positive/unknown external ambiguity, or candidate
    /// overflow). Confirmed negative underclocks whose uncertain host and external attempts are
    /// all `<= 0` return `false` so thermal back-off never raises an underclock.
    #[inline]
    pub const fn may_be_raised(&self) -> bool {
        if self.applied_mhz > 0 || self.applied_khz > 0 {
            return true;
        }
        if !self.uncertain {
            return false;
        }
        if self.overflow || self.external_raised_uncertain {
            return true;
        }
        let len = self.attempt_len as usize;
        let mut i = 0usize;
        while i < len {
            if self.attempts_khz[i] > 0 {
                return true;
            }
            i += 1;
        }
        false
    }

    /// True when a host sync needs to write `target_mhz` to this domain (respecting per-domain
    /// target suppression latched by a confirmed external write).
    #[inline]
    pub const fn needs_sync(&self, target_mhz: i32) -> bool {
        if self.suppresses_target(target_mhz) {
            return false;
        }
        self.uncertain || target_mhz != self.applied_mhz
    }

    /// True when `target_mhz` (nonzero) matches the unchanged per-GPU effective target that was
    /// superseded by a confirmed external write on this domain.
    #[inline]
    pub const fn suppresses_target(&self, target_mhz: i32) -> bool {
        self.suppressed_valid && target_mhz != 0 && self.suppressed_target_mhz == target_mhz
    }

    /// Clears target suppression once this GPU's effective target for this domain actually changes.
    #[inline]
    pub fn clear_suppression_if_target_changed(&mut self, target_mhz: i32) {
        if self.suppressed_valid && self.suppressed_target_mhz != target_mhz {
            self.suppressed_valid = false;
        }
    }

    /// Records a confirmed `Ok(0)` host write, settling all uncertain candidates.
    #[inline]
    pub fn record_confirmed(&mut self, mhz: i32, khz: i32) {
        self.applied_mhz = mhz;
        self.applied_khz = khz;
        self.uncertain = false;
        self.overflow = false;
        self.external_raised_uncertain = false;
        self.attempt_len = 0;
        self.suppressed_valid = false;
    }

    /// Records an ambiguous host write (timeout or post-publication transport error),
    /// retaining every distinct attempted kHz candidate until a confirmed reply settles it.
    #[inline]
    pub fn record_ambiguous(&mut self, attempted_khz: i32) {
        self.uncertain = true;
        if attempted_khz == self.applied_khz {
            return;
        }
        let len = self.attempt_len as usize;
        let mut i = 0usize;
        while i < len {
            if self.attempts_khz[i] == attempted_khz {
                return;
            }
            i += 1;
        }
        if len < self.attempts_khz.len() {
            self.attempts_khz[len] = attempted_khz;
            self.attempt_len = (len + 1) as u8;
        } else {
            self.overflow = true;
        }
    }

    /// Clears unsettled state without altering confirmed applied offset (e.g. clamped no-op).
    #[inline]
    pub fn clear_uncertain(&mut self) {
        self.uncertain = false;
        self.overflow = false;
        self.external_raised_uncertain = false;
        self.attempt_len = 0;
    }

    /// Handles an ambiguous external write with unknown delta targeting this domain: preserves
    /// host ownership and conservatively marks the domain as possibly raised.
    #[inline]
    pub fn mark_external_ambiguous(&mut self) {
        if self.is_owned() {
            self.uncertain = true;
            self.external_raised_uncertain = true;
        }
    }

    /// Handles an ambiguous external write whose requested `delta_khz` is known: preserves host
    /// ownership, and marks the domain as possibly raised only when `delta_khz > 0`.
    #[inline]
    pub fn mark_external_ambiguous_delta(&mut self, delta_khz: i32) {
        if self.is_owned() {
            self.uncertain = true;
            if delta_khz > 0 {
                self.external_raised_uncertain = true;
            }
        }
    }

    /// Yields ownership without suppressing a target (e.g. domain absent in `GET_INFO`).
    #[inline]
    pub fn yield_ownership(&mut self) {
        self.applied_mhz = 0;
        self.applied_khz = 0;
        self.uncertain = false;
        self.overflow = false;
        self.external_raised_uncertain = false;
        self.attempt_len = 0;
    }

    /// Suppresses replaying nonzero `target_mhz` on retries or unrelated sweeps while keeping any
    /// existing ownership/clear obligation intact.
    #[inline]
    pub fn suppress_replay_for_target(&mut self, target_mhz: i32) {
        if target_mhz != 0 {
            self.suppressed_valid = true;
            self.suppressed_target_mhz = target_mhz;
        }
    }

    /// Yields ownership after a confirmed `Ok(0)` external write changed this domain and
    /// suppresses replaying the unchanged per-GPU `target_mhz` until that domain's target changes.
    #[inline]
    pub fn yield_ownership_for_target(&mut self, target_mhz: i32) {
        self.yield_ownership();
        self.suppress_replay_for_target(target_mhz);
    }

    /// Classifies an external `SET_CONTROL` writing `delta_khz` against host-owned state (or
    /// pending nonzero target `pending_target_mhz` before the first SET has completed).
    #[inline]
    pub fn classify_external_delta(
        &self,
        delta_khz: i32,
        pending_target_mhz: i32,
    ) -> ExternalDeltaMatch {
        if !self.is_owned() {
            if pending_target_mhz != 0 && !self.suppresses_target(pending_target_mhz) {
                return ExternalDeltaMatch::Changed;
            }
            return ExternalDeltaMatch::Unchanged;
        }
        if delta_khz == self.applied_khz {
            return ExternalDeltaMatch::Unchanged;
        }
        if self.uncertain {
            let len = self.attempt_len as usize;
            let mut i = 0usize;
            while i < len {
                if self.attempts_khz[i] == delta_khz {
                    return ExternalDeltaMatch::Unchanged;
                }
                i += 1;
            }
            if self.overflow {
                return ExternalDeltaMatch::Inconclusive;
            }
        }
        ExternalDeltaMatch::Changed
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;

    fn rtx4060_info_fixture() -> [u8; GET_INFO_BYTES] {
        let mut buf = [0u8; GET_INFO_BYTES];
        wr_u32(&mut buf, 0x00, 0x0000_00ff);
        wr_u32(&mut buf, 0x04, 0x0000_0003);
        // Domain 0: GPCCLK [-1000 MHz, +1000 MHz]
        wr_u32(&mut buf, 0x08, 0x0000_0101);
        wr_u32(&mut buf, 0x0c, CLK_DOMAIN_GPCCLK);
        wr_u32(&mut buf, 0x10, 0x0000_0001);
        wr_u32(&mut buf, 0x18, 1_000_000u32);
        wr_u32(&mut buf, 0x1c, (-1_000_000i32) as u32);
        // Domain 1: MCLK [-1000 MHz real, +3000 MHz real] ([-2000, +6000] effective)
        wr_u32(&mut buf, 0x24, 0x0000_0101);
        wr_u32(&mut buf, 0x28, CLK_DOMAIN_MCLK);
        wr_u32(&mut buf, 0x2c, 0x0000_0004);
        wr_u32(&mut buf, 0x34, 3_000_000u32);
        wr_u32(&mut buf, 0x38, (-1_000_000i32) as u32);
        buf
    }

    fn rtx4060_ctrl_fixture() -> [u8; CONTROL_BYTES] {
        let mut buf = [0u8; CONTROL_BYTES];
        wr_u32(&mut buf, 0x00, 0x0000_00ff);
        wr_u32(&mut buf, 0x04, 0x0000_0003);
        wr_u32(&mut buf, 0x08, 0x0000_0101);
        wr_u32(&mut buf, 0x38, 0x0000_0101);
        buf
    }

    #[test]
    fn parses_r620_908_byte_domains_measured_on_gb202() {
        // Measured RTX 5090 (GB202) stock 621.47 0x2080_9029 reply (#267):
        // 908 bytes = 12-byte header (extra u32 = 1 at +0x08) + 32 x 28-byte records.
        let mut info = [0u8; GET_INFO_BYTES_R620];
        wr_u32(&mut info, 0x00, 0x0000_00ff);
        wr_u32(&mut info, 0x04, 0x0000_0003);
        wr_u32(&mut info, 0x08, 0x0000_0001);
        // Slot 0 at +0x0c: GPCCLK [-1_000_000, +1_000_000] kHz
        wr_u32(&mut info, 0x0c, 0x0000_0101);
        wr_u32(&mut info, 0x10, CLK_DOMAIN_GPCCLK);
        wr_u32(&mut info, 0x14, 0x0000_0001);
        wr_u32(&mut info, 0x1c, 1_000_000u32);
        wr_u32(&mut info, 0x20, (-1_000_000i32) as u32);
        wr_u32(&mut info, 0x24, 0x0000_7e00);
        // Slot 1 at +0x28: MCLK [-1_000_000, +3_000_000] kHz
        wr_u32(&mut info, 0x28, 0x0000_0101);
        wr_u32(&mut info, 0x2c, CLK_DOMAIN_MCLK);
        wr_u32(&mut info, 0x30, 0x0000_0004);
        wr_u32(&mut info, 0x38, 3_000_000u32);
        wr_u32(&mut info, 0x3c, (-1_000_000i32) as u32);
        wr_u32(&mut info, 0x40, 0x0000_837f);

        let domains = parse_prog_domains_r620(&info).expect("valid 908-byte R620 info");
        assert_eq!(domains.prog_mask, 0x0000_0003);
        assert_eq!(
            domains.gpc,
            Some(DomainRange {
                index: 0,
                min_khz: -1_000_000,
                max_khz: 1_000_000,
            })
        );
        assert_eq!(
            domains.mclk,
            Some(DomainRange {
                index: 1,
                min_khz: -1_000_000,
                max_khz: 3_000_000,
            })
        );

        // Using the 8-byte R580 parser on a 908-byte R620 reply reads 4 bytes early and misses both domains.
        let misparsed = parse_prog_domains(&info).expect("len >= 904");
        assert_eq!(misparsed.gpc, None);
        assert_eq!(misparsed.mclk, None);

        // Short buffers (< 908 B, including 904 B R580 replies) are rejected by parse_prog_domains_r620.
        assert_eq!(parse_prog_domains_r620(&info[..GET_INFO_BYTES]), None);
        assert_eq!(
            parse_prog_domains_r620(&info[..GET_INFO_BYTES_R620 - 1]),
            None
        );

        // Round-trip: pre_gsp_clk_domains_info in 908-byte R620 mode parses identically via parse_prog_domains_r620.
        let mut pre_gsp = [0u8; GET_INFO_BYTES_R620];
        assert_eq!(
            pre_gsp_clk_domains_info(CLK_DOMAIN_GPCCLK, &mut pre_gsp),
            nv_win_abi::NvStatus::OK
        );
        let pre_domains = parse_prog_domains_r620(&pre_gsp).expect("valid 908-byte pre-GSP info");
        assert_eq!(
            pre_domains.gpc,
            Some(DomainRange {
                index: 0,
                min_khz: 0,
                max_khz: 0,
            })
        );
        assert_eq!(
            pre_domains.mclk,
            Some(DomainRange {
                index: 1,
                min_khz: 0,
                max_khz: 0,
            })
        );
    }

    #[test]
    fn parses_domains_and_patches_exact_nvml_offsets() {
        let info = rtx4060_info_fixture();
        let domains = parse_prog_domains(&info).expect("valid 904-byte info");
        assert_eq!(
            domains.gpc,
            Some(DomainRange {
                index: 0,
                min_khz: -1_000_000,
                max_khz: 1_000_000,
            })
        );
        assert_eq!(
            domains.mclk,
            Some(DomainRange {
                index: 1,
                min_khz: -1_000_000,
                max_khz: 3_000_000,
            })
        );

        let mut req = [0xffu8; CONTROL_BYTES];
        prepare_get_control(&domains, &mut req);
        assert_eq!(rd_u32(&req, 0), Some(0));
        assert_eq!(rd_u32(&req, 4), Some(0x0000_0003));
        assert_eq!(rd_u32(&req, 8), Some(0));

        let mut ctrl = rtx4060_ctrl_fixture();
        let applied = patch_control_offsets(&domains, &mut ctrl, 150, 500);
        assert_eq!(applied.gpc_khz, 150_000);
        assert_eq!(applied.mclk_khz, 250_000);
        assert_eq!(applied.patched_mask, 3);
        assert_eq!(rd_u32(&ctrl, 0x0010), Some(150_000));
        assert_eq!(rd_u32(&ctrl, 0x0040), Some(250_000));
        assert_eq!(read_control_domain_delta_khz(&ctrl, 0), Some(150_000));
        assert_eq!(read_control_domain_delta_khz(&ctrl, 1), Some(250_000));
        assert_eq!(read_control_domain_delta_khz(&ctrl, 2), None);
    }

    #[test]
    fn clamps_extreme_offsets_and_handles_zero_bounds() {
        let info = rtx4060_info_fixture();
        let domains = parse_prog_domains(&info).unwrap();
        let mut ctrl = rtx4060_ctrl_fixture();
        let applied = patch_control_offsets(&domains, &mut ctrl, 5000, -9000);
        assert_eq!(applied.gpc_khz, 1_000_000);
        assert_eq!(applied.mclk_khz, -1_000_000);
        assert_eq!(applied.patched_mask, 3);
        assert_eq!(
            limited_by(domains.gpc, 5_000_000, applied.gpc_khz),
            Some((-1_000_000, 1_000_000))
        );
        assert_eq!(limited_by(None, 250_000, 0), Some((0, 0)));

        // Zero bounds (e.g. Quadro RTX 6000) leave control untouched.
        let zero_domains = ProgDomains {
            prog_mask: 3,
            gpc: Some(DomainRange {
                index: 0,
                min_khz: 0,
                max_khz: 0,
            }),
            mclk: Some(DomainRange {
                index: 1,
                min_khz: 0,
                max_khz: 0,
            }),
        };
        let mut zctrl = rtx4060_ctrl_fixture();
        let before = zctrl;
        let zapp = patch_control_offsets(&zero_domains, &mut zctrl, 100, 500);
        assert_eq!(zapp, AppliedOffsets::default());
        assert_eq!(zctrl, before);
    }

    #[test]
    fn patch_control_offsets_with_reset_zeros_or_reports_refused_clear() {
        let domains = parse_prog_domains(&rtx4060_info_fixture()).unwrap();
        let mut ctrl = rtx4060_ctrl_fixture();
        wr_u32(&mut ctrl, 0x0010, 180_000);
        wr_u32(&mut ctrl, 0x0040, 250_000);

        let a1 = patch_control_offsets_with_reset(&domains, &mut ctrl, 0, 0, true, false);
        assert_eq!(a1.patched_mask, 1);
        assert_eq!(a1.gpc_khz, 0);
        assert_eq!(rd_u32(&ctrl, 0x0010), Some(0));
        assert_eq!(rd_u32(&ctrl, 0x0040), Some(250_000));

        let a2 = patch_control_offsets_with_reset(&domains, &mut ctrl, 0, 0, false, true);
        assert_eq!(a2.patched_mask, 2);
        assert_eq!(a2.mclk_khz, 0);
        assert_eq!(rd_u32(&ctrl, 0x0040), Some(0));

        // Range excluding zero refuses clear and reports existing offset.
        let strict = ProgDomains {
            prog_mask: 1,
            gpc: Some(DomainRange {
                index: 0,
                min_khz: 10_000,
                max_khz: 100_000,
            }),
            mclk: None,
        };
        wr_u32(&mut ctrl, 0x0010, 50_000);
        let refused = patch_control_offsets_with_reset(&strict, &mut ctrl, 0, 0, true, false);
        assert_eq!(refused.patched_mask, 0);
        assert_eq!(refused.gpc_khz, 50_000);
        assert_eq!(rd_u32(&ctrl, 0x0010), Some(50_000));
        // One-sided range [0, 100_000]: a negative request clamps to 0 and clears an existing offset.
        let one_sided = ProgDomains {
            prog_mask: 3,
            gpc: Some(DomainRange {
                index: 0,
                min_khz: 0,
                max_khz: 100_000,
            }),
            mclk: Some(DomainRange {
                index: 1,
                min_khz: 0,
                max_khz: 100_000,
            }),
        };
        let mut os_ctrl = rtx4060_ctrl_fixture();
        wr_u32(&mut os_ctrl, 0x0010, 50_000);
        wr_u32(&mut os_ctrl, 0x0040, 50_000);
        let cleared = patch_control_offsets(&one_sided, &mut os_ctrl, -50, -50);
        assert_eq!(cleared.patched_mask, 3);
        assert_eq!(cleared.gpc_khz, 0);
        assert_eq!(cleared.mclk_khz, 0);
        assert_eq!(rd_u32(&os_ctrl, 0x0010), Some(0));
        assert_eq!(rd_u32(&os_ctrl, 0x0040), Some(0));
    }

    #[test]
    fn encodes_and_classifies_gpc_clk_max_ceiling_and_reset() {
        let mut short = [0u8; 64];
        assert_eq!(encode_gpc_clk_max_ceiling(&mut short, 2550), None);
        assert!(!encode_gpc_clk_lock_reset(&mut [0u8; 8]));

        let mut buf = vec![0xaau8; PERF_LIMITS_SET_STATUS_V2_BYTES];
        assert_eq!(encode_gpc_clk_max_ceiling(&mut buf, 2550), Some(2_550_000));
        assert_eq!(rd_u32(&buf, 0x00), Some(1));
        assert_eq!(
            rd_u32(&buf, 0x08),
            Some(PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX)
        );
        assert_eq!(rd_u32(&buf, 0x0c), Some(PERF_LIMIT_INPUT_TYPE_FREQ));
        assert_eq!(rd_u32(&buf, 0x14), Some(2_550_000));
        assert_eq!(rd_u32(&buf, 0x18), Some(CLK_DOMAIN_GPCCLK));
        assert_eq!(
            perf_limits_gpc_max_action(&buf),
            ExternalCeilingAction::SetActive
        );
        assert!(perf_limits_mentions_gpc_max(&buf));

        // Clamping extreme requests keeps ceilings within safe bounds.
        assert_eq!(
            encode_gpc_clk_max_ceiling(&mut buf, 50),
            Some(MIN_GPC_CLK_MAX_MHZ * 1_000)
        );
        assert_eq!(
            encode_gpc_clk_max_ceiling(&mut buf, 9999),
            Some(MAX_GPC_CLK_MAX_MHZ * 1_000)
        );

        // Zero clears CLIENT_LOCKED_CLOCKS_MAX (`INPUT_TYPE_DISABLED`).
        assert_eq!(encode_gpc_clk_max_ceiling(&mut buf, 0), Some(0));
        assert_eq!(rd_u32(&buf, 0x0c), Some(PERF_LIMIT_INPUT_TYPE_DISABLED));
        assert_eq!(
            perf_limits_gpc_max_action(&buf),
            ExternalCeilingAction::Disable
        );

        // Malformed / truncated payloads fail safe to Disable.
        assert_eq!(
            perf_limits_gpc_max_action(&[0u8; 4]),
            ExternalCeilingAction::Disable
        );
        let mut trunc_unrelated = [0u8; 12];
        wr_u32(&mut trunc_unrelated, 0, 1);
        wr_u32(&mut trunc_unrelated, 8, 0x10);
        assert_eq!(
            perf_limits_gpc_max_action(&trunc_unrelated),
            ExternalCeilingAction::Disable
        );
        let mut trunc_active = [0u8; 16];
        wr_u32(&mut trunc_active, 0, 1);
        wr_u32(&mut trunc_active, 8, PERF_LIMIT_CLIENT_LOCKED_CLOCKS_MAX);
        wr_u32(&mut trunc_active, 12, PERF_LIMIT_INPUT_TYPE_FREQ);
        assert_eq!(
            perf_limits_gpc_max_action(&trunc_active),
            ExternalCeilingAction::Disable
        );

        let mut rst = [0xffu8; PERF_LOCKED_CLOCKS_RESET_BYTES];
        assert!(encode_gpc_clk_lock_reset(&mut rst));
        assert_eq!(rd_u32(&rst, 0), Some(PERF_LOCKED_CLOCKS_RESET_CLIENT_NVML));
        assert_eq!(rd_u32(&rst, 4), Some(0));
        assert_eq!(rd_u32(&rst, 8), Some(0));
        assert!(is_nvml_locked_clocks_control(&rst));
    }

    #[test]
    fn clk_domain_tracker_handles_ambiguous_overflow_and_suppression() {
        let mut t = ClkDomainTracker::default();
        assert!(!t.is_owned());
        assert!(!t.needs_sync(0));
        assert!(t.needs_sync(150));

        t.record_confirmed(150, 150_000);
        assert!(t.is_owned());
        assert!(!t.needs_sync(150));
        assert_eq!(
            t.classify_external_delta(150_000, 150),
            ExternalDeltaMatch::Unchanged
        );
        assert_eq!(
            t.classify_external_delta(200_000, 150),
            ExternalDeltaMatch::Changed
        );

        // Ambiguous candidates remain unchanged when echoed; overflow yields Inconclusive.
        for khz in [160_000, 170_000, 180_000, 190_000] {
            t.record_ambiguous(khz);
        }
        assert_eq!(
            t.classify_external_delta(170_000, 150),
            ExternalDeltaMatch::Unchanged
        );
        assert_eq!(
            t.classify_external_delta(210_000, 150),
            ExternalDeltaMatch::Changed
        );
        t.record_ambiguous(220_000); // overflows 4-entry candidate array
        assert_eq!(
            t.classify_external_delta(210_000, 150),
            ExternalDeltaMatch::Inconclusive
        );

        // Yielding after confirmed external write suppresses replay until target changes.
        t.yield_ownership_for_target(150);
        assert!(!t.is_owned());
        assert!(!t.needs_sync(150));
        assert!(t.needs_sync(200));
        t.clear_suppression_if_target_changed(200);
        assert!(!t.suppresses_target(150));
    }

    #[test]
    fn domain_tracker_may_be_raised_preserves_underclock_attempts() {
        let mut t = ClkDomainTracker::default();
        assert!(!t.may_be_raised());
        t.record_confirmed(-200, -100_000);
        assert!(!t.may_be_raised());
        // Ambiguous retry of the same negative offset or move to another negative offset
        // cannot have raised the clock.
        t.record_ambiguous(-100_000);
        assert!(!t.may_be_raised());
        t.record_ambiguous(-150_000);
        assert!(t.uncertain);
        assert!(!t.may_be_raised());
        // A negative external ambiguous write still leaves only underclocked states.
        t.mark_external_ambiguous_delta(-200_000);
        assert!(t.uncertain);
        assert!(!t.may_be_raised());
        // A positive external ambiguous write MUST trigger restore even with prior negative attempts.
        t.mark_external_ambiguous_delta(50_000);
        assert!(t.may_be_raised());
        t.clear_uncertain();
        assert!(!t.may_be_raised());
        // An ambiguous positive host raise MUST trigger restore.
        t.record_ambiguous(50_000);
        assert!(t.may_be_raised());
        // Unknown-delta external ambiguity after a negative candidate conservatively triggers restore.
        let mut ext = ClkDomainTracker::default();
        ext.record_confirmed(-200, -100_000);
        ext.record_ambiguous(-150_000);
        assert!(!ext.may_be_raised());
        ext.mark_external_ambiguous();
        assert!(ext.may_be_raised());
        ext.clear_uncertain();
        assert!(!ext.may_be_raised());
    }

    #[test]
    fn pre_gsp_clk_domains_info_and_control_encode_expected_masks_and_entries() {
        for gpc_domain in [CLK_DOMAIN_GPCCLK, CLK_DOMAIN_GPC2CLK] {
            let mut info = [0u8; GET_INFO_BYTES];
            assert_eq!(
                pre_gsp_clk_domains_info(gpc_domain, &mut info),
                nv_win_abi::NvStatus::OK
            );
            assert_eq!(info[0], PRE_GSP_GROUP_TYPE);
            assert_eq!(rd_u32(&info, 4), Some(PRE_GSP_PROG_MASK));
            assert_eq!(rd_u32(&info, HEADER_BYTES + 4), Some(gpc_domain));
            assert_eq!(
                rd_u32(&info, HEADER_BYTES + INFO_STRIDE + 4),
                Some(CLK_DOMAIN_MCLK)
            );
        }

        let mut short_info = [0u8; 8];
        assert_eq!(
            pre_gsp_clk_domains_info(CLK_DOMAIN_GPCCLK, &mut short_info),
            crate::rmapi::status::INVALID_PARAM_STRUCT
        );

        let mut ctrl = [0u8; CONTROL_BYTES];
        assert!(wr_u32(&mut ctrl, 4, PRE_GSP_PROG_MASK));
        assert_eq!(
            pre_gsp_clk_domains_control(&mut ctrl),
            nv_win_abi::NvStatus::OK
        );
        assert_eq!(ctrl[0], PRE_GSP_GROUP_TYPE);
        assert_eq!(
            u16::from_le_bytes([ctrl[HEADER_BYTES], ctrl[HEADER_BYTES + 1]]),
            DOMAIN_PRESENT
        );
        assert_eq!(
            u16::from_le_bytes([
                ctrl[HEADER_BYTES + CTRL_STRIDE],
                ctrl[HEADER_BYTES + CTRL_STRIDE + 1]
            ]),
            DOMAIN_PRESENT
        );

        let mut bad_ctrl = [0u8; CONTROL_BYTES];
        assert!(wr_u32(&mut bad_ctrl, 4, 1 << 5));
        assert_eq!(
            pre_gsp_clk_domains_control(&mut bad_ctrl),
            crate::rmapi::status::INVALID_DATA
        );
    }

    #[test]
    fn resolve_clock_override_targets_prefers_per_bdf_maps_over_globals() {
        let targets = resolve_clock_override_targets(
            0,
            0x01,
            0x00,
            0,
            50,
            b"0000:01:00.0=+150,0000:02:00.0=-40",
            100,
            b"0000:02:00.0=+500",
            2_500,
            b"0000:01:00.0=100",
        );
        assert_eq!(
            targets,
            ClockOverrideTargets {
                gpc_offset_mhz: 150,
                mem_offset_mhz: 100,
                gpc_max_mhz: MIN_GPC_CLK_MAX_MHZ,
            }
        );
    }
}
