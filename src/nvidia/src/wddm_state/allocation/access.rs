//! Ordinary allocation access decisions in 621.01. The selector,
//! access and publication phases operate on the same evolving state.
//! A failure retains prior mutations in the unpublished allocation.

use crate::segments::Selectors;
use nv_win_abi::NtStatus;

const PIN: u64 = 1 << 10;
const NO_HOST: u64 = 1 << 11;
const HISTORY: u64 = 1 << 59;
const LARGE_ALIGNMENT: u64 = 1 << 17;
const LOCAL_USAGE: u32 = 0x24_0000;
const EXISTING: u32 = 1 << 16;
const CACHED: u32 = 1 << 21;
const PHYSICAL: u32 = 1 << 22;
const NOTIFY: u32 = 1 << 23;
const CPU_VISIBLE: u32 = 1 << 26;

#[derive(Clone, Copy, Debug)]
pub struct Versions {
    pub major: u32,
    pub build: u32,
    /// Negotiated provider version at H+318, not the global model.
    pub provider: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub cap19: bool,
    pub cap78: bool,
}

/// Inputs to 1418d19f0, including results of the auxiliary record
/// lookup and the options provider. Boolean options use decimal offsets.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub option5: bool,
    pub option6: bool,
    pub option7: bool,
    pub option8: bool,
    pub option9: bool,
    pub has_adapter: bool,
    /// Non-null A.V1c8().
    pub has_controller: bool,
    /// B+50 -> +10 -> +198 bit 1. False on either missing link.
    pub resource_bit: bool,
    /// A matching, occupied entry in the eight-slot adapter table.
    pub listed: bool,
    /// Adapter byte +1224a.
    pub share_store: bool,
}

/// The two flag words and alignment at the DXGK_ALLOCATIONINFO boundary.
#[derive(Debug, PartialEq, Eq)]
pub struct Publication {
    pub flags: u32,
    pub flags2: u32,
    pub alignment: u32,
}

/// B+75..77, D8, E0, E8, EC and 20 respectively. These are separate
/// from the layout record and from the resolved segment masks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub selectors: Selectors,
    pub attributes: u64,
    pub secondary: u64,
    pub internal: u32,
    pub extension: u32,
    pub usage: u32,
}

impl State {
    /// 1418d12a0. This is the selector gate only. D10 is also checked
    /// independently on admission and again in the next phase.
    pub fn select(&mut self, versions: Versions, caps: Capabilities) -> Result<(), NtStatus> {
        let pin = self.attributes & PIN != 0;
        let aligned = self.secondary & LARGE_ALIGNMENT != 0;
        self.selectors.fold();
        if (pin || aligned) && !(pin && caps.cap19 || aligned && caps.cap78) {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        self.after_admission(pin || aligned, Some(versions))
    }

    /// 1418d1440..161b. A legacy caller without a provider can still
    /// restrict writes, remove local access and apply the usage override.
    pub(in crate::wddm_state) fn after_admission(
        &mut self,
        local: bool,
        versions: Option<Versions>,
    ) -> Result<(), NtStatus> {
        let s = &mut self.selectors;
        if local {
            s.read = 1;
            s.write = 1;
        }
        let primary = self.usage & 4 != 0;
        if self.internal & EXISTING != 0 {
            if versions.is_some_and(|v| v.major >= 10 && v.build >= 17069)
                && (s.read | s.write == 1 || self.attributes & 2 != 0 || primary)
            {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            s.read &= !1;
            s.write &= !1;
        }
        if primary
            && versions.is_some_and(|v| {
                v.provider < 0x3000
                    || self.internal & CPU_VISIBLE == 0 && self.attributes & NO_HOST != 0
            })
        {
            s.force(if self.usage & 0x0100_0010 == 0x0100_0010 {
                2
            } else {
                1
            });
        }
        if self.usage & LOCAL_USAGE != 0 {
            s.force(1);
        }
        Ok(())
    }

    // Independent of the resource and adapter options. This is also the
    // source of the four host access bits in the current miniport.
    pub(in crate::wddm_state) fn restrict_host(
        &mut self,
        cap19: Option<bool>,
        prebuilt: bool,
    ) -> Result<(), NtStatus> {
        let read = self.selectors.read;
        let primary = self.usage & 4 != 0;
        let local = self.usage & LOCAL_USAGE != 0;
        if self.attributes & HISTORY != 0 {
            self.internal |= CPU_VISIBLE;
        }
        if read & 0x40 != 0 {
            self.internal |= CACHED | CPU_VISIBLE;
            self.attributes = (self.attributes & !NO_HOST) | (u64::from(read & 1) << 11);
        }
        if primary {
            self.attributes &= !(1 << 35);
        }
        if !prebuilt && (primary || self.attributes & 2 != 0) {
            self.attributes |= 1 << 18;
        }
        if local {
            self.internal &= !CPU_VISIBLE;
            self.attributes |= NO_HOST;
        }
        if self.attributes & PIN != 0 {
            if cap19 == Some(false) {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            self.internal &= !(CPU_VISIBLE | CACHED);
            self.attributes |= NO_HOST;
        }
        if self.attributes & NO_HOST == 0 {
            self.internal |= CPU_VISIBLE;
        }
        Ok(())
    }

    pub(in crate::wddm_state) fn host_flags(&self) -> u32 {
        (self.internal >> 26 & 1)
            | (self.internal >> 19 & 4)
            | (self.internal >> 12 & 0x10)
            | (((self.attributes >> 59) as u32 & 1) << 14)
    }

    /// 1418d19f0, after selector processing and before the layout builder.
    /// The caller supplies the stored header (B+94) and B+1d0 predicate.
    pub fn restrict(
        &mut self,
        cap19: bool,
        provider: u32,
        header: u32,
        prebuilt: bool,
        options: Options,
    ) -> Result<(), NtStatus> {
        self.restrict_host(Some(cap19), prebuilt)?;
        let read = self.selectors.read;
        let primary = self.usage & 4 != 0;
        let local = self.usage & LOCAL_USAGE != 0;
        self.internal |= (self.attributes as u32 & 0x300) << 21;
        if header & (1 << 17) != 0
            && self.attributes & NO_HOST == 0
            && (read | self.selectors.write) & 1 != 0
        {
            self.internal |= 1 << 28;
        }
        if options.option5
            && (local || self.usage & (1 << 25) != 0 && self.secondary & (1 << 24) != 0)
        {
            self.internal |= 1 << 24;
        }
        if local {
            self.internal |= 1 << 27;
        }
        if primary
            || local
            || self.attributes & (0x300 | (1 << 60)) != 0
            || self.secondary & LARGE_ALIGNMENT != 0
        {
            self.internal |= PHYSICAL;
        }
        if self.usage & (1 << 17) != 0 && self.attributes & (1 << 40) != 0 && provider >= 0x2900 {
            self.internal |= PHYSICAL | (1 << 25);
        }
        self.internal = (self.internal & !NOTIFY) | ((self.internal & PHYSICAL) << 1);

        let complete = self.attributes & 0x4000a == 0x4000a;
        self.attributes =
            (self.attributes & !(1 << 63)) | (u64::from(complete && options.resource_bit) << 63);
        self.restrict_resource(complete, options)?;

        if options.has_adapter && options.share_store {
            self.extension = (self.extension & !4) | ((self.secondary >> 21) as u32 & 4);
        }
        let paired = self.secondary & (1 << 27) != 0 && self.extension & 4 != 0;
        self.extension = (self.extension & !8) | (u32::from(paired) << 3);
        // 1418d2032 runs after the notification bit has been copied.
        if provider >= 0x2900 && paired {
            self.internal |= (1 << 30) | (1 << 25) | PHYSICAL;
        }
        Ok(())
    }

    fn restrict_resource(&mut self, complete: bool, options: Options) -> Result<(), NtStatus> {
        let required = self.secondary & (1 << 21) != 0;
        if !(options.has_adapter && options.has_controller && complete) {
            return if required {
                Err(NtStatus::INVALID_PARAMETER)
            } else {
                Ok(())
            };
        }
        if options.option6 {
            self.secondary |= 1 << 19;
            if self.secondary & (1 << 7) == 0 {
                self.attributes |= 1 << 58;
            }
        }
        if options.option7 {
            if self.secondary & (1 << 26) != 0 {
                self.secondary |= 1 << 11;
            } else if options.resource_bit || options.listed {
                self.secondary |= 1 << 25;
                self.attributes |= (1 << 58) | (1 << 54);
            }
        }
        if required {
            if !options.option9 {
                return Err(NtStatus::INVALID_PARAMETER);
            }
        } else if options.option8 {
            self.secondary |= 1 << 20;
        }
        Ok(())
    }

    /// 1418d5260. Only the alignment and two flag words are projected
    /// here. Capacity, usage hint lifetime and backing remain independent.
    /// force_physical is the conjunction of C53 and the platform setting.
    pub fn publish(
        &self,
        provider: u32,
        alignment: u32,
        share_store: bool,
        force_physical: bool,
    ) -> Publication {
        let f = self.internal;
        let mut flags = self.host_flags()
            | (f >> 24 & 8)
            | (f >> 21 & 0x300)
            | (f >> 7 & 0x18000)
            | (self.attributes as u32 & 0x400) << 7;
        flags |= if provider >= 0x2100 { f >> 17 } else { f >> 21 } & 0x80;
        if provider >= 0x2900 {
            flags |= f >> 12 & 0x2000;
        }
        if force_physical {
            flags |= 0x8000;
        }
        Publication {
            flags,
            flags2: u32::from(share_store && self.extension & 4 != 0),
            alignment: if self.secondary & LARGE_ALIGNMENT != 0 {
                0x2000_0000
            } else {
                alignment
            },
        }
    }
}
