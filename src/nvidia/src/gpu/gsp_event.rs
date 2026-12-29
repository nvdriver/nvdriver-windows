//! GSP-RM to host events of the R620 firmware line, as the 621.47 host
//! dispatcher (1401b1e70) reads them.
//!
//! Only what the host itself must do is modelled. Delivery to RM event
//! objects (POST_EVENT, the notifier fan-outs of RC_TRIGGERED) has no
//! receiver here: no user-mode client of 621.47 was seen to allocate an
//! RM event object, and every channel is created by this driver with the
//! "no error notifier" flag.

pub use super::gsp_event_base as base;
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

/// The RPC interface in effect: the active driver profile's, else 580.178.04's.
pub fn active() -> &'static RpcAbi {
    match crate::profile::active() {
        Some(p) => p.rpc,
        None => &base::BASE,
    }
}

/// The events nvidia_rs decodes and acts on, by their stock name. Every event any release dispatches from
/// `_kgspProcessRpcEvent` must be here (`gsp_event_tests`).
pub const HANDLED: &[&str] = &[
    "GSP_INIT_DONE",
    "GSP_RUN_CPU_SEQUENCER",
    "POST_EVENT",
    "RC_TRIGGERED",
    "MMU_FAULT_QUEUED",
    "SIM_READ",
    "SIM_WRITE",
    "OS_ERROR_LOG",
    "GPUACCT_PERFMON_UTIL_SAMPLES",
    "PERF_GPU_BOOST_SYNC_LIMITS_CALLBACK",
    "PERF_BRIDGELESS_INFO_UPDATE",
    "SEMAPHORE_SCHEDULE_CALLBACK",
    "TIMED_SEMAPHORE_RELEASE",
    "NVLINK_FAULT_UP",
    "NVLINK_INBAND_RECEIVED_DATA_256",
    "NVLINK_INBAND_RECEIVED_DATA_512",
    "NVLINK_INBAND_RECEIVED_DATA_1024",
    "NVLINK_INBAND_RECEIVED_DATA_2048",
    "NVLINK_INBAND_RECEIVED_DATA_4096",
    "NVLINK_FATAL_ERROR_RECOVERY",
    "NVLINK_IS_GPU_DEGRADED",
    "NVLINK_TRAFFIC_QUIESCE_NOTIFY",
    "NVLINK_ABM_FABRIC_HEALTH_MASK_UPDATE",
    "GPU_GFM_STATE_CHANGE",
    "UCODE_LIBOS_PRINT",
    "VGPU_GSP_PLUGIN_TRIGGERED",
    "VGPU_CONFIG",
    "EXTDEV_INTR_SERVICE",
    "PFM_REQ_HNDLR_STATE_SYNC_CALLBACK",
    "MIG_CI_CONFIG_UPDATE",
    "GSP_LOCKDOWN_NOTICE",
    "UPDATE_GSP_TRACE",
    "GSP_POST_NOCAT_RECORD",
    "FECS_ERROR",
    "RECOVERY_ACTION",
    "ECC_POSSIBLE_ERR_FAST_PATH",
    "PMU_HALTED",
    "TRIGGER_BUGCHECK",
    "UPDATE_GRID_DISPLAYLESS_PARAMS",
    "FORCED_DRIVER_SHUTDOWN",
];

/// How [`decode`] reads a field: one element ([`Reader::opt`], which reads nothing from an array), or the bytes of
/// an array, fixed or flexible ([`Reader::tail`]). The size is the element's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    One,
    Bytes,
}

/// The structure fields [`decode`] reads, per event, with their element size and [`Shape`] (fields marked optional
/// may be absent in a release).
#[allow(clippy::type_complexity)]
pub const REQUIRED: &[(&str, &[(&str, u32, Shape, bool)])] = &[
    (
        "POST_EVENT",
        &[
            ("hClient", 4, Shape::One, false),
            ("hEvent", 4, Shape::One, false),
            ("notifyIndex", 4, Shape::One, false),
            ("data", 4, Shape::One, false),
            ("info16", 2, Shape::One, false),
            ("status", 4, Shape::One, false),
            ("eventDataSize", 4, Shape::One, false),
            ("bNotifyList", 1, Shape::One, false),
            ("eventData", 1, Shape::Bytes, false),
        ],
    ),
    (
        "RC_TRIGGERED",
        &[
            ("nv2080EngineType", 4, Shape::One, false),
            ("chid", 4, Shape::One, false),
            ("gfid", 4, Shape::One, false),
            ("exceptLevel", 4, Shape::One, false),
            ("exceptType", 4, Shape::One, false),
            ("scope", 4, Shape::One, false),
            ("partitionAttributionId", 2, Shape::One, false),
            ("mmuFaultAddrLo", 4, Shape::One, false),
            ("mmuFaultAddrHi", 4, Shape::One, false),
            ("rcChannelInfoType", 4, Shape::One, true),
            ("instblkAddrLo", 4, Shape::One, true),
            ("instblkAddrHi", 4, Shape::One, true),
            ("instblkAperture", 4, Shape::One, true),
            ("bHangDebugDumpStaged", 1, Shape::One, true),
            ("rcJournalBufferSize", 4, Shape::One, false),
        ],
    ),
    (
        "OS_ERROR_LOG",
        &[
            ("exceptType", 4, Shape::One, false),
            ("preemptiveRemovalPreviousXid", 4, Shape::One, false),
            ("runlistId", 4, Shape::One, false),
            ("chid", 4, Shape::One, false),
            ("errString", 1, Shape::Bytes, false),
        ],
    ),
    (
        "GSP_LOCKDOWN_NOTICE",
        &[("bLockdownEngaging", 1, Shape::One, false)],
    ),
    (
        "RECOVERY_ACTION",
        &[
            ("type", 4, Shape::One, false),
            ("value", 1, Shape::One, false),
        ],
    ),
    ("TRIGGER_BUGCHECK", &[("bugCode", 4, Shape::One, false)]),
    (
        "FECS_ERROR",
        &[
            ("grIdx", 4, Shape::One, false),
            ("error_type", 1, Shape::One, false),
        ],
    ),
    ("UPDATE_GSP_TRACE", &[("records", 4, Shape::One, false)]),
    (
        "UCODE_LIBOS_PRINT",
        &[
            ("ucodeEngDesc", 4, Shape::One, false),
            ("libosPrintBufSize", 4, Shape::One, false),
            ("libosPrintBuf", 1, Shape::Bytes, false),
        ],
    ),
];

/// The first event `abi`'s `_kgspProcessRpcEvent` dispatches that nvidia_rs has no handling for (a release that
/// added one is not ported yet).
pub fn unported(abi: &RpcAbi) -> Option<&'static str> {
    abi.dispatch
        .iter()
        .map(|d| d.name)
        .find(|n| !HANDLED.iter().any(|h| name_eq(h, n)))
        .or_else(|| {
            abi.recovery_types
                .iter()
                .map(|r| r.0)
                .find(|n| !RECOVERY_TYPES.iter().any(|t| name_eq(t, n)))
        })
}

/// The `GPU_RECOVERY_EVENT_TYPE` members the kernel's `RECOVERY_ACTION` handler acts on, by name (every name any
/// supported release uses). A release with another member is reported by [`unported`].
pub const RECOVERY_TYPES: &[&str] = &[
    "REFRESH",
    "GPU_DRAIN_P2P",
    "GPU_REBOOT",
    "GPU_BUS_RESET",
    "SYS_REBOOT",
    "SYS_OS_REBOOT",
    "SYS_SYSTEM_REBOOT",
];

/// The recovery flags the kernel side keeps from GSP-RM's `RECOVERY_ACTION` events, each set or cleared by the event's
/// `value`. Every release sends only its own type names, so one set of flags serves them all:
///
/// | flag | type (release) | stock property |
/// |---|---|---|
/// | `drain_p2p` | GPU_DRAIN_P2P (all) | `PDB_PROP_GPU_RECOVERY_DRAIN_P2P_REQUIRED` |
/// | `gpu_reboot` | GPU_REBOOT (580.178.04) | `PDB_PROP_GPU_RECOVERY_REBOOT_REQUIRED` |
/// | `bus_reset` | GPU_BUS_RESET (615.71.09+) | `PDB_PROP_GPU_BUS_RESET_REQUIRED` |
/// | `os_reboot` | SYS_REBOOT (580.178.04), SYS_OS_REBOOT (615.71.09+) | `PDB_PROP_SYS_RECOVERY_(OS_)REBOOT_REQUIRED` |
/// | `system_reboot` | SYS_SYSTEM_REBOOT (615.71.09+) | `PDB_PROP_SYS_RECOVERY_SYSTEM_REBOOT_REQUIRED` |
///
/// The handler that sets them is `_kgspRpcGspEventRecoveryAction` (580.178.04 `kernel_gsp.c:1730-1761`, 620.85.02
/// `kernel_gsp.c:1943`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecoveryFlags {
    pub drain_p2p: bool,
    pub gpu_reboot: bool,
    pub bus_reset: bool,
    pub os_reboot: bool,
    pub system_reboot: bool,
}

impl RecoveryFlags {
    pub const fn new() -> Self {
        Self {
            drain_p2p: false,
            gpu_reboot: false,
            bus_reset: false,
            os_reboot: false,
            system_reboot: false,
        }
    }

    /// Applies an R620 `RECOVERY_ACTION` event (`0` refresh, `1` drain P2P,
    /// `2` OS reboot, `3` system reboot, `4` bus reset). Returns `false` for unknown types.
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

    /// The `NV2080_CTRL_GPU_RECOVERY_ACTION` the kernel side's `_gpuRefreshRecoveryActionInLock` picks from these
    /// flags (580.178.04 `gpu.c:6976-7050`, 620.85.02 `gpu.c:7501-7610`), which `NV2080_CTRL_CMD_GPU_GET_RECOVERY_ACTION`
    /// (`gpuGetRecoveryAction_IMPL`, 620.85.02 `gpu.c:7478-7490`) reports: SYSTEM_REBOOT (7), then OS_REBOOT /
    /// NODE_REBOOT (2, the same value) for a system reboot flag or 580's GPU reboot flag, then BUS_RESET (6), then
    /// DRAIN_P2P (3), else NONE (0). The branches between BUS_RESET and DRAIN_P2P read state these flags do not
    /// carry (stock divergence SD-195).
    pub const fn action(self) -> u32 {
        if self.system_reboot {
            7
        } else if self.os_reboot || self.gpu_reboot {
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

/// The first field [`decode`] reads that `abi`'s structure lacks, sizes differently or gives another [`Shape`]:
/// `(event, field)`.
pub fn missing_field(abi: &RpcAbi) -> Option<(&'static str, &'static str)> {
    for (event, fields) in REQUIRED {
        let Some(d) = abi.dispatch.iter().find(|d| name_eq(d.name, event)) else {
            continue;
        };
        let st = abi.layout(d.structure);
        for (name, size, shape, optional) in fields.iter() {
            let ok = match st.and_then(|s| s.field(name)) {
                // an element read alone must not be an array (Reader::opt would read 0); a byte array may have any
                // count, 0 for a flexible member
                Some(f) => f.size == *size && (*shape == Shape::Bytes || f.count == 1),
                None => *optional,
            };
            if !ok {
                return Some((event, name));
            }
        }
    }
    None
}

/// `RC_CHANNEL_INFO_TYPE_CHANNEL_INFO` (`rc_channel_info.h`, 615.71.09+): `chid` names the channel; otherwise its instance block.
pub const RC_CHANNEL_INFO_TYPE_CHANNEL_INFO: u32 = 0;

/// The `rpc_rc_triggered_v17_02` of the release, the fields 615.71.09 added `None` before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RcTriggered {
    pub nv2080_engine: u32,
    pub chid: u32,
    pub gfid: u32,
    pub except_level: u32,
    pub except_type: u32,
    pub scope: u32,
    pub partition_attribution_id: u16,
    pub mmu_fault_addr: u64,
    pub channel_info_type: Option<u32>,
    pub instblk_addr: Option<u64>,
    pub instblk_aperture: Option<u32>,
    pub hang_debug_dump_staged: Option<bool>,
    pub journal_bytes: u32,
}

impl RcTriggered {
    /// What the `NVRM: Xid` line of this RC is built from ([`crate::gpu::gsp_xid`]).
    pub fn xid_report(&self) -> crate::gpu::gsp_xid::RcTriggered {
        crate::gpu::gsp_xid::RcTriggered {
            engine: self.nv2080_engine,
            chid: self.chid,
            gfid: self.gfid,
            xid: self.except_type,
            fault_va: self.mmu_fault_addr,
        }
    }
}

/// `rpc_post_event_v17_00`; `event_data` is what the record holds of `eventData[eventDataSize]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostEvent<'a> {
    pub client: u32,
    pub event: u32,
    pub notify_index: u32,
    pub data: u32,
    pub info16: u16,
    pub status: u32,
    pub event_data_size: u32,
    pub notify_list: bool,
    pub event_data: &'a [u8],
}

/// A GSP-RM event as this release's `_kgspProcessRpcEvent` sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// Not a case of this release's switch: stock logs "Unexpected RPC event" and drops it.
    Unexpected {
        name: Option<&'static str>,
    },
    /// Shorter than the structure its handler reads (stock does not check; nvidia_rs drops it).
    Truncated {
        name: &'static str,
        need: u32,
        have: u32,
    },
    InitDone,
    RunCpuSequencer,
    PostEvent(PostEvent<'a>),
    RcTriggered(RcTriggered),
    MmuFaultQueued,
    /// `rpc_os_error_log_v17_00`, in the form the `NVRM: Xid` line is built from.
    OsErrorLog(crate::gpu::gsp_xid::OsErrorLog<'a>),
    LockdownNotice {
        engaging: bool,
    },
    LibosPrint {
        engine: u32,
        text: &'a [u8],
    },
    NocatRecord,
    EccPossibleErrFastPath,
    PmuHalted,
    ForcedDriverShutdown,
    TriggerBugcheck {
        code: u32,
    },
    RecoveryAction {
        kind: u32,
        value: bool,
    },
    FecsError {
        gr_idx: u32,
        error_type: u8,
    },
    UpdateGspTrace {
        records: u32,
    },
    /// An event whose stock handler acts on a subsystem nvidia_rs does not construct (`Absent::subsystem`).
    Absent(Absent),
}

/// What stock does with an event whose subsystem nvidia_rs does not have, and why that is nothing here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Absent {
    pub name: &'static str,
    pub handler: &'static str,
    pub subsystem: &'static str,
}

/// The subsystem each remaining stock handler acts on; nvidia_rs constructs none of them. Each event's stock handler
/// is named in `dispatch` of `analysis/gsp-rpc/580.178.04.json` (and of each profile's
/// `analysis/driver-profiles/<release>/rpc.json`); the condition under which GSP-RM sends the event is that handler's
/// subsystem being constructed, in the release's kernel_gsp.c.
pub const ABSENT: &[(&str, &str)] = &[
    ("SIM_READ", "simulation (IS_SIMULATION)"),
    ("SIM_WRITE", "simulation (IS_SIMULATION)"),
    (
        "GPUACCT_PERFMON_UTIL_SAMPLES",
        "GPU accounting samples (pSamplesParams)",
    ),
    (
        "PERF_GPU_BOOST_SYNC_LIMITS_CALLBACK",
        "SLI GPU boost sync groups (OBJGPUBOOSTMGR)",
    ),
    (
        "PERF_BRIDGELESS_INFO_UPDATE",
        "SLI GPU boost sync groups (OBJGPUBOOSTMGR)",
    ),
    ("VGPU_CONFIG", "vGPU host configuration (NVA081 objects)"),
    (
        "SEMAPHORE_SCHEDULE_CALLBACK",
        "GF100_DISP_SW semaphores (DispSwObject)",
    ),
    (
        "TIMED_SEMAPHORE_RELEASE",
        "GF100_TIMED_SEMAPHORE_SW (TimedSemaSwObject)",
    ),
    ("NVLINK_FAULT_UP", "NVLink (KernelNvlink)"),
    ("NVLINK_INBAND_RECEIVED_DATA_256", "NVLink (KernelNvlink)"),
    ("NVLINK_INBAND_RECEIVED_DATA_512", "NVLink (KernelNvlink)"),
    ("NVLINK_INBAND_RECEIVED_DATA_1024", "NVLink (KernelNvlink)"),
    ("NVLINK_INBAND_RECEIVED_DATA_2048", "NVLink (KernelNvlink)"),
    ("NVLINK_INBAND_RECEIVED_DATA_4096", "NVLink (KernelNvlink)"),
    ("NVLINK_FATAL_ERROR_RECOVERY", "NVLink (KernelNvlink)"),
    ("NVLINK_IS_GPU_DEGRADED", "NVLink (KernelNvlink)"),
    ("NVLINK_TRAFFIC_QUIESCE_NOTIFY", "NVLink (KernelNvlink)"),
    (
        "NVLINK_ABM_FABRIC_HEALTH_MASK_UPDATE",
        "NVLink fabric (KernelNvlink)",
    ),
    (
        "GPU_GFM_STATE_CHANGE",
        "NVLink fabric manager (KernelNvlink)",
    ),
    ("VGPU_GSP_PLUGIN_TRIGGERED", "vGPU GSP plugin offload"),
    ("EXTDEV_INTR_SERVICE", "external device / G-Sync (OBJGSYNC)"),
    (
        "PFM_REQ_HNDLR_STATE_SYNC_CALLBACK",
        "platform request handler (PlatformRequestHandler)",
    ),
    (
        "MIG_CI_CONFIG_UPDATE",
        "MIG compute instances (KernelMIGManager)",
    ),
    (
        "UPDATE_GRID_DISPLAYLESS_PARAMS",
        "GRID displayless (OBJGRIDDISPLAYLESS)",
    ),
];

/// One element of `f` (1, 2, 4 or 8 bytes, little-endian; the payload is checked to hold the structure). No member
/// [`REQUIRED`] lists has another size (`missing_field`).
fn read(p: &[u8], f: &Field) -> u64 {
    let o = f.offset as usize;
    match f.size {
        1 => u64::from(p[o]),
        2 => u64::from(crate::le::idx::u16(p, o)),
        4 => u64::from(crate::le::idx::u32(p, o)),
        8 => crate::le::idx::u64(p, o),
        _ => 0,
    }
}

/// Reads fields of one structure from a payload already checked to hold what its handler needs (`sizeof` of it, or for
/// `RC_TRIGGERED` its Xid fields, [`rc_triggered_need`]); a field the payload does not hold whole reads as absent.
#[derive(Clone, Copy)]
struct Reader<'p> {
    p: &'p [u8],
    s: &'static Struct,
}

impl<'p> Reader<'p> {
    fn opt(&self, name: &str) -> Option<u64> {
        self.s
            .field(name)
            .filter(|f| {
                f.count == 1 && u64::from(f.offset) + u64::from(f.size) <= self.p.len() as u64
            })
            .map(|f| read(self.p, f))
    }

    /// A field [`REQUIRED`] lists as always present (a release without it fails `gsp_event_tests`; read as 0).
    fn u(&self, name: &str) -> u64 {
        self.opt(name).unwrap_or(0)
    }

    /// The bytes of array member `name` the payload holds (at most `max`).
    fn tail(&self, name: &str, max: usize) -> &'p [u8] {
        match self.s.field(name) {
            Some(f) if (f.offset as usize) <= self.p.len() => {
                let start = f.offset as usize;
                let len = if f.count == 0 {
                    self.p.len() - start
                } else {
                    (f.size as usize * f.count as usize).min(self.p.len() - start)
                };
                &self.p[start..start + len.min(max)]
            }
            _ => &[],
        }
    }
}

/// Up to the first NUL.
fn cstr(b: &[u8]) -> &[u8] {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    &b[..n]
}

/// The bytes an `RC_TRIGGERED` record must hold: its Xid fields (up to `mmuFaultAddrHi`, the last field the `NVRM:
/// Xid` line and the scrubber are built from, [`RcTriggered::xid_report`]) and, where the release's layout has them,
/// its channel-info fields (615.71.09 and later: `rcChannelInfoType`, `instblkAddrLo`/`Hi`, `instblkAperture`). A
/// release that has the channel info selects its handler by it (a VF record notifies nobody, a channel is matched by
/// its instance block in its aperture): a record without all of it is dropped, not handled as an older release's.
/// Only the fields behind them may be missing, and read as absent: the staged-dump flag (`bHangDebugDumpStaged`, from
/// 620.85.02) and the journal size (`rcJournalBufferSize`), so a 580.178.04 record of 44 to 47 bytes is no longer
/// dropped for lacking it. A record shorter than its structure is taken from the PF only ([`rc_triggered_short_ok`]).
/// Stock reads the record without a length check (`_kgspRpcRCTriggered`, kernel_gsp.c).
fn rc_triggered_need(s: &Struct) -> u32 {
    [
        "mmuFaultAddrHi",
        "rcChannelInfoType",
        "instblkAddrLo",
        "instblkAddrHi",
        "instblkAperture",
    ]
    .iter()
    .filter_map(|n| s.field(n))
    .map(|f| f.offset + f.size)
    .max()
    .unwrap_or(s.bytes)
}

/// Whether an `RC_TRIGGERED` payload shorter than its structure's fixed part may be decoded: only a PF record
/// (`gfid` 0, always held as it comes before `mmuFaultAddrHi`). A short VF record is dropped as before such records
/// were taken at all: its ChID is the VF's, so it must not pair with a PF error log of the same Xid and ChID in the Xid
/// queue, nor spend an armed subdevice action of the PF.
fn rc_triggered_short_ok(s: &Struct, p: &[u8]) -> bool {
    s.field("gfid").is_some_and(|f| {
        u64::from(f.offset) + u64::from(f.size) <= p.len() as u64 && read(p, f) == 0
    })
}

/// Decodes event `function` with payload `p` (the bytes after the RPC message header) as `abi`'s release
/// dispatches it.
pub fn decode<'a>(abi: &RpcAbi, function: u32, p: &'a [u8]) -> Event<'a> {
    let Some(d) = abi.dispatched(function) else {
        return Event::Unexpected {
            name: abi.event_name(function),
        };
    };
    let name = d.name;
    let st = if d.structure.is_empty() {
        None
    } else {
        abi.layout(d.structure)
    };
    let r = match st {
        Some(s) => {
            // a trailing byte array, flexible or fixed (`eventData[]`, `errString[0x100]`, `libosPrintBuf[...]`),
            // counts with its offset only: its bytes are read as far as the record holds them, and `sizeof` may add
            // padding the record does not carry (`rpc_post_event_v17_00`: `eventData` at 29, `sizeof` 32). nvidia_rs
            // read `POST_EVENT` and `OS_ERROR_LOG` that way before the layouts were extracted.
            let fixed = match s.fields.last() {
                Some(f) if f.size == 1 && f.count != 1 => f.offset,
                _ => s.bytes,
            };
            let need = if name_eq(name, "RC_TRIGGERED") && rc_triggered_short_ok(s, p) {
                rc_triggered_need(s)
            } else {
                fixed
            };
            if (p.len() as u64) < u64::from(need) {
                return Event::Truncated {
                    name,
                    need,
                    have: p.len() as u32,
                };
            }
            Some(Reader { p, s })
        }
        None => None,
    };
    let u = |f: &str| r.map_or(0, |r| r.u(f));
    let is = |s: &str| name_eq(name, s);
    if is("GSP_INIT_DONE") {
        Event::InitDone
    } else if is("GSP_RUN_CPU_SEQUENCER") {
        Event::RunCpuSequencer
    } else if is("MMU_FAULT_QUEUED") {
        Event::MmuFaultQueued
    } else if is("ECC_POSSIBLE_ERR_FAST_PATH") {
        Event::EccPossibleErrFastPath
    } else if is("PMU_HALTED") {
        Event::PmuHalted
    } else if is("FORCED_DRIVER_SHUTDOWN") {
        Event::ForcedDriverShutdown
    } else if is("GSP_POST_NOCAT_RECORD") {
        Event::NocatRecord
    } else if is("POST_EVENT") {
        let Some(r) = r else {
            return Event::Unexpected { name: Some(name) };
        };
        let size = u("eventDataSize") as u32;
        Event::PostEvent(PostEvent {
            client: u("hClient") as u32,
            event: u("hEvent") as u32,
            notify_index: u("notifyIndex") as u32,
            data: u("data") as u32,
            info16: u("info16") as u16,
            status: u("status") as u32,
            event_data_size: size,
            notify_list: u("bNotifyList") != 0,
            event_data: r.tail("eventData", size as usize),
        })
    } else if is("RC_TRIGGERED") {
        let Some(r) = r else {
            return Event::Unexpected { name: Some(name) };
        };
        let instblk = match (r.opt("instblkAddrLo"), r.opt("instblkAddrHi")) {
            (Some(lo), Some(hi)) => Some(hi << 32 | lo),
            _ => None,
        };
        Event::RcTriggered(RcTriggered {
            nv2080_engine: u("nv2080EngineType") as u32,
            chid: u("chid") as u32,
            gfid: u("gfid") as u32,
            except_level: u("exceptLevel") as u32,
            except_type: u("exceptType") as u32,
            scope: u("scope") as u32,
            partition_attribution_id: u("partitionAttributionId") as u16,
            mmu_fault_addr: u("mmuFaultAddrHi") << 32 | u("mmuFaultAddrLo"),
            channel_info_type: r.opt("rcChannelInfoType").map(|v| v as u32),
            instblk_addr: instblk,
            instblk_aperture: r.opt("instblkAperture").map(|v| v as u32),
            hang_debug_dump_staged: r.opt("bHangDebugDumpStaged").map(|v| v != 0),
            journal_bytes: u("rcJournalBufferSize") as u32,
        })
    } else if is("OS_ERROR_LOG") {
        Event::OsErrorLog(crate::gpu::gsp_xid::OsErrorLog {
            xid: u("exceptType") as u32,
            prev_xid: u("preemptiveRemovalPreviousXid") as u32,
            runlist: u("runlistId") as u32,
            chid: u("chid") as u32,
            text: r.map_or(&[][..], |r| {
                cstr(r.tail("errString", crate::gpu::gsp_xid::TEXT_BYTES))
            }),
        })
    } else if is("UCODE_LIBOS_PRINT") {
        let size = u("libosPrintBufSize") as usize;
        Event::LibosPrint {
            engine: u("ucodeEngDesc") as u32,
            text: r.map_or(&[][..], |r| r.tail("libosPrintBuf", size)),
        }
    } else if is("GSP_LOCKDOWN_NOTICE") {
        Event::LockdownNotice {
            engaging: u("bLockdownEngaging") != 0,
        }
    } else if is("TRIGGER_BUGCHECK") {
        Event::TriggerBugcheck {
            code: u("bugCode") as u32,
        }
    } else if is("RECOVERY_ACTION") {
        Event::RecoveryAction {
            kind: u("type") as u32,
            value: u("value") != 0,
        }
    } else if is("FECS_ERROR") {
        Event::FecsError {
            gr_idx: u("grIdx") as u32,
            error_type: u("error_type") as u8,
        }
    } else if is("UPDATE_GSP_TRACE") {
        Event::UpdateGspTrace {
            records: u("records") as u32,
        }
    } else {
        match ABSENT.iter().find(|a| name_eq(a.0, name)) {
            Some(a) => Event::Absent(Absent {
                name,
                handler: d.handler,
                subsystem: a.1,
            }),
            // not reached while gsp_event_tests pass (every dispatched name is in HANDLED, every HANDLED name is
            // decoded above or in ABSENT)
            None => Event::Unexpected { name: Some(name) },
        }
    }
}

#[cfg(test)]
#[path = "gsp_event_tests.rs"]
mod upstream_tests;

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
