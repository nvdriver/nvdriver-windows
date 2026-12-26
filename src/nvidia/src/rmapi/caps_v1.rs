//! Table-driven v1-to-V2 translator for pointer-bearing `*_GET_CAPS` RM controls (`#280`).
//!
//! Legacy v1 capability controls embed a user-mode `NvP64` `capsTbl` pointer in their parameter
//! struct and therefore must never be forwarded flat to GSP-RM (`gsp_pointer_controls.rs`).
//! Each has a flat V2 counterpart that returns `capsTbl` inline and is accepted directly by
//! GSP-RM or host RM (with `0x2080_2a03` further translated to `0x2080_2a07` on live GSP).
//!
//! Every struct size, field offset, `capsTblSize`, and `NV_STATUS` error code is verified
//! against `NVIDIA/open-gpu-kernel-modules` (`ctrl0080{gr,fb,host,fifo,nvenc,nvdec}.h`,
//! `ctrl2080ce.h`, `embedded_param_copy.c`, `param_copy.c`, `g_device_nvoc.c`,
//! `kernel_graphics.c`, `mem_mgr_ctrl.c`, `kernel_fifo_ctrl.c`, `kernel_ce_ctrl.c`).
//!
//! `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation. Designed to be called at
//! `PASSIVE_LEVEL` with a safe `copy_to_user` closure outside any spinlock.

use nv_win_abi::NvStatus;

/// `NV_ERR_INVALID_PARAM_STRUCT` (`0x3a`).
pub const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);

/// Largest V2 parameter struct across all supported `*_GET_CAPS` commands
/// (`sizeof(NV0080_CTRL_GR_GET_CAPS_V2_PARAMS) == 48`).
pub const MAX_V2_SIZE: usize = 48;

/// Largest `capsTbl` byte length across all supported `*_GET_CAPS` commands
/// (`NV0080_CTRL_GR_CAPS_TBL_SIZE == 23`).
pub const MAX_CAPS_TBL_SIZE: usize = 23;

/// Legacy v1 pointer-bearing `*_GET_CAPS` command IDs and their flat V2 counterparts.
pub mod cmd {
    /// `NV0080_CTRL_CMD_GR_GET_CAPS` (16 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`).
    pub const NV0080_CTRL_CMD_GR_GET_CAPS: u32 = 0x0080_1102;
    /// `NV0080_CTRL_CMD_GR_GET_CAPS_V2` (48 B: `u8 capsTbl[23]`, pad, `grRouteInfo`, `bCapsPopulated`).
    pub const NV0080_CTRL_CMD_GR_GET_CAPS_V2: u32 = 0x0080_1109;

    /// `NV0080_CTRL_CMD_FB_GET_CAPS` (16 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`).
    pub const NV0080_CTRL_CMD_FB_GET_CAPS: u32 = 0x0080_1301;
    /// `NV0080_CTRL_CMD_FB_GET_CAPS_V2` (3 B: `u8 capsTbl[3]`).
    pub const NV0080_CTRL_CMD_FB_GET_CAPS_V2: u32 = 0x0080_1307;

    /// `NV0080_CTRL_CMD_HOST_GET_CAPS` (16 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`).
    pub const NV0080_CTRL_CMD_HOST_GET_CAPS: u32 = 0x0080_1401;
    /// `NV0080_CTRL_CMD_HOST_GET_CAPS_V2` (3 B: `u8 capsTbl[3]`).
    pub const NV0080_CTRL_CMD_HOST_GET_CAPS_V2: u32 = 0x0080_1402;

    /// `NV0080_CTRL_CMD_FIFO_GET_CAPS` (16 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`).
    pub const NV0080_CTRL_CMD_FIFO_GET_CAPS: u32 = 0x0080_1701;
    /// `NV0080_CTRL_CMD_FIFO_GET_CAPS_V2` (2 B: `u8 capsTbl[2]`).
    pub const NV0080_CTRL_CMD_FIFO_GET_CAPS_V2: u32 = 0x0080_1713;

    /// `NV0080_CTRL_CMD_NVENC_GET_CAPS` / `MSENC_GET_CAPS` (16 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`).
    pub const NV0080_CTRL_CMD_NVENC_GET_CAPS: u32 = 0x0080_1b01;
    /// `NV0080_CTRL_CMD_NVENC_GET_CAPS_V2` / `MSENC_GET_CAPS_V2` (12 B: `u8 capsTbl[6]`, 2 B pad, `u32 instanceId`).
    pub const NV0080_CTRL_CMD_NVENC_GET_CAPS_V2: u32 = 0x0080_1b02;

    /// `NV0080_CTRL_CMD_NVDEC_GET_CAPS` / `BSP_GET_CAPS` (24 B: `u32 capsTblSize`, 4 B pad, `NvP64 capsTbl`, `u32 instanceId`, 4 B pad).
    pub const NV0080_CTRL_CMD_NVDEC_GET_CAPS: u32 = 0x0080_1c01;
    /// `NV0080_CTRL_CMD_NVDEC_GET_CAPS_V2` / `BSP_GET_CAPS_V2` (12 B: `u8 capsTbl[8]`, `u32 instanceId`).
    pub const NV0080_CTRL_CMD_NVDEC_GET_CAPS_V2: u32 = 0x0080_1c02;

    /// `NV2080_CTRL_CMD_CE_GET_CAPS` (16 B: `u32 ceEngineType`, `u32 capsTblSize`, `NvP64 capsTbl`).
    pub const NV2080_CTRL_CMD_CE_GET_CAPS: u32 = 0x2080_2a01;
    /// `NV2080_CTRL_CMD_CE_GET_CAPS_V2` (8 B: `u32 ceEngineType`, `u8 capsTbl[2]`, 2 B pad).
    pub const NV2080_CTRL_CMD_CE_GET_CAPS_V2: u32 = 0x2080_2a03;
}

/// Wire specification for translating one pointer-bearing v1 `*_GET_CAPS` command into its
/// flat V2 counterpart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapsV1Spec {
    /// Legacy pointer-bearing v1 command ID.
    pub v1_cmd: u32,
    /// Flat V2 command ID accepted by GSP-RM / host RM.
    pub v2_cmd: u32,
    /// Exact byte size of the x64 v1 parameter struct (`sizeof(NV*_GET_CAPS_PARAMS)`).
    pub v1_size: usize,
    /// Exact byte size of the x64 V2 parameter struct (`sizeof(NV*_GET_CAPS_V2_PARAMS)`).
    pub v2_size: usize,
    /// Byte offset of `u32 capsTblSize` in the v1 struct.
    pub caps_size_offset: usize,
    /// Byte offset of `NvP64 capsTbl` (`u64`) in the v1 struct.
    pub caps_ptr_offset: usize,
    /// Required exact value of `capsTblSize` and byte length of `capsTbl`.
    pub caps_tbl_size: usize,
    /// Byte offset of `capsTbl` inside the V2 struct.
    pub v2_caps_offset: usize,
    /// Optional `(v1_offset, v2_offset)` for a `u32` input field copied from v1 into V2
    /// (`instanceId` for `0x0080_1c01`, `ceEngineType` for `0x2080_2a01`).
    pub input_u32_copy: Option<(usize, usize)>,
}

/// All 7 pointer-bearing `*_GET_CAPS` v1 commands supported for V2 translation, sorted by `v1_cmd`.
pub const CAPS_V1_SPECS: [CapsV1Spec; 7] = [
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_GR_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_GR_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 48,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 23,
        v2_caps_offset: 0,
        input_u32_copy: None,
    },
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_FB_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_FB_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 3,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 3,
        v2_caps_offset: 0,
        input_u32_copy: None,
    },
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_HOST_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_HOST_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 3,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 3,
        v2_caps_offset: 0,
        input_u32_copy: None,
    },
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 2,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 2,
        v2_caps_offset: 0,
        input_u32_copy: None,
    },
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 12,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 6,
        v2_caps_offset: 0,
        input_u32_copy: None,
    },
    CapsV1Spec {
        v1_cmd: cmd::NV0080_CTRL_CMD_NVDEC_GET_CAPS,
        v2_cmd: cmd::NV0080_CTRL_CMD_NVDEC_GET_CAPS_V2,
        v1_size: 24,
        v2_size: 12,
        caps_size_offset: 0,
        caps_ptr_offset: 8,
        caps_tbl_size: 8,
        v2_caps_offset: 0,
        input_u32_copy: Some((16, 8)),
    },
    CapsV1Spec {
        v1_cmd: cmd::NV2080_CTRL_CMD_CE_GET_CAPS,
        v2_cmd: cmd::NV2080_CTRL_CMD_CE_GET_CAPS_V2,
        v1_size: 16,
        v2_size: 8,
        caps_size_offset: 4,
        caps_ptr_offset: 8,
        caps_tbl_size: 2,
        v2_caps_offset: 4,
        input_u32_copy: Some((0, 0)),
    },
];

/// Validated v1 request converted into an inline V2 request buffer ready for dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedCapsV2 {
    pub spec: &'static CapsV1Spec,
    /// Caller's non-null `NvP64 capsTbl` destination address.
    pub user_caps_ptr: u64,
    v2_buf: [u8; MAX_V2_SIZE],
}

impl PreparedCapsV2 {
    /// Target flat V2 command ID to dispatch to GSP-RM or host RM.
    #[inline]
    pub const fn v2_cmd(&self) -> u32 {
        self.spec.v2_cmd
    }

    /// Read-only view of the exact-sized V2 parameter struct.
    #[inline]
    pub fn v2_params(&self) -> &[u8] {
        &self.v2_buf[..self.spec.v2_size]
    }

    /// Mutable view of the exact-sized V2 parameter struct to pass to the V2 handler.
    #[inline]
    pub fn v2_params_mut(&mut self) -> &mut [u8] {
        &mut self.v2_buf[..self.spec.v2_size]
    }

    /// Slice of `capsTbl` bytes populated by the V2 reply, ready to copy to `user_caps_ptr`.
    #[inline]
    pub fn caps_bytes(&self) -> &[u8] {
        let start = self.spec.v2_caps_offset;
        let end = start + self.spec.caps_tbl_size;
        &self.v2_buf[start..end]
    }
}

/// Looks up the v1-to-V2 translation spec for `cmd`, if any.
#[inline]
pub fn lookup_caps_v1(cmd: u32) -> Option<&'static CapsV1Spec> {
    CAPS_V1_SPECS
        .binary_search_by_key(&cmd, |spec| spec.v1_cmd)
        .ok()
        .map(|idx| &CAPS_V1_SPECS[idx])
}

/// Validates a v1 `*_GET_CAPS` parameter block and prepares its zero-initialized V2 request.
///
/// Returns:
/// - `None` if `cmd` is not in [`CAPS_V1_SPECS`].
/// - `Some(Err(INVALID_PARAM_STRUCT))` (`0x3a`) if `v1_params.len() != spec.v1_size`.
/// - `Some(Err(NvStatus::INVALID_ARGUMENT))` (`0x1f`) if `capsTbl == 0` or
///   `capsTblSize != spec.caps_tbl_size` (matching stock `rmapiParamsAcquire` and
///   `deviceCtrlCmd*GetCaps_IMPL` / `subdeviceCtrlCmdCeGetCaps_IMPL`).
/// - `Some(Ok(PreparedCapsV2))` with input fields (`instanceId` / `ceEngineType`) copied.
pub fn prepare_caps_v1(cmd: u32, v1_params: &[u8]) -> Option<Result<PreparedCapsV2, NvStatus>> {
    let spec = lookup_caps_v1(cmd)?;
    if v1_params.len() != spec.v1_size {
        return Some(Err(INVALID_PARAM_STRUCT));
    }

    let caps_tbl_size = u32::from_le_bytes(
        v1_params[spec.caps_size_offset..spec.caps_size_offset + 4]
            .try_into()
            .unwrap(),
    );
    let user_caps_ptr = u64::from_le_bytes(
        v1_params[spec.caps_ptr_offset..spec.caps_ptr_offset + 8]
            .try_into()
            .unwrap(),
    );

    if user_caps_ptr == 0 || caps_tbl_size as usize != spec.caps_tbl_size {
        return Some(Err(NvStatus::INVALID_ARGUMENT));
    }

    let mut v2_buf = [0u8; MAX_V2_SIZE];
    if let Some((v1_off, v2_off)) = spec.input_u32_copy {
        v2_buf[v2_off..v2_off + 4].copy_from_slice(&v1_params[v1_off..v1_off + 4]);
    }

    Some(Ok(PreparedCapsV2 {
        spec,
        user_caps_ptr,
        v2_buf,
    }))
}

/// Executes a full v1 `*_GET_CAPS` -> V2 -> `copy_out` round trip.
///
/// - Returns `None` if `cmd` is not a supported v1 `*_GET_CAPS` command.
/// - Dispatches `(v2_cmd, v2_params)` via `dispatch_v2`.
/// - On `NvStatus::OK`, copies `capsTbl` to `user_caps_ptr` via `copy_out` and returns
///   `NvStatus::OK` (or `NvStatus::INVALID_ARGUMENT` if `copy_out` fails).
/// - On any non-OK V2 status, propagates that status without calling `copy_out`.
pub fn execute_caps_v1<F, C>(
    cmd: u32,
    v1_params: &[u8],
    dispatch_v2: F,
    copy_out: C,
) -> Option<NvStatus>
where
    F: FnOnce(u32, &mut [u8]) -> NvStatus,
    C: FnOnce(u64, &[u8]) -> bool,
{
    let mut prepared = match prepare_caps_v1(cmd, v1_params)? {
        Ok(p) => p,
        Err(st) => return Some(st),
    };
    let status = dispatch_v2(prepared.v2_cmd(), prepared.v2_params_mut());
    if status != NvStatus::OK {
        return Some(status);
    }
    if !copy_out(prepared.user_caps_ptr, prepared.caps_bytes()) {
        return Some(NvStatus::INVALID_ARGUMENT);
    }
    Some(NvStatus::OK)
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use alloc::vec::Vec;

    use super::*;
    use crate::gpu::gsp_pointer_controls;
    use crate::gpu::gsp_rpc::GspAbiVersion;
    use crate::rmapi::{rm_class, RmServer};

    fn make_v1_16(caps_size: u32, ptr: u64) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[0..4].copy_from_slice(&caps_size.to_le_bytes());
        buf[8..16].copy_from_slice(&ptr.to_le_bytes());
        buf
    }

    fn make_nvdec_v1_24(caps_size: u32, ptr: u64, instance_id: u32) -> [u8; 24] {
        let mut buf = [0u8; 24];
        buf[0..4].copy_from_slice(&caps_size.to_le_bytes());
        buf[8..16].copy_from_slice(&ptr.to_le_bytes());
        buf[16..20].copy_from_slice(&instance_id.to_le_bytes());
        buf
    }

    fn make_ce_v1_16(ce_engine_type: u32, caps_size: u32, ptr: u64) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[0..4].copy_from_slice(&ce_engine_type.to_le_bytes());
        buf[4..8].copy_from_slice(&caps_size.to_le_bytes());
        buf[8..16].copy_from_slice(&ptr.to_le_bytes());
        buf
    }

    #[test]
    fn specs_are_sorted_in_bounds_and_match_pointer_control_policy() {
        assert!(CAPS_V1_SPECS.windows(2).all(|w| w[0].v1_cmd < w[1].v1_cmd));

        for spec in &CAPS_V1_SPECS {
            assert_eq!(lookup_caps_v1(spec.v1_cmd), Some(spec));
            assert!(spec.v2_size <= MAX_V2_SIZE);
            assert!(spec.caps_tbl_size <= MAX_CAPS_TBL_SIZE);
            assert!(spec.caps_size_offset + 4 <= spec.v1_size);
            assert!(spec.caps_ptr_offset + 8 <= spec.v1_size);
            assert!(spec.v2_caps_offset + spec.caps_tbl_size <= spec.v2_size);
            if let Some((v1_off, v2_off)) = spec.input_u32_copy {
                assert!(v1_off + 4 <= spec.v1_size);
                assert!(v2_off + 4 <= spec.v2_size);
            }

            // Every v1 command must be blocked from flat GSP forwarding, while its V2
            // counterpart must not be classified as pointer-bearing.
            for abi in [GspAbiVersion::R620, GspAbiVersion::R580] {
                assert!(
                    gsp_pointer_controls::holds_user_pointer(abi, spec.v1_cmd),
                    "{:#x} must hold user pointer under {abi:?}",
                    spec.v1_cmd
                );
                assert!(
                    !gsp_pointer_controls::holds_user_pointer(abi, spec.v2_cmd),
                    "{:#x} must be flat under {abi:?}",
                    spec.v2_cmd
                );
            }
        }
        assert_eq!(lookup_caps_v1(0x2080_0110), None);
    }

    #[test]
    fn validation_rejects_wrong_struct_size_wrong_tbl_size_and_null_ptr() {
        for spec in &CAPS_V1_SPECS {
            // Short or oversized outer struct -> NV_ERR_INVALID_PARAM_STRUCT (0x3a).
            let short = alloc::vec![0u8; spec.v1_size - 1];
            assert_eq!(
                prepare_caps_v1(spec.v1_cmd, &short),
                Some(Err(INVALID_PARAM_STRUCT))
            );
            let long = alloc::vec![0u8; spec.v1_size + 4];
            assert_eq!(
                prepare_caps_v1(spec.v1_cmd, &long),
                Some(Err(INVALID_PARAM_STRUCT))
            );

            // Exact outer struct size with NULL capsTbl -> INVALID_ARGUMENT (0x1f).
            let mut null_ptr = alloc::vec![0u8; spec.v1_size];
            null_ptr[spec.caps_size_offset..spec.caps_size_offset + 4]
                .copy_from_slice(&(spec.caps_tbl_size as u32).to_le_bytes());
            assert_eq!(
                prepare_caps_v1(spec.v1_cmd, &null_ptr),
                Some(Err(NvStatus::INVALID_ARGUMENT))
            );

            // Wrong capsTblSize (too small, zero, too large) -> INVALID_ARGUMENT (0x1f).
            for bad_size in [
                0u32,
                spec.caps_tbl_size as u32 - 1,
                spec.caps_tbl_size as u32 + 1,
            ] {
                let mut bad = alloc::vec![0u8; spec.v1_size];
                bad[spec.caps_size_offset..spec.caps_size_offset + 4]
                    .copy_from_slice(&bad_size.to_le_bytes());
                bad[spec.caps_ptr_offset..spec.caps_ptr_offset + 8]
                    .copy_from_slice(&0x0000_7ff0_0000_1000u64.to_le_bytes());
                assert_eq!(
                    prepare_caps_v1(spec.v1_cmd, &bad),
                    Some(Err(NvStatus::INVALID_ARGUMENT))
                );
            }
        }
    }

    #[test]
    fn nvenc_and_nvdec_translate_to_v2_and_preserve_instance_id() {
        // NVENC_GET_CAPS (0x0080_1b01, 16 B) -> NVENC_GET_CAPS_V2 (0x0080_1b02, 12 B).
        let v1_nvenc = make_v1_16(6, 0x0000_1234_5678_0000);
        let mut captured = Vec::new();
        let st = execute_caps_v1(
            cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS,
            &v1_nvenc,
            |v2_cmd, v2_params| {
                assert_eq!(v2_cmd, cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS_V2);
                assert_eq!(v2_params.len(), 12);
                assert_eq!(v2_params, &[0u8; 12]);
                v2_params[0..6].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
                NvStatus::OK
            },
            |ptr, bytes| {
                assert_eq!(ptr, 0x0000_1234_5678_0000);
                captured.extend_from_slice(bytes);
                true
            },
        );
        assert_eq!(st, Some(NvStatus::OK));
        assert_eq!(captured, [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);

        // NVDEC_GET_CAPS (0x0080_1c01, 24 B) -> NVDEC_GET_CAPS_V2 (0x0080_1c02, 12 B)
        // preserving instanceId from v1+0x10 into v2+0x08.
        let v1_nvdec = make_nvdec_v1_24(8, 0x0000_abcd_ef00_2000, 3);
        let mut dec_captured = Vec::new();
        let st = execute_caps_v1(
            cmd::NV0080_CTRL_CMD_NVDEC_GET_CAPS,
            &v1_nvdec,
            |v2_cmd, v2_params| {
                assert_eq!(v2_cmd, cmd::NV0080_CTRL_CMD_NVDEC_GET_CAPS_V2);
                assert_eq!(v2_params.len(), 12);
                assert_eq!(u32::from_le_bytes(v2_params[8..12].try_into().unwrap()), 3);
                v2_params[0..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
                NvStatus::OK
            },
            |ptr, bytes| {
                assert_eq!(ptr, 0x0000_abcd_ef00_2000);
                dec_captured.extend_from_slice(bytes);
                true
            },
        );
        assert_eq!(st, Some(NvStatus::OK));
        assert_eq!(dec_captured, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn v2_error_skips_copy_out_and_copy_out_failure_returns_invalid_argument() {
        let v1 = make_v1_16(6, 0x0000_1000_0000_0000);
        let mut copy_called = false;
        let st = execute_caps_v1(
            cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS,
            &v1,
            |_, _| NvStatus::NOT_SUPPORTED,
            |_, _| {
                copy_called = true;
                true
            },
        );
        assert_eq!(st, Some(NvStatus::NOT_SUPPORTED));
        assert!(!copy_called);

        let st = execute_caps_v1(
            cmd::NV0080_CTRL_CMD_NVENC_GET_CAPS,
            &v1,
            |_, _| NvStatus::OK,
            |_, _| false,
        );
        assert_eq!(st, Some(NvStatus::INVALID_ARGUMENT));
    }

    #[test]
    fn host_rm_server_answers_gr_fb_host_fifo_and_ce_v1_via_v2() {
        let mut srv = RmServer::new();
        let client = srv
            .alloc_object(0, 0, 0, rm_class::NV01_ROOT_CLIENT)
            .unwrap();
        let dev = 0x0080_0001;
        let subdev = 0x2080_0001;
        assert_eq!(
            srv.alloc_object(client, client, dev, rm_class::NV01_DEVICE_0),
            Ok(dev)
        );
        assert_eq!(
            srv.alloc_object(client, dev, subdev, rm_class::NV20_SUBDEVICE_0),
            Ok(subdev)
        );

        // Device-scoped v1 controls: GR, FB, HOST, FIFO.
        for (v1_cmd, v2_cmd, caps_size, v2_size) in [
            (
                cmd::NV0080_CTRL_CMD_GR_GET_CAPS,
                cmd::NV0080_CTRL_CMD_GR_GET_CAPS_V2,
                23u32,
                48usize,
            ),
            (
                cmd::NV0080_CTRL_CMD_FB_GET_CAPS,
                cmd::NV0080_CTRL_CMD_FB_GET_CAPS_V2,
                3u32,
                3usize,
            ),
            (
                cmd::NV0080_CTRL_CMD_HOST_GET_CAPS,
                cmd::NV0080_CTRL_CMD_HOST_GET_CAPS_V2,
                3u32,
                3usize,
            ),
            (
                cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS,
                cmd::NV0080_CTRL_CMD_FIFO_GET_CAPS_V2,
                2u32,
                2usize,
            ),
        ] {
            let mut expected_v2 = alloc::vec![0u8; v2_size];
            assert_eq!(
                srv.dispatch_control_params(None, client, dev, v2_cmd, &mut expected_v2),
                NvStatus::OK
            );

            let v1 = make_v1_16(caps_size, 0x0000_5555_0000_0000);
            let mut out = Vec::new();
            let st = execute_caps_v1(
                v1_cmd,
                &v1,
                |cmd_v2, params_v2| {
                    srv.dispatch_control_params(None, client, dev, cmd_v2, params_v2)
                },
                |_, bytes| {
                    out.extend_from_slice(bytes);
                    true
                },
            );
            assert_eq!(st, Some(NvStatus::OK));
            assert_eq!(out, expected_v2[..caps_size as usize]);
        }

        // Subdevice-scoped CE_GET_CAPS (0x2080_2a01) -> CE_GET_CAPS_V2 (0x2080_2a03).
        let ce_engine_type = 9u32; // NV2080_ENGINE_TYPE_COPY0
        let mut expected_ce_v2 = [0u8; 8];
        expected_ce_v2[0..4].copy_from_slice(&ce_engine_type.to_le_bytes());
        assert_eq!(
            srv.dispatch_control_params(
                None,
                client,
                subdev,
                cmd::NV2080_CTRL_CMD_CE_GET_CAPS_V2,
                &mut expected_ce_v2
            ),
            NvStatus::OK
        );

        let v1_ce = make_ce_v1_16(ce_engine_type, 2, 0x0000_6666_0000_0000);
        let mut ce_out = Vec::new();
        let st = execute_caps_v1(
            cmd::NV2080_CTRL_CMD_CE_GET_CAPS,
            &v1_ce,
            |cmd_v2, params_v2| {
                srv.dispatch_control_params(None, client, subdev, cmd_v2, params_v2)
            },
            |ptr, bytes| {
                assert_eq!(ptr, 0x0000_6666_0000_0000);
                ce_out.extend_from_slice(bytes);
                true
            },
        );
        assert_eq!(st, Some(NvStatus::OK));
        assert_eq!(ce_out, expected_ce_v2[4..6]);
    }
}
