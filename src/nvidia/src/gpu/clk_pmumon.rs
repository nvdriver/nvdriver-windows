//! `NV2080_CTRL_CMD_CLK_PMUMON_CLK_DOMAINS_GET_SAMPLES` (`0x2080_1037`): live clock samples taken
//! by the PMU, as used by the Linux open kernel modules (open-gpu-kernel-modules 620.85.02
//! `ctrl2080clk.h`).
//!
//! Parameter layout (`NV2080_CTRL_CLK_PMUMON_CLK_DOMAINS_GET_SAMPLES_PARAMS`):
//!
//! ```text
//! +0x00 super (24 B): tailIndex, sequenceId, headIndex, numSamples, resetCount, retrievalMode
//! +0x18 samples[250], 24 B each:
//!         +0x00 u64 timestamp
//!         +0x08 u32 gpcClkFreqKHz
//!         +0x0c u32 dramClkFreqKHz
//!         +0x10 u32 nvdClkFreqKHz
//!         +0x14 u32 activeGpcClkFreqKHz
//! ```
//!
//! With `retrievalMode` = `LATEST_SAMPLE_ONLY` (1) the firmware returns the newest sample(s); the
//! last valid one is at index `numSamples - 1`. A domain the firmware does not sample reads as
//! `0xffff_ffff`. The DRAM value follows the nvidia-smi convention (14 001 000 kHz is reported by
//! nvidia-smi as 14001 MHz on an RTX 5090).

use core::sync::atomic::{AtomicU32, Ordering};

/// Size of the fixed sample-buffer header (`super`).
pub const HEADER_SIZE: usize = 24;
/// Size of one sample.
pub const SAMPLE_SIZE: usize = 24;
/// Number of samples in the parameter structure.
pub const SAMPLE_COUNT: usize = 250;
/// Total parameter size: 6024 bytes.
pub const PARAMS_SIZE: usize = HEADER_SIZE + SAMPLE_SIZE * SAMPLE_COUNT;
/// RM control command.
pub const CMD_GET_SAMPLES: u32 = 0x2080_1037;
/// `retrievalMode` value asking for the latest sample only.
pub const RETRIEVAL_MODE_LATEST: u32 = 1;
/// Value of a clock domain the firmware does not sample.
pub const NOT_SAMPLED: u32 = u32::MAX;

const OFF_NUM_SAMPLES: usize = 12;
const OFF_RETRIEVAL_MODE: usize = 20;

/// One PMU clock sample, all frequencies in kHz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClkSample {
    pub timestamp: u64,
    /// Programmed GPC clock.
    pub gpc_khz: u32,
    /// DRAM clock (nvidia-smi convention).
    pub dram_khz: u32,
    /// Video (NVD) clock.
    pub nvd_khz: u32,
    /// Effective GPC clock while the GPU is active.
    pub active_gpc_khz: u32,
}

impl ClkSample {
    /// Converts a frequency to MHz for logging: `None` when the domain is not sampled.
    pub fn mhz(khz: u32) -> Option<u32> {
        (khz != NOT_SAMPLED).then_some(khz / 1000)
    }
}

/// Prepares `params` (at least [`PARAMS_SIZE`] bytes) as a "latest sample only" request.
/// Returns `false` (and leaves `params` untouched) when the buffer is too small.
pub fn init_latest_request(params: &mut [u8]) -> bool {
    if params.len() < PARAMS_SIZE {
        return false;
    }
    params[..PARAMS_SIZE].fill(0);
    params[OFF_RETRIEVAL_MODE..OFF_RETRIEVAL_MODE + 4]
        .copy_from_slice(&RETRIEVAL_MODE_LATEST.to_le_bytes());
    true
}

/// Returns the newest sample from a completed request, or `None` when the buffer is too small or
/// holds no samples.
pub fn latest_sample(params: &[u8]) -> Option<ClkSample> {
    if params.len() < PARAMS_SIZE {
        return None;
    }
    let n = read_u32(params, OFF_NUM_SAMPLES) as usize;
    if n == 0 {
        return None;
    }
    let base = HEADER_SIZE + SAMPLE_SIZE * (n.min(SAMPLE_COUNT) - 1);
    let mut ts = [0u8; 8];
    ts.copy_from_slice(&params[base..base + 8]);
    Some(ClkSample {
        timestamp: u64::from_le_bytes(ts),
        gpc_khz: read_u32(params, base + 0x08),
        dram_khz: read_u32(params, base + 0x0c),
        nvd_khz: read_u32(params, base + 0x10),
        active_gpc_khz: read_u32(params, base + 0x14),
    })
}

/// Latest clocks published by the kernel driver (see [`publish`]), in kHz; 0 = not known.
///
/// The clocks reported to NVML / nvidia-smi (`KMTQAITYPE_UMDRIVERPRIVATE` +0xa8) are read from here
/// instead of a fixed rated value, so a query never costs a GSP-RM call. There is one set per driver instance (the last adapter that
/// published wins), which is enough for a single NVIDIA GPU.
static LIVE_GR_KHZ: AtomicU32 = AtomicU32::new(0);
static LIVE_MEM_KHZ: AtomicU32 = AtomicU32::new(0);
static LIVE_VIDEO_KHZ: AtomicU32 = AtomicU32::new(0);

/// Graphics, memory and video clock in kHz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportedClocks {
    pub gr_khz: u32,
    pub mem_khz: u32,
    pub video_khz: u32,
}

/// Stores `s` as the latest live clocks. A domain the firmware does not sample (or reports as 0)
/// is cleared, so readers fall back to their rated value for it.
pub fn publish(s: &ClkSample) {
    let v = |khz: u32| if khz == NOT_SAMPLED { 0 } else { khz };
    LIVE_GR_KHZ.store(v(s.gpc_khz), Ordering::Relaxed);
    LIVE_MEM_KHZ.store(v(s.dram_khz), Ordering::Relaxed);
    LIVE_VIDEO_KHZ.store(v(s.nvd_khz), Ordering::Relaxed);
}

/// Returns the clocks to report: the live value per domain when one has been published,
/// otherwise the caller's `rated` value.
pub fn reported(rated: ReportedClocks) -> ReportedClocks {
    let pick = |live: &AtomicU32, rated: u32| match live.load(Ordering::Relaxed) {
        0 => rated,
        v => v,
    };
    ReportedClocks {
        gr_khz: pick(&LIVE_GR_KHZ, rated.gr_khz),
        mem_khz: pick(&LIVE_MEM_KHZ, rated.mem_khz),
        video_khz: pick(&LIVE_VIDEO_KHZ, rated.video_khz),
    }
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    let mut v = [0u8; 4];
    v.copy_from_slice(&b[off..off + 4]);
    u32::from_le_bytes(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_sample(b: &mut [u8], idx: usize, s: ClkSample) {
        let base = HEADER_SIZE + SAMPLE_SIZE * idx;
        b[base..base + 8].copy_from_slice(&s.timestamp.to_le_bytes());
        put_u32(b, base + 0x08, s.gpc_khz);
        put_u32(b, base + 0x0c, s.dram_khz);
        put_u32(b, base + 0x10, s.nvd_khz);
        put_u32(b, base + 0x14, s.active_gpc_khz);
    }

    #[test]
    fn layout_matches_open_kernel_modules() {
        assert_eq!(PARAMS_SIZE, 6024);
    }

    #[test]
    fn init_sets_latest_mode_and_clears_buffer() {
        let mut b = [0xaau8; PARAMS_SIZE];
        assert!(init_latest_request(&mut b));
        assert_eq!(read_u32(&b, OFF_RETRIEVAL_MODE), RETRIEVAL_MODE_LATEST);
        assert_eq!(read_u32(&b, OFF_NUM_SAMPLES), 0);
        assert!(b[HEADER_SIZE..].iter().all(|&x| x == 0));

        let mut short = [0xaau8; PARAMS_SIZE - 1];
        assert!(!init_latest_request(&mut short));
        assert!(short.iter().all(|&x| x == 0xaa));
    }

    #[test]
    fn returns_the_newest_sample() {
        let mut b = [0u8; PARAMS_SIZE];
        let old = ClkSample {
            timestamp: 1,
            gpc_khz: 2_407_000,
            dram_khz: 14_001_000,
            nvd_khz: 2_085_000,
            active_gpc_khz: 2_970_000,
        };
        let new = ClkSample {
            timestamp: 2,
            gpc_khz: 2_940_000,
            dram_khz: 13_801_000,
            nvd_khz: 2_377_000,
            active_gpc_khz: 2_970_000,
        };
        put_sample(&mut b, 0, old);
        put_sample(&mut b, 1, new);
        put_u32(&mut b, OFF_NUM_SAMPLES, 2);
        assert_eq!(latest_sample(&b), Some(new));
    }

    #[test]
    fn clamps_an_out_of_range_sample_count() {
        let mut b = [0u8; PARAMS_SIZE];
        let last = ClkSample {
            timestamp: 9,
            gpc_khz: 1,
            dram_khz: 2,
            nvd_khz: 3,
            active_gpc_khz: 4,
        };
        put_sample(&mut b, SAMPLE_COUNT - 1, last);
        put_u32(&mut b, OFF_NUM_SAMPLES, 10_000);
        assert_eq!(latest_sample(&b), Some(last));
    }

    #[test]
    fn rejects_empty_or_short_buffers() {
        let b = [0u8; PARAMS_SIZE];
        assert_eq!(latest_sample(&b), None);
        let mut short = [0u8; PARAMS_SIZE - 1];
        put_u32(&mut short, OFF_NUM_SAMPLES, 1);
        assert_eq!(latest_sample(&short), None);
    }

    #[test]
    fn unsampled_domains_have_no_mhz_value() {
        assert_eq!(ClkSample::mhz(NOT_SAMPLED), None);
        assert_eq!(ClkSample::mhz(13_801_000), Some(13_801));
    }

    // The only test that touches the global live clocks, so parallel tests do not race on them
    // (it expects nothing to have been published before it runs).
    #[test]
    fn live_clocks_override_rated_values_per_domain() {
        let rated = ReportedClocks {
            gr_khz: 2_407_000,
            mem_khz: 14_001_000,
            video_khz: 1_950_000,
        };
        assert_eq!(reported(rated), rated);
        publish(&ClkSample {
            timestamp: 1,
            gpc_khz: 2_940_000,
            dram_khz: 13_801_000,
            nvd_khz: NOT_SAMPLED,
            active_gpc_khz: 2_970_000,
        });
        assert_eq!(
            reported(rated),
            ReportedClocks {
                gr_khz: 2_940_000,
                mem_khz: 13_801_000,
                video_khz: 1_950_000,
            }
        );
    }
}
