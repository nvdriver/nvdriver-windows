//! Controls that stock 621.47 answers in host RM and this driver used to forward to the
//! firmware or refuse. Every reply here was measured on an RTX 5090 (GB202) by sending the
//! same request to stock and to this driver.

use nv_win_abi::NvStatus;

/// `NV2080_CTRL_CMD_TIMER_SCHEDULE`. Stock schedules a host timer; no client in the
/// capture sends it. Kept away from the firmware; its stock reply is not measured.
pub const TIMER_SCHEDULE: u32 = 0x2080_0401;
/// `NV2080_CTRL_CMD_TIMER_GET_TIME`: one `u64`, nanoseconds since 1970 on stock. Sent by
/// the OpenGL user-mode driver. The firmware answers in another time base.
pub const TIMER_GET_TIME: u32 = 0x2080_0403;
/// `NV0000_CTRL_CMD_GPUACCT_GET_ACCOUNTING_STATE`, 12 bytes: GPU id, a second handle,
/// state. Stock: OK with state 1.
pub const ACCT_GET_STATE: u32 = 0x0000_0b02;
/// `NV0000_CTRL_CMD_GPUACCT_GET_PROC_ACCOUNTING_INFO`, 0x30 bytes. Stock with no
/// accounted process: 0x57, parameters untouched.
pub const ACCT_GET_PROC_INFO: u32 = 0x0000_0b03;
/// `NV0000_CTRL_CMD_GPUACCT_GET_ACCOUNTING_PIDS`, 0x3e8c bytes. Stock with nothing
/// accounted: OK, parameters unchanged (count stays 0).
pub const ACCT_GET_PIDS: u32 = 0x0000_0b04;

/// `NV0000_CTRL_CMD_SYSTEM_GET_RM_INSTANCE_ID`, one `u64`: the system time at which RM was
/// loaded, in microseconds since 1970 (`seconds * 1000000 + microseconds`). MEASURED on
/// 621.47: `0x0006_6373_eb0e_934a` on 2026-12-25. Sent by NVAPI and NGX clients (#210).
pub const RM_INSTANCE_ID: u32 = 0x0000_0139;
/// `NV2080_CTRL_CMD_GPU_GET_RECOVERY_ACTION`, one `u32`. Host RM derives the action from
/// the recovery events of the firmware (READ, 620 source); the firmware replies OK without
/// writing. MEASURED on 621.47 with a healthy GPU: OK, action 0 (none) (#208).
pub const GPU_RECOVERY_ACTION: u32 = 0x2080_01b2;
/// `NV2080_CTRL_CMD_GPU_GET_NVENC_SW_SESSION_INFO`, 16 bytes: entry count, padding, user
/// pointer. MEASURED on 621.47 with no software encoder session: OK, count 0 (#280).
pub const NVENC_SW_SESSION_INFO: u32 = 0x2080_016e;
/// `NV2080_CTRL_GPU_NVENC_SW_SESSION_INFO` entry size (32 bytes) and stock 1 MiB user-copy
/// cap (`_nv026822rm` / `_nv054260rm`, `0x10_0000 / 32 = 0x8000` entries).
pub const NVENC_SW_SESSION_ENTRY_BYTES: u32 = 32;
pub const NVENC_SW_SESSION_MAX_ENTRIES: u32 = (1 << 20) / NVENC_SW_SESSION_ENTRY_BYTES;

/// Stock user-mode embedded-list check (`_nv026822rm` / `_nv054260rm`): rejects a count without
/// a buffer, a buffer without a count, or more than 1 MiB of 32-byte entries.
pub const fn nvenc_session_list_refused(count: u32, list_ptr: u64) -> bool {
    (count == 0) != (list_ptr == 0) || count > NVENC_SW_SESSION_MAX_ENTRIES
}
/// `NV2080_CTRL_CMD_GPU_GET_GPU_FABRIC_PROBE_INFO`, 0x140 bytes on R620. A host control
/// (READ, 620 source: no route to the firmware). MEASURED on 621.47: OK, all zero (probe
/// state "unsupported") (#280). The firmware refuses it with `0x56`.
pub const FABRIC_PROBE_INFO: u32 = 0x2080_01a3;
pub const FABRIC_PROBE_INFO_SIZE: usize = 0x140;
/// `NV2080_CTRL_CMD_NVLINK_GET_NVLINK_CAPS`, 0x40 bytes on R620. MEASURED on GB202 with
/// 621.47 (`nvidia-smi nvlink -s` and `-c`): OK, all zero. The firmware refuses it with
/// `0x56`. Answered here for GB202 only; other chips keep their path (#280, #233).
pub const NVLINK_CAPS: u32 = 0x2080_3001;
pub const NVLINK_CAPS_SIZE_620: usize = 0x40;
/// `NV2080_CTRL_CMD_NVLINK_GET_LOCAL_DEVICE_INFO` (`0x2080_3088`, 56 B = `0x38` B).
/// Host-RM control (`flags = 0x8`, never routed to GSP-RM; `kernel_nvlinkapi.c:475-520`):
/// fills `localDeviceInfo` with PCI BDF, `pciDeviceId`, `deviceType = GPU (2)`,
/// `deviceIdFlags = PCI (1)` when `pciDeviceId != 0`, and `fabricRecoveryStatusMask = 0`,
/// then returns `NV_ERR_NOT_SUPPORTED` (`0x56`) when `pKernelNvlink == NULL`.
/// MEASURED on GB202 with 621.47 (`#297`): returns `0x56` with the reply populated.
pub const NVLINK_LOCAL_DEVICE_INFO: u32 = 0x2080_3088;
pub const NVLINK_LOCAL_DEVICE_INFO_SIZE: usize = 0x38;
pub const NVLINK_DEVICE_ID_FLAGS_PCI: u32 = 1;
pub const NVLINK_DEVICE_TYPE_GPU: u64 = 2;
/// Licence query of class `0x2081`, 0x560 bytes. MEASURED on 621.47 with an all-zero
/// request: OK, all zero. Sent by NVML on every start (44 times in the capture) (#280).
pub const LICENSE_QUERY: u32 = 0x2081_0108;
pub const LICENSE_QUERY_SIZE: usize = 0x560;
/// `NVA0BC_CTRL_CMD_NVENC_SW_SESSION_UPDATE_INFO_V2`, the inline form of `0xa0bc0101`.
/// READ (620 source): both refuse a timestamp buffer size (`+0x10`) above 60 with an
/// invalid-argument status and otherwise only update session statistics (#263).
pub const NVENC_SW_SESSION_UPDATE_INFO: u32 = 0xa0bc_0101;
pub const NVENC_SW_SESSION_UPDATE_INFO_V2: u32 = 0xa0bc_0102;
pub const NVENC_MAX_BUFFER_ENTRIES: u32 = 60;
/// `NV_CONF_COMPUTE_CTRL_CMD_SYSTEM_GET_CAPABILITIES` (`0xcb33_0101`, 6 B:
/// `cpuCapability`, `gpusCapability`, `environment`, `ccFeature`, `devToolsMode`, `multiGpuMode`).
/// READ (620 `conf_compute_api.c:228-323`, host RM, `flags = 0x08`) & MEASURED on GB202 621.47
/// (`#297`): OK, `[0x00, 0x02, 0x00, 0x00, 0x00, 0x00]` (`gpusCapability = HCC` on Hopper+).
pub const CONF_COMPUTE_GET_CAPS: u32 = 0xcb33_0101;
pub const CONF_COMPUTE_GET_CAPS_SIZE: usize = 6;
pub const CONF_COMPUTE_GPUS_CAPABILITY_HCC: u8 = 2;
/// `NV_CONF_COMPUTE_CTRL_CMD_SYSTEM_GET_GPUS_STATE` (`0xcb33_0104`, 1 B: `bAcceptClientRequest`).
/// READ (620 `conf_compute_api.c:326-340`, `gpu_mgr.c:171`, host RM, `flags = 0x08`) & MEASURED
/// on GB202 621.47 (`#297`): OK, `bAcceptClientRequest = 0` when CC devtools mode is disabled.
pub const CONF_COMPUTE_GET_GPUS_STATE: u32 = 0xcb33_0104;
pub const CONF_COMPUTE_GET_GPUS_STATE_SIZE: usize = 1;
/// `NV208F_CTRL_CMD_GPU_VERIFY_INFOROM` (`0x208f_1105`, 8 B: `+0x00 result`, `+0x04 checksum`).
/// MEASURED on GB202 with 621.47 (`#297`): OK, `result = 2` (`VALID`), `checksum = 0`.
/// Answered locally for GB202 only; other chips keep their path.
pub const DIAG_GPU_VERIFY_INFOROM: u32 = 0x208f_1105;
pub const DIAG_GPU_VERIFY_INFOROM_SIZE: usize = 8;
pub const INFOROM_VERIFICATION_RESULT_VALID: u32 = 2;
/// `NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2`, 1432 bytes: instruction count at `+20`,
/// 32 instructions of 44 bytes from `+24`, each with its `executed` word at `+4`.
/// READ (620 source): host RM clears every `executed` word before the request goes to
/// the firmware, which skips an instruction that arrives marked. NVML reuses the buffer
/// of its previous call (#244).
pub const THERMAL_SYSTEM_EXECUTE_V2: u32 = 0x2080_0513;
pub const THERMAL_SYSTEM_EXECUTE_V2_SIZE: usize = 1432;

/// Status of a parameter block of the wrong size.
const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);

/// Status of a control that is compiled for test builds only.
pub const TEST_ONLY_STATUS: NvStatus = NvStatus(0x7e);

/// The controls whose 621.47 table entry carries the test-only flag (`0x100000`). Stock
/// answers `0x7e` before any handler runs. Sorted. 27 entries from a scan of every
/// control table of the image; the ten ids of the 580.178.04 tables are all among them.
pub const TEST_ONLY: [u32; 27] = [
    0x0080_1801,
    0x0100_010b,
    0x0100_010c,
    0x0100_010d,
    0x2080_01a9,
    0x2080_01aa,
    0x2080_01ac,
    0x2080_01ad,
    0x2080_01e8,
    0x2080_01e9,
    0x2080_01ef,
    0x2080_01f2,
    0x2080_030d,
    0x2080_030e,
    0x2080_0b15,
    0x2080_123e,
    0x2080_1353,
    0x2080_183d,
    0x2080_183e,
    0x2080_183f,
    0x2080_1840,
    0x2080_1841,
    0x2080_2217,
    0x2080_3605,
    0x2080_3606,
    0x2082_0003,
    0x208f_1206,
];

pub fn is_test_only(cmd: u32) -> bool {
    TEST_ONLY.binary_search(&cmd).is_ok()
}

/// True for a control that host RM answers and that must not reach the firmware.
pub fn keeps_local(cmd: u32) -> bool {
    matches!(
        cmd,
        TIMER_SCHEDULE
            | TIMER_GET_TIME
            | GPU_RECOVERY_ACTION
            | FABRIC_PROBE_INFO
            | NVLINK_LOCAL_DEVICE_INFO
            | CONF_COMPUTE_GET_CAPS
            | CONF_COMPUTE_GET_GPUS_STATE
            | super::pid_info::CMD_GET_PIDS
            | super::pid_info::CMD_GET_PID_INFO
    ) || is_test_only(cmd)
}

/// True for a control that host RM answers on this chip only. `gb202` is the chip the
/// reply was measured on; the forwarding rule of every other chip is unchanged.
pub fn keeps_local_on(cmd: u32, gb202: bool) -> bool {
    gb202 && matches!(cmd, NVLINK_CAPS | DIAG_GPU_VERIFY_INFOROM)
}

/// [`keeps_local_on`] for a probed adapter (`None` is the offline default, a GB202).
pub fn keeps_local_for(identity: Option<crate::gpu::ProbedIdentity>, cmd: u32) -> bool {
    keeps_local_on(cmd, super::capabilities::gb202(identity))
}

/// What host RM does to a request before it is sent to the firmware.
pub fn prepare_forward(cmd: u32, params: &mut [u8]) {
    if cmd == THERMAL_SYSTEM_EXECUTE_V2 && params.len() == THERMAL_SYSTEM_EXECUTE_V2_SIZE {
        let count = u32::from_le_bytes(params[20..24].try_into().unwrap()).min(32) as usize;
        for i in 0..count {
            let executed = 24 + 44 * i + 4;
            params[executed..executed + 4].fill(0);
        }
    }
}

/// What the host knows when it answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Host {
    /// System time in nanoseconds since 1970.
    pub now_unix_ns: Option<u64>,
    /// System time at which the RM server was set up, in microseconds since 1970.
    pub load_unix_us: Option<u64>,
    /// The adapter is the chip the chip-specific replies were measured on.
    pub gb202: bool,
    /// True when the GPU architecture supports Hopper Confidential Compute (`Hopper` and later).
    pub hcc_capable: bool,
    /// Current `NV2080_CTRL_GPU_RECOVERY_ACTION_*` derived from firmware `RECOVERY_ACTION` events.
    pub recovery_action: u32,
    /// PCI domain (segment) number for host-RM local device queries (`0x2080_3088`).
    pub pci_domain: u32,
    /// PCI bus number (`0..=255`).
    pub pci_bus: u16,
    /// PCI device (slot) number (`0..=31`).
    pub pci_device: u16,
    /// PCI config dword 0 (`(device_id << 16) | vendor_id`), or `0` when unknown.
    pub pci_device_id: u32,
    /// True when the control was issued by a user RM client (`h_client != 0`), enabling stock
    /// parameter-copy embedded-list validation (`_nv026822rm` / `_nv054260rm`).
    pub user_caller: bool,
    /// True when any live `NVA0BC_NVENC_SW_SESSION` (`0xa0bc`) object is allocated on this GPU.
    pub has_active_nvenc_session: bool,
}

/// 100 ns intervals between 1601-01-01 and 1970-01-01.
const EPOCH_DELTA_100NS: u64 = 116_444_736_000_000_000;

/// Windows system time (100 ns since 1601) as nanoseconds since 1970.
pub fn unix_ns_from_system_time(system_time_100ns: u64) -> u64 {
    system_time_100ns
        .saturating_sub(EPOCH_DELTA_100NS)
        .saturating_mul(100)
}

/// The host answer, or `None` when `cmd` is not one of these controls.
/// `now_unix_ns` is the owner's clock; without one the time query is refused.
pub fn answer(cmd: u32, params: &mut [u8], now_unix_ns: Option<u64>) -> Option<NvStatus> {
    answer_with(
        cmd,
        params,
        Host {
            now_unix_ns,
            ..Host::default()
        },
    )
}

/// [`answer`] with everything the host knows.
pub fn answer_with(cmd: u32, params: &mut [u8], host: Host) -> Option<NvStatus> {
    if is_test_only(cmd) {
        return Some(TEST_ONLY_STATUS);
    }
    let now_unix_ns = host.now_unix_ns;
    Some(match (cmd, params.len()) {
        (RM_INSTANCE_ID, 8) => match host.load_unix_us {
            Some(loaded) => {
                params.copy_from_slice(&loaded.to_le_bytes());
                NvStatus::OK
            }
            None => NvStatus::NOT_SUPPORTED,
        },
        (RM_INSTANCE_ID, _) => INVALID_PARAM_STRUCT,
        (GPU_RECOVERY_ACTION, 4) => {
            params.copy_from_slice(&host.recovery_action.to_le_bytes());
            NvStatus::OK
        }
        (GPU_RECOVERY_ACTION, _) => INVALID_PARAM_STRUCT,
        (NVENC_SW_SESSION_INFO, 16) => {
            if host.user_caller {
                let count = u32::from_le_bytes([params[0], params[1], params[2], params[3]]);
                let list_ptr = u64::from_le_bytes([
                    params[8], params[9], params[10], params[11], params[12], params[13],
                    params[14], params[15],
                ]);
                if nvenc_session_list_refused(count, list_ptr) {
                    return Some(NvStatus::INVALID_ARGUMENT);
                }
            }
            // Active `0xa0bc` sessions cannot be enumerated yet: refuse instead of
            // misreporting zero active encoder sessions.
            if host.has_active_nvenc_session {
                return Some(NvStatus::NOT_SUPPORTED);
            }
            // Stock `_nv057827rm` writes only `sessionCount = 0` for an empty list,
            // leaving padding and the caller's pointer untouched.
            params[..4].fill(0);
            NvStatus::OK
        }
        (NVENC_SW_SESSION_INFO, _) => INVALID_PARAM_STRUCT,
        (FABRIC_PROBE_INFO, FABRIC_PROBE_INFO_SIZE) => {
            params.fill(0);
            NvStatus::OK
        }
        (FABRIC_PROBE_INFO, _) => INVALID_PARAM_STRUCT,
        (NVLINK_CAPS, NVLINK_CAPS_SIZE_620) if host.gb202 => {
            params.fill(0);
            NvStatus::OK
        }
        (NVLINK_LOCAL_DEVICE_INFO, NVLINK_LOCAL_DEVICE_INFO_SIZE) => {
            // `subdeviceCtrlCmdNvlinkGetLocalDeviceInfo_IMPL` (`kernel_nvlinkapi.c:475-520`):
            // fills PCI BDF, `pciDeviceId`, `deviceType = GPU`, `deviceIdFlags = PCI` when
            // `pciDeviceId != 0`, and `fabricRecoveryStatusMask = 0`, then returns
            // `NV_ERR_NOT_SUPPORTED` (`0x56`) when `pKernelNvlink == NULL` (#297).
            if host.pci_device_id != 0 {
                params[0x00..0x04].copy_from_slice(&NVLINK_DEVICE_ID_FLAGS_PCI.to_le_bytes());
            }
            params[0x04..0x08].copy_from_slice(&host.pci_domain.to_le_bytes());
            params[0x08..0x0a].copy_from_slice(&host.pci_bus.to_le_bytes());
            params[0x0a..0x0c].copy_from_slice(&host.pci_device.to_le_bytes());
            params[0x0c..0x0e].copy_from_slice(&0u16.to_le_bytes());
            params[0x10..0x14].copy_from_slice(&host.pci_device_id.to_le_bytes());
            params[0x18..0x20].copy_from_slice(&NVLINK_DEVICE_TYPE_GPU.to_le_bytes());
            params[0x30..0x34].copy_from_slice(&0u32.to_le_bytes());
            NvStatus::NOT_SUPPORTED
        }
        (NVLINK_LOCAL_DEVICE_INFO, _) => INVALID_PARAM_STRUCT,
        (CONF_COMPUTE_GET_CAPS, CONF_COMPUTE_GET_CAPS_SIZE) => {
            params.fill(0);
            if host.hcc_capable {
                params[1] = CONF_COMPUTE_GPUS_CAPABILITY_HCC;
            }
            NvStatus::OK
        }
        (CONF_COMPUTE_GET_CAPS, _) => INVALID_PARAM_STRUCT,
        (CONF_COMPUTE_GET_GPUS_STATE, CONF_COMPUTE_GET_GPUS_STATE_SIZE) => {
            params[0] = 0;
            NvStatus::OK
        }
        (CONF_COMPUTE_GET_GPUS_STATE, _) => INVALID_PARAM_STRUCT,
        (DIAG_GPU_VERIFY_INFOROM, DIAG_GPU_VERIFY_INFOROM_SIZE) if host.gb202 => {
            params[0..4].copy_from_slice(&INFOROM_VERIFICATION_RESULT_VALID.to_le_bytes());
            params[4..8].fill(0);
            NvStatus::OK
        }
        (DIAG_GPU_VERIFY_INFOROM, _) if host.gb202 => INVALID_PARAM_STRUCT,
        // Only the measured request: all zero in, all zero out.
        (LICENSE_QUERY, LICENSE_QUERY_SIZE) if params.iter().all(|&b| b == 0) => NvStatus::OK,
        (NVENC_SW_SESSION_UPDATE_INFO | NVENC_SW_SESSION_UPDATE_INFO_V2, n) => {
            if n < 32 {
                INVALID_PARAM_STRUCT
            } else if u32::from_le_bytes(params[16..20].try_into().unwrap())
                > NVENC_MAX_BUFFER_ENTRIES
            {
                NvStatus::INVALID_ARGUMENT
            } else {
                NvStatus::OK
            }
        }
        (TIMER_GET_TIME, 8) => match now_unix_ns {
            Some(now) => {
                params.copy_from_slice(&now.to_le_bytes());
                NvStatus::OK
            }
            None => NvStatus::NOT_SUPPORTED,
        },
        // MEASURED on stock 621.47 (RTX 5090, #297): 4-byte TIMER_GET_TIME returns 0x1f.
        (TIMER_GET_TIME, _) => NvStatus::INVALID_ARGUMENT,
        (TIMER_SCHEDULE, _) => NvStatus::NOT_SUPPORTED,
        (ACCT_GET_STATE, 0xc) => {
            params[8..12].copy_from_slice(&1u32.to_le_bytes());
            NvStatus::OK
        }
        (ACCT_GET_PIDS, 0x3e8c) => NvStatus::OK,
        (ACCT_GET_PROC_INFO, 0x30) => NvStatus::OBJECT_NOT_FOUND,
        _ => return None,
    })
}

/// Out-of-line RM control (`0x0500_0024`): stock copies the parameters back to the
/// caller's pointer only when the control succeeded. The inline form returns whatever
/// the handler wrote.
pub fn pointer_form_copies_back(rm_status: u32) -> bool {
    rm_status == NvStatus::OK.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::gsp_pointer_controls::forwards_flat;
    use crate::gpu::gsp_rpc::GspAbiVersion;

    #[test]
    fn test_only_controls_answer_7e_and_never_reach_the_firmware() {
        assert!(TEST_ONLY.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(TEST_ONLY.len(), 27);
        // Classes 0x0100 and 0x2082 carry the flag too.
        for cmd in [0x0100_010b, 0x0100_010c, 0x0100_010d, 0x2082_0003] {
            assert!(is_test_only(cmd), "{cmd:#x}");
        }
        for cmd in TEST_ONLY {
            let mut p = [0xa5u8; 16];
            assert_eq!(answer(cmd, &mut p, None), Some(NvStatus(0x7e)), "{cmd:#x}");
            assert_eq!(p, [0xa5u8; 16]);
            assert!(!forwards_flat(GspAbiVersion::R620, cmd), "{cmd:#x}");
        }
        // A neighbour that is not test-only is still forwarded.
        assert!(forwards_flat(GspAbiVersion::R620, 0x2080_01ab));
        assert_eq!(answer(0x2080_01ab, &mut [0u8; 4], None), None);
    }

    #[test]
    fn timer_time_is_host_time_in_nanoseconds_since_1970() {
        assert!(!forwards_flat(GspAbiVersion::R620, TIMER_GET_TIME));
        assert!(!forwards_flat(GspAbiVersion::R620, TIMER_SCHEDULE));
        // 2026-12-25 00:00:00 UTC is 1_798_156_800 s after 1970.
        let ft = EPOCH_DELTA_100NS + 1_798_156_800 * 10_000_000 + 7;
        let ns = unix_ns_from_system_time(ft);
        assert_eq!(ns, 1_798_156_800_000_000_700);
        // Same magnitude as the stock reply 0x18f47cde77bda560 captured that day.
        assert_eq!(ns >> 56, 0x18);
        let mut p = [0u8; 8];
        assert_eq!(answer(TIMER_GET_TIME, &mut p, Some(ns)), Some(NvStatus::OK));
        assert_eq!(u64::from_le_bytes(p), ns);
        assert_eq!(
            answer(TIMER_GET_TIME, &mut p, None),
            Some(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(
            answer(TIMER_GET_TIME, &mut [0u8; 4], Some(ns)),
            Some(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(
            answer(TIMER_SCHEDULE, &mut [0u8; 8], Some(ns)),
            Some(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(unix_ns_from_system_time(5), 0);
    }

    #[test]
    fn accounting_controls_reply_as_stock_with_nothing_accounted() {
        // Stock 621.47: in 00060000 00000000 00000000, out 00060000 00000000 01000000.
        let mut state = [0u8; 0xc];
        state[..4].copy_from_slice(&0x600u32.to_le_bytes());
        assert_eq!(answer(ACCT_GET_STATE, &mut state, None), Some(NvStatus::OK));
        assert_eq!(state, [0, 6, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);

        let mut info = [0u8; 0x30];
        info[..4].copy_from_slice(&0x600u32.to_le_bytes());
        info[4..8].copy_from_slice(&4u32.to_le_bytes());
        let before = info;
        assert_eq!(
            answer(ACCT_GET_PROC_INFO, &mut info, None),
            Some(NvStatus(0x57))
        );
        assert_eq!(info, before);

        // A wrong size is not one of the measured requests.
        assert_eq!(answer(ACCT_GET_STATE, &mut [0u8; 8], None), None);
        assert_eq!(answer(ACCT_GET_PIDS, &mut [0u8; 8], None), None);
    }

    #[test]
    fn the_rm_server_answers_these_before_any_other_handler() {
        let mut server = crate::rmapi::RmServer::new();
        let mut time = [0u8; 8];
        // No clock yet: refused, never a firmware value.
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, TIMER_GET_TIME, &mut time),
            NvStatus::NOT_SUPPORTED
        );
        server.set_time_source(|| 1_798_156_800_000_000_700);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, TIMER_GET_TIME, &mut time),
            NvStatus::OK
        );
        assert_eq!(u64::from_le_bytes(time), 1_798_156_800_000_000_700);

        let mut state = [0u8; 0xc];
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, ACCT_GET_STATE, &mut state),
            NvStatus::OK
        );
        assert_eq!(state[8], 1);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, 0x2080_1353, &mut [0u8; 4]),
            TEST_ONLY_STATUS
        );
        // An unknown client is still refused first.
        assert_eq!(
            server.dispatch_control_params(None, 0xdead, 0xdead, ACCT_GET_STATE, &mut state),
            NvStatus::INVALID_CLIENT
        );
    }

    #[test]
    fn rm_instance_id_is_the_load_time_in_microseconds() {
        let host = Host {
            load_unix_us: Some(0x0006_6373_eb0e_934a),
            ..Host::default()
        };
        let mut p = [0u8; 8];
        assert_eq!(
            answer_with(RM_INSTANCE_ID, &mut p, host),
            Some(NvStatus::OK)
        );
        // The bytes stock 621.47 returned on 2026-12-25.
        assert_eq!(p, [0x4a, 0x93, 0x0e, 0xeb, 0x73, 0x63, 0x06, 0x00]);
        assert_eq!(
            answer_with(RM_INSTANCE_ID, &mut [0u8; 4], host),
            Some(NvStatus(0x3a))
        );
        assert_eq!(
            answer(RM_INSTANCE_ID, &mut p, None),
            Some(NvStatus::NOT_SUPPORTED)
        );

        // The server reports the reading taken when its clock was set, not the current one.
        let mut server = crate::rmapi::RmServer::new();
        server.set_time_source(|| 1_798_156_800_000_000_700);
        let mut id = [0xa5u8; 8];
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, RM_INSTANCE_ID, &mut id),
            NvStatus::OK
        );
        assert_eq!(u64::from_le_bytes(id), 1_798_156_800_000_000);
        assert_eq!(server.uptime_seconds(), 0);
    }

    #[test]
    fn uptime_follows_the_elapsed_clock_not_the_system_time() {
        use core::sync::atomic::{AtomicU64, Ordering};
        static ELAPSED: AtomicU64 = AtomicU64::new(5_000_000_000);
        static WALL: AtomicU64 = AtomicU64::new(1_798_156_800_000_000_000);
        let mut server = crate::rmapi::RmServer::new();
        server.set_time_source(|| WALL.load(Ordering::Relaxed));
        // No elapsed clock: 0, whatever the system time does.
        WALL.fetch_add(3_600_000_000_000, Ordering::Relaxed);
        assert_eq!(server.uptime_seconds(), 0);
        server.set_elapsed_source(|| ELAPSED.load(Ordering::Relaxed));
        ELAPSED.store(12_999_999_999, Ordering::Relaxed);
        // The system clock is set back a day: the uptime does not move with it.
        WALL.fetch_sub(86_400_000_000_000, Ordering::Relaxed);
        assert_eq!(server.uptime_seconds(), 7);
    }

    #[test]
    fn zero_replies_measured_on_gb202() {
        let gb202 = Host {
            gb202: true,
            ..Host::default()
        };
        let mut action = [0xa5u8; 4];
        assert_eq!(
            answer(GPU_RECOVERY_ACTION, &mut action, None),
            Some(NvStatus::OK)
        );
        assert_eq!(action, [0; 4]);
        let mut server = crate::rmapi::RmServer::new();
        server.set_recovery_action(2); // OS_REBOOT
        let mut live_action = [0xa5u8; 4];
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, GPU_RECOVERY_ACTION, &mut live_action),
            NvStatus::OK
        );
        assert_eq!(u32::from_le_bytes(live_action), 2);
        server.set_recovery_action(7); // SYSTEM_REBOOT
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, GPU_RECOVERY_ACTION, &mut live_action),
            NvStatus::OK
        );
        assert_eq!(u32::from_le_bytes(live_action), 7);
        assert!(!forwards_flat(GspAbiVersion::R620, GPU_RECOVERY_ACTION));
        assert!(forwards_flat(GspAbiVersion::R580, GPU_RECOVERY_ACTION));

        let mut probe = [0xa5u8; FABRIC_PROBE_INFO_SIZE];
        assert_eq!(
            answer(FABRIC_PROBE_INFO, &mut probe, None),
            Some(NvStatus::OK)
        );
        assert!(probe.iter().all(|&b| b == 0));
        assert!(!forwards_flat(GspAbiVersion::R620, FABRIC_PROBE_INFO));

        // The link caps are answered here on GB202 only.
        let mut caps = [0xa5u8; NVLINK_CAPS_SIZE_620];
        assert_eq!(answer_with(NVLINK_CAPS, &mut caps, Host::default()), None);
        assert_eq!(caps, [0xa5u8; NVLINK_CAPS_SIZE_620]);
        assert_eq!(
            answer_with(NVLINK_CAPS, &mut caps, gb202),
            Some(NvStatus::OK)
        );
        assert!(caps.iter().all(|&b| b == 0));
        assert!(keeps_local_on(NVLINK_CAPS, true));
        assert!(!keeps_local_on(NVLINK_CAPS, false));
        assert!(!keeps_local_on(FABRIC_PROBE_INFO, true));
        assert!(forwards_flat(GspAbiVersion::R620, NVLINK_CAPS));

        let mut sessions = [0xa5u8; 16];
        assert_eq!(
            answer(NVENC_SW_SESSION_INFO, &mut sessions, None),
            Some(NvStatus::OK)
        );
        assert_eq!(&sessions[..4], &[0; 4]);
        assert_eq!(&sessions[4..], &[0xa5u8; 12]);

        let mut licence = [0u8; LICENSE_QUERY_SIZE];
        assert_eq!(
            answer(LICENSE_QUERY, &mut licence, None),
            Some(NvStatus::OK)
        );
        // A request that was not measured keeps its old answer.
        licence[0] = 1;
        assert_eq!(answer(LICENSE_QUERY, &mut licence, None), None);
    }

    #[test]
    fn nvenc_session_update_refuses_a_timestamp_buffer_above_60() {
        for cmd in [
            NVENC_SW_SESSION_UPDATE_INFO,
            NVENC_SW_SESSION_UPDATE_INFO_V2,
        ] {
            let mut p = [0u8; 984];
            p[16..20].copy_from_slice(&60u32.to_le_bytes());
            assert_eq!(answer(cmd, &mut p, None), Some(NvStatus::OK));
            p[16..20].copy_from_slice(&61u32.to_le_bytes());
            assert_eq!(answer(cmd, &mut p, None), Some(NvStatus::INVALID_ARGUMENT));
            assert_eq!(answer(cmd, &mut [0u8; 16], None), Some(NvStatus(0x3a)));
        }
    }

    #[test]
    fn thermal_execute_request_goes_out_with_no_executed_marks() {
        let mut p = [0u8; THERMAL_SYSTEM_EXECUTE_V2_SIZE];
        p[20..24].copy_from_slice(&2u32.to_le_bytes());
        for i in 0..3 {
            let at = 24 + 44 * i;
            p[at..at + 4].copy_from_slice(&0x11u32.to_le_bytes());
            p[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
            p[at + 8..at + 12].copy_from_slice(&0x1500u32.to_le_bytes());
        }
        prepare_forward(THERMAL_SYSTEM_EXECUTE_V2, &mut p);
        for i in 0..2 {
            let at = 24 + 44 * i;
            assert_eq!(&p[at..at + 4], &0x11u32.to_le_bytes());
            assert_eq!(&p[at + 4..at + 8], &[0; 4]);
            assert_eq!(&p[at + 8..at + 12], &0x1500u32.to_le_bytes());
        }
        // Beyond the count nothing is touched.
        assert_eq!(&p[24 + 88 + 4..24 + 88 + 8], &1u32.to_le_bytes());
        // Another size or another control is left alone.
        let mut short = [1u8; 64];
        prepare_forward(THERMAL_SYSTEM_EXECUTE_V2, &mut short);
        assert_eq!(short, [1u8; 64]);
        let mut other = [1u8; THERMAL_SYSTEM_EXECUTE_V2_SIZE];
        prepare_forward(0x2080_0512, &mut other);
        assert!(other.iter().all(|&b| b == 1));
    }

    #[test]
    fn uuid_info_names_the_attached_gpu_in_both_formats() {
        const UUID_INFO: u32 = 0x274;
        let mut server = crate::rmapi::RmServer::new();
        let uuid = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba,
            0xdc, 0xfe,
        ];
        let mut p = [0u8; 272];
        p[..16].copy_from_slice(&uuid);
        p[0x100] = 2;
        // Nothing attached: not found, outputs untouched.
        p[0x104..].fill(0xa5);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut p),
            NvStatus::OBJECT_NOT_FOUND
        );
        assert_eq!(&p[0x104..], &[0xa5u8; 12]);

        server.register_gpu(0x600, 0x9000_0000).unwrap();
        server.attach_gpu();
        server.complete_gpu_init(NvStatus::OK, uuid);
        // No device slot holds the GPU yet: there is no device instance to report.
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut p),
            NvStatus::OBJECT_NOT_FOUND
        );
        assert_eq!(server.device_groups_mut().observe(0, 1), NvStatus::OK);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut p),
            NvStatus::OK
        );
        assert_eq!(&p[0x104..0x108], &0x600u32.to_le_bytes());
        assert_eq!(&p[0x108..0x110], &[0; 8]);

        // Text form, with its terminator.
        let mut t = [0u8; 272];
        t[..40].copy_from_slice(b"GPU-01234567-89ab-cdef-1032-547698badcfe");
        t[0x104..].fill(0xa5);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut t),
            NvStatus::OK
        );
        assert_eq!(&t[0x104..0x108], &0x600u32.to_le_bytes());
        t[40] = b'x';
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut t),
            NvStatus::OBJECT_NOT_FOUND
        );
        // Another UUID, and the SHA-256 type, find nothing.
        p[3] ^= 1;
        p[0x104..].fill(0xa5);
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut p),
            NvStatus::OBJECT_NOT_FOUND
        );
        assert_eq!(&p[0x104..], &[0xa5u8; 12]);
        p[3] ^= 1;
        p[0x100] = 2 | 4;
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, UUID_INFO, &mut p),
            NvStatus::OBJECT_NOT_FOUND
        );
    }

    #[test]
    fn pointer_form_copies_back_only_on_success() {
        assert!(pointer_form_copies_back(0));
        assert!(!pointer_form_copies_back(0x1f));
        assert!(!pointer_form_copies_back(0x57));
    }

    #[test]
    fn conf_compute_and_diag_verify_inforom_match_stock() {
        assert!(keeps_local(CONF_COMPUTE_GET_CAPS));
        assert!(keeps_local(CONF_COMPUTE_GET_GPUS_STATE));
        assert!(!forwards_flat(GspAbiVersion::R620, CONF_COMPUTE_GET_CAPS));
        assert!(!forwards_flat(
            GspAbiVersion::R620,
            CONF_COMPUTE_GET_GPUS_STATE
        ));
        assert!(keeps_local_on(DIAG_GPU_VERIFY_INFOROM, true));
        assert!(!keeps_local_on(DIAG_GPU_VERIFY_INFOROM, false));

        // 0xcb33_0101: Hopper+ reports gpusCapability = 2 (HCC); pre-Hopper reports 0.
        let mut caps = [0xa5u8; CONF_COMPUTE_GET_CAPS_SIZE];
        let hcc = Host {
            hcc_capable: true,
            ..Host::default()
        };
        assert_eq!(
            answer_with(CONF_COMPUTE_GET_CAPS, &mut caps, hcc),
            Some(NvStatus::OK)
        );
        assert_eq!(caps, [0x00, 0x02, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(
            answer_with(CONF_COMPUTE_GET_CAPS, &mut [0u8; 4], hcc),
            Some(INVALID_PARAM_STRUCT)
        );
        let mut pre_hcc = [0xa5u8; CONF_COMPUTE_GET_CAPS_SIZE];
        assert_eq!(
            answer_with(CONF_COMPUTE_GET_CAPS, &mut pre_hcc, Host::default()),
            Some(NvStatus::OK)
        );
        assert_eq!(pre_hcc, [0; 6]);

        // 0xcb33_0104: bAcceptClientRequest = 0 when devtools mode is off.
        let mut state = [0xa5u8; CONF_COMPUTE_GET_GPUS_STATE_SIZE];
        assert_eq!(
            answer_with(CONF_COMPUTE_GET_GPUS_STATE, &mut state, hcc),
            Some(NvStatus::OK)
        );
        assert_eq!(state, [0]);
        assert_eq!(
            answer_with(CONF_COMPUTE_GET_GPUS_STATE, &mut [0u8; 4], hcc),
            Some(INVALID_PARAM_STRUCT)
        );

        // 0x208f_1105: GB202 reports VALID (2) and checksum 0; other chips fall through.
        let mut inforom = [0xa5u8; DIAG_GPU_VERIFY_INFOROM_SIZE];
        let gb202 = Host {
            gb202: true,
            ..Host::default()
        };
        assert_eq!(
            answer_with(DIAG_GPU_VERIFY_INFOROM, &mut inforom, gb202),
            Some(NvStatus::OK)
        );
        assert_eq!(inforom, [0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(
            answer_with(DIAG_GPU_VERIFY_INFOROM, &mut [0u8; 4], gb202),
            Some(INVALID_PARAM_STRUCT)
        );
        assert_eq!(
            answer_with(DIAG_GPU_VERIFY_INFOROM, &mut inforom, Host::default()),
            None
        );

        // End-to-end RmServer dispatch through allocated 0xcb33 and 0x208f objects.
        let mut server = super::super::RmServer::new();
        let client = server.alloc_root(0).unwrap();
        let dev = server.alloc_object(client, client, 0x80, 0x0080).unwrap();
        let sub = server.alloc_object(client, dev, 0x2080, 0x2080).unwrap();
        let cc = server.alloc_object(client, client, 0xcb33, 0xcb33).unwrap();
        let diag = server.alloc_object(client, sub, 0x208f, 0x208f).unwrap();

        let mut caps_out = [0xffu8; 6];
        assert_eq!(
            server.dispatch_control_params(None, client, cc, CONF_COMPUTE_GET_CAPS, &mut caps_out),
            NvStatus::OK
        );
        assert_eq!(caps_out, [0x00, 0x02, 0x00, 0x00, 0x00, 0x00]);

        let mut state_out = [0xffu8; 1];
        assert_eq!(
            server.dispatch_control_params(
                None,
                client,
                cc,
                CONF_COMPUTE_GET_GPUS_STATE,
                &mut state_out
            ),
            NvStatus::OK
        );
        assert_eq!(state_out, [0]);

        let mut inforom_out = [0xffu8; 8];
        assert_eq!(
            server.dispatch_control_params(
                None,
                client,
                diag,
                DIAG_GPU_VERIFY_INFOROM,
                &mut inforom_out
            ),
            NvStatus::OK
        );
        assert_eq!(
            inforom_out,
            [0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn nvlink_local_device_info_fills_reply_while_returning_not_supported() {
        // Host-RM control: never forwarded flat to GSP-RM on R620.
        assert!(keeps_local(NVLINK_LOCAL_DEVICE_INFO));
        assert!(!forwards_flat(
            GspAbiVersion::R620,
            NVLINK_LOCAL_DEVICE_INFO
        ));

        // Direct answer_with check: fills PCI BDF, pciDeviceId, deviceType = GPU (2),
        // deviceIdFlags = PCI (1), fabricRecoveryStatusMask = 0, and leaves UUID & padding intact.
        let host = Host {
            pci_domain: 0x0001_0002,
            pci_bus: 0x07,
            pci_device: 0x03,
            pci_device_id: 0x2b85_10de,
            ..Host::default()
        };
        let mut out = [0xaau8; NVLINK_LOCAL_DEVICE_INFO_SIZE];
        assert_eq!(
            answer_with(NVLINK_LOCAL_DEVICE_INFO, &mut out, host),
            Some(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(
            u32::from_le_bytes(out[0x00..0x04].try_into().unwrap()),
            NVLINK_DEVICE_ID_FLAGS_PCI
        );
        assert_eq!(
            u32::from_le_bytes(out[0x04..0x08].try_into().unwrap()),
            0x0001_0002
        );
        assert_eq!(
            u16::from_le_bytes(out[0x08..0x0a].try_into().unwrap()),
            0x07
        );
        assert_eq!(
            u16::from_le_bytes(out[0x0a..0x0c].try_into().unwrap()),
            0x03
        );
        assert_eq!(u16::from_le_bytes(out[0x0c..0x0e].try_into().unwrap()), 0);
        assert_eq!(&out[0x0e..0x10], &[0xaa; 2]);
        assert_eq!(
            u32::from_le_bytes(out[0x10..0x14].try_into().unwrap()),
            0x2b85_10de
        );
        assert_eq!(&out[0x14..0x18], &[0xaa; 4]);
        assert_eq!(
            u64::from_le_bytes(out[0x18..0x20].try_into().unwrap()),
            NVLINK_DEVICE_TYPE_GPU
        );
        assert_eq!(&out[0x20..0x30], &[0xaa; 16]);
        assert_eq!(u32::from_le_bytes(out[0x30..0x34].try_into().unwrap()), 0);
        assert_eq!(&out[0x34..0x38], &[0xaa; 4]);

        // Zero pci_device_id leaves deviceIdFlags untouched (stock `if (PCIDeviceID != 0)`).
        let mut no_pci = [0x55u8; NVLINK_LOCAL_DEVICE_INFO_SIZE];
        assert_eq!(
            answer_with(NVLINK_LOCAL_DEVICE_INFO, &mut no_pci, Host::default()),
            Some(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(
            u32::from_le_bytes(no_pci[0x00..0x04].try_into().unwrap()),
            0x5555_5555
        );
        assert_eq!(
            u32::from_le_bytes(no_pci[0x10..0x14].try_into().unwrap()),
            0
        );

        // Wrong parameter size returns NV_ERR_INVALID_PARAM_STRUCT (0x3a).
        assert_eq!(
            answer_with(NVLINK_LOCAL_DEVICE_INFO, &mut [0u8; 32], host),
            Some(INVALID_PARAM_STRUCT)
        );

        // End-to-end RmServer dispatch populates default GB202 PCI ID (0x2b85_10de) and bus 1.
        let mut server = super::super::RmServer::new();
        let client = server.alloc_root(0).unwrap();
        let dev = server.alloc_object(client, client, 0x80, 0x0080).unwrap();
        let sub = server.alloc_object(client, dev, 0x2080, 0x2080).unwrap();
        let mut reply = [0u8; NVLINK_LOCAL_DEVICE_INFO_SIZE];
        assert_eq!(
            server.dispatch_control_params(None, client, sub, NVLINK_LOCAL_DEVICE_INFO, &mut reply),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(
            u32::from_le_bytes(reply[0x00..0x04].try_into().unwrap()),
            NVLINK_DEVICE_ID_FLAGS_PCI
        );
        assert_eq!(u32::from_le_bytes(reply[0x04..0x08].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(reply[0x08..0x0a].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(reply[0x0a..0x0c].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(reply[0x0c..0x0e].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(reply[0x10..0x14].try_into().unwrap()),
            0x2b85_10de
        );
        assert_eq!(
            u64::from_le_bytes(reply[0x18..0x20].try_into().unwrap()),
            NVLINK_DEVICE_TYPE_GPU
        );
        assert_eq!(u32::from_le_bytes(reply[0x30..0x34].try_into().unwrap()), 0);
    }

    #[test]
    fn nvenc_sw_session_info_validates_list_size_and_live_a0bc_sessions() {
        // Wrong struct sizes return NV_ERR_INVALID_PARAM_STRUCT (0x3a) untouched.
        for len in [0usize, 12, 15, 17, 32] {
            let mut buf = [0x5au8; 32];
            let before = buf;
            assert_eq!(
                answer_with(NVENC_SW_SESSION_INFO, &mut buf[..len], Host::default()),
                Some(INVALID_PARAM_STRUCT)
            );
            assert_eq!(buf, before);
        }

        let mut server = super::super::RmServer::new();
        let owner_client = server.with_caller(42, |s| s.alloc_root(0).unwrap());
        let owner_dev = server
            .alloc_object(owner_client, owner_client, 0x0080_0001, 0x0080)
            .unwrap();
        let owner_sub = server
            .alloc_object(owner_client, owner_dev, 0x2080_0001, 0x2080)
            .unwrap();

        let query_client = server.with_caller(99, |s| s.alloc_root(0).unwrap());
        let query_dev = server
            .alloc_object(query_client, query_client, 0x0080_0002, 0x0080)
            .unwrap();
        let query_sub = server
            .alloc_object(query_client, query_dev, 0x2080_0002, 0x2080)
            .unwrap();

        const TABLE: u64 = 0x7fff_1234_0000;
        let check_all = |server: &mut super::super::RmServer, want_valid: NvStatus| {
            for (count, ptr, refused) in [
                (0u32, 0u64, false),
                (512, TABLE, false),
                (NVENC_SW_SESSION_MAX_ENTRIES, TABLE, false),
                (NVENC_SW_SESSION_MAX_ENTRIES + 1, TABLE, true),
                (u32::MAX, TABLE, true),
                (u32::MAX, 0, true),
                (512, 0, true),
                (0, TABLE, true),
            ] {
                let want = if refused {
                    NvStatus::INVALID_ARGUMENT
                } else {
                    want_valid
                };
                let mut params = [0xa5u8; 16];
                params[0..4].copy_from_slice(&count.to_le_bytes());
                params[8..16].copy_from_slice(&ptr.to_le_bytes());
                let before = params;
                let st = server.dispatch_control_params(
                    None,
                    query_client,
                    query_sub,
                    NVENC_SW_SESSION_INFO,
                    &mut params,
                );
                assert_eq!(st, want, "count={count:#x} ptr={ptr:#x}");
                assert_eq!(&params[4..16], &before[4..16]);
                assert_eq!(
                    u32::from_le_bytes(params[0..4].try_into().unwrap()),
                    if want == NvStatus::OK { 0 } else { count }
                );
            }
        };

        // No active 0xa0bc sessions -> OK with sessionCount = 0; malformed lists -> 0x1f.
        check_all(&mut server, NvStatus::OK);

        // Allocate a live NVA0BC_NVENC_SW_SESSION on owner_client -> cross-client query
        // refuses with NOT_SUPPORTED (while invalid lists still fail with INVALID_ARGUMENT).
        let session = server
            .alloc_object(owner_client, owner_sub, 0xa0bc_0001, 0xa0bc)
            .unwrap();
        check_all(&mut server, NvStatus::NOT_SUPPORTED);

        // Freeing the 0xa0bc session immediately restores the empty OK reply.
        assert_eq!(server.free_object(owner_client, session), NvStatus::OK);
        check_all(&mut server, NvStatus::OK);

        // Process exit releasing a client with an active 0xa0bc also restores the empty reply.
        let _ = server
            .alloc_object(owner_client, owner_sub, 0xa0bc_0002, 0xa0bc)
            .unwrap();
        check_all(&mut server, NvStatus::NOT_SUPPORTED);
        assert!(server.release_process_client(42));
        check_all(&mut server, NvStatus::OK);

        // Kernel caller (h_client == 0) bypasses user-pointer list validation, matching stock.
        let mut kern = [0xffu8; 16];
        assert_eq!(
            server.dispatch_control_params(None, 0, 0, NVENC_SW_SESSION_INFO, &mut kern),
            NvStatus::OK
        );
        assert_eq!(&kern[0..4], &[0; 4]);
        assert_eq!(&kern[4..16], &[0xffu8; 12]);
    }
}
