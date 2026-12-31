# Windows Kernel & WDK Compatibility Guide

## Target OS & WDDM Levels

- **Primary test target:** Windows 11 24H2/25H2+ x64 (Build `26100` / `26300`), WDDM 3.2 (`FeatureScore = CF`).
- **Minimum supported target:** Windows 10 x64 **build `19041`** (20H1), AMD64 (`x86_64-pc-windows-msvc`), WDDM 2.7+. The image imports `ExAllocatePool2`, which `ntoskrnl.exe` only exports from build `19041`; on `17763`–`18363` (including Windows Server 2019 / LTSC 2019) the driver cannot load even where the INF offers it. See [#711](https://github.com/nvdriver/nvdriver-windows/issues/711) for the export-table evidence and [#707](https://github.com/nvdriver/nvdriver-windows/pull/707) for aligning the INF offer floor.

## Pure-Rust `.sys` Build Without C/C++

`kernel-wddm` compiles directly to a native Windows kernel-mode PE32+ image (`nvdriver_wddm.sys`) using `rustc 1.100.1` + `lld-link` / MSVC `link.exe`:

- Linker flags enforced by `kernel-wddm/build.rs` and `tools/build_sys.ps1`:
  - `/SUBSYSTEM:NATIVE`
  - `/DRIVER`
  - `/ENTRY:DriverEntry`
  - `/NODEFAULTLIB`
  - `/INTEGRITYCHECK` (`FORCE_INTEGRITY`, required by Windows x64 KMCS / HVCI)
  - `/DYNAMICBASE` + `/HIGHENTROPYVA` + `/NXCOMPAT`
  - `/MERGE:.edata=.rdata`
- Codegen hygiene:
  - `#![no_std]`, `panic = "abort"`, `overflow-checks = true`
  - Windows x64 `.pdata` unwind metadata retained (required by the Windows x64 kernel ABI), while extended AVX/FMA (`-C target-feature=-avx,-avx2,-fma`), x87, and scalar/vector FP arithmetic are forbidden and verified absent by `tools/check_kernel_module.py`

## WDK Import Library Resolution

`kernel-wddm/build.rs` checks for WDK kernel libraries in `C:\Program Files (x86)\Windows Kits\10\Lib\<ver>\km\x64\`:
- **When WDK is installed:** links against WDK `ntoskrnl.lib`, `hal.lib` (and optionally `displib.lib` when enabled via feature `wdk-displib`).
- **When only Windows SDK + LLVM/MSVC are installed (current bootstrap host):** automatically generates clean import libraries (`ntoskrnl.lib`, `hal.lib`) from `kernel-wddm/defs/*.def` using `llvm-dlltool` (or MSVC `lib.exe`) into `OUT_DIR`.

## Test-Signing & VM Bring-Up

- Live kernel testing **must** run inside an isolated VFIO Windows VM (VirtIO primary display, RTX 5090 passed through as secondary PCIe GPU).
- Enabling test-signing (`bcdedit /set testsigning on`) and installing the test cert/INF are manual operator steps documented in `tools/test_sign.ps1` — agents must never alter host boot configuration without explicit user approval.
