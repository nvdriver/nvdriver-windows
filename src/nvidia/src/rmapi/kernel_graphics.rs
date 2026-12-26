//! KernelGraphics controls answered on the host from the GR static info loaded from GSP-RM
//! (`kgraphicsLoadStaticInfo_KERNEL`).
//!
//! Ported from `nvdriver/nvdriver#2836` (`e3006cd6`), `#![no_std]` and `#![forbid(unsafe_code)]`.

use nv_win_abi::NvStatus;

/// `NV2080_CTRL_CMD_GR_GET_SM_ISSUE_THROTTLE_CTRL` (flags `0x8`, no `ROUTE_TO_PHYSICAL`: CPU-RM).
pub const CMD_GET_SM_ISSUE_THROTTLE_CTRL: u32 = 0x2080_123d;
/// `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_SM_ISSUE_THROTTLE_CTRL`: GSP-RM's static list,
/// one list per GR engine (`NV2080_CTRL_INTERNAL_GR_MAX_ENGINES` = 8).
pub const CMD_INTERNAL_STATIC_GET_SM_ISSUE_THROTTLE_CTRL: u32 = 0x2080_0b05;
/// `NV2080_CTRL_GR_SM_ISSUE_THROTTLE_CTRL_MAX_LIST_SIZE`.
pub const SM_ISSUE_THROTTLE_MAX_LIST: u32 = 0xff;
/// One list: `smIssueThrottleCtrlListSize` (`u32`) + 255 `{ index: u32, data: u32 }` pairs.
/// Both `NV2080_CTRL_GR_GET_SM_ISSUE_THROTTLE_CTRL_PARAMS` and one GR engine's static entry
/// (`NV2080_CTRL_INTERNAL_STATIC_GR_SM_ISSUE_THROTTLE_CTRL`) share this 2,044-byte layout.
pub const SM_ISSUE_THROTTLE_LIST_BYTES: usize = 4 + 8 * SM_ISSUE_THROTTLE_MAX_LIST as usize;
/// Parameters for `0x2080_0b05`: one list for each of `NV2080_CTRL_INTERNAL_GR_MAX_ENGINES` (8).
pub const INTERNAL_STATIC_SM_ISSUE_THROTTLE_BYTES: usize = 8 * SM_ISSUE_THROTTLE_LIST_BYTES;

const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn write_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

/// `findSmIssueThrottleCtrl` (580.178.04 `kernel_graphics.c:3337-3353`): data of the first
/// static entry with `index`.
fn find_sm_issue_throttle(table: &[u8], index: u32) -> Option<u32> {
    let count = read_u32(table, 0).min(SM_ISSUE_THROTTLE_MAX_LIST) as usize;
    (0..count)
        .find(|&i| read_u32(table, 4 + 8 * i) == index)
        .map(|i| read_u32(table, 8 + 8 * i))
}

/// `subdeviceCtrlCmdKGrGetSmIssueThrottleCtrl_IMPL` (580.178.04 `kernel_graphics.c:3362-3431`,
/// 620.85.02 `kernel_graphics.c:3468-3537`) after selecting the GR engine.
///
/// `table` is that engine's static list, or `None` when GSP-RM answered `0x2080_0b05` with
/// `NOT_SUPPORTED` (`pSmIssueThrottleCtrl` NULL): returns `NOT_SUPPORTED` without touching
/// `params`.
///
/// A list size `>= 255` returns `INVALID_ARGUMENT`. A non-zero size validates that every
/// caller index is in `table` before writing any data (`INVALID_ARGUMENT` otherwise). Size `0`
/// copies the entire static list out, indices first, then data.
pub fn sm_issue_throttle_ctrl(params: &mut [u8], table: Option<&[u8]>) -> NvStatus {
    let Some(table) = table else {
        return NvStatus::NOT_SUPPORTED;
    };
    if params.len() < SM_ISSUE_THROTTLE_LIST_BYTES || table.len() < SM_ISSUE_THROTTLE_LIST_BYTES {
        return INVALID_PARAM_STRUCT;
    }
    let mut size = read_u32(params, 0);
    if size >= SM_ISSUE_THROTTLE_MAX_LIST {
        return NvStatus::INVALID_ARGUMENT;
    }
    if size != 0 {
        for i in 0..size as usize {
            if find_sm_issue_throttle(table, read_u32(params, 4 + 8 * i)).is_none() {
                return NvStatus::INVALID_ARGUMENT;
            }
        }
    } else {
        size = read_u32(table, 0).min(SM_ISSUE_THROTTLE_MAX_LIST);
        write_u32(params, 0, size);
        for i in 0..size as usize {
            write_u32(params, 4 + 8 * i, read_u32(table, 4 + 8 * i));
        }
    }
    for i in 0..size as usize {
        match find_sm_issue_throttle(table, read_u32(params, 4 + 8 * i)) {
            Some(data) => write_u32(params, 8 + 8 * i, data),
            None => return NvStatus::INVALID_ARGUMENT,
        }
    }
    NvStatus::OK
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn list(entries: &[(u32, u32)]) -> std::vec::Vec<u8> {
        let mut b = std::vec![0u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        write_u32(&mut b, 0, entries.len() as u32);
        for (i, &(index, data)) in entries.iter().enumerate() {
            write_u32(&mut b, 4 + 8 * i, index);
            write_u32(&mut b, 8 + 8 * i, data);
        }
        b
    }

    #[test]
    fn no_static_list_is_not_supported_and_writes_nothing() {
        let mut p = [0xa5u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        assert_eq!(
            sm_issue_throttle_ctrl(&mut p, None),
            NvStatus::NOT_SUPPORTED
        );
        assert!(p.iter().all(|&b| b == 0xa5));
    }

    #[test]
    fn size_zero_returns_the_static_list_and_named_indices_return_their_data() {
        let table = list(&[(3, 0x30), (7, 0x70), (9, 0x90)]);
        let mut p = [0xa5u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        write_u32(&mut p, 0, 0);
        assert_eq!(sm_issue_throttle_ctrl(&mut p, Some(&table)), NvStatus::OK);
        assert_eq!(p[..28], table[..28]);
        assert!(p[28..].iter().all(|&b| b == 0xa5));

        let mut p = [0u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        write_u32(&mut p, 0, 2);
        write_u32(&mut p, 4, 9);
        write_u32(&mut p, 12, 3);
        assert_eq!(sm_issue_throttle_ctrl(&mut p, Some(&table)), NvStatus::OK);
        assert_eq!([read_u32(&p, 8), read_u32(&p, 16)], [0x90, 0x30]);
    }

    #[test]
    fn unknown_index_or_full_list_is_invalid_argument_before_any_write() {
        let table = list(&[(3, 0x30)]);
        let mut p = [0u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        write_u32(&mut p, 0, 2);
        write_u32(&mut p, 4, 3);
        write_u32(&mut p, 12, 4);
        let before = p;
        assert_eq!(
            sm_issue_throttle_ctrl(&mut p, Some(&table)),
            NvStatus::INVALID_ARGUMENT
        );
        assert_eq!(p, before);

        let mut p = [0xa5u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        write_u32(&mut p, 0, SM_ISSUE_THROTTLE_MAX_LIST);
        assert_eq!(
            sm_issue_throttle_ctrl(&mut p, Some(&table)),
            NvStatus::INVALID_ARGUMENT
        );

        let mut p = [0xa5u8; SM_ISSUE_THROTTLE_LIST_BYTES];
        assert_eq!(
            sm_issue_throttle_ctrl(&mut p, Some(&table)),
            NvStatus::INVALID_ARGUMENT
        );
    }

    #[test]
    fn short_buffer_returns_invalid_param_struct() {
        let table = list(&[(3, 0x30)]);
        let mut short = [0u8; 16];
        assert_eq!(
            sm_issue_throttle_ctrl(&mut short, Some(&table)),
            INVALID_PARAM_STRUCT
        );
    }
}
