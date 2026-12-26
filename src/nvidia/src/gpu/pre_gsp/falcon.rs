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
            if ctl != u32::MAX && (ctl & CPUCTL_HALTED) != 0 {
                return Ok(mmio.read32(self.base + FALCON_MAILBOX0));
            }
        }
        Err(NvStatus::TIMEOUT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DeadBusMmio;
    impl MmioAccess for DeadBusMmio {
        fn read32(&self, _offset: u32) -> u32 {
            u32::MAX
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn start_does_not_treat_all_ones_cpuctl_as_halted() {
        let mut mmio = DeadBusMmio;
        assert_eq!(
            FalconUnit::SEC2.start(&mut mmio, 0, true, 4),
            Err(NvStatus::TIMEOUT)
        );
    }
}
