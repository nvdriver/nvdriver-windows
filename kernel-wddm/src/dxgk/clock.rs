//! Clock calibration for the single GB202 member. A mapped BAR and adapter
//! remain owned by the caller for the duration of this synchronous DDI.
use super::{MappedBar0, WddmAdapterContext};
use crate::nt;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use nv_win_core::{
    gpu::{
        clock::{Adapter, Field, Member, Port, Register},
        MmioAccess,
    },
    wddm_state::SCHEDULER_NODES,
};

// Nonpaged diagnostic storage. Avoid invoking pageable tracing at CLOCK_LEVEL.
pub(super) struct Diagnostics {
    assertions: AtomicU32,
    last: AtomicU64,
}
struct Kernel<'a> {
    bar: &'a MappedBar0,
    diagnostic: &'a Diagnostics,
    output: *mut u8,
}
impl Port for Kernel<'_> {
    fn level(&mut self) -> u8 {
        unsafe { nt::KeGetCurrentIrql() }
    }
    fn raise(&mut self, to: u8) -> u8 {
        unsafe { nt::KfRaiseIrql(to) }
    }
    fn restore(&mut self, previous: u8) {
        unsafe { nt::KeLowerIrql(previous) }
    }
    fn counter(&mut self) -> (u64, i64) {
        let mut frequency = 0;
        (
            unsafe { nt::KeQueryPerformanceCounter(&mut frequency) } as u64,
            frequency,
        )
    }
    fn timestamp(&mut self) -> u64 {
        unsafe { nt::KeQueryPerformanceCounter(core::ptr::null_mut()) as u64 }
    }
    fn read(&mut self, _member: u32, reg: Register) -> u32 {
        match reg {
            Register::LegacyHigh | Register::LegacyLow => self.bar.read32(0x9000 + reg.offset()),
            // No secondary binding is advertised by this provider.
            Register::MemberHigh | Register::MemberLow => u32::MAX,
        }
    }
    fn report(&mut self, category: u32, reason: u32) {
        self.diagnostic
            .last
            .store((u64::from(category) << 32) | u64::from(reason), Relaxed);
    }
    fn assert_failed(&mut self) {
        self.diagnostic.assertions.fetch_add(1, Relaxed);
    }
    fn store(&mut self, field: Field, value: u64) {
        // DXGK_GPUCLOCKDATA has three consecutive QWORDs before Flags.
        unsafe {
            self.output
                .add(field as usize * 8)
                .cast::<u64>()
                .write_unaligned(value);
        }
    }
}

/// # Safety
/// The WDDM caller supplies writable DXGK_GPUCLOCKDATA for this call.
pub(super) unsafe fn calibrate(
    ctx: &WddmAdapterContext,
    node: u32,
    engine: u32,
    output: *mut u8,
) -> i32 {
    let bar = &ctx.bar0_map;
    let root = Member {
        cache: &ctx.clock_cache,
        legacy: bar.contains32(0x9400) && bar.contains32(0x9410),
        secondary: false,
        use_secondary: false,
        force: false,
        interval_ms: 100,
    };
    let adapter = Adapter {
        emulator: ctx.emulator,
        emulator_override: ctx.emulator_clock,
        nodes: SCHEDULER_NODES,
        root,
        linked: None,
    };
    adapter
        .calibrate(
            &mut Kernel {
                bar,
                diagnostic: &ctx.clock_diagnostics,
                output,
            },
            node,
            engine,
        )
        .raw()
}
