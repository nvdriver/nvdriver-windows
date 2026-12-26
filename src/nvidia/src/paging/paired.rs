//! Paired paging synchronization in 621.01. The copy queue releases
//! the first semaphore, then waits for a different queue to release the
//! second. Encoding does not publish either queue or authorize a mapping.

use super::{table::Tracking, Error};
use crate::scheduler::semaphore::Descriptor;

/// 141998220 uses the first half of the descriptor. 141997b70 and
/// 141996220 share the second half, including the sequence counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bank {
    Register,
    Release,
}

/// One queue's view of the allocation. The second queue may have
/// a different GPU alias of the same backing store.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    pub descriptor: Descriptor,
    pub engines: u32,
    pub engine: u32,
    pub base: u64,
    pub mapped_bytes: u64,
}

impl Mapping {
    pub fn targets(self, bank: Bank) -> Result<[u64; 2], Error> {
        if self.base == 0 || self.base & 3 != 0 {
            return Err(Error::Invalid);
        }
        let [x, y] = self
            .descriptor
            .paging_offsets(
                self.engines,
                self.engine,
                bank == Bank::Release,
                self.mapped_bytes,
            )
            .ok_or(Error::Invalid)?;
        let last = self.base.checked_add(y).ok_or(Error::Invalid)?;
        last.checked_add(3).ok_or(Error::Invalid)?;
        Ok([self.base + x, last])
    }
}

/// Sequence is the separate read after both increments of the bank
/// counter. It is independent of the channel token and the OS fence.
#[derive(Clone, Copy, Debug)]
pub struct Pair {
    pub mapping: Mapping,
    pub bank: Bank,
    pub sequence: u32,
    pub generation: u32,
    /// Capability 66 selects both the extended method and its controls.
    pub extended: bool,
}

impl Pair {
    /// Emit just the primary methods. The caller must reserve space for
    /// the private GP and service entries and any end-of-page padding.
    /// A register operation needs 28 DWORDs available, a release 26.
    pub fn encode(self, channel: &mut Tracking, out: &mut [u32]) -> Result<usize, Error> {
        if out.len()
            < match self.bank {
                Bank::Register => 28,
                Bank::Release => 26,
            }
        {
            return Err(Error::Full);
        }
        let addresses = self.mapping.targets(self.bank)?;
        let mut at = channel.prefix(self.generation, self.extended, out)?;
        let controls = if self.extended {
            [0x10_0001, 0x1000]
        } else {
            [0x100_0002, 0x1001]
        };
        // 1400a9cf0, subchannel zero for both commands.
        for (i, address) in addresses.into_iter().enumerate() {
            let (lo, hi) = (address as u32, (address >> 32) as u32);
            let value = self.sequence.wrapping_add(i as u32);
            let control = controls[i];
            if self.extended {
                out[at..at + 6].copy_from_slice(&[0x2005_0017, lo, hi, value, 0, control]);
                at += 6;
            } else {
                out[at..at + 5].copy_from_slice(&[0x2004_0004, hi, lo, value, control]);
                at += 5;
            }
        }
        Ok(at)
    }
}

/// Consumed operation 8 entries remain in the private table after
/// 140e37e26. Validate the exact type, state and allocation index.
/// This predicate cannot establish which action originally ran.
pub fn consumed(raw: u64, expected: u32) -> bool {
    expected < 7 && raw == ((8u64 << 42) | (3u64 << 40) | (8u64 << 32) | u64::from(expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::semaphore::{Extension, Layout, Topology};

    fn fixture() -> Pair {
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 21,
                    engines: 1,
                    members: 1,
                },
                16384,
                1 << 45,
                Some(Extension {
                    rows: 1,
                    columns: 1,
                }),
            )
            .unwrap();
        let descriptor = layout.descriptors()[5];
        assert_eq!(
            descriptor,
            Descriptor {
                base_words: 592,
                count: 4,
                stride_bytes: 32
            }
        );
        Pair {
            mapping: Mapping {
                descriptor,
                engines: 1,
                engine: 0,
                base: 0x1_ffff_f800,
                mapped_bytes: 65536,
            },
            bank: Bank::Release,
            sequence: u32::MAX,
            generation: 0x1b0,
            extended: true,
        }
    }

    fn tracking() -> Tracking {
        Tracking {
            base: 0x1_ffff_ffe0,
            rows: 4,
            next: u32::MAX,
        }
    }

    #[test]
    fn release_and_register_require_their_own_rows_and_reservations() {
        let mut pair = fixture();
        for (bank, bytes, min) in [(Bank::Register, 2368, 28), (Bank::Release, 2432, 26)] {
            pair.bank = bank;
            let mut t = tracking();
            let mut out = [0xcc; 28];
            assert_eq!(pair.encode(&mut t, &mut out[..min - 1]), Err(Error::Full));
            assert_eq!((t.next, out), (u32::MAX, [0xcc; 28]));
            assert_eq!(pair.encode(&mut t, &mut out[..min]), Ok(24));
            assert_eq!(t.next, 0);
            assert_eq!(
                &out[..12],
                &[
                    0x2003_8090,
                    2,
                    64,
                    u32::MAX,
                    0x2001_80c0,
                    12,
                    0x2005_8017,
                    64,
                    2,
                    u32::MAX,
                    0,
                    0
                ]
            );
            let lo = bytes - 2048;
            assert_eq!(
                &out[12..24],
                &[
                    0x2005_0017,
                    lo,
                    2,
                    u32::MAX,
                    0,
                    0x10_0001,
                    0x2005_0017,
                    lo + 32,
                    2,
                    0,
                    0,
                    0x1000
                ]
            );
            assert_eq!(&out[24..], &[0xcc; 4]);
        }
    }

    #[test]
    fn old_generations_and_narrow_acquires_have_independent_selectors() {
        let mut pair = fixture();
        let mut t = tracking();
        let mut out = [0; 28];
        pair.extended = false;
        pair.generation = 0x18f;
        assert_eq!(pair.encode(&mut t, &mut out), Ok(12));
        assert_eq!(t.next, u32::MAX);
        assert_eq!(
            &out[..12],
            &[
                0x2001_8014,
                0,
                0x2004_0004,
                2,
                384,
                u32::MAX,
                0x100_0002,
                0x2004_0004,
                2,
                416,
                0,
                0x1001
            ]
        );
        pair.generation = 0x190;
        t.rows = 3;
        assert_eq!(pair.encode(&mut t, &mut out), Ok(21));
        assert_eq!(t.next, 0);
        assert_eq!(&out[6..11], &[0x2004_8004, 0, 0, u32::MAX, 1]);
    }

    #[test]
    fn multiple_engines_and_unowned_rows() {
        let mut pair = fixture();
        let m = &mut pair.mapping;
        m.engines = 4;
        m.engine = 3;
        m.descriptor.count = 16;
        assert_eq!(
            m.targets(Bank::Register),
            Ok([m.base + 2560, m.base + 2592])
        );
        assert_eq!(m.targets(Bank::Release), Ok([m.base + 2816, m.base + 2848]));
        let original = *m;
        for invalid in [
            Mapping {
                engine: 4,
                ..original
            },
            Mapping {
                engines: 0x4000_0004,
                ..original
            },
            Mapping {
                mapped_bytes: 2879,
                ..original
            },
            Mapping {
                base: 0,
                ..original
            },
            Mapping {
                base: u64::MAX - 255,
                ..original
            },
            Mapping {
                descriptor: Descriptor {
                    stride_bytes: 0,
                    ..original.descriptor
                },
                ..original
            },
            Mapping {
                descriptor: Descriptor {
                    base_words: u32::MAX,
                    ..original.descriptor
                },
                ..original
            },
        ] {
            let mut t = tracking();
            let mut data = [17; 28];
            pair.mapping = invalid;
            assert_eq!(pair.encode(&mut t, &mut data), Err(Error::Invalid));
            assert_eq!((t.next, data), (u32::MAX, [17; 28]));
        }
    }

    #[test]
    fn marker_projection_checks_the_entire_word() {
        for i in 0..7 {
            let v = 0x2308_0000_0000 | u64::from(i);
            assert!(consumed(v, i));
            for bit in 0..64 {
                assert!(!consumed(v ^ (1 << bit), i));
            }
        }
        assert!(!consumed(0x2308_0000_0007, 7));
    }
}
