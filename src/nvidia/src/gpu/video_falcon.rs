//! Video & Security Engine Falcon Boot (`NVDEC`, `NVENC0..2`, `SEC2`) + Unrestricted NVENC Session Pool.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/video_falcon.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

pub const FALCON_IRQMCLR: u32 = 0x014;
pub const FALCON_MAILBOX0: u32 = 0x040;
pub const FALCON_IDLESTATE: u32 = 0x04c;
pub const FALCON_CPUCTL: u32 = 0x100;
pub const FALCON_BOOTVEC: u32 = 0x104;
pub const FALCON_DMACTL: u32 = 0x10c;
pub const FALCON_SCTL: u32 = 0x240;

pub const FALCON_CPUCTL_STARTCPU: u32 = 1 << 1;
pub const FALCON_CPUCTL_HALTED: u32 = 1 << 4;
pub const FALCON_SCTL_LSMODE: u32 = 1 << 2;

/// Unrestricted concurrent NVENC sessions (no consumer GeForce 3/5/8 session cap).
pub const NVENC_MAX_CONCURRENT_SESSIONS: u32 = 0xFFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoEngine {
    Nvdec0,
    Nvenc0,
    Nvenc1,
    Nvenc2,
    Sec2,
}

impl VideoEngine {
    pub const ALL: [VideoEngine; 5] = [
        VideoEngine::Nvdec0,
        VideoEngine::Nvenc0,
        VideoEngine::Nvenc1,
        VideoEngine::Nvenc2,
        VideoEngine::Sec2,
    ];

    pub const fn base_for_arch(self, arch_id: u32) -> u32 {
        match (arch_id, self) {
            (0x110..=0x14f, Self::Nvdec0) => 0x0008_4000,
            (0x110..=0x14f, Self::Nvenc0) => 0x001c_8000,
            (0x110..=0x14f, Self::Nvenc1) => 0x001c_c000,
            (0x110..=0x14f, Self::Nvenc2) => 0x001d_0000,
            (0x110..=0x14f, Self::Sec2) => 0x0008_7000,
            (_, Self::Nvdec0) => 0x0084_8000,
            (_, Self::Nvenc0) => 0x001c_8000,
            (_, Self::Nvenc1) => 0x001c_c000,
            (_, Self::Nvenc2) => 0x001d_0000,
            (_, Self::Sec2) => 0x0084_0000,
        }
    }

    pub const fn class_id_for_arch(self, arch_id: u32) -> u32 {
        match (arch_id, self) {
            (_, Self::Sec2) => 0xb6b9,
            (0x110..=0x12f, Self::Nvdec0) => 0xb0b0,
            (0x110..=0x12f, _) => 0xb0b7,
            (0x130, Self::Nvdec0) => 0xc1b0,
            (0x130, _) => 0xc1b7,
            (0x131..=0x13f, Self::Nvdec0) => 0xc2b0,
            (0x131..=0x13f, _) => 0xc2b7,
            (0x140..=0x14f, Self::Nvdec0) => 0xc3b0,
            (0x140..=0x14f, _) => 0xc3b7,
            (0x160..=0x16f, Self::Nvdec0) => 0xc4b0,
            // TU117 (arch 0x16, impl 7): 580.178.04 gpuGetEngClassDescriptorList_TU117 lists
            // NVENC 0xb4b7 (MsencContext), while TU102/TU104/TU106/TU116 list 0xc4b7 (#256).
            (0x167, _) => 0xb4b7,
            (0x160..=0x16f, _) => 0xc4b7,
            (_, Self::Nvdec0) => 0xc6b0,
            (_, _) => 0xc7b7,
        }
    }

    pub const fn runlist_id(self) -> u8 {
        match self {
            Self::Nvdec0 => 1,
            Self::Nvenc0 => 2,
            Self::Nvenc1 => 3,
            Self::Nvenc2 => 4,
            Self::Sec2 => 5,
        }
    }
}

pub fn is_ls_authenticated(io: &impl MmioAccess, engine: VideoEngine, arch_id: u32) -> bool {
    let sctl = io.read32(engine.base_for_arch(arch_id) + FALCON_SCTL);
    sctl != u32::MAX && (sctl & FALCON_SCTL_LSMODE) != 0
}

pub fn start_ls_falcon(
    io: &mut impl MmioAccess,
    engine: VideoEngine,
    arch_id: u32,
    bootvec: u32,
) -> Result<bool, NvStatus> {
    let base = engine.base_for_arch(arch_id);
    io.write32(base + FALCON_IRQMCLR, u32::MAX);
    io.write32(base + FALCON_MAILBOX0, 0);
    let dmactl = io.read32(base + FALCON_DMACTL);
    if dmactl == u32::MAX {
        return Err(NvStatus::INSUFFICIENT_RESOURCES);
    }
    io.write32(base + FALCON_DMACTL, dmactl & !0x1);
    io.write32(base + FALCON_BOOTVEC, bootvec);
    io.write32(base + FALCON_CPUCTL, FALCON_CPUCTL_STARTCPU);
    for _ in 0..256 {
        let cpuctl = io.read32(base + FALCON_CPUCTL);
        if cpuctl != u32::MAX && (cpuctl & FALCON_CPUCTL_HALTED) != 0 {
            return Ok(io.read32(base + FALCON_MAILBOX0) == 0);
        }
        if io.read32(base + FALCON_IDLESTATE) == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Tracks active NVENC encode sessions with zero artificial GeForce session caps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvencSessionTracker {
    pub active_sessions: u32,
    pub total_opened: u64,
}

impl NvencSessionTracker {
    pub const fn new() -> Self {
        Self {
            active_sessions: 0,
            total_opened: 0,
        }
    }

    pub fn open_session(&mut self) -> Result<u32, NvStatus> {
        if self.active_sessions >= NVENC_MAX_CONCURRENT_SESSIONS {
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        self.active_sessions += 1;
        self.total_opened += 1;
        Ok(self.active_sessions)
    }

    pub fn close_session(&mut self) {
        self.active_sessions = self.active_sessions.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvenc_allows_unlimited_concurrent_sessions_beyond_geforce_cap() {
        let mut tracker = NvencSessionTracker::new();
        for i in 1..=32u32 {
            assert_eq!(tracker.open_session(), Ok(i));
        }
        assert_eq!(tracker.active_sessions, 32);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_arch(0x1b0), 0xc7b7);
        assert_eq!(VideoEngine::Nvdec0.class_id_for_arch(0x1b0), 0xc6b0);
    }

    #[test]
    fn tu117_uses_0xb4b7_nvenc_class_while_other_turing_chips_use_0xc4b7() {
        for arch in [0x162u32, 0x164, 0x166, 0x168] {
            assert_eq!(VideoEngine::Nvdec0.class_id_for_arch(arch), 0xc4b0);
            assert_eq!(VideoEngine::Nvenc0.class_id_for_arch(arch), 0xc4b7);
            assert_eq!(VideoEngine::Sec2.class_id_for_arch(arch), 0xb6b9);
        }
        assert_eq!(VideoEngine::Nvdec0.class_id_for_arch(0x167), 0xc4b0);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_arch(0x167), 0xb4b7);
        assert_eq!(VideoEngine::Nvenc1.class_id_for_arch(0x167), 0xb4b7);
        assert_eq!(VideoEngine::Sec2.class_id_for_arch(0x167), 0xb6b9);
    }

    #[test]
    fn start_ls_falcon_ignores_all_ones_cpuctl_until_real_halt() {
        struct CellMmio(core::cell::Cell<u32>);
        impl MmioAccess for CellMmio {
            fn read32(&self, offset: u32) -> u32 {
                let base = VideoEngine::Nvdec0.base_for_arch(0x167);
                if offset == base + FALCON_DMACTL {
                    0
                } else if offset == base + FALCON_CPUCTL {
                    let n = self.0.get();
                    self.0.set(n + 1);
                    if n == 0 {
                        u32::MAX
                    } else {
                        FALCON_CPUCTL_HALTED
                    }
                } else if offset == base + FALCON_IDLESTATE {
                    1
                } else {
                    0
                }
            }
            fn write32(&mut self, _offset: u32, _value: u32) {}
        }
        let mut io = CellMmio(core::cell::Cell::new(0));
        assert_eq!(
            start_ls_falcon(&mut io, VideoEngine::Nvdec0, 0x167, 0),
            Ok(true)
        );
        assert_eq!(io.0.get(), 2, "must not treat 0xffffffff CPUCTL as halted");
    }
}
