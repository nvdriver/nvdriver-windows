//! GSP-RM to host events of the R620 firmware line, as the 621.47 host
//! dispatcher (1401b1e70) reads them.
//!
//! Only what the host itself must do is modelled. Delivery to RM event
//! objects (POST_EVENT, the notifier fan-outs of RC_TRIGGERED) has no
//! receiver here: no user-mode client of 621.47 was seen to allocate an
//! RM event object, and every channel is created by this driver with the
//! "no error notifier" flag.

use super::gsp_rpc::event;

/// One member of a C structure (`offset`/`size` in bytes; `count` 0 for a flexible array).
pub struct Field {
    pub name: &'static str,
    pub offset: u32,
    pub size: u32,
    pub count: u32,
}

/// A C structure of the release (`sizeof` is `bytes`).
pub struct Struct {
    pub name: &'static str,
    pub bytes: u32,
    pub fields: &'static [Field],
}

/// One `case` of `_kgspProcessRpcEvent`: the event, the handler it calls and the structure the
/// handler reads (`""`: none; `handler` `""`: listed without a handler, e.g. `GSP_INIT_DONE`).
pub struct Dispatch {
    pub event: u32,
    pub name: &'static str,
    pub handler: &'static str,
    pub structure: &'static str,
}

/// The GSP-RM RPC interface of one release (`tools/gsp_rpc_profile.py`).
pub struct RpcAbi {
    pub release: &'static str,
    pub num_functions: u32,
    pub num_events: u32,
    /// `NV_VGPU_MSG_FUNCTION_*` (name without the prefix, number).
    pub functions: &'static [(&'static str, u32)],
    /// `NV_VGPU_MSG_EVENT_*`.
    pub events: &'static [(&'static str, u32)],
    pub dispatch: &'static [Dispatch],
    /// The events `_kgspProcessRpcEvent` processes while polling at boot without the API lock.
    pub bootup_unlocked: &'static [u32],
    /// `OS_BUG_CHECK_BUGCODE_STR`: the text `osBugCheck` panics with, by bug code (`TRIGGER_BUGCHECK`).
    pub bugcodes: &'static [&'static str],
    /// `GPU_RECOVERY_EVENT_TYPE` (name without the prefix, value): numbered per release.
    pub recovery_types: &'static [(&'static str, u32)],
    /// What `kgspInitRm` sends once GSP-RM answers.
    pub boot: Boot,
    pub layouts: &'static [Struct],
}

/// What `kgspInitRm` sends once GSP-RM answers, with its default values (`tools/gsp_rpc_profile.py`).
pub struct Boot {
    /// `NV_RM_RPC_SET_GUEST_SYSTEM_INFO` before `GET_GSP_STATIC_INFO`.
    pub guest_system_info: bool,
    /// `VGX_MAJOR_VERSION_NUMBER`, `VGX_MINOR_VERSION_NUMBER` (`vgpu_version.h`).
    pub vgx_version: (u32, u32),
    /// `INIT_GSP_TRACE_CRASH_BUFFER`: records per RATS buffer; 0 when the release does not send it.
    pub trace_records: u32,
    /// `sizeof` one RATS record.
    pub trace_record_bytes: u32,
}

/// `a == b` for names, through [`crate::le::idx::eq`] (avoids `memcmp` libcalls in kernel builds).
pub fn name_eq(a: &str, b: &str) -> bool {
    crate::le::idx::eq(a.as_bytes(), b.as_bytes())
}

/// `name` is `prefix` followed by `_v` and more ([`RpcAbi::request`]).
fn versioned_of(name: &str, prefix: &str) -> bool {
    let b = name.as_bytes();
    let p = prefix.as_bytes();
    let Some(end) = p.len().checked_add(2) else {
        return false;
    };
    b.len() > end
        && crate::le::idx::eq(&b[..p.len()], p)
        && crate::le::idx::eq(&b[p.len()..end], b"_v")
}

impl Struct {
    pub fn field(&self, name: &str) -> Option<&'static Field> {
        self.fields.iter().find(|f| name_eq(f.name, name))
    }
}

impl RpcAbi {
    pub fn function(&self, name: &str) -> Option<u32> {
        self.functions
            .iter()
            .find(|f| name_eq(f.0, name))
            .map(|f| f.1)
    }

    pub fn event(&self, name: &str) -> Option<u32> {
        self.events.iter().find(|e| name_eq(e.0, name)).map(|e| e.1)
    }

    /// The event's name (`NV_VGPU_MSG_EVENT_<name>`) in this release.
    pub fn event_name(&self, id: u32) -> Option<&'static str> {
        self.events.iter().find(|e| e.1 == id).map(|e| e.0)
    }

    /// The `_kgspProcessRpcEvent` case of event `id`.
    pub fn dispatched(&self, id: u32) -> Option<&'static Dispatch> {
        self.dispatch.iter().find(|d| d.event == id)
    }

    pub fn layout(&self, name: &str) -> Option<&'static Struct> {
        self.layouts.iter().find(|s| name_eq(s.name, name))
    }

    /// The request structure `rpc_<prefix>_v*` of this release.
    pub fn request(&self, prefix: &str) -> Option<&'static Struct> {
        self.layouts.iter().find(|s| versioned_of(s.name, prefix))
    }

    /// The `GPU_RECOVERY_EVENT_TYPE` member `value` names in this release.
    pub fn recovery_type(&self, value: u32) -> Option<&'static str> {
        self.recovery_types
            .iter()
            .find(|r| r.1 == value)
            .map(|r| r.0)
    }

    /// `osBugCheck`: a code past the table is `OS_BUG_CHECK_BUGCODE_UNKNOWN` (0).
    pub fn bugcode(&self, code: u32) -> &'static str {
        let i = if (code as usize) < self.bugcodes.len() {
            code as usize
        } else {
            0
        };
        self.bugcodes.get(i).copied().unwrap_or("Unknown Error")
    }

    pub fn is_bootup_unlocked(&self, id: u32) -> bool {
        self.bootup_unlocked.contains(&id)
    }
}

/// Names of the events, from the 621.47 name table (141211fb0, indexed
/// by `function - F16h`). `None` for an id the table does not hold.
pub const fn name_620(function: u32) -> Option<&'static str> {
    Some(match function {
        0x1001 => "GSP_INIT_DONE",
        0x1002 => "GSP_RUN_CPU_SEQUENCER",
        0x1003 => "POST_EVENT",
        0x1004 => "RC_TRIGGERED",
        0x1005 => "MMU_FAULT_QUEUED",
        0x1006 => "OS_ERROR_LOG",
        0x1007 => "RG_LINE_INTR",
        0x1008 => "GPUACCT_PERFMON_UTIL_SAMPLES",
        0x1009 => "SIM_READ",
        0x100a => "SIM_WRITE",
        0x100b => "SEMAPHORE_SCHEDULE_CALLBACK",
        0x100c => "UCODE_LIBOS_PRINT",
        0x100d => "VGPU_GSP_PLUGIN_TRIGGERED",
        0x100e => "PERF_GPU_BOOST_SYNC_LIMITS_CALLBACK",
        0x100f => "PERF_BRIDGELESS_INFO_UPDATE",
        0x1010 => "VGPU_CONFIG",
        0x1011 => "DISPLAY_MODESET",
        0x1012 => "EXTDEV_INTR_SERVICE",
        0x1013 => "NVLINK_INBAND_RECEIVED_DATA_256",
        0x1014 => "NVLINK_INBAND_RECEIVED_DATA_512",
        0x1015 => "NVLINK_INBAND_RECEIVED_DATA_1024",
        0x1016 => "NVLINK_INBAND_RECEIVED_DATA_2048",
        0x1017 => "NVLINK_INBAND_RECEIVED_DATA_4096",
        0x1018 => "TIMED_SEMAPHORE_RELEASE",
        0x1019 => "NVLINK_IS_GPU_DEGRADED",
        0x101a => "PFM_REQ_HNDLR_STATE_SYNC_CALLBACK",
        0x101b => "NVLINK_FAULT_UP",
        0x101c => "GSP_LOCKDOWN_NOTICE",
        0x101d => "MIG_CI_CONFIG_UPDATE",
        0x101e => "UPDATE_GSP_TRACE",
        0x101f => "NVLINK_FATAL_ERROR_RECOVERY",
        0x1020 => "GSP_POST_NOCAT_RECORD",
        0x1021 => "FECS_ERROR",
        0x1022 => "RECOVERY_ACTION",
        0x1023 => "TRIGGER_BUGCHECK",
        0x1024 => "BIND_BAR2",
        0x1025 => "FORCED_DRIVER_SHUTDOWN",
        0x1026 => "GSP_LOAD_EXEC_GENERIC_BOOTLOADER",
        0x1027 => "GSP_LOAD_EXEC_HS_BINARY",
        0x1028 => "UPDATE_GRID_DISPLAYLESS_PARAMS",
        0x1029 => "PMU_HALTED",
        0x102a => "ECC_POSSIBLE_ERR_FAST_PATH",
        0x102b => "NVLINK_TRAFFIC_QUIESCE_NOTIFY",
        0x102c => "GPU_GFM_STATE_CHANGE",
        0x102d => "NVLINK_ABM_FABRIC_HEALTH_MASK_UPDATE",
        _ => return None,
    })
}

/// Whether the 621.47 dispatcher has a handler for the event. The others
/// in the accepted range only produce its "unhandled event" record
/// (jump table 1401b2b90; 1001h and 1002h are consumed by the waits that
/// expect them).
pub const fn handled_620(function: u32) -> bool {
    matches!(function, 0x1003..=0x102d)
        && !matches!(
            function,
            0x1005 | 0x1007 | 0x100d | 0x1011 | 0x1026 | 0x1027
        )
}

/// The events that pass while the host waits for function 10001h or
/// 10005h (byte map 1401b2b70); every other one is dropped there.
pub const fn passes_restricted_620(function: u32) -> bool {
    matches!(
        function,
        0x1006 | 0x100c | 0x101a | 0x101c | 0x1020 | 0x1024
    )
}

/// `NV01_EVENT_KERNEL_CALLBACK_EX` class ID (`cl0005.h`).
pub const NV01_EVENT_KERNEL_CALLBACK_EX: u32 = 0x007e;
/// Wire size of `NV0005_ALLOC_PARAMETERS` (`cl0005.h:40-47`).
pub const NV0005_ALLOC_PARAMETERS_BYTES: usize = 24;
/// `NV2080_NOTIFIERS_HOTPLUG` (`cl2080_notification.h:37`).
pub const NV2080_NOTIFIERS_HOTPLUG: u32 = 1;
/// `NV2080_NOTIFIERS_RC_ERROR` (`cl2080_notification.h:74`).
pub const NV2080_NOTIFIERS_RC_ERROR: u32 = 37;
/// `NV2080_NOTIFIERS_HOTPLUG_PROCESSING_COMPLETE` (`cl2080_notification.h:158`).
pub const NV2080_NOTIFIERS_HOTPLUG_PROCESSING_COMPLETE: u32 = 120;
/// `NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION` (`ctrl2080event.h:79`).
pub const NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION: u32 = 0x2080_0301;
/// Wire size of `NV2080_CTRL_EVENT_SET_NOTIFICATION_PARAMS` (`ctrl2080event.h:83-89`).
pub const NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES: usize = 20;
/// `NV2080_CTRL_EVENT_SET_NOTIFICATION_ACTION_DISABLE`.
pub const EVENT_ACTION_DISABLE: u32 = 0;
/// `NV2080_CTRL_EVENT_SET_NOTIFICATION_ACTION_SINGLE`.
pub const EVENT_ACTION_SINGLE: u32 = 1;
/// `NV2080_CTRL_EVENT_SET_NOTIFICATION_ACTION_REPEAT`.
pub const EVENT_ACTION_REPEAT: u32 = 2;
/// Fixed prefix of `rpc_post_event_v17_00` before `eventData[]` (offset 29; `sizeof` with
/// trailing C struct padding is 32).
pub const POST_EVENT_MIN_BYTES: usize = 29;

/// Encodes `NV0005_ALLOC_PARAMETERS` (24 B: `hParentClient`, `hSrcResource`, `hClass`,
/// `notifyIndex`, aligned `u64 data`; `cl0005.h:40-47`).
pub const fn encode_event_alloc_params(
    parent_client: u32,
    src_resource: u32,
    class: u32,
    notify_index: u32,
    data: u64,
) -> [u8; NV0005_ALLOC_PARAMETERS_BYTES] {
    let mut out = [0u8; NV0005_ALLOC_PARAMETERS_BYTES];
    let c = parent_client.to_le_bytes();
    let s = src_resource.to_le_bytes();
    let k = class.to_le_bytes();
    let n = notify_index.to_le_bytes();
    let d = data.to_le_bytes();
    out[0] = c[0];
    out[1] = c[1];
    out[2] = c[2];
    out[3] = c[3];
    out[4] = s[0];
    out[5] = s[1];
    out[6] = s[2];
    out[7] = s[3];
    out[8] = k[0];
    out[9] = k[1];
    out[10] = k[2];
    out[11] = k[3];
    out[12] = n[0];
    out[13] = n[1];
    out[14] = n[2];
    out[15] = n[3];
    out[16] = d[0];
    out[17] = d[1];
    out[18] = d[2];
    out[19] = d[3];
    out[20] = d[4];
    out[21] = d[5];
    out[22] = d[6];
    out[23] = d[7];
    out
}

/// Encodes `NV2080_CTRL_EVENT_SET_NOTIFICATION_PARAMS` (20 B: `+0x00 event`, `+0x04 action`,
/// `+0x08 bNotifyState`, `+0x0c info32`, `+0x10 info16`; `ctrl2080event.h:83-89`).
pub const fn encode_event_set_notification(
    event: u32,
    action: u32,
    notify_state: bool,
    info32: u32,
    info16: u16,
) -> [u8; NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES] {
    let mut out = [0u8; NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES];
    let e = event.to_le_bytes();
    let a = action.to_le_bytes();
    let i32_b = info32.to_le_bytes();
    let i16_b = info16.to_le_bytes();
    out[0] = e[0];
    out[1] = e[1];
    out[2] = e[2];
    out[3] = e[3];
    out[4] = a[0];
    out[5] = a[1];
    out[6] = a[2];
    out[7] = a[3];
    out[8] = notify_state as u8;
    out[12] = i32_b[0];
    out[13] = i32_b[1];
    out[14] = i32_b[2];
    out[15] = i32_b[3];
    out[16] = i16_b[0];
    out[17] = i16_b[1];
    out
}

/// The part of an event the host keeps or reports. Events with their own
/// decoder (RC_TRIGGERED) or without a payload the host reads are `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event620<'a> {
    /// `1003h` (`rpc_post_event_v17_00`): event posted by GSP-RM to a registered RM event object.
    PostEvent {
        client: u32,
        event: u32,
        notify_index: u32,
        data: u32,
        info16: u16,
        status: u32,
        notify_list: bool,
        event_data: &'a [u8],
    },
    /// 1006h. `words` are the two dwords after the two leading ones (the
    /// channel and its runlist, FFFFFFFFh for none); `text` ends at the
    /// first NUL.
    OsErrorLog {
        exception: u32,
        previous: u32,
        words: [u32; 2],
        text: &'a [u8],
    },
    /// 101Ch: the host stores payload byte 0.
    Lockdown {
        engaging: bool,
    },
    /// 1021h.
    FecsError {
        gr: u32,
        kind: u8,
    },
    /// 1022h: type 0 to 4 and a flag.
    RecoveryAction {
        kind: u32,
        value: bool,
    },
    /// 1023h: the code the firmware asks a bugcheck for.
    TriggerBugcheck {
        code: u32,
    },
    /// The payload is shorter than what the handler reads.
    Truncated,
    Other,
}

fn dword(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// `payload` is what follows the 32-byte RPC header.
pub fn decode_620(function: u32, payload: &[u8]) -> Event620<'_> {
    let decoded = match function {
        event::POST_EVENT => (|| {
            let data_size = dword(payload, 24)? as usize;
            let notify_list = *payload.get(28)? != 0;
            let end = POST_EVENT_MIN_BYTES.checked_add(data_size)?;
            let event_data = payload.get(POST_EVENT_MIN_BYTES..end)?;
            let info16_bytes = payload.get(16..18)?;
            Some(Event620::PostEvent {
                client: dword(payload, 0)?,
                event: dword(payload, 4)?,
                notify_index: dword(payload, 8)?,
                data: dword(payload, 12)?,
                info16: u16::from_le_bytes([info16_bytes[0], info16_bytes[1]]),
                status: dword(payload, 20)?,
                notify_list,
                event_data,
            })
        })(),
        event::OS_ERROR_LOG => (|| {
            let text = payload.get(16..)?;
            let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            Some(Event620::OsErrorLog {
                exception: dword(payload, 0)?,
                previous: dword(payload, 4)?,
                words: [dword(payload, 8)?, dword(payload, 12)?],
                text: &text[..end.min(256)],
            })
        })(),
        event::GSP_LOCKDOWN_NOTICE => payload
            .first()
            .map(|&b| Event620::Lockdown { engaging: b != 0 }),
        event::FECS_ERROR => (|| {
            Some(Event620::FecsError {
                gr: dword(payload, 0)?,
                kind: *payload.get(4)?,
            })
        })(),
        event::RECOVERY_ACTION => (|| {
            Some(Event620::RecoveryAction {
                kind: dword(payload, 0)?,
                value: *payload.get(4)? != 0,
            })
        })(),
        event::TRIGGER_BUGCHECK => dword(payload, 0).map(|code| Event620::TriggerBugcheck { code }),
        _ => return Event620::Other,
    };
    decoded.unwrap_or(Event620::Truncated)
}

/// What RECOVERY_ACTION events have asked for since the firmware started.
/// The type numbers are those of the R620 line: 0 refresh, 1 drain P2P,
/// 2 operating-system reboot, 3 system reboot, 4 bus reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecoveryFlags {
    pub drain_p2p: bool,
    pub os_reboot: bool,
    pub system_reboot: bool,
    pub bus_reset: bool,
}

impl RecoveryFlags {
    pub const fn new() -> Self {
        Self {
            drain_p2p: false,
            os_reboot: false,
            system_reboot: false,
            bus_reset: false,
        }
    }

    /// Returns false for a type outside 0 to 4, which changes nothing.
    pub fn apply(&mut self, kind: u32, value: bool) -> bool {
        match kind {
            0 => {}
            1 => self.drain_p2p = value,
            2 => self.os_reboot = value,
            3 => self.system_reboot = value,
            4 => self.bus_reset = value,
            _ => return false,
        }
        true
    }

    /// The value `NV2080_CTRL_CMD_GPU_GET_RECOVERY_ACTION` reports for
    /// these flags: system reboot 7, operating-system reboot 2, bus
    /// reset 6, drain P2P 3, none 0.
    pub const fn action(self) -> u32 {
        if self.system_reboot {
            7
        } else if self.os_reboot {
            2
        } else if self.bus_reset {
            6
        } else if self.drain_p2p {
            3
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cover_the_accepted_range_only() {
        for id in 0x1001..=0x102d {
            assert!(name_620(id).is_some(), "{id:#x}");
        }
        assert_eq!(name_620(0x1000), None);
        assert_eq!(name_620(event::NUM_EVENTS_620), None);
        assert_eq!(name_620(event::PMU_HALTED), Some("PMU_HALTED"));
        assert_eq!(name_620(event::RC_TRIGGERED), Some("RC_TRIGGERED"));
    }

    #[test]
    fn dispatcher_sets() {
        let unhandled = [
            0x1001, 0x1002, 0x1005, 0x1007, 0x100d, 0x1011, 0x1026, 0x1027,
        ];
        for id in 0x1001..=0x102d {
            assert_eq!(handled_620(id), !unhandled.contains(&id), "{id:#x}");
        }
        assert!(!handled_620(0x102e));
        let pass: [u32; 6] = [0x1006, 0x100c, 0x101a, 0x101c, 0x1020, 0x1024];
        for id in 0x1001..=0x102d {
            assert_eq!(passes_restricted_620(id), pass.contains(&id), "{id:#x}");
        }
    }

    #[test]
    fn os_error_log() {
        let mut p = [0u8; 272];
        p[0..4].copy_from_slice(&79u32.to_le_bytes());
        p[8..12].copy_from_slice(&5u32.to_le_bytes());
        p[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        p[16..21].copy_from_slice(b"fell ");
        assert_eq!(
            decode_620(event::OS_ERROR_LOG, &p),
            Event620::OsErrorLog {
                exception: 79,
                previous: 0,
                words: [5, u32::MAX],
                text: b"fell ",
            }
        );
        // No terminator: the text ends with the payload.
        assert_eq!(
            decode_620(event::OS_ERROR_LOG, &p[..19]),
            Event620::OsErrorLog {
                exception: 79,
                previous: 0,
                words: [5, u32::MAX],
                text: b"fel",
            }
        );
        assert_eq!(
            decode_620(event::OS_ERROR_LOG, &p[..15]),
            Event620::Truncated
        );
    }

    #[test]
    fn small_events() {
        assert_eq!(
            decode_620(event::GSP_LOCKDOWN_NOTICE, &[1]),
            Event620::Lockdown { engaging: true }
        );
        assert_eq!(
            decode_620(event::GSP_LOCKDOWN_NOTICE, &[0, 9]),
            Event620::Lockdown { engaging: false }
        );
        assert_eq!(
            decode_620(event::GSP_LOCKDOWN_NOTICE, &[]),
            Event620::Truncated
        );
        assert_eq!(
            decode_620(event::RECOVERY_ACTION, &[4, 0, 0, 0, 1, 0, 0, 0]),
            Event620::RecoveryAction {
                kind: 4,
                value: true
            }
        );
        assert_eq!(
            decode_620(event::RECOVERY_ACTION, &[4, 0, 0, 0]),
            Event620::Truncated
        );
        assert_eq!(
            decode_620(event::TRIGGER_BUGCHECK, &[3, 0, 0, 0]),
            Event620::TriggerBugcheck { code: 3 }
        );
        assert_eq!(
            decode_620(event::FECS_ERROR, &[0, 0, 0, 0, 2, 0, 0, 0]),
            Event620::FecsError { gr: 0, kind: 2 }
        );
        assert_eq!(decode_620(event::PMU_HALTED, &[]), Event620::Other);
        assert_eq!(decode_620(event::RC_TRIGGERED, &[0; 64]), Event620::Other);
    }

    #[test]
    fn recovery_flags() {
        let mut f = RecoveryFlags::new();
        assert_eq!(f.action(), 0);
        assert!(f.apply(0, true));
        assert_eq!(f, RecoveryFlags::new());
        assert!(f.apply(1, true));
        assert_eq!(f.action(), 3);
        assert!(f.apply(4, true));
        assert_eq!(f.action(), 6);
        assert!(f.apply(2, true));
        assert_eq!(f.action(), 2);
        assert!(f.apply(3, true));
        assert_eq!(f.action(), 7);
        assert!(f.apply(3, false));
        assert!(f.apply(2, false));
        assert!(f.apply(4, false));
        assert_eq!(f.action(), 3);
        assert!(!f.apply(5, true));
        assert_eq!(f.action(), 3);
    }

    #[test]
    fn post_event_decode_and_truncation() {
        let mut p = [0u8; 33];
        p[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
        p[4..8].copy_from_slice(&0x007e_0001u32.to_le_bytes());
        p[8..12].copy_from_slice(&NV2080_NOTIFIERS_HOTPLUG.to_le_bytes());
        p[12..16].copy_from_slice(&0x0000_0004u32.to_le_bytes());
        p[16..18].copy_from_slice(&0x1234u16.to_le_bytes());
        p[20..24].copy_from_slice(&0x0000_0000u32.to_le_bytes());
        p[24..28].copy_from_slice(&4u32.to_le_bytes());
        p[28] = 1;
        p[29..33].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);

        assert_eq!(
            decode_620(event::POST_EVENT, &p),
            Event620::PostEvent {
                client: 0xc1d0_0001,
                event: 0x007e_0001,
                notify_index: NV2080_NOTIFIERS_HOTPLUG,
                data: 4,
                info16: 0x1234,
                status: 0,
                notify_list: true,
                event_data: &[0xde, 0xad, 0xbe, 0xef],
            }
        );

        // Zero-length eventData with 32-byte padded struct succeeds.
        p[24..28].copy_from_slice(&0u32.to_le_bytes());
        p[28] = 0;
        assert_eq!(
            decode_620(event::POST_EVENT, &p[..32]),
            Event620::PostEvent {
                client: 0xc1d0_0001,
                event: 0x007e_0001,
                notify_index: NV2080_NOTIFIERS_HOTPLUG,
                data: 4,
                info16: 0x1234,
                status: 0,
                notify_list: false,
                event_data: &[],
            }
        );

        // Header shorter than 29 bytes or eventDataSize exceeding payload -> Truncated.
        assert_eq!(decode_620(event::POST_EVENT, &p[..28]), Event620::Truncated);
        p[24..28].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(decode_620(event::POST_EVENT, &p), Event620::Truncated);
        p[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_620(event::POST_EVENT, &p), Event620::Truncated);
    }

    #[test]
    fn hotplug_event_encoders_match_sdk_layouts() {
        let alloc = encode_event_alloc_params(
            0xc1d0_0007,
            0,
            NV01_EVENT_KERNEL_CALLBACK_EX,
            NV2080_NOTIFIERS_HOTPLUG,
            0x1122_3344_5566_7788,
        );
        assert_eq!(alloc.len(), 24);
        assert_eq!(dword(&alloc, 0), Some(0xc1d0_0007));
        assert_eq!(dword(&alloc, 4), Some(0));
        assert_eq!(dword(&alloc, 8), Some(0x007e));
        assert_eq!(dword(&alloc, 12), Some(1));
        assert_eq!(
            u64::from_le_bytes(alloc[16..24].try_into().unwrap()),
            0x1122_3344_5566_7788
        );

        let notify = encode_event_set_notification(
            NV2080_NOTIFIERS_HOTPLUG,
            EVENT_ACTION_REPEAT,
            true,
            0xabcd_ef01,
            0x5678,
        );
        assert_eq!(notify.len(), 20);
        assert_eq!(dword(&notify, 0), Some(1));
        assert_eq!(dword(&notify, 4), Some(2));
        assert_eq!(notify[8], 1);
        assert_eq!(&notify[9..12], &[0, 0, 0]);
        assert_eq!(dword(&notify, 12), Some(0xabcd_ef01));
        assert_eq!(u16::from_le_bytes([notify[16], notify[17]]), 0x5678);
        assert_eq!(&notify[18..20], &[0, 0]);
    }
}
