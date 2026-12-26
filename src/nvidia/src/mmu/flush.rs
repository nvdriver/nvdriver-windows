//! Pre-Hopper L2 sysmem eviction, FB flush bus-loss wait, and Turing TLB `SYS_MEMBAR` helpers.
//!
//! Ported from `nvdriver/nvdriver` `1980a846` (`#231`, `#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::chip_arch::ArchFamily;

/// `NV_UFLUSH_FB_FLUSH`: writing 1 starts an FB flush, busy while bits `1:0` are set.
pub const UFLUSH_FB_FLUSH: u32 = 0x0007_0000;
/// `NV_UFLUSH_L2_FLUSH_DIRTY`: writing 1 flushes dirty L2 lines before sysmem eviction.
pub const L2_FLUSH_DIRTY: u32 = 0x0007_0010;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB` / `_INVALIDATE` (Turing..Blackwell VF PRI).
pub const VF_MMU_INVALIDATE_PDB: u32 = 0x00b8_30a0;
pub const VF_MMU_INVALIDATE: u32 = 0x00b8_30b0;
/// `NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE` (pre-Hopper Turing/Ampere/Ada).
pub const VF_L2_SYSMEM_INVALIDATE: u32 = 0x00b8_0f00;

const FB_FLUSH_BUSY: u32 = 0b11;
const FB_FLUSH_FAST_READS: u32 = 1000;
const FB_FLUSH_TIMEOUT_US: u64 = 100_000;

/// Turing/pre-Hopper MMU invalidate barrier bits: `SYS_MEMBAR` (bit 6) | `ACK_GLOBALLY` (bit 7).
pub const TLB_INVALIDATE_MEMBAR_WAR: u32 = (1 << 6) | (1 << 7);

/// Returns `true` when client TLB invalidations on `family` require `SYS_MEMBAR | ACK_GLOBALLY`
/// (`#231`: required on Turing `TU10x`/`TU11x`, no-op on Ampere/Ada 580).
pub const fn needs_turing_membar_war(family: ArchFamily) -> bool {
    matches!(family, ArchFamily::Turing)
}

/// Builds a `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` command word (`ALL_VA`, optional `ALL_PDB`,
/// and optional `SYS_MEMBAR | ACK_GLOBALLY` barrier bits).
pub const fn vf_tlb_invalidate_cmd(all_pdb: bool, membar_war: bool) -> u32 {
    let mut cmd = 0x8000_0001u32; // TRIGGER | ALL_VA
    if all_pdb {
        cmd |= 1 << 1; // ALL_PDB
    }
    if membar_war {
        cmd |= TLB_INVALIDATE_MEMBAR_WAR;
    }
    cmd
}

/// Pre-Hopper (Turing/Ampere/Ada) L2 sysmem eviction sequence: flushes dirty L2 lines
/// (`0x7_0010`) then invalidates L2 sysmem lines (`0xb8_0f00`), matching stock
/// `kern_mem_sys_gm107.c:117-128` and `kern_mem_sys_gm200.c:91-110`.
///
/// Stops immediately if either register reads `u32::MAX` (GPU lost off the PCIe bus).
/// Returns the first register that failed to complete, or `None` when both succeeded.
pub fn pre_hopper_evict_sysmem(
    mut read: impl FnMut(u32) -> u32,
    mut write: impl FnMut(u32, u32),
    mut expired: impl FnMut() -> bool,
) -> Option<u32> {
    const PENDING_OR_OUTSTANDING: u32 = 0b11;
    let mut stuck = None;
    for reg in [L2_FLUSH_DIRTY, VF_L2_SYSMEM_INVALIDATE] {
        write(reg, 1);
        let mut timed_out = false;
        loop {
            match read(reg) {
                u32::MAX => return stuck.or(Some(reg)),
                v if (v & PENDING_OR_OUTSTANDING) == 0 => break,
                _ if timed_out => {
                    stuck = stuck.or(Some(reg));
                    break;
                }
                _ => {
                    timed_out = expired();
                    core::hint::spin_loop();
                }
            }
        }
    }
    stuck
}

/// Waits for an FB flush started by writing `1` to [`UFLUSH_FB_FLUSH`]: up to
/// [`FB_FLUSH_FAST_READS`] fast polls without consulting the clock, then up to
/// [`FB_FLUSH_TIMEOUT_US`] microseconds with `pause` between polls.
///
/// Returns `false` immediately when the register reads `u32::MAX` (GPU off the PCIe bus,
/// matching stock `kern_mem_sys_gm107.c:130-137`) or when the timeout expires while still busy.
pub fn fb_flush_wait(
    mut read: impl FnMut() -> u32,
    mut now_ns: impl FnMut() -> u64,
    mut pause: impl FnMut(),
) -> bool {
    let mut settled = || match read() {
        u32::MAX => Some(false),
        v if (v & FB_FLUSH_BUSY) == 0 => Some(true),
        _ => None,
    };
    for _ in 0..FB_FLUSH_FAST_READS {
        if let Some(done) = settled() {
            return done;
        }
    }
    let end = now_ns().saturating_add(FB_FLUSH_TIMEOUT_US * 1000);
    loop {
        if let Some(done) = settled() {
            return done;
        }
        if now_ns() > end {
            return settled() == Some(true);
        }
        pause();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;

    fn run_fb_flush_wait(busy_reads: u64, busy_val: u32) -> (bool, u64, u64) {
        let mut reads = 0u64;
        let mut pauses = 0u64;
        let clock = Cell::new(0u64);
        let ok = fb_flush_wait(
            || {
                reads += 1;
                if reads <= busy_reads {
                    busy_val
                } else {
                    0
                }
            },
            || clock.get(),
            || {
                pauses += 1;
                assert!(pauses <= 200, "fb_flush_wait exceeded bounded pause count");
                clock.set(clock.get() + 1_000_000);
            },
        );
        (ok, reads, pauses)
    }

    #[test]
    fn fb_flush_wait_completes_fast_timed_times_out_and_stops_on_bus_loss() {
        // Fast-path completion before consulting the clock.
        assert_eq!(run_fb_flush_wait(2, 0b10), (true, 3, 0));

        // Timed completion after exceeding FB_FLUSH_FAST_READS (reaches pause()).
        let fast = u64::from(FB_FLUSH_FAST_READS);
        assert_eq!(run_fb_flush_wait(fast + 5, 0b01), (true, fast + 6, 5));

        // Still busy past the 100 ms timeout returns false (101 pauses at 1 ms/pause,
        // plus one final post-expiry read).
        let (ok, reads, pauses) = run_fb_flush_wait(u64::MAX, 0b01);
        assert!(!ok);
        assert_eq!(pauses, 101);
        assert_eq!(reads, fast + 101 + 2);

        // Late completion on the final read right after the deadline returns true.
        assert_eq!(
            run_fb_flush_wait(fast + 101 + 1, 0b01),
            (true, fast + 101 + 2, 101)
        );

        // Immediate bus loss on first read.
        assert_eq!(run_fb_flush_wait(u64::MAX, u32::MAX), (false, 1, 0));

        // Bus lost after transitioning into the timed wait loop.
        let mut reads = 0u32;
        assert!(!fb_flush_wait(
            || {
                reads += 1;
                if reads <= FB_FLUSH_FAST_READS {
                    1
                } else {
                    u32::MAX
                }
            },
            || 0,
            || panic!("paused after bus loss"),
        ));
        assert_eq!(reads, FB_FLUSH_FAST_READS + 1);
    }

    #[test]
    fn pre_hopper_evict_sysmem_order_timeout_and_bus_loss() {
        let log = RefCell::new(Vec::new());
        let mut reads = [1u32, 2, 0, 0].into_iter();
        let r = pre_hopper_evict_sysmem(
            |reg| {
                log.borrow_mut().push((reg, 0));
                reads.next().unwrap()
            },
            |reg, v| log.borrow_mut().push((reg, v)),
            || false,
        );
        assert_eq!(r, None);
        assert_eq!(
            *log.borrow(),
            [
                (L2_FLUSH_DIRTY, 1),
                (L2_FLUSH_DIRTY, 0),
                (L2_FLUSH_DIRTY, 0),
                (L2_FLUSH_DIRTY, 0),
                (VF_L2_SYSMEM_INVALIDATE, 1),
                (VF_L2_SYSMEM_INVALIDATE, 0),
            ]
        );

        // A timed-out dirty flush still writes and polls the sysmem invalidate register.
        let writes = RefCell::new(Vec::new());
        assert_eq!(
            pre_hopper_evict_sysmem(|_| 1, |reg, _| writes.borrow_mut().push(reg), || true),
            Some(L2_FLUSH_DIRTY)
        );
        assert_eq!(*writes.borrow(), [L2_FLUSH_DIRTY, VF_L2_SYSMEM_INVALIDATE]);

        // Even when the shared budget expired on the first register, the second still gets one
        // fresh read after expiry is observed.
        let mut reads = [0u32, 1, 0].into_iter();
        assert_eq!(
            pre_hopper_evict_sysmem(|_| reads.next().unwrap(), |_, _| {}, || true),
            None
        );

        // Bus loss (`u32::MAX`) returns immediately without consulting `expired()`.
        assert_eq!(
            pre_hopper_evict_sysmem(|_| u32::MAX, |_, _| {}, || panic!("polled after bus loss")),
            Some(L2_FLUSH_DIRTY)
        );
    }

    #[test]
    fn turing_tlb_invalidate_membar_war_encoding() {
        assert!(needs_turing_membar_war(ArchFamily::Turing));
        assert!(!needs_turing_membar_war(ArchFamily::Ampere));
        assert!(!needs_turing_membar_war(ArchFamily::Blackwell2));

        assert_eq!(vf_tlb_invalidate_cmd(true, false), 0x8000_0003);
        assert_eq!(vf_tlb_invalidate_cmd(true, true), 0x8000_00c3);
        assert_eq!(vf_tlb_invalidate_cmd(false, false), 0x8000_0001);
        assert_eq!(vf_tlb_invalidate_cmd(false, true), 0x8000_00c1);
    }
}
