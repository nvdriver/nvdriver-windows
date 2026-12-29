//! Pure `#![no_std]` 12VHPWR / 12V-2x6 per-pin current/voltage guard and PMGR multi-rail codec.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/hwmon_12vhpwr.rs` (`497bb9d3`, `#268`, `#![forbid(unsafe_code)]`).
//!
//! Two hardware-safe sources for per-pin / per-rail current (`mA`) and voltage (`mV`) monitoring:
//! 1. **PMGR multi-rail telemetry** (zero extra GSP-RM RPCs): decodes electrical shunt channels
//!    `(currmA, voltuV)` directly from `0x2080_a612` (`PMGR_PWR_MONITOR_GET_INFO`, 11,680 B)
//!    and `0x2080_a613` (`PMGR_PWR_MONITOR_GET_STATUS`, 16,916 B) replies.
//! 2. **Opt-in 6-pin 12V-2x6 monitor (`IT8915FN`)** (allowlisted ASUS ROG Astral RTX 5080 / 5090
//!    boards or explicit opt-in): reads 24 bytes (`0x80..=0x97`) at 7-bit I2C address `0x2b`
//!    strictly through GSP-RM's `NV40_I2C` (`0x402c`) FINN-serialized `0x402c_0105` (`I2C_BUFFER_RW`)
//!    control so host code never races GSP-RM's internal PMGR I2C controller lock.

/// Maximum number of per-pin / per-rail current & voltage channels exposed.
pub const PIN_COUNT: usize = 6;

/// `PinTelemetrySnapshot::source` values.
pub const PIN_SOURCE_NONE: u8 = 0;
pub const PIN_SOURCE_PMGR_RAIL: u8 = 1;
pub const PIN_SOURCE_12VHPWR_PIN: u8 = 2;

/// `PinTelemetrySnapshot::guard_flags` bits.
pub const PIN_GUARD_OVERCURRENT: u8 = 1 << 0;
pub const PIN_GUARD_IMBALANCE: u8 = 1 << 1;

/// Per-pin 12V-2x6 / 12VHPWR electrical specification ceiling (`9.5 A` = `9500 mA`).
pub const PIN_CURR_CRIT_MA: u32 = 9_500;
/// Pin current imbalance warning spread (`3.0 A` = `3000 mA`) when loaded (`max >= 4000 mA`).
pub const PIN_CURR_IMBALANCE_WARN_MA: u32 = 3_000;
/// Minimum peak pin current before flagging imbalance (`4.0 A`, avoids idle noise warnings).
pub const PIN_CURR_IMBALANCE_LOAD_MIN_MA: u32 = 4_000;

/// `NV40_I2C` class allocated as a child of `SubDevice` (`0x2080`) on GSP-RM.
pub const CLASS_NV40_I2C: u32 = 0x402c;
/// `NV402C_CTRL_CMD_I2C_GET_PORT_INFO` (16 B flat, unserialized).
pub const CMD_I2C_GET_PORT_INFO: u32 = 0x402c_0101;
pub const LEN_I2C_GET_PORT_INFO: usize = 16;
/// `NV402C_CTRL_CMD_I2C_TRANSACTION` (FINN-serialized over GSP-RM `RM_CONTROL`).
pub const CMD_I2C_TRANSACTION: u32 = 0x402c_0105;
/// Flat `NV402C_CTRL_I2C_TRANSACTION_PARAMS` size in bytes (`0x60` B, verified in `ctrl402c.h` & 621.47).
pub const NV402C_CTRL_I2C_TRANSACTION_PARAMS_BYTES: usize = 96;
/// `NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX` (`ctrl402c.h:120`).
pub const NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX: usize = 4096;
/// `NVOS54_FLAGS_FINN_SERIALIZED` (`nvos.h:2240`), mapped by `control_request_flags` to `RM_CONTROL_FLAG_SERIALIZED` (`0x2`).
pub const NVOS54_FLAGS_FINN_SERIALIZED: u32 = 0x4;
/// `rpc_gsp_rm_control_v03_00.flags` bit 1 (`SERIALIZED`, verified in 580.178.04 GSP RM-control RPC header at `+0x14`).
pub const RM_CONTROL_FLAG_SERIALIZED: u32 = 0x2;

/// `NV402C_CTRL_I2C_TRANSACTION_TYPE_I2C_BUFFER_RW` (verified in `rm_i2c_transfer` `0x113a66`).
pub const I2C_TRANS_TYPE_BUFFER_RW: u32 = 3;

/// `IT8915FN` 6-pin 12V-2x6 monitor I2C parameters (ASUS ROG Astral RTX 5080 / 5090).
pub const IT8915FN_I2C_ADDR_7BIT: u8 = 0x2b;
pub const IT8915FN_REG_BASE: u8 = 0x80;
pub const IT8915FN_DATA_LEN: usize = 24;

/// Exact FINN header size (32 B: `version`, `size`, `interface`, `message` as four LE `u64`s).
pub const FINN_HEADER_BYTES: usize = 32;
/// Exact FINN serialized wire size for a 24-byte `0x402c_0105` `I2C_BUFFER_RW` transaction:
/// 32 B header + ceil((93 + 79 + 24 * 9) / 64) * 8 = 32 + 56 = 88 B.
pub const FINN_I2C_BUFFER_24_BYTES: usize = 88;
const FINN_IFACE_NV402C_01: u64 = 0x0040_2c01;
const FINN_MSG_I2C_TRANSACTION: u64 = 0x05;

/// `0x2080_a612` (`PMGR_PWR_MONITOR_GET_INFO`) per-channel descriptor layout.
const PWR_MON_INFO_CHANNELS_OFF: usize = 0x001c;
const PWR_MON_INFO_CHANNEL_STRIDE: usize = 316;
/// `NV2080_CTRL_PMGR_PWR_CHANNEL_TYPE_SUMMATION` (`0x01`, power-only aggregate without shunt V/I).
const PWR_CH_TYPE_SUMMATION: u8 = 0x01;
/// `NV2080_CTRL_PMGR_PWR_RAIL_INPUT_*` values (`0xe0..=0xff`: 12VHPWR, 8-pin, PEX12V, board input).
const PWR_RAIL_INPUT_MIN: u8 = 0xe0;

/// `0x2080_a613` (`PMGR_PWR_MONITOR_GET_STATUS`) per-channel tuple layout.
const PWR_MON_STATUS_CHANNELS_OFF: usize = 0x000c;
const PWR_MON_STATUS_CHANNEL_STRIDE: usize = 0x0204;
const PWR_MON_STATUS_CURR_MA_OFF: usize = 0x08;
const PWR_MON_STATUS_VOLT_UV_OFF: usize = 0x0c;

/// Sanity caps rejecting uninitialized/corrupt PMGR or I2C words before publishing.
const PMGR_MAX_CURR_MA: u32 = 500_000;
const PMGR_MAX_VOLT_UV: u32 = 30_000_000;
const IT8915FN_MIN_VOLT_MV: u32 = 5_000;
const IT8915FN_MAX_VOLT_MV: u32 = 16_000;
const IT8915FN_MAX_CURR_MA: u32 = 25_000;

fn rd_u16(buf: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let b = buf.get(off..end)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn rd_u32(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let b = buf.get(off..end)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn rd_u64(buf: &[u8], off: usize) -> Option<u64> {
    let end = off.checked_add(8)?;
    let b = buf.get(off..end)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn wr_u64(buf: &mut [u8], off: usize, v: u64) -> bool {
    let Some(end) = off.checked_add(8) else {
        return false;
    };
    let Some(dst) = buf.get_mut(off..end) else {
        return false;
    };
    dst.copy_from_slice(&v.to_le_bytes());
    true
}

/// Discovered PMGR power-monitor channel indices mapped onto slots `0..6`.
/// Valid all-zero (`count == 0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PwrRailChannelMap {
    pub channels: [u8; PIN_COUNT],
    /// Slots bound so far, including temporarily absent rails.
    pub count: u8,
    descriptors: [u16; PIN_COUNT],
    confirmed: u8,
}

impl PwrRailChannelMap {
    pub const fn is_empty(&self) -> bool {
        self.confirmed == 0
    }

    /// Keep existing slots and append newly advertised shunts to unused slots.
    /// Only refresh bindings that match the latest complete R580 `GET_INFO`.
    pub fn rediscovered(mut self, buf: &[u8]) -> Option<(u32, Self)> {
        use super::hwmon_telemetry as ht;
        if buf.len() != ht::LEN_PMGR_PWR_MONITOR_GET_INFO {
            return None;
        }
        let mask = ht::parse_pwr_monitor_info(buf).unwrap_or(0);
        let mut unbound = mask;
        self.confirmed = 0;
        for i in 0..usize::from(self.count).min(PIN_COUNT) {
            let ch = self.channels[i];
            if shunt_descriptor(buf, mask, ch) == Some(self.descriptors[i]) {
                self.confirmed |= 1 << i;
            }
            // A changed descriptor must not gain a second slot for this channel.
            unbound &= !1u32.checked_shl(u32::from(ch)).unwrap_or(0);
        }
        append_unbound_shunts(&mut self, buf, unbound);
        Some((mask, self))
    }
}

/// Decoded per-pin or per-rail current/voltage snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PinTelemetrySnapshot {
    pub valid_mask: u8,
    pub source: u8,
    pub guard_flags: u8,
    pub curr_ma: [u32; PIN_COUNT],
    pub volt_mv: [u32; PIN_COUNT],
}

/// Allowlisted board metadata for dedicated 12V-2x6 per-pin I2C monitors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinBoardProfile {
    pub i2c_addr_7bit: u8,
    pub reg_base: u8,
}

/// Known PCI device + subsystem IDs equipped with the `IT8915FN` 6-pin 12V-2x6 monitor
/// (ASUS ROG Astral RTX 5090 / RTX 5080 family).
const PCI_DEV_GB202_RTX5090: u16 = 0x2b85;
const PCI_DEV_GB203_RTX5080: u16 = 0x2c02;
const SUBSYS_VENDOR_ASUS: u16 = 0x1043;
const ASUS_ASTRAL_BOARDS: [(u16, u16); 8] = [
    (PCI_DEV_GB202_RTX5090, 0x89d9), // ROG Astral GeForce RTX 5090
    (PCI_DEV_GB202_RTX5090, 0x89da), // ROG Astral GeForce RTX 5090 OC
    (PCI_DEV_GB202_RTX5090, 0x89db), // ROG Astral LC GeForce RTX 5090
    (PCI_DEV_GB202_RTX5090, 0x89dc), // ROG Astral LC GeForce RTX 5090 OC
    (PCI_DEV_GB203_RTX5080, 0x89e2), // ROG Astral GeForce RTX 5080
    (PCI_DEV_GB203_RTX5080, 0x89e3), // ROG Astral GeForce RTX 5080 OC
    (PCI_DEV_GB203_RTX5080, 0x89e4), // ROG Astral GeForce RTX 5080 White
    (PCI_DEV_GB203_RTX5080, 0x89e5), // ROG Astral GeForce RTX 5080 White OC
];

/// Returns the 12V-2x6 monitor profile if `(pci_device, subsys_vendor, subsys_device)` matches
/// an exact allowlisted board tuple.
pub const fn lookup_12vhpwr_board(
    pci_device: u16,
    subsys_vendor: u16,
    subsys_device: u16,
) -> Option<PinBoardProfile> {
    if subsys_vendor != SUBSYS_VENDOR_ASUS {
        return None;
    }
    let mut i = 0;
    while i < ASUS_ASTRAL_BOARDS.len() {
        let (dev, sdev) = ASUS_ASTRAL_BOARDS[i];
        if dev == pci_device && sdev == subsys_device {
            return Some(PinBoardProfile {
                i2c_addr_7bit: IT8915FN_I2C_ADDR_7BIT,
                reg_base: IT8915FN_REG_BASE,
            });
        }
        i += 1;
    }
    None
}

/// Evaluates overcurrent (`>= 9500 mA`) and load imbalance (`max - min >= 3000 mA` when
/// `max >= 4000 mA`) across all valid pins of a 12VHPWR / 12V-2x6 snapshot.
///
/// Only applies to [`PIN_SOURCE_12VHPWR_PIN`]; multi-rail PMGR channels mix heterogeneous rails
/// (e.g. 12 V input vs 0.75 V NVVDD core current) and are not subject to per-pin imbalance checks.
pub fn evaluate_pin_guard(snap: &PinTelemetrySnapshot) -> u8 {
    if snap.source != PIN_SOURCE_12VHPWR_PIN {
        return 0;
    }
    let mut flags = 0u8;
    let mut min_ma = u32::MAX;
    let mut max_ma = 0u32;
    let mut valid_count = 0u8;
    let mut i = 0usize;
    while i < PIN_COUNT {
        if (snap.valid_mask & (1u8 << i)) != 0 {
            let ma = snap.curr_ma[i];
            if ma >= PIN_CURR_CRIT_MA {
                flags |= PIN_GUARD_OVERCURRENT;
            }
            if ma < min_ma {
                min_ma = ma;
            }
            if ma > max_ma {
                max_ma = ma;
            }
            valid_count += 1;
        }
        i += 1;
    }
    if valid_count >= 2
        && max_ma >= PIN_CURR_IMBALANCE_LOAD_MIN_MA
        && max_ma.saturating_sub(min_ma) >= PIN_CURR_IMBALANCE_WARN_MA
    {
        flags |= PIN_GUARD_IMBALANCE;
    }
    flags
}

/// The low byte is the channel type and the high byte is the power rail.
fn shunt_descriptor(buf: &[u8], mask: u32, ch: u8) -> Option<u16> {
    if !super::gv100_pmu_tables::e32_contains(mask, ch) {
        return None;
    }
    let off = PWR_MON_INFO_CHANNELS_OFF + usize::from(ch) * PWR_MON_INFO_CHANNEL_STRIDE;
    let descriptor = rd_u16(buf, off)?;
    (!matches!(descriptor as u8, 0 | PWR_CH_TYPE_SUMMATION)).then_some(descriptor)
}

/// Parses up to 6 electrical sensor channels from a `0x2080_a612` (`PMGR_PWR_MONITOR_GET_INFO`)
/// reply. Prefers input power rails (`pwrRail >= 0xe0`, e.g. 12VHPWR / 8-pin / PEX12V / total
/// board input) with real electrical sensors (`type != 0 && type != SUMMATION`), then fills
/// remaining slots with other non-summation sensor channels (e.g. `OUTPUT_NVVDD` / `FBVDDQ`).
pub fn parse_pwr_monitor_rail_channels(buf: &[u8]) -> PwrRailChannelMap {
    let mut map = PwrRailChannelMap::default();
    if let Some(mask) = super::hwmon_telemetry::parse_pwr_monitor_info(buf) {
        append_unbound_shunts(&mut map, buf, mask);
    }
    map
}

fn append_unbound_shunts(map: &mut PwrRailChannelMap, buf: &[u8], mask: u32) {
    // Pass 1: input 12V / external / board-input electrical sensors.
    // Pass 2: remaining non-summation electrical sensors (e.g. NVVDD / FBVDDQ).
    let mut pass = 0u8;
    while mask != 0 && pass < 2 && usize::from(map.count) < PIN_COUNT {
        let mut ch = 0u8;
        while ch < 32 && usize::from(map.count) < PIN_COUNT {
            if let Some(descriptor) = shunt_descriptor(buf, mask, ch) {
                let is_input = (descriptor >> 8) as u8 >= PWR_RAIL_INPUT_MIN;
                if is_input == (pass == 0) {
                    let i = usize::from(map.count);
                    map.channels[i] = ch;
                    map.descriptors[i] = descriptor;
                    map.confirmed |= 1 << i;
                    map.count += 1;
                }
            }
            ch += 1;
        }
        pass += 1;
    }
}

/// Decodes multi-rail currents (mA) and voltages (mV) from a `0x2080_a613`
/// (`PMGR_PWR_MONITOR_GET_STATUS`) reply using channels discovered by
/// [`parse_pwr_monitor_rail_channels`].
pub fn decode_pwr_monitor_rail_status(buf: &[u8], map: &PwrRailChannelMap) -> PinTelemetrySnapshot {
    let mut snap = PinTelemetrySnapshot::default();
    if map.is_empty() {
        return snap;
    }
    let Some(reply_mask) = rd_u32(buf, 0x04) else {
        return snap;
    };
    let n = usize::from(map.count).min(PIN_COUNT);
    let mut i = 0usize;
    while i < n {
        let ch = map.channels[i];
        // The header can supply board power without selecting any rail.
        // Only refresh a shunt from its selected status record.
        if map.confirmed & (1 << i) != 0 && super::gv100_pmu_tables::e32_contains(reply_mask, ch) {
            let base =
                PWR_MON_STATUS_CHANNELS_OFF + usize::from(ch) * PWR_MON_STATUS_CHANNEL_STRIDE;
            if let (Some(curr_ma), Some(volt_uv)) = (
                rd_u32(buf, base + PWR_MON_STATUS_CURR_MA_OFF),
                rd_u32(buf, base + PWR_MON_STATUS_VOLT_UV_OFF),
            ) {
                if curr_ma <= PMGR_MAX_CURR_MA
                    && volt_uv <= PMGR_MAX_VOLT_UV
                    && (curr_ma > 0 || volt_uv >= 1_000)
                {
                    snap.curr_ma[i] = curr_ma;
                    snap.volt_mv[i] = volt_uv / 1_000;
                    snap.valid_mask |= 1u8 << i;
                }
            }
        }
        i += 1;
    }
    if snap.valid_mask != 0 {
        snap.source = PIN_SOURCE_PMGR_RAIL;
    }
    snap
}

/// Decodes a 24-byte `IT8915FN` register frame (`0x80..=0x97`) into 6 per-pin `(mA, mV)` pairs.
///
/// Each 4-byte block holds big-endian `(u16 mV, u16 mA)` in reverse physical pin order
/// (`0x80..0x83` = pin 6 down to `0x94..0x97` = pin 1). Preserves fault readings on individual
/// pins (such as a `0 mV` open contact or `> 25,000 mA` severe overcurrent) so the pin guard
/// alerts instead of silencing the frame, while rejecting I2C bus-error garbage (any `0xffff`
/// word, voltage `> 20,000 mV`, or zero pins with live 12V-2x6 rail voltage `5000..=16000 mV`).
pub fn decode_it8915fn_pins(raw: &[u8]) -> Option<PinTelemetrySnapshot> {
    if raw.len() < IT8915FN_DATA_LEN {
        return None;
    }
    let mut snap = PinTelemetrySnapshot {
        valid_mask: 0x3f,
        source: PIN_SOURCE_12VHPWR_PIN,
        guard_flags: 0,
        curr_ma: [0; PIN_COUNT],
        volt_mv: [0; PIN_COUNT],
    };
    let mut live_rail_pins = 0u8;
    let mut block = 0usize;
    while block < PIN_COUNT {
        let off = block * 4;
        let mv = (u32::from(raw[off]) << 8) | u32::from(raw[off + 1]);
        let ma = (u32::from(raw[off + 2]) << 8) | u32::from(raw[off + 3]);
        if mv == 0xffff || ma == 0xffff || mv > 20_000 {
            return None;
        }
        if (IT8915FN_MIN_VOLT_MV..=IT8915FN_MAX_VOLT_MV).contains(&mv) {
            live_rail_pins += 1;
        }
        let pin_idx = (PIN_COUNT - 1) - block;
        snap.volt_mv[pin_idx] = mv;
        snap.curr_ma[pin_idx] = ma;
        block += 1;
    }
    if live_rail_pins == 0 {
        return None;
    }
    snap.guard_flags = evaluate_pin_guard(&snap);
    Some(snap)
}

/// Minimum number of pins in a 6-pin `IT8915FN` frame that must sit within nominal healthy
/// 12V-2x6 bounds (`5000..=16000 mV`, `0..=25000 mA`) to identify the monitor during discovery.
const IT8915FN_PROBE_MIN_NOMINAL_PINS: u8 = 4;

/// Returns `true` when a decoded `IT8915FN` snapshot unambiguously identifies a 6-pin 12V-2x6
/// monitor (at least 4 of 6 pins within nominal `5000..=16000 mV` and `0..=25000 mA`), rejecting
/// unrelated I2C slaves while still binding real monitors reporting 1–2 faulted pins.
pub fn is_it8915fn_monitor_probe(snap: &PinTelemetrySnapshot) -> bool {
    let mut nominal = 0u8;
    let mut i = 0usize;
    while i < PIN_COUNT {
        if (IT8915FN_MIN_VOLT_MV..=IT8915FN_MAX_VOLT_MV).contains(&snap.volt_mv[i])
            && snap.curr_ma[i] <= IT8915FN_MAX_CURR_MA
        {
            nominal += 1;
        }
        i += 1;
    }
    nominal >= IT8915FN_PROBE_MIN_NOMINAL_PINS
}

/// Probe validator used during initial I2C bus discovery.
pub fn probe_it8915fn_pins(raw: &[u8]) -> bool {
    decode_it8915fn_pins(raw).is_some_and(|snap| is_it8915fn_monitor_probe(&snap))
}

/// Parses usable logical I2C ports from a 16-byte `0x402c_0101` (`I2C_GET_PORT_INFO`) reply.
///
/// Matches `RmI2cAddGpuPorts` (`nv-kernel.o_binary` `0x113e8a`): port `i` (`0..16`) is usable
/// when `(buf[i] & 0x11) == 0x11` (implemented and external/general-purpose accessible).
pub fn parse_i2c_usable_port_mask(buf: &[u8]) -> u16 {
    if buf.len() < LEN_I2C_GET_PORT_INFO {
        return 0;
    }
    let mut mask = 0u16;
    let mut i = 0usize;
    while i < LEN_I2C_GET_PORT_INFO {
        if (buf[i] & 0x11) == 0x11 {
            mask |= 1u16 << i;
        }
        i += 1;
    }
    mask
}

/// Little-endian bit-stream writer matching NVIDIA's `finn_write_buffer` (`0x1367f0`).
struct FinnBitWriter<'a> {
    out: &'a mut [u8],
    word_off: usize,
    acc: u64,
    used_bits: u8,
}

impl<'a> FinnBitWriter<'a> {
    fn new(out: &'a mut [u8]) -> Self {
        Self {
            out,
            word_off: FINN_HEADER_BYTES,
            acc: 0,
            used_bits: 0,
        }
    }

    fn write_bits(&mut self, value: u64, bits: u8) -> bool {
        if bits == 0 || bits > 64 {
            return false;
        }
        let masked = if bits == 64 {
            value
        } else {
            value & ((1u64 << bits) - 1)
        };
        let avail = 64 - self.used_bits;
        if bits < avail {
            self.acc |= masked << self.used_bits;
            self.used_bits += bits;
            return self.word_off + 8 <= self.out.len();
        }
        self.acc |= masked << self.used_bits;
        if !wr_u64(self.out, self.word_off, self.acc) {
            return false;
        }
        self.word_off += 8;
        let rem = bits - avail;
        self.acc = if rem > 0 { masked >> avail } else { 0 };
        self.used_bits = rem;
        true
    }

    fn write_present(&mut self, value: u64, bits: u8) -> bool {
        self.write_bits(1, 1) && self.write_bits(value, bits)
    }

    fn finish(mut self) -> Option<usize> {
        if self.used_bits > 0 {
            if !wr_u64(self.out, self.word_off, self.acc) {
                return None;
            }
            self.word_off += 8;
        }
        Some(self.word_off)
    }
}

/// Little-endian bit-stream reader matching NVIDIA's `finn_read_buffer` (`0x136750`).
struct FinnBitReader<'a> {
    buf: &'a [u8],
    word_off: usize,
    cur: u64,
    avail_bits: u8,
}

impl<'a> FinnBitReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            word_off: FINN_HEADER_BYTES,
            cur: 0,
            avail_bits: 0,
        }
    }

    fn read_bits(&mut self, bits: u8) -> Option<u64> {
        if bits == 0 || bits > 64 {
            return None;
        }
        let mut out = 0u64;
        let mut out_shift = 0u8;
        let mut left = bits;
        while left > 0 {
            if self.avail_bits == 0 {
                self.cur = rd_u64(self.buf, self.word_off)?;
                self.word_off += 8;
                self.avail_bits = 64;
            }
            let take = left.min(self.avail_bits);
            let chunk = if take == 64 {
                self.cur
            } else {
                self.cur & ((1u64 << take) - 1)
            };
            out |= chunk << out_shift;
            self.cur = if take == 64 { 0 } else { self.cur >> take };
            self.avail_bits -= take;
            out_shift += take;
            left -= take;
        }
        Some(out)
    }

    fn read_present(&mut self, bits: u8) -> Option<u64> {
        if self.read_bits(1)? == 0 {
            return None;
        }
        self.read_bits(bits)
    }
}

/// Returns the exact FINN serialized payload size (multiple of 8 bytes) for a `0x402c_0105`
/// `I2C_BUFFER_RW` transaction of `data_len` bytes.
pub const fn finn_i2c_buffer_rw_size(data_len: usize) -> usize {
    // Common header bits (93) + union transType=3 header bits (79) + 9 bits per payload byte.
    let total_bits = 93 + 79 + data_len * 9;
    let words = total_bits.div_ceil(64);
    FINN_HEADER_BYTES + words * 8
}

/// Parsed flat `NV402C_CTRL_I2C_TRANSACTION_PARAMS` (`0x60` B) for `I2C_BUFFER_RW` (`transType = 3`).
///
/// Field offsets verified against `ctrl402c.h` (`NV402C_CTRL_I2C_TRANSACTION_PARAMS` and
/// `NV402C_CTRL_I2C_TRANSACTION_DATA_I2C_BUFFER_RW`) and stock 621.47 on RTX 5090 (`#268`):
/// `+0x00 portId (u8)`, `+0x04 flags (u32)`, `+0x08 deviceAddress (u16, 8-bit shifted)`,
/// `+0x0c transType (u32 = 3)`, `+0x10 bWrite (u8)`, `+0x14 warFlags (u32)`,
/// `+0x18 registerAddress (u8)`, `+0x1c messageLength (u32)`, `+0x20 pMessage (u64)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cBufferRwRequest {
    pub port_id: u8,
    pub flags: u32,
    pub device_address: u16,
    pub write: bool,
    pub war_flags: u32,
    pub register_address: u8,
    pub message_length: u32,
    pub message_ptr: u64,
}

/// Parses a 96-byte (`0x60` B) flat `NV402C_CTRL_I2C_TRANSACTION_PARAMS` block for
/// `NV402C_CTRL_I2C_TRANSACTION_TYPE_I2C_BUFFER_RW` (`transType = 3`).
pub fn parse_i2c_buffer_rw_params(
    params: &[u8],
) -> Result<I2cBufferRwRequest, nv_win_abi::NvStatus> {
    if params.len() != NV402C_CTRL_I2C_TRANSACTION_PARAMS_BYTES {
        return Err(nv_win_abi::NvStatus(0x3a));
    }
    let port_id = params[0x00];
    let flags = crate::le::idx::u32(params, 0x04);
    let device_address = crate::le::idx::u16(params, 0x08);
    let trans_type = crate::le::idx::u32(params, 0x0c);
    if trans_type != I2C_TRANS_TYPE_BUFFER_RW {
        return Err(nv_win_abi::NvStatus::NOT_SUPPORTED);
    }
    let write = params[0x10] != 0;
    let war_flags = crate::le::idx::u32(params, 0x14);
    let register_address = params[0x18];
    let message_length = crate::le::idx::u32(params, 0x1c);
    let message_ptr = crate::le::idx::u64(params, 0x20);
    if message_length == 0
        || (message_length as usize) > NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX
        || message_ptr == 0
    {
        return Err(nv_win_abi::NvStatus::INVALID_ARGUMENT);
    }
    Ok(I2cBufferRwRequest {
        port_id,
        flags,
        device_address,
        write,
        war_flags,
        register_address,
        message_length,
        message_ptr,
    })
}

/// Encodes a FINN-serialized `0x402c_0105` (`NV402C_CTRL_CMD_I2C_TRANSACTION`,
/// `transType = I2C_BUFFER_RW`) read or write request into `out`.
///
/// For write transactions (`req.write == true`), `write_data` must be `Some(bytes)` with
/// `bytes.len() == req.message_length as usize`. For reads, `write_data` is ignored and
/// zero payload bytes are emitted.
///
/// Exact bitstream verified against `finnSerializeInternal_FINN_RM_API` (`0x1392d0`),
/// `finnSerializeRoot_FINN_RM_API` (`0x137980..0x137a96`), and
/// `finnSerializeUnion_NV402C_CTRL_I2C_TRANSACTION_DATA` (`0x137070..0x1371b0`).
pub fn encode_i2c_buffer_rw_finn(
    req: &I2cBufferRwRequest,
    write_data: Option<&[u8]>,
    out: &mut [u8],
) -> Option<usize> {
    let data_len = req.message_length as usize;
    if data_len == 0 || data_len > NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX {
        return None;
    }
    let src_bytes = if req.write {
        let bytes = write_data?;
        if bytes.len() != data_len {
            return None;
        }
        Some(bytes)
    } else {
        None
    };
    let needed = finn_i2c_buffer_rw_size(data_len);
    if out.len() < needed {
        return None;
    }
    out[..needed].fill(0);
    wr_u64(out, 0x00, 0);
    wr_u64(out, 0x08, needed as u64);
    wr_u64(out, 0x10, FINN_IFACE_NV402C_01);
    wr_u64(out, 0x18, FINN_MSG_I2C_TRANSACTION);

    let mut w = FinnBitWriter::new(&mut out[..needed]);
    if !w.write_present(u64::from(req.port_id), 8)
        || !w.write_present(u64::from(req.flags), 32)
        || !w.write_present(u64::from(req.device_address), 16)
        || !w.write_present(u64::from(I2C_TRANS_TYPE_BUFFER_RW), 32)
        || !w.write_bits(1, 1) // transData union present
        || !w.write_bits(1, 1) // i2cBufferData variant present
        || !w.write_present(u64::from(req.write), 1)
        || !w.write_present(u64::from(req.war_flags), 32)
        || !w.write_present(u64::from(req.register_address), 8)
        || !w.write_present(u64::from(req.message_length), 32)
        || !w.write_bits(1, 1)
    // pMessage != NULL
    {
        return None;
    }
    let mut i = 0usize;
    while i < data_len {
        let byte = src_bytes.map_or(0, |b| b[i]);
        if !w.write_present(u64::from(byte), 8) {
            return None;
        }
        i += 1;
    }
    let written = w.finish()?;
    if written != needed {
        return None;
    }
    wr_u64(out, 0x08, written as u64);
    Some(written)
}

/// Encodes a FINN-serialized `0x402c_0105` (`NV402C_CTRL_CMD_I2C_TRANSACTION`,
/// `transType = I2C_BUFFER_RW`) read request for `data_len` bytes starting at register `reg` on
/// 7-bit address `addr_7bit` via logical port `port_id`.
pub fn encode_i2c_buffer_read_finn(
    port_id: u8,
    addr_7bit: u8,
    reg: u8,
    data_len: usize,
    out: &mut [u8],
) -> Option<usize> {
    if data_len == 0 || data_len > 64 {
        return None;
    }
    let req = I2cBufferRwRequest {
        port_id,
        flags: 0,
        device_address: u16::from(addr_7bit) << 1,
        write: false,
        war_flags: 0,
        register_address: reg,
        message_length: data_len as u32,
        message_ptr: 1,
    };
    encode_i2c_buffer_rw_finn(&req, None, out)
}

/// Decodes the returned payload bytes from a FINN-serialized `0x402c_0105` `I2C_BUFFER_RW` reply.
///
/// Exact bitstream verified against `finnDeserializeInternal_FINN_RM_API` (`0x1395b8..0x1396bb`,
/// `0x13b79a..0x13b8c3`). Returns the number of bytes written to `out`.
pub fn decode_i2c_buffer_read_finn(buf: &[u8], out: &mut [u8]) -> Option<usize> {
    if buf.len() < FINN_HEADER_BYTES {
        return None;
    }
    let version = rd_u64(buf, 0x00)?;
    let size = usize::try_from(rd_u64(buf, 0x08)?).ok()?;
    let iface = rd_u64(buf, 0x10)?;
    let msg = rd_u64(buf, 0x18)?;
    if version != 0
        || size < FINN_HEADER_BYTES
        || size > buf.len()
        || !size.is_multiple_of(8)
        || iface != FINN_IFACE_NV402C_01
        || msg != FINN_MSG_I2C_TRANSACTION
    {
        return None;
    }
    let mut r = FinnBitReader::new(&buf[..size]);
    let _port_id = r.read_present(8)?;
    let _flags = r.read_present(32)?;
    let _dev_addr = r.read_present(16)?;
    let trans_type = r.read_present(32)? as u32;
    if trans_type != I2C_TRANS_TYPE_BUFFER_RW {
        return None;
    }
    if r.read_bits(1)? == 0 || r.read_bits(1)? == 0 {
        return None;
    }
    let _b_write = r.read_present(1)?;
    let _trans_flags = r.read_present(32)?;
    let _reg = r.read_present(8)?;
    let msg_len = usize::try_from(r.read_present(32)?).ok()?;
    if msg_len == 0 || msg_len > out.len() {
        return None;
    }
    if r.read_bits(1)? == 0 {
        return None;
    }
    let mut i = 0usize;
    while i < msg_len {
        out[i] = r.read_present(8)? as u8;
        i += 1;
    }
    Some(msg_len)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;

    #[test]
    fn parses_580_pmgr_rails_and_decodes_current_voltage() {
        let mut info = vec![0u8; 11_680];
        // Channel mask at +0x08: channels 0, 1, and 7 active.
        let mask: u32 = (1 << 0) | (1 << 1) | (1 << 7);
        info[0x08..0x0c].copy_from_slice(&mask.to_le_bytes());
        // Channel 0: INPUT_TOTAL_BOARD_POWER (pwrRail=0xf5, type=0x03 sensor).
        let ch0 = PWR_MON_INFO_CHANNELS_OFF;
        info[ch0] = 0x03;
        info[ch0 + 1] = 0xf5;
        // Channel 1: OUTPUT_NVVDD (pwrRail=0x01, type=0x03 sensor).
        let ch1 = PWR_MON_INFO_CHANNELS_OFF + PWR_MON_INFO_CHANNEL_STRIDE;
        info[ch1] = 0x03;
        info[ch1 + 1] = 0x01;
        // Channel 7: SUMMATION (pwrRail=0xf1, type=0x01) -> skipped as non-shunt summation.
        let ch7 = PWR_MON_INFO_CHANNELS_OFF + 7 * PWR_MON_INFO_CHANNEL_STRIDE;
        info[ch7] = PWR_CH_TYPE_SUMMATION;
        info[ch7 + 1] = 0xf1;

        let map = parse_pwr_monitor_rail_channels(&info);
        assert_eq!(map.count, 2);
        assert_eq!(map.channels[0], 0);
        assert_eq!(map.channels[1], 1);

        let mut status = vec![0u8; 16_916];
        status[0x04..0x08].copy_from_slice(&mask.to_le_bytes());
        // ch0 = 0x0c8a (3210 mA) @ 0xbb8000 (12288 mV); ch1 = 0xbfc8 (49096 mA) @ 0x0b71b0 (750 mV).
        let s0 = PWR_MON_STATUS_CHANNELS_OFF;
        status[s0 + PWR_MON_STATUS_CURR_MA_OFF..s0 + PWR_MON_STATUS_CURR_MA_OFF + 4]
            .copy_from_slice(&3_210u32.to_le_bytes());
        status[s0 + PWR_MON_STATUS_VOLT_UV_OFF..s0 + PWR_MON_STATUS_VOLT_UV_OFF + 4]
            .copy_from_slice(&12_288_000u32.to_le_bytes());
        let s1 = PWR_MON_STATUS_CHANNELS_OFF + PWR_MON_STATUS_CHANNEL_STRIDE;
        status[s1 + PWR_MON_STATUS_CURR_MA_OFF..s1 + PWR_MON_STATUS_CURR_MA_OFF + 4]
            .copy_from_slice(&49_096u32.to_le_bytes());
        status[s1 + PWR_MON_STATUS_VOLT_UV_OFF..s1 + PWR_MON_STATUS_VOLT_UV_OFF + 4]
            .copy_from_slice(&750_000u32.to_le_bytes());

        status[0x08..0x0c].copy_from_slice(&39_500u32.to_le_bytes());
        let snap = decode_pwr_monitor_rail_status(&status, &map);
        assert_eq!(snap.source, PIN_SOURCE_PMGR_RAIL);
        assert_eq!(snap.valid_mask, 0b11);
        assert_eq!(snap.guard_flags, 0);
        assert_eq!(snap.curr_ma[0], 3_210);
        assert_eq!(snap.volt_mv[0], 12_288);
        assert_eq!(snap.curr_ma[1], 49_096);
        assert_eq!(snap.volt_mv[1], 750);

        // Vary only the reply mask, leaving both shunts populated. A partial
        // reply keeps the selected rail in its original hwmon slot.
        status[0x04..0x08].copy_from_slice(&0x02u32.to_le_bytes());
        let partial = decode_pwr_monitor_rail_status(&status, &map);
        assert_eq!(partial.valid_mask, 0b10);
        assert_eq!(&partial.curr_ma[..2], &[0, 49_096]);
        assert_eq!(&partial.volt_mv[..2], &[0, 750]);

        // Neither the summation channel alone nor an empty selection supplies
        // a rail sample. The independent board total remains available.
        use crate::gpu::hwmon_telemetry as ht;
        for mask in [0x80u32, 0] {
            status[0x04..0x08].copy_from_slice(&mask.to_le_bytes());
            let mut sample = ht::HwmonSample::default();
            assert!(ht::mirror_control_reply_with_rails(
                ht::CMD_PMGR_PWR_MONITOR_GET_STATUS,
                &status,
                ht::ThermalChannelMap::default(),
                None,
                Some(&map),
                &mut sample,
            ));
            assert_eq!(sample.valid_mask, ht::VALID_POWER, "mask {mask:#x}");
            assert_eq!(sample.power_uw, 39_500_000);
            assert_eq!(sample.pin_source, PIN_SOURCE_NONE);
            assert_eq!(sample.pin_valid_mask, 0);
        }
    }

    #[test]
    fn pmgr_rediscovery_adds_only_unbound_channels() {
        use crate::gpu::hwmon_telemetry as ht;

        let put_u16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let put_u32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };

        // AD102 R580 shunt descriptors and readings. The narrower discovery
        // masks and the temporary change of rail at channel 19 are synthetic.
        let mut info = vec![0u8; ht::LEN_PMGR_PWR_MONITOR_GET_INFO];
        let mut status = vec![0u8; ht::LEN_PMGR_PWR_MONITOR_GET_STATUS];
        for (ch, descriptor, ma, uv) in [
            (3, 0xf705, 0, 0),
            (4, 0xff05, 0, 0),
            (5, 0xda05, 200, 0),
            (9, 0xe005, 0, 0),
            (10, 0xfe02, 0, 12_000_000),
            (18, 0x0103, 28_486, 975_000),
            (19, 0x0103, 28_616, 975_000),
        ] {
            put_u16(&mut info, 0x1c + ch * 316, descriptor);
            let base = 0x0c + ch * 0x204;
            put_u32(&mut status, base + 8, ma);
            put_u32(&mut status, base + 12, uv);
        }
        put_u32(&mut info, 8, 1 << 19);
        let first = parse_pwr_monitor_rail_channels(&info);
        assert_eq!(first.rediscovered(&info[..info.len() - 1]), None);

        put_u32(&mut info, 8, (1 << 19) | (1 << 10));
        let rail = 0x1c + 19 * 316 + 1;
        info[rail] = 2;
        let (_, next) = first.rediscovered(&info).expect("complete GET_INFO");
        assert_eq!(next.count, 2);
        assert_eq!(&next.channels[..2], &[19, 10]);
        assert_eq!(next.confirmed, 0b10);

        // Unconfirmed channel 19 is skipped even when present in the status reply.
        put_u32(&mut status, 4, (1 << 19) | (1 << 10));
        let unconfirmed_snap = decode_pwr_monitor_rail_status(&status, &next);
        assert_eq!(unconfirmed_snap.valid_mask, 0b10);
        assert_eq!(&unconfirmed_snap.curr_ma[..2], &[0, 0]);
        assert_eq!(&unconfirmed_snap.volt_mv[..2], &[0, 12_000]);

        // Restoring 19 must not move it or let 18 with the same descriptor
        // take its place. Fill only the four remaining slots, inputs first.
        info[rail] = 1;
        let shunts = 0xc0638;
        put_u32(&mut info, 8, shunts);
        let (_, full) = next.rediscovered(&info).expect("complete GET_INFO");
        assert_eq!(full.channels, [19, 10, 3, 4, 9, 5]);
        put_u32(&mut status, 4, shunts);
        let snap = decode_pwr_monitor_rail_status(&status, &full);
        assert_eq!(snap.valid_mask, 0b100011);
        assert_eq!(snap.curr_ma, [28_616, 0, 0, 0, 0, 200]);
        assert_eq!(snap.volt_mv, [975, 12_000, 0, 0, 0, 0]);
        put_u32(&mut status, 4, 1 << 18);
        assert_eq!(decode_pwr_monitor_rail_status(&status, &full).valid_mask, 0);

        // Even with a waiting seventh channel, absence does not free a slot.
        let subset = shunts & !(1 << 19);
        put_u32(&mut info, 8, subset);
        let (mask, reduced) = full.rediscovered(&info).expect("complete GET_INFO");
        assert_eq!(mask, subset);
        assert_eq!(reduced.channels, full.channels);
        assert_eq!(reduced.confirmed, 0x3e);
        put_u32(&mut info, 8, shunts);
        assert_eq!(reduced.rediscovered(&info), Some((shunts, full)));

        // When all bound channels disappear, is_empty() reports no confirmed slots
        // while keeping existing slots reserved for rediscovery.
        put_u32(&mut info, 8, 0);
        let (zero_mask, unconfirmed_all) = full.rediscovered(&info).expect("complete GET_INFO");
        assert_eq!(zero_mask, 0);
        assert!(unconfirmed_all.is_empty());
        assert_eq!(unconfirmed_all.count, PIN_COUNT as u8);
        assert_eq!(unconfirmed_all.channels, full.channels);
    }

    #[test]
    fn decodes_it8915fn_pins_in_reversed_order_and_evaluates_guard() {
        // Pins 6..=1 in big-endian (mV, mA). Pin 1 carries 9,600 mA (overcurrent + imbalance).
        let pins_phy: [(u16, u16); 6] = [
            (12_050, 9_600), // pin 1 (block 5)
            (12_080, 6_200), // pin 2 (block 4)
            (12_090, 6_100), // pin 3 (block 3)
            (12_100, 6_000), // pin 4 (block 2)
            (12_110, 5_900), // pin 5 (block 1)
            (12_120, 5_800), // pin 6 (block 0)
        ];
        let mut raw = [0u8; IT8915FN_DATA_LEN];
        for block in 0..PIN_COUNT {
            let (mv, ma) = pins_phy[(PIN_COUNT - 1) - block];
            raw[block * 4] = (mv >> 8) as u8;
            raw[block * 4 + 1] = mv as u8;
            raw[block * 4 + 2] = (ma >> 8) as u8;
            raw[block * 4 + 3] = ma as u8;
        }
        let snap = decode_it8915fn_pins(&raw).expect("valid frame");
        assert_eq!(snap.source, PIN_SOURCE_12VHPWR_PIN);
        assert_eq!(snap.valid_mask, 0x3f);
        assert_eq!(snap.volt_mv[0], 12_050);
        assert_eq!(snap.curr_ma[0], 9_600);
        assert_eq!(snap.volt_mv[5], 12_120);
        assert_eq!(snap.curr_ma[5], 5_800);
        assert_eq!(
            snap.guard_flags,
            PIN_GUARD_OVERCURRENT | PIN_GUARD_IMBALANCE
        );

        // Balanced load under 9.5 A clears all guard flags.
        let mut balanced = [0u8; IT8915FN_DATA_LEN];
        for block in 0..PIN_COUNT {
            balanced[block * 4] = (12_000u16 >> 8) as u8;
            balanced[block * 4 + 1] = (12_000u16 & 0xff) as u8;
            balanced[block * 4 + 2] = (7_500u16 >> 8) as u8;
            balanced[block * 4 + 3] = (7_500u16 & 0xff) as u8;
        }
        let ok = decode_it8915fn_pins(&balanced).expect("balanced");
        assert_eq!(ok.guard_flags, 0);

        // Reject all-0x00 and all-0xff bus-error frames.
        assert!(decode_it8915fn_pins(&[0u8; 24]).is_none());
        assert!(decode_it8915fn_pins(&[0xffu8; 24]).is_none());

        // Extreme single-pin fault (open 0 mV contact + severe 30 A overcurrent on another pin)
        // must preserve the frame and trigger guard alerts instead of silencing the monitor.
        let mut fault_raw = raw;
        fault_raw[16..20].fill(0); // block 4 = pin 2 -> 0 mV / 0 mA (open contact)
        fault_raw[20] = (11_800u16 >> 8) as u8;
        fault_raw[21] = (11_800u16 & 0xff) as u8;
        fault_raw[22] = (30_000u16 >> 8) as u8;
        fault_raw[23] = (30_000u16 & 0xff) as u8;
        let fault = decode_it8915fn_pins(&fault_raw).expect("fault frame preserved for alerting");
        assert_eq!(fault.volt_mv[1], 0);
        assert_eq!(fault.curr_ma[0], 30_000);
        assert_eq!(
            fault.guard_flags,
            PIN_GUARD_OVERCURRENT | PIN_GUARD_IMBALANCE
        );
        assert!(probe_it8915fn_pins(&fault_raw));
        assert!(probe_it8915fn_pins(&balanced));

        // Unrelated I2C slave data must still be rejected during discovery.
        let mut bogus = [0u8; IT8915FN_DATA_LEN];
        bogus[0] = (12_000u16 >> 8) as u8;
        bogus[1] = (12_000u16 & 0xff) as u8;
        bogus[4] = (3_300u16 >> 8) as u8;
        bogus[5] = (3_300u16 & 0xff) as u8;
        assert!(!probe_it8915fn_pins(&bogus));
    }

    #[test]
    fn allowlists_asus_rog_astral_5090_and_5080_only() {
        let p5090 = lookup_12vhpwr_board(PCI_DEV_GB202_RTX5090, SUBSYS_VENDOR_ASUS, 0x89da)
            .expect("Astral 5090 OC allowlisted");
        assert_eq!(p5090.i2c_addr_7bit, IT8915FN_I2C_ADDR_7BIT);
        assert_eq!(p5090.reg_base, IT8915FN_REG_BASE);
        assert!(lookup_12vhpwr_board(PCI_DEV_GB203_RTX5080, SUBSYS_VENDOR_ASUS, 0x89e3).is_some());
        // Cross-SKU tuples (5080 GPU with 5090 subsystem ID or vice versa) must be rejected.
        assert!(lookup_12vhpwr_board(PCI_DEV_GB203_RTX5080, SUBSYS_VENDOR_ASUS, 0x89da).is_none());
        assert!(lookup_12vhpwr_board(PCI_DEV_GB202_RTX5090, SUBSYS_VENDOR_ASUS, 0x89e3).is_none());
        assert!(lookup_12vhpwr_board(PCI_DEV_GB202_RTX5090, 0x10de, 0x2035).is_none());
        assert!(lookup_12vhpwr_board(0x2684, SUBSYS_VENDOR_ASUS, 0x89da).is_none());
    }

    #[test]
    fn parses_i2c_port_info_mask_matching_rm_i2c_add_gpu_ports() {
        let mut info = [0u8; LEN_I2C_GET_PORT_INFO];
        info[0] = 0x11;
        info[2] = 0x01; // implemented only, missing 0x10
        info[5] = 0x31; // 0x11 bits set -> usable
        info[15] = 0x11;
        assert_eq!(
            parse_i2c_usable_port_mask(&info),
            (1 << 0) | (1 << 5) | (1 << 15)
        );
    }

    #[test]
    fn finn_i2c_buffer_rw_round_trips_exact_88_byte_wire_frame() {
        assert_eq!(
            finn_i2c_buffer_rw_size(IT8915FN_DATA_LEN),
            FINN_I2C_BUFFER_24_BYTES
        );
        let mut wire = [0u8; FINN_I2C_BUFFER_24_BYTES];
        let n = encode_i2c_buffer_read_finn(
            3,
            IT8915FN_I2C_ADDR_7BIT,
            IT8915FN_REG_BASE,
            IT8915FN_DATA_LEN,
            &mut wire,
        )
        .expect("encode");
        assert_eq!(n, FINN_I2C_BUFFER_24_BYTES);
        assert_eq!(rd_u64(&wire, 0x00), Some(0));
        assert_eq!(rd_u64(&wire, 0x08), Some(88));
        assert_eq!(rd_u64(&wire, 0x10), Some(0x0040_2c01));
        assert_eq!(rd_u64(&wire, 0x18), Some(5));

        // Independently derived 88-byte FINN wire frame (4 header u64s + 7 bitstream u64s) for
        // portId=3, flags=0, deviceAddress=0x56 (0x2b<<1), transType=3 (I2C_BUFFER_RW),
        // bWrite=0, transFlags=0, registerAddress=0x80, messageLength=24, 24 zero payload bytes.
        let golden_req_words: [u64; 11] = [
            0x0000_0000_0000_0000,
            0x0000_0000_0000_0058,
            0x0000_0000_0040_2c01,
            0x0000_0000_0000_0005,
            0x3802_b400_0000_0207,
            0x0000_0001_7000_0000,
            0x4020_1800_0000_c602,
            0x2010_0804_0201_0080,
            0x1008_0402_0100_8040,
            0x0804_0201_0080_4020,
            0x0000_0000_0000_0000,
        ];
        let mut golden_req = [0u8; FINN_I2C_BUFFER_24_BYTES];
        for (i, &w) in golden_req_words.iter().enumerate() {
            golden_req[i * 8..(i + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }
        assert_eq!(wire, golden_req);

        // Independently derived 88-byte FINN reply wire frame carrying the 24 IT8915FN bytes
        // below (crossing all 7 bitstream words including the 64-bit boundary into word 10).
        let expected: [u8; 24] = [
            0x2f, 0x44, 0x16, 0xa8, 0x2f, 0x3a, 0x17, 0x0c, 0x2f, 0x30, 0x17, 0x70, 0x2f, 0x26,
            0x17, 0xd4, 0x2f, 0x1c, 0x18, 0x38, 0x2f, 0x12, 0x18, 0x9c,
        ];
        let golden_rsp_words: [u64; 11] = [
            0x0000_0000_0000_0000,
            0x0000_0000_0000_0058,
            0x0000_0000_0040_2c01,
            0x0000_0000_0000_0005,
            0x3802_b400_0000_0207,
            0x0000_0001_7000_0000,
            0x5125_f800_0000_c602,
            0x25f0_c8bc_ea5f_a88b,
            0xfd48_bc9a_5f70_8bcc,
            0xc8c4_4a5f_388c_4725,
            0x0000_0000_0000_0009,
        ];
        let mut reply = [0u8; FINN_I2C_BUFFER_24_BYTES];
        for (i, &w) in golden_rsp_words.iter().enumerate() {
            reply[i * 8..(i + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }

        let mut decoded = [0u8; 24];
        assert_eq!(decode_i2c_buffer_read_finn(&reply, &mut decoded), Some(24));
        assert_eq!(decoded, expected);
        let snap = decode_it8915fn_pins(&decoded).expect("decoded pins valid");
        assert_eq!(snap.volt_mv[5], 0x2f44);
        assert_eq!(snap.curr_ma[5], 0x16a8);
    }

    #[test]
    fn parse_and_encode_i2c_buffer_rw_params_and_write_payload() {
        use nv_win_abi::NvStatus;

        // Wrong struct size -> NV_ERR_INVALID_PARAM_STRUCT (0x3a).
        assert_eq!(parse_i2c_buffer_rw_params(&[0u8; 92]), Err(NvStatus(0x3a)));

        // Build exact 96-byte NV402C_CTRL_I2C_TRANSACTION_PARAMS matching Issue #268 stock layout:
        // +0x00 portId=3, +0x04 flags=0, +0x08 deviceAddress=0x56, +0x0c transType=3,
        // +0x10 bWrite=0, +0x14 warFlags=0, +0x18 registerAddress=0x80,
        // +0x1c messageLength=24, +0x20 pMessage=0x0000_1234_5678_0000.
        let mut raw = [0u8; NV402C_CTRL_I2C_TRANSACTION_PARAMS_BYTES];
        raw[0x00] = 3;
        raw[0x08..0x0a].copy_from_slice(&0x0056u16.to_le_bytes());
        raw[0x0c..0x10].copy_from_slice(&I2C_TRANS_TYPE_BUFFER_RW.to_le_bytes());
        raw[0x10] = 0;
        raw[0x18] = IT8915FN_REG_BASE;
        raw[0x1c..0x20].copy_from_slice(&(IT8915FN_DATA_LEN as u32).to_le_bytes());
        raw[0x20..0x28].copy_from_slice(&0x0000_1234_5678_0000u64.to_le_bytes());

        let req = parse_i2c_buffer_rw_params(&raw).expect("valid read request");
        assert_eq!(req.port_id, 3);
        assert_eq!(req.flags, 0);
        assert_eq!(req.device_address, 0x56);
        assert!(!req.write);
        assert_eq!(req.war_flags, 0);
        assert_eq!(req.register_address, 0x80);
        assert_eq!(req.message_length, 24);
        assert_eq!(req.message_ptr, 0x0000_1234_5678_0000);

        let mut wire_rw = [0u8; FINN_I2C_BUFFER_24_BYTES];
        let mut wire_rd = [0u8; FINN_I2C_BUFFER_24_BYTES];
        assert_eq!(
            encode_i2c_buffer_rw_finn(&req, None, &mut wire_rw),
            Some(FINN_I2C_BUFFER_24_BYTES)
        );
        assert_eq!(
            encode_i2c_buffer_read_finn(
                3,
                IT8915FN_I2C_ADDR_7BIT,
                IT8915FN_REG_BASE,
                24,
                &mut wire_rd
            ),
            Some(FINN_I2C_BUFFER_24_BYTES)
        );
        assert_eq!(wire_rw, wire_rd);

        // Write transaction encodes caller bytes and decodes back cleanly.
        let write_req = I2cBufferRwRequest {
            port_id: 5,
            flags: 0x10,
            device_address: 0x56,
            write: true,
            war_flags: 1,
            register_address: 0x42,
            message_length: 4,
            message_ptr: 0x0000_0000_0020_0000,
        };
        let payload = [0xde, 0xad, 0xbe, 0xef];
        let needed = finn_i2c_buffer_rw_size(payload.len());
        let mut wbuf = [0u8; 64];
        assert_eq!(
            encode_i2c_buffer_rw_finn(&write_req, Some(&payload), &mut wbuf[..needed]),
            Some(needed)
        );
        assert_eq!(
            encode_i2c_buffer_rw_finn(&write_req, None, &mut wbuf[..needed]),
            None
        );
        let mut decoded = [0u8; 4];
        assert_eq!(
            decode_i2c_buffer_read_finn(&wbuf[..needed], &mut decoded),
            Some(4)
        );
        assert_eq!(decoded, payload);

        // Unsupported transType -> NOT_SUPPORTED; invalid length or null ptr -> INVALID_ARGUMENT.
        let mut bad_type = raw;
        bad_type[0x0c..0x10].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            parse_i2c_buffer_rw_params(&bad_type),
            Err(NvStatus::NOT_SUPPORTED)
        );

        let mut zero_len = raw;
        zero_len[0x1c..0x20].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            parse_i2c_buffer_rw_params(&zero_len),
            Err(NvStatus::INVALID_ARGUMENT)
        );

        let mut huge_len = raw;
        huge_len[0x1c..0x20]
            .copy_from_slice(&((NV402C_CTRL_I2C_MESSAGE_LENGTH_MAX as u32) + 1).to_le_bytes());
        assert_eq!(
            parse_i2c_buffer_rw_params(&huge_len),
            Err(NvStatus::INVALID_ARGUMENT)
        );

        let mut null_ptr = raw;
        null_ptr[0x20..0x28].fill(0);
        assert_eq!(
            parse_i2c_buffer_rw_params(&null_ptr),
            Err(NvStatus::INVALID_ARGUMENT)
        );
    }
}
