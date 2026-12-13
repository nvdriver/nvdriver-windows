//! `nvdriver_wddm.sys` — 100% pure `#![no_std]` Rust Windows WDDM kernel-mode miniport driver.
//!
//! Windows counterpart to `nvdriver/kernel-open/`, with zero C/C++ driver code.
#![no_std]

pub mod admin;
pub mod dma;
pub mod dxgk;
pub mod firmware;
pub mod gsp_session;
pub mod hw_exec;
mod intrinsics;
pub mod klog;
pub mod nt;
pub mod paging_fill;
pub mod pci;
pub mod sync;

use core::panic::PanicInfo;
use dxgk::initialize_miniport_driver;
use nt::{DriverObject, KeBugCheckEx, NtStatusRaw, UnicodeString, NVWIN_PANIC_BUGCHECK};

/// Kernel driver entry point (`IMAGE_SUBSYSTEM_NATIVE`, `/ENTRY:DriverEntry`).
#[unsafe(no_mangle)]
extern "system" fn DriverEntry(
    driver_object: *mut DriverObject,
    registry_path: *const UnicodeString,
) -> NtStatusRaw {
    unsafe { initialize_miniport_driver(driver_object, registry_path) }.raw()
}

#[panic_handler]
fn kernel_panic(info: &PanicInfo<'_>) -> ! {
    let line = info.location().map_or(0usize, |l| l.line() as usize);
    unsafe { KeBugCheckEx(NVWIN_PANIC_BUGCHECK, line, 0, 0, 0) }
}
