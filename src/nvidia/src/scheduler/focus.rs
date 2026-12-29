//! Per-scheduler NotifyFocusPresent timing, 621.47 slots +0x50.
//! The caller owns dispatch, synchronization and any external write.

use core::num::NonZeroI64;

pub struct Timing {
    pub counter: i64,
    pub last_us: u32,
    pub samples: [u32; 64],
    pub cursor: u32,
}

impl Timing {
    fn record(&mut self, now: i64, hz: NonZeroI64, minimum_us: u32) -> bool {
        // 140e33d30: signed compare, low 64 bits of IMUL, signed IDIV, low DWORD.
        let us = if now > self.counter {
            let scaled = now.wrapping_sub(self.counter).wrapping_mul(1_000_000);
            scaled.wrapping_div(hz.get()) as u32
        } else {
            0
        };
        if us < minimum_us {
            return false;
        }
        self.counter = now;
        self.last_us = us;
        self.samples[(self.cursor & 63) as usize] = us;
        self.cursor = self.cursor.wrapping_add(1);
        true
    }

    /// 140e3ecc0: the slot returns whether it recorded a sample.
    pub fn primary(&mut self, now: i64, hz: NonZeroI64) -> bool {
        self.record(now, hz, 8_000)
    }

    /// 140e3f930 always returns true. Model only its optional write:
    /// pass the +0x97c value when the +0x988 destination exists.
    pub fn alternate(
        &mut self,
        now: i64,
        hz: NonZeroI64,
        minimum_us: u32,
        value: Option<u32>,
    ) -> Option<u32> {
        if self.record(now, hz, minimum_us) {
            value
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_slot_vectors_621() {
        for (prev, now, hz, minimum, us) in [
            (0, 79_999, 10_000_000, 8_000, 7_999),
            (0, 80_000, 10_000_000, 8_000, 8_000),
            (5, 4, 10, 0, 0),
            (7, 7, 10, 1, 0),
            (0, (1 << 32) + 8_000, 1_000_000, 8_001, 8_000),
            (0, 10_000_000_000_000, 10_000_000, 1, 1_434_149_942),
            (-1, 7_999, 1_000_000, 8_000, 8_000),
            (0, 1, 3, 333_333, 333_333),
        ] {
            let hz = NonZeroI64::new(hz).unwrap();
            for (cursor, slot) in [(0, 0), (63, 63), (64, 0), (u32::MAX, 63)] {
                for alternate in [false, true] {
                    for value in [None, Some(42)] {
                        let mut timing = Timing {
                            counter: prev,
                            last_us: u32::MAX,
                            samples: [u32::MAX; 64],
                            cursor,
                        };
                        let accepted = us >= if alternate { minimum } else { 8_000 };
                        if alternate {
                            assert_eq!(
                                timing.alternate(now, hz, minimum, value),
                                if accepted { value } else { None }
                            );
                        } else {
                            assert_eq!(timing.primary(now, hz), accepted);
                        }
                        let mut samples = [u32::MAX; 64];
                        if accepted {
                            samples[slot] = us;
                        }
                        assert_eq!(timing.samples, samples);
                        assert_eq!(timing.counter, if accepted { now } else { prev });
                        assert_eq!(timing.last_us, samples[slot]);
                        assert_eq!(timing.cursor, cursor.wrapping_add(u32::from(accepted)));
                    }
                }
            }
        }
    }
}
