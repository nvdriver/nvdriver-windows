//! NVL classification. An escape classification is a signed field in the
//! private reply. Its value is independent of NV_STATUS in the RM payload.
use super::{allocation, escape_table};
use nv_win_abi::{
    wddm::{
        esc_id, NvlEscapeHeader, RmAllocInlineHeader, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    },
    Wire,
};

const EXTENDED: u32 = 0x77fe_f81e;
const REJECTED: i32 = -14;

#[derive(Clone, Copy)]
pub(super) struct Inline {
    pub status: usize,
    pub parameters: usize,
}

fn get(p: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(p.get(at..at + 4)?.try_into().ok()?))
}

// Validation at 141931690 distinguishes the marker before deciding
// whether a parameter pointer exists. Execution at 1418c49a2 accounts
// for the extended status and rights fields as well.
pub(super) fn inline(p: &[u8]) -> Option<Inline> {
    let h = RmAllocInlineHeader::decode(p.get(..RmAllocInlineHeader::SIZE)?).ok()?;
    if h.class < 2 || !allocation::lookup(h.class)?.accepts_size(h.params_size) {
        return None;
    }
    // A0BD additionally requires a live WDDM Device and its +a48 state.
    if h.class == 0xa0bd {
        return None;
    }
    let extended = h.status == EXTENDED;
    let (status, parameters) = if extended {
        let rights = get(p, 24)?;
        if !matches!(rights, 0 | 4) {
            return None;
        }
        (28, 32 + rights as usize)
    } else {
        (20, RmAllocInlineHeader::SIZE)
    };
    (parameters.checked_add(h.params_size as usize)? == p.len())
        .then_some(Inline { status, parameters })
}

// 14192d410, 14192d700 and the group-5 command validators. The caller
// must supply the entire private buffer, including its 48-byte header.
fn classify(
    h: &NvlEscapeHeader,
    b: &mut [u8],
    mode: i8,
    handles: Option<EscapeHandles>,
) -> Result<Option<Inline>, i32> {
    if h.signature != NVL_ESC_SIGNATURE {
        return Err(-2);
    }
    if h.version >> 16 != 1 {
        return Err(-3);
    }
    if h.size as usize != b.len() {
        return Err(-4);
    }
    let section = h.client_signature;
    const DX: u32 = 0x4e56_4458;
    const GL: u32 = 0x4e56_474c;
    const CP: u32 = 0x4e56_4350;
    if !h.is_valid_signature() {
        return Err(-5);
    }
    let cmd = h.escape_id;
    if cmd & 0xf0ff_f000 != 0 {
        return Err(-9);
    }
    if cmd & 0xfff == 0 {
        return Err(-8);
    }
    let expected = match cmd >> 24 {
        2 | 9 => DX,
        3 => GL,
        4 => CP,
        1 | 5..=8 | 11..=13 => NVL_ESC_CLIENT_SIGNATURE,
        _ => return Err(-7),
    };
    if section != NVL_ESC_CLIENT_SIGNATURE
        && expected != NVL_ESC_CLIENT_SIGNATURE
        && section != expected
    {
        return Err(-11);
    }
    let desc = escape_table::lookup_stock_escape(cmd).ok_or(-10)?;
    if !desc.accepts_size(h.size) {
        return Err(-12);
    }
    // 14192d742..787. The admin wrapper supplies no WDDM handles.
    // These checks precede the write to +14 even for an early -14.
    if let Some(h) = handles {
        let flags = desc.access_flags;
        if (flags & 16 != 0 && !h.process) || (flags & 1 != 0 && !h.device) {
            return Err(-13);
        }
        if flags & 2 != 0 && !(h.device && h.context) {
            return Err(-14);
        }
    }
    b[0x14..0x18].copy_from_slice(&i32::from(mode).to_le_bytes());
    match cmd {
        esc_id::RM_ALLOC_NVOS21 if !matches!(h.size, 0x50 | 0x60) => return Err(REJECTED),
        esc_id::RM_ALLOC_INLINE => {
            return inline(&b[NVL_ESC_HEADER_BYTES..]).map(Some).ok_or(REJECTED)
        }
        esc_id::RM_CONTROL_INLINE
            if get(b, 0x3c).and_then(|n| n.checked_add(0x44)) != Some(h.size) =>
        {
            return Err(REJECTED)
        }
        _ => {}
    }
    Ok(None)
}

// 14192c588 rebuilds the common header. The size reported for a metadata
// error must never be used as a byte count for a caller-owned buffer.
pub(super) fn reply(b: &mut [u8], code: i32) {
    let reported = if code == -12 {
        0xc0u32
    } else {
        NVL_ESC_HEADER_BYTES as u32
    };
    b[0..4].copy_from_slice(&NVL_ESC_SIGNATURE.to_le_bytes());
    b[4..8].copy_from_slice(&NVL_ESC_VERSION_1_2.to_le_bytes());
    b[8..12].copy_from_slice(&reported.to_le_bytes());
    crate::le::idx::zero(&mut b[0x18..0x20]);
    crate::le::idx::zero(&mut b[0x24..0x2c]);
    b[0x2c..0x30].copy_from_slice(&code.to_le_bytes());
}

/// Only handle presence is needed for the stock metadata checks. The
/// handles remain owned by dxgkrnl. No kernel pointer crosses this API.
#[derive(Clone, Copy, Default)]
pub struct EscapeHandles {
    pub device: bool,
    pub context: bool,
    pub process: bool,
}

use nv_win_abi::{wddm::NvAdminIoctlHeader, NtStatus, NvStatus};

pub(super) fn prepare(
    b: &mut [u8],
    mode: i8,
    handles: Option<EscapeHandles>,
) -> Result<(NvlEscapeHeader, Option<Inline>), NvStatus> {
    let h = b
        .get(..NVL_ESC_HEADER_BYTES)
        .and_then(|p| NvlEscapeHeader::decode(p).ok())
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    match classify(&h, b, mode, handles) {
        Ok(format) => {
            // Keep the declared input length for handlers that re-enter
            // the dispatcher. The final length is handler-dependent.
            b[4..8].copy_from_slice(&NVL_ESC_VERSION_1_2.to_le_bytes());
            crate::le::idx::zero(&mut b[0x18..0x20]);
            crate::le::idx::zero(&mut b[0x24..0x30]);
            Ok((h, format))
        }
        Err(code) => {
            reply(b, code);
            Err(NvStatus::INVALID_ARGUMENT)
        }
    }
}

/// Check the packet before any pointer marshaling or GSP dispatch.
/// A short escape with flag 2 completes without invoking its handler.
pub fn check_kmt_escape(
    b: &mut [u8],
    flags: u32,
    handles: EscapeHandles,
) -> Result<bool, NtStatus> {
    if b.len() < NVL_ESC_HEADER_BYTES && flags & 2 != 0 {
        return Ok(false);
    }
    prepare(b, 1, Some(handles))
        .map(|_| true)
        .map_err(NtStatus::from_nv_status)
}

/// 14198aef0..af44. The I/O manager supplies the input span and a
/// separate output capacity. Only N bytes belong to the embedded NVL
/// packet. A successful operation reports the entire output capacity.
pub fn check_admin_escape(input: &mut [u8], output: usize, mode: i8) -> Result<bool, NtStatus> {
    let prefix = NvAdminIoctlHeader::SIZE;
    if input.len() < prefix + NVL_ESC_HEADER_BYTES || output < input.len() {
        return Err(NtStatus::BUFFER_TOO_SMALL);
    }
    let h = NvAdminIoctlHeader::decode(&input[..prefix]).map_err(|_| NtStatus::BUFFER_TOO_SMALL)?;
    let n = h.escape_size as usize;
    if n > input.len() - prefix {
        return Err(NtStatus::BUFFER_TOO_SMALL);
    }
    if h.flags & 0x80 != 0 {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    if n < NVL_ESC_HEADER_BYTES && h.flags & 2 != 0 {
        return Ok(false);
    }
    prepare(
        &mut input[prefix..prefix + n],
        mode,
        Some(EscapeHandles::default()),
    )
    .map(|_| true)
    .map_err(NtStatus::from_nv_status)
}
