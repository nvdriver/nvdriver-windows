//! GV100 PERF VFE_LOAD request encoding.

/// `RM_PMU_UNIT_PERF` (`0x13`, stock 580.178.04 `_nv050799rm` and `pmu_events`).
pub const UNIT_PERF: u8 = 0x13;
/// `RM_PMU_RPC_ID_PERF_VFE_LOAD` (`0x02`, stock 580.178.04 `_nv050799rm`).
pub const FUNC_VFE_LOAD: u8 = 0x02;
/// `RM_PMU_BOARDOBJGRP_CLASS_ID_PERF_VFE_VAR` (`0x19`, matches `gv100_pmu_tables::GROUPS[2]`).
pub const CLASS_VFE_VAR: u8 = 0x19;
/// `RM_PMU_BOARDOBJGRP_CLASS_ID_PERF_VFE_EQU` (`0x1a`, matches `gv100_pmu_tables::GROUPS[3]`).
pub const CLASS_VFE_EQU: u8 = 0x1a;

/// Encodes the 20-byte GV100 PERF VFE load or unload request. Stock 580.178.04
/// `_nv050799rm` submits unit 0x13, function 0x02 with `bLoad` at byte 0x10.
/// The FBQ transport supplies its own status preset.
pub const fn build_gv100_vfe_load_rpc(load: bool) -> [u8; 0x14] {
    let mut rpc = [0; 0x14];
    rpc[1] = UNIT_PERF;
    rpc[2] = FUNC_VFE_LOAD;
    rpc[0x10] = load as u8;
    rpc
}

/// Match the startup LOAD before the transport fills in its header.
pub fn is_gv100_vfe_load(request: &[u8]) -> bool {
    crate::le::idx::eq(request, &build_gv100_vfe_load_rpc(true))
}

#[cfg(test)]
mod tests {
    use super::{build_gv100_vfe_load_rpc, is_gv100_vfe_load};

    #[test]
    fn gv100_vfe_load_and_unload_match_stock_request_bytes() {
        // RM pre-submit header and the two archived GV100 payloads.
        assert_eq!(
            build_gv100_vfe_load_rpc(true),
            [0, 0x13, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
        );
        assert_eq!(
            build_gv100_vfe_load_rpc(false),
            [0, 0x13, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn is_gv100_vfe_load_matches_only_startup_load_bytes() {
        let mut req = build_gv100_vfe_load_rpc(true);
        assert!(is_gv100_vfe_load(&req));
        assert!(!is_gv100_vfe_load(&build_gv100_vfe_load_rpc(false)));
        assert!(!is_gv100_vfe_load(&req[..req.len() - 1]));
        req[0] = 1;
        assert!(!is_gv100_vfe_load(&req));
    }
}
