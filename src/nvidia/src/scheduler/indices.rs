//! 1418A69A0 / 140DF8AA0. Adapter indices have independent lifetimes
//! from queue storage slots, private mapping slots and hardware IDs.
#[derive(Clone, Copy)]
pub enum Bank {
    Channel,
    Secondary,
}

impl Bank {
    pub fn select(selector: u32) -> Option<Self> {
        match selector {
            0 => Some(Self::Channel),
            1 => Some(Self::Secondary),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Operation {
    Reserve,
    Release(u32),
}

/// One bounded operation with the adapter lock held. Selection occurs
/// beforehand. Neither RM callbacks nor memory allocation belong here.
pub trait Access {
    fn change(&mut self, bank: Bank, op: Operation) -> Option<u32>;
}

pub struct Table {
    channels: [u32; 128],
    secondary: [u32; 4],
}

impl Table {
    pub const fn empty() -> Self {
        Self {
            channels: [0; 128],
            secondary: [0; 4],
        }
    }

    /// Only during exclusive adapter initialization, including rebuild
    /// before revisiting existing members. Do not reset per channel.
    pub fn reset(&mut self) {
        self.channels.fill(0);
        self.secondary.fill(0);
    }

    pub fn words(&self, bank: Bank) -> &[u32] {
        match bank {
            Bank::Channel => &self.channels,
            Bank::Secondary => &self.secondary,
        }
    }
}

impl Access for Table {
    fn change(&mut self, bank: Bank, op: Operation) -> Option<u32> {
        let words: &mut [u32] = match bank {
            Bank::Channel => &mut self.channels,
            Bank::Secondary => &mut self.secondary,
        };
        update(words, op)
    }
}

/// Single-bit RTL bitmap requests, with a zero search hint. The owner
/// provides serialization for this exact bank.
pub(crate) fn update(words: &mut [u32], op: Operation) -> Option<u32> {
    match op {
        Operation::Reserve => {
            let (i, word) = words
                .iter_mut()
                .enumerate()
                .find(|(_, w)| **w != u32::MAX)?;
            let bit = word.trailing_ones();
            *word |= 1 << bit;
            Some(i as u32 * 32 + bit)
        }
        Operation::Release(i) => {
            let word = words.get_mut((i / 32) as usize)?;
            *word &= !(1 << (i % 32));
            Some(i)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_hole_is_reused_even_after_exhaustion() {
        let mut t = Table::empty();
        for (bank, n) in [(Bank::Channel, 4096), (Bank::Secondary, 128)] {
            for i in 0..n {
                assert_eq!(t.change(bank, Operation::Reserve), Some(i));
            }
            assert_eq!(t.change(bank, Operation::Reserve), None);
            assert_eq!(t.change(bank, Operation::Release(n)), None);
            for i in [n - 1, 32, 31, 31] {
                assert_eq!(t.change(bank, Operation::Release(i)), Some(i));
            }
            for i in [31, 32, n - 1] {
                assert_eq!(t.change(bank, Operation::Reserve), Some(i));
            }
        }
        assert_eq!(t.change(Bank::Channel, Operation::Reserve), None);
        t.reset();
        for bank in [Bank::Channel, Bank::Secondary] {
            assert_eq!(t.change(bank, Operation::Reserve), Some(0));
        }
        assert!(Bank::select(2).is_none());
    }
}
