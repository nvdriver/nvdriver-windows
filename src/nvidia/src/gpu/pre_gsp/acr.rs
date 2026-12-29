//! Pre-GSP Access Controlled Regions (`OBJACR`) WPR1 setup & HS Falcon bootstrap
//! (aligned with `nvdriver/src/nvidia/src/gpu/acr_load.rs`).
#![forbid(unsafe_code)]

use super::falcon::{FalconUnit, FALCON_MAILBOX0, FALCON_MAILBOX1, HS_HALT_TIMEOUT_US};
use crate::gpu::chip_arch::ArchFamily;
use crate::gpu::MmioAccess;
use nv_win_abi::NvStatus;

/// WPR region alignment (`128 KiB`, `OBJACR+120`).
pub const ACR_REGION_ALIGNMENT: u64 = 0x2_0000;
/// Falcon VA aperture (`class 0x90f1`, `_nv028420rm`).
pub const FALCON_VA_START: u64 = 0x1000;
pub const FALCON_VA_LIMIT: u64 = 0x2000_0fff;
/// `NV_PFB_PRI_MMU_WPR1_ADDR_LO` / `HI` (Volta/Pascal WPR1 lock registers).
pub const NV_PFB_PRI_MMU_WPR1_ADDR_LO: u32 = 0x001f_a820;
pub const NV_PFB_PRI_MMU_WPR1_ADDR_HI: u32 = 0x001f_a824;

/// Configuration for a Pre-GSP WPR1 ACR region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcrWprConfig {
    pub wpr_base: u64,
    pub wpr_size: u64,
    pub instance_block_phys: u64,
    pub hs_bootvec: u32,
}

/// Verified result of Pre-GSP ACR bootstrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcrBootstrapReceipt {
    pub host_falcon: &'static str,
    pub wpr_base: u64,
    pub wpr_end: u64,
    pub mailbox0: u32,
    pub ls_falcons_authorized: bool,
}

/// Selects the HS ACR host Falcon for each Pre-GSP architecture:
/// - Maxwell (`GM10x`/`GM20x`): `PMU`
/// - Pascal (`GP10x`) & Volta (`GV100`): `SEC2`
pub const fn select_acr_host_falcon(family: ArchFamily) -> Option<FalconUnit> {
    match family {
        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 => Some(FalconUnit::PMU),
        ArchFamily::Pascal | ArchFamily::Volta => Some(FalconUnit::SEC2),
        _ => None,
    }
}

/// Executes Pre-GSP WPR1 programming and HS ACR Falcon launch to authorize LS falcons
/// (`PMU`, `FECS`, `GPCCS`), waiting up to [`HS_HALT_TIMEOUT_US`] (4 s) via `now_us`/`pause`.
pub fn bootstrap_acr(
    mmio: &mut impl MmioAccess,
    family: ArchFamily,
    cfg: &AcrWprConfig,
    now_us: impl FnMut() -> u64,
    pause: impl FnMut(),
) -> Result<AcrBootstrapReceipt, NvStatus> {
    let host = select_acr_host_falcon(family).ok_or(NvStatus::NOT_SUPPORTED)?;
    if cfg.wpr_size < ACR_REGION_ALIGNMENT
        || (cfg.wpr_base & (ACR_REGION_ALIGNMENT - 1)) != 0
        || (cfg.wpr_size & (ACR_REGION_ALIGNMENT - 1)) != 0
    {
        return Err(NvStatus::INVALID_ARGUMENT);
    }

    let wpr_end = cfg.wpr_base.saturating_add(cfg.wpr_size);
    mmio.write32(NV_PFB_PRI_MMU_WPR1_ADDR_LO, (cfg.wpr_base >> 12) as u32);
    mmio.write32(NV_PFB_PRI_MMU_WPR1_ADDR_HI, (wpr_end >> 12) as u32);

    host.reset(mmio)?;
    host.bind_instance(mmio, cfg.instance_block_phys)?;
    mmio.write32(host.base + FALCON_MAILBOX0, 0);
    mmio.write32(host.base + FALCON_MAILBOX1, 0);

    let mb0 = host.start_timed(mmio, cfg.hs_bootvec, HS_HALT_TIMEOUT_US, now_us, pause)?;
    if mb0 != 0 {
        return Err(NvStatus(0xffff));
    }

    Ok(AcrBootstrapReceipt {
        host_falcon: host.name,
        wpr_base: cfg.wpr_base,
        wpr_end,
        mailbox0: mb0,
        ls_falcons_authorized: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::pre_gsp::falcon::{CPUCTL_HALTED, FALCON_CPUCTL, SEC2_BASE};
    use core::cell::Cell;

    struct DelayedAcrMmio {
        polls_until_halt: u32,
        polls: Cell<u32>,
        always_all_ones: bool,
    }

    impl MmioAccess for DelayedAcrMmio {
        fn read32(&self, offset: u32) -> u32 {
            if offset == SEC2_BASE + FALCON_CPUCTL {
                let n = self.polls.get();
                self.polls.set(n + 1);
                if self.always_all_ones || n == 0 {
                    return u32::MAX;
                }
                if n >= self.polls_until_halt {
                    return CPUCTL_HALTED;
                }
                return 0;
            }
            0
        }

        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    #[test]
    fn bootstrap_acr_waits_past_16_polls_up_to_4s_and_rejects_dead_bus() {
        let cfg = AcrWprConfig {
            wpr_base: 0x1_0000_0000,
            wpr_size: 0x0040_0000,
            instance_block_phys: 0x8000_0000,
            hs_bootvec: 0x100,
        };

        // Halts on poll #25 (2.5 s elapsed): succeeds under the 4 s HS halt budget.
        let mut mmio = DelayedAcrMmio {
            polls_until_halt: 25,
            polls: Cell::new(0),
            always_all_ones: false,
        };
        let clock = Cell::new(0u64);
        let pauses = Cell::new(0u32);
        let receipt = bootstrap_acr(
            &mut mmio,
            ArchFamily::Pascal,
            &cfg,
            || clock.get(),
            || {
                pauses.set(pauses.get() + 1);
                clock.set(clock.get() + 100_000);
            },
        )
        .expect("ACR should wait past 16 polls up to 4 s");
        assert_eq!(receipt.host_falcon, "SEC2");
        assert!(receipt.ls_falcons_authorized);
        assert_eq!(pauses.get(), 25);

        // Permanent 0xffff_ffff times out only after the full 4 s deadline.
        let mut dead = DelayedAcrMmio {
            polls_until_halt: u32::MAX,
            polls: Cell::new(0),
            always_all_ones: true,
        };
        let clock = Cell::new(0u64);
        let pauses = Cell::new(0u32);
        assert_eq!(
            bootstrap_acr(
                &mut dead,
                ArchFamily::Pascal,
                &cfg,
                || clock.get(),
                || {
                    pauses.set(pauses.get() + 1);
                    clock.set(clock.get() + 1_000_000);
                },
            ),
            Err(NvStatus::TIMEOUT)
        );
        assert_eq!(pauses.get(), 4);
    }
}
