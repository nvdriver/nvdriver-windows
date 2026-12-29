//! ECC Poison & Error Containment (`RmGlobalPoisonOverride`, Xid 94 / Xid 95).
//!
//! Implements Volta–Blackwell uncorrectable ECC poison containment:
//! - Contained poison (`Xid 94`): isolates only the offending channel/process consuming
//!   a poisoned cacheline (`FAULT_INFO_TYPE_POISONED` / `FB Poison`), leaving healthy
//!   channels on the GPU and NVLink peers running.
//! - Uncontained poison (`Xid 95`): marks GPU reset required when poison crosses into
//!   global firmware (`Poison error in GSP.`) or uncontained NVLink TLC egress/ingress
//!   (`NVLTLC RX poison` / `NVLTLC TX poison detect`).

/// Source of a detected hardware ECC poison event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoisonSource {
    FbDram,
    L2Cache,
    SmRegisterFile,
    NvlinkTlcRx,
    NvlinkTlcTx,
    GspFirmware,
}

/// Containment action decided for a poison event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainmentVerdict {
    /// Contained (Xid 94): surgically terminate only `chid` and retire `phys_page`.
    ContainedXid94 { chid: u32, phys_page: u64 },
    /// Uncontained (Xid 95): poison escaped channel boundary; GPU drain-and-reset required.
    UncontainedXid95 { reset_required: bool },
}

/// Per-GPU ECC poison containment state (`RmGlobalPoisonOverride`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EccPoisonController {
    pub poison_enabled: bool,
    pub contained_count: u32,
    pub uncontained_count: u32,
    pub gpu_reset_required: bool,
    pub retired_pages: [u64; 16],
    pub retired_count: usize,
}

impl Default for EccPoisonController {
    fn default() -> Self {
        Self::new(true)
    }
}

impl EccPoisonController {
    pub const fn new(poison_enabled: bool) -> Self {
        Self {
            poison_enabled,
            contained_count: 0,
            uncontained_count: 0,
            gpu_reset_required: false,
            retired_pages: [0; 16],
            retired_count: 0,
        }
    }

    /// Evaluates a hardware ECC poison event and returns the containment verdict.
    pub fn handle_poison_event(
        &mut self,
        source: PoisonSource,
        chid: Option<u32>,
        phys_addr: u64,
    ) -> ContainmentVerdict {
        let page = phys_addr & !0xfff;
        if page != 0 && self.retired_count < self.retired_pages.len() {
            let already = self.retired_pages[..self.retired_count].contains(&page);
            if !already {
                self.retired_pages[self.retired_count] = page;
                self.retired_count += 1;
            }
        }

        let is_contained = self.poison_enabled
            && chid.is_some()
            && matches!(
                source,
                PoisonSource::FbDram | PoisonSource::L2Cache | PoisonSource::SmRegisterFile
            );

        if is_contained {
            self.contained_count = self.contained_count.saturating_add(1);
            ContainmentVerdict::ContainedXid94 {
                chid: chid.unwrap_or(0),
                phys_page: page,
            }
        } else {
            self.uncontained_count = self.uncontained_count.saturating_add(1);
            self.gpu_reset_required = true;
            ContainmentVerdict::UncontainedXid95 {
                reset_required: true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_contained_xid94_from_uncontained_xid95() {
        let mut ctrl = EccPoisonController::new(true);
        assert_eq!(
            ctrl.handle_poison_event(PoisonSource::FbDram, Some(12), 0x1_2345_6789),
            ContainmentVerdict::ContainedXid94 {
                chid: 12,
                phys_page: 0x1_2345_6000
            }
        );
        assert!(!ctrl.gpu_reset_required);
        assert_eq!(ctrl.retired_count, 1);

        assert_eq!(
            ctrl.handle_poison_event(PoisonSource::NvlinkTlcRx, Some(12), 0),
            ContainmentVerdict::UncontainedXid95 {
                reset_required: true
            }
        );
        assert!(ctrl.gpu_reset_required);
        assert_eq!(ctrl.uncontained_count, 1);
    }
}
