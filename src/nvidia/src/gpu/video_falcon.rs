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

    /// Architecture- and implementation-parameterized RM class ID across
    /// Maxwell (`0xb0b0`/`0xb0b7`), Pascal (`0xc1b0`/`0xc2b0`), Volta
    /// (`0xc3b0`/`0xc3b7`), Turing (`0xc4b0`/`0xc4b7`, TU117 `0xb4b7`),
    /// Ampere (`0xc6b0`/`0xc7b7`), Ada/Hopper (`0xc9b0`/`0xc9b7`), and
    /// Blackwell (`0xceb0`/`0xceb7`, GB20x `0xd1b0`/`0xd1b7`).
    pub const fn class_id_for_chip(self, arch_id: u32, implementation: u32) -> u32 {
        match (arch_id, implementation, self) {
            (_, _, Self::Sec2) => 0xb6b9,
            (0x110..=0x12f, _, Self::Nvdec0) => 0xb0b0,
            (0x110..=0x12f, _, _) => 0xb0b7,
            (0x130, _, Self::Nvdec0) => 0xc1b0,
            (0x130, _, _) => 0xc1b7,
            (0x131..=0x13f, _, Self::Nvdec0) => 0xc2b0,
            (0x131..=0x13f, _, _) => 0xc2b7,
            (0x140..=0x14f, _, Self::Nvdec0) => 0xc3b0,
            (0x140..=0x14f, _, _) => 0xc3b7,
            (0x160..=0x16f, 7, Self::Nvdec0) => 0xc4b0,
            (0x160..=0x16f, 7, _) => 0xb4b7,
            (0x160..=0x16f, _, Self::Nvdec0) => 0xc4b0,
            (0x160..=0x16f, _, _) => 0xc4b7,
            (0x170..=0x17f, _, Self::Nvdec0) => 0xc6b0,
            (0x170..=0x17f, _, _) => 0xc7b7,
            (0x180..=0x19f, _, Self::Nvdec0) => 0xc9b0,
            (0x180..=0x19f, _, _) => 0xc9b7,
            (0x1b0..=0x1bf, 2..=7, Self::Nvdec0) => 0xd1b0,
            (0x1b0..=0x1bf, 2..=7, _) => 0xd1b7,
            (0x1a0..=0x1cf, _, Self::Nvdec0) => 0xceb0,
            (0x1a0..=0x1cf, _, _) => 0xceb7,
            (_, _, Self::Nvdec0) => 0xc6b0,
            (_, _, _) => 0xc7b7,
        }
    }

    pub const fn class_id_for_arch(self, arch_id: u32) -> u32 {
        self.class_id_for_chip(arch_id, 0)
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

    /// Bit index in [`VideoBootReport::ready_mask`].
    pub const fn bit(self) -> u32 {
        1u32 << (self.runlist_id() as u32)
    }
}

/// Summary of runtime Light-Secure (LS) video/security Falcon bring-up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoBootReport {
    pub ls_authenticated_mask: u32,
    pub started_mask: u32,
    pub ready_mask: u32,
}

impl VideoBootReport {
    pub const fn empty() -> Self {
        Self {
            ls_authenticated_mask: 0,
            started_mask: 0,
            ready_mask: 0,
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
        if (cpuctl & FALCON_CPUCTL_HALTED) != 0 {
            return Ok(io.read32(base + FALCON_MAILBOX0) == 0);
        }
        if io.read32(base + FALCON_IDLESTATE) == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Boots selected ACR-authenticated video/security Falcons (`present` bitmask
/// of [`VideoEngine::bit`]) using BAR0 bases for `arch_id`.
pub fn boot_selected_video_engines_for_arch(
    io: &mut impl MmioAccess,
    arch_id: u32,
    present: u32,
) -> Result<VideoBootReport, NvStatus> {
    let mut report = VideoBootReport::empty();
    for engine in VideoEngine::ALL {
        if present & engine.bit() != 0 && is_ls_authenticated(io, engine, arch_id) {
            report.ls_authenticated_mask |= engine.bit();
            let ready = start_ls_falcon(io, engine, arch_id, 0)?;
            report.started_mask |= engine.bit();
            if ready {
                report.ready_mask |= engine.bit();
            }
        }
    }
    Ok(report)
}

/// Boots all ACR-authenticated video/security Falcons (`NVDEC0`, `NVENC0..2`, `SEC2`).
pub fn boot_video_engines_for_arch(
    io: &mut impl MmioAccess,
    arch_id: u32,
) -> Result<VideoBootReport, NvStatus> {
    boot_selected_video_engines_for_arch(io, arch_id, u32::MAX)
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

    struct MockVideoMmio {
        arch_id: u32,
        sctl_mask: u32,
        halted_mask: u32,
        mailbox_err_mask: u32,
        started: u32,
    }

    impl MmioAccess for MockVideoMmio {
        fn read32(&self, offset: u32) -> u32 {
            for eng in VideoEngine::ALL {
                let base = eng.base_for_arch(self.arch_id);
                if offset == base + FALCON_SCTL {
                    return if (self.sctl_mask & eng.bit()) != 0 {
                        FALCON_SCTL_LSMODE
                    } else {
                        0
                    };
                }
                if offset == base + FALCON_CPUCTL {
                    return if (self.halted_mask & eng.bit()) != 0 {
                        FALCON_CPUCTL_HALTED
                    } else {
                        0
                    };
                }
                if offset == base + FALCON_MAILBOX0 {
                    return if (self.mailbox_err_mask & eng.bit()) != 0 {
                        0xbad0_0001
                    } else {
                        0
                    };
                }
                if offset == base + FALCON_DMACTL {
                    return 1;
                }
                if offset == base + FALCON_IDLESTATE {
                    return 0;
                }
            }
            0
        }

        fn write32(&mut self, offset: u32, value: u32) {
            for eng in VideoEngine::ALL {
                if offset == eng.base_for_arch(self.arch_id) + FALCON_CPUCTL
                    && value == FALCON_CPUCTL_STARTCPU
                {
                    self.started |= eng.bit();
                }
            }
        }
    }

    #[test]
    fn nvenc_allows_unlimited_concurrent_sessions_and_maps_chip_classes() {
        let mut tracker = NvencSessionTracker::new();
        for i in 1..=32u32 {
            assert_eq!(tracker.open_session(), Ok(i));
        }
        assert_eq!(tracker.active_sessions, 32);
        // Turing TU117 special NVENC class vs TU10x
        assert_eq!(VideoEngine::Nvenc0.class_id_for_chip(0x160, 7), 0xb4b7);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_chip(0x160, 4), 0xc4b7);
        // Ampere GA10x, Ada AD10x, Blackwell GB20x
        assert_eq!(VideoEngine::Nvdec0.class_id_for_chip(0x170, 4), 0xc6b0);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_chip(0x170, 4), 0xc7b7);
        assert_eq!(VideoEngine::Nvdec0.class_id_for_chip(0x190, 2), 0xc9b0);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_chip(0x190, 2), 0xc9b7);
        assert_eq!(VideoEngine::Nvdec0.class_id_for_chip(0x1b0, 2), 0xd1b0);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_chip(0x1b0, 2), 0xd1b7);
        assert_eq!(VideoEngine::Nvdec0.class_id_for_arch(0x1b0), 0xceb0);
        assert_eq!(VideoEngine::Nvenc0.class_id_for_arch(0x1b0), 0xceb7);
    }

    #[test]
    fn boots_authenticated_video_falcons_and_checks_halted_mailbox() {
        let mut regs = MockVideoMmio {
            arch_id: 0x170,
            sctl_mask: VideoEngine::Nvdec0.bit() | VideoEngine::Sec2.bit(),
            halted_mask: VideoEngine::Nvdec0.bit() | VideoEngine::Sec2.bit(),
            mailbox_err_mask: VideoEngine::Nvdec0.bit(),
            started: 0,
        };
        let report = boot_video_engines_for_arch(&mut regs, 0x170).unwrap();
        assert_eq!(
            report.ls_authenticated_mask,
            VideoEngine::Nvdec0.bit() | VideoEngine::Sec2.bit()
        );
        assert_eq!(report.started_mask, report.ls_authenticated_mask);
        assert_eq!(report.ready_mask, VideoEngine::Sec2.bit());
    }
}
