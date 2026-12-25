//! Runtime D3 (`RTD3`) & S3/S4 Suspend-Resume VRAM Preservation.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/rtd3_pm.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use nv_win_abi::NvStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuPowerState {
    D0Active,
    D3Hot,
    D3Cold,
    S3Suspended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VramPreservationMode {
    None,
    SelfRefresh,
    EvacuateToSysmem,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedVramExtent {
    pub vram_offset: u64,
    pub sysmem_token: u64,
    pub size_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rtd3PmController {
    pub state: GpuPowerState,
    pub force_d3hot: bool,
    pub vram_threshold_bytes: u64,
    pub preservation_mode: VramPreservationMode,
    pub saved_extents: [Option<SavedVramExtent>; 32],
    pub suspend_count: u32,
}

impl Default for Rtd3PmController {
    fn default() -> Self {
        Self::new()
    }
}

impl Rtd3PmController {
    pub const fn new() -> Self {
        Self {
            state: GpuPowerState::D0Active,
            force_d3hot: false,
            vram_threshold_bytes: 200 * 1024 * 1024,
            preservation_mode: VramPreservationMode::None,
            saved_extents: [None; 32],
            suspend_count: 0,
        }
    }

    /// Initializes a zero-filled `Rtd3PmController` in-place with zero stack allocation.
    #[inline(never)]
    pub fn init_zeroed(&mut self) {
        self.state = GpuPowerState::D0Active;
        self.force_d3hot = false;
        self.vram_threshold_bytes = 200 * 1024 * 1024;
        self.preservation_mode = VramPreservationMode::None;
        self.saved_extents.fill(None);
        self.suspend_count = 0;
    }

    pub fn evaluate_rtd3_entry(
        &mut self,
        used_vram_bytes: u64,
        active_clients: u32,
    ) -> Result<GpuPowerState, NvStatus> {
        if self.state != GpuPowerState::D0Active || active_clients > 0 {
            return Err(NvStatus::STATE_IN_USE);
        }
        if used_vram_bytes > self.vram_threshold_bytes {
            self.preservation_mode = VramPreservationMode::SelfRefresh;
            self.state = GpuPowerState::D3Hot;
        } else {
            self.preservation_mode = VramPreservationMode::EvacuateToSysmem;
            self.state = if self.force_d3hot {
                GpuPowerState::D3Hot
            } else {
                GpuPowerState::D3Cold
            };
        }
        self.suspend_count = self.suspend_count.saturating_add(1);
        Ok(self.state)
    }

    pub fn record_saved_extent(
        &mut self,
        vram_offset: u64,
        sysmem_token: u64,
        size_bytes: u64,
    ) -> NvStatus {
        if size_bytes == 0 || sysmem_token == 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        for slot in self.saved_extents.iter_mut() {
            if slot.is_none() {
                *slot = Some(SavedVramExtent {
                    vram_offset,
                    sysmem_token,
                    size_bytes,
                });
                return NvStatus::OK;
            }
        }
        NvStatus::INSUFFICIENT_RESOURCES
    }

    pub fn enter_s3(&mut self) -> NvStatus {
        if self.state == GpuPowerState::S3Suspended {
            return NvStatus::STATE_IN_USE;
        }
        self.preservation_mode = VramPreservationMode::EvacuateToSysmem;
        self.state = GpuPowerState::S3Suspended;
        self.suspend_count = self.suspend_count.saturating_add(1);
        NvStatus::OK
    }

    pub fn resume_to_d0(&mut self) -> usize {
        self.state = GpuPowerState::D0Active;
        self.preservation_mode = VramPreservationMode::None;
        let mut count = 0usize;
        for slot in self.saved_extents.iter_mut() {
            if slot.is_some() {
                *slot = None;
                count += 1;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtd3_transitions_and_vram_preservation_follow_threshold() {
        let mut pm = Rtd3PmController::new();
        pm.init_zeroed();
        assert_eq!(pm.state, GpuPowerState::D0Active);
        assert_eq!(
            pm.evaluate_rtd3_entry(64 << 20, 1),
            Err(NvStatus::STATE_IN_USE)
        );
        // Below 200 MiB threshold -> D3Cold + EvacuateToSysmem.
        assert_eq!(
            pm.evaluate_rtd3_entry(64 << 20, 0),
            Ok(GpuPowerState::D3Cold)
        );
        assert_eq!(pm.preservation_mode, VramPreservationMode::EvacuateToSysmem);
        assert_eq!(
            pm.record_saved_extent(0x1000, 0xdead, 0x10000),
            NvStatus::OK
        );
        assert_eq!(pm.resume_to_d0(), 1);
        assert_eq!(pm.state, GpuPowerState::D0Active);

        // Above 200 MiB threshold -> D3Hot + SelfRefresh.
        assert_eq!(
            pm.evaluate_rtd3_entry(512 << 20, 0),
            Ok(GpuPowerState::D3Hot)
        );
        assert_eq!(pm.preservation_mode, VramPreservationMode::SelfRefresh);
        assert_eq!(pm.resume_to_d0(), 0);

        // S3 suspend & resume.
        assert_eq!(pm.enter_s3(), NvStatus::OK);
        assert_eq!(pm.state, GpuPowerState::S3Suspended);
        assert_eq!(pm.enter_s3(), NvStatus::STATE_IN_USE);
        assert_eq!(pm.resume_to_d0(), 0);
        assert_eq!(pm.state, GpuPowerState::D0Active);
        assert_eq!(pm.suspend_count, 3);
    }
}
