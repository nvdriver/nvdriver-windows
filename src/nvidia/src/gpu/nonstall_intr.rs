//! CPU interrupt tree of Hopper and Blackwell (`NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_*`) and the
//! nonstall ("notification") vectors the kernel driver enables so that a fence release wakes the
//! completion poller instead of the poller polling on a timer.
//!
//! Layout (VF priv space at BAR0 `0x00B8_0000`): `LEAF(i)` latches pending vectors (write 1 to
//! clear), `LEAF_EN_SET(i)` / `LEAF_EN_CLEAR(i)` enable or disable single vectors, `TOP` has one
//! bit per subtree (two leaves each), `TOP_EN_SET` / `TOP_EN_CLEAR` enable whole subtrees. A
//! vector `v` is bit `v % 32` of leaf `v / 32`, in subtree `v / 64`. Hopper and Blackwell have 16
//! leaves (8 subtrees). With MSI, delivery is re-armed after servicing by clearing and setting the
//! serviced `TOP` enables.
//!
//! The vector is the one measured on GB202 (RTX 5090): vector 0 is the only vector of the tree that
//! latches while GR / CE work runs, once per fence release, and never while idle. GSP-RM r620 does
//! not answer `NV2080_CTRL_CMD_MC_GET_ENGINE_NOTIFICATION_INTR_VECTORS` (in NVIDIA's driver that is
//! a kernel-RM control), so there is nothing to query here yet. A wrong vector is harmless: the
//! driver only relies on the interrupt after the ISR has claimed one.

/// `LEAF(0)`: pending bits, write 1 to clear.
pub const INTR_LEAF0: u32 = 0x00b8_1000;
/// `LEAF_EN_SET(0)`.
pub const INTR_LEAF_EN_SET0: u32 = 0x00b8_1200;
/// `LEAF_EN_CLEAR(0)`.
pub const INTR_LEAF_EN_CLEAR0: u32 = 0x00b8_1400;
/// `TOP(0)`: one bit per subtree with an enabled pending vector.
pub const INTR_TOP0: u32 = 0x00b8_1600;
/// `TOP_EN_SET(0)`.
pub const INTR_TOP_EN_SET0: u32 = 0x00b8_1608;
/// `TOP_EN_CLEAR(0)`.
pub const INTR_TOP_EN_CLEAR0: u32 = 0x00b8_1610;
/// Leaves on Hopper and Blackwell.
pub const INTR_LEAVES: usize = 16;

/// Nonstall vector of the graphics and copy engines (measured on GB202).
pub const DEFAULT_VECTOR: u32 = 0;

/// The vectors to enable, as per-leaf bit masks plus the subtree mask for `TOP`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NonstallVectors {
    pub leaf_mask: [u32; INTR_LEAVES],
    pub top_mask: u32,
    /// Number of distinct vectors.
    pub count: u32,
}

impl NonstallVectors {
    pub const EMPTY: Self = Self {
        leaf_mask: [0; INTR_LEAVES],
        top_mask: 0,
        count: 0,
    };

    /// Adds `vector`; returns `false` if it is outside the tree.
    pub fn add(&mut self, vector: u32) -> bool {
        let leaf = (vector / 32) as usize;
        if leaf >= INTR_LEAVES {
            return false;
        }
        let bit = 1u32 << (vector % 32);
        if self.leaf_mask[leaf] & bit == 0 {
            self.leaf_mask[leaf] |= bit;
            self.count += 1;
        }
        self.top_mask |= 1 << (leaf / 2);
        true
    }

    /// Only the default vector.
    pub fn default_set() -> Self {
        let mut v = Self::EMPTY;
        v.add(DEFAULT_VECTOR);
        v
    }

    /// Register offset of `LEAF(leaf)` relative to `base` (`LEAF`, `LEAF_EN_SET` or `LEAF_EN_CLEAR`).
    pub fn leaf_reg(base: u32, leaf: usize) -> u32 {
        base + 4 * leaf as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_leaf0_bit0_subtree0() {
        let v = NonstallVectors::default_set();
        assert_eq!(v.leaf_mask[0], 1);
        assert_eq!(v.top_mask, 1);
        assert_eq!(v.count, 1);
    }

    #[test]
    fn vector_maps_to_leaf_bit_and_subtree() {
        let mut v = NonstallVectors::EMPTY;
        assert!(v.add(129)); // leaf 4, bit 1, subtree 2
        assert_eq!(v.leaf_mask[4], 1 << 1);
        assert_eq!(v.top_mask, 1 << 2);
        assert!(!v.add(16 * 32)); // outside the 16-leaf tree
        assert!(v.add(129)); // duplicate counts once
        assert_eq!(v.count, 1);
    }

    #[test]
    fn leaf_reg_offsets() {
        assert_eq!(NonstallVectors::leaf_reg(INTR_LEAF0, 0), 0x00b8_1000);
        assert_eq!(NonstallVectors::leaf_reg(INTR_LEAF_EN_SET0, 3), 0x00b8_120c);
    }
}
