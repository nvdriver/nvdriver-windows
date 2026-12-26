//! MIG (`0xc637` / `0xc638`) & NVSwitch / Fabric / IMEX Multi-Node Manager.
//!
//! Implements Ampere/Hopper/Blackwell Multi-Instance GPU (MIG) GPU Instance (`GI`, `0xc637`)
//! and Compute Instance (`CI`, `0xc638`) 8-slice placement & swizzId allocation, plus
//! NVSwitch / Fabric Manager / IMEX memory export & import handle tracking.

use nv_win_abi::NvStatus;

/// Standard NVIDIA MIG GPU Instance slice profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MigProfile {
    /// 1 slice (1/7 compute, 1/8 memory)
    OneG = 1,
    /// 2 slices (2/7 compute, 2/8 memory)
    TwoG = 2,
    /// 3 slices (3/7 compute, 4/8 memory)
    ThreeG = 3,
    /// 4 slices (4/7 compute, 4/8 memory)
    FourG = 4,
    /// Full GPU (7/7 compute, 8/8 memory)
    SevenG = 7,
}

impl MigProfile {
    pub const fn slice_count(self) -> u8 {
        match self {
            Self::OneG => 1,
            Self::TwoG => 2,
            Self::ThreeG => 4,
            Self::FourG => 4,
            Self::SevenG => 8,
        }
    }

    /// Maximum simultaneous Compute Instances supported by this GPU Instance profile
    /// (one per compute slice: 1/2/3/4/7).
    pub const fn max_compute_instances(self) -> u8 {
        match self {
            Self::OneG => 1,
            Self::TwoG => 2,
            Self::ThreeG => 3,
            Self::FourG => 4,
            Self::SevenG => 7,
        }
    }

    /// Maps `(profile, slice_start)` to the Ampere/Hopper hardware `swizzId` (`0..=13`).
    /// Returns `None` when the hardware layout at `slice_start` lacks the GPCs required by `self`.
    pub const fn swizz_id_for_start(self, start: u8) -> Option<u8> {
        match (self, start) {
            (Self::SevenG, 0) => Some(0),
            (Self::FourG, 0) => Some(1),
            (Self::ThreeG, 0) => Some(1),
            (Self::ThreeG, 4) => Some(2),
            (Self::TwoG, 0) => Some(3),
            (Self::TwoG, 2) => Some(4),
            (Self::TwoG, 4) => Some(5),
            (Self::OneG, 0..=6) => Some(7 + start),
            _ => None,
        }
    }
}

/// Active MIG GPU Instance (`0xc637` `AMPERE_SMC_PARTITION_REF`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigGpuInstance {
    pub swizz_id: u8,
    pub profile: MigProfile,
    pub slice_mask: u8,
    pub active_ci_mask: u8,
}

/// Per-GPU MIG partition table (max 7 simultaneous GPU Instances).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigManager {
    pub mig_enabled: bool,
    pub used_slice_mask: u8,
    pub instances: [Option<MigGpuInstance>; 8],
}

impl Default for MigManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MigManager {
    pub const fn new() -> Self {
        Self {
            mig_enabled: false,
            used_slice_mask: 0,
            instances: [None; 8],
        }
    }

    /// Creates a MIG GPU Instance (`swizzId` + aligned 8-slice placement).
    pub fn create_gpu_instance(&mut self, profile: MigProfile) -> Result<u8, NvStatus> {
        if !self.mig_enabled {
            return Err(NvStatus(0x56)); // NV_ERR_NOT_SUPPORTED
        }
        let width = profile.slice_count();
        let mask_template: u8 = if width >= 8 { 0xff } else { (1u8 << width) - 1 };

        // Find first aligned free slice window with a valid hardware swizzId for `profile`.
        let mut start = 0u8;
        let mut chosen = None;
        while start < 8 {
            if let Some(swizz_id) = profile.swizz_id_for_start(start) {
                let candidate = mask_template.wrapping_shl(start as u32);
                if (self.used_slice_mask & candidate) == 0 {
                    chosen = Some((swizz_id, candidate));
                    break;
                }
            }
            start = start.saturating_add(width);
        }
        let Some((swizz_id, chosen_mask)) = chosen else {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        };

        for entry in self.instances.iter_mut() {
            if entry.is_none() {
                *entry = Some(MigGpuInstance {
                    swizz_id,
                    profile,
                    slice_mask: chosen_mask,
                    active_ci_mask: 0,
                });
                self.used_slice_mask |= chosen_mask;
                return Ok(swizz_id);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Destroys a MIG GPU Instance and frees its slices.
    pub fn destroy_gpu_instance(&mut self, swizz_id: u8) -> NvStatus {
        for entry in self.instances.iter_mut() {
            if let Some(gi) = *entry {
                if gi.swizz_id == swizz_id {
                    if gi.active_ci_mask != 0 {
                        return NvStatus(0x63); // NV_ERR_STATE_IN_USE
                    }
                    self.used_slice_mask &= !gi.slice_mask;
                    *entry = None;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57) // NV_ERR_OBJECT_NOT_FOUND
    }

    /// Creates a Compute Instance (`0xc638`) inside `swizz_id`, enforcing the parent
    /// GPU Instance's compute-slice capacity.
    pub fn create_compute_instance(&mut self, swizz_id: u8, ci_id: u8) -> NvStatus {
        if ci_id >= 8 {
            return NvStatus(0x1f);
        }
        for entry in self.instances.iter_mut() {
            if let Some(gi) = entry.as_mut() {
                if gi.swizz_id == swizz_id {
                    let bit = 1u8 << ci_id;
                    if (gi.active_ci_mask & bit) != 0 {
                        return NvStatus(0x63);
                    }
                    if (gi.active_ci_mask.count_ones() as u8) >= gi.profile.max_compute_instances()
                    {
                        return NvStatus(0x1a); // NV_ERR_INSUFFICIENT_RESOURCES
                    }
                    gi.active_ci_mask |= bit;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }

    /// Destroys a Compute Instance (`0xc638`) inside `swizz_id`.
    pub fn destroy_compute_instance(&mut self, swizz_id: u8, ci_id: u8) -> NvStatus {
        if ci_id >= 8 {
            return NvStatus(0x1f);
        }
        for entry in self.instances.iter_mut() {
            if let Some(gi) = entry.as_mut() {
                if gi.swizz_id == swizz_id {
                    let bit = 1u8 << ci_id;
                    if (gi.active_ci_mask & bit) == 0 {
                        return NvStatus(0x57); // NV_ERR_OBJECT_NOT_FOUND
                    }
                    gi.active_ci_mask &= !bit;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }
}

/// NVSwitch / Fabric Manager / IMEX exported memory descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImexExport {
    pub handle: u64,
    pub node_id: u16,
    pub clique_id: u32,
    pub fabric_addr: u64,
    pub size_bytes: u64,
}

/// Fabric Manager / IMEX multi-node handle table (`NV000F_CTRL_CMD_FABRIC_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FabricImexState {
    pub node_id: u16,
    pub clique_id: u32,
    pub fm_session_active: bool,
    pub exports: [Option<ImexExport>; 16],
}

impl Default for FabricImexState {
    fn default() -> Self {
        Self::new()
    }
}

impl FabricImexState {
    pub const fn new() -> Self {
        Self {
            node_id: 0,
            clique_id: 0,
            fm_session_active: false,
            exports: [None; 16],
        }
    }

    pub fn export_fabric_memory(
        &mut self,
        handle: u64,
        fabric_addr: u64,
        size_bytes: u64,
    ) -> NvStatus {
        if handle == 0 || size_bytes == 0 || fabric_addr.checked_add(size_bytes).is_none() {
            return NvStatus(0x1f);
        }
        if self.lookup_imex_handle(handle).is_some() {
            return NvStatus(0x19); // NV_ERR_INSERT_DUPLICATE_NAME
        }
        for slot in self.exports.iter_mut() {
            if slot.is_none() {
                *slot = Some(ImexExport {
                    handle,
                    node_id: self.node_id,
                    clique_id: self.clique_id,
                    fabric_addr,
                    size_bytes,
                });
                return NvStatus::OK;
            }
        }
        NvStatus(0x1a)
    }

    /// Unexports a previously exported IMEX fabric memory handle and frees its slot.
    pub fn unexport_fabric_memory(&mut self, handle: u64) -> NvStatus {
        for slot in self.exports.iter_mut() {
            if let Some(exp) = *slot {
                if exp.handle == handle {
                    *slot = None;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }

    pub fn lookup_imex_handle(&self, handle: u64) -> Option<ImexExport> {
        for slot in self.exports.iter().flatten() {
            if slot.handle == handle {
                return Some(*slot);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mig_slice_allocation_and_imex_export_work() {
        let mut mig = MigManager::new();
        assert_eq!(
            mig.create_gpu_instance(MigProfile::OneG),
            Err(NvStatus(0x56))
        );
        mig.mig_enabled = true;

        let gi1 = mig.create_gpu_instance(MigProfile::FourG).unwrap();
        assert_eq!(gi1, 1);
        // Second FourG cannot fit in upper half (only 3 GPCs available there); ThreeG gets swizzId 2.
        assert_eq!(
            mig.create_gpu_instance(MigProfile::FourG),
            Err(NvStatus(0x1a))
        );
        let gi2 = mig.create_gpu_instance(MigProfile::ThreeG).unwrap();
        assert_eq!(gi2, 2);
        assert_eq!(mig.used_slice_mask, 0xff);
        assert_eq!(
            mig.create_gpu_instance(MigProfile::OneG),
            Err(NvStatus(0x1a))
        );

        assert_eq!(mig.create_compute_instance(gi1, 0), NvStatus::OK);
        assert_eq!(mig.destroy_gpu_instance(gi1), NvStatus(0x63)); // CI still active
        assert_eq!(mig.destroy_gpu_instance(gi2), NvStatus::OK);
        assert_eq!(mig.used_slice_mask, 0x0f);

        let mut imex = FabricImexState::new();
        imex.node_id = 3;
        imex.clique_id = 0x100;
        imex.fm_session_active = true;
        assert_eq!(
            imex.export_fabric_memory(0xdead_beef, 0x2000_0000_0000, 1 << 30),
            NvStatus::OK
        );
        let found = imex.lookup_imex_handle(0xdead_beef).unwrap();
        assert_eq!(found.node_id, 3);
        assert_eq!(found.size_bytes, 1 << 30);

        // Destroying CI unlocks GI teardown; IMEX rejects duplicates & supports unexport.
        assert_eq!(mig.destroy_compute_instance(gi1, 0), NvStatus::OK);
        assert_eq!(mig.destroy_compute_instance(gi1, 0), NvStatus(0x57));
        assert_eq!(mig.destroy_gpu_instance(gi1), NvStatus::OK);
        assert_eq!(mig.used_slice_mask, 0);

        // Fresh manager: SevenG gets swizzId 0, OneG gets 7..=13, TwoG gets 3..=5.
        let full = mig.create_gpu_instance(MigProfile::SevenG).unwrap();
        assert_eq!(full, 0);
        assert_eq!(mig.destroy_gpu_instance(full), NvStatus::OK);
        let one0 = mig.create_gpu_instance(MigProfile::OneG).unwrap();
        let one1 = mig.create_gpu_instance(MigProfile::OneG).unwrap();
        assert_eq!((one0, one1), (7, 8));
        // OneG has 1 compute slice: first CI succeeds, second is rejected until first is destroyed.
        assert_eq!(mig.create_compute_instance(one0, 0), NvStatus::OK);
        assert_eq!(mig.create_compute_instance(one0, 1), NvStatus(0x1a));
        assert_eq!(mig.destroy_compute_instance(one0, 0), NvStatus::OK);
        assert_eq!(mig.create_compute_instance(one0, 1), NvStatus::OK);
        assert_eq!(mig.destroy_compute_instance(one0, 1), NvStatus::OK);

        let two = mig.create_gpu_instance(MigProfile::TwoG).unwrap();
        assert_eq!(two, 4); // slices 0..1 occupied, next aligned 2g window is slices 2..3 -> swizzId 4
                            // TwoG has 2 compute slices: accepts 2 CIs, rejects a 3rd.
        assert_eq!(mig.create_compute_instance(two, 0), NvStatus::OK);
        assert_eq!(mig.create_compute_instance(two, 1), NvStatus::OK);
        assert_eq!(mig.create_compute_instance(two, 2), NvStatus(0x1a));

        assert_eq!(
            imex.export_fabric_memory(0xdead_beef, 0x2000_0000_0000, 1 << 30),
            NvStatus(0x19)
        );
        assert_eq!(
            imex.export_fabric_memory(0x1234, u64::MAX - 4, 16),
            NvStatus(0x1f)
        );
        assert_eq!(imex.unexport_fabric_memory(0xdead_beef), NvStatus::OK);
        assert!(imex.lookup_imex_handle(0xdead_beef).is_none());
    }
}
