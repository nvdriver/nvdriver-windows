//! Channel reset, scheduling, and recovery RM control codecs (`#165`).
//!
//! Verified against `NVIDIA/open-gpu-kernel-modules`:
//! - `src/common/sdk/nvidia/inc/ctrl/ctrl906f.h` (`NV906F_CTRL_CMD_RESET_CHANNEL`,
//!   `NV906F_CTRL_CMD_GET_DEFER_RC_STATE`)
//! - `src/common/sdk/nvidia/inc/ctrl/ctrla06f/ctrla06fgpfifo.h`
//!   (`NVA06F_CTRL_CMD_GPFIFO_SCHEDULE`, `NVA06F_CTRL_CMD_BIND`,
//!   `NVA06F_CTRL_CMD_SET_ERROR_NOTIFIER`, `NVA06F_CTRL_CMD_RESTART_RUNLIST`,
//!   `NVA06F_CTRL_CMD_STOP_CHANNEL`, `NVA06F_CTRL_CMD_GET_CONTEXT_ID`)
//! - `src/nvidia/src/kernel/gpu/fifo/kernel_channel.c` (`kchannelCtrlCmdResetChannel_IMPL`,
//!   `kchannelCtrlCmdGpFifoSchedule_IMPL`)
//! - `src/common/sdk/nvidia/inc/nvstatuscodes.h`
//!
//! `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation.

use nv_win_abi::NvStatus;

/// `NV_ERR_BUSY_RETRY` (`nvstatuscodes.h:32`).
pub const NV_ERR_BUSY_RETRY: NvStatus = NvStatus(0x03);
/// `NV_ERR_INVALID_OPERATION` (`nvstatuscodes.h:85`).
pub const NV_ERR_INVALID_OPERATION: NvStatus = NvStatus(0x38);
/// `NV_ERR_INVALID_PARAM_STRUCT` (`nvstatuscodes.h:87`).
pub const NV_ERR_INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);
/// `NV_ERR_INVALID_PARAMETER` (`nvstatuscodes.h:88`).
pub const NV_ERR_INVALID_PARAMETER: NvStatus = NvStatus(0x3b);
/// `NV_ERR_INVALID_STATE` (`nvstatuscodes.h:93`).
pub const NV_ERR_INVALID_STATE: NvStatus = NvStatus(0x40);

/// `NV906F_CTRL_CMD_RESET_CHANNEL` (`ctrl906f.h:139`).
pub const CMD_RESET_CHANNEL: u32 = 0x906f_0102;
/// `NV906F_CTRL_CMD_GET_DEFER_RC_STATE` (`ctrl906f.h:167`).
pub const CMD_GET_DEFER_RC_STATE: u32 = 0x906f_0105;
/// `NVA06F_CTRL_CMD_GPFIFO_SCHEDULE` (`ctrla06fgpfifo.h:66`).
pub const CMD_GPFIFO_SCHEDULE: u32 = 0xa06f_0103;
/// `NVA06F_CTRL_CMD_BIND` (`ctrla06fgpfifo.h:96`).
pub const CMD_BIND: u32 = 0xa06f_0104;
/// `NVA06F_CTRL_CMD_SET_ERROR_NOTIFIER` (`ctrla06fgpfifo.h:115`).
pub const CMD_SET_ERROR_NOTIFIER: u32 = 0xa06f_0108;
/// `NVA06F_CTRL_CMD_RESTART_RUNLIST` (`ctrla06fgpfifo.h:208`).
pub const CMD_RESTART_RUNLIST: u32 = 0xa06f_0111;
/// `NVA06F_CTRL_CMD_STOP_CHANNEL` (`ctrla06fgpfifo.h:238`).
pub const CMD_STOP_CHANNEL: u32 = 0xa06f_0112;
/// `NVA06F_CTRL_CMD_GET_CONTEXT_ID` (`ctrla06fgpfifo.h:254`).
pub const CMD_GET_CONTEXT_ID: u32 = 0xa06f_0113;

/// `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_DEFAULT` (`ctrl906f.h:127`).
pub const RESET_REASON_DEFAULT: u32 = 0;
/// `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_VERIF` (`ctrl906f.h:128`).
pub const RESET_REASON_VERIF: u32 = 1;
/// `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_MMU_FLT` (`ctrl906f.h:129`).
pub const RESET_REASON_MMU_FLT: u32 = 2;
/// `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_KILL_PROCESS` (`ctrl906f.h:130`).
pub const RESET_REASON_KILL_PROCESS: u32 = 3;
/// `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_ENUM_MAX` (`ctrl906f.h:131`).
///
/// External callers must pass `reset_reason < RESET_REASON_ENUM_MAX`; otherwise
/// `kchannelCtrlCmdResetChannel_IMPL` (`kernel_channel.c:3061-3066`) returns
/// `NV_ERR_INVALID_PARAMETER` (`0x3b`).
pub const RESET_REASON_ENUM_MAX: u32 = 4;
/// `NV906F_CTRL_CMD_INTERNAL_RESET_CHANNEL_REASON_FAKE_ERROR` (`ctrl906f.h:136`).
pub const INTERNAL_RESET_REASON_FAKE_ERROR: u32 = 5;

/// `sizeof(NV906F_CTRL_CMD_RESET_CHANNEL_PARAMS)` (3 × `u32` + `NvBool` + 3 B tail pad).
pub const RESET_CHANNEL_PARAMS_BYTES: usize = 16;
/// `sizeof(NV906F_CTRL_CMD_GET_DEFER_RC_STATE_PARAMS)`.
pub const GET_DEFER_RC_STATE_PARAMS_BYTES: usize = 1;
/// `sizeof(NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS)`.
pub const GPFIFO_SCHEDULE_PARAMS_BYTES: usize = 3;
/// `sizeof(NVA06F_CTRL_BIND_PARAMS)`.
pub const BIND_PARAMS_BYTES: usize = 4;
/// `sizeof(NVA06F_CTRL_SET_ERROR_NOTIFIER_PARAMS)`.
pub const SET_ERROR_NOTIFIER_PARAMS_BYTES: usize = 1;
/// `sizeof(NVA06F_CTRL_RESTART_RUNLIST_PARAMS)`.
pub const RESTART_RUNLIST_PARAMS_BYTES: usize = 2;
/// `sizeof(NVA06F_CTRL_STOP_CHANNEL_PARAMS)`.
pub const STOP_CHANNEL_PARAMS_BYTES: usize = 1;
/// `sizeof(NVA06F_CTRL_GET_CONTEXT_ID_PARAMS)`.
pub const GET_CONTEXT_ID_PARAMS_BYTES: usize = 4;

/// Retry interval (ms) used by stock `621.47` (`140e7b900`) when `906F0102`
/// returns `NV_ERR_BUSY_RETRY` during `DxgkDdiResetEngine`.
pub const ENGINE_RESET_RETRY_STEP_MS: u32 = 5;

/// `NV906F_CTRL_CMD_RESET_CHANNEL_PARAMS` (`ctrl906f.h:143-148`, 16 bytes).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResetChannelParams {
    /// `+0x00`: `NV2080_ENGINE_TYPE_*` identifying the engine to reset.
    pub engine_id: u32,
    /// `+0x04`: Subdevice instance (0 on single-GPU).
    pub subdevice_instance: u32,
    /// `+0x08`: `NV906F_CTRL_CMD_RESET_CHANNEL_REASON_*`.
    pub reset_reason: u32,
    /// `+0x0c`: Whether an RC recovery is already pending on the subdevice.
    pub is_rc_pending: bool,
}

impl ResetChannelParams {
    pub const SIZE: usize = RESET_CHANNEL_PARAMS_BYTES;

    /// Builds a default-reason reset request for `DxgkDdiResetEngine` (`#165`).
    pub const fn for_engine_reset(engine_id: u32, subdevice_instance: u32) -> Self {
        Self {
            engine_id,
            subdevice_instance,
            reset_reason: RESET_REASON_DEFAULT,
            is_rc_pending: false,
        }
    }

    /// Validates `reset_reason` for an external (non-internal) caller, matching
    /// `kchannelCtrlCmdResetChannel_IMPL` (`kernel_channel.c:3061-3066`).
    pub const fn validate_external(&self) -> Result<(), NvStatus> {
        if self.reset_reason < RESET_REASON_ENUM_MAX {
            Ok(())
        } else {
            Err(NV_ERR_INVALID_PARAMETER)
        }
    }

    /// Validates `reset_reason` for an internal kernel caller (accepts external
    /// reasons `0..4` plus `INTERNAL_RESET_REASON_FAKE_ERROR = 5`, rejecting the
    /// `RESET_REASON_ENUM_MAX = 4` sentinel and out-of-range values).
    pub const fn validate_internal(&self) -> Result<(), NvStatus> {
        if self.reset_reason < RESET_REASON_ENUM_MAX
            || self.reset_reason == INTERNAL_RESET_REASON_FAKE_ERROR
        {
            Ok(())
        } else {
            Err(NV_ERR_INVALID_PARAMETER)
        }
    }

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0..4].copy_from_slice(&self.engine_id.to_le_bytes());
        out[4..8].copy_from_slice(&self.subdevice_instance.to_le_bytes());
        out[8..12].copy_from_slice(&self.reset_reason.to_le_bytes());
        out[12] = u8::from(self.is_rc_pending);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            engine_id: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            subdevice_instance: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            reset_reason: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            is_rc_pending: buf[12] != 0,
        })
    }
}

/// `NV906F_CTRL_CMD_GET_DEFER_RC_STATE_PARAMS` (`ctrl906f.h:171-173`, 1 byte).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GetDeferRcStateParams {
    pub defer_rc_pending: bool,
}

impl GetDeferRcStateParams {
    pub const SIZE: usize = GET_DEFER_RC_STATE_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [if self.defer_rc_pending { 1 } else { 0 }]
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            defer_rc_pending: buf[0] != 0,
        })
    }
}

/// `NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS` (`ctrla06fgpfifo.h:69-73`, 3 bytes).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GpfifoScheduleParams {
    /// `+0x00`: Enable and add channel to runlist (`true`) or disable/remove (`false`).
    pub enable: bool,
    /// `+0x01`: Do not schedule on runlist even when enabled.
    pub skip_submit: bool,
    /// `+0x02`: Do not enable even when scheduled.
    pub skip_enable: bool,
}

impl GpfifoScheduleParams {
    pub const SIZE: usize = GPFIFO_SCHEDULE_PARAMS_BYTES;

    /// Returns `true` for a valid flag combination.
    ///
    /// Per `ctrla06fgpfifo.h:57`, when `enable` is set, `skip_submit` and
    /// `skip_enable` cannot both be set simultaneously.
    pub const fn is_valid(&self) -> bool {
        !(self.enable && self.skip_submit && self.skip_enable)
    }

    pub const fn validate(&self) -> Result<(), NvStatus> {
        if self.is_valid() {
            Ok(())
        } else {
            Err(NvStatus::INVALID_ARGUMENT)
        }
    }

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [
            if self.enable { 1 } else { 0 },
            if self.skip_submit { 1 } else { 0 },
            if self.skip_enable { 1 } else { 0 },
        ]
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            enable: buf[0] != 0,
            skip_submit: buf[1] != 0,
            skip_enable: buf[2] != 0,
        })
    }
}

/// `NVA06F_CTRL_BIND_PARAMS` (`ctrla06fgpfifo.h:100-102`, 4 bytes).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BindParams {
    /// `+0x00`: `NV2080_ENGINE_TYPE_*` value to bind the channel to.
    pub engine_type: u32,
}

impl BindParams {
    pub const SIZE: usize = BIND_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        self.engine_type.to_le_bytes()
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            engine_type: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        })
    }
}

/// `NVA06F_CTRL_SET_ERROR_NOTIFIER_PARAMS` (`ctrla06fgpfifo.h:119-121`, 1 byte).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SetErrorNotifierParams {
    pub notify_each_channel_in_tsg: bool,
}

impl SetErrorNotifierParams {
    pub const SIZE: usize = SET_ERROR_NOTIFIER_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [if self.notify_each_channel_in_tsg {
            1
        } else {
            0
        }]
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            notify_each_channel_in_tsg: buf[0] != 0,
        })
    }
}

/// `NVA06F_CTRL_RESTART_RUNLIST_PARAMS` (`ctrla06fgpfifo.h:212-215`, 2 bytes).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RestartRunlistParams {
    pub force_restart: bool,
    pub bypass_wait: bool,
}

impl RestartRunlistParams {
    pub const SIZE: usize = RESTART_RUNLIST_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [
            if self.force_restart { 1 } else { 0 },
            if self.bypass_wait { 1 } else { 0 },
        ]
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            force_restart: buf[0] != 0,
            bypass_wait: buf[1] != 0,
        })
    }
}

/// `NVA06F_CTRL_STOP_CHANNEL_PARAMS` (`ctrla06fgpfifo.h:242-244`, 1 byte).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StopChannelParams {
    pub immediate: bool,
}

impl StopChannelParams {
    pub const SIZE: usize = STOP_CHANNEL_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [if self.immediate { 1 } else { 0 }]
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            immediate: buf[0] != 0,
        })
    }
}

/// `NVA06F_CTRL_GET_CONTEXT_ID_PARAMS` (`ctrla06fgpfifo.h:258-260`, 4 bytes).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GetContextIdParams {
    pub context_id: u32,
}

impl GetContextIdParams {
    pub const SIZE: usize = GET_CONTEXT_ID_PARAMS_BYTES;

    pub const fn encode(&self) -> [u8; Self::SIZE] {
        self.context_id.to_le_bytes()
    }

    pub const fn decode(buf: &[u8]) -> Result<Self, NvStatus> {
        if buf.len() != Self::SIZE {
            return Err(NV_ERR_INVALID_PARAM_STRUCT);
        }
        Ok(Self {
            context_id: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        })
    }
}

/// Returns the exact SDK parameter-block byte size for the channel reset,
/// scheduling, and recovery controls defined in this module.
pub const fn expected_param_size(cmd: u32) -> Option<usize> {
    match cmd {
        CMD_RESET_CHANNEL => Some(RESET_CHANNEL_PARAMS_BYTES),
        CMD_GET_DEFER_RC_STATE => Some(GET_DEFER_RC_STATE_PARAMS_BYTES),
        CMD_GPFIFO_SCHEDULE => Some(GPFIFO_SCHEDULE_PARAMS_BYTES),
        CMD_BIND => Some(BIND_PARAMS_BYTES),
        CMD_SET_ERROR_NOTIFIER => Some(SET_ERROR_NOTIFIER_PARAMS_BYTES),
        CMD_RESTART_RUNLIST => Some(RESTART_RUNLIST_PARAMS_BYTES),
        CMD_STOP_CHANNEL => Some(STOP_CHANNEL_PARAMS_BYTES),
        CMD_GET_CONTEXT_ID => Some(GET_CONTEXT_ID_PARAMS_BYTES),
        _ => None,
    }
}

/// Validates parameter length and external-caller invariants for any control
/// handled by this module. Returns `Ok(true)` if `cmd` belongs to this module
/// and passed validation, `Ok(false)` if `cmd` is unrelated, or `Err(status)`
/// on malformed length or rejected input fields.
pub fn validate_external_control(cmd: u32, params: &[u8]) -> Result<bool, NvStatus> {
    let Some(expected) = expected_param_size(cmd) else {
        return Ok(false);
    };
    if params.len() != expected {
        return Err(NV_ERR_INVALID_PARAM_STRUCT);
    }
    match cmd {
        CMD_RESET_CHANNEL => ResetChannelParams::decode(params)?.validate_external()?,
        CMD_GPFIFO_SCHEDULE => GpfifoScheduleParams::decode(params)?.validate()?,
        _ => {}
    }
    Ok(true)
}

/// Returns `true` when `NV906F_CTRL_CMD_RESET_CHANNEL` should be retried after
/// `ENGINE_RESET_RETRY_STEP_MS` (stock `621.47` `140e7b900`).
pub const fn should_retry_reset(status: NvStatus) -> bool {
    status.0 == NV_ERR_BUSY_RETRY.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_channel_round_trips_and_enforces_reason_bounds() {
        let params = ResetChannelParams {
            engine_id: 0x01,
            subdevice_instance: 0,
            reset_reason: RESET_REASON_KILL_PROCESS,
            is_rc_pending: true,
        };
        params.validate_external().unwrap();
        params.validate_internal().unwrap();

        let bytes = params.encode();
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[0..4], &1u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &0u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &3u32.to_le_bytes());
        assert_eq!(bytes[12], 1);
        assert_eq!(&bytes[13..16], &[0, 0, 0]);
        assert_eq!(ResetChannelParams::decode(&bytes).unwrap(), params);

        // Non-zero pad bytes and non-1 NvBool decode cleanly.
        let mut raw = bytes;
        raw[12] = 0x7f;
        raw[13..16].copy_from_slice(&[0xaa, 0xbb, 0xcc]);
        assert_eq!(ResetChannelParams::decode(&raw).unwrap(), params);

        // External callers reject reason >= ENUM_MAX with NV_ERR_INVALID_PARAMETER (0x3b).
        for reason in [
            RESET_REASON_ENUM_MAX,
            INTERNAL_RESET_REASON_FAKE_ERROR,
            u32::MAX,
        ] {
            let p = ResetChannelParams {
                reset_reason: reason,
                ..params
            };
            assert_eq!(p.validate_external(), Err(NV_ERR_INVALID_PARAMETER));
            assert_eq!(
                validate_external_control(CMD_RESET_CHANNEL, &p.encode()),
                Err(NV_ERR_INVALID_PARAMETER)
            );
        }

        // Internal callers allow FAKE_ERROR (5) but still reject sentinel 4 and >= 6.
        let fake = ResetChannelParams {
            reset_reason: INTERNAL_RESET_REASON_FAKE_ERROR,
            ..params
        };
        assert_eq!(fake.validate_internal(), Ok(()));
        assert_eq!(
            ResetChannelParams {
                reset_reason: RESET_REASON_ENUM_MAX,
                ..params
            }
            .validate_internal(),
            Err(NV_ERR_INVALID_PARAMETER)
        );
        assert_eq!(
            ResetChannelParams {
                reset_reason: 6,
                ..params
            }
            .validate_internal(),
            Err(NV_ERR_INVALID_PARAMETER)
        );

        let eng = ResetChannelParams::for_engine_reset(0x14, 0);
        assert_eq!(eng.engine_id, 0x14);
        assert_eq!(eng.subdevice_instance, 0);
        assert_eq!(eng.reset_reason, RESET_REASON_DEFAULT);
        assert!(!eng.is_rc_pending);
        assert_eq!(eng.validate_external(), Ok(()));
    }

    #[test]
    fn gpfifo_schedule_enforces_enable_skip_invariant() {
        for enable in [false, true] {
            for skip_submit in [false, true] {
                for skip_enable in [false, true] {
                    let p = GpfifoScheduleParams {
                        enable,
                        skip_submit,
                        skip_enable,
                    };
                    let raw = p.encode();
                    assert_eq!(GpfifoScheduleParams::decode(&raw).unwrap(), p);
                    if enable && skip_submit && skip_enable {
                        assert!(!p.is_valid());
                        assert_eq!(p.validate(), Err(NvStatus::INVALID_ARGUMENT));
                        assert_eq!(
                            validate_external_control(CMD_GPFIFO_SCHEDULE, &raw),
                            Err(NvStatus::INVALID_ARGUMENT)
                        );
                    } else {
                        assert!(p.is_valid());
                        assert_eq!(p.validate(), Ok(()));
                        assert_eq!(
                            validate_external_control(CMD_GPFIFO_SCHEDULE, &raw),
                            Ok(true)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn remaining_channel_controls_round_trip_and_check_sizes() {
        let defer = GetDeferRcStateParams {
            defer_rc_pending: true,
        };
        assert_eq!(
            GetDeferRcStateParams::decode(&defer.encode()).unwrap(),
            defer
        );
        assert_eq!(
            GetDeferRcStateParams::decode(&[]),
            Err(NV_ERR_INVALID_PARAM_STRUCT)
        );

        let bind = BindParams {
            engine_type: 0x0000_0001,
        };
        assert_eq!(BindParams::decode(&bind.encode()).unwrap(), bind);
        assert_eq!(
            BindParams::decode(&[0; 3]),
            Err(NV_ERR_INVALID_PARAM_STRUCT)
        );

        let notif = SetErrorNotifierParams {
            notify_each_channel_in_tsg: true,
        };
        assert_eq!(
            SetErrorNotifierParams::decode(&notif.encode()).unwrap(),
            notif
        );

        let restart = RestartRunlistParams {
            force_restart: true,
            bypass_wait: false,
        };
        assert_eq!(restart.encode(), [1, 0]);
        assert_eq!(
            RestartRunlistParams::decode(&restart.encode()).unwrap(),
            restart
        );
        assert_eq!(
            RestartRunlistParams::decode(&[1]),
            Err(NV_ERR_INVALID_PARAM_STRUCT)
        );

        let stop = StopChannelParams { immediate: true };
        assert_eq!(StopChannelParams::decode(&stop.encode()).unwrap(), stop);

        let ctx = GetContextIdParams {
            context_id: 0x1234_5678,
        };
        assert_eq!(GetContextIdParams::decode(&ctx.encode()).unwrap(), ctx);

        // Size-table coverage and unrelated commands.
        assert_eq!(expected_param_size(CMD_RESET_CHANNEL), Some(16));
        assert_eq!(expected_param_size(CMD_GET_DEFER_RC_STATE), Some(1));
        assert_eq!(expected_param_size(CMD_GPFIFO_SCHEDULE), Some(3));
        assert_eq!(expected_param_size(CMD_BIND), Some(4));
        assert_eq!(expected_param_size(CMD_SET_ERROR_NOTIFIER), Some(1));
        assert_eq!(expected_param_size(CMD_RESTART_RUNLIST), Some(2));
        assert_eq!(expected_param_size(CMD_STOP_CHANNEL), Some(1));
        assert_eq!(expected_param_size(CMD_GET_CONTEXT_ID), Some(4));
        assert_eq!(expected_param_size(0x906f_0101), None);

        assert_eq!(validate_external_control(0x906f_0101, &[0; 16]), Ok(false));
        assert_eq!(
            validate_external_control(CMD_RESET_CHANNEL, &[0; 12]),
            Err(NV_ERR_INVALID_PARAM_STRUCT)
        );
        assert_eq!(
            validate_external_control(CMD_BIND, &bind.encode()),
            Ok(true)
        );
        assert!(should_retry_reset(NV_ERR_BUSY_RETRY));
        assert!(!should_retry_reset(NvStatus::OK));
        assert!(!should_retry_reset(NvStatus::TIMEOUT));
    }
}
