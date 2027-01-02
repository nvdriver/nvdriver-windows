//! DisplayPort AUX Channel & DPCD Link Training (`OBJDPAUX`).
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/dp_aux.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::bar0_poll::is_pri_fault_word;
use crate::gpu::MmioAccess;
use crate::rmapi::status::INVALID_STATE;
use nv_win_abi::NvStatus;

pub const NV_PMGR_DP_AUX_BASE: u32 = 0x0000_e400;
pub const NV_PMGR_DP_AUX_STRIDE: u32 = 0x80;
pub const DP_AUX_DATA_OUT_0: u32 = 0x00;
pub const DP_AUX_DATA_IN_0: u32 = 0x10;
pub const DP_AUX_ADDR: u32 = 0x20;
pub const DP_AUX_CTRL: u32 = 0x24;
pub const DP_AUX_STAT: u32 = 0x28;

pub const DP_AUX_CTRL_CMD_AUXRD: u32 = 9 << 12;
pub const DP_AUX_CTRL_CMD_AUXWR: u32 = 8 << 12;
pub const DP_AUX_CTRL_TRANSACTREQ: u32 = 1 << 31;
pub const DP_AUX_STAT_REPLY_ACK: u32 = 0x0;
pub const DP_AUX_STAT_REPLY_MASK: u32 = 0xf;
pub const DP_AUX_STAT_TIMEOUT: u32 = 1 << 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpcdCaps {
    pub dpcd_rev: u8,
    pub max_link_rate_270mhz: u8,
    pub max_lane_count: u8,
    pub enhanced_framing: bool,
}

impl DpcdCaps {
    pub const fn parse(raw: &[u8; 4]) -> Self {
        Self {
            dpcd_rev: raw[0],
            max_link_rate_270mhz: raw[1],
            max_lane_count: raw[2] & 0x1f,
            enhanced_framing: (raw[2] & 0x80) != 0,
        }
    }
}

fn dp_aux_wait_complete(io: &impl MmioAccess, base: u32) -> Result<(), NvStatus> {
    let mut completed = false;
    for _ in 0..256 {
        let ctrl = io.read32(base + DP_AUX_CTRL);
        if is_pri_fault_word(ctrl) {
            return Err(INVALID_STATE);
        }
        if (ctrl & DP_AUX_CTRL_TRANSACTREQ) == 0 {
            completed = true;
            break;
        }
    }
    if !completed {
        return Err(NvStatus::TIMEOUT);
    }
    let stat = io.read32(base + DP_AUX_STAT);
    if is_pri_fault_word(stat) {
        return Err(INVALID_STATE);
    }
    if (stat & DP_AUX_STAT_TIMEOUT) != 0 {
        return Err(NvStatus::TIMEOUT);
    }
    if (stat & DP_AUX_STAT_REPLY_MASK) != DP_AUX_STAT_REPLY_ACK {
        return Err(NvStatus::INVALID_DATA);
    }
    Ok(())
}

pub fn dp_aux_read(
    io: &mut impl MmioAccess,
    port: u8,
    dpcd_addr: u32,
    out: &mut [u8],
) -> Result<usize, NvStatus> {
    if port >= 4 || out.is_empty() || out.len() > 16 || dpcd_addr >= (1 << 20) {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let base = NV_PMGR_DP_AUX_BASE + u32::from(port) * NV_PMGR_DP_AUX_STRIDE;
    io.write32(base + DP_AUX_ADDR, dpcd_addr);
    let ctrl = DP_AUX_CTRL_TRANSACTREQ | DP_AUX_CTRL_CMD_AUXRD | ((out.len() as u32 - 1) << 16);
    io.write32(base + DP_AUX_CTRL, ctrl);
    dp_aux_wait_complete(io, base)?;
    for (idx, chunk) in out.chunks_mut(4).enumerate() {
        let w = io.read32(base + DP_AUX_DATA_IN_0 + (idx as u32) * 4);
        let b = w.to_le_bytes();
        for (j, dst) in chunk.iter_mut().enumerate() {
            *dst = b[j];
        }
    }
    Ok(out.len())
}

pub fn dp_aux_write(
    io: &mut impl MmioAccess,
    port: u8,
    dpcd_addr: u32,
    data: &[u8],
) -> Result<usize, NvStatus> {
    if port >= 4 || data.is_empty() || data.len() > 16 || dpcd_addr >= (1 << 20) {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let base = NV_PMGR_DP_AUX_BASE + u32::from(port) * NV_PMGR_DP_AUX_STRIDE;
    for (idx, chunk) in data.chunks(4).enumerate() {
        let mut word = [0u8; 4];
        for (j, src) in chunk.iter().enumerate() {
            word[j] = *src;
        }
        io.write32(
            base + DP_AUX_DATA_OUT_0 + (idx as u32) * 4,
            u32::from_le_bytes(word),
        );
    }
    io.write32(base + DP_AUX_ADDR, dpcd_addr);
    let ctrl = DP_AUX_CTRL_TRANSACTREQ | DP_AUX_CTRL_CMD_AUXWR | ((data.len() as u32 - 1) << 16);
    io.write32(base + DP_AUX_CTRL, ctrl);
    dp_aux_wait_complete(io, base)?;
    Ok(data.len())
}

pub fn is_link_trained(lane_count: u8, lane0_1: u8, lane2_3: u8, align_status: u8) -> bool {
    if (align_status & 0x01) == 0 {
        return false;
    }
    let mask = 0x07u8;
    match lane_count {
        1 => (lane0_1 & mask) == mask,
        2 => (lane0_1 & mask) == mask && ((lane0_1 >> 4) & mask) == mask,
        4 => {
            (lane0_1 & mask) == mask
                && ((lane0_1 >> 4) & mask) == mask
                && (lane2_3 & mask) == mask
                && ((lane2_3 >> 4) & mask) == mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct FaultMmio {
        ctrl: u32,
        stat: u32,
        data: u32,
        ctrl_reads: Cell<u32>,
        stat_reads: Cell<u32>,
        data_reads: Cell<u32>,
    }

    impl MmioAccess for FaultMmio {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                x if x == NV_PMGR_DP_AUX_BASE + DP_AUX_CTRL => {
                    self.ctrl_reads.set(self.ctrl_reads.get() + 1);
                    self.ctrl
                }
                x if x == NV_PMGR_DP_AUX_BASE + DP_AUX_STAT => {
                    self.stat_reads.set(self.stat_reads.get() + 1);
                    self.stat
                }
                x if x == NV_PMGR_DP_AUX_BASE + DP_AUX_DATA_IN_0 => {
                    self.data_reads.set(self.data_reads.get() + 1);
                    self.data
                }
                _ => 0,
            }
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn display_dp_aux_fails_closed_on_pri_fault_and_bus_loss() {
        for bad in [u32::MAX, 0xbad0_0000, 0xbadf_5000, 0xbadf_5040] {
            let mut io = FaultMmio {
                ctrl: bad,
                stat: DP_AUX_STAT_REPLY_ACK,
                data: 0x1234_5678,
                ctrl_reads: Cell::new(0),
                stat_reads: Cell::new(0),
                data_reads: Cell::new(0),
            };
            let mut out = [0u8; 4];
            assert_eq!(dp_aux_read(&mut io, 0, 0, &mut out), Err(INVALID_STATE));
            assert_eq!(io.ctrl_reads.get(), 1);
            assert_eq!(io.stat_reads.get(), 0);
            assert_eq!(io.data_reads.get(), 0);

            let mut io = FaultMmio {
                ctrl: 0,
                stat: bad,
                data: 0x1234_5678,
                ctrl_reads: Cell::new(0),
                stat_reads: Cell::new(0),
                data_reads: Cell::new(0),
            };
            assert_eq!(dp_aux_read(&mut io, 0, 0, &mut out), Err(INVALID_STATE));
            assert_eq!(io.ctrl_reads.get(), 1);
            assert_eq!(io.stat_reads.get(), 1);
            assert_eq!(io.data_reads.get(), 0);
        }
    }
}
