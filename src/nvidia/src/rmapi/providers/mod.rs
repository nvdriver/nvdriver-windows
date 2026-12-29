//! Producers of the state the information controls read.
//!
//! Each module reproduces what one original routine leaves in an object, from registers the
//! driver reads and from tables of the original, so that a control handler in
//! `rmapi::gpu` formats values this driver produced itself.
//!
//! | module | original producer | consumed by |
//! |---|---|---|
//! | `class_db` | `gpuConstructEngineTable`, `gpuBuildClassDB` `_nv030181rm`, the missing-engine sweep of `gpuStatePreInit` `_nv031220rm` | 0x800292 |
//! | `kernel_bus` | `kbusGetDeviceCaps` `_nv039407rm` | 0x801402 |
//! | `bif` | the OBJBIF capability words at +0xbf0 | 0x2080182a |
//! | `kernel_rc` | `krcWatchdogChangeState` `_nv042163rm` | 0x2080220c, 0x20802210 |
//! | `nvdec_caps` | the decoder capability table `_nv018405rm` | 0x801c01, 0x801c02 |
//! | `nvlink` | none: the DLPL counters behind `_nv047333rm` | 0x20803050 |
//! | `tmr` | `tmrGetTimeEx_GM107` `_nv059597rm` | 0x20800403 |
//! | `kernel_graphics` | GR static info of `kgraphicsLoadStaticInfo_KERNEL` (the SM issue throttle list) | 0x2080123d |
//! | `kernel_ce` | the copy-engine class update `_nv019120rm` of KernelCE StateLoad, `gpuUpdateEngineTable` `_nv031235rm` | 0x20800170 |
pub mod bif;
pub mod class_db;
mod class_db_gp100;
mod class_db_gp104;
pub mod class_db_gv100;
pub mod kernel_bus;
pub mod kernel_ce;
pub mod kernel_graphics;
pub mod kernel_rc;
pub mod nvdec_caps;
pub mod nvlink;
pub mod tmr;

use crate::rmapi::status;
use nv_win_abi::NvStatus;

/// Minimal BAR0 register access surface required by hardware-backed provider controls.
pub trait Bar0Engine {
    fn read_bar0(&mut self, gpu: u32, reg: u32) -> Result<u32, NvStatus>;
    fn write_bar0(&mut self, gpu: u32, reg: u32, value: u32) -> Result<(), NvStatus>;
}

/// Minimal PTIMER + CPU clock correlation surface required by `rmapi::providers::tmr`.
pub trait TimerEngine {
    fn read_ptimer_checked(&mut self, _gpu: u32) -> Result<u64, NvStatus> {
        Err(status::NOT_SUPPORTED)
    }

    fn cpu_clock(&mut self, _clock: u8) -> Option<u64> {
        None
    }
}

/// Thin adapter exposing `&mut dyn rmapi::channel::Engine` as `Bar0Engine` / `TimerEngine`.
pub struct EngineBridge<'a>(pub &'a mut dyn crate::rmapi::channel::Engine);

impl Bar0Engine for EngineBridge<'_> {
    fn read_bar0(&mut self, gpu: u32, reg: u32) -> Result<u32, NvStatus> {
        self.0.read_bar0(gpu, reg)
    }

    fn write_bar0(&mut self, gpu: u32, reg: u32, value: u32) -> Result<(), NvStatus> {
        self.0.write_bar0(gpu, reg, value)
    }
}

impl TimerEngine for EngineBridge<'_> {
    fn read_ptimer_checked(&mut self, gpu: u32) -> Result<u64, NvStatus> {
        self.0.read_ptimer_checked(gpu)
    }

    fn cpu_clock(&mut self, clock: u8) -> Option<u64> {
        self.0.cpu_clock(clock)
    }
}
