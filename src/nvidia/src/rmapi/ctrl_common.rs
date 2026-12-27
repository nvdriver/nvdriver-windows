//! Helpers shared by the REA-derived control batches.
//!
//! The original handlers clear parameter buffers with `black_box` stores so the
//! kernel module never calls `memset`/`memcpy`; keep that behavior in one place
//! instead of copying it into every batch.
use crate::rmapi::status;
use nv_win_abi::NvStatus;

#[inline(never)]
pub fn fill_slice(buf: &mut [u8], val: u8) {
    for b in buf.iter_mut() {
        *b = core::hint::black_box(val);
    }
}

#[inline(never)]
pub fn zero_slice(buf: &mut [u8]) {
    crate::le::idx::zero(buf);
}

#[inline(never)]
pub fn zero_and_return(params: &mut [u8], len: usize, ret: NvStatus) -> NvStatus {
    if params.len() < len {
        return status::INVALID_PARAM_STRUCT;
    }
    zero_slice(&mut params[..len]);
    ret
}

/// Formats `prefix` followed by `uuid` as lower-case hex with dashes before bytes 4, 6, 8, and 10.
/// Matches RM's `GPU-` string of `NV2080_CTRL_CMD_GPU_GET_GID_INFO` and UVM's `uvm_uuid_string`.
/// Returns the bytes written; output stops at `out.len()`.
pub fn write_uuid_text(out: &mut [u8], prefix: &[u8], uuid: &[u8; 16]) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    fn push(out: &mut [u8], pos: &mut usize, b: u8) {
        if let Some(slot) = out.get_mut(*pos) {
            *slot = b;
            *pos += 1;
        }
    }
    let mut pos = 0usize;
    for &b in prefix {
        push(out, &mut pos, b);
    }
    for (i, &b) in uuid.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            push(out, &mut pos, b'-');
        }
        push(out, &mut pos, HEX[(b >> 4) as usize]);
        push(out, &mut pos, HEX[(b & 0xf) as usize]);
    }
    pos
}
