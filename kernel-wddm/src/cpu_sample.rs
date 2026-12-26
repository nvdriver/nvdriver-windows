//! Read-only x86-64 boundary shared by StartDevice and the Windows lab tools.
//! The caller supplies the Windows active count and performance counter.
use core::arch::x86_64::{__cpuid_count, _rdtsc};
use nv_win_core::rmapi::cpu::{measure_mhz, CpuInfo};

/// Capture at StartDevice. All sixteen signatures use subleaf zero.
#[inline(never)]
pub fn platform() -> nv_win_core::rmapi::virtualization::Platform {
    nv_win_core::rmapi::virtualization::Platform::discover(|leaf| {
        let cpu = __cpuid_count(leaf, 0);
        [cpu.eax, cpu.ebx, cpu.ecx, cpu.edx]
    })
}

#[inline(never)]
pub fn capture(active: u32, os_fxsave: bool, counter: impl FnMut() -> (u64, u64)) -> CpuInfo {
    let features = __cpuid_count(1, 0);
    let mut xcr0 = 0u32;
    if features.ecx & (1 << 27) != 0 {
        // SAFETY: CPUID.OSXSAVE confirms XGETBV is enabled. Read only XCR0.
        unsafe {
            core::arch::asm!("xgetbv",in("ecx") 0u32,out("eax") xcr0,out("edx") _,options(nomem,nostack,preserves_flags))
        };
    }
    let mhz = if features.edx & 16 != 0 {
        // SAFETY: CPUID.TSC was checked above, and the two supported
        // Windows x64 environments permit timestamp reads.
        measure_mhz(counter, || unsafe { _rdtsc() } as u32)
    } else {
        0
    };
    CpuInfo::detect(
        |leaf, index| {
            let v = __cpuid_count(leaf, index);
            [v.eax, v.ebx, v.ecx, v.edx]
        },
        active,
        os_fxsave,
        xcr0 as u64,
        mhz,
    )
}
