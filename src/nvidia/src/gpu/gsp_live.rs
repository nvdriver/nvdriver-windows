//! Live GSP-RM hardware ring synchronization (`cmdq`/`msgq`), `LIBOS` circular log ring
//! decoder (`LOGINIT`/`LOGINTR`/`LOGRM`), and Hopper/Blackwell Confidential Compute (`0xcb33`).
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_live.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

use super::gsp_queue::{CommandCursor, Registers};
pub use super::gsp_rpc::{NV_PGSP_CMDQ_TAIL_0 as NV_PGSP_QUEUE_TAIL_0, NV_PGSP_QUEUE_HEAD_0};
/// `NV_PFB_PRI_MMU_CC_CTL` (Hopper/Blackwell Confidential Compute hardware enable bit).
pub const NV_PFB_PRI_MMU_CC_CTL: u32 = 0x0010_0e00;
pub const MMU_CC_CTL_ENABLE_BIT: u32 = 1 << 0;

/// Command-only endpoint for already staged pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspLiveQueue {
    cursor: CommandCursor,
    pub tx_seq: u32,
}

impl GspLiveQueue {
    pub const fn new(elem_count: u32) -> Self {
        Self {
            cursor: CommandCursor::new(elem_count),
            tx_seq: 0,
        }
    }
    pub const fn free_slots(&self) -> u32 {
        self.cursor.available()
    }

    pub fn submit_and_ring(
        &mut self,
        io: &mut impl MmioAccess,
        elements: u32,
    ) -> Result<u32, NvStatus> {
        let mut port = Registers::commands(Some(io), 0)?;
        if elements == 0 || !self.cursor.advance(elements, &mut port) {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        self.tx_seq = self.tx_seq.wrapping_add(1);
        Ok(self.tx_seq)
    }

    pub fn sync_tail(&mut self, io: &impl MmioAccess) -> Result<u32, NvStatus> {
        if self.cursor.capacity() == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        self.cursor.refresh(io.read32(NV_PGSP_QUEUE_TAIL_0));
        Ok(self.cursor.cached_peer())
    }
}

/// `LIBOS` circular firmware log ring reader (`LOGINIT`, `LOGINTR`, `LOGRM`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LibosLogCursor {
    pub last_put: u64,
}

impl LibosLogCursor {
    pub const fn new() -> Self {
        Self { last_put: 0 }
    }

    /// Extracts newly written 64-bit log words from `ring_bytes` into `out`,
    /// advancing `last_put` and fast-forwarding cleanly on wraparound.
    pub fn drain_words(&mut self, ring_bytes: &[u8], out: &mut [u64]) -> usize {
        if ring_bytes.len() < 16 || out.is_empty() {
            return 0;
        }
        let put = u64::from_le_bytes([
            ring_bytes[0],
            ring_bytes[1],
            ring_bytes[2],
            ring_bytes[3],
            ring_bytes[4],
            ring_bytes[5],
            ring_bytes[6],
            ring_bytes[7],
        ]);
        if put <= self.last_put {
            return 0;
        }
        let data_words = (ring_bytes.len() - 8) / 8;
        if data_words == 0 {
            return 0;
        }
        let mut copied = 0usize;
        let data_words_u64 = data_words as u64;
        let mut cursor = if put - self.last_put > data_words_u64 {
            put - data_words_u64
        } else {
            self.last_put
        };
        while cursor < put && copied < out.len() {
            let slot = (cursor % data_words_u64) as usize;
            let off = 8 + slot * 8;
            out[copied] = u64::from_le_bytes([
                ring_bytes[off],
                ring_bytes[off + 1],
                ring_bytes[off + 2],
                ring_bytes[off + 3],
                ring_bytes[off + 4],
                ring_bytes[off + 5],
                ring_bytes[off + 6],
                ring_bytes[off + 7],
            ]);
            cursor += 1;
            copied += 1;
        }
        self.last_put = cursor;
        copied
    }
}

/// Hopper/Blackwell Confidential Compute (`0xcb33`) hardware & SPDM session state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfidentialComputeState {
    pub hw_cc_enabled: bool,
    pub spdm_session_ready: bool,
    pub key_rotation_epoch: u32,
}

impl ConfidentialComputeState {
    pub const fn new() -> Self {
        Self {
            hw_cc_enabled: false,
            spdm_session_ready: false,
            key_rotation_epoch: 0,
        }
    }

    /// Probes `NV_PFB_PRI_MMU_CC_CTL` to detect hardware Confidential Compute mode.
    /// Rejects PCIe bus drop (`u32::MAX`) and NVIDIA PRI fault markers (`0xbadf_xxxx`).
    pub fn probe_hw(&mut self, io: &impl MmioAccess) -> Result<bool, NvStatus> {
        let ctl = io.read32(NV_PFB_PRI_MMU_CC_CTL);
        if ctl == u32::MAX {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        if (ctl & 0xffff_0000) == 0xbadf_0000 {
            self.hw_cc_enabled = false;
            return Ok(false);
        }
        self.hw_cc_enabled = (ctl & MMU_CC_CTL_ENABLE_BIT) != 0;
        Ok(self.hw_cc_enabled)
    }

    /// Marks the SPDM attestation & bounce-buffer encryption session active.
    pub fn complete_spdm_handshake(&mut self) -> NvStatus {
        if !self.hw_cc_enabled {
            return NvStatus::NOT_SUPPORTED;
        }
        self.spdm_session_ready = true;
        self.key_rotation_epoch = self.key_rotation_epoch.saturating_add(1);
        NvStatus::OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockGspRegs {
        head: u32,
        tail: u32,
        cc_ctl: u32,
    }

    impl MmioAccess for MockGspRegs {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                NV_PGSP_QUEUE_TAIL_0 => self.tail,
                NV_PFB_PRI_MMU_CC_CTL => self.cc_ctl,
                _ => 0,
            }
        }
        fn write32(&mut self, offset: u32, value: u32) {
            if offset == NV_PGSP_QUEUE_HEAD_0 {
                self.head = value;
            }
        }
    }

    #[test]
    fn gsp_live_queue_libos_log_and_cc_roundtrip() {
        let mut regs = MockGspRegs {
            head: 0,
            tail: 0,
            cc_ctl: MMU_CC_CTL_ENABLE_BIT,
        };
        let mut q = GspLiveQueue::new(16);
        assert_eq!(q.free_slots(), 16);
        assert_eq!(q.submit_and_ring(&mut regs, 3), Ok(1));
        assert_eq!(regs.head, 3);
        regs.tail = 2;
        assert_eq!(q.sync_tail(&regs), Ok(2));
        assert_eq!(q.free_slots(), 15);

        let mut ring = [0u8; 40];
        ring[0..8].copy_from_slice(&10u64.to_le_bytes());
        ring[8..16].copy_from_slice(&0x88u64.to_le_bytes());
        ring[16..24].copy_from_slice(&0x99u64.to_le_bytes());
        ring[24..32].copy_from_slice(&0x66u64.to_le_bytes());
        ring[32..40].copy_from_slice(&0x77u64.to_le_bytes());
        let mut cursor = LibosLogCursor::new();
        let mut out = [0u64; 4];
        assert_eq!(cursor.drain_words(&ring, &mut out), 4);
        assert_eq!(out, [0x66, 0x77, 0x88, 0x99]);
        assert_eq!(cursor.last_put, 10);

        let mut cc = ConfidentialComputeState::new();
        assert_eq!(cc.probe_hw(&regs), Ok(true));
        assert_eq!(cc.complete_spdm_handshake(), NvStatus::OK);
        assert!(cc.spdm_session_ready);
        assert_eq!(cc.key_rotation_epoch, 1);

        // PRI fault markers (`0xbadf_xxxx`) must never falsely enable CC mode.
        regs.cc_ctl = 0xbadf_5101;
        assert_eq!(cc.probe_hw(&regs), Ok(false));
        assert!(!cc.hw_cc_enabled);

        // A valid all-ones peer can occur during rollover. It does not
        // imply loss of the PCI device, and a cache hit skips the read.
        regs.tail = u32::MAX;
        assert_eq!(q.submit_and_ring(&mut regs, 15), Ok(2));
        assert_eq!(regs.head, 18);
        // Now 18 - FFFFFFFFh is 19, which cannot fit in 16 slots.
        assert_eq!(
            q.submit_and_ring(&mut regs, 1),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );
    }
}
