//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` OS-agnostic GPU hardware and RM core.
//! Mirrors `nvdriver/src/nvidia/src/lib.rs` (`nv-rs-core`) for Windows WDDM.
#![no_std]
#![forbid(unsafe_code)]

pub mod backend_generation;
pub(crate) mod binary32;
pub mod channels;
pub mod controls;
pub mod device_resources;
pub mod device_share;
pub mod discard;
pub mod dma;
pub mod events;
pub mod fifo;
pub mod gpu;
pub mod gpu_nice;
pub mod hardware;
pub mod hypervisor;
pub mod inventory;
pub mod le;
pub mod memory;
pub mod mmu;
pub mod note;
pub mod nvkms;
pub mod paging;
pub mod present;
pub mod profile;
pub mod resources;
pub mod rm;
pub mod rmapi;
pub mod scheduler;
pub mod segments;
pub mod settings;
pub mod surface;
pub mod system_memory;
pub mod transport;
pub mod uvm;
pub mod vgpu_mediator;
pub mod wddm_state;
