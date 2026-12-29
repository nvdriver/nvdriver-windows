//! Unified Virtual Memory (UVM) hardware packet codecs, MMU Ver2/Ver3 page-table
//! encoders, atomic PDE0 splitting, R620 adaptive fault polling, VA range cursors,
//! and lock-order verification (`#![no_std]`, `#![forbid(unsafe_code)]`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/uvm/`.

pub mod access_counter_packet;
pub mod address_space;
pub mod channel;
pub mod channel_stop;
pub mod device;
pub mod external_ptes;
pub mod fault_packet;
pub mod gp100_fault_ring;
pub mod gpu_ops;
pub mod gpu_slots;
pub mod hmm;
pub mod hmm_faults;
pub mod interface_abi;
pub mod interface_dispatch;
pub mod ioctl;
pub mod kepler_ce;
pub mod kepler_host;
pub mod lock_order;
pub mod managed;
pub mod mmu_v1;
pub mod mmu_v2;
pub mod mmu_v3;
pub mod objects;
pub mod pde0_split;
pub mod perf_heuristics;
pub mod procfs;
pub mod pushbuffer;
pub mod r620_faults;
pub mod r620_irq;
pub mod r620_nonreplay;
pub mod r620_poll;
pub mod r620_service;
pub mod range_cursor;
pub mod replayable_faults;
pub mod status;
pub mod table;
pub mod tools;
pub mod va_space;

#[cfg(test)]
mod gp100_fault_ring_tests;
#[cfg(test)]
mod gpu_ops2_tests;
#[cfg(test)]
mod gpu_ops_tests;
#[cfg(test)]
mod hmm_faults_tests;
#[cfg(test)]
mod lock_order_tests;
#[cfg(test)]
mod managed_tests;
#[cfg(test)]
mod pde0_split_tests;
#[cfg(test)]
mod procfs_tests;
#[cfg(test)]
mod r620_faults_tests;
#[cfg(test)]
mod r620_irq_tests;
#[cfg(test)]
mod r620_nonreplay_tests;
#[cfg(test)]
mod r620_poll_tests;
#[cfg(test)]
mod r620_service_tests;
#[cfg(test)]
mod tools_tests;
#[cfg(test)]
mod va_space_tests;
