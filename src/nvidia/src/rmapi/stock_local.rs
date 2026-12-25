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
    matches!(cmd, TIMER_SCHEDULE | TIMER_GET_TIME) || is_test_only(cmd)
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
    if is_test_only(cmd) {
        return Some(TEST_ONLY_STATUS);
    }
    Some(match (cmd, params.len()) {
        (TIMER_GET_TIME, 8) => match now_unix_ns {
            Some(now) => {
                params.copy_from_slice(&now.to_le_bytes());
                NvStatus::OK
            }
            None => NvStatus::NOT_SUPPORTED,
        },
        (TIMER_GET_TIME, _) => NvStatus(0x3a),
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
            Some(NvStatus(0x3a))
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
    fn pointer_form_copies_back_only_on_success() {
        assert!(pointer_form_copies_back(0));
        assert!(!pointer_form_copies_back(0x1f));
        assert!(!pointer_form_copies_back(0x57));
    }
}
