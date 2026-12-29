//! CUDA Force-P2 memory clock limit translation and teardown protocol (`#253`).
//!
//! Ported from `nvdriver/nvdriver` `60233c64` (`#2162`) and verified against
//! `NVIDIA/open-gpu-kernel-modules` `src/nvidia/src/kernel/gpu/perf/kern_cuda_limit.c`:
//!
//! - User RM control [`CMD_PERF_CUDA_LIMIT_SET_CONTROL`] (`0x0080_1909`, 1-byte `bCudaLimit`)
//!   is refcounted per `Device` (`0x0080`) on the host and translated on `0 <-> 1` transitions
//!   into internal [`CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL`] (`0x0080_2009`, identical 1-byte
//!   `bCudaLimit`) on `(client, device)`.
//! - Nested increments/decrements (`1 -> 2`, `2 -> 1`, etc.) complete locally with `NV_OK`
//!   without a GSP-RM RPC. Decrementing at refcount `0` returns `NV_ERR_INVALID_REQUEST` (`0x3f`).
//! - Input-only `0x0080_2009` may return a header-only `NV_OK` reply (`copied == false`), which
//!   must be treated as success rather than `NOT_SUPPORTED`.
//! - Ambiguous post-publication failures (`TransportFailure::Published` or `NV_ERR_TIMEOUT`) mark
//!   the device `desynced` so teardown still issues [`CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE`]
//!   (`0x0080_2004`, 0-byte param) on `(internal_client, internal_device)` before `RM_FREE`.
//! - Pre-publication failures and explicit non-timeout RM errors roll back the host refcount.
//! - Each active or desynced `Device` owns at most one firmware decrement regardless of nested
//!   refcount; retired devices stash their unsent obligation into [`PendingCudaLimitDisables`].
//! - Supports the opt-in Force-P2 unlock (`disable_cuda_p2 == true`), completing `0x0080_1909`
//!   locally with `NV_OK` so GDDR6/GDDR6X boards remain at full P0 memory clocks during CUDA.

use nv_win_abi::NvStatus;

/// `NV0080_CTRL_CMD_PERF_CUDA_LIMIT_SET_CONTROL` (user-facing, 1-byte `bCudaLimit` param).
pub const CMD_PERF_CUDA_LIMIT_SET_CONTROL: u32 = 0x0080_1909;
/// `NV0080_CTRL_CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL` (firmware-facing, 1-byte `bCudaLimit`).
pub const CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL: u32 = 0x0080_2009;
/// `NV0080_CTRL_CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE` (teardown decrement, 0-byte param).
pub const CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE: u32 = 0x0080_2004;

/// Exact byte length of `NV0080_CTRL_PERF_CUDA_LIMIT_CONTROL_PARAMS` (`NvBool bCudaLimit`).
pub const CUDA_LIMIT_SET_CONTROL_BYTES: usize = 1;

/// `NV_ERR_BUSY_RETRY` (`nvstatuscodes.h`).
pub const NV_ERR_BUSY_RETRY: NvStatus = NvStatus(0x03);
/// `NV_ERR_INVALID_REQUEST` (`nvstatuscodes.h`, returned by `kperfCudaLimitCliSet` on underflow).
pub const NV_ERR_INVALID_REQUEST: NvStatus = NvStatus(0x3f);
/// `NV_ERR_INVALID_STATE` (`nvstatuscodes.h`, firmware counter already inactive).
pub const NV_ERR_INVALID_STATE: NvStatus = NvStatus(0x40);

/// Transport-layer outcome for a staged GSP-RM control RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportFailure {
    /// Failed before the command ring head was published; firmware definitely did not execute it.
    NotPublished(NvStatus),
    /// Failed after publication (e.g. reply timeout / I/O error); firmware may have executed it.
    Published(NvStatus),
}

/// Action planned by [`DeviceCudaLimit::plan_set_control`] for a `0x0080_1909` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetControlPlan {
    /// Request completed locally on the host (`NV_OK` or `NV_ERR_INVALID_REQUEST`); no RPC needed.
    CompleteLocally(NvStatus),
    /// Must forward [`CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL`] (`0x0080_2009`) to GSP-RM.
    /// Pass `rollback` to [`DeviceCudaLimit::reconcile_set_control`] once the RPC settles.
    Forward {
        wire_cmd: u32,
        rollback: Option<u32>,
    },
}

/// Classification of a `0x0080_2004` (`INTERNAL_PERF_CUDA_LIMIT_DISABLE`) RPC reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CudaLimitDisableOutcome {
    /// GSP-RM confirmed the decrement (`NV_OK`, `NV_ERR_INVALID_REQUEST`, or `NV_ERR_INVALID_STATE`).
    Confirmed = 0,
    /// RPC was published (`TransportFailure::Published` or `NV_ERR_TIMEOUT`): firmware may have
    /// decremented already, so do not replay (replaying could decrement another active client).
    Ambiguous = 1,
    /// RPC definitely did not decrement (`TransportFailure::NotPublished` or explicit non-timeout
    /// RM rejection such as `NV_ERR_BUSY_RETRY`); retain the obligation for retry.
    Retryable = 2,
}

/// Returns `true` if a staged GSP-RM reply outcome is ambiguous (firmware may have mutated state).
#[inline]
pub const fn is_ambiguous_rpc(result: Result<NvStatus, TransportFailure>) -> bool {
    matches!(
        result,
        Err(TransportFailure::Published(_)) | Ok(NvStatus::TIMEOUT)
    )
}

/// Classifies a `0x0080_2004` teardown disable RPC reply into [`CudaLimitDisableOutcome`].
#[inline]
pub const fn classify_disable_reply(
    result: Result<NvStatus, TransportFailure>,
) -> CudaLimitDisableOutcome {
    match result {
        Ok(st)
            if st.0 == NvStatus::OK.0
                || st.0 == NV_ERR_INVALID_REQUEST.0
                || st.0 == NV_ERR_INVALID_STATE.0 =>
        {
            CudaLimitDisableOutcome::Confirmed
        }
        r if is_ambiguous_rpc(r) => CudaLimitDisableOutcome::Ambiguous,
        _ => CudaLimitDisableOutcome::Retryable,
    }
}

/// Evaluates a `0x0080_2009` firmware reply where `copied` indicates whether GSP-RM copied back
/// the 1-byte parameter block.
///
/// Because `bCudaLimit` is input-only, a header-only `NV_OK` reply (`copied == false`) is a
/// valid success and must not be converted into `NOT_SUPPORTED`.
#[inline]
pub const fn accept_set_control_reply(
    result: Result<(NvStatus, bool), TransportFailure>,
) -> Result<NvStatus, TransportFailure> {
    match result {
        Ok((st, _copied)) => Ok(st),
        Err(e) => Err(e),
    }
}

/// Per-`Device` (`0x0080`) host refcount and desync tracker for CUDA Force-P2 limits.
///
/// Requests on a given `Device` must be serialized across the full
/// [`Self::plan_set_control`] -> GSP-RM RPC -> [`Self::reconcile_set_control`] cycle.
/// While a forwarded `0x0080_2009` RPC is awaiting reconciliation (`in_flight == true`),
/// [`Self::plan_set_control`] rejects any overlapping request with [`NV_ERR_BUSY_RETRY`]
/// so a subsequent rollback can never discard a concurrently accepted increment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceCudaLimit {
    pub refcnt: u32,
    pub desynced: bool,
    pub in_flight: bool,
}

impl DeviceCudaLimit {
    /// Zero-initialized idle device CUDA-limit state.
    pub const EMPTY: Self = Self {
        refcnt: 0,
        desynced: false,
        in_flight: false,
    };

    /// Returns `true` when this `Device` owes one `0x0080_2004` firmware decrement on teardown.
    #[inline]
    pub const fn needs_disable(&self) -> bool {
        self.refcnt > 0 || self.desynced
    }

    /// Clears all tracked CUDA-limit state once the teardown obligation is satisfied, consumed as
    /// ambiguous, or transferred into [`PendingCudaLimitDisables`].
    #[inline]
    pub fn clear(&mut self) {
        self.refcnt = 0;
        self.desynced = false;
        self.in_flight = false;
    }

    /// Plans host vs. GSP-RM handling for `NV0080_CTRL_CMD_PERF_CUDA_LIMIT_SET_CONTROL`
    /// (`0x0080_1909`, 1-byte `params = [bCudaLimit]`).
    ///
    /// Callers must serialize requests per device from `plan_set_control` through
    /// [`Self::reconcile_set_control`]. Whenever this method returns [`SetControlPlan::Forward`],
    /// `self.in_flight` is set and any overlapping `plan_set_control` call returns
    /// `CompleteLocally(NV_ERR_BUSY_RETRY)` until [`Self::reconcile_set_control`] completes.
    ///
    /// - If `params.len() != 1`: returns `CompleteLocally(NV_ERR_INVALID_ARGUMENT)`.
    /// - If `disable_cuda_p2 == true` (opt-in unlock): returns `CompleteLocally(NV_OK)` without
    ///   changing host state or forwarding to firmware.
    /// - If `self.in_flight`: returns `CompleteLocally(NV_ERR_BUSY_RETRY)` without mutating state.
    /// - When `!self.desynced`: applies `kperfCudaLimitCliSet` refcounting and forwards
    ///   `0x0080_2009` only on `0 <-> 1` transitions.
    /// - When `self.desynced`: forwards `0x0080_2009` directly without local refcount skipping.
    pub fn plan_set_control(&mut self, params: &[u8], disable_cuda_p2: bool) -> SetControlPlan {
        if params.len() != CUDA_LIMIT_SET_CONTROL_BYTES {
            return SetControlPlan::CompleteLocally(NvStatus::INVALID_ARGUMENT);
        }
        if disable_cuda_p2 {
            return SetControlPlan::CompleteLocally(NvStatus::OK);
        }
        if self.in_flight {
            return SetControlPlan::CompleteLocally(NV_ERR_BUSY_RETRY);
        }
        let enable = params[0] != 0;
        if self.desynced {
            self.in_flight = true;
            return SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: None,
            };
        }
        let prev = self.refcnt;
        let next = if enable {
            match prev.checked_add(1) {
                Some(n) => n,
                None => return SetControlPlan::CompleteLocally(NV_ERR_INVALID_REQUEST),
            }
        } else if prev > 0 {
            prev - 1
        } else {
            return SetControlPlan::CompleteLocally(NV_ERR_INVALID_REQUEST);
        };
        self.refcnt = next;
        let was_active = prev != 0;
        let is_active = next != 0;
        if was_active == is_active {
            SetControlPlan::CompleteLocally(NvStatus::OK)
        } else {
            self.in_flight = true;
            SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: Some(prev),
            }
        }
    }

    /// Reconciles `DeviceCudaLimit` after a forwarded `0x0080_2009` RPC settles and clears
    /// `self.in_flight`.
    ///
    /// Must be called once for every [`SetControlPlan::Forward`] before another request on the
    /// same `Device` is planned.
    ///
    /// - On `Ok(NV_OK)`: keeps the updated refcount.
    /// - On ambiguous failure (`TransportFailure::Published` or `NV_ERR_TIMEOUT`): sets
    ///   `self.desynced = true` so teardown still sends `0x0080_2004`.
    /// - On pre-publish failure or explicit non-timeout RM error: rolls back `self.refcnt` to
    ///   `prev`.
    pub fn reconcile_set_control(
        &mut self,
        rollback: Option<u32>,
        result: Result<NvStatus, TransportFailure>,
    ) {
        self.in_flight = false;
        if result == Ok(NvStatus::OK) {
            return;
        }
        let Some(prev) = rollback else {
            return;
        };
        if is_ambiguous_rpc(result) {
            self.desynced = true;
        } else {
            self.refcnt = prev;
        }
    }
}

/// GPU-level queue of unsent `0x0080_2004` (`INTERNAL_PERF_CUDA_LIMIT_DISABLE`) obligations
/// carried over from retired `Device` (`0x0080`) objects whose teardown RPC could not complete
/// immediately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingCudaLimitDisables {
    pending: u32,
}

impl PendingCudaLimitDisables {
    pub const fn new() -> Self {
        Self { pending: 0 }
    }

    #[inline]
    pub const fn count(&self) -> u32 {
        self.pending
    }

    /// Clears all queued disable obligations (used when a live caller already owns the
    /// shared firmware limit or when a session is reset on stop).
    #[inline]
    pub fn clear(&mut self) {
        self.pending = 0;
    }

    /// Pops one queued disable obligation so the caller can release short-held state locks
    /// before issuing the `0x0080_2004` GSP-RM RPC at `PASSIVE_LEVEL`, then finalize with
    /// [`Self::settle_popped`].
    #[inline]
    pub fn try_pop(&mut self) -> bool {
        if self.pending == 0 {
            return false;
        }
        self.pending -= 1;
        true
    }

    /// Reconciles one obligation previously popped via [`Self::try_pop`] after the
    /// `0x0080_2004` RPC settles.
    #[inline]
    pub fn settle_popped(&mut self, result: Result<NvStatus, TransportFailure>) {
        match classify_disable_reply(result) {
            CudaLimitDisableOutcome::Confirmed => {
                if matches!(
                    result,
                    Ok(st) if st == NV_ERR_INVALID_REQUEST || st == NV_ERR_INVALID_STATE
                ) {
                    self.pending = 0;
                }
            }
            CudaLimitDisableOutcome::Ambiguous => {}
            CudaLimitDisableOutcome::Retryable => {
                self.pending = self.pending.saturating_add(1);
            }
        }
    }

    /// Transfers one disable obligation from `device` if `device.needs_disable()`, clearing
    /// `device` immediately so a retried free never double-counts the same device.
    #[inline]
    pub fn stash_from_device(&mut self, device: &mut DeviceCudaLimit) {
        if device.needs_disable() {
            self.pending = self.pending.saturating_add(1);
            device.clear();
        }
    }

    /// Drains queued disable obligations by issuing `0x0080_2004` on `(internal_client,
    /// internal_device)`.
    ///
    /// - `Confirmed` with `NV_OK`: decrements `pending` by 1 and continues.
    /// - `Confirmed` with `NV_ERR_INVALID_REQUEST` or `NV_ERR_INVALID_STATE`: firmware reports
    ///   no active CUDA limit remains, so clears all remaining `pending` obligations and stops.
    /// - `Ambiguous`: consumes 1 obligation and stops (never replays an already-published RPC).
    /// - `Retryable`: retains `pending` and stops for a later retry.
    pub fn drain(
        &mut self,
        internal_client: u32,
        internal_device: u32,
        mut send_disable: impl FnMut(u32, u32) -> Result<NvStatus, TransportFailure>,
    ) {
        if internal_client == 0 || internal_device == 0 {
            return;
        }
        while self.pending > 0 {
            let r = send_disable(internal_client, internal_device);
            match classify_disable_reply(r) {
                CudaLimitDisableOutcome::Confirmed => {
                    if matches!(r, Ok(st) if st == NV_ERR_INVALID_REQUEST || st == NV_ERR_INVALID_STATE)
                    {
                        self.pending = 0;
                        break;
                    }
                    self.pending -= 1;
                }
                CudaLimitDisableOutcome::Ambiguous => {
                    self.pending -= 1;
                    break;
                }
                CudaLimitDisableOutcome::Retryable => {
                    break;
                }
            }
        }
    }

    /// Teardown helper for a live `Device` (`0x0080`): sends `0x0080_2004` for `device` first if
    /// needed, then drains any previously stashed obligations. Never aborts teardown on error.
    pub fn teardown_device(
        &mut self,
        device: &mut DeviceCudaLimit,
        internal_client: u32,
        internal_device: u32,
        mut send_disable: impl FnMut(u32, u32) -> Result<NvStatus, TransportFailure>,
    ) {
        if internal_client == 0 || internal_device == 0 {
            return;
        }
        if device.needs_disable() {
            let r = send_disable(internal_client, internal_device);
            match classify_disable_reply(r) {
                CudaLimitDisableOutcome::Confirmed => {
                    device.clear();
                    if matches!(r, Ok(st) if st == NV_ERR_INVALID_REQUEST || st == NV_ERR_INVALID_STATE)
                    {
                        self.pending = 0;
                        return;
                    }
                }
                CudaLimitDisableOutcome::Ambiguous => {
                    device.clear();
                    return;
                }
                CudaLimitDisableOutcome::Retryable => {
                    return;
                }
            }
        }
        self.drain(internal_client, internal_device, send_disable);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn refcount_skips_nested_transitions_and_translates_0_to_1_and_1_to_0() {
        let mut dev = DeviceCudaLimit::default();
        assert!(!dev.needs_disable());

        // Bad length and underflow at 0 fail locally without forwarding.
        assert_eq!(
            dev.plan_set_control(&[], false),
            SetControlPlan::CompleteLocally(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(
            dev.plan_set_control(&[0], false),
            SetControlPlan::CompleteLocally(NV_ERR_INVALID_REQUEST)
        );
        assert_eq!(dev.refcnt, 0);

        // 0 -> 1 forwards 0x0080_2009 with rollback = Some(0).
        assert_eq!(
            dev.plan_set_control(&[1], false),
            SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: Some(0),
            }
        );
        assert_eq!(dev.refcnt, 1);
        // Header-only NV_OK (copied = false) is accepted as NV_OK.
        let settled = accept_set_control_reply(Ok((NvStatus::OK, false)));
        assert_eq!(settled, Ok(NvStatus::OK));
        dev.reconcile_set_control(Some(0), settled);
        assert_eq!(dev.refcnt, 1);
        assert!(!dev.desynced);

        // 1 -> 2 and 2 -> 1 complete locally with NV_OK (no RPC).
        assert_eq!(
            dev.plan_set_control(&[1], false),
            SetControlPlan::CompleteLocally(NvStatus::OK)
        );
        assert_eq!(dev.refcnt, 2);
        assert_eq!(
            dev.plan_set_control(&[0], false),
            SetControlPlan::CompleteLocally(NvStatus::OK)
        );
        assert_eq!(dev.refcnt, 1);

        // 1 -> 0 forwards 0x0080_2009 with rollback = Some(1).
        assert_eq!(
            dev.plan_set_control(&[0], false),
            SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: Some(1),
            }
        );
        assert_eq!(dev.refcnt, 0);
        dev.reconcile_set_control(Some(1), Ok(NvStatus::OK));
        assert!(!dev.needs_disable());
    }

    #[test]
    fn rollback_on_explicit_error_and_desync_on_ambiguous_rpc() {
        let mut dev = DeviceCudaLimit::default();

        // Pre-publish failure or NOT_SUPPORTED rolls back refcnt cleanly.
        let plan = dev.plan_set_control(&[1], false);
        let SetControlPlan::Forward { rollback, .. } = plan else {
            panic!("expected Forward");
        };
        dev.reconcile_set_control(rollback, Ok(NvStatus::NOT_SUPPORTED));
        assert_eq!(dev.refcnt, 0);
        assert!(!dev.desynced);

        let plan = dev.plan_set_control(&[1], false);
        let SetControlPlan::Forward { rollback, .. } = plan else {
            panic!("expected Forward");
        };
        dev.reconcile_set_control(
            rollback,
            Err(TransportFailure::NotPublished(NvStatus::INVALID_DATA)),
        );
        assert_eq!(dev.refcnt, 0);
        assert!(!dev.desynced);

        // Post-publish timeout marks device desynced so teardown still sends 0x0080_2004.
        let plan = dev.plan_set_control(&[1], false);
        let SetControlPlan::Forward { rollback, .. } = plan else {
            panic!("expected Forward");
        };
        dev.reconcile_set_control(rollback, Ok(NvStatus::TIMEOUT));
        assert!(dev.desynced);
        assert!(dev.needs_disable());

        // While desynced, follow-up controls forward directly without local refcount skipping.
        assert_eq!(
            dev.plan_set_control(&[0], false),
            SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: None,
            }
        );
    }

    #[test]
    fn disable_cuda_p2_unlock_completes_locally_without_mutating_state() {
        let mut dev = DeviceCudaLimit::default();
        assert_eq!(
            dev.plan_set_control(&[1], true),
            SetControlPlan::CompleteLocally(NvStatus::OK)
        );
        assert_eq!(dev.refcnt, 0);
        assert!(!dev.needs_disable());
    }

    #[test]
    fn overlapping_plan_while_in_flight_is_rejected_without_corrupting_refcnt() {
        let mut dev = DeviceCudaLimit::default();
        let plan = dev.plan_set_control(&[1], false);
        let SetControlPlan::Forward { rollback, .. } = plan else {
            panic!("expected Forward");
        };
        assert!(dev.in_flight);
        assert_eq!(dev.refcnt, 1);

        // Second enable before reconcile must be rejected with NV_ERR_BUSY_RETRY and not bump refcnt.
        assert_eq!(
            dev.plan_set_control(&[1], false),
            SetControlPlan::CompleteLocally(NV_ERR_BUSY_RETRY)
        );
        assert_eq!(dev.refcnt, 1);

        // Pre-publish failure rolls back cleanly to 0 and releases the in_flight guard.
        dev.reconcile_set_control(
            rollback,
            Err(TransportFailure::NotPublished(NvStatus::INVALID_DATA)),
        );
        assert!(!dev.in_flight);
        assert_eq!(dev.refcnt, 0);
        assert_eq!(
            dev.plan_set_control(&[1], false),
            SetControlPlan::Forward {
                wire_cmd: CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
                rollback: Some(0),
            }
        );
    }

    #[test]
    fn teardown_stashes_and_drains_disable_obligations_idempotently() {
        let mut pending = PendingCudaLimitDisables::new();
        let mut d1 = DeviceCudaLimit {
            refcnt: 3, // nested refcnt -> still only 1 firmware decrement
            desynced: false,
            in_flight: false,
        };
        let mut d2 = DeviceCudaLimit {
            refcnt: 0,
            desynced: true,
            in_flight: false,
        };
        let mut idle = DeviceCudaLimit::default();

        // Retryable failure preserves device obligation; then stash transfers it once.
        let mut calls = Vec::new();
        pending.teardown_device(&mut d1, 0xc1d0_0001, 0x0080_0001, |c, d| {
            calls.push((c, d));
            Ok(NV_ERR_BUSY_RETRY)
        });
        assert_eq!(calls.len(), 1);
        assert!(d1.needs_disable());

        pending.stash_from_device(&mut d1);
        pending.stash_from_device(&mut d1); // idempotent after clear
        pending.stash_from_device(&mut d2);
        pending.stash_from_device(&mut idle);
        assert_eq!(pending.count(), 2);
        assert!(!d1.needs_disable());
        assert!(!d2.needs_disable());

        // Ambiguous reply consumes 1 obligation and stops so we never double-decrement.
        let mut count = 0u32;
        pending.drain(0xc1d0_0001, 0x0080_0001, |_, _| {
            count += 1;
            Err(TransportFailure::Published(NvStatus::TIMEOUT))
        });
        assert_eq!(count, 1);
        assert_eq!(pending.count(), 1);

        // INVALID_STATE from firmware clears all remaining obligations cleanly.
        let mut d3 = DeviceCudaLimit {
            refcnt: 1,
            desynced: false,
            in_flight: false,
        };
        pending.stash_from_device(&mut d3);
        assert_eq!(pending.count(), 2);
        let mut invalid_state_calls = 0u32;
        pending.drain(0xc1d0_0001, 0x0080_0001, |_, _| {
            invalid_state_calls += 1;
            Ok(NV_ERR_INVALID_STATE)
        });
        assert_eq!(invalid_state_calls, 1);
        assert_eq!(pending.count(), 0);

        // Zero internal handles never invoke callback or drop obligations.
        let mut d4 = DeviceCudaLimit {
            refcnt: 1,
            desynced: false,
            in_flight: false,
        };
        pending.stash_from_device(&mut d4);
        pending.drain(0, 0x0080_0001, |_, _| unreachable!());
        assert_eq!(pending.count(), 1);
    }
}
