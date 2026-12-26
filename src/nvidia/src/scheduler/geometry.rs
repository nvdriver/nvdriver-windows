//! Physical channel storage, 621.01 140e49d70. Applies to
//! class-backed channels with ordinary descriptors and owned storage.
//! The selector for the capacity divisor (140e49cf0) can differ from
//! the descriptor used for the reservation and command buffer.
#[derive(Clone, Copy)]
pub struct Ordinary {
    /// H+11c. Selects sizing, allocation failure and capacity policy.
    pub active: bool,
    pub role: u32,
    pub descriptor_flags: u32,
    pub preferred_flags: u32,
    pub channel_flags: u32,
    /// Descriptor +168, in GP slots.
    pub slots: u32,
    /// Channel +228, prior to the 140e4b220 clamp.
    pub requested: u32,
    /// Adapter +cca0 and +cca4, in bytes.
    pub buffer: u32,
    pub held: u32,
    pub cap45: bool,
    /// 13f3a8f byte, only for the tracked variant.
    pub extra_reserve: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub entries: u32,
    pub tracking: u32,
    pub payload: u32,
    pub usable_words: u32,
    pub logical: u32,
    pub allocation: u32,
    pub limit: u32,
}

pub const ROWS: u32 = 4;
pub const HEADER: u32 = ROWS * 32;

impl Ordinary {
    /// Reject unsupported selectors, impossible input and every overflow
    /// before allocating. The caller supplies the actually selected role.
    pub fn geometry(self) -> Option<Geometry> {
        self.attempt(0)
    }

    /// 140e49fb5. Advance only after a missing allocation or CPU alias.
    /// Mapping and later errors do not enter this retry loop.
    pub fn attempt(self, allocation_failures: u32) -> Option<Geometry> {
        let flags = self.channel_flags;
        let primary = flags & 0x800 != 0;
        let descriptor = self.descriptor_flags;
        if (self.active && allocation_failures != 0)
            || flags & 0x4000 != 0
            || descriptor & 0x0208_0000 != 0
            || (primary && self.preferred_flags & 0x0208_0000 != 0)
        {
            return None;
        }
        let divisor = if self.cap45 { 4 } else { 2 };
        let tracked = self.cap45 && descriptor & 0x4000 != 0;
        let extra = if flags & 0x2000 != 0 {
            0
        } else if self.extra_reserve && tracked {
            self.slots.checked_add(8)?.checked_mul(32)?
        } else {
            256
        };
        // 140e49ddf and 140e4b220. The GP count is in entries, not bytes.
        let minimum = if self.cap45 { 2048 } else { 1024 };
        let initial = if primary {
            0x4000
        } else if !self.active {
            minimum
        } else {
            (self.requested.clamp(384, 12160) + 128)
                .checked_add(self.slots.checked_mul(2)?)?
                .checked_mul(divisor)?
                .checked_add(extra)?
                .checked_next_power_of_two()?
        };
        let entries = initial.checked_shr(allocation_failures)?;
        if allocation_failures != 0 && entries < minimum {
            return None;
        }
        let mut bytes = self.buffer.checked_sub(self.held)?;
        if primary || matches!(self.role, 1 | 0x16..=0x18 | 0x24) {
            bytes = bytes.max(0xa000);
        }
        if tracked {
            bytes = bytes.checked_add(self.slots.checked_mul(56)?)?;
        }
        if bytes & 3 != 0 || bytes / 4 <= 64 {
            return None;
        }
        let tracking = entries.checked_mul(8)?;
        let payload = tracking.checked_add(HEADER)?;
        let logical = payload.checked_add(bytes)?;
        let allocation = logical.checked_add(0xfff)? & !0xfff;
        // +22c uses the *original* nonzero request even for a primary
        // channel with a fixed GP count. A zero request still grows a
        // dynamic ring through +100h in the sizing step above.
        let reserved = if !self.active || self.requested == 0 {
            0
        } else {
            extra
        };
        let mut limit = (entries.checked_sub(reserved)? / divisor).checked_sub(128)?;
        if self.active && flags & 0x8001 == 0 {
            limit = limit.checked_sub(self.slots.checked_mul(2)?)?;
        }
        if limit == 0 {
            return None;
        }
        Some(Geometry {
            entries,
            tracking,
            payload,
            usable_words: bytes / 4 - 64,
            logical,
            allocation,
            limit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGING: Ordinary = Ordinary {
        active: true,
        role: 0x1d,
        descriptor_flags: 0x1020e,
        preferred_flags: 0x1020e,
        channel_flags: 0x1826,
        slots: 96,
        requested: 0,
        buffer: 0x6000,
        held: 0x4000,
        cap45: true,
        extra_reserve: false,
    };

    // 621.01 140e49d70 through 140e4a2c7, synthetic memory providers
    // with the dimensions observed in the 583a software schedule.
    #[test]
    fn preferred_offsets_and_deductions() {
        let g = PAGING.geometry().unwrap();
        assert_eq!(
            g,
            Geometry {
                entries: 16384,
                tracking: 131072,
                payload: 131200,
                usable_words: 10176,
                logical: 172160,
                allocation: 176128,
                limit: 3776
            }
        );
        for (cap45, requested, limit) in [
            (false, 0, 7872),
            (false, 1, 7744),
            (true, 1, 3712),
            (true, 12161, 3712),
        ] {
            assert_eq!(
                Ordinary {
                    cap45,
                    requested,
                    ..PAGING
                }
                .geometry(),
                Some(Geometry { limit, ..g })
            );
        }
        assert!(PAGING.attempt(1).is_none());
        assert_eq!(
            Ordinary {
                channel_flags: 0x1823,
                ..PAGING
            }
            .geometry()
            .unwrap()
            .limit,
            3968
        );
    }

    #[test]
    fn inactive_allocation_halves_only_to_the_default() {
        let graphics = Ordinary {
            active: false,
            channel_flags: 0x1023,
            role: 1,
            descriptor_flags: 0x1418a,
            slots: 928,
            requested: 1,
            ..PAGING
        };
        assert_eq!(
            graphics.geometry(),
            Some(Geometry {
                entries: 2048,
                tracking: 16384,
                payload: 16512,
                usable_words: 23168,
                logical: 109440,
                allocation: 110592,
                limit: 384
            })
        );
        assert!(graphics.attempt(1).is_none());
        let spare = Ordinary {
            active: false,
            channel_flags: 0x1823,
            requested: 1,
            ..PAGING
        };
        for (i, (allocation, limit)) in [(176128, 3968), (110592, 1920), (77824, 896), (61440, 384)]
            .into_iter()
            .enumerate()
        {
            let g = spare.attempt(i as u32).unwrap();
            assert_eq!(
                (g.entries, g.allocation, g.limit),
                (16384 >> i, allocation, limit)
            );
        }
        assert!(spare.attempt(4).is_none());
        assert_eq!(
            Ordinary {
                cap45: false,
                ..spare
            }
            .attempt(4)
            .unwrap()
            .entries,
            1024
        );
    }

    #[test]
    fn dynamic_capacity_uses_limits_and_the_correct_descriptor() {
        let other = Ordinary {
            channel_flags: 0x1023,
            role: 11,
            preferred_flags: 0x2080000,
            ..PAGING
        };
        for (requested, entries, limit) in [
            (0, 4096, 896),
            (1, 4096, 832),
            (12160, 65536, 16192),
            (u32::MAX, 65536, 16192),
        ] {
            let g = Ordinary { requested, ..other }.geometry().unwrap();
            assert_eq!((g.entries, g.limit), (entries, limit));
        }
        for bad in [
            Ordinary {
                descriptor_flags: 0x80000,
                ..PAGING
            },
            Ordinary {
                preferred_flags: 0x2000000,
                ..PAGING
            },
            Ordinary {
                channel_flags: 0x4000,
                ..PAGING
            },
            Ordinary {
                buffer: 1,
                ..PAGING
            },
            Ordinary {
                held: 0,
                buffer: u32::MAX - 3,
                ..PAGING
            },
            Ordinary {
                slots: u32::MAX,
                ..other
            },
        ] {
            assert!(bad.geometry().is_none());
        }
    }
}
