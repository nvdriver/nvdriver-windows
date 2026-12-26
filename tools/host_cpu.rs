//! Windows x64 user-mode counter inputs to the same CPU model as StartDevice.
#[path = "../kernel-wddm/src/cpu_sample.rs"]
mod cpu_sample;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
    fn QueryPerformanceFrequency(hz: *mut i64) -> i32;
    fn GetActiveProcessorCount(group: u16) -> u32;
}

pub fn capture() -> nv_win_core::rmapi::cpu::CpuInfo {
    let mut hz = 0i64;
    // SAFETY: output points at an initialized LARGE_INTEGER of the correct size.
    let ok = unsafe { QueryPerformanceFrequency(&mut hz) };
    if ok == 0 || hz <= 0 {
        hz = 0;
    }
    // SAFETY: ALL_PROCESSOR_GROUPS, no caller buffer.
    let active = unsafe { GetActiveProcessorCount(u16::MAX) };
    // SSE2 is part of the Windows x64 ABI. No privileged register access.
    cpu_sample::capture(active, cfg!(target_feature = "sse2"), || {
        let mut ticks = 0i64;
        // SAFETY: QPC writes exactly one LARGE_INTEGER.
        if unsafe { QueryPerformanceCounter(&mut ticks) } == 0 {
            return (0, 0);
        }
        (ticks as u64, hz as u64)
    })
}

// OS memory capacity in bytes. No adapter access.
#[repr(C)]
struct MemoryStatus {
    length: u32,
    load: u32,
    total_physical: u64,
    rest: [u64; 6],
}
const _: () = assert!(std::mem::size_of::<MemoryStatus>() == 64);
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
}
pub fn physical_bytes() -> Option<u64> {
    let mut status = MemoryStatus {
        length: 64,
        load: 0,
        total_physical: 0,
        rest: [0; 6],
    };
    // SAFETY: x64 sysinfoapi.h MEMORYSTATUSEX, complete writable buffer.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.total_physical != 0).then_some(status.total_physical)
}
