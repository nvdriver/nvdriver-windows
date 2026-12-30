//! GSP-RM RPC message header (`rpc_message_header_v`) and R620/R580 message queue
//! element framing (`MCTP` + `NVDM` + `GMCAPI` and legacy R580 `0x30`-byte XOR-checksum)
//! ported directly from `nvdriver/src/nvidia/src/gpu/gsp_rpc.rs`.
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`, zero-allocation wire codecs for
//! Turing–Blackwell (`GB202` RTX 5090)–Rubin.

use crate::le::idx::{copy as copy_slice, zero as zero_slice};
use nv_win_abi::NvStatus;

#[path = "gsp_init.rs"]
mod gsp_init;
#[path = "gsp_interfaces.rs"]
mod gsp_interfaces;
pub use gsp_init::{InitEffect, R620StaticConfig};
pub use gsp_interfaces::R620Interfaces;

/// `rpc_message_header_v` byte size (`0x20`).
pub const RPC_HEADER_BYTES: usize = 0x20;
/// `header_version` (`3 << 24`).
pub const RPC_HEADER_VERSION: u32 = 0x0300_0000;
/// `signature` (`"VRPC"` little-endian).
pub const RPC_SIGNATURE: u32 = 0x4350_5256;
/// Sentinel stored in `rpc_result` and `rpc_result_private` before dispatch.
pub const RPC_RESULT_SENTINEL: u32 = 0xffff_ffff;

/// R580 `GSP_MSG_QUEUE_ELEMENT` header size (`0x30` bytes).
pub const MSG_ELEM_HEADER_BYTES: usize = 0x30;
/// Maximum R580 `rpc_message_header_v.length` (`0xffd0`).
pub const RPC_MAX_LENGTH: usize = 0xffd0;
/// GSP-RM queue element page stride (`4 KiB`).
pub const MSG_PAGE_BYTES: usize = 0x1000;

/// BAR0 GSP queue doorbell registers (`_nv034199rm`/`_nv041429rm`, stride 8, count 8).
pub const NV_PGSP_QUEUE_HEAD_0: u32 = 0x0011_0c00;
pub const NV_PGSP_CMDQ_TAIL_0: u32 = 0x0011_0c04;
pub const NV_PGSP_QUEUE_TAIL_0: u32 = 0x0011_0c80;
/// Canonical alias for `NV_PGSP_MSGQ_HEAD(0)` (`0x110c80`).
pub const NV_PGSP_MSGQ_HEAD_0: u32 = 0x0011_0c80;
pub const NV_PGSP_MSGQ_TAIL_0: u32 = 0x0011_0c84;
pub const GSP_QUEUE_COUNT: u32 = 8;

pub const fn cmdq_head_reg(queue_id: u32) -> Option<u32> {
    if queue_id < GSP_QUEUE_COUNT {
        Some(NV_PGSP_QUEUE_HEAD_0 + queue_id * 8)
    } else {
        None
    }
}

pub const fn msgq_head_reg(queue_id: u32) -> Option<u32> {
    if queue_id < GSP_QUEUE_COUNT {
        Some(NV_PGSP_QUEUE_TAIL_0 + queue_id * 8)
    } else {
        None
    }
}

/// GSP-RM wire protocol ABI version (`R580` = legacy 0x30 XOR-checksum; `R620` = MCTP+NVDM+GMCAPI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspAbiVersion {
    R580,
    R620,
}

/// Default GSP-RM ABI for RTX 5090 (`GB202`) / `621.47` Windows baseline.
pub const DEFAULT_GSP_ABI: GspAbiVersion = GspAbiVersion::R620;

/// R620 MCTP/NVDM framing constants (verified against `nvdriver`'s `620.70.06` oracle).
pub const MCTP_MAGIC: u32 = 0x4d43_5450; // "MCTP"
pub const MCTP_MAGIC_SEEN: u32 = 0x5345_454e; // "SEEN"
pub const MCTP_HEADER_VERSION_1: u32 = 0x1;
pub const MCTP_MSG_HEADER_TYPE_VENDOR_PCI: u32 = 0x7e;
pub const MCTP_MSG_HEADER_VENDOR_ID_NV: u32 = 0x10de;
pub const NVDM_TYPE_RM_RPC: u8 = 0x25;
pub const NVDM_TYPE_GMCAPI: u8 = 0x26;
pub const MSG_ELEM_HDR_620_NO_ENC: usize = 0x18;
pub const MSG_ELEM_HDR_620_WITH_ENC: usize = 0x28;
pub const MSG_ELEM_620_ENC_OFFSET: usize = 0x20;
pub const MSG_ELEM_MAX_BYTES: usize = 0x1_0000;
pub const RPC_MAX_LENGTH_620: usize = MSG_ELEM_MAX_BYTES - MSG_ELEM_HDR_620_NO_ENC;
pub const RPC_MAX_LENGTH_620_ENCRYPTED: usize = MSG_ELEM_MAX_BYTES - MSG_ELEM_HDR_620_WITH_ENC;

/// `sizeof(GMCAPI_HEADER)` (`0x28` = 40 bytes).
pub const GMCAPI_HEADER_BYTES: usize = 0x28;
pub const GMCAPI_HEADER_COMMAND_ID_MASK: u32 = 0x00ff_ffff;
pub const GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE: u32 = 0x0100_0000;

pub mod gmcapi_cmd {
    pub const GSP_INIT: u32 = 0x0001_0001;
    pub const EXEC_GENERIC_BOOTLOADER: u32 = 0x0001_0002;
    pub const EXEC_HS_BINARY: u32 = 0x0001_0003;
    /// `0x0001_0004` (`621.01` `0x1401ba4eb`): 8-byte `u64` flags payload (`0` = full driver
    /// unload; bit 0 = suspend).
    pub const GSP_UNLOAD: u32 = 0x0001_0004;
    /// Flags word of `GSP_UNLOAD` (621.47 1401baeb6..1401baf1f): a sleep
    /// sends 3, a hibernate 7, a shutdown or restart 8.
    pub const UNLOAD_PM_TRANSITION: u64 = 1;
    pub const UNLOAD_MODE_2: u64 = 2;
    pub const UNLOAD_HIBERNATE: u64 = 4;
    pub const UNLOAD_SHUTDOWN: u64 = 8;
    pub const GSP_SUSPEND: u32 = 0x0001_0004;
    pub const GSP_RESUME_DONE: u32 = 0x0001_0005;
    // Category 0x03: SCHED
    pub const SCHED_CONTROL: u32 = 0x0003_0001;
    pub const SCHED_RC_DONE: u32 = 0x0003_0002;
    pub const SCHED_RC_RECOVER_RUNLIST: u32 = 0x0003_0003;
    // Category 0x04: MEMORY_MGMT
    pub const MMU_FAULT_QUEUED: u32 = 0x0004_0001;
    // Category 0x05: GR (620+)
    pub const GR_GET_GOLDEN_CTX_IMAGE_INFO: u32 = 0x0005_0001;
    pub const GR_COPY_GOLDEN_CTX_IMAGE: u32 = 0x0005_0002;
}

#[inline]
pub const fn mctp_create_transport_header(som: u8, eom: u8, seid: u8, deid: u8, seq: u8) -> u32 {
    (MCTP_HEADER_VERSION_1 & 0xf)
        | (((deid as u32) & 0xff) << 8)
        | (((seid as u32) & 0xff) << 16)
        | (((seq as u32) & 0x3) << 28)
        | (((eom as u32) & 0x1) << 30)
        | (((som as u32) & 0x1) << 31)
}

#[inline]
pub const fn mctp_create_nvdm_header(nvdm_type: u8) -> u32 {
    (MCTP_MSG_HEADER_TYPE_VENDOR_PCI & 0x7f)
        | ((MCTP_MSG_HEADER_VENDOR_ID_NV & 0xffff) << 8)
        | ((nvdm_type as u32) << 24)
}

#[inline]
pub const fn mctp_header_version(hdr: u32) -> u8 {
    (hdr & 0xf) as u8
}

#[inline]
pub const fn nvdm_header_vendor_id(hdr: u32) -> u16 {
    ((hdr >> 8) & 0xffff) as u16
}

#[inline]
pub const fn nvdm_header_type(hdr: u32) -> u8 {
    ((hdr >> 24) & 0xff) as u8
}

/// Fixed header byte size of `GSP_RM_CONTROL` (`func::GSP_RM_CONTROL = 0x4c`).
pub const RM_CONTROL_HEADER_BYTES: usize = 0x28;
/// Fixed header byte size of `GSP_RM_ALLOC` (`func::GSP_RM_ALLOC = 0x67`).
pub const RM_ALLOC_HEADER_BYTES: usize = 0x20;
/// Fixed payload byte size of `FREE` (`func::FREE = 0x0a`).
pub const FREE_PAYLOAD_BYTES: usize = 0x10;

/// 621.01 1402c0d20, 1400f4700 and 1401125b0. Resolve the public
/// class by the high WORD, then the full command in its export map.
/// These are all matches with method bit 800h, including inherited
/// classes. A missing export starts with zero metadata.
pub const fn control_request_flags(cmd: u32, effective_flags: u32) -> u32 {
    let returns_on_error = matches!(
        cmd,
        0x0000_0607
            | 0x0073_0108
            | 0x0073_1341
            | 0x0073_1343
            | 0x0073_137d
            | 0x0073_1383
            | 0x00f8_0103
            | 0x00f8_0104
            | 0x00fe_0101
            | 0x2080_1238
            | 0x2080_f313
            | 0xa082_0129
            | 0xa084_0105
    );
    (returns_on_error as u32) | ((effective_flags & 4) >> 1)
}

/// 1402e3e24..86 and 1402e440b..43c. Only the ordinary single
/// record route preserves the special result ff100009h.
pub const fn rpc_status(raw: u32, fragmented: bool) -> NvStatus {
    if raw >= 0xff00_0000 && (fragmented || raw != 0xff10_0009) {
        NvStatus(0xffff)
    } else {
        NvStatus(raw)
    }
}

/// Convert an error from the provider send call, independently of
/// RPC result or returned method status (1402e398c, 1402e4157).
pub const fn send_status(status: NvStatus) -> NvStatus {
    if status.0 == 3 {
        NvStatus(0xffff)
    } else {
        status
    }
}

/// Fixed body prefix at RPC offset 20h (1402fdb04..b47).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmControlHeader {
    pub client: u32,
    pub object: u32,
    pub cmd: u32,
    pub status: u32,
    pub params_size: u32,
    pub flags: u32,
    pub metadata: [u32; 2],
}

impl RmControlHeader {
    pub const fn request(
        client: u32,
        object: u32,
        cmd: u32,
        params_size: u32,
        effective_flags: u32,
    ) -> Self {
        Self {
            client,
            object,
            cmd,
            status: 0,
            params_size,
            flags: control_request_flags(cmd, effective_flags),
            metadata: [0; 2],
        }
    }

    pub fn encode(&self, params: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(Error::BadLength)?;
        if out.len() < total || self.params_size as usize != params.len() {
            return Err(Error::BufferTooSmall);
        }
        let words = [
            self.client,
            self.object,
            self.cmd,
            self.status,
            self.params_size,
            self.flags,
            self.metadata[0],
            self.metadata[1],
            0,
            0,
        ];
        for (field, value) in out[..RM_CONTROL_HEADER_BYTES]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(words)
        {
            field.copy_from_slice(&value.to_le_bytes());
        }
        copy_slice(&mut out[RM_CONTROL_HEADER_BYTES..total], params);
        Ok(total)
    }

    /// Separate physical bounds from the returned length. A flat
    /// control and a converted parameter block have different owners.
    pub fn read_prefix(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < RM_CONTROL_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        Ok(Self {
            client: rd(0),
            object: rd(4),
            cmd: rd(8),
            status: rd(12),
            params_size: rd(16),
            flags: rd(20),
            metadata: [rd(24), rd(28)],
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let header = Self::read_prefix(bytes)?;
        let n = header.params_size as usize;
        let params = bytes[RM_CONTROL_HEADER_BYTES..]
            .get(..n)
            .ok_or(Error::BadLength)?;
        Ok((header, params))
    }

    /// 1402fdc3b..cc7. Apply to a complete, untransformed reply
    /// only. No partial writes on short input. The returned size is
    /// used by the converted route, not by the flat copy.
    pub fn finish_flat(
        transport: NvStatus,
        body: &[u8],
        out: &mut [u8],
    ) -> Result<NvStatus, Error> {
        if transport.0 != 0 {
            return Ok(transport);
        }
        let result = Self::read_prefix(body)?;
        if result.status == 0 || result.flags & 1 != 0 {
            let data = body[RM_CONTROL_HEADER_BYTES..]
                .get(..out.len())
                .ok_or(Error::BufferTooSmall)?;
            copy_slice(out, data);
        }
        Ok(NvStatus(result.status))
    }

    /// Finishes an input-only flat RM control reply (such as `0x0080_2009` or `0x0080_2004`).
    ///
    /// Requires the full [`RM_CONTROL_HEADER_BYTES`]-byte [`RmControlHeader`] prefix so
    /// truncated or headerless replies return `Err(Error::BufferTooSmall)`, while accepting
    /// header-only `NV_OK` replies that do not echo back input parameters.
    pub fn finish_input_only(transport: NvStatus, body: &[u8]) -> Result<NvStatus, Error> {
        if transport.0 != 0 {
            return Ok(transport);
        }
        let result = Self::read_prefix(body)?;
        Ok(NvStatus(result.status))
    }
}

/// Exact 32-byte `rpc_gsp_rm_alloc_v03_00` header (`nvdriver` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmAllocHeader {
    pub client: u32,
    pub parent: u32,
    pub object: u32,
    pub class: u32,
    pub status: u32,
    pub params_size: u32,
}

impl RmAllocHeader {
    pub fn encode(&self, params: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let total = RM_ALLOC_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(Error::BadLength)?;
        if out.len() < total || self.params_size as usize != params.len() {
            return Err(Error::BufferTooSmall);
        }
        for b in &mut out[..RM_ALLOC_HEADER_BYTES] {
            *b = core::hint::black_box(0);
        }
        out[0x00..0x04].copy_from_slice(&self.client.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.parent.to_le_bytes());
        out[0x08..0x0c].copy_from_slice(&self.object.to_le_bytes());
        out[0x0c..0x10].copy_from_slice(&self.class.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.status.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.params_size.to_le_bytes());
        out[RM_ALLOC_HEADER_BYTES..total].copy_from_slice(params);
        Ok(total)
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        if bytes.len() < RM_ALLOC_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let hdr = Self {
            client: rd(0x00),
            parent: rd(0x04),
            object: rd(0x08),
            class: rd(0x0c),
            status: rd(0x10),
            params_size: rd(0x14),
        };
        let total = RM_ALLOC_HEADER_BYTES
            .checked_add(hdr.params_size as usize)
            .ok_or(Error::BadLength)?;
        if total > bytes.len() {
            return Err(Error::BadLength);
        }
        Ok((hdr, &bytes[RM_ALLOC_HEADER_BYTES..total]))
    }
}

/// Exact 16-byte `FREE` payload (`func::FREE = 0x0a`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreePayload {
    pub client: u32,
    pub parent: u32,
    pub object: u32,
    pub status: u32,
}

impl FreePayload {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < FREE_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0x00..0x04].copy_from_slice(&self.client.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.parent.to_le_bytes());
        out[0x08..0x0c].copy_from_slice(&self.object.to_le_bytes());
        out[0x0c..0x10].copy_from_slice(&self.status.to_le_bytes());
        Ok(FREE_PAYLOAD_BYTES)
    }
}

/// Core `NV_VGPU_MSG_FUNCTION_*` IDs shared by R580 & R620 GSP-RM.
pub mod func {
    pub const NOP: u32 = 0x00;
    pub const ALLOC_ROOT: u32 = 0x02;
    pub const ALLOC_MEMORY: u32 = 0x04;
    pub const FREE: u32 = 0x0a;
    pub const MAP_MEMORY_DMA: u32 = 0x0e;
    pub const UNMAP_MEMORY_DMA: u32 = 0x0f;
    pub const DUP_OBJECT: u32 = 0x15;
    pub const UNLOADING_GUEST_DRIVER: u32 = 0x2f;
    pub const GET_GSP_STATIC_INFO: u32 = 0x41;
    pub const UPDATE_BAR_PDE: u32 = 0x46;
    pub const CONTINUATION_RECORD: u32 = 0x47;
    pub const GSP_SET_SYSTEM_INFO: u32 = 0x48;
    pub const SET_REGISTRY: u32 = 0x49;
    pub const GSP_INIT_POST_OBJGPU: u32 = 0x4a;
    pub const GSP_RM_CONTROL: u32 = 0x4c;
    pub const GSP_RM_ALLOC: u32 = 0x67;
    /// Host to GSP-RM, empty payload, no reply (621.47 1402fe090).
    pub const ECC_NOTIFIER_WRITE_ACK: u32 = 0xca;
    pub const NUM_FUNCTIONS_620: u32 = 233;
}

/// Core `NV_VGPU_MSG_EVENT_*` IDs shared by R580 & R620 GSP-RM.
pub mod event {
    pub const FIRST_EVENT: u32 = 0x1000;
    pub const GSP_INIT_DONE: u32 = 0x1001;
    pub const GSP_RUN_CPU_SEQUENCER: u32 = 0x1002;
    pub const POST_EVENT: u32 = 0x1003;
    pub const RC_TRIGGERED: u32 = 0x1004;
    pub const MMU_FAULT_QUEUED: u32 = 0x1005;
    pub const OS_ERROR_LOG: u32 = 0x1006;
    pub const UCODE_LIBOS_PRINT: u32 = 0x100c;
    pub const GSP_LOCKDOWN_NOTICE: u32 = 0x101c;
    pub const GSP_POST_NOCAT_RECORD: u32 = 0x1020;
    pub const FECS_ERROR: u32 = 0x1021;
    pub const RECOVERY_ACTION: u32 = 0x1022;
    pub const TRIGGER_BUGCHECK: u32 = 0x1023;
    pub const BIND_BAR2: u32 = 0x1024;
    pub const FORCED_DRIVER_SHUTDOWN: u32 = 0x1025;
    pub const GSP_LOAD_EXEC_GENERIC_BOOTLOADER: u32 = 0x1026;
    pub const GSP_LOAD_EXEC_HS_BINARY: u32 = 0x1027;
    pub const PMU_HALTED: u32 = 0x1029;
    pub const ECC_POSSIBLE_ERR_FAST_PATH: u32 = 0x102a;
    pub const NVLINK_ABM_FABRIC_HEALTH_MASK_UPDATE: u32 = 0x102d;
    pub const NUM_EVENTS_620: u32 = 0x102e;
}

/// What the host does with an event besides logging it (621.47 dispatcher
/// 1401b1e70).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventAction {
    None,
    /// PMU_HALTED and FORCED_DRIVER_SHUTDOWN set the fatal byte.
    Fatal,
    /// ECC_POSSIBLE_ERR_FAST_PATH is answered with one
    /// `func::ECC_NOTIFIER_WRITE_ACK`, sent without a reply wait.
    AckEcc,
}

pub const fn event_action(function: u32) -> EventAction {
    match function {
        event::PMU_HALTED | event::FORCED_DRIVER_SHUTDOWN => EventAction::Fatal,
        event::ECC_POSSIBLE_ERR_FAST_PATH => EventAction::AckEcc,
        _ => EventAction::None,
    }
}

/// Requests in a row that may go unanswered before GSP-RM is given up.
/// Stock counts three since boot with its default timeout; the waits here
/// are much shorter, so only an unbroken run counts.
pub const UNANSWERED_LIMIT: u8 = 3;

/// Whether requests may still be sent to this GSP-RM. A fatal state lasts
/// until the firmware is started again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SessionHealth {
    unanswered: u8,
    fatal: bool,
    /// The request being waited on goes to a channel known hung. GSP-RM
    /// answers such a request only after its own recovery of the channel
    /// (measured 1.2 to 1.7 s after the send on GB202, with every later
    /// request answered), so its silence says nothing about GSP-RM.
    silence_expected: bool,
}

impl SessionHealth {
    pub const fn new() -> Self {
        Self {
            unanswered: 0,
            fatal: false,
            silence_expected: false,
        }
    }

    /// Set around a request to a channel known hung, cleared after it. A
    /// wait that expires meanwhile is not counted towards the fatal state.
    pub fn expect_silence(&mut self, expected: bool) {
        self.silence_expected = expected;
    }

    pub const fn silence_expected(&self) -> bool {
        self.silence_expected
    }

    pub const fn fatal(&self) -> bool {
        self.fatal
    }

    pub const fn unanswered(&self) -> u8 {
        self.unanswered
    }

    pub fn set_fatal(&mut self) {
        self.fatal = true;
    }

    /// A reply arrived for the request that was waited on.
    pub fn answered(&mut self) {
        self.unanswered = 0;
    }

    /// A wait ran to its deadline. True when this one made the state fatal.
    pub fn timed_out(&mut self) -> bool {
        if self.silence_expected {
            return false;
        }
        self.unanswered = self.unanswered.saturating_add(1);
        if self.unanswered >= UNANSWERED_LIMIT && !self.fatal {
            self.fatal = true;
            return true;
        }
        false
    }

    /// 621.47 1401ba91d refuses a send, and 1401ba3cc leaves a wait, with
    /// this status once the fatal byte is set.
    pub const fn gate(&self) -> Result<(), NvStatus> {
        if self.fatal {
            Err(NvStatus::RESET_REQUIRED)
        } else {
            Ok(())
        }
    }
}

/// What `DxgkDdiSetPowerState` does on the adapter beyond recording the
/// state (621.47 141959184..141959226).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerStep {
    /// D0, D1, D2, and D3 for sleep or hibernate: recorded only here.
    Record,
    /// D3 with a shutdown action: GSP-RM is unloaded.
    ShutdownUnload,
}

/// `DEVICE_POWER_STATE` D3 and the three `POWER_ACTION` shutdown values
/// (shutdown, shutdown-reset, shutdown-off), which stock treats alike.
pub const POWER_DEVICE_D3: u32 = 4;
pub const ADAPTER_HARDWARE_UID: u32 = 0xffff_ffff;

pub const fn power_step(hardware_uid: u32, device_power_state: u32, action: u32) -> PowerStep {
    if hardware_uid == ADAPTER_HARDWARE_UID
        && device_power_state == POWER_DEVICE_D3
        && matches!(action, 4..=6)
    {
        PowerStep::ShutdownUnload
    } else {
        PowerStep::Record
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootPhase {
    Reset,
    SystemInfoSent,
    RegistrySent,
    InitDoneReceived,
    StaticInfoReceived,
    Ready,
}

impl BootPhase {
    pub const fn next_outbound_rpc(self) -> Option<u32> {
        match self {
            Self::Reset => Some(func::GSP_SET_SYSTEM_INFO),
            Self::SystemInfoSent => Some(func::SET_REGISTRY),
            Self::RegistrySent => None,
            Self::InitDoneReceived => Some(func::GET_GSP_STATIC_INFO),
            Self::StaticInfoReceived => Some(func::GSP_INIT_POST_OBJGPU),
            Self::Ready => None,
        }
    }

    pub const fn advance(self, msg_id: u32) -> Option<Self> {
        match (self, msg_id) {
            (Self::Reset, func::GSP_SET_SYSTEM_INFO) => Some(Self::SystemInfoSent),
            (Self::SystemInfoSent, func::SET_REGISTRY) => Some(Self::RegistrySent),
            (Self::RegistrySent, event::GSP_INIT_DONE) => Some(Self::InitDoneReceived),
            (Self::InitDoneReceived, func::GET_GSP_STATIC_INFO) => Some(Self::StaticInfoReceived),
            (Self::StaticInfoReceived, func::GSP_INIT_POST_OBJGPU) => Some(Self::Ready),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidArgument,
    BufferTooSmall,
    BadVersion,
    BadSignature,
    BadLength,
    BadChecksum,
    StaleMessage,
    QueueFull,
}

/// Exact 32-byte `rpc_message_header_v`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcHeader {
    pub header_version: u32,
    pub signature: u32,
    pub length: u32,
    pub function: u32,
    pub rpc_result: u32,
    pub rpc_result_private: u32,
    pub sequence: u32,
    pub cpu_rm_gfid: u32,
}

/// Valid prefix of the R620 RC_TRIGGERED v17_02 event. These are not
/// reply fields. MMU_FAULT_QUEUED has a different layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RecoveryEvent {
    pub engine: u32,
    pub channel: u32,
    pub exception: u32,
    pub address: u64,
    pub fault_type: u32,
}

impl RecoveryEvent {
    pub fn decode(header: &RpcHeader, body: &[u8]) -> Result<Option<Self>, Error> {
        if header.function != event::RC_TRIGGERED {
            return Ok(None);
        }
        let n = header.length as usize;
        if n > body.len() || n < RPC_HEADER_BYTES + 40 {
            return Err(Error::BadLength);
        }
        let payload = &body[RPC_HEADER_BYTES..n];
        let read =
            |i| u32::from_le_bytes([payload[i], payload[i + 1], payload[i + 2], payload[i + 3]]);
        Ok(Some(Self {
            engine: read(0),
            channel: read(4),
            exception: read(16),
            address: u64::from(read(28)) | u64::from(read(32)) << 32,
            fault_type: read(36),
        }))
    }
}

impl RpcHeader {
    pub const fn request(function: u32, payload_bytes: u32, sequence: u32, gfid: u32) -> Self {
        // 140648dba versus 1402e4020. The continuation starts
        // with a cleared 20h-byte header. The 1401b3550 provider
        // assigns the sequence independently for every fragment.
        let continuation = function == func::CONTINUATION_RECORD;
        let result = if continuation { 0 } else { RPC_RESULT_SENTINEL };
        Self {
            header_version: RPC_HEADER_VERSION,
            signature: RPC_SIGNATURE,
            length: payload_bytes.saturating_add(RPC_HEADER_BYTES as u32),
            function,
            rpc_result: result,
            rpc_result_private: result,
            sequence,
            cpu_rm_gfid: if continuation { 0 } else { gfid },
        }
    }

    pub const fn continuation(payload_bytes: u32, sequence: u32) -> Self {
        Self {
            header_version: RPC_HEADER_VERSION,
            signature: RPC_SIGNATURE,
            length: payload_bytes.saturating_add(RPC_HEADER_BYTES as u32),
            function: func::CONTINUATION_RECORD,
            rpc_result: 0,
            rpc_result_private: 0,
            sequence,
            cpu_rm_gfid: 0,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() < RPC_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0..4].copy_from_slice(&self.header_version.to_le_bytes());
        out[4..8].copy_from_slice(&self.signature.to_le_bytes());
        out[8..12].copy_from_slice(&self.length.to_le_bytes());
        out[12..16].copy_from_slice(&self.function.to_le_bytes());
        out[16..20].copy_from_slice(&self.rpc_result.to_le_bytes());
        out[20..24].copy_from_slice(&self.rpc_result_private.to_le_bytes());
        out[24..28].copy_from_slice(&self.sequence.to_le_bytes());
        out[28..32].copy_from_slice(&self.cpu_rm_gfid.to_le_bytes());
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < RPC_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let hdr = Self::read(bytes);
        if hdr.header_version != RPC_HEADER_VERSION {
            return Err(Error::BadVersion);
        }
        if hdr.signature != RPC_SIGNATURE {
            return Err(Error::BadSignature);
        }
        if (hdr.length as usize) < RPC_HEADER_BYTES {
            return Err(Error::BadLength);
        }
        Ok(hdr)
    }

    /// Reads the raw 32-byte RPC header without checking `header_version` or `signature`.
    ///
    /// Stock `GspMsgQueueReceiveStatus` (`_nv000342rm`) and `_kgspRpcDrainOneEvent` do not check
    /// `header_version` or `signature` on received status elements. Panics if `bytes.len() < 32`.
    pub fn read(bytes: &[u8]) -> Self {
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        Self {
            header_version: rd(0),
            signature: rd(4),
            length: rd(8),
            function: rd(12),
            rpc_result: rd(16),
            rpc_result_private: rd(20),
            sequence: rd(24),
            cpu_rm_gfid: rd(28),
        }
    }

    pub const fn status(&self) -> NvStatus {
        NvStatus(self.rpc_result)
    }
}

/// 40-byte R620 `GMCAPI_HEADER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GmcApiHeader {
    pub command: u32,
    pub size: u32,
    pub sequence: u64,
    pub param: u32,
}

impl GmcApiHeader {
    pub const fn request(command: u32, size: u32, sequence: u64, max_response_size: u32) -> Self {
        Self {
            command: command & GMCAPI_HEADER_COMMAND_ID_MASK,
            size,
            sequence,
            param: max_response_size,
        }
    }

    pub const fn response(command: u32, size: u32, sequence: u64, status: u32) -> Self {
        Self {
            command: (command & GMCAPI_HEADER_COMMAND_ID_MASK)
                | GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE,
            size,
            sequence,
            param: status,
        }
    }

    pub const fn is_response(&self) -> bool {
        (self.command & GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE) != 0
    }

    pub const fn command_id(&self) -> u32 {
        self.command & GMCAPI_HEADER_COMMAND_ID_MASK
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0x00..0x04].copy_from_slice(&self.command.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.size.to_le_bytes());
        out[0x08..0x10].copy_from_slice(&self.sequence.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.param.to_le_bytes());
        crate::le::idx::zero(&mut out[0x14..GMCAPI_HEADER_BYTES]);
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            command: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            size: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            sequence: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            param: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        })
    }
}

/// 32-bit folded 64-bit XOR checksum used by R580 `GSP_MSG_QUEUE_ELEMENT`.
pub fn message_checksum(bytes: &[u8]) -> u32 {
    let mut acc = 0u64;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        acc ^= u64::from_le_bytes(*chunk);
    }
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= u64::from(b) << (i * 8);
        }
        acc ^= tail;
    }
    (acc as u32) ^ ((acc >> 32) as u32)
}

/// Packs an R580 `GSP_MSG_QUEUE_ELEMENT` (`0x30`-byte header + `0x20`-byte `RpcHeader` + payload)
/// into `frame`, returning `(total_bytes, elem_count)`.
///
/// Exact layout (`+0x20` checksum, `+0x24` seqNum, `+0x28` elemCount) and 64-bit XOR-fold
/// checksum match stock `GspMsgQueueSendCommand` (`_nv000343rm`).
pub fn pack_message(
    frame: &mut [u8],
    seq_num: u32,
    rpc: &RpcHeader,
    payload: &[u8],
) -> Result<(usize, u32), Error> {
    let rpc_len = rpc.length as usize;
    if !(RPC_HEADER_BYTES..=RPC_MAX_LENGTH).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    let total = MSG_ELEM_HEADER_BYTES
        .checked_add(RPC_HEADER_BYTES)
        .and_then(|n| n.checked_add(payload.len()))
        .ok_or(Error::BadLength)?;
    if frame.len() < total || rpc_len != RPC_HEADER_BYTES + payload.len() {
        return Err(Error::BufferTooSmall);
    }
    zero_slice(&mut frame[..MSG_ELEM_HEADER_BYTES]);
    let elem_count = total.div_ceil(MSG_PAGE_BYTES) as u32;
    frame[0x24..0x28].copy_from_slice(&seq_num.to_le_bytes());
    frame[0x28..0x2c].copy_from_slice(&elem_count.to_le_bytes());
    rpc.encode(&mut frame[MSG_ELEM_HEADER_BYTES..MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES])?;
    copy_slice(
        &mut frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES..total],
        payload,
    );
    let aligned_total = (total + 7) & !7;
    if frame.len() >= aligned_total {
        zero_slice(&mut frame[total..aligned_total]);
    }
    let csum = message_checksum(&frame[0..total]);
    frame[0x20..0x24].copy_from_slice(&csum.to_le_bytes());
    Ok((total, elem_count))
}

/// Verifies checksum and decodes an R580 `GSP_MSG_QUEUE_ELEMENT` frame into
/// `(seq_num, RpcHeader, payload)`.
pub fn unpack_message(frame: &[u8]) -> Result<(u32, RpcHeader, &[u8]), Error> {
    if frame.len() < MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES {
        return Err(Error::BufferTooSmall);
    }
    let rpc = RpcHeader::decode(&frame[MSG_ELEM_HEADER_BYTES..])?;
    let rpc_len = rpc.length as usize;
    if !(RPC_HEADER_BYTES..=RPC_MAX_LENGTH).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    let total = MSG_ELEM_HEADER_BYTES
        .checked_add(rpc_len)
        .ok_or(Error::BadLength)?;
    if total > frame.len() {
        return Err(Error::BadLength);
    }
    if message_checksum(&frame[0..total]) != 0 {
        return Err(Error::BadChecksum);
    }
    let seq_num = u32::from_le_bytes([frame[0x24], frame[0x25], frame[0x26], frame[0x27]]);
    Ok((
        seq_num,
        rpc,
        &frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES..total],
    ))
}

/// Packs an R620 MCTP+NVDM `GSP_MSG_QUEUE_ELEMENT` frame carrying a vGPU RPC.
pub fn pack_message_620(
    frame: &mut [u8],
    nvdm_type: u8,
    rpc: &RpcHeader,
    payload: &[u8],
    encrypted: bool,
    auth_tag: Option<&[u8; 16]>,
) -> Result<(usize, u32), Error> {
    let hdr_bytes = if encrypted {
        MSG_ELEM_HDR_620_WITH_ENC
    } else {
        MSG_ELEM_HDR_620_NO_ENC
    };
    let rpc_len = rpc.length as usize;
    let rpc_max = if encrypted {
        RPC_MAX_LENGTH_620_ENCRYPTED
    } else {
        RPC_MAX_LENGTH_620
    };
    if !(RPC_HEADER_BYTES..=rpc_max).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    if rpc_len != RPC_HEADER_BYTES + payload.len() {
        return Err(Error::BufferTooSmall);
    }
    let total = hdr_bytes.checked_add(rpc_len).ok_or(Error::BadLength)?;
    let elem_count = total.div_ceil(MSG_PAGE_BYTES) as u32;
    let mctp_payload_size = if encrypted {
        (elem_count as usize) * MSG_PAGE_BYTES
    } else {
        total
    };
    if frame.len() < total {
        return Err(Error::BufferTooSmall);
    }
    crate::le::idx::zero(&mut frame[..hdr_bytes]);
    frame[0x00..0x04].copy_from_slice(&MCTP_MAGIC.to_le_bytes());
    frame[0x04..0x08].copy_from_slice(&(mctp_payload_size as u32).to_le_bytes());
    frame[0x08..0x0c].copy_from_slice(&mctp_create_transport_header(1, 1, 0, 0, 0).to_le_bytes());
    frame[0x0c..0x10].copy_from_slice(&mctp_create_nvdm_header(nvdm_type).to_le_bytes());
    if encrypted {
        if let Some(tag) = auth_tag {
            frame[0x10..0x20].copy_from_slice(tag);
        }
        frame[0x20..0x24].copy_from_slice(&(rpc_len as u32).to_le_bytes());
    } else {
        frame[0x10..0x14].copy_from_slice(&(rpc_len as u32).to_le_bytes());
    }
    rpc.encode(&mut frame[hdr_bytes..hdr_bytes + RPC_HEADER_BYTES])?;
    copy_slice(&mut frame[hdr_bytes + RPC_HEADER_BYTES..total], payload);
    Ok((total, elem_count))
}

/// 1402e3f9a. Both the outer transport and inner RPC lengths
/// describe this fragment, including the first of several records.
pub fn pack_rpc_chunk_620(
    frame: &mut [u8],
    nvdm_type: u8,
    rpc: &RpcHeader,
    chunk: &[u8],
) -> Result<(usize, u32), Error> {
    if chunk.len() > RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES {
        return Err(Error::BadLength);
    }
    let part = RpcHeader {
        length: (RPC_HEADER_BYTES + chunk.len()) as u32,
        ..*rpc
    };
    pack_message_620(frame, nvdm_type, &part, chunk, false, None)
}

/// Packs an R620 MCTP+NVDM `NVDM_TYPE_GMCAPI` (`0x26`) command frame (`0x18` MCTP header +
/// `0x28` `GMCAPI_HEADER` + `payload`) into `frame`, returning `(total_bytes, element_pages)`.
pub fn pack_gmcapi_620(
    frame: &mut [u8],
    header: &GmcApiHeader,
    payload: &[u8],
) -> Result<(usize, u32), Error> {
    let gmc_len = GMCAPI_HEADER_BYTES
        .checked_add(payload.len())
        .ok_or(Error::BadLength)?;
    if gmc_len > RPC_MAX_LENGTH_620 {
        return Err(Error::BadLength);
    }
    let total = MSG_ELEM_HDR_620_NO_ENC + gmc_len;
    let elem_count = total.div_ceil(MSG_PAGE_BYTES) as u32;
    if frame.len() < total {
        return Err(Error::BufferTooSmall);
    }
    crate::le::idx::zero(&mut frame[..MSG_ELEM_HDR_620_NO_ENC]);
    frame[0x00..0x04].copy_from_slice(&MCTP_MAGIC.to_le_bytes());
    frame[0x04..0x08].copy_from_slice(&(total as u32).to_le_bytes());
    frame[0x08..0x0c].copy_from_slice(&mctp_create_transport_header(1, 1, 0, 0, 0).to_le_bytes());
    frame[0x0c..0x10].copy_from_slice(&mctp_create_nvdm_header(NVDM_TYPE_GMCAPI).to_le_bytes());
    frame[0x10..0x14].copy_from_slice(&(gmc_len as u32).to_le_bytes());
    header.encode(
        &mut frame[MSG_ELEM_HDR_620_NO_ENC..MSG_ELEM_HDR_620_NO_ENC + GMCAPI_HEADER_BYTES],
    )?;
    frame[MSG_ELEM_HDR_620_NO_ENC + GMCAPI_HEADER_BYTES..total].copy_from_slice(payload);
    Ok((total, elem_count))
}

/// Version and vendor precede magic and the SEEN decision (140647d19).
pub(super) fn transport_type(frame: &[u8]) -> Result<(u8, bool), Error> {
    if frame.len() < 16 {
        return Err(Error::BufferTooSmall);
    }
    if mctp_header_version(rd_u32(frame, 8)) != MCTP_HEADER_VERSION_1 as u8 {
        return Err(Error::BadVersion);
    }
    let nvdm = rd_u32(frame, 12);
    if nvdm_header_vendor_id(nvdm) != MCTP_MSG_HEADER_VENDOR_ID_NV as u16 {
        return Err(Error::BadSignature);
    }
    let seen = match rd_u32(frame, 0) {
        MCTP_MAGIC => false,
        MCTP_MAGIC_SEEN => true,
        _ => return Err(Error::BadSignature),
    };
    Ok((nvdm_header_type(nvdm), seen))
}

/// Validate the physical MCTP and NVDM spans. An RPC continuation may
/// declare a logical length larger than this one physical record.
pub fn unpack_raw_620(frame: &[u8], encrypted: bool) -> Result<(u8, &[u8]), Error> {
    let hdr = if encrypted {
        MSG_ELEM_HDR_620_WITH_ENC
    } else {
        MSG_ELEM_HDR_620_NO_ENC
    };
    if frame.len() < hdr {
        return Err(Error::BufferTooSmall);
    }
    let outer = rd_u32(frame, 4) as usize;
    if !(hdr..=MSG_ELEM_MAX_BYTES.min(frame.len())).contains(&outer) {
        return Err(Error::BadLength);
    }
    let (kind, seen) = transport_type(frame)?;
    if seen {
        return Err(Error::StaleMessage);
    }
    let size = rd_u32(frame, hdr - 8) as usize;
    let body = frame[hdr..outer].get(..size).ok_or(Error::BadLength)?;
    Ok((kind, body))
}

/// Decode a self-contained RPC. Use unpack_raw_620 for primary records
/// carrying a logical length that spans more than one physical message.
pub fn unpack_message_620(frame: &[u8], encrypted: bool) -> Result<(u8, RpcHeader, &[u8]), Error> {
    let (kind, body) = unpack_raw_620(frame, encrypted)?;
    let rpc = RpcHeader::decode(body)?;
    let payload = body
        .get(RPC_HEADER_BYTES..rpc.length as usize)
        .ok_or(Error::BadLength)?;
    Ok((kind, rpc, payload))
}

/// Ring-buffer page arithmetic for one GSP-RM command or status queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueRing {
    pub pages: u32,
    pub read_ptr: u32,
    pub write_ptr: u32,
}

impl QueueRing {
    pub const fn new(pages: u32) -> Self {
        Self {
            pages,
            read_ptr: 0,
            write_ptr: 0,
        }
    }

    pub const fn free_pages(&self) -> u32 {
        match super::gsp_queue::CommandCursor::from_counters(
            self.pages,
            self.write_ptr,
            self.read_ptr,
        ) {
            Some(cursor) => cursor.available(),
            None => 0,
        }
    }

    pub fn reserve(&mut self, elem_pages: u32) -> Result<u32, Error> {
        if elem_pages == 0 || elem_pages > self.free_pages() {
            return Err(Error::QueueFull);
        }
        let start = self.write_ptr % self.pages;
        self.write_ptr = self.write_ptr.wrapping_add(elem_pages);
        Ok(start)
    }

    pub fn consume(&mut self, elem_pages: u32) {
        if let Some(cursor) = super::gsp_queue::MessageCursor::from_counters(
            self.pages,
            self.read_ptr,
            self.write_ptr,
        ) {
            if elem_pages <= cursor.available() {
                self.read_ptr = self.read_ptr.wrapping_add(elem_pages);
            }
        }
    }
}

fn rd_u16(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

fn rd_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn rd_u64(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

fn wr_u16(out: &mut [u8], off: usize, v: u16) {
    let b = v.to_le_bytes();
    out[off..off + 2].copy_from_slice(&b);
}

fn wr_u32(out: &mut [u8], off: usize, v: u32) {
    let b = v.to_le_bytes();
    out[off..off + 4].copy_from_slice(&b);
}

fn wr_u64(out: &mut [u8], off: usize, v: u64) {
    let b = v.to_le_bytes();
    out[off..off + 8].copy_from_slice(&b);
}

/// Fixed payload byte size of `GSP_SET_SYSTEM_INFO` (`func::GSP_SET_SYSTEM_INFO = 0x48`, `_nv054780rm`).
pub const GSP_SET_SYSTEM_INFO_BYTES: usize = 0x3a8;

/// 9-byte PCI device identity block (`BUSINFO`, `fhbBusInfo` at `+0x8a` and `chipsetIDInfo` at `+0x94`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PciBusInfo {
    pub device_id: u16,
    pub vendor_id: u16,
    pub subdevice_id: u16,
    pub subvendor_id: u16,
    pub revision_id: u8,
}

impl PciBusInfo {
    fn encode(&self, out: &mut [u8], off: usize) {
        wr_u16(out, off, self.device_id);
        wr_u16(out, off + 2, self.vendor_id);
        wr_u16(out, off + 4, self.subdevice_id);
        wr_u16(out, off + 6, self.subvendor_id);
        out[off + 8] = self.revision_id;
    }

    fn decode(bytes: &[u8], off: usize) -> Self {
        Self {
            device_id: rd_u16(bytes, off),
            vendor_id: rd_u16(bytes, off + 2),
            subdevice_id: rd_u16(bytes, off + 4),
            subvendor_id: rd_u16(bytes, off + 6),
            revision_id: bytes[off + 8],
        }
    }
}

/// Exact wire layout of `GSP_SET_SYSTEM_INFO` (`0x3a8` bytes, matching `nvdriver/src/nvidia/src/gpu/ga10x_gsp.rs`
/// `write_system_info` verified on real Turing/Ampere/Ada/Blackwell silicon).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GspSystemInfo {
    pub gpu_phys_addr: u64,              // +0x00 BAR0 physical address
    pub gpu_phys_fb_addr: u64,           // +0x08 BAR1 physical address
    pub gpu_phys_inst_addr: u64,         // +0x10 BAR2/BAR3 physical address
    pub gpu_phys_io_addr: u64,           // +0x18 PCI I/O BAR (0 on Blackwell)
    pub nv_domain_bus_device_func: u64,  // +0x20 (domain << 32) | (bus << 8) | slot
    pub notify_op_shared_surf_addr: u64, // +0x30 notifyOpSharedSurfacePhysAddr
    pub console_mem_size: u64,           // +0x40 ReservedConsoleDispMemSize (0 under passthrough)
    pub max_user_va: u64,                // +0x48
    pub pci_config_mirror_base: u32,     // +0x50 (0 on Blackwell; 0x88000 TU..AD; 0x92000 GH100)
    pub pci_config_mirror_size: u32,     // +0x54 (0 on Blackwell; 0x1000 TU..GH100)
    pub pci_vendor_device_id: u32,       // +0x58 (device << 16) | vendor
    pub pci_sub_id: u32,                 // +0x5c (subsys_dev << 16) | subsys_ven
    pub pci_rev_id: u32,                 // +0x60 revision
    pub oor_arch: u8,                    // +0x68 OOR_ARCH (0 = X86_64, 3 = AARCH64, 4 = NONE)
    pub cl_pdb_properties: u64,          // +0x70 bit 0 = PCIe root port / sysmem access
    pub chipset: u32,                    // +0x78 clFindFHBAndGetChipsetInfoIndex chipset ID
    pub behind_bridge: bool,             // +0x7c bGpuBehindBridge
    pub flr_supported: bool,             // +0x7d bFlrSupported
    pub bar0_64b: bool,                  // +0x7e b64bBar0Supported
    pub chipset_l1ss_enable: u32,        // +0x80 upstream L1SS control
    pub upstream_l0s_unsupported: bool,  // +0x84 bUpstreamL0sUnsupported
    pub upstream_l1_unsupported: bool,   // +0x85 bUpstreamL1Unsupported
    pub upstream_address_valid: bool,    // +0x89 upstreamAddressValid
    pub fhb_bus_info: PciBusInfo,        // +0x8a FHBBusInfo (9 bytes)
    pub chipset_id_info: PciBusInfo,     // +0x94 chipsetIDInfo (9 bytes)
    pub hypervisor_type: u32,            // +0x344 HYPERVISOR_TYPE (4 = OS_HYPERVISOR_UNKNOWN)
    pub is_passthru: bool,               // +0x34a bIsPassthru
    pub is_primary: bool,                // +0x380 bIsPrimary
    pub link_cap: u32,                   // +0x384 PCI_EXP_LNKCAP
    pub host_page_size: u64,             // +0x398 host PAGE_SIZE (0x1000)
}

/// Alias matching upstream `nvdriver`'s `GspSetSystemInfo`.
pub type GspSetSystemInfo = GspSystemInfo;

impl GspSystemInfo {
    /// Populates R580 `clPdbProperties`, `chipset`, `chipsetL1ssEnable`, and `chipsetIDInfo`
    /// matching stock 580.178.04 `clFindFHBAndGetChipsetInfoIndex` and `clSyncWithGsp`
    /// (ported from `nvdriver/nvdriver` `1e84038f`, `#260`).
    ///
    /// Preserves the PCIe configuration access policy bit (`bit 0`). Upstream port L1 (`bit 13`)
    /// and LTR (`bit 27`) capability bits are independent of OS ASPM state and chipset setup.
    pub fn set_pcie_chipset(
        &mut self,
        upstream_l1: bool,
        upstream_ltr: bool,
        l1ss_control: u32,
        mut bridge_subsystem: impl FnMut(u16, u16) -> Option<(u16, u16)>,
    ) {
        self.cl_pdb_properties =
            1 | (u64::from(upstream_l1) << 13) | (u64::from(upstream_ltr) << 27);
        self.chipset_l1ss_enable = l1ss_control;
        let host = self.fhb_bus_info;
        // The chipset copy of BUSINFO contains the four PCI IDs only.
        self.chipset_id_info = PciBusInfo {
            revision_id: 0,
            ..host
        };
        self.chipset = 0;
        if host.vendor_id != 0x1022 {
            return;
        }

        // All AMD entries in the 580 chipset table, in exact table order (790e matches
        // before 14d8 even if 14d8 has the lower BDF).
        const ASPM_POR: u64 = 1 << 7;
        const L1_DISABLED: u64 = 1 << 9;
        const WAR_4802761: u64 = 1 << 10;
        const WAR_AMD_5107271: u64 = 1 << 37;
        for (device_id, chipset, flags) in [
            (0x9601, 0x1041, ASPM_POR),                   // GX890
            (0x9600, 0x1038, ASPM_POR | L1_DISABLED),     // RS780
            (0x790e, 0x1042, ASPM_POR | WAR_AMD_5107271), // X370
            (0x14d8, 0x106a, WAR_4802761),                // Raphael
        ] {
            if let Some((subvendor_id, subdevice_id)) = bridge_subsystem(host.vendor_id, device_id)
            {
                self.chipset_id_info = PciBusInfo {
                    device_id,
                    vendor_id: host.vendor_id,
                    subdevice_id,
                    subvendor_id,
                    revision_id: 0,
                };
                self.chipset = chipset;
                self.cl_pdb_properties |= flags;
                break;
            }
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GSP_SET_SYSTEM_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice(&mut out[..GSP_SET_SYSTEM_INFO_BYTES]);
        wr_u64(out, 0x00, self.gpu_phys_addr);
        wr_u64(out, 0x08, self.gpu_phys_fb_addr);
        wr_u64(out, 0x10, self.gpu_phys_inst_addr);
        wr_u64(out, 0x18, self.gpu_phys_io_addr);
        wr_u64(out, 0x20, self.nv_domain_bus_device_func);
        wr_u64(out, 0x30, self.notify_op_shared_surf_addr);
        wr_u64(out, 0x40, self.console_mem_size);
        wr_u64(out, 0x48, self.max_user_va);
        wr_u32(out, 0x50, self.pci_config_mirror_base);
        wr_u32(out, 0x54, self.pci_config_mirror_size);
        wr_u32(out, 0x58, self.pci_vendor_device_id);
        wr_u32(out, 0x5c, self.pci_sub_id);
        wr_u32(out, 0x60, self.pci_rev_id);
        out[0x68] = self.oor_arch;
        wr_u64(
            out,
            0x70,
            if self.cl_pdb_properties != 0 {
                self.cl_pdb_properties
            } else {
                1
            },
        );
        wr_u32(out, 0x78, self.chipset);
        out[0x7c] = u8::from(self.behind_bridge);
        out[0x7d] = u8::from(self.flr_supported);
        out[0x7e] = u8::from(self.bar0_64b);
        wr_u32(out, 0x80, self.chipset_l1ss_enable);
        out[0x84] = u8::from(self.upstream_l0s_unsupported);
        out[0x85] = u8::from(self.upstream_l1_unsupported);
        out[0x89] = u8::from(self.upstream_address_valid);
        self.fhb_bus_info.encode(out, 0x8a);
        self.chipset_id_info.encode(out, 0x94);
        wr_u32(out, 0x344, self.hypervisor_type);
        out[0x34a] = u8::from(self.is_passthru);
        out[0x380] = u8::from(self.is_primary);
        wr_u32(out, 0x384, self.link_cap);
        wr_u64(
            out,
            0x398,
            if self.host_page_size != 0 {
                self.host_page_size
            } else {
                0x1000
            },
        );
        Ok(GSP_SET_SYSTEM_INFO_BYTES)
    }

    /// Encodes the R620 (`621.01` `0x1401adba0`) `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`) 64-bit
    /// TLV input stream containing PCI identity, BAR0/1/2/IO addresses, BDF, bus/OS types,
    /// VA/page-size config, feature masks, and `"NVRM"` / `"621.01"` version tags.
    pub fn encode_r620_gsp_init_tlv(
        &self,
        platform: super::gsp_boot::request::PlatformRecord,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let [selector, stb] = platform.words();
        let host_pg = if self.host_page_size != 0 {
            self.host_page_size as u32
        } else {
            0x1000
        };
        let words: [u64; 46] = [
            // Tag 0x0001: PCI device/subsys/rev (3 x u32)
            0x0000_0003_1000_0001,
            (u64::from(self.pci_sub_id) << 32) | u64::from(self.pci_vendor_device_id),
            u64::from(self.pci_rev_id),
            // Tag 0x1010: BAR0, BAR1, BAR2, IO physical addresses (4 x u64)
            0x0000_0004_2000_1010,
            self.gpu_phys_addr,
            self.gpu_phys_fb_addr,
            self.gpu_phys_inst_addr,
            self.gpu_phys_io_addr,
            // Tag 0x1020: nvDomainBusDeviceFunc (1 x u64)
            0x0000_0001_2000_1020,
            self.nv_domain_bus_device_func,
            // Tag 0x0070: bus type = 1 (PCIe, verified at 621.01 0x1401adcc1)
            0x0000_0001_0000_0070,
            // Tag 0x0071: OS type = 2 (Windows, verified at 621.01 0x1401add12)
            0x0000_0002_0000_0071,
            // Tag 0x0010..0x0011: pciConfigMirrorBase (lo32) + pciConfigMirrorSize (hi32)
            // (verified at 621.01 0x1401add87 and gsp_ga10x.bin rm.elf 0x19352ac/0x1935292 -> s6+0x50/0x54)
            0x0000_0002_1000_0010,
            (u64::from(self.pci_config_mirror_size) << 32) | u64::from(self.pci_config_mirror_base),
            // Tag 0x0031: inline u32 = 0
            0x0000_0000_0000_0031,
            // Tag 0x0050: upstream bridge IDs (3 x u32)
            0x0000_0003_1000_0050,
            0,
            0,
            // Tag 0x1030: 1 x u64 = 0
            0x0000_0001_2000_1030,
            0,
            // Tag 0x0020: inline u32 = 0
            0x0000_0000_0000_0020,
            // Tag 0x1031: maxUserVa + osTime (2 x u64)
            0x0000_0002_2000_1031,
            self.max_user_va,
            0,
            // Tag 0x0078: hostPageSize = 0x1000 (verified at 621.01 0x1401ae062 -> 0x14001ae90)
            (u64::from(host_pg) << 32) | 0x0000_0078,
            // Tag 0x00a0..0x00a2: mandatory RM timeouts (1.8s, 1.8s, 30s; verified at 621.01 0x1401ae08f
            // and enforced non-zero in gsp_ga10x.bin rm.elf 0x1938ed6..0x1938ef6)
            0x0000_0003_1000_00a0,
            0x001b_7740_001b_7740,
            0x0000_0000_01c9_c380,
            // 1401AE359..390, from the same platform as Device 00800289.
            0x0000_0002_1000_0040,
            u64::from(selector) | (u64::from(stb) << 32),
            // Tag 0x0060: inline u32 = 0 (CPU/OS capability flags)
            0x0000_0000_0000_0060,
            // Tag 0x1000: feature flag bitmasks (4 x u64, 0x20 verified at 621.01 0x1401ae539)
            0x0000_0004_2000_1000,
            0,
            0x20,
            0,
            0,
            // Tag 0x1100: driver tag string "NVRM\0" (len 5)
            0x0000_0005_3000_1100,
            u64::from_le_bytes(*b"NVRM\0\0\0\0"),
            // Tag 0x1101: driver version string "621.01\0" (len 7)
            0x0000_0007_3000_1101,
            u64::from_le_bytes(*b"621.01\0\0"),
            // Tag 0x1102: build CL (`0x025594e5` matching 621.01 gsp_ga10x.bin 0x1938bec)
            0x0255_94e5_0000_1102,
            // Tag 0x1110: ABI revision = 3 (verified at 621.01 0x1401ae77f)
            0x0000_0003_0000_1110,
            // Tag 0x3070 + 0x3071: minimal registry entry ("RmGspLogLevel\0" = 0) so rm.elf
            // `0x1935794` sets `bRegistryInitialized = 1` (verified at 621.01 0x1401ad4f7..0x1401ad55a).
            0x0000_000e_3000_3070,
            u64::from_le_bytes(*b"RmGspLog"),
            u64::from_le_bytes(*b"Level\0\0\0"),
            0x0000_0000_0000_3071,
        ];
        let total = words.len() * 8;
        if out.len() < total {
            return Err(Error::BufferTooSmall);
        }
        for (i, &w) in words.iter().enumerate() {
            wr_u64(out, i * 8, w);
        }
        Ok(total)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GSP_SET_SYSTEM_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            gpu_phys_addr: rd_u64(bytes, 0x00),
            gpu_phys_fb_addr: rd_u64(bytes, 0x08),
            gpu_phys_inst_addr: rd_u64(bytes, 0x10),
            gpu_phys_io_addr: rd_u64(bytes, 0x18),
            nv_domain_bus_device_func: rd_u64(bytes, 0x20),
            notify_op_shared_surf_addr: rd_u64(bytes, 0x30),
            console_mem_size: rd_u64(bytes, 0x40),
            max_user_va: rd_u64(bytes, 0x48),
            pci_config_mirror_base: rd_u32(bytes, 0x50),
            pci_config_mirror_size: rd_u32(bytes, 0x54),
            pci_vendor_device_id: rd_u32(bytes, 0x58),
            pci_sub_id: rd_u32(bytes, 0x5c),
            pci_rev_id: rd_u32(bytes, 0x60),
            oor_arch: bytes[0x68],
            cl_pdb_properties: rd_u64(bytes, 0x70),
            chipset: rd_u32(bytes, 0x78),
            behind_bridge: bytes[0x7c] != 0,
            flr_supported: bytes[0x7d] != 0,
            bar0_64b: bytes[0x7e] != 0,
            chipset_l1ss_enable: rd_u32(bytes, 0x80),
            upstream_l0s_unsupported: bytes[0x84] != 0,
            upstream_l1_unsupported: bytes[0x85] != 0,
            upstream_address_valid: bytes[0x89] != 0,
            fhb_bus_info: PciBusInfo::decode(bytes, 0x8a),
            chipset_id_info: PciBusInfo::decode(bytes, 0x94),
            hypervisor_type: rd_u32(bytes, 0x344),
            is_passthru: bytes[0x34a] != 0,
            is_primary: bytes[0x380] != 0,
            link_cap: rd_u32(bytes, 0x384),
            host_page_size: rd_u64(bytes, 0x398),
        })
    }

    /// Computes and stores `console_mem_size` (`+0x40`) for the R580 `GSP_SET_SYSTEM_INFO` path
    /// (ports `nvdriver/nvdriver` `5a51f93a`, issue `#238`):
    ///
    /// - Returns `0` when the display engine is fused off (`display_fused_off`) or the GPU is
    ///   virtual (`is_virtual`, per [`is_virtual_device`]).
    /// - Otherwise applies [`reserved_console_size_r580`], which omits the 256 KiB legacy VGA
    ///   text reservation under passthrough (`passthru == true`) while keeping any firmware
    ///   framebuffer console size (`fb_console > 0`) rounded up to 64 KiB.
    pub fn set_r580_console_mem_size(
        &mut self,
        display_fused_off: bool,
        is_virtual: bool,
        fb_console: u64,
        primary_vga: bool,
        passthru: bool,
    ) {
        self.console_mem_size = if display_fused_off || is_virtual {
            0
        } else {
            reserved_console_size_r580(fb_console, primary_vga, passthru)
        };
    }
}

/// Legacy VGA text console case of `RmSetConsolePreservationParams`: the boot VGA device without
/// a firmware framebuffer console (`fb_console == 0`), whose VGA text memory sits at VRAM offset 0.
pub const fn legacy_vga_console(fb_console: u64, primary_vga: bool) -> bool {
    fb_console == 0 && primary_vga
}

/// `RmSetConsolePreservationParams`: `Ram.ReservedConsoleDispMemSize` sent to GSP-RM as
/// `consoleMemSize` / `NVGMC_SI_CONSOLE_MEM_SIZE`.
///
/// `fb_console` is the size in bytes of a firmware framebuffer console mapped on this GPU (`0`
/// when none). Without one, the boot VGA device (`primary_vga`) reserves 256 KiB (`0x4_0000`)
/// for VGA text modes. Rounded up to 64 KiB (`NV_ALIGN_UP(size, 0x10000)`).
pub const fn reserved_console_size(fb_console: u64, primary_vga: bool) -> u64 {
    let size = if legacy_vga_console(fb_console, primary_vga) {
        0x4_0000
    } else {
        fb_console
    };
    size.div_ceil(0x1_0000).saturating_mul(0x1_0000)
}

/// [`reserved_console_size`] as R580 CPU-RM computes it for `GspSystemInfo.consoleMemSize`
/// (ports `nvdriver/nvdriver` `5a51f93a`, issue `#238`):
///
/// `RmDeterminePrimaryDevice` clears `primary_vga` under passthrough (`IS_PASSTHRU`), so a
/// passed-through GPU receives no 256 KiB VGA text reservation while a firmware console mapped
/// on the GPU (`fb_console > 0`) keeps its 64 KiB-aligned size.
pub const fn reserved_console_size_r580(fb_console: u64, primary_vga: bool, passthru: bool) -> u64 {
    reserved_console_size(fb_console, primary_vga && !passthru)
}

/// Returns `true` when the GPU is virtual (`GPU+0xe00`), matching `_nv031364rm` from
/// `PMC_BOOT_1` (BAR0 `0x0000_0004`) bits `17:16`:
///
/// - `2` -> SR-IOV virtual function (`true`, does not invoke `read_8f020`)
/// - `1` -> reads BAR0 `0x0008_f020` via `read_8f020` and checks `((val >> 12) & 3).wrapping_sub(1) > 2`
///   (i.e. bits `13:12 == 0` -> `true`, `1..=3` -> `false`)
/// - `0` or `3` -> physical GPU (`false`, does not invoke `read_8f020`)
pub fn is_virtual_device<E>(
    boot1: u32,
    read_8f020: impl FnOnce() -> Result<u32, E>,
) -> Result<bool, E> {
    Ok(match (boot1 >> 16) & 3 {
        2 => true,
        1 => ((read_8f020()? >> 12) & 3).wrapping_sub(1) > 2,
        _ => false,
    })
}

/// Core `GspStaticConfigInfo` subset returned by `GET_GSP_STATIC_INFO` (`0x41`).
pub const GSP_STATIC_CONFIG_INFO_BYTES: usize = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspStaticConfigInfo {
    pub fb_length: u64,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    pub vmmu_segment_size: u64,
    pub internal_client: u32,
    pub internal_device: u32,
    pub internal_subdevice: u32,
    pub sm_count: u32,
    pub gpu_name: [u8; 64],
}

impl Default for GspStaticConfigInfo {
    fn default() -> Self {
        Self {
            fb_length: 0,
            bar1_pde_base: 0,
            bar2_pde_base: 0,
            vmmu_segment_size: 0,
            internal_client: 0,
            internal_device: 0,
            internal_subdevice: 0,
            sm_count: 0,
            gpu_name: [0u8; 64],
        }
    }
}

impl GspStaticConfigInfo {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GSP_STATIC_CONFIG_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        zero_slice(&mut out[..GSP_STATIC_CONFIG_INFO_BYTES]);
        wr_u64(out, 0x00, self.fb_length);
        wr_u64(out, 0x08, self.bar1_pde_base);
        wr_u64(out, 0x10, self.bar2_pde_base);
        wr_u64(out, 0x18, self.vmmu_segment_size);
        wr_u32(out, 0x20, self.internal_client);
        wr_u32(out, 0x24, self.internal_device);
        wr_u32(out, 0x28, self.internal_subdevice);
        wr_u32(out, 0x2c, self.sm_count);
        copy_slice(&mut out[0x40..0x80], &self.gpu_name);
        Ok(GSP_STATIC_CONFIG_INFO_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GSP_STATIC_CONFIG_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let mut gpu_name = [0u8; 64];
        copy_slice(&mut gpu_name, &bytes[0x40..0x80]);
        Ok(Self {
            fb_length: rd_u64(bytes, 0x00),
            bar1_pde_base: rd_u64(bytes, 0x08),
            bar2_pde_base: rd_u64(bytes, 0x10),
            vmmu_segment_size: rd_u64(bytes, 0x18),
            internal_client: rd_u32(bytes, 0x20),
            internal_device: rd_u32(bytes, 0x24),
            internal_subdevice: rd_u32(bytes, 0x28),
            sm_count: rd_u32(bytes, 0x2c),
            gpu_name,
        })
    }

    /// Standalone projection for offline clients. Live sessions use their resident
    /// [`R620StaticConfig`] so the full destination never occupies a kernel stack frame.
    pub fn decode_r620_gsp_init_tlv(bytes: &[u8]) -> Result<Self, Error> {
        let mut config = R620StaticConfig::default();
        config.decode(bytes, |_| {})?;
        Ok(config.info())
    }
}

/// `PACKED_REGISTRY_ENTRY` value type (`1=DWORD, 2=BINARY, 3=STRING`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryEntryType {
    None = 0,
    Dword = 1,
    Binary = 2,
    String = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryValue<'a> {
    Dword(u32),
    Binary(&'a [u8]),
    String(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryEntry<'a> {
    pub name: &'a str,
    pub value: RegistryValue<'a>,
}

pub fn packed_registry_size(entries: &[RegistryEntry<'_>]) -> Result<usize, Error> {
    let mut total = 8usize
        .checked_add(entries.len().checked_mul(16).ok_or(Error::BadLength)?)
        .ok_or(Error::BadLength)?;
    for entry in entries {
        total = total
            .checked_add(entry.name.len())
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::BadLength)?;
        match entry.value {
            RegistryValue::Dword(_) => {}
            RegistryValue::Binary(b) | RegistryValue::String(b) => {
                total = total.checked_add(b.len()).ok_or(Error::BadLength)?;
            }
        }
    }
    Ok(total)
}

pub fn encode_packed_registry(
    entries: &[RegistryEntry<'_>],
    out: &mut [u8],
) -> Result<usize, Error> {
    let total = packed_registry_size(entries)?;
    if out.len() < total {
        return Err(Error::BufferTooSmall);
    }
    zero_slice(&mut out[..total]);
    wr_u32(out, 0x00, total as u32);
    wr_u32(out, 0x04, entries.len() as u32);
    let mut data_off = 8 + entries.len() * 16;
    for (idx, entry) in entries.iter().enumerate() {
        let eoff = 8 + idx * 16;
        let name_bytes = entry.name.as_bytes();
        wr_u32(out, eoff, data_off as u32);
        copy_slice(&mut out[data_off..data_off + name_bytes.len()], name_bytes);
        out[data_off + name_bytes.len()] = 0;
        data_off += name_bytes.len() + 1;
        match entry.value {
            RegistryValue::Dword(v) => {
                out[eoff + 4] = RegistryEntryType::Dword as u8;
                wr_u32(out, eoff + 8, v);
                wr_u32(out, eoff + 12, 4);
            }
            RegistryValue::Binary(b) => {
                out[eoff + 4] = RegistryEntryType::Binary as u8;
                if !b.is_empty() {
                    wr_u32(out, eoff + 8, data_off as u32);
                    wr_u32(out, eoff + 12, b.len() as u32);
                    copy_slice(&mut out[data_off..data_off + b.len()], b);
                    data_off += b.len();
                }
            }
            RegistryValue::String(s) => {
                out[eoff + 4] = RegistryEntryType::String as u8;
                if !s.is_empty() {
                    wr_u32(out, eoff + 8, data_off as u32);
                    wr_u32(out, eoff + 12, s.len() as u32);
                    copy_slice(&mut out[data_off..data_off + s.len()], s);
                    data_off += s.len();
                }
            }
        }
    }
    Ok(total)
}

/// Feature-unlock registry configuration carried over from `nvdriver`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspUnlockRegistryConfig {
    pub enable_resizable_bar: bool,
    pub enable_dyn_bar1_p2p: bool,
    pub unpriv_profiling: bool,
    pub disable_ecc: bool,
}

impl Default for GspUnlockRegistryConfig {
    fn default() -> Self {
        Self {
            enable_resizable_bar: true,
            enable_dyn_bar1_p2p: true,
            unpriv_profiling: true,
            disable_ecc: false,
        }
    }
}

pub fn pack_unlock_registry(cfg: GspUnlockRegistryConfig, out: &mut [u8]) -> Result<usize, Error> {
    let mut entries = [RegistryEntry {
        name: "",
        value: RegistryValue::Dword(0),
    }; 9];
    let mut n = 0usize;
    // Canonical base registry keys GSP-RM always boots with (matching `nvdriver` `REGISTRY`).
    entries[n] = RegistryEntry {
        name: "RMSecBusResetEnable",
        value: RegistryValue::Dword(1),
    };
    n += 1;
    entries[n] = RegistryEntry {
        name: "RMForcePcieConfigSave",
        value: RegistryValue::Dword(1),
    };
    n += 1;
    entries[n] = RegistryEntry {
        name: "RMDevidCheckIgnore",
        value: RegistryValue::Dword(1),
    };
    n += 1;
    if cfg.enable_resizable_bar {
        entries[n] = RegistryEntry {
            name: "EnableResizableBar",
            value: RegistryValue::Dword(1),
        };
        n += 1;
    }
    if cfg.enable_dyn_bar1_p2p {
        entries[n] = RegistryEntry {
            name: "RMDynBar1P2PEnable",
            value: RegistryValue::Dword(1),
        };
        n += 1;
        entries[n] = RegistryEntry {
            name: "RMDisableFeatureDisablement",
            value: RegistryValue::Dword(1),
        };
        n += 1;
        entries[n] = RegistryEntry {
            name: "RMForceP2PType",
            value: RegistryValue::Dword(2),
        };
        n += 1;
    }
    if cfg.unpriv_profiling {
        entries[n] = RegistryEntry {
            name: "RMRestrictProfilingToAdminUsers",
            value: RegistryValue::Dword(0),
        };
        n += 1;
    }
    if cfg.disable_ecc {
        entries[n] = RegistryEntry {
            name: "RMEnableEcc",
            value: RegistryValue::Dword(0),
        };
        n += 1;
    }
    encode_packed_registry(&entries[..n], out)
}

/// Minimum payload byte size of `GSP_POST_NOCAT_RECORD` (`event::GSP_POST_NOCAT_RECORD = 0x1020`, `_nv013982rm`).
pub const GSP_POST_NOCAT_RECORD_MIN_BYTES: usize = 0xb4;

/// Decoded `GSP_POST_NOCAT_RECORD` (`event::GSP_POST_NOCAT_RECORD = 0x1020`, `_nv013982rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspPostNocatRecord {
    pub timestamp: u64,  // +0x08 (RPC +0x28)
    pub source: u8,      // +0x10 (RPC +0x30)
    pub error_code: u32, // +0x14 (RPC +0x34)
    pub pstate: u32,     // +0x5c (RPC +0x7c)
    pub error_id: u64,   // +0x60 (RPC +0x80)
    pub bugcheck: u32,   // +0xac (RPC +0xcc)
    pub flags: u32,      // +0xb0 (RPC +0xd0)
}

impl GspPostNocatRecord {
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        if payload.len() < GSP_POST_NOCAT_RECORD_MIN_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            timestamp: rd_u64(payload, 0x08),
            source: payload[0x10],
            error_code: rd_u32(payload, 0x14),
            pstate: rd_u32(payload, 0x5c),
            error_id: rd_u64(payload, 0x60),
            bugcheck: rd_u32(payload, 0xac),
            flags: rd_u32(payload, 0xb0),
        })
    }
}

/// Multi-page `CONTINUATION_RECORD` (`0x47`) fragmentation iterator matching `_nv013893rm`.
#[derive(Clone, Copy, Debug)]
pub struct ContinuationSplitter<'a> {
    function: u32,
    gfid: u32,
    next_seq: u32,
    max_rpc_bytes: usize,
    payload: &'a [u8],
    offset: usize,
    sent_primary: bool,
}

impl<'a> ContinuationSplitter<'a> {
    pub fn new(
        function: u32,
        payload: &'a [u8],
        start_seq: u32,
        gfid: u32,
        max_rpc_bytes: usize,
    ) -> Result<Self, Error> {
        if max_rpc_bytes <= RPC_HEADER_BYTES || max_rpc_bytes > RPC_MAX_LENGTH_620 {
            return Err(Error::BadLength);
        }
        Ok(Self {
            function,
            gfid,
            next_seq: start_seq,
            max_rpc_bytes,
            payload,
            offset: 0,
            sent_primary: false,
        })
    }

    pub fn packet_count(&self) -> usize {
        let max_body = self.max_rpc_bytes - RPC_HEADER_BYTES;
        if self.payload.is_empty() {
            1
        } else {
            self.payload.len().div_ceil(max_body)
        }
    }

    pub fn next_chunk(&mut self) -> Option<(RpcHeader, &'a [u8])> {
        let max_body = self.max_rpc_bytes - RPC_HEADER_BYTES;
        if !self.sent_primary {
            self.sent_primary = true;
            let take = self.payload.len().min(max_body);
            let slice = &self.payload[..take];
            self.offset = take;
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            return Some((
                RpcHeader::request(self.function, take as u32, seq, self.gfid),
                slice,
            ));
        }
        if self.offset >= self.payload.len() {
            return None;
        }
        let rem = self.payload.len() - self.offset;
        let take = rem.min(max_body);
        let slice = &self.payload[self.offset..self.offset + take];
        self.offset += take;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        Some((
            RpcHeader::request(func::CONTINUATION_RECORD, take as u32, seq, self.gfid),
            slice,
        ))
    }
}

/// Multi-page `CONTINUATION_RECORD` (`0x47`) reassembler matching `_nv013893rm`.
#[derive(Clone, Copy, Debug)]
pub struct ContinuationAssembler {
    expected_func: u32,
    expected_seq: u32,
    expected_payload_len: usize,
    received_bytes: usize,
    received_primary: bool,
    primary_status: u32,
    last_status: u32,
    fragmented: bool,
    has_gap: bool,
}

impl ContinuationAssembler {
    pub const fn new(expected_func: u32, start_seq: u32, expected_payload_len: usize) -> Self {
        Self {
            expected_func,
            expected_seq: start_seq,
            expected_payload_len,
            received_bytes: 0,
            received_primary: false,
            primary_status: RPC_RESULT_SENTINEL,
            last_status: RPC_RESULT_SENTINEL,
            fragmented: false,
            has_gap: false,
        }
    }

    pub const fn is_complete(&self) -> bool {
        self.received_primary && !self.has_gap && self.received_bytes >= self.expected_payload_len
    }

    pub const fn received_bytes(&self) -> usize {
        self.received_bytes
    }

    /// 1401b26de..26ee requires both keys for every record.
    pub const fn matches(&self, header: &RpcHeader) -> bool {
        let expected = if self.received_primary {
            func::CONTINUATION_RECORD
        } else {
            self.expected_func
        };
        header.function == expected && header.sequence == self.expected_seq
    }

    /// 1402e440b uses the last transfer, even if an earlier fragment
    /// carried a different result.
    pub const fn result(&self) -> NvStatus {
        rpc_status(self.last_status, self.fragmented)
    }

    pub const fn primary_status(&self) -> NvStatus {
        NvStatus(self.primary_status)
    }

    pub fn push(&mut self, hdr: &RpcHeader, payload: &[u8], out: &mut [u8]) -> Result<bool, Error> {
        let declared_span = hdr.length.saturating_sub(RPC_HEADER_BYTES as u32) as usize;
        if hdr.sequence != self.expected_seq {
            return Err(Error::BadLength);
        }
        let had_gap = self.has_gap;
        if !self.received_primary {
            if hdr.function != self.expected_func {
                return Err(Error::BadSignature);
            }
        } else if hdr.function != func::CONTINUATION_RECORD {
            return Err(Error::BadSignature);
        }
        let rem = self
            .expected_payload_len
            .saturating_sub(self.received_bytes);
        let take = if had_gap { 0 } else { payload.len().min(rem) };
        if self.received_bytes + take > out.len() {
            return Err(Error::BufferTooSmall);
        }
        copy_slice(
            &mut out[self.received_bytes..self.received_bytes + take],
            &payload[..take],
        );
        // Commit the primary only after the payload fits. A short destination
        // must allow the same (function, sequence) to be retried.
        if !self.received_primary {
            self.received_primary = true;
            self.primary_status = hdr.rpc_result;
        }
        self.last_status = hdr.rpc_result;
        self.fragmented |= hdr.function == func::CONTINUATION_RECORD;
        self.received_bytes += take;
        self.has_gap = had_gap || payload.len() < declared_span;
        self.expected_seq = self.expected_seq.wrapping_add(1);
        Ok(self.is_complete())
    }
}

/// Fixed payload byte size of `MAP_MEMORY_DMA` (`func::MAP_MEMORY_DMA = 0x0e`).
pub const MAP_MEMORY_DMA_PAYLOAD_BYTES: usize = 56;

/// Exact 56-byte `MAP_MEMORY_DMA` payload (`func::MAP_MEMORY_DMA = 0x0e`, `_nv054844rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapMemoryDmaPayload {
    pub client: u32,     // +0x00 (RPC +0x20)
    pub device: u32,     // +0x04 (RPC +0x24)
    pub dma: u32,        // +0x08 (RPC +0x28)
    pub memory: u32,     // +0x0c (RPC +0x2c)
    pub offset: u64,     // +0x10 (RPC +0x30)
    pub length: u64,     // +0x18 (RPC +0x38)
    pub flags: u32,      // +0x20 (RPC +0x40)
    pub dma_offset: u64, // +0x28 (RPC +0x48, in/out)
}

impl MapMemoryDmaPayload {
    /// `NVOS46_PARAMETERS_v2C_05.kindOverride`: RPC versions from 0x2C05 (620's GSP-RM) use the
    /// v03_00 padding at +0x24 for it (`rpcMapMemoryDma_v2C_05`); R580 (`_nv054844rm`, v03_00) has
    /// no such field.
    pub const KIND_OVERRIDE: usize = 0x24;

    /// The v2C_05 payload: the v03_00 one with `kind_override` in its padding.
    pub fn encode_v2c05(&self, kind_override: u32, out: &mut [u8]) -> Result<usize, Error> {
        let len = self.encode(out)?;
        crate::le::idx::put_u32(out, Self::KIND_OVERRIDE, kind_override);
        Ok(len)
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < MAP_MEMORY_DMA_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        crate::le::idx::zero(&mut out[..MAP_MEMORY_DMA_PAYLOAD_BYTES]);
        crate::le::idx::put_u32(out, 0x00, self.client);
        crate::le::idx::put_u32(out, 0x04, self.device);
        crate::le::idx::put_u32(out, 0x08, self.dma);
        crate::le::idx::put_u32(out, 0x0c, self.memory);
        crate::le::idx::put_u64(out, 0x10, self.offset);
        crate::le::idx::put_u64(out, 0x18, self.length);
        crate::le::idx::put_u32(out, 0x20, self.flags);
        crate::le::idx::put_u64(out, 0x28, self.dma_offset);
        Ok(MAP_MEMORY_DMA_PAYLOAD_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < MAP_MEMORY_DMA_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            client: crate::le::idx::u32(bytes, 0x00),
            device: crate::le::idx::u32(bytes, 0x04),
            dma: crate::le::idx::u32(bytes, 0x08),
            memory: crate::le::idx::u32(bytes, 0x0c),
            offset: crate::le::idx::u64(bytes, 0x10),
            length: crate::le::idx::u64(bytes, 0x18),
            flags: crate::le::idx::u32(bytes, 0x20),
            dma_offset: crate::le::idx::u64(bytes, 0x28),
        })
    }
}

/// Bytes of the VF's `MAP_MEMORY_DMA` escape block (`0x57`).
pub const VF_MAP_MEMORY_DMA_BYTES: usize = 0x40;

/// The VF's `MAP_MEMORY_DMA` escape block (`0x57`), the one layout its producer (the VF mediator
/// backend) and its consumer (the PF) share: `NVOS46_PARAMETERS` with hClient +0x00, hDevice
/// +0x04, hDma +0x08, hMemory +0x0c, offset +0x10, length +0x18, flags +0x20, flags2 +0x24,
/// kindOverride +0x28, dmaOffset +0x30 (in/out) and status +0x38. The PF forwards it as
/// [`MapMemoryDmaPayload`], which carries no kindOverride (`_nv054844rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfMapMemoryDma {
    pub map: MapMemoryDmaPayload,
    pub flags2: u32,
    pub kind_override: u32,
}

impl VfMapMemoryDma {
    const DMA_OFFSET: usize = 0x30;

    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        let out = out
            .get_mut(..VF_MAP_MEMORY_DMA_BYTES)
            .ok_or(Error::BufferTooSmall)?;
        crate::le::idx::zero(out);
        crate::le::idx::put_u32(out, 0x00, self.map.client);
        crate::le::idx::put_u32(out, 0x04, self.map.device);
        crate::le::idx::put_u32(out, 0x08, self.map.dma);
        crate::le::idx::put_u32(out, 0x0c, self.map.memory);
        crate::le::idx::put_u64(out, 0x10, self.map.offset);
        crate::le::idx::put_u64(out, 0x18, self.map.length);
        crate::le::idx::put_u32(out, 0x20, self.map.flags);
        crate::le::idx::put_u32(out, 0x24, self.flags2);
        crate::le::idx::put_u32(out, 0x28, self.kind_override);
        crate::le::idx::put_u64(out, Self::DMA_OFFSET, self.map.dma_offset);
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bytes = bytes
            .get(..VF_MAP_MEMORY_DMA_BYTES)
            .ok_or(Error::BufferTooSmall)?;
        Ok(Self {
            map: MapMemoryDmaPayload {
                client: crate::le::idx::u32(bytes, 0x00),
                device: crate::le::idx::u32(bytes, 0x04),
                dma: crate::le::idx::u32(bytes, 0x08),
                memory: crate::le::idx::u32(bytes, 0x0c),
                offset: crate::le::idx::u64(bytes, 0x10),
                length: crate::le::idx::u64(bytes, 0x18),
                flags: crate::le::idx::u32(bytes, 0x20),
                dma_offset: crate::le::idx::u64(bytes, Self::DMA_OFFSET),
            },
            flags2: crate::le::idx::u32(bytes, 0x24),
            kind_override: crate::le::idx::u32(bytes, 0x28),
        })
    }

    pub fn dma_offset(bytes: &[u8]) -> Result<u64, Error> {
        Self::decode(bytes).map(|block| block.map.dma_offset)
    }

    pub fn set_dma_offset(out: &mut [u8], dma_offset: u64) -> Result<(), Error> {
        let out = out
            .get_mut(..VF_MAP_MEMORY_DMA_BYTES)
            .ok_or(Error::BufferTooSmall)?;
        crate::le::idx::put_u64(out, Self::DMA_OFFSET, dma_offset);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_that_change_the_session() {
        assert_eq!(event_action(event::PMU_HALTED), EventAction::Fatal);
        assert_eq!(
            event_action(event::FORCED_DRIVER_SHUTDOWN),
            EventAction::Fatal
        );
        assert_eq!(
            event_action(event::ECC_POSSIBLE_ERR_FAST_PATH),
            EventAction::AckEcc
        );
        for id in [
            event::POST_EVENT,
            event::RC_TRIGGERED,
            event::MMU_FAULT_QUEUED,
            event::OS_ERROR_LOG,
            event::GSP_LOCKDOWN_NOTICE,
            event::GSP_POST_NOCAT_RECORD,
            event::FECS_ERROR,
            event::RECOVERY_ACTION,
            event::TRIGGER_BUGCHECK,
            event::BIND_BAR2,
        ] {
            assert_eq!(event_action(id), EventAction::None, "{id:#x}");
        }
        assert_eq!(
            [
                event::GSP_LOCKDOWN_NOTICE,
                event::FECS_ERROR,
                event::RECOVERY_ACTION,
                event::TRIGGER_BUGCHECK,
                event::PMU_HALTED,
                event::ECC_POSSIBLE_ERR_FAST_PATH,
            ],
            [0x101c, 0x1021, 0x1022, 0x1023, 0x1029, 0x102a]
        );
        assert_eq!(func::ECC_NOTIFIER_WRITE_ACK, 0xca);
    }

    #[test]
    fn silence_from_a_hung_channel_is_not_counted() {
        let mut h = SessionHealth::new();
        assert!(!h.timed_out());
        h.expect_silence(true);
        for _ in 0..5 {
            assert!(!h.timed_out());
        }
        assert_eq!(h.unanswered(), 1);
        assert!(!h.fatal());
        h.expect_silence(false);
        assert!(!h.timed_out());
        assert!(h.timed_out());
        assert!(h.fatal());
        // A fatal state is not undone by expecting silence.
        h.expect_silence(true);
        assert!(h.gate().is_err());
    }

    #[test]
    fn third_unanswered_request_in_a_row_is_fatal() {
        let mut h = SessionHealth::new();
        assert_eq!(h.gate(), Ok(()));
        assert!(!h.timed_out());
        assert!(!h.timed_out());
        // An answer in between starts the run again.
        h.answered();
        assert!(!h.timed_out());
        assert!(!h.timed_out());
        assert_eq!(h.gate(), Ok(()));
        assert!(h.timed_out());
        assert_eq!(h.gate(), Err(NvStatus::RESET_REQUIRED));
        assert_eq!(NvStatus::RESET_REQUIRED.0, 0x62);
        // Reported once; an answer does not clear a fatal state.
        assert!(!h.timed_out());
        h.answered();
        assert!(h.fatal());
        assert_eq!(SessionHealth::new().gate(), Ok(()));
    }

    #[test]
    fn a_fatal_event_refuses_without_any_timeout() {
        let mut h = SessionHealth::new();
        h.set_fatal();
        assert_eq!(h.unanswered(), 0);
        assert_eq!(h.gate(), Err(NvStatus::RESET_REQUIRED));
    }

    #[test]
    fn only_d3_with_a_shutdown_action_on_the_adapter_unloads() {
        let adapter = ADAPTER_HARDWARE_UID;
        for action in 0..=7 {
            let want = if (4..=6).contains(&action) {
                PowerStep::ShutdownUnload
            } else {
                PowerStep::Record
            };
            assert_eq!(power_step(adapter, 4, action), want, "action {action}");
            // A child device, and every state above D3, only records.
            assert_eq!(power_step(0x100, 4, action), PowerStep::Record);
            for state in 1..=3 {
                assert_eq!(power_step(adapter, state, action), PowerStep::Record);
            }
        }
        assert_eq!(gmcapi_cmd::UNLOAD_SHUTDOWN, 8);
        assert_eq!(
            gmcapi_cmd::UNLOAD_PM_TRANSITION | gmcapi_cmd::UNLOAD_MODE_2,
            3
        );
        assert_eq!(
            gmcapi_cmd::UNLOAD_PM_TRANSITION
                | gmcapi_cmd::UNLOAD_MODE_2
                | gmcapi_cmd::UNLOAD_HIBERNATE,
            7
        );
    }
    #[test]
    fn recovery_event_is_bounded_by_both_declared_and_received_sizes() {
        let mut bytes = [0xa5; RPC_HEADER_BYTES + 64];
        let mut header = RpcHeader::request(event::RC_TRIGGERED, 40, 8, 0);
        header.encode(&mut bytes).unwrap();
        let expected = RecoveryEvent {
            engine: 1,
            channel: 40,
            exception: 31,
            address: 0x1_0c96_1000,
            fault_type: 2,
        };
        for (offset, word) in [
            (0, 1u32),
            (4, 40),
            (16, 31),
            (28, 0x0c96_1000),
            (32, 1),
            (36, 2),
        ] {
            bytes[RPC_HEADER_BYTES + offset..RPC_HEADER_BYTES + offset + 4]
                .copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(RecoveryEvent::decode(&header, &bytes), Ok(Some(expected)));
        for n in 0..RPC_HEADER_BYTES + 40 {
            assert!(RecoveryEvent::decode(&header, &bytes[..n]).is_err());
        }
        header.length -= 1;
        assert!(RecoveryEvent::decode(&header, &bytes).is_err());
        header.function = event::MMU_FAULT_QUEUED;
        assert_eq!(RecoveryEvent::decode(&header, &bytes), Ok(None));
    }

    #[test]
    fn r620_mctp_nvdm_roundtrip_and_boot_phase() {
        let mut frame = [0u8; 256];
        let payload = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let rpc = RpcHeader::request(func::GSP_SET_SYSTEM_INFO, payload.len() as u32, 7, 0);
        let (total, elems) =
            pack_message_620(&mut frame, NVDM_TYPE_RM_RPC, &rpc, &payload, false, None).unwrap();
        assert_eq!(total, MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES + 8);
        assert_eq!(elems, 1);

        let (nvdm_type, decoded_rpc, decoded_payload) = unpack_message_620(&frame, false).unwrap();
        assert_eq!(nvdm_type, NVDM_TYPE_RM_RPC);
        assert_eq!(decoded_rpc, rpc);
        assert_eq!(decoded_payload, &payload);

        // Stale "SEEN" rejection
        frame[0..4].copy_from_slice(&MCTP_MAGIC_SEEN.to_le_bytes());
        assert_eq!(unpack_message_620(&frame, false), Err(Error::StaleMessage));

        // Boot phase progression
        let mut phase = BootPhase::Reset;
        for step in [
            func::GSP_SET_SYSTEM_INFO,
            func::SET_REGISTRY,
            event::GSP_INIT_DONE,
            func::GET_GSP_STATIC_INFO,
            func::GSP_INIT_POST_OBJGPU,
        ] {
            phase = phase.advance(step).unwrap();
        }
        assert_eq!(phase, BootPhase::Ready);

        // GMCAPI header + frame + R620 GSP_INIT TLV roundtrip
        let mut gbuf = [0u8; GMCAPI_HEADER_BYTES];
        let g = GmcApiHeader::request(gmcapi_cmd::GSP_INIT, 0x40, 1, 0x100);
        g.encode(&mut gbuf).unwrap();
        let g2 = GmcApiHeader::decode(&gbuf).unwrap();
        assert_eq!(g2, g);
        assert!(!g2.is_response());
        assert_eq!(g2.command_id(), gmcapi_cmd::GSP_INIT);

        let sys = GspSystemInfo {
            gpu_phys_addr: 0x8000_0000,
            gpu_phys_fb_addr: 0x38_2800_0000,
            gpu_phys_inst_addr: 0x38_3000_0000,
            nv_domain_bus_device_func: 0x0600,
            max_user_va: 0x0000_7fff_ffff_0000,
            pci_vendor_device_id: 0x2b85_10de,
            pci_sub_id: 0x1761_19da,
            pci_rev_id: 0xa1,
            host_page_size: 0x1000,
            ..GspSystemInfo::default()
        };
        let mut tlv = [0u8; 512];
        let platform = crate::gpu::gsp_boot::request::PlatformRecord {
            selector: Some(3),
            stb: 0x5689,
        };
        let tlv_len = sys.encode_r620_gsp_init_tlv(platform, &mut tlv).unwrap();
        assert_eq!(
            &tlv[28 * 8..29 * 8],
            &0x0000_0002_1000_0040u64.to_le_bytes()
        );
        assert_eq!(
            &tlv[29 * 8..30 * 8],
            &0x0000_5689_0000_0003u64.to_le_bytes()
        );
        assert_eq!(tlv_len, 46 * 8);
        let mut gframe = [0u8; 512];
        let ghdr = GmcApiHeader::request(gmcapi_cmd::GSP_INIT, tlv_len as u32, 0, 0xc000);
        let (gtotal, gpages) = pack_gmcapi_620(&mut gframe, &ghdr, &tlv[..tlv_len]).unwrap();
        assert_eq!(gpages, 1);
        let (nvdm_t, raw_g) = unpack_raw_620(&gframe[..gtotal], false).unwrap();
        assert_eq!(nvdm_t, NVDM_TYPE_GMCAPI);
        assert_eq!(GmcApiHeader::decode(raw_g).unwrap(), ghdr);
        assert_eq!(&raw_g[GMCAPI_HEADER_BYTES..], &tlv[..tlv_len]);

        // R620 GMCAPI_CMD_GSP_INIT response TLV decode (tag 0x2000 gpuName + 0x1010/0x1020/0x1021 + 0x0ff0..0x0ff2)
        let resp_words: [u64; 12] = [
            0x0000_0018_3000_2000,
            u64::from_le_bytes(*b"NVIDIA G"),
            u64::from_le_bytes(*b"eForce R"),
            u64::from_le_bytes(*b"TX 5090\0"),
            0x0000_0001_2000_1010,
            0x0000_0007_f5f0_0000,
            0x0000_0002_2000_1020,
            0x0000_0007_f000_0000,
            0x0000_0007_f010_0000,
            0x0000_0003_1000_0ff0,
            (0xc1d0_0002u64 << 32) | 0xc1d0_0001u64,
            0xc1d0_0003u64,
        ];
        let mut resp_bytes = [0u8; 96];
        for (i, w) in resp_words.iter().enumerate() {
            resp_bytes[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        let info = GspStaticConfigInfo::decode_r620_gsp_init_tlv(&resp_bytes).unwrap();
        assert_eq!(&info.gpu_name[..24], b"NVIDIA GeForce RTX 5090\0");
        assert_eq!(info.fb_length, 0x0000_0007_f5f0_0000);
        assert_eq!(info.bar1_pde_base, 0x0000_0007_f000_0000);
        assert_eq!(info.bar2_pde_base, 0x0000_0007_f010_0000);
        assert_eq!(info.internal_client, 0xc1d0_0001);
        assert_eq!(info.internal_device, 0xc1d0_0002);
        assert_eq!(info.internal_subdevice, 0xc1d0_0003);

        // Doorbell register offsets
        assert_eq!(cmdq_head_reg(0), Some(0x0011_0c00));
        assert_eq!(msgq_head_reg(0), Some(0x0011_0c80));
        assert_eq!(cmdq_head_reg(8), None);
    }

    #[test]
    fn wave16_gsp_rm_control_alloc_free_and_continuation_chunk_codecs() {
        // 1. RmControlHeader (0x28 B) roundtrip
        let ctrl_hdr = RmControlHeader {
            client: 0xc200_0006,
            object: 0xabcd_2080,
            cmd: 0x2080_121b,
            flags: 3,
            metadata: [0x20400, 1],
            status: 0,
            params_size: 8,
        };
        let params = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut wire = [0u8; RM_CONTROL_HEADER_BYTES + 8];
        let total = ctrl_hdr.encode(&params, &mut wire).unwrap();
        assert_eq!(total, RM_CONTROL_HEADER_BYTES + 8);
        let (dec_hdr, dec_params) = RmControlHeader::decode(&wire[..total]).unwrap();
        assert_eq!(dec_hdr, ctrl_hdr);
        assert_eq!(dec_params, &params);

        // 2. RmAllocHeader (0x20 B) + FreePayload (0x10 B) roundtrip
        let alloc_hdr = RmAllocHeader {
            client: 0xc200_0006,
            parent: 0xabcd_0080,
            object: 0xabcd_2080,
            class: 0x2080,
            status: 0,
            params_size: 4,
        };
        let mut awire = [0u8; RM_ALLOC_HEADER_BYTES + 4];
        let atotal = alloc_hdr
            .encode(&[0xaa, 0xbb, 0xcc, 0xdd], &mut awire)
            .unwrap();
        assert_eq!(atotal, RM_ALLOC_HEADER_BYTES + 4);
        let (dec_a, dec_ap) = RmAllocHeader::decode(&awire).unwrap();
        assert_eq!(dec_a, alloc_hdr);
        assert_eq!(dec_ap, &[0xaa, 0xbb, 0xcc, 0xdd]);

        let fp = FreePayload {
            client: 0xc200_0006,
            parent: 0xabcd_0080,
            object: 0xabcd_2080,
            status: 0,
        };
        let mut fwire = [0u8; FREE_PAYLOAD_BYTES];
        assert_eq!(fp.encode(&mut fwire).unwrap(), FREE_PAYLOAD_BYTES);
        assert_eq!(
            u32::from_le_bytes(fwire[0..4].try_into().unwrap()),
            0xc200_0006
        );
        assert_eq!(
            u32::from_le_bytes(fwire[8..12].try_into().unwrap()),
            0xabcd_2080
        );

        // 3. The length of the physical chunk replaces the original total.
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 0x18000, 1, 0);
        let chunk = [0x5au8; 64];
        let mut frame = [0u8; MSG_PAGE_BYTES];
        let (flen, pages) = pack_rpc_chunk_620(&mut frame, NVDM_TYPE_RM_RPC, &rpc, &chunk).unwrap();
        assert_eq!(pages, 1);
        assert_eq!(
            flen,
            MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES + chunk.len()
        );
        let (nvdm_t, raw) = unpack_raw_620(&frame[..flen], false).unwrap();
        assert_eq!(nvdm_t, NVDM_TYPE_RM_RPC);
        let dec_rpc = RpcHeader::decode(raw).unwrap();
        assert_eq!(dec_rpc.length, (chunk.len() + RPC_HEADER_BYTES) as u32);
        assert_eq!(&raw[RPC_HEADER_BYTES..], &chunk);
    }

    #[test]
    fn system_info_580_uses_amd_chipset_and_link_properties() {
        // 580.178.04 _nv019449rm -> _nv000019rm -> _nv019483rm. The 790e
        // LPC bridge takes precedence over a 14d8 host bridge (#260).
        let mut s = GspSystemInfo {
            console_mem_size: 0x0000_0001_0040_0000,
            oor_arch: 3,
            upstream_l0s_unsupported: true,
            upstream_l1_unsupported: true,
            upstream_address_valid: true,
            fhb_bus_info: PciBusInfo {
                device_id: 0x14d8,
                vendor_id: 0x1022,
                subdevice_id: 0x8809,
                subvendor_id: 0x1043,
                revision_id: 0x21,
            },
            hypervisor_type: 4,
            host_page_size: 0x1000,
            ..GspSystemInfo::default()
        };
        s.set_pcie_chipset(true, true, 0x2003_000a, |vendor, device| {
            assert_eq!(vendor, 0x1022);
            match device {
                0x790e => Some((0x1043, 0x87c0)),
                0x14d8 => Some((0x1043, 0x8809)),
                _ => None,
            }
        });
        let mut buf = [0u8; GSP_SET_SYSTEM_INFO_BYTES];
        assert_eq!(s.encode(&mut buf).unwrap(), GSP_SET_SYSTEM_INFO_BYTES);
        assert_eq!(rd_u32(&buf, 0x40), 0x0040_0000);
        assert_eq!(rd_u32(&buf, 0x44), 0x0000_0001);
        assert_eq!(buf[0x68], 3);
        assert_eq!(rd_u64(&buf, 0x70), 0x0020_0800_2081);
        assert_eq!(rd_u32(&buf, 0x78), 0x1042);
        assert_eq!(buf[0x7c], 0);
        assert_eq!(rd_u32(&buf, 0x80), 0x2003_000a);
        assert_eq!(buf[0x84], 1);
        assert_eq!(buf[0x85], 1);
        assert_eq!(buf[0x89], 1);
        assert_eq!(rd_u64(&buf, 0x8a), 0x1043_8809_1022_14d8);
        assert_eq!(buf[0x92], 0x21);
        assert_eq!(rd_u64(&buf, 0x94), 0x1043_87c0_1022_790e);
        assert_eq!(buf[0x9c], 0);
        assert_eq!(rd_u32(&buf, 0x344), 4);
        assert_eq!(GspSystemInfo::decode(&buf).unwrap(), s);
    }

    #[test]
    fn system_info_580_keeps_port_support_independent_of_chipset_setup() {
        for (host, expected_class, expected_flags) in [
            (0x9601, 0x1041, 0x81),
            (0x9600, 0x1038, 0x281),
            (0x14d8, 0x106a, 0x401),
            (0x1480, 0, 1), // Unknown chipset falls back to the host IDs.
        ] {
            let mut s = GspSystemInfo::default();
            s.fhb_bus_info.vendor_id = 0x1022;
            s.fhb_bus_info.device_id = host;
            for (l1, ltr, ports) in [
                (false, false, 0),
                (true, false, 0x2000),
                (false, true, 0x0800_0000),
                (true, true, 0x0800_2000),
            ] {
                s.set_pcie_chipset(l1, ltr, 0, |_, id| (id == host).then_some((0, 0)));
                assert_eq!(s.chipset, expected_class);
                assert_eq!(s.cl_pdb_properties, expected_flags | ports);
                assert_eq!(s.chipset_id_info, s.fhb_bus_info);
            }
        }

        // Hygon also has a 790e. Never apply the AMD setup by device ID alone.
        let mut s = GspSystemInfo::default();
        s.fhb_bus_info.vendor_id = 0x1d94;
        s.fhb_bus_info.device_id = 0x790e;
        s.set_pcie_chipset(false, false, 0, |_, _| unreachable!());
        assert_eq!(s.cl_pdb_properties, 1);
        assert_eq!(s.chipset, 0);
    }

    #[test]
    fn r580_console_reservation_and_virtual_device_match_stock_rules() {
        assert!(legacy_vga_console(0, true));
        assert!(!legacy_vga_console(0, false));
        assert!(!legacy_vga_console(0x30_0000, true));

        // 64 KiB alignment and bare-metal vs passthrough behavior.
        assert_eq!(reserved_console_size(0, false), 0);
        assert_eq!(reserved_console_size(0, true), 0x4_0000);
        assert_eq!(reserved_console_size(1, false), 0x1_0000);
        assert_eq!(reserved_console_size(0x30_0001, true), 0x31_0000);

        assert_eq!(reserved_console_size_r580(0, true, false), 0x4_0000);
        assert_eq!(reserved_console_size_r580(0, false, false), 0);
        assert_eq!(
            reserved_console_size_r580(0x30_0000, true, false),
            0x30_0000
        );
        // Under passthrough: no VGA text reservation, firmware console keeps its size.
        assert_eq!(reserved_console_size_r580(0, true, true), 0);
        assert_eq!(reserved_console_size_r580(0x30_0000, true, true), 0x30_0000);

        // PMC_BOOT_1 virtual-device decoding (_nv031364rm).
        assert_eq!(
            is_virtual_device::<()>(0 << 16, || unreachable!()),
            Ok(false)
        );
        assert_eq!(
            is_virtual_device::<()>(3 << 16, || unreachable!()),
            Ok(false)
        );
        assert_eq!(
            is_virtual_device::<()>(2 << 16, || unreachable!()),
            Ok(true)
        );
        assert_eq!(is_virtual_device::<()>(1 << 16, || Ok(0 << 12)), Ok(true));
        for bits in 1u32..=3 {
            assert_eq!(
                is_virtual_device::<()>(1 << 16, || Ok(bits << 12)),
                Ok(false)
            );
        }
        assert_eq!(is_virtual_device(1 << 16, || Err(0x40u32)), Err(0x40));

        // GspSystemInfo::set_r580_console_mem_size encodes +0x40 cleanly.
        let mut s = GspSystemInfo::default();
        s.set_r580_console_mem_size(false, false, 0, true, false);
        assert_eq!(s.console_mem_size, 0x4_0000);
        let mut wire = [0u8; GSP_SET_SYSTEM_INFO_BYTES];
        s.encode(&mut wire).unwrap();
        assert_eq!(rd_u64(&wire, 0x40), 0x4_0000);

        // Passthrough clears VGA text reservation; virtual GPU or fused-off display clears all.
        s.set_r580_console_mem_size(false, false, 0, true, true);
        assert_eq!(s.console_mem_size, 0);
        s.set_r580_console_mem_size(false, false, 0x30_0000, true, true);
        assert_eq!(s.console_mem_size, 0x30_0000);
        s.set_r580_console_mem_size(true, false, 0x30_0000, true, false);
        assert_eq!(s.console_mem_size, 0);
        s.set_r580_console_mem_size(false, true, 0x30_0000, true, false);
        assert_eq!(s.console_mem_size, 0);
    }

    #[test]
    fn r580_pack_and_unpack_message_roundtrip_and_checksum() {
        let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55];
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, payload.len() as u32, 7, 0);
        let mut frame = [0xa5u8; MSG_PAGE_BYTES];
        let (total, elem_count) = pack_message(&mut frame, 42, &rpc, &payload).unwrap();
        assert_eq!(
            total,
            MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + payload.len()
        );
        assert_eq!(elem_count, 1);
        assert_eq!(message_checksum(&frame[..total]), 0);

        let (seq, decoded, body) = unpack_message(&frame[..total]).unwrap();
        assert_eq!(seq, 42);
        assert_eq!(decoded, rpc);
        assert_eq!(body, &payload);

        // Corrupt a payload byte -> BadChecksum.
        frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES] ^= 1;
        assert_eq!(unpack_message(&frame[..total]), Err(Error::BadChecksum));
        // Short buffer -> BufferTooSmall.
        assert_eq!(unpack_message(&frame[..16]), Err(Error::BufferTooSmall));
    }

    #[test]
    fn short_destination_does_not_consume_a_fragment() {
        let mut asm = ContinuationAssembler::new(0x1234, u32::MAX, 4);
        let mut primary = RpcHeader::request(0x1234, 2, u32::MAX, 0);
        primary.rpc_result = 7;
        let next = RpcHeader::request(func::CONTINUATION_RECORD, 2, 0, 0);
        let mut out = [0xee; 4];
        assert_eq!(
            asm.push(&primary, b"AB", &mut out[..1]),
            Err(Error::BufferTooSmall)
        );
        assert!(asm.matches(&primary));
        assert_eq!(asm.primary_status(), NvStatus(RPC_RESULT_SENTINEL));
        assert_eq!(asm.received_bytes(), 0);
        assert_eq!(out, [0xee; 4]);
        assert_eq!(asm.push(&primary, b"AB", &mut out), Ok(false));
        assert_eq!(asm.primary_status(), NvStatus(7));
        assert_eq!(
            asm.push(&next, b"CD", &mut out[..3]),
            Err(Error::BufferTooSmall)
        );
        assert!(asm.matches(&next));
        assert_eq!(&out, b"AB\xee\xee");
        assert_eq!(asm.push(&next, b"CD", &mut out), Ok(true));
        assert_eq!(&out, b"ABCD");
    }

    #[test]
    fn continuation_assembler_preserves_short_declared_span_gaps() {
        // Primary frame declares 4 bytes but only delivers 2 -> later continuation must not shift.
        let mut asm = ContinuationAssembler::new(0x1234, 7, 4);
        let mut out = [0u8; 4];
        let primary = RpcHeader::request(0x1234, 4, 7, 0);
        assert!(!asm.push(&primary, b"AB", &mut out).unwrap());
        let cont = RpcHeader::request(func::CONTINUATION_RECORD, 2, 8, 0);
        assert!(!asm.push(&cont, b"CD", &mut out).unwrap());
        assert!(!asm.is_complete());
        assert_eq!(asm.received_bytes(), 2);
        assert_eq!(&out[..2], b"AB");

        // Short continuation keeps gap against later continuation.
        let mut asm = ContinuationAssembler::new(0x1234, 20, 6);
        let mut out = [0xee; 6];
        let primary = RpcHeader::request(0x1234, 2, 20, 0);
        assert!(!asm.push(&primary, b"AB", &mut out).unwrap());
        let short_cont = RpcHeader::request(func::CONTINUATION_RECORD, 4, 21, 0);
        assert!(!asm.push(&short_cont, b"CD", &mut out).unwrap());
        let later_cont = RpcHeader::request(func::CONTINUATION_RECORD, 2, 22, 0);
        assert!(!asm.push(&later_cont, b"EF", &mut out).unwrap());
        assert!(!asm.is_complete());
        assert_eq!(asm.received_bytes(), 4);
        assert_eq!(&out, b"ABCD\xee\xee");

        // Over-declared primary bytes remain incomplete even when out is already filled.
        let mut asm = ContinuationAssembler::new(0x1234, 30, 4);
        let mut out = [0u8; 4];
        let primary = RpcHeader::request(0x1234, 6, 30, 0);
        assert!(!asm.push(&primary, b"ABCD", &mut out).unwrap());
        assert!(!asm.is_complete());
        let cont = RpcHeader::request(func::CONTINUATION_RECORD, 2, 31, 0);
        assert!(!asm.push(&cont, b"EF", &mut out).unwrap());
        assert!(!asm.is_complete());
        assert_eq!(asm.received_bytes(), 4);
        assert_eq!(&out, b"ABCD");
    }

    #[test]
    fn finish_input_only_accepts_header_only_and_rejects_truncated_prefix() {
        // Transport-level error returns immediately without requiring a control header.
        assert_eq!(
            RmControlHeader::finish_input_only(NvStatus::TIMEOUT, &[]),
            Ok(NvStatus::TIMEOUT)
        );
        // Headerless / truncated reply fails with Error::BufferTooSmall.
        assert_eq!(
            RmControlHeader::finish_input_only(NvStatus::OK, &[0u8; RM_CONTROL_HEADER_BYTES - 1]),
            Err(Error::BufferTooSmall)
        );
        // Header-only NV_OK reply (0 echoed param bytes) succeeds.
        let mut hdr_only = [0u8; RM_CONTROL_HEADER_BYTES];
        hdr_only[8..12].copy_from_slice(&0x0080_2009u32.to_le_bytes());
        assert_eq!(
            RmControlHeader::finish_input_only(NvStatus::OK, &hdr_only),
            Ok(NvStatus::OK)
        );
        // Non-zero RM status in header is returned verbatim.
        hdr_only[12..16].copy_from_slice(&NvStatus::NOT_SUPPORTED.0.to_le_bytes());
        assert_eq!(
            RmControlHeader::finish_input_only(NvStatus::OK, &hdr_only),
            Ok(NvStatus::NOT_SUPPORTED)
        );
    }

    #[test]
    fn map_memory_dma_v2c05_kind_override_and_short_buffer() {
        use crate::le::idx;
        let payload = MapMemoryDmaPayload {
            client: 0xc1e0_0001,
            device: 0x0000_0080,
            dma: 0xdead_0002,
            memory: 0xbeef_0003,
            offset: 0x0000_0010_0000_1000,
            length: 0x0000_0000_0020_0000,
            flags: 0x0000_4001,
            dma_offset: 0x0000_007f_8000_0000,
        };
        let mut v0300 = [0x55u8; MAP_MEMORY_DMA_PAYLOAD_BYTES];
        assert_eq!(payload.encode(&mut v0300), Ok(MAP_MEMORY_DMA_PAYLOAD_BYTES));
        assert_eq!(idx::u32(&v0300, MapMemoryDmaPayload::KIND_OVERRIDE), 0);
        assert_eq!(MapMemoryDmaPayload::decode(&v0300), Ok(payload));

        let mut v2c05 = [0x55u8; MAP_MEMORY_DMA_PAYLOAD_BYTES];
        let kind_override = 0x1234_5678;
        assert_eq!(
            payload.encode_v2c05(kind_override, &mut v2c05),
            Ok(MAP_MEMORY_DMA_PAYLOAD_BYTES)
        );
        assert_eq!(MapMemoryDmaPayload::KIND_OVERRIDE, 0x24);
        assert_eq!(idx::u32(&v2c05, 0x24), kind_override);
        assert_eq!(idx::u64(&v2c05, 0x28), payload.dma_offset);
        assert_eq!(&v2c05[..0x24], &v0300[..0x24]);
        assert_eq!(&v2c05[0x28..], &v0300[0x28..]);
        assert_eq!(MapMemoryDmaPayload::decode(&v2c05), Ok(payload));

        let mut short = [0xa5u8; MAP_MEMORY_DMA_PAYLOAD_BYTES - 1];
        assert_eq!(
            payload.encode_v2c05(kind_override, &mut short),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(short, [0xa5u8; MAP_MEMORY_DMA_PAYLOAD_BYTES - 1]);
        assert_eq!(payload.encode(&mut short), Err(Error::BufferTooSmall));
        assert_eq!(short, [0xa5u8; MAP_MEMORY_DMA_PAYLOAD_BYTES - 1]);
    }

    #[test]
    fn vf_map_memory_dma_round_trip_offsets_and_short_buffers() {
        use crate::le::idx;
        let vf = VfMapMemoryDma {
            map: MapMemoryDmaPayload {
                client: 0xc1e0_000a,
                device: 0xcaf0_0001,
                dma: 0xcaf0_0002,
                memory: 0xcaf0_0003,
                offset: 0x0000_0001_2345_6000,
                length: 0x0000_0000_0040_0000,
                flags: 0x0001_0002,
                dma_offset: 0x0000_0088_99aa_0000,
            },
            flags2: 0x1357_2468,
            kind_override: 0x9abc_def0,
        };
        let mut buf = [0x55u8; VF_MAP_MEMORY_DMA_BYTES];
        assert_eq!(vf.encode(&mut buf), Ok(()));
        assert_eq!(idx::u32(&buf, 0x00), vf.map.client);
        assert_eq!(idx::u32(&buf, 0x04), vf.map.device);
        assert_eq!(idx::u32(&buf, 0x08), vf.map.dma);
        assert_eq!(idx::u32(&buf, 0x0c), vf.map.memory);
        assert_eq!(idx::u64(&buf, 0x10), vf.map.offset);
        assert_eq!(idx::u64(&buf, 0x18), vf.map.length);
        assert_eq!(idx::u32(&buf, 0x20), vf.map.flags);
        assert_eq!(idx::u32(&buf, 0x24), vf.flags2);
        assert_eq!(idx::u32(&buf, 0x28), vf.kind_override);
        assert_eq!(idx::u32(&buf, 0x2c), 0);
        assert_eq!(idx::u64(&buf, 0x30), vf.map.dma_offset);
        assert_eq!(idx::u64(&buf, 0x38), 0);
        assert_eq!(VfMapMemoryDma::decode(&buf), Ok(vf));
        assert_eq!(VfMapMemoryDma::dma_offset(&buf), Ok(vf.map.dma_offset));

        // set_dma_offset must update only +0x30..+0x38 and preserve surrounding bytes.
        idx::put_u64(&mut buf, 0x38, 0xfeed_face_cafe_babe);
        let before = buf;
        let new_dma_offset = 0x0000_00ab_cdef_0000;
        assert_eq!(
            VfMapMemoryDma::set_dma_offset(&mut buf, new_dma_offset),
            Ok(())
        );
        assert_eq!(&buf[..0x30], &before[..0x30]);
        assert_eq!(&buf[0x38..], &before[0x38..]);
        assert_eq!(VfMapMemoryDma::dma_offset(&buf), Ok(new_dma_offset));
        let mut expected = vf;
        expected.map.dma_offset = new_dma_offset;
        assert_eq!(VfMapMemoryDma::decode(&buf), Ok(expected));

        let mut short = [0x5au8; VF_MAP_MEMORY_DMA_BYTES - 1];
        assert_eq!(vf.encode(&mut short), Err(Error::BufferTooSmall));
        assert_eq!(short, [0x5au8; VF_MAP_MEMORY_DMA_BYTES - 1]);
        assert_eq!(VfMapMemoryDma::decode(&short), Err(Error::BufferTooSmall));
        assert_eq!(
            VfMapMemoryDma::dma_offset(&short),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(
            VfMapMemoryDma::set_dma_offset(&mut short, new_dma_offset),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(short, [0x5au8; VF_MAP_MEMORY_DMA_BYTES - 1]);
    }
}
