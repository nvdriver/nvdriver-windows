//! GB202 physical FIFO. 621.01 140AF7620 after buffer selection and
//! ordering at 140830200. This is the inner publisher, whose status
//! 140B9E2AF can discard. Its optional readback is not a completion.
use super::MmioAccess;
use nv_win_abi::NvStatus;

/// Projection of a populated 6Ch inventory row at +0C, +2C and +30.
/// The same ID can occur in multiple rows. Preserve enumeration order.
#[derive(Clone, Copy)]
pub struct Register {
    pub id: u32,
    pub base: u32,
    pub active: bool,
}

/// Guarded register access on the owner that resolved this table.
/// The adapter implementation supplies H.630 serialization. The closure
/// runs exactly once while held. No allocation or waits in the closure.
pub trait Owner {
    type Bus: MmioAccess;
    fn locked<T>(&mut self, post: impl FnOnce(&mut Self::Bus) -> T) -> T;
}

#[derive(Clone, Copy)]
pub struct Submission {
    pub id: u32,
    /// System or local address resolved by 1401C09D0, before shifting.
    pub address: u64,
    /// Selector from 1406E60D0, separate from the CPU mapping policy.
    pub target: u8,
    pub entries: u32,
    pub start: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Publication {
    pub active: bool,
    pub readback: Option<u16>,
}

impl Submission {
    /// 1408301FD, 140AF6DB0 and 140AF773B. The caller owns address
    /// validation. The encoding operation itself discards low address
    /// bits, as well as bits outside the fields in the three registers.
    pub fn words(self) -> [u32; 3] {
        [
            (self.address as u32 & !0xff) | u32::from(self.target & 3),
            (self.address >> 32) as u32 & 0xfffff,
            (self.start << 16) | (self.entries & 0xffff),
        ]
    }

    /// 1402B1D90 and 140B9CCC0 (3,id,B) on an initialized role-2
    /// inventory with the 1402955B0 remap inactive. The upstream owner
    /// supplies the applicable mask (zero if the mask gate is inactive).
    /// The active bit controls a diagnostic, not eligibility.
    pub fn publish(
        self,
        registers: &[Register],
        blocked: u64,
        owner: &mut impl Owner,
        read: bool,
    ) -> Result<Publication, NvStatus> {
        if self.id < 64 && blocked & (1u64 << self.id) != 0 {
            return Err(NvStatus(0x40));
        }
        let row = registers
            .iter()
            .find(|row| row.id == self.id)
            .ok_or(NvStatus::OBJECT_NOT_FOUND)?;
        let base = row.base;
        let [low, high, submit] = self.words();
        let readback = owner.locked(|bus| {
            bus.write32(base, low);
            bus.write32(base.wrapping_add(4), high);
            bus.write32(base.wrapping_add(8), submit);
            read.then(|| (bus.read32(base.wrapping_add(12)) >> 16) as u16)
        });
        Ok(Publication {
            active: row.active,
            readback,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[derive(Default)]
    struct Bus {
        writes: [(u32, u32); 3],
        n: usize,
        read: Cell<Option<u32>>,
        locked: bool,
        acquisitions: u32,
    }
    impl MmioAccess for Bus {
        fn write32(&mut self, reg: u32, value: u32) {
            assert!(self.locked && self.read.get().is_none());
            self.writes[self.n] = (reg, value);
            self.n += 1;
        }
        fn read32(&self, reg: u32) -> u32 {
            assert!(self.locked && self.n == 3);
            assert_eq!(self.read.replace(Some(reg)), None);
            0xfa51_9887
        }
    }
    impl Owner for Bus {
        type Bus = Self;
        fn locked<T>(&mut self, post: impl FnOnce(&mut Self) -> T) -> T {
            assert!(!self.locked);
            self.locked = true;
            self.acquisitions += 1;
            let value = post(self);
            self.locked = false;
            value
        }
    }

    const ROW: Register = Register {
        id: 13,
        base: 0x1200,
        active: true,
    };
    const PUT: Submission = Submission {
        id: 13,
        address: 0x000a_bcde_1000_2000,
        target: 2,
        entries: 128,
        start: 0x5555ff22,
    };

    #[test]
    fn publication_uses_three_ordered_writes_and_optional_read_in_one_lock() {
        for read in [false, true] {
            let mut bus = Bus::default();
            let receipt = PUT.publish(&[ROW], 0, &mut bus, read).unwrap();
            assert_eq!(
                receipt,
                Publication {
                    active: true,
                    readback: read.then_some(0xfa51)
                }
            );
            assert_eq!(
                bus.writes,
                [
                    (0x1200, 0x10002002),
                    (0x1204, 0xabcde),
                    (0x1208, 0xff220080)
                ]
            );
            assert_eq!(bus.read.get(), read.then_some(0x120c));
            assert_eq!(bus.acquisitions, 1);
            assert!(!bus.locked);
        }
    }
    #[test]
    fn lookup_diagnoses_inactive_first_match_without_substitution() {
        let mut bus = Bus::default();
        let inactive = Register {
            active: false,
            base: 0x2000,
            ..ROW
        };
        let sent = PUT
            .publish(&[inactive, ROW], 1 << 14, &mut bus, false)
            .unwrap();
        assert!(!sent.active);
        assert_eq!(bus.writes[0].0, 0x2000);
        assert_eq!(bus.acquisitions, 1);
    }
    #[test]
    fn rejection_precedes_lookup_and_all_register_access() {
        let mut bus = Bus::default();
        assert_eq!(
            PUT.publish(&[], 1 << 13, &mut bus, true),
            Err(NvStatus(0x40))
        );
        assert_eq!(
            PUT.publish(&[], 0, &mut bus, true),
            Err(NvStatus::OBJECT_NOT_FOUND)
        );
        assert_eq!(bus.acquisitions, 0);
        assert_eq!(bus.n, 0);
        assert_eq!(bus.read.get(), None);
    }
    #[test]
    fn address_and_count_fields_use_the_measured_widths() {
        let mut s = Submission {
            address: u64::MAX,
            target: 0xfe,
            entries: 0x1_ffff,
            start: 0x1_0000,
            ..PUT
        };
        assert_eq!(s.words(), [0xffff_ff02, 0xfffff, 0xffff]);
        s.address = 0x1234_5000;
        s.entries = 128;
        assert_eq!(s.words(), [0x1234_5002, 0, 0x80]);
        s.address = 0x1_2345_0100;
        assert_eq!(s.words(), [0x2345_0102, 1, 0x80]);
    }
}
