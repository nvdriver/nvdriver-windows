//! 621.01 adapter recovery telemetry. These are attempts, independent
//! of whether the worker ultimately succeeds or retires any packets.
use super::packet;
use crate::wddm_state::SCHEDULER_NODES;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use nv_win_abi::{NtStatus, NvStatus};

// 140dfac78..7e and 1418c3da7. Collection time is shared across
// adapters and is not part of adapter start/stop accounting.
static COLLECTION_TICKS: AtomicU64 = AtomicU64::new(0);

const NODES: usize = 31;
const PHYSICAL: usize = 8;
// The current miniport exposes one physical adapter per WDDM adapter.
const PHYSICAL_COUNT: u32 = 1;

pub struct RecoveryCounters {
    adapter: AtomicU32,
    channel_faults: AtomicU32,
    engines: [[AtomicU32; PHYSICAL]; NODES],
}

impl RecoveryCounters {
    pub(super) const fn new() -> Self {
        Self {
            adapter: AtomicU32::new(0),
            channel_faults: AtomicU32::new(0),
            engines: [const { [const { AtomicU32::new(0) }; PHYSICAL] }; NODES],
        }
    }

    pub fn clear(&self) {
        self.adapter.swap(0, Ordering::SeqCst);
        self.channel_faults.swap(0, Ordering::SeqCst);
        for row in &self.engines {
            for counter in row {
                counter.swap(0, Ordering::SeqCst);
            }
        }
    }

    pub fn begin_adapter_reset(&self) {
        self.adapter.fetch_add(1, Ordering::SeqCst);
    }

    // 141964300 checks the physical adapter (1400a45d0) before the
    // node, then KeGetCurrentIrql. Storage bounds are independent.
    pub fn begin_engine_reset(
        &self,
        ready: bool,
        node: u32,
        physical: u32,
        irql: u8,
    ) -> Result<(), NtStatus> {
        if physical >= PHYSICAL_COUNT || !ready {
            return Err(NtStatus::NOT_SUPPORTED);
        }
        if node >= SCHEDULER_NODES {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        if irql != 0 {
            return Err(NtStatus::UNSUCCESSFUL);
        }
        if let Some(c) = self.engine(node, physical) {
            c.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    fn engine(&self, node: u32, physical: u32) -> Option<&AtomicU32> {
        self.engines.get(node as usize)?.get(physical as usize)
    }

    // 14192dea0 validates with <=. Execution at 1418c3d44 uses <
    // and resets both indices on equality. The dispatcher retains
    // the 48-byte reply header length even after writing the payload.
    pub(super) fn query(&self, id: u32, b: &mut [u8]) -> Result<usize, NvStatus> {
        if b.len() != 0x54 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let selector = u32::from_le_bytes(b[48..52].try_into().unwrap());
        let mut node = u32::from_le_bytes(b[52..56].try_into().unwrap());
        let mut physical = u32::from_le_bytes(b[56..60].try_into().unwrap());
        if selector == 0 || node > SCHEDULER_NODES || physical > PHYSICAL_COUNT {
            packet::reply(b, -14);
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if selector != u32::MAX && selector != id {
            packet::reply(b, -18);
            return Ok(b.len());
        }
        b[60..64].copy_from_slice(&self.adapter.load(Ordering::Acquire).to_le_bytes());
        b[64..68].copy_from_slice(&self.channel_faults.load(Ordering::Acquire).to_le_bytes());
        b[68..72].copy_from_slice(&10u32.to_le_bytes());
        if node >= SCHEDULER_NODES || physical >= PHYSICAL_COUNT {
            b[52..60].fill(0);
            node = 0;
            physical = 0;
        }
        let count = self.engine(node, physical).map_or(0, |c| {
            // 1418c3d8f reads once then returns the observation of a
            // compare-exchange against zero. It does not drain the slot.
            let observed = c.load(Ordering::Acquire);
            match c.compare_exchange(0, observed, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(v) | Err(v) => v,
            }
        });
        b[72..76].copy_from_slice(&count.to_le_bytes());
        b[76..84].copy_from_slice(&COLLECTION_TICKS.load(Ordering::Acquire).to_le_bytes());
        packet::reply(b, 1);
        Ok(b.len())
    }
}

pub fn begin_diagnostic_collection(ticks: u64) {
    COLLECTION_TICKS.store(ticks, Ordering::Release);
}

/// 140dfaca4..c5 initializes the 1Ch-byte NVCD header only if there is
/// also space for the terminator. The GUID is the wire format identifier
/// at 14113bed8. The length and checksum remain zero until finalization.
pub fn diagnostic_header(capacity: usize) -> Option<[u8; 28]> {
    if capacity < 0x20 {
        return None;
    }
    let mut bytes = [0u8; 28];
    bytes[..4].copy_from_slice(b"NVCD");
    bytes[4..8].copy_from_slice(&0xe3d5_dc6eu32.to_le_bytes());
    bytes[8..10].copy_from_slice(&0xdb7du16.to_le_bytes());
    bytes[10..12].copy_from_slice(&0x4e28u16.to_le_bytes());
    bytes[12..20].copy_from_slice(&0xb09e_f59a_942f_4a24u64.to_be_bytes());
    Some(bytes)
}
