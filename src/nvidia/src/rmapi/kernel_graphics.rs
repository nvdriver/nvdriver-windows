//! KernelGraphics controls answered on the host from the GR static info loaded from GSP-RM
//! (`kgraphicsLoadStaticInfo_KERNEL`).
//!
//! Ported from `nvdriver/nvdriver#2836` (`e3006cd6`), `#![no_std]` and `#![forbid(unsafe_code)]`.

use crate::gpu::chip_arch::BootId;
use nv_win_abi::NvStatus;

/// `NV2080_CTRL_CMD_GR_GET_SM_ISSUE_THROTTLE_CTRL` (flags `0x8`, no `ROUTE_TO_PHYSICAL`: CPU-RM).
pub const CMD_GET_SM_ISSUE_THROTTLE_CTRL: u32 = 0x2080_123d;
/// `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_SM_ISSUE_THROTTLE_CTRL`: GSP-RM's static list,
/// one list per GR engine (`NV2080_CTRL_INTERNAL_GR_MAX_ENGINES` = 8).
pub const CMD_INTERNAL_STATIC_GET_SM_ISSUE_THROTTLE_CTRL: u32 = 0x2080_0b05;
/// `NV0080_CTRL_CMD_INTERNAL_KGR_INIT_BUG4208224_WAR` (`ctrl0080internal.h:143`, 1-byte
/// `NvBool bTeardown`: `0` = init after creating the TU10x GR scrubber channel, `1` = teardown).
pub const CMD_INTERNAL_KGR_INIT_BUG4208224_WAR: u32 = 0x0080_2046;
/// Exact byte length of `NV0080_CTRL_INTERNAL_KGR_INIT_BUG4208224_WAR_PARAMS` (`NvBool bTeardown`).
pub const BUG4208224_WAR_PARAMS_BYTES: usize = 1;

/// Reserved RM handles for the driver's TU10x Bug 4208224 GR scrubber channel
/// (`kgraphicsInitializeBug4208224WAR_TU102`, `nvdriver/nvdriver` `c5292f29`, `#246`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrScrubberHandles {
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    pub group: u32,
    pub vas: u32,
    pub channel: u32,
    pub gr_3d: u32,
}

/// Static handles matching `nvdriver/nvdriver` `kernel_client::GR_SCRUBBER` (`0xc1e0_f004`).
pub const GR_SCRUBBER_HANDLES: GrScrubberHandles = GrScrubberHandles {
    client: 0xc1e0_f004,
    device: 0xcaf0_0000,
    subdevice: 0xcaf0_0001,
    group: 0xcaf0_0002,
    vas: 0xdada_0042,
    channel: 0xdada_0045,
    gr_3d: 0xdada_0046,
};

/// Returns `true` when GSP-RM requires the Bug 4208224 GR scrubber channel workaround
/// (`kgraphicsInitializeBug4208224WAR_HAL` -> `_TU102` on TU102, TU104, and TU106 only).
///
/// Without this channel, FECS raises an interrupt at each GR context load (~1.5 ms stall per
/// switch). TU116/TU117 and all non-Turing families do not need it.
#[inline]
pub const fn needs_gr_scrubber(boot_id: BootId) -> bool {
    boot_id.architecture == 0x160 && matches!(boot_id.implementation, 2 | 4 | 6)
}

/// Lifecycle tracker for NVIDIA's TU10x Bug 4208224 GR scrubber channel (`#246`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrScrubberWar {
    active: bool,
}

impl GrScrubberWar {
    pub const fn new() -> Self {
        Self { active: false }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Starts the TU10x GR scrubber channel after golden context initialization if required.
    ///
    /// - No-ops when already active, `is_zero_fb`, `is_virtual`, or `!needs_gr_scrubber(boot_id)`.
    /// - Calls `alloc_channel(GR_SCRUBBER_HANDLES)` and then sends
    ///   [`CMD_INTERNAL_KGR_INIT_BUG4208224_WAR`] (`bTeardown = 0`) via `send_ctrl`.
    /// - Retains the channel (`active = true`) on `Ok(NvStatus::OK)`; on any failure invokes
    ///   `free_channel(GR_SCRUBBER_HANDLES)` and returns the failing status.
    pub fn start(
        &mut self,
        boot_id: BootId,
        is_zero_fb: bool,
        is_virtual: bool,
        alloc_channel: impl FnOnce(GrScrubberHandles) -> Result<(), NvStatus>,
        send_ctrl: impl FnOnce(u32, u32, u32, &mut [u8]) -> Result<NvStatus, NvStatus>,
        free_channel: impl FnOnce(GrScrubberHandles),
    ) -> Result<bool, NvStatus> {
        if self.active || is_zero_fb || is_virtual || !needs_gr_scrubber(boot_id) {
            return Ok(false);
        }
        if let Err(err) = alloc_channel(GR_SCRUBBER_HANDLES) {
            free_channel(GR_SCRUBBER_HANDLES);
            return Err(err);
        }
        let mut params = [0u8; BUG4208224_WAR_PARAMS_BYTES];
        match send_ctrl(
            GR_SCRUBBER_HANDLES.client,
            GR_SCRUBBER_HANDLES.device,
            CMD_INTERNAL_KGR_INIT_BUG4208224_WAR,
            &mut params,
        ) {
            Ok(NvStatus::OK) => {
                self.active = true;
                Ok(true)
            }
            Ok(st) => {
                free_channel(GR_SCRUBBER_HANDLES);
                Err(st)
            }
            Err(err) => {
                free_channel(GR_SCRUBBER_HANDLES);
                Err(err)
            }
        }
    }

    /// Tears down the TU10x GR scrubber channel (`kgraphicsTeardownBug4208224State_TU102`) before
    /// GSP-RM unload: sends [`CMD_INTERNAL_KGR_INIT_BUG4208224_WAR`] with `bTeardown = 1`, then
    /// always frees `GR_SCRUBBER_HANDLES.client`. Returns `(ctrl_result, free_result)` when
    /// active, or `None` when inactive.
    pub fn stop(
        &mut self,
        send_ctrl: impl FnOnce(u32, u32, u32, &mut [u8]) -> Result<NvStatus, NvStatus>,
        free_client: impl FnOnce(u32) -> Result<NvStatus, NvStatus>,
    ) -> Option<(Result<NvStatus, NvStatus>, Result<NvStatus, NvStatus>)> {
        if !self.active {
            return None;
        }
        self.active = false;
        let mut params = [1u8; BUG4208224_WAR_PARAMS_BYTES];
        let ctrl = send_ctrl(
            GR_SCRUBBER_HANDLES.client,
            GR_SCRUBBER_HANDLES.device,
            CMD_INTERNAL_KGR_INIT_BUG4208224_WAR,
            &mut params,
        );
        let freed = free_client(GR_SCRUBBER_HANDLES.client);
        Some((ctrl, freed))
    }
}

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
    use std::vec::Vec;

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

    #[test]
    fn gr_scrubber_war_targets_tu102_tu104_tu106_and_manages_lifecycle() {
        for (boot0, expected) in [
            (0x1620_00a1u32, true), // TU102
            (0x1640_00a1, true),    // TU104
            (0x1660_00a1, true),    // TU106
            (0x1670_00a1, false),   // TU117
            (0x1680_00a1, false),   // TU116
            (0x1720_00a1, false),   // GA102
            (0x1920_00a1, false),   // AD102
            (0x1b20_00a1, false),   // GB202
        ] {
            let id = BootId::decode(boot0, boot0);
            assert_eq!(needs_gr_scrubber(id), expected, "boot0 {boot0:#x}");
        }

        let tu102 = BootId::decode(0x1620_00a1, 0x1620_00a1);
        let mut war = GrScrubberWar::new();

        // Zero-FB or virtual GPU skips allocation and control.
        assert_eq!(
            war.start(
                tu102,
                true,
                false,
                |_| unreachable!(),
                |_, _, _, _| unreachable!(),
                |_| unreachable!()
            ),
            Ok(false)
        );
        assert_eq!(
            war.start(
                tu102,
                false,
                true,
                |_| unreachable!(),
                |_, _, _, _| unreachable!(),
                |_| unreachable!()
            ),
            Ok(false)
        );

        // Control failure cleans up channel and leaves war inactive.
        let mut freed = false;
        assert_eq!(
            war.start(
                tu102,
                false,
                false,
                |_| Ok(()),
                |c, d, cmd, p| {
                    assert_eq!(c, GR_SCRUBBER_HANDLES.client);
                    assert_eq!(d, GR_SCRUBBER_HANDLES.device);
                    assert_eq!(cmd, CMD_INTERNAL_KGR_INIT_BUG4208224_WAR);
                    assert_eq!(p, &[0]);
                    Ok(NvStatus::NOT_SUPPORTED)
                },
                |_| freed = true,
            ),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert!(freed);
        assert!(!war.is_active());

        // Successful start activates WAR; second start is a no-op; stop sends bTeardown=1 then frees client.
        assert_eq!(
            war.start(
                tu102,
                false,
                false,
                |h| {
                    assert_eq!(h, GR_SCRUBBER_HANDLES);
                    Ok(())
                },
                |_, _, _, p| {
                    assert_eq!(p, &[0]);
                    Ok(NvStatus::OK)
                },
                |_| panic!("must not free on success"),
            ),
            Ok(true)
        );
        assert!(war.is_active());
        assert_eq!(
            war.start(
                tu102,
                false,
                false,
                |_| unreachable!(),
                |_, _, _, _| unreachable!(),
                |_| unreachable!()
            ),
            Ok(false)
        );

        let order = core::cell::RefCell::new(Vec::new());
        let res = war.stop(
            |c, d, cmd, p| {
                order.borrow_mut().push(("ctrl", c, d, cmd, p[0]));
                Err(NvStatus::TIMEOUT) // Even on ctrl failure, client must still be freed.
            },
            |c| {
                order.borrow_mut().push(("free", c, 0, 0, 0));
                Ok(NvStatus::OK)
            },
        );
        assert_eq!(res, Some((Err(NvStatus::TIMEOUT), Ok(NvStatus::OK))));
        assert!(!war.is_active());
        assert_eq!(
            *order.borrow(),
            [
                (
                    "ctrl",
                    GR_SCRUBBER_HANDLES.client,
                    GR_SCRUBBER_HANDLES.device,
                    CMD_INTERNAL_KGR_INIT_BUG4208224_WAR,
                    1
                ),
                ("free", GR_SCRUBBER_HANDLES.client, 0, 0, 0),
            ]
        );
        assert_eq!(
            war.stop(|_, _, _, _| unreachable!(), |_| unreachable!()),
            None
        );
    }
}
