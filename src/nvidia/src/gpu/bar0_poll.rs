//! Shared `no_std` BAR0/MMIO PRI-fault classification and bounded polling helpers.

use nv_win_abi::NvStatus;

const TIMEOUT: NvStatus = NvStatus::TIMEOUT;

/// Returns `true` for PCIe bus-loss (`0xffff_ffff`) or NVIDIA PRI error
/// (`0xbad0_0000..=0xbadf_ffff`) MMIO readbacks.
///
/// Matches the canonical PRI-fault mask used across `gpu::gr_golden` and
/// `gpu::hbm_clock`.
#[inline]
pub const fn is_pri_fault_word(v: u32) -> bool {
    v == u32::MAX || (v & 0xfff0_0000) == 0xbad0_0000
}

/// Polls a register through `read` until `ready(word)` returns `true`.
///
/// - Returns `Err(NvStatus::INVALID_ARGUMENT)` immediately when `max_iters == 0`
///   without calling `read`, `ready`, or `delay`.
/// - Evaluates `read()` before delaying on iteration `0`, so an already-ready
///   register incurs zero delay calls.
/// - Immediately propagates any `Err(status)` from `read()` (for example
///   `NV_ERR_GPU_IS_LOST`) without converting it into `NV_ERR_TIMEOUT` or issuing
///   a trailing delay. Callers that want to abort immediately on PRI-fault
///   readbacks can map [`is_pri_fault_word`] to `Err(...)` inside `read`.
/// - Calls `delay(delay_us)` only between failed attempts (`iter + 1 < max_iters`),
///   never after the final attempt.
/// - Returns `Err(crate::rmapi::status::TIMEOUT)` (`0x65`) on exhaustion.
pub fn poll_until_checked<R, P, D>(
    max_iters: u32,
    delay_us: u32,
    mut read: R,
    mut ready: P,
    mut delay: D,
) -> Result<u32, NvStatus>
where
    R: FnMut() -> Result<u32, NvStatus>,
    P: FnMut(u32) -> bool,
    D: FnMut(u32),
{
    if max_iters == 0 {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    for iter in 0..max_iters {
        let val = read()?;
        if ready(val) {
            return Ok(val);
        }
        if iter + 1 < max_iters {
            delay(delay_us);
        }
    }
    Err(TIMEOUT)
}

/// Declarative BAR0 MMIO operation emitted by pure pre-GSP / Kepler hardware sequences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmioOp {
    Write32 { reg: u32, val: u32 },
    Read32 { reg: u32 },
    Poll32 { reg: u32, mask: u32, expect: u32 },
}

/// Returns `true` when a BAR0 word is neither PCIe bus-loss (`0xffff_ffff`) nor an NVIDIA
/// PRI fault (`0xbad0_0000..=0xbadf_ffff`).
#[inline]
pub const fn readable_u32(value: u32) -> bool {
    !is_pri_fault_word(value)
}

/// Default bounded poll limit for [`exec_mmio_ops`].
pub const MMIO_POLL_ITERATIONS: u32 = 10_000;

/// Failure returned by [`exec_mmio_ops`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecError<E> {
    Register(E),
    BusLost,
    Timeout,
}

/// Executes a slice of [`MmioOp`] against a caller-owned register provider, returning the
/// last read value (if any). Polls decompose into plain [`MmioOp::Read32`] operations and
/// fail immediately on bus loss (`0xffff_ffff` or `0xbad*_****`) or poll exhaustion.
pub fn exec_mmio_ops<E: Copy>(
    mut apply: impl FnMut(MmioOp) -> Result<u32, E>,
    ops: &[MmioOp],
    mut delay_us: impl FnMut(),
) -> Result<u32, ExecError<E>> {
    let mut last_read = 0u32;
    for &op in ops {
        match op {
            MmioOp::Write32 { .. } => {
                apply(op).map_err(ExecError::Register)?;
            }
            MmioOp::Read32 { .. } => {
                last_read = apply(op).map_err(ExecError::Register)?;
            }
            MmioOp::Poll32 { reg, mask, expect } => {
                let mut matched = false;
                for _ in 0..MMIO_POLL_ITERATIONS {
                    let value = apply(MmioOp::Read32 { reg }).map_err(ExecError::Register)?;
                    if !readable_u32(value) {
                        return Err(ExecError::BusLost);
                    }
                    last_read = value;
                    if value & mask == expect {
                        matched = true;
                        break;
                    }
                    delay_us();
                }
                if !matched {
                    return Err(ExecError::Timeout);
                }
            }
        }
    }
    Ok(last_read)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpu::stage::GPU_IS_LOST;
    use crate::gpu::test_mmio::MockBar0;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn pri_fault_word_classifies_bus_loss_and_pri_error_family() {
        for fault in [
            u32::MAX,
            0xbad0_0000,
            0xbad0_ffff,
            0xbad1_2345,
            0xbadf_0000,
            0xbadf_1100,
            0xbadf_5040,
            0xbadf_ffff,
        ] {
            assert!(is_pri_fault_word(fault), "expected fault for {fault:#010x}");
        }

        for valid in [
            0x0000_0000,
            0x0000_0001,
            0xbacf_ffff,
            0xbae0_0000,
            0xdead_beef,
            0xffff_fffe,
        ] {
            assert!(
                !is_pri_fault_word(valid),
                "expected non-fault for {valid:#010x}"
            );
        }
    }

    #[test]
    fn poll_until_checked_rejects_zero_iterations_without_callbacks() {
        let mut reads = 0u32;
        let mut checks = 0u32;
        let mut delays = 0u32;
        let res = poll_until_checked(
            0,
            10,
            || {
                reads += 1;
                Ok(1)
            },
            |_| {
                checks += 1;
                true
            },
            |_| {
                delays += 1;
            },
        );
        assert_eq!(res, Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!((reads, checks, delays), (0, 0, 0));
    }

    #[test]
    fn poll_until_checked_immediate_ready_incurs_zero_delay() {
        for max_iters in [1u32, 5] {
            let mut reads = 0u32;
            let mut delays = Vec::new();
            let res = poll_until_checked(
                max_iters,
                25,
                || {
                    reads += 1;
                    Ok(0x8000_0001)
                },
                |v| (v & 1) != 0,
                |us| delays.push(us),
            );
            assert_eq!(res, Ok(0x8000_0001));
            assert_eq!(reads, 1);
            assert!(delays.is_empty());
        }
    }

    #[test]
    fn poll_until_checked_succeeds_on_last_iteration_without_trailing_delay() {
        const REG: u32 = 0x0010_0000;
        let mut bar0 = MockBar0::new();
        bar0.push_reads(REG, &[0x0, 0x0, 0x10]);

        let mut delays = Vec::new();
        let res = poll_until_checked(
            3,
            50,
            || bar0.rd32(REG),
            |v| (v & 0x10) != 0,
            |us| delays.push(us),
        );
        assert_eq!(res, Ok(0x10));
        assert_eq!(bar0.reads, vec![REG, REG, REG]);
        assert_eq!(delays, vec![50, 50]);
    }

    #[test]
    fn poll_until_checked_propagates_read_error_immediately_without_delay() {
        const REG: u32 = 0x0020_0004;

        // Error on iteration 0.
        let mut bar0 = MockBar0::new();
        bar0.fail_reads(REG, GPU_IS_LOST);
        let mut ready_calls = 0u32;
        let mut delays = Vec::new();
        let res = poll_until_checked(
            5,
            100,
            || bar0.rd32(REG),
            |_| {
                ready_calls += 1;
                true
            },
            |us| delays.push(us),
        );
        assert_eq!(res, Err(GPU_IS_LOST));
        assert_eq!(bar0.reads.len(), 1);
        assert_eq!(ready_calls, 0);
        assert!(delays.is_empty());

        // Error mid-poll after one non-ready read.
        let mut bar0 = MockBar0::new();
        bar0.push_read(REG, Ok(0))
            .push_read(REG, Err(GPU_IS_LOST))
            .push_read(REG, Ok(1));
        let mut delays = Vec::new();
        let res = poll_until_checked(5, 100, || bar0.rd32(REG), |v| v == 1, |us| delays.push(us));
        assert_eq!(res, Err(GPU_IS_LOST));
        assert_eq!(bar0.reads.len(), 2);
        assert_eq!(delays, vec![100]);
    }

    #[test]
    fn poll_until_checked_timeout_has_no_trailing_delay() {
        // Single iteration timeout -> 1 read, 0 delays.
        let mut reads = 0u32;
        let mut delays = Vec::new();
        let res = poll_until_checked(
            1,
            15,
            || {
                reads += 1;
                Ok(0)
            },
            |v| v != 0,
            |us| delays.push(us),
        );
        assert_eq!(res, Err(TIMEOUT));
        assert_eq!(reads, 1);
        assert!(delays.is_empty());

        // Multi-iteration timeout -> N reads, N - 1 delays.
        let mut bar0 = MockBar0::new();
        bar0.set(0x100, 0);
        let mut delays = Vec::new();
        let res = poll_until_checked(4, 20, || bar0.rd32(0x100), |v| v == 1, |us| delays.push(us));
        assert_eq!(res, Err(TIMEOUT));
        assert_eq!(bar0.reads.len(), 4);
        assert_eq!(delays, vec![20, 20, 20]);
    }

    #[test]
    fn poll_until_checked_pairs_with_is_pri_fault_word_to_abort_on_bus_fault() {
        const REG: u32 = 0x0000_0700;
        let mut bar0 = MockBar0::new();
        bar0.push_reads(REG, &[0x0, 0xbadf_5040, 0x1]);
        let mut delays = Vec::new();

        let res = poll_until_checked(
            5,
            10,
            || {
                let v = bar0.rd32(REG)?;
                if is_pri_fault_word(v) {
                    Err(GPU_IS_LOST)
                } else {
                    Ok(v)
                }
            },
            |v| v == 1,
            |us| delays.push(us),
        );
        assert_eq!(res, Err(GPU_IS_LOST));
        assert_eq!(bar0.reads.len(), 2);
        assert_eq!(delays, vec![10]);
    }
}
