//! `NV2080_CTRL_CMD_GPU_GET_PIDS` (`0x2080_018d`) and `NV2080_CTRL_CMD_GPU_GET_PID_INFO`
//! (`0x2080_018e`): host-RM controls NVML / `nvidia-smi` query for active GPU processes and
//! per-PID video memory usage (`#280`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/rmapi/pid_info.rs` and verified against
//! `NVIDIA/open-gpu-kernel-modules` `subdevice_ctrl_gpu_kernel.c`
//! (`subdeviceCtrlCmdGpuGetPids_IMPL`, `subdeviceCtrlCmdGpuGetPidInfo_IMPL`).
//! Both controls are CPU-RM host controls (no `ROUTE_TO_PHYSICAL`; firmware refuses them with
//! `NV_ERR_NOT_SUPPORTED`).

use nv_win_abi::NvStatus;

/// `NV2080_CTRL_CMD_GPU_GET_PIDS`.
pub const CMD_GET_PIDS: u32 = 0x2080_018d;
/// `NV2080_CTRL_CMD_GPU_GET_PID_INFO`.
pub const CMD_GET_PID_INFO: u32 = 0x2080_018e;

/// `NV2080_CTRL_GPU_GET_PIDS_MAX_COUNT`.
pub const GET_PIDS_MAX: usize = 950;
/// `NV2080_CTRL_GPU_GET_PID_INFO_MAX_COUNT`.
pub const GET_PID_INFO_MAX: usize = 200;

/// `sizeof(NV2080_CTRL_GPU_GET_PIDS_PARAMS)`: `idType` (+0), `id` (+4), `pidTblCount` (+8),
/// `pidTbl[950]` (+12..+3812).
pub const GET_PIDS_PARAMS: usize = 12 + 4 * GET_PIDS_MAX;
/// `sizeof(NV2080_CTRL_GPU_GET_PID_INFO_PARAMS)`: `pidInfoListCount` (+0), pad (+4),
/// `pidInfoList[200]` (+8..+14408).
pub const GET_PID_INFO_PARAMS: usize = 8 + PID_INFO * GET_PID_INFO_MAX;

const INVALID_PARAM_STRUCT: NvStatus = NvStatus(0x3a);
const CLASS_SUBDEVICE: u32 = 0x2080;
const CLASS_MPS_COMPUTE: u32 = 0x900e;
/// `sizeof(NV2080_CTRL_GPU_PID_INFO)`: `pid` +0, `index` +4, `result` +8, `data` +16 (48 B),
/// `smcSubscription` +64 (8 B).
const PID_INFO: usize = 72;
const PID_INFO_DATA: usize = 16;
const PID_INFO_SMC: usize = 64;
/// `NV2080_CTRL_GPU_PID_INFO_INDEX_VIDEO_MEMORY_USAGE`.
const INDEX_VIDEO_MEMORY_USAGE: u32 = 0;
/// `PARTITIONID_INVALID`.
const PARTITION_INVALID: u32 = u32::MAX;

/// Sharing classification for one resident video memory object in `GET_PID_INFO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoShare {
    /// Referenced exclusively by a single object handle.
    Private,
    /// Shared across handles and owned by the original allocating handle.
    Owned,
    /// Shared across handles via `RmDupObject`.
    Duped,
}

/// Optional host callback enumerating live OS-managed resident VRAM allocations
/// (`(pid, bytes, share)`) alongside RM-owned heap objects during `GET_PID_INFO`.
pub type PidVramSource = fn(ctx: usize, visit: &mut dyn FnMut(u32, u64, VideoShare));

/// Which clients `GET_PIDS` requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PidQuery {
    /// `id == NV20_SUBDEVICE_0`: any client holding a subdevice of the GPU.
    Subdevice,
    /// A channel descendant (compute, 3D, copy, ...) of this external class on a GPU channel.
    ChannelObject(u32),
    /// Clients holding an `MPS_COMPUTE` (`0x900e`) object and a subdevice on the GPU.
    MpsCompute,
    /// vGPU guests (`idType == 1`): none on a discrete WDDM host.
    Nothing,
}

fn get(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn put(buf: &mut [u8], offset: usize, value: u32) {
    let bytes = value.to_le_bytes();
    let mut i = 0;
    while i < 4 {
        buf[offset + i] = bytes[i];
        i += 1;
    }
}

fn get64(buf: &[u8], offset: usize) -> u64 {
    u64::from(get(buf, offset)) | (u64::from(get(buf, offset + 4)) << 32)
}

fn put64(buf: &mut [u8], offset: usize, value: u64) {
    put(buf, offset, value as u32);
    put(buf, offset + 4, (value >> 32) as u32);
}

/// Parses a `GET_PIDS` (`0x2080_018d`) request header.
///
/// Returns `INVALID_PARAM_STRUCT` (`0x3a`) if `params.len() < GET_PIDS_PARAMS`, or
/// `INVALID_ARGUMENT` (`0x1f`) for an unknown `idType`.
pub fn pid_query(params: &[u8]) -> Result<PidQuery, NvStatus> {
    if params.len() < GET_PIDS_PARAMS {
        return Err(INVALID_PARAM_STRUCT);
    }
    match (get(params, 0), get(params, 4)) {
        (0, CLASS_SUBDEVICE) => Ok(PidQuery::Subdevice),
        (0, CLASS_MPS_COMPUTE) => Ok(PidQuery::MpsCompute),
        (1, _) => Ok(PidQuery::Nothing),
        (0, class) => Ok(PidQuery::ChannelObject(class)),
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

/// Appends `pid` to a `GET_PIDS` table holding `count` entries if `pid != 0`, not already
/// present, and `count < GET_PIDS_MAX`. Returns the updated entry count.
pub fn pids_add(params: &mut [u8], count: usize, pid: u32) -> usize {
    if pid == 0 || count >= GET_PIDS_MAX {
        return count;
    }
    let mut i = 0;
    while i < count {
        if get(params, 12 + 4 * i) == pid {
            return count;
        }
        i += 1;
    }
    put(params, 12 + 4 * count, pid);
    count + 1
}

/// Writes `pidTblCount` (`+0x08`) of a completed `GET_PIDS` answer; entries past `count` keep
/// whatever the caller passed, matching stock RM.
pub fn pids_finish(params: &mut [u8], count: usize) {
    put(params, 8, count as u32);
}

/// Initializes a `GET_PID_INFO` (`0x2080_018e`) answer buffer: sets `smcSubscription` to
/// `PARTITIONID_INVALID`, zeroes video-memory usage counters for `INDEX_VIDEO_MEMORY_USAGE`
/// entries, and initializes per-entry `result` (`OK` for nonzero PID + valid index, else
/// `INVALID_ARGUMENT`).
pub fn pid_info_begin(params: &mut [u8]) -> Result<usize, NvStatus> {
    if params.len() < GET_PID_INFO_PARAMS {
        return Err(INVALID_PARAM_STRUCT);
    }
    let count = get(params, 0) as usize;
    if count == 0 || count > GET_PID_INFO_MAX {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let mut i = 0;
    while i < count {
        let entry = 8 + PID_INFO * i;
        put(params, entry + PID_INFO_SMC, PARTITION_INVALID);
        put(params, entry + PID_INFO_SMC + 4, PARTITION_INVALID);
        let mut result = NvStatus::INVALID_ARGUMENT;
        if get(params, entry + 4) == INDEX_VIDEO_MEMORY_USAGE {
            for b in params[entry + PID_INFO_DATA..entry + PID_INFO_SMC].iter_mut() {
                *b = core::hint::black_box(0);
            }
            if get(params, entry) != 0 {
                result = NvStatus::OK;
            }
        }
        put(params, entry + 8, result.0);
        i += 1;
    }
    Ok(count)
}

/// Adds `bytes` of resident video memory belonging to process `pid` into every matching
/// `INDEX_VIDEO_MEMORY_USAGE` entry in a begun `GET_PID_INFO` buffer.
///
/// `share` is invoked at most once, and only when at least one entry queries `pid`.
pub fn pid_info_add(
    params: &mut [u8],
    count: usize,
    pid: u32,
    bytes: u64,
    share: impl Fn() -> VideoShare,
) {
    if pid == 0 {
        return;
    }
    let mut field = None;
    let mut i = 0;
    while i < count {
        let entry = 8 + PID_INFO * i;
        if get(params, entry) == pid && get(params, entry + 4) == INDEX_VIDEO_MEMORY_USAGE {
            let field = *field.get_or_insert_with(|| match share() {
                VideoShare::Private => 0,
                VideoShare::Owned => 8,
                VideoShare::Duped => 16,
            });
            let at = entry + PID_INFO_DATA + field;
            put64(params, at, get64(params, at).saturating_add(bytes));
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpu::gsp_pointer_controls::forwards_flat;
    use crate::gpu::gsp_rpc::GspAbiVersion;
    use std::vec;

    fn pids_request(id_type: u32, id: u32) -> vec::Vec<u8> {
        let mut p = vec![0u8; GET_PIDS_PARAMS];
        put(&mut p, 0, id_type);
        put(&mut p, 4, id);
        p
    }

    fn info_request(entries: &[(u32, u32)]) -> vec::Vec<u8> {
        let mut p = vec![0xa5u8; GET_PID_INFO_PARAMS];
        put(&mut p, 0, entries.len() as u32);
        for (i, &(pid, index)) in entries.iter().enumerate() {
            put(&mut p, 8 + PID_INFO * i, pid);
            put(&mut p, 12 + PID_INFO * i, index);
        }
        p
    }

    #[test]
    fn sizes_and_forwarding_rules_match_stock_rm() {
        assert_eq!(GET_PIDS_PARAMS, 3812);
        assert_eq!(GET_PID_INFO_PARAMS, 14408);
        assert!(!forwards_flat(GspAbiVersion::R580, CMD_GET_PIDS));
        assert!(!forwards_flat(GspAbiVersion::R580, CMD_GET_PID_INFO));
        assert!(!forwards_flat(GspAbiVersion::R620, CMD_GET_PIDS));
        assert!(!forwards_flat(GspAbiVersion::R620, CMD_GET_PID_INFO));
    }

    #[test]
    fn pid_query_follows_id_type_and_class() {
        assert_eq!(pid_query(&pids_request(0, 0x2080)), Ok(PidQuery::Subdevice));
        assert_eq!(
            pid_query(&pids_request(0, 0xcbc0)),
            Ok(PidQuery::ChannelObject(0xcbc0))
        );
        assert_eq!(
            pid_query(&pids_request(0, 0x900e)),
            Ok(PidQuery::MpsCompute)
        );
        assert_eq!(pid_query(&pids_request(1, 0xcbc0)), Ok(PidQuery::Nothing));
        assert_eq!(
            pid_query(&pids_request(2, 0x2080)),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(pid_query(&[0u8; 16]), Err(INVALID_PARAM_STRUCT));
    }

    #[test]
    fn pids_deduplicate_skip_zero_and_cap_at_max() {
        let mut p = pids_request(0, 0x2080);
        let mut n = 0;
        for pid in [4100, 0, 4200, 4100, 4300, 4200] {
            n = pids_add(&mut p, n, pid);
        }
        pids_finish(&mut p, n);
        assert_eq!(get(&p, 8), 3);
        assert_eq!([get(&p, 12), get(&p, 16), get(&p, 20)], [4100, 4200, 4300]);

        let mut n = 0;
        for pid in 1..=(GET_PIDS_MAX as u32 + 5) {
            n = pids_add(&mut p, n, pid);
        }
        assert_eq!(n, GET_PIDS_MAX);
        assert_eq!(get(&p, 12 + 4 * (GET_PIDS_MAX - 1)), GET_PIDS_MAX as u32);
    }

    #[test]
    fn pid_info_validates_count_and_accumulates_per_process_vram() {
        assert_eq!(
            pid_info_begin(&mut info_request(&[])),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        let mut p = info_request(&[(1, 0)]);
        put(&mut p, 0, GET_PID_INFO_MAX as u32 + 1);
        assert_eq!(pid_info_begin(&mut p), Err(NvStatus::INVALID_ARGUMENT));
        put(&mut p, 0, GET_PID_INFO_MAX as u32);
        assert_eq!(pid_info_begin(&mut p), Ok(GET_PID_INFO_MAX));
        assert_eq!(pid_info_begin(&mut [0u8; 64]), Err(INVALID_PARAM_STRUCT));

        let mut p = info_request(&[(4100, 0), (4100, 0), (0, 0), (4200, 1), (4300, 0)]);
        let n = pid_info_begin(&mut p).unwrap();
        assert_eq!(n, 5);
        pid_info_add(&mut p, n, 4100, 256 << 20, || VideoShare::Private);
        pid_info_add(&mut p, n, 4100, 4 << 20, || VideoShare::Private);
        pid_info_add(&mut p, n, 4100, 2 << 20, || VideoShare::Owned);
        pid_info_add(&mut p, n, 4100, 1 << 20, || VideoShare::Duped);
        pid_info_add(&mut p, n, 4200, 8 << 20, || unreachable!());
        pid_info_add(&mut p, n, 0, 8 << 20, || unreachable!());
        pid_info_add(&mut p, n, 9999, 8 << 20, || unreachable!());

        for i in [0, 1] {
            let e = 8 + PID_INFO * i;
            assert_eq!(get(&p, e + 8), 0);
            assert_eq!(get64(&p, e + 16), 260 << 20);
            assert_eq!(get64(&p, e + 24), 2 << 20);
            assert_eq!(get64(&p, e + 32), 1 << 20);
            assert_eq!(
                [get64(&p, e + 40), get64(&p, e + 48), get64(&p, e + 56)],
                [0; 3]
            );
            assert_eq!([get(&p, e + 64), get(&p, e + 68)], [u32::MAX; 2]);
        }
        // pid 0 -> INVALID_ARGUMENT, counters zeroed.
        let e = 8 + PID_INFO * 2;
        assert_eq!(get(&p, e + 8), NvStatus::INVALID_ARGUMENT.0);
        assert_eq!(get64(&p, e + 16), 0);
        // Unknown index -> INVALID_ARGUMENT, caller data untouched, subscription invalidated.
        let e = 8 + PID_INFO * 3;
        assert_eq!(get(&p, e + 8), NvStatus::INVALID_ARGUMENT.0);
        assert_eq!(get64(&p, e + 16), 0xa5a5_a5a5_a5a5_a5a5);
        assert_eq!([get(&p, e + 64), get(&p, e + 68)], [u32::MAX; 2]);
        // Process without memory -> OK and zero.
        let e = 8 + PID_INFO * 4;
        assert_eq!(get(&p, e + 8), 0);
        assert_eq!(
            [get64(&p, e + 16), get64(&p, e + 24), get64(&p, e + 32)],
            [0; 3]
        );
        // Trailing entry untouched.
        assert_eq!(get(&p, 8 + PID_INFO * 5), 0xa5a5_a5a5);
    }
}
