//! Unified Virtual Memory (UVM) hardware packet codecs, MMU Ver2/Ver3 page-table
//! encoders, atomic PDE0 splitting, R620 adaptive fault polling, VA range cursors,
//! and lock-order verification (`#![no_std]`, `#![forbid(unsafe_code)]`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/uvm/`.

pub mod access_counter_packet;
pub mod fault_packet;
pub mod lock_order;
pub mod mmu_v2;
pub mod mmu_v3;
pub mod pde0_split;
pub mod r620_poll;
pub mod range_cursor;

/// UVM `NV_STATUS` constants (`nvstatuscodes.h`).
pub mod status {
    use nv_win_abi::NvStatus;

    pub const INVALID_ACCESS_TYPE: NvStatus = NvStatus(0x1d);
}

/// Core UVM VA-space protection flags shared by `mmu_v2` and `mmu_v3`.
pub mod va_space {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Protection {
        ReadOnly,
        ReadWrite,
        ReadWriteAtomic,
    }
}

#[cfg(test)]
mod lock_order_tests;
#[cfg(test)]
mod pde0_split_tests;
#[cfg(test)]
mod r620_poll_tests;
