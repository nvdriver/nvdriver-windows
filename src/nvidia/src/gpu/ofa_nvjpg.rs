//! Optical Flow Accelerator (`OFA`) & Hardware JPEG (`NVJPG`) engine state.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/ofa_nvjpg.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

pub const CLASS_AMP_OFA: u32 = 0xc6fa;
pub const CLASS_ADA_OFA: u32 = 0xc7fa;
pub const CLASS_HOPPER_OFA: u32 = 0xc9fa;
pub const CLASS_BLACKWELL_OFA: u32 = 0xcefa;
pub const CLASS_AMP_NVJPG: u32 = 0xc4d1;
pub const CLASS_HOPPER_NVJPG: u32 = 0xc9d1;
pub const CLASS_BLACKWELL_NVJPG: u32 = 0xced1;

/// Returns the RM Optical Flow Accelerator (`OFA`) class ID for `arch_id`, or
/// `None` on pre-Ampere GPUs without OFA.
pub const fn ofa_class_for_arch(arch_id: u32) -> Option<u32> {
    match arch_id {
        0x170..=0x17f => Some(CLASS_AMP_OFA),
        0x190..=0x19f => Some(CLASS_ADA_OFA),
        0x180..=0x18f => Some(CLASS_HOPPER_OFA),
        0x1a0..=0x1cf => Some(CLASS_BLACKWELL_OFA),
        _ => None,
    }
}

/// Returns the RM Hardware JPEG (`NVJPG`) class ID for `arch_id`, or `None`
/// on pre-Ampere GPUs without NVJPG.
pub const fn nvjpg_class_for_arch(arch_id: u32) -> Option<u32> {
    match arch_id {
        0x170..=0x17f => Some(CLASS_AMP_NVJPG),
        0x180..=0x19f => Some(CLASS_HOPPER_NVJPG),
        0x1a0..=0x1cf => Some(CLASS_BLACKWELL_NVJPG),
        _ => None,
    }
}

pub const NV_POFA_FALCON_BASE: u32 = 0x0013_0000;
pub const NV_PNVJPG_FALCON_BASE: u32 = 0x0082_8000;
pub const FALCON_IDLESTATE_OFF: u32 = 0x04c;
pub const FALCON_SCTL_OFF: u32 = 0x240;
pub const FALCON_SCTL_LSMODE: u32 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaAccelState {
    pub ofa_enabled: bool,
    pub ofa_ls_ready: bool,
    pub ofa_active_contexts: u32,
    pub nvjpg_instance_mask: u8,
    pub nvjpg_active_contexts: u32,
}

impl Default for MediaAccelState {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaAccelState {
    pub const fn new() -> Self {
        Self {
            ofa_enabled: true,
            ofa_ls_ready: false,
            ofa_active_contexts: 0,
            nvjpg_instance_mask: 0x0f,
            nvjpg_active_contexts: 0,
        }
    }

    pub fn probe_hw(&mut self, io: &impl MmioAccess) -> Result<(), NvStatus> {
        if !self.ofa_enabled {
            self.ofa_ls_ready = false;
            return Ok(());
        }
        let sctl = io.read32(NV_POFA_FALCON_BASE + FALCON_SCTL_OFF);
        let idle = io.read32(NV_POFA_FALCON_BASE + FALCON_IDLESTATE_OFF);
        if sctl == u32::MAX || idle == u32::MAX {
            self.ofa_ls_ready = false;
            return Err(NvStatus::INSUFFICIENT_RESOURCES);
        }
        self.ofa_ls_ready = (sctl & FALCON_SCTL_LSMODE) != 0 && idle == 0;
        Ok(())
    }

    pub fn construct_ofa_context(&mut self) -> NvStatus {
        if !self.ofa_enabled {
            return NvStatus::NOT_SUPPORTED;
        }
        self.ofa_active_contexts = self.ofa_active_contexts.saturating_add(1);
        NvStatus::OK
    }

    pub fn destruct_ofa_context(&mut self) {
        self.ofa_active_contexts = self.ofa_active_contexts.saturating_sub(1);
    }

    pub fn construct_nvjpg_context(&mut self, instance: u8) -> NvStatus {
        if instance >= 8 || (self.nvjpg_instance_mask & (1u8 << instance)) == 0 {
            return NvStatus::NOT_SUPPORTED;
        }
        self.nvjpg_active_contexts = self.nvjpg_active_contexts.saturating_add(1);
        NvStatus::OK
    }

    pub fn destruct_nvjpg_context(&mut self) {
        self.nvjpg_active_contexts = self.nvjpg_active_contexts.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockMediaMmio;

    impl MmioAccess for MockMediaMmio {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                x if x == NV_POFA_FALCON_BASE + FALCON_SCTL_OFF => FALCON_SCTL_LSMODE,
                x if x == NV_POFA_FALCON_BASE + FALCON_IDLESTATE_OFF => 0,
                _ => 0,
            }
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn probes_ofa_tracks_contexts_and_maps_arch_classes() {
        let regs = MockMediaMmio;
        let mut state = MediaAccelState::new();
        state.probe_hw(&regs).unwrap();
        assert!(state.ofa_ls_ready);
        assert_eq!(state.construct_ofa_context(), NvStatus::OK);
        assert_eq!(state.ofa_active_contexts, 1);
        state.destruct_ofa_context();
        assert_eq!(state.ofa_active_contexts, 0);

        assert_eq!(state.construct_nvjpg_context(0), NvStatus::OK);
        assert_eq!(state.nvjpg_active_contexts, 1);
        state.destruct_nvjpg_context();
        assert_eq!(state.nvjpg_active_contexts, 0);
        assert_eq!(state.construct_nvjpg_context(7), NvStatus::NOT_SUPPORTED);

        state.ofa_enabled = false;
        state.probe_hw(&regs).unwrap();
        assert!(!state.ofa_ls_ready);

        assert_eq!(ofa_class_for_arch(0x160), None);
        assert_eq!(ofa_class_for_arch(0x170), Some(CLASS_AMP_OFA));
        assert_eq!(ofa_class_for_arch(0x190), Some(CLASS_ADA_OFA));
        assert_eq!(ofa_class_for_arch(0x1b0), Some(CLASS_BLACKWELL_OFA));
        assert_eq!(nvjpg_class_for_arch(0x170), Some(CLASS_AMP_NVJPG));
        assert_eq!(nvjpg_class_for_arch(0x1b0), Some(CLASS_BLACKWELL_NVJPG));
    }
}
