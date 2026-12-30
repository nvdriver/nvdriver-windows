//! RM controls that must NEVER be forwarded flat to GSP-RM because their parameter structs
//! embed user-mode pointers (`NvP64`) or require FINN/deprecated v1 translation on CPU-RM.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_pointer_controls.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::gsp_rpc::GspAbiVersion;
use nv_win_abi::wddm::esc_id;

/// Every R620 (`620.x`/`621.x`) exported RM control whose parameter struct holds an `NvP64`
/// (excluding the 3 `ROUTE_TO_PHYSICAL` flat controls): 53 sorted command IDs.
pub const NVP64_CONTROLS_620: [u32; 56] = [
    0x0000_0127, // NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS
    0x0000_0130, // NV0000_CTRL_CMD_SYSTEM_EXECUTE_ACPI_METHOD
    0x0000_013b, // NV0000_CTRL_CMD_SYSTEM_NVPCF_GET_POWER_MODE_INFO
    0x0000_0202, // NV0000_CTRL_CMD_GPU_GET_ID_INFO
    0x0000_0283, // NV0000_CTRL_CMD_IDLE_CHANNELS
    0x0000_0285, // NV0000_CTRL_CMD_PUSH_UCODE_IMAGE
    0x0000_0602, // NV0000_CTRL_CMD_NVD_GET_DUMP
    0x003e_0103, // NV003E_CTRL_CMD_GET_SURFACE_PHYS_PAGES
    0x0041_0110, // NV0041_CTRL_CMD_GET_SURFACE_INFO
    0x0073_0120, // NV0073_CTRL_CMD_SYSTEM_EXECUTE_ACPI_METHOD
    0x0080_0201, // NV0080_CTRL_CMD_GPU_GET_CLASSLIST
    0x0080_1102, // NV0080_CTRL_CMD_GR_GET_CAPS
    0x0080_1104, // NV0080_CTRL_CMD_GR_GET_INFO
    0x0080_1301, // NV0080_CTRL_CMD_FB_GET_CAPS
    0x0080_1401, // NV0080_CTRL_CMD_HOST_GET_CAPS
    0x0080_1701, // NV0080_CTRL_CMD_FIFO_GET_CAPS
    0x0080_170d, // NV0080_CTRL_CMD_FIFO_GET_CHANNELLIST
    0x0080_180f, // NV0080_CTRL_CMD_DMA_UPDATE_PDE_2
    0x00fd_0103, // NV00FD_CTRL_CMD_REGISTER_EVENT
    0x2080_0122, // NV2080_CTRL_CMD_GPU_EXEC_REG_OPS
    0x2080_0123, // NV2080_CTRL_CMD_GPU_GET_ENGINES
    0x2080_0124, // NV2080_CTRL_CMD_GPU_GET_ENGINE_CLASSLIST
    0x2080_016e, // NV2080_CTRL_GPU_GET_NVENC_SW_SESSION_INFO
    0x2080_01e8, // NV2080_CTRL_CMD_GPU_RPC_GSP_TEST
    0x2080_01f2, // NV2080_CTRL_CMD_GSP_CRYPTO_CONTROL
    0x2080_1002, // NV2080_CTRL_CMD_CLK_GET_INFO
    0x2080_1005, // NV2080_CTRL_CMD_CLK_GET_PSTATES2_INFO
    0x2080_1008, // NV2080_CTRL_CMD_CLK_GET_EXTENDED_INFO
    0x2080_110b, // NV2080_CTRL_CMD_FIFO_DISABLE_CHANNELS
    0x2080_1201, // NV2080_CTRL_CMD_GR_GET_INFO
    0x2080_1219, // NV2080_CTRL_CMD_GR_GET_CTX_BUFFER_INFO
    0x2080_1310, // NV2080_CTRL_CMD_FB_GET_BAR1_OFFSET
    0x2080_2204, // NV2080_CTRL_CMD_RC_READ_VIRTUAL_MEM
    0x2080_2402, // NV2080_CTRL_CMD_NVD_GET_DUMP
    0x2080_2a01, // NV2080_CTRL_CMD_CE_GET_CAPS
    0x2080_3124, // NV2080_CTRL_CMD_FLCN_GET_CTX_BUFFER_INFO
    0x402c_0102, // NV402C_CTRL_CMD_I2C_INDEXED
    0x402c_0105, // NV402C_CTRL_CMD_I2C_TRANSACTION
    0x5080_0103, // NV5080_CTRL_CMD_DEFERRED_API_V2
    0x83de_0315, // NV83DE_CTRL_CMD_DEBUG_READ_MEMORY
    0x83de_0316, // NV83DE_CTRL_CMD_DEBUG_WRITE_MEMORY
    0x83de_031a, // NV83DE_CTRL_CMD_READ_SURFACE
    0x83de_031b, // NV83DE_CTRL_CMD_WRITE_SURFACE
    0x83de_0326, // NV83DE_CTRL_CMD_DEBUG_READ_BATCH_MEMORY
    0x83de_0327, // NV83DE_CTRL_CMD_DEBUG_WRITE_BATCH_MEMORY
    0x90f1_0101, // NV90F1_CTRL_CMD_VASPACE_GET_GMMU_FORMAT
    0xa080_0301, // NVA080_CTRL_CMD_VGPU_GET_CONFIG
    0xa083_0103, // NVA083_CTRL_CMD_VIRTUAL_DISPLAY_GET_DEFAULT_EDID
    0xa0bc_0101, // NVA0BC_CTRL_CMD_NVENC_SW_SESSION_UPDATE_INFO
    0xb069_0106, // NVB069_CTRL_CMD_FAULTBUFFER_GET_REGISTER_MAPPINGS
    0xb06f_010c, // NVB06F_CTRL_CMD_GET_ENGINE_CTX_DATA
    0xc365_0106, // NVC365_CTRL_CMD_ACCESS_CNTR_BUFFER_GET_REGISTER_MAPPINGS
    0xc369_0101, // NVC369_CTRL_CMD_MMU_FAULT_BUFFER_REGISTER_NON_REPLAY_BUF
    0xc369_0102, // NVC369_CTRL_CMD_MMU_FAULT_BUFFER_UNREGISTER_NON_REPLAY_BUF
    0xc369_0103, // NVC369_CTRL_CMD_MMU_FAULT_BUFFER_REGISTER_REPLAY_BUF
    0xc369_0104, // NVC369_CTRL_CMD_MMU_FAULT_BUFFER_UNREGISTER_REPLAY_BUF
];

/// Every R580 (`580.x`/`582.x`) exported RM control whose parameter struct holds an `NvP64`:
/// 50 sorted command IDs.
pub const NVP64_CONTROLS_580: [u32; 53] = [
    0x0000_0127,
    0x0000_0130,
    0x0000_0202,
    0x0000_0283,
    0x0000_0285,
    0x0000_0602,
    0x003e_0103,
    0x0041_0110,
    0x0073_0120,
    0x0080_0201,
    0x0080_1102,
    0x0080_1104,
    0x0080_1301,
    0x0080_1401,
    0x0080_1701,
    0x0080_170d,
    0x0080_180f,
    0x00fd_0103,
    0x2080_0122,
    0x2080_0123,
    0x2080_0124,
    0x2080_016e,
    0x2080_01e8,
    0x2080_1002,
    0x2080_1005,
    0x2080_1008,
    0x2080_110b,
    0x2080_1201,
    0x2080_1219,
    0x2080_1310,
    0x2080_2204,
    0x2080_2402,
    0x2080_2a01,
    0x2080_3124,
    0x402c_0102,
    0x402c_0105,
    0x5080_0103,
    0x83de_0315,
    0x83de_0316,
    0x83de_031a,
    0x83de_031b,
    0x83de_0326,
    0x83de_0327,
    0x90f1_0101,
    0xa080_0301,
    0xa0bc_0101,
    0xb069_0106,
    0xb06f_010c,
    0xc365_0106,
    0xc369_0101,
    0xc369_0102,
    0xc369_0103,
    0xc369_0104,
];

/// Controls outside the `NvP64` lists that stock CPU-RM never sends flat to GSP-RM
/// (FINN-serialized or deprecated v1 controls).
pub const POINTER_CONTROLS: [u32; 13] = [
    0x0080_1b01, // NV0080_CTRL_CMD_NVENC_GET_CAPS
    0x2080_0610, // NV2080_CTRL_CMD_I2C_ACCESS
    0x2080_0806, // NV2080_CTRL_CMD_BIOS_GET_NBSI_OBJ
    0x2080_2083, // NV2080_CTRL_PERF_GET_GPUMON_PERFMON_UTIL_SAMPLES_PARAM
    0xb06f_0111, // NVB06F_CTRL_CMD_SAVE_ENGINE_CTX_DATA
    0xb06f_0112, // NVB06F_CTRL_CMD_RESTORE_ENGINE_CTX_DATA
    0x0000_0101, // NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION
    0x0073_136a, // NV0073_CTRL_CMD_DP_SET_MSA_PROPERTIES
    0x0080_1c01, // NV0080_CTRL_CMD_BSP_GET_CAPS
    0x2080_0101, // NV2080_CTRL_CMD_GPU_GET_INFO
    0x2080_0802, // NV2080_CTRL_CMD_BIOS_GET_INFO
    0x2080_1301, // NV2080_CTRL_CMD_FB_GET_INFO
    0x2080_1802, // NV2080_CTRL_CMD_BUS_GET_INFO
];

/// Issue #205. The `0x2080` controls of the 621.47 Windows host-side conversion table
/// (`nvlddmkm.sys`, 50 entries of `{u32 cmd, u32 0, u64 handler}` from `140ed5210`, READ)
/// that are in neither list above: 22 sorted command IDs. Stock gives each a host handler
/// that copies the caller's block in and builds a different, flat control from it
/// (`0x2080E06B` becomes `0x2080E06C` in `140162e00`); none of them goes to the firmware
/// in the form the caller sent.
///
/// A stock NVAPI client was captured sending five of them with user-mode addresses in the
/// block (MEASURED: `0x2080900A`, `0x2080A016`, `0x2080A040`, `0x2080A067`, `0x2080A06A`).
/// The element layouts behind those pointers have not been read, so this driver has no
/// handler for them yet and they end in the local dispatcher (`NOT_SUPPORTED`).
pub const WIN_HOST_CONVERTED_2080: [u32; 22] = [
    0x2080_2002, // NV2080_CTRL_CMD_PERF_GET_LEVEL_INFO (deprecated v1 form)
    0x2080_9002,
    0x2080_900a,
    0x2080_900d,
    0x2080_a003,
    0x2080_a016,
    0x2080_a040,
    0x2080_a041,
    0x2080_a061,
    0x2080_a062,
    0x2080_a065,
    0x2080_a067,
    0x2080_a069,
    0x2080_a06a, // P-states 2.0 query, pointer form
    0x2080_a077,
    0x2080_a083,
    0x2080_a094,
    0x2080_a0a1,
    0x2080_a0a2,
    0x2080_d003, // clock family, pointer form
    0x2080_e06b, // P-states 2.0 set (clock offsets, per-P-state voltage), pointer form
    0x2080_e078,
];

/// The class-0 entries of the same table: 20 sorted command IDs below `0x100`. They have
/// no interface byte, so no flat firmware control exists under these numbers.
pub const WIN_HOST_CONVERTED_LEGACY: [u32; 20] = [
    0x02, 0x03, 0x05, 0x06, 0x0e, 0x0f, 0x10, 0x12, 0x13, 0x14, 0x1b, 0x3e, 0x3f, 0x40, 0x70, 0x71,
    0x76, 0x81, 0x82, 0x83,
];

/// Returns true if `cmd` holds an `NvP64` user pointer or requires CPU-RM handling under `abi`.
pub fn holds_user_pointer(abi: GspAbiVersion, cmd: u32) -> bool {
    let nvp64: &[u32] = match abi {
        GspAbiVersion::R620 => &NVP64_CONTROLS_620,
        GspAbiVersion::R580 => &NVP64_CONTROLS_580,
    };
    nvp64.binary_search(&cmd).is_ok()
        || POINTER_CONTROLS.contains(&cmd)
        || WIN_HOST_CONVERTED_2080.binary_search(&cmd).is_ok()
        || WIN_HOST_CONVERTED_LEGACY.binary_search(&cmd).is_ok()
}

/// Returns true if `cmd` may be forwarded flat to GSP-RM over `NV_RM_RPC_CONTROL`.
pub fn forwards_flat(abi: GspAbiVersion, cmd: u32) -> bool {
    // R620 device VA and DMA controls read the caller's local VA space and
    // per-GPU objects (14040c050, 14040c500). A GSP internal client does not
    // own the caller's handles, even when the wire record contains no pointers.
    // R620 user escapes share the device inventory with compact KMT.
    // The internal kernel attribute provider is never a user GSP request.
    if abi == GspAbiVersion::R620
        && matches!(
            cmd,
            crate::rmapi::controls::cmd::NV0080_CTRL_CMD_DMA_ADV_SCHED_GET_VA_CAPS
                | crate::rmapi::controls::cmd::NV0080_CTRL_CMD_DMA_GET_CAPS
                // 140429320 reads the GPU and platform in host RM.
                | crate::rmapi::controls::cmd::NV0080_CTRL_CMD_GPU_GET_VIRTUALIZATION_MODE
                | crate::rmapi::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2
                // 1404aace0 selects a host UUID provider or cache. Forwarding
                // to the firmware client bypasses both provider and flags.
                | crate::rmapi::controls::cmd::NV2080_CTRL_CMD_GPU_GET_GID_INFO
                | crate::rmapi::engines::ATTR_CMD
                | crate::rmapi::engines::STUBBED_CE_CMD
        )
    {
        return false;
    }
    // Host-RM process/VRAM queries (0x2080_018d / 0x2080_018e): GSP-RM has no host OS PID
    // table and rejects both with NV_ERR_NOT_SUPPORTED on both R580 and R620 (#280).
    if matches!(
        cmd,
        crate::rmapi::pid_info::CMD_GET_PIDS | crate::rmapi::pid_info::CMD_GET_PID_INFO
    ) {
        return false;
    }
    // Stock 621.47 answers these in host RM: the timer queries, and the test-only
    // controls with status 0x7e (issues #216, #243). Measured on GB202.
    if abi == GspAbiVersion::R620 && crate::rmapi::stock_local::keeps_local(cmd) {
        return false;
    }
    // CPU-RM-only controls (no ROUTE_TO_PHYSICAL in stock): keep them on host RM across
    // all Windows dispatch paths (`GspSession::dispatch_escape`, admin RM control, and
    // `escape_forwards_flat`).
    if crate::rmapi::server::gsp_forwarder_keeps_host_side(cmd) {
        return false;
    }
    !holds_user_pointer(abi, cmd)
}

/// The ROUTE_TO_PHYSICAL controls stock forwards flat although they hold an `NvP64` (module doc).
pub const FLAT_NVP64_CONTROLS: [u32; 3] = [0x5080_0101, 0x5080_0104, 0xb06f_010d];

/// Whether a VF guest's control `cmd` may go to GSP-RM as its flat block under `abi`: only when it
/// holds no `NvP64` at all. The PF's flat exceptions are refused too, since stock copies their
/// buffer in first and the VF mediator converts no pointer.
pub fn vf_forwards_flat(abi: GspAbiVersion, cmd: u32) -> bool {
    forwards_flat(abi, cmd) && !FLAT_NVP64_CONTROLS.contains(&cmd)
}

/// Returns true if a Windows `D3DKMTEscape` / `NvAdminDevice` RM control escape may be forwarded
/// flat to GSP-RM under `abi`.
pub fn escape_forwards_flat(abi: GspAbiVersion, escape_id: u32, payload: &[u8]) -> bool {
    match escape_id {
        esc_id::RM_CONTROL | esc_id::RM_CONTROL_INLINE | crate::rmapi::escape::RM_CONTROL
            if payload.len() >= 12 =>
        {
            let cmd = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
            forwards_flat(abi, cmd)
        }
        _ => true,
    }
}

/// Returns true if the GA10x GSP-RM router may forward `cmd` flat without a nested buffer.
///
/// The R620 `NVP64_CONTROLS_620` list is a superset of `NVP64_CONTROLS_580`, so checking R620
/// covers both ABIs while also blocking the six deprecated v1 caps controls when no nested
/// buffer was copied in.
pub fn ga10x_route_forwards_flat(cmd: u32, nested_empty: bool) -> bool {
    nested_empty
        && !matches!(
            cmd,
            0x0080_1102 | 0x0080_1301 | 0x0080_1401 | 0x0080_1701 | 0x0080_1801 | 0x2080_2a01
        )
        && !holds_user_pointer(GspAbiVersion::R620, cmd)
}

#[cfg(test)]
#[path = "gsp_pointer_controls_tests.rs"]
mod upstream_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_control_tables_are_sorted_and_distinguish_r580_vs_r620() {
        assert!(NVP64_CONTROLS_620.windows(2).all(|w| w[0] < w[1]));
        assert!(NVP64_CONTROLS_580.windows(2).all(|w| w[0] < w[1]));

        assert!(!forwards_flat(GspAbiVersion::R620, 0x2080_0170));
        assert!(!forwards_flat(GspAbiVersion::R620, 0x2080_0184));
        // R620-only NvP64 controls:
        assert!(holds_user_pointer(GspAbiVersion::R620, 0x2080_01f2));
        assert!(!holds_user_pointer(GspAbiVersion::R580, 0x2080_01f2));
        // Shared pointer control (NV0000_CTRL_CMD_SYSTEM_GET_P2P_CAPS):
        assert!(!forwards_flat(GspAbiVersion::R620, 0x0000_0127));
        assert!(!forwards_flat(GspAbiVersion::R580, 0x0000_0127));
        assert!(!forwards_flat(GspAbiVersion::R620, 0x2080_2a06));
        // Flat RM control (NV2080_CTRL_CMD_GPU_GET_NAME_STRING):
        assert!(forwards_flat(GspAbiVersion::R620, 0x2080_0110));
        // ROUTE_TO_PHYSICAL flat exception:
        assert!(forwards_flat(GspAbiVersion::R620, 0x5080_0101));
    }

    #[test]
    fn pointer_form_pstate_controls_are_never_forwarded() {
        for abi in [GspAbiVersion::R620, GspAbiVersion::R580] {
            for cmd in [0x2080_a06a, 0x2080_d003, 0x2080_e06b] {
                assert!(holds_user_pointer(abi, cmd), "{cmd:#x}");
                assert!(!forwards_flat(abi, cmd), "{cmd:#x}");
            }
            // The flat control stock builds from the pointer form stays forwardable.
            assert!(forwards_flat(abi, 0x2080_e06c));
        }
    }

    /// The 50 entries of the 621.47 host-side conversion table, in table order.
    const STOCK_TABLE_621: [u32; 50] = [
        0x02,
        0x0e,
        0x06,
        0x03,
        0x05,
        0x10,
        0x0f,
        0x12,
        0x13,
        0x14,
        0x1b,
        0x3e,
        0x70,
        0x71,
        0x40,
        0x3f,
        0x81,
        0x82,
        0x83,
        0x76,
        0x2080_9002,
        0x2080_900a,
        0x2080_a077,
        0x2080_e078,
        0x2080_900d,
        0x2080_a067,
        0x2080_a016,
        0x2080_a062,
        0x2080_a083,
        0x2080_a041,
        0x2080_a069,
        0x2080_a040,
        0x2080_a094,
        0x2080_a061,
        0x2080_a0a1,
        0x2080_a0a2,
        0x2080_a065,
        0x2080_2002,
        0x2080_a003,
        0x2080_d003,
        0x2080_e06b,
        0x2080_a06a,
        0x0000_0101,
        0x2080_0802,
        0x2080_1802,
        0x0080_1c01,
        0x2080_0101,
        0x0073_136a,
        0x0080_1b01,
        0x2080_1301,
    ];

    #[test]
    fn no_entry_of_the_stock_conversion_table_is_forwarded() {
        assert!(WIN_HOST_CONVERTED_2080.windows(2).all(|w| w[0] < w[1]));
        assert!(WIN_HOST_CONVERTED_LEGACY.windows(2).all(|w| w[0] < w[1]));
        for abi in [GspAbiVersion::R620, GspAbiVersion::R580] {
            for cmd in STOCK_TABLE_621 {
                assert!(holds_user_pointer(abi, cmd), "{cmd:#x}");
                assert!(!forwards_flat(abi, cmd), "{cmd:#x}");
            }
        }
        // The table is covered exactly: 8 entries in the older list, 22 + 20 in the new ones.
        let older = STOCK_TABLE_621
            .iter()
            .filter(|c| POINTER_CONTROLS.contains(c))
            .count();
        assert_eq!(older, 8);
        assert_eq!(
            older + WIN_HOST_CONVERTED_2080.len() + WIN_HOST_CONVERTED_LEGACY.len(),
            50
        );
        for cmd in WIN_HOST_CONVERTED_2080
            .iter()
            .chain(&WIN_HOST_CONVERTED_LEGACY)
        {
            assert!(STOCK_TABLE_621.contains(cmd), "{cmd:#x}");
        }
    }

    #[test]
    fn escape_forms_of_a_converted_control_stay_local() {
        for id in [esc_id::RM_CONTROL, esc_id::RM_CONTROL_INLINE] {
            let mut payload = [0u8; 16];
            payload[8..12].copy_from_slice(&0x2080_900a_u32.to_le_bytes());
            assert!(!escape_forwards_flat(GspAbiVersion::R620, id, &payload));
            // Flat neighbours of converted controls are untouched.
            for flat in [
                0x2080_9001_u32,
                0x2080_a060,
                0x2080_a06e,
                0x2080_e06c,
                0x2080_200b,
            ] {
                payload[8..12].copy_from_slice(&flat.to_le_bytes());
                assert!(
                    escape_forwards_flat(GspAbiVersion::R620, id, &payload),
                    "{flat:#x}"
                );
            }
        }
    }
}
