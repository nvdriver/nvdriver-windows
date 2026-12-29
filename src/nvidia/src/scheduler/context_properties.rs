//! 621.47 SetContextSchedulingProperties. See analysis/closed-driver-621/wddm-context-properties.md.

/// Flag predicate for a descriptor already found under the context mutex.
pub fn eligible(context_flags: u32, engine_flags: u32, secondary_flags: u32) -> bool {
    context_flags & (1 << 6) == 0
        && engine_flags & ((1 << 19) | (1 << 25)) != 0
        && secondary_flags & (1 << 28) == 0
}

/// The three dwords and three qwords passed by the DDI, excluding the handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Properties {
    pub priorities: [u32; 3],
    pub times: [u64; 3],
}

impl Properties {
    /// Primary engine slot +0x18. Overrides are in ascending band order,
    /// from adapter +0xcff4 down to +0xcfe8. The caller has resolved the band.
    pub fn primary(mut self, overrides: [u32; 4], process_flags: u8) -> Self {
        let band = self.priorities[0];
        self.times[0] = match band {
            2 if process_flags & 2 != 0 => 160_000,
            0..=3 if overrides[band as usize] != 0 => u64::from(overrides[band as usize]) * 10,
            0 => 2_000,
            1 => 8_000,
            _ => self.times[0],
        };
        self
    }

    /// Alternate scheduler type 9. Only the message truncates the cached values.
    pub fn alternate_command(self, node: u8, context_id: u16) -> [u8; 56] {
        let mut command = [0; 56];
        command[0] = 9;
        command[1] = node;
        for (dst, time) in command[4..16]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.times)
        {
            *dst = (time as u32).to_le_bytes();
        }
        command[16..18].copy_from_slice(&context_id.to_le_bytes());
        command[18..21].copy_from_slice(&self.priorities.map(|p| p as u8));
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_engine_bit_is_enough_unless_suppressed() {
        for flags in [0, 1 << 19, 1 << 25, 0x0208_0000] {
            assert_eq!(eligible(0, flags, 0), flags != 0);
            assert!(!eligible(64, flags, 0));
            assert!(!eligible(0, flags, 1 << 28));
        }
    }

    #[test]
    fn changes_use_the_new_band_and_keep_the_other_times() {
        let mut p = Properties {
            priorities: [0, 7, 9],
            times: [123, 456, 789],
        };
        for (band, default) in [2_000, 8_000, 123, 123].into_iter().enumerate() {
            p.priorities[0] = band as u32;
            for (override_value, time) in [(0, default), (37, 370), (u32::MAX, 42_949_672_950)] {
                let mut overrides = [666; 4];
                overrides[band] = override_value;
                for flags in [0, 2] {
                    let expected = if band == 2 && flags == 2 {
                        160_000
                    } else {
                        time
                    };
                    let updated = p.primary(overrides, flags);
                    assert_eq!(updated.priorities, p.priorities);
                    assert_eq!(updated.times, [expected, 456, 789]);
                }
            }
        }
    }

    #[test]
    fn type_nine_preserves_reserved_bytes_and_uses_low_parts() {
        let p = Properties {
            priorities: [0x8123_4567, 0x7654_3210, 0x1234],
            times: [(1 << 61) + 1, (1 << 62) + 2, (1 << 63) + 3],
        };
        let cmd = p.alternate_command(0xc3, 0xbeef);
        assert_eq!(
            &cmd[..16],
            &[9, 0xc3, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]
        );
        assert_eq!(&cmd[16..21], &[0xef, 0xbe, 0x67, 0x10, 0x34]);
        assert_eq!(&cmd[21..], &[0; 35]);
    }
}
