//! Pre-GSP Falcon engine register primitives (SEC2, PMU, FECS, GPCCS).
//! Aligned with `nvdriver/src/nvidia/src/gpu/{falcon_boot.rs,acr_load.rs}`.
#![forbid(unsafe_code)]

use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

pub const SEC2_BASE: u32 = 0x0008_7000;
pub const PMU_BASE: u32 = 0x0010_a000;
pub const FECS_BASE: u32 = 0x0040_9000;
pub const GPCCS_BASE: u32 = 0x0041_a000;

pub const FALCON_IRQSCLR: u32 = 0x0004;
pub const FALCON_IRQSTAT: u32 = 0x0008;
pub const FALCON_MAILBOX0: u32 = 0x0040;
pub const FALCON_MAILBOX1: u32 = 0x0044;
pub const FALCON_INSTANCE: u32 = 0x0054;
pub const FALCON_CTXACK: u32 = 0x0058;
pub const FALCON_CPUCTL: u32 = 0x0100;
pub const FALCON_BOOTVEC: u32 = 0x0104;
pub const FALCON_HWCFG: u32 = 0x0108;
pub const FALCON_DMACTL: u32 = 0x010c;
pub const FALCON_ENGINE_RESET: u32 = 0x03c0;

pub const CPUCTL_STARTCPU: u32 = 1 << 1;
pub const CPUCTL_HALTED: u32 = 1 << 4;

/// Bare-metal default GPU timeout (`GPU_TIMEOUT_DEFAULT`, 4 s in `osGetTimeoutParams`).
pub const GPU_TIMEOUT_US: u64 = 4_000_000;
/// Stock heavy-secure Falcon (Booter / FWSEC) halt wait (`kgspExecuteHsFalcon_GA102` ->
/// `kflcnWaitForHalt` with timeout 0 -> `GPU_TIMEOUT_DEFAULT` = 4 s; ports `nvdriver/nvdriver`
/// `b8c5f488`, issue `#265`).
pub const HS_HALT_TIMEOUT_US: u64 = GPU_TIMEOUT_US;

/// Returns `true` only when `cpuctl` reports `CPUCTL.HALTED` on a live BAR0 bus.
/// An all-ones read (`0xffff_ffff`) indicates a BAR0 fault or GPU off the bus and must never
/// be mistaken for a halted falcon.
#[inline]
pub const fn is_halted_cpuctl(cpuctl: u32) -> bool {
    cpuctl != u32::MAX && (cpuctl & CPUCTL_HALTED) != 0
}

/// A single Pre-GSP Falcon microcontroller aperture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FalconUnit {
    pub name: &'static str,
    pub base: u32,
}

impl FalconUnit {
    pub const SEC2: Self = Self {
        name: "SEC2",
        base: SEC2_BASE,
    };
    pub const PMU: Self = Self {
        name: "PMU",
        base: PMU_BASE,
    };
    pub const FECS: Self = Self {
        name: "FECS",
        base: FECS_BASE,
    };
    pub const GPCCS: Self = Self {
        name: "GPCCS",
        base: GPCCS_BASE,
    };

    /// Resets the Falcon engine and clears pending interrupts (`IRQSCLR = 0xffff_ffff`).
    pub fn reset(self, mmio: &mut impl MmioAccess) -> Result<(), NvStatus> {
        mmio.write32(self.base + FALCON_ENGINE_RESET, 1);
        mmio.write32(self.base + FALCON_ENGINE_RESET, 0);
        mmio.write32(self.base + FALCON_IRQSCLR, 0xffff_ffff);
        Ok(())
    }

    /// Binds a 4 KiB-aligned instance block (`phys_addr >> 12`) to the Falcon's DMA engine.
    pub fn bind_instance(self, mmio: &mut impl MmioAccess, inst_phys: u64) -> Result<(), NvStatus> {
        let inst_val = ((inst_phys >> 12) as u32) | (1 << 30);
        mmio.write32(self.base + FALCON_INSTANCE, inst_val);
        mmio.write32(self.base + FALCON_CTXACK, 1);
        Ok(())
    }

    /// Polls `CPUCTL.HALTED` up to `timeout_us` (using [`HS_HALT_TIMEOUT_US`] for heavy-secure
    /// Booter/FWSEC runs), rejecting all-ones `0xffff_ffff` reads and returning `MAILBOX0` once
    /// halted or `Err(NvStatus::TIMEOUT)` on deadline expiry.
    pub fn wait_for_halt_timed(
        self,
        mmio: &impl MmioAccess,
        timeout_us: u64,
        mut now_us: impl FnMut() -> u64,
        mut pause: impl FnMut(),
    ) -> Result<u32, NvStatus> {
        let start = now_us();
        loop {
            let ctl = mmio.read32(self.base + FALCON_CPUCTL);
            if is_halted_cpuctl(ctl) {
                return Ok(mmio.read32(self.base + FALCON_MAILBOX0));
            }
            if now_us().saturating_sub(start) >= timeout_us {
                return Err(NvStatus::TIMEOUT);
            }
            pause();
        }
    }

    /// Programs `BOOTVEC` and starts CPU execution (`CPUCTL = STARTCPU`), then polls for halt or
    /// returns immediately if `wait_halt == false`.
    pub fn start(
        self,
        mmio: &mut impl MmioAccess,
        bootvec: u32,
        wait_halt: bool,
        max_polls: u32,
    ) -> Result<u32, NvStatus> {
        mmio.write32(self.base + FALCON_BOOTVEC, bootvec);
        mmio.write32(self.base + FALCON_DMACTL, 0);
        mmio.write32(self.base + FALCON_CPUCTL, CPUCTL_STARTCPU);
        if !wait_halt {
            return Ok(mmio.read32(self.base + FALCON_MAILBOX0));
        }
        for _ in 0..max_polls.max(1) {
            let ctl = mmio.read32(self.base + FALCON_CPUCTL);
            if is_halted_cpuctl(ctl) {
                return Ok(mmio.read32(self.base + FALCON_MAILBOX0));
            }
        }
        Err(NvStatus::TIMEOUT)
    }

    /// Programs `BOOTVEC`, starts CPU execution, and waits up to `timeout_us` for `CPUCTL.HALTED`.
    pub fn start_timed(
        self,
        mmio: &mut impl MmioAccess,
        bootvec: u32,
        timeout_us: u64,
        now_us: impl FnMut() -> u64,
        pause: impl FnMut(),
    ) -> Result<u32, NvStatus> {
        mmio.write32(self.base + FALCON_BOOTVEC, bootvec);
        mmio.write32(self.base + FALCON_DMACTL, 0);
        mmio.write32(self.base + FALCON_CPUCTL, CPUCTL_STARTCPU);
        self.wait_for_halt_timed(mmio, timeout_us, now_us, pause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct DeadBusMmio;
    impl MmioAccess for DeadBusMmio {
        fn read32(&self, _offset: u32) -> u32 {
            u32::MAX
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    struct SequencedMmio<'a> {
        cpuctl_seq: &'a [u32],
        idx: Cell<usize>,
        mailbox0: u32,
    }

    impl MmioAccess for SequencedMmio<'_> {
        fn read32(&self, offset: u32) -> u32 {
            if offset == SEC2_BASE + FALCON_MAILBOX0 {
                return self.mailbox0;
            }
            let i = self.idx.get();
            let v = self.cpuctl_seq[i.min(self.cpuctl_seq.len() - 1)];
            self.idx.set(i + 1);
            v
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn start_does_not_treat_all_ones_cpuctl_as_halted() {
        assert_eq!(HS_HALT_TIMEOUT_US, 4_000_000);
        assert!(!is_halted_cpuctl(u32::MAX));
        assert!(!is_halted_cpuctl(0));
        assert!(is_halted_cpuctl(CPUCTL_HALTED));

        let mut mmio = DeadBusMmio;
        assert_eq!(
            FalconUnit::SEC2.start(&mut mmio, 0, true, 4),
            Err(NvStatus::TIMEOUT)
        );
    }

    #[test]
    fn wait_for_halt_timed_retries_past_all_ones_and_honors_4s_deadline() {
        // Transient 0xffff_ffff and running reads must keep polling until genuine HALTED.
        let mut mmio = SequencedMmio {
            cpuctl_seq: &[u32::MAX, 0, CPUCTL_HALTED],
            idx: Cell::new(0),
            mailbox0: 0x0000_cafe,
        };
        let clock = Cell::new(0u64);
        let pauses = Cell::new(0u32);
        let mb = FalconUnit::SEC2
            .start_timed(
                &mut mmio,
                0x1000,
                HS_HALT_TIMEOUT_US,
                || clock.get(),
                || {
                    pauses.set(pauses.get() + 1);
                    clock.set(clock.get() + 1_000_000);
                },
            )
            .expect("halted on third sample after 2 s");
        assert_eq!(mb, 0x0000_cafe);
        assert_eq!(pauses.get(), 2);

        // Permanent 0xffff_ffff times out only after the full 4 s deadline.
        let dead = DeadBusMmio;
        let clock = Cell::new(0u64);
        let pauses = Cell::new(0u32);
        let res = FalconUnit::SEC2.wait_for_halt_timed(
            &dead,
            HS_HALT_TIMEOUT_US,
            || clock.get(),
            || {
                pauses.set(pauses.get() + 1);
                clock.set(clock.get() + 1_000_000);
            },
        );
        assert_eq!(res, Err(NvStatus::TIMEOUT));
        assert_eq!(pauses.get(), 4);
    }
}
