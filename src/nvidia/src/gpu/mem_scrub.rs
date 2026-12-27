//! Async VRAM & ECC Scrubber (`OBJMEMSCRUB`).
//!
//! Implements CE-backed asynchronous zeroing/scrubbing of freed VRAM ranges
//! (`RMDisableAsyncMemScrub`, `RMDisableScrubOnFree`, `RMNoECCFBScrub`) using
//! Volta/Turing+ Copy Engine (`0xc3b5`/`0xc5b5`) 4-byte remap memset methods
//! emitted through the oracle-verified [`crate::gpu::uvm_push::Push::memset_4`] encoder.

use crate::gpu::uvm_push::{ce, Address, Aperture, Push};
use nv_win_abi::NvStatus;

/// Copy Engine (`0xc3b5` / `0xc5b5`) method offsets for hardware VRAM zeroing (memset).
pub const CE_SET_DST_PHYS_MODE: u32 = ce::SET_DST_PHYS_MODE;
pub const CE_OFFSET_OUT_UPPER: u32 = ce::OFFSET_OUT_UPPER;
pub const CE_OFFSET_OUT_LOWER: u32 = ce::OFFSET_OUT_LOWER;
pub const CE_LINE_LENGTH_IN: u32 = ce::LINE_LENGTH_IN;
pub const CE_SET_REMAP_CONST_A: u32 = ce::SET_REMAP_CONST_A;
pub const CE_SET_REMAP_CONST_B: u32 = ce::SET_REMAP_CONST_B;
pub const CE_SET_REMAP_COMPONENTS: u32 = ce::SET_REMAP_COMPONENTS;
pub const CE_LAUNCH_DMA: u32 = ce::LAUNCH_DMA;

/// `LAUNCH_DMA` flags for a physical VRAM memset with sysmembar flush:
/// `NON_PIPELINED | FLUSH_ENABLE | SRC_MEMORY_LAYOUT_PITCH | DST_MEMORY_LAYOUT_PITCH | REMAP_ENABLE | DST_TYPE_PHYSICAL`.
pub const CE_LAUNCH_DMA_MEMSET_FLAGS: u32 = ce::LAUNCH_DMA_DATA_TRANSFER_TYPE_NON_PIPELINED
    | ce::LAUNCH_DMA_FLUSH_ENABLE
    | ce::LAUNCH_DMA_SRC_MEMORY_LAYOUT_PITCH
    | ce::LAUNCH_DMA_DST_MEMORY_LAYOUT_PITCH
    | ce::LAUNCH_DMA_REMAP_ENABLE
    | ce::LAUNCH_DMA_DST_TYPE_PHYSICAL;

/// Upper bound of Copy Engine 49-bit physical addresses (`OFFSET_OUT_UPPER` is 17 bits).
const CE_PHYS_LIMIT: u64 = 1u64 << 49;

/// One pending or completed asynchronous VRAM scrub job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubJob {
    pub phys_base: u64,
    pub size_bytes: u64,
    pub pattern: u32,
    pub seq_id: u64,
}

/// Bounded asynchronous VRAM scrubber queue (zero heap, fixed 32-slot ring).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemScrubber {
    pub enabled: bool,
    pub ecc_scrub_required: bool,
    pub next_seq: u64,
    pub completed_seq: u64,
    pub total_bytes_scrubbed: u64,
    pub jobs: [Option<ScrubJob>; 32],
}

impl Default for MemScrubber {
    fn default() -> Self {
        Self::new()
    }
}

impl MemScrubber {
    pub const fn new() -> Self {
        Self {
            enabled: true,
            ecc_scrub_required: false,
            next_seq: 1,
            completed_seq: 0,
            total_bytes_scrubbed: 0,
            jobs: [None; 32],
        }
    }

    /// Enqueues a freed VRAM range for asynchronous CE scrubbing.
    pub fn enqueue_scrub(
        &mut self,
        phys_base: u64,
        size_bytes: u64,
        pattern: u32,
    ) -> Result<u64, NvStatus> {
        if !self.enabled {
            return Ok(self.completed_seq);
        }
        let Some(end) = phys_base.checked_add(size_bytes) else {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        };
        if size_bytes == 0
            || size_bytes > u64::from(u32::MAX)
            || (phys_base & 0xfff) != 0
            || (size_bytes & 0xfff) != 0
            || phys_base >= CE_PHYS_LIMIT
            || end > CE_PHYS_LIMIT
        {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        }
        for slot in self.jobs.iter_mut() {
            if slot.is_none() {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                *slot = Some(ScrubJob {
                    phys_base,
                    size_bytes,
                    pattern,
                    seq_id: seq,
                });
                return Ok(seq);
            }
        }
        Err(NvStatus(0x1a)) // NV_ERR_INSUFFICIENT_RESOURCES
    }

    /// Encodes the exact Copy Engine (`0xc3b5`/`0xc5b5`) pushbuffer method stream to
    /// zero/fill physical local VRAM `job` into `out` (12 dwords = 48 bytes) by delegating
    /// to the oracle-verified [`Push::memset_4`] encoder.
    pub fn encode_ce_memset_methods(
        job: &ScrubJob,
        out: &mut [u32; 12],
    ) -> Result<usize, NvStatus> {
        if job.size_bytes == 0
            || job.size_bytes > u64::from(u32::MAX)
            || !job.size_bytes.is_multiple_of(4)
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut push = Push::new(&mut out[..], 12, ce::TURING_DMA_COPY_A);
        push.memset_4(
            Address::Physical(Aperture::Vid, job.phys_base),
            job.pattern,
            job.size_bytes,
        )
        .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        Ok(push.dwords() as usize)
    }

    /// Retires all scrub jobs with `seq_id <= completed_seq` after CE semaphore release.
    pub fn complete_through(&mut self, seq_id: u64) -> usize {
        if seq_id > self.completed_seq {
            self.completed_seq = seq_id;
        }
        let mut retired = 0usize;
        for slot in self.jobs.iter_mut() {
            if let Some(job) = *slot {
                if job.seq_id <= self.completed_seq {
                    self.total_bytes_scrubbed =
                        self.total_bytes_scrubbed.saturating_add(job.size_bytes);
                    *slot = None;
                    retired += 1;
                }
            }
        }
        retired
    }

    /// Returns true if a physical range has no pending (unscrubbed) job overlapping it.
    pub fn is_range_clean(&self, phys_base: u64, size_bytes: u64) -> bool {
        let end = phys_base.saturating_add(size_bytes);
        for job in self.jobs.iter().flatten() {
            let jend = job.phys_base.saturating_add(job.size_bytes);
            if phys_base < jend && job.phys_base < end {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::uvm_push;

    #[test]
    fn async_scrubber_enqueues_encodes_and_retires_jobs() {
        let mut scrubber = MemScrubber::new();
        let s1 = scrubber
            .enqueue_scrub(0x1_1000_0000, 0x20_0000, 0xdead_beef)
            .unwrap();
        assert!(!scrubber.is_range_clean(0x1_1000_0000, 0x1000));
        assert!(scrubber.is_range_clean(0x2_0000_0000, 0x1000));

        let job = scrubber.jobs[0].unwrap();
        let mut methods = [0u32; 12];
        let n = MemScrubber::encode_ce_memset_methods(&job, &mut methods).unwrap();
        assert_eq!(n, 12);
        // SET_REMAP_CONST_B + SET_REMAP_COMPONENTS (4-byte components, DST_X = CONST_B)
        assert_eq!(
            methods[0],
            uvm_push::method_inc(uvm_push::SUBCHANNEL_CE, CE_SET_REMAP_CONST_B, 2)
        );
        assert_eq!(methods[1], 0xdead_beef);
        assert_eq!(
            methods[2],
            ce::REMAP_DST_X_CONST_B | ce::REMAP_COMPONENT_SIZE_FOUR
        );
        // SET_DST_PHYS_MODE = LOCAL_FB (0)
        assert_eq!(
            methods[3],
            uvm_push::method_inc(uvm_push::SUBCHANNEL_CE, CE_SET_DST_PHYS_MODE, 1)
        );
        assert_eq!(methods[4], ce::PHYS_MODE_TARGET_LOCAL_FB);
        // OFFSET_OUT_UPPER / OFFSET_OUT_LOWER
        assert_eq!(
            methods[5],
            uvm_push::method_inc(uvm_push::SUBCHANNEL_CE, CE_OFFSET_OUT_UPPER, 2)
        );
        assert_eq!(methods[6], 0x1);
        assert_eq!(methods[7], 0x1000_0000);
        // LINE_LENGTH_IN in 4-byte elements (`0x20_0000 / 4 = 0x8_0000`, never raw byte count)
        assert_eq!(
            methods[8],
            uvm_push::method_inc(uvm_push::SUBCHANNEL_CE, CE_LINE_LENGTH_IN, 1)
        );
        assert_eq!(methods[9], 0x20_0000 / 4);
        // LAUNCH_DMA with DST_TYPE_PHYSICAL | FLUSH_ENABLE | REMAP_ENABLE | PITCH | NON_PIPELINED
        assert_eq!(
            methods[10],
            uvm_push::method_inc(uvm_push::SUBCHANNEL_CE, CE_LAUNCH_DMA, 1)
        );
        assert_eq!(methods[11], CE_LAUNCH_DMA_MEMSET_FLAGS);
        assert_eq!(CE_LAUNCH_DMA_MEMSET_FLAGS, 0x0000_2586);

        assert_eq!(scrubber.complete_through(s1), 1);
        assert!(scrubber.is_range_clean(0x1_1000_0000, 0x1000));
        assert_eq!(scrubber.total_bytes_scrubbed, 0x20_0000);
    }

    #[test]
    fn enqueue_and_encode_reject_out_of_range_or_unaligned_jobs() {
        let mut scrubber = MemScrubber::new();
        assert_eq!(
            scrubber.enqueue_scrub(1u64 << 49, 0x1000, 0),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        let bad_job = ScrubJob {
            phys_base: 0x1000,
            size_bytes: 6,
            pattern: 0,
            seq_id: 1,
        };
        let mut methods = [0u32; 12];
        assert_eq!(
            MemScrubber::encode_ce_memset_methods(&bad_job, &mut methods),
            Err(NvStatus::INVALID_ARGUMENT)
        );
    }
}
