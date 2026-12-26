# Bare-metal bring-up report: RTX 4060 (AD107), RTX 3050 6GB (GA107), RTX PRO 4000 Blackwell (GB203)

Reported by Soroosh Hedayat (GitHub: AcidSecs), VectorNine Systems Inc. and Acid Secs Productions Inc. Work is still in progress.

Kept for the GitHub report. Times are Toronto time, 2026-12-21.

## Machine
- Windows 11 Pro Insider build 26320, bare metal (no VM). Monitor on onboard Intel UHD 770.
- Test signing on (active after reboot), Secure Boot off, BitLocker off.
- RTX 4060 8 GB, PCI 10de:2882, bus 01:00.0 (AD107)
- RTX PRO 4000 Blackwell 24 GB, PCI 10de:2c34, bus 02:00.0 (GB203)
- RTX 3050 6 GB, PCI 10de:2584, bus 0B:00.0, on OCuLink (GA107)
- Stock driver before the test: 617.42 / 32.0.16.1742.

## Baseline on the stock driver (08:10)
llama-bench, Qwen2.5-0.5B Q4_K_M, -ngl 99 -p 512 -n 128 -r 3
- 4060: pp512 24,040 t/s, tg128 396
- 3050: pp512 10,881, tg128 253
- Blackwell: pp512 41,228, tg128 466

## v0.2.0 release (20.0.16.2171)
- MSI install failed with error 1603: its custom action passes -PackageDir with a trailing backslash. The zip's install_driver.ps1 worked.
- None of the three device IDs are in the INF; bound by hand (Have Disk, Let me pick).
- Before reboot: Code 52 (test signing saved but not active until reboot).
- After reboot: 4060 status OK; 3050 Code 43; Blackwell Code 54, flapping.
- Kernel-PnP Device Management log: 4060 and Blackwell both "reported to be failing" plus platform-level device reset in the same second, about every 19 s.
- nvidia-smi showed one device named "RTX 5090" with no memory figures. CUDA: "no CUDA-capable device is detected".
- 4060 disabled by hand: Blackwell icon clean, but log still showed fail + reset about every 8 s. 3050 also disabled: same.

## Build from source, commit 975267d (20.0.16.2508), installed 09:35
- Build needs lib.exe (or llvm-dlltool) on PATH for kernel-wddm/build.rs; fixed by adding the MSVC Hostx64\x64 folder to PATH.
- install_driver.ps1 -BuildFromSource stops at validate gate 6/6: llvm-objdump not found. Worked around with package_driver.ps1 -Sign then install_driver.ps1 -PackageDir target\package.
- Added to packaging\inf\nvdriver_wddm.inf: DEV_2C34, DEV_2882, DEV_2584 (same install section).
- Result: 4060 Code 0, steady, Task Manager shows it with 8.0 GB dedicated memory. 3050 Code 43. Blackwell Code 43 (reset loop mostly gone).
- CUDA error changed to "failed to initialize CUDA: invalid argument".
- nvidia-smi: "Unable to determine the device handle for GPU0: 0000:01:00.0: Unknown Error".
- Windows session logged out once during the driver swap.

## Same commit, INF names fixed (INF version 20.0.16.2509), installed 09:44
- Own model names for the three cards. Same driver file.
- 4060 Code 0; 3050 Code 43; Blackwell Code 43.
- llama-bench on the 4060: CUDA init "invalid argument", fell back to CPU (pp512 991, tg128 124). No GPU numbers yet.

## Still to do
- Capture DbgPrint startup trace (DebugView, kernel capture) for the 3050 and Blackwell Code 43 and for the 4060 CUDA init failure.
- Test with the UEFI unlocker stick absent (the 4060 was unlocked before this boot).
## First DbgPrint trace on 2509 (09:46) - file trace_2509_first_2026-12-21.log
- 4060: "StartDevice probed boot0=0x197000a1 chip_id=0x197 arch=7" (passes).
- 3050 and Blackwell: "StartDevice probe failed nv=0x56" (not supported).
- Cause: src/nvidia/src/hardware.rs device table has 0x2882 but not 0x2584 or 0x2c34.

## FIX 1 - build 2510 (09:50): two table entries added in hardware.rs
- 0x2584 "NVIDIA GeForce RTX 3050", ArchFamily::Ampere, Route::BothGsp (copy of 0x2582).
- 0x2c34 "NVIDIA RTX PRO 4000 Blackwell", ArchFamily::Blackwell2, Route::FirmwarePolicy (copy of 0x2c02).
- Result: 3050 now Code 0 and visible in Task Manager. 4060 Code 0. Blackwell now passes the probe (boot0=0x1b3000a1 chip_id=0x1b3 arch=9) but still ends in Code 43; its next failing step is not in the trace yet.
- Trace file: trace_2510_2026-12-21.log. 3050 probe line: boot0=0xb77000a1 chip_id=0x177 arch=5.

## Open problem A - CUDA "invalid argument" on the working cards
- Trace: QueryAdapterInfo(type=0, out=50616) -> 0xc000000d, repeated.
- dxgk.rs accepts only UMDRIVERPRIVATE sizes for the 582 and 621 branches. This PC's NVIDIA user-mode files are 32.0.16.1742 (617.42), which ask for 50616 bytes.
- Plan: stage NVIDIA's 621.47 package in the DriverStore (user-mode files only) and re-run the installer's UMD wiring.

## Open problem B - Blackwell (GB203, 0x2c34) Code 43 after a clean probe

## 09:58-10:05 follow-up (no admin steps)
- NVIDIA 621.47 package downloaded from us.download.nvidia.com (988 MB, signature valid) and Display.Driver extracted to B:\B Drive\nvdriver-build\nvidia-621.47.
- package_driver.ps1 (Find-LocalUmdPackage) requires the DriverStore package to match the nvapi64.dll / nvapi.dll loaders in System32 and SysWOW64, so only staging 621.47 is not enough: the whole 621.47 stock driver has to be installed first (it also replaces nvcuda in System32), then nvdriver bound again.
- The driver's own log is flushed to C:\Windows\Temp\nvwin_klog.txt (admin read) and is readable through \\.\NvAdminDevice IOCTL 0x08DE00F0. Not read yet; it should show the Blackwell's failing step.

## 10:00 driver log (nvwin_klog_2510.txt)
- Blackwell 0x2c34: ProbeOK, then GspNoFw a=0xc0000034 (firmware file not found), GspFail a=0x57 b=0xc000009a, RemoveDevice. gsp_session.rs try_start_live is written for GB202 (bootloader_gb202.bin, fmc_gb202.bin).
- 4060/3050: RootFail after SetRootPT; QaiErr b=0xc5b8 c=0xc000000d (the 617.42 user-mode size).

## 10:01-10:21 stock 621.47, crash, and unlocker result
- Installed NVIDIA 621.47 (32.0.16.2147) silently; it bound the 4060 and 3050 (the GeForce package does not list the RTX PRO 0x2c34, which stayed on nvdriver 2510, Code 43).
- Stock 621.47, before reboot (4060 unlock lost after the earlier driver resets): 4060 pp512 4,565 / tg128 397; 3050 pp512 10,887 / tg128 235.
- 10:14: started install of nvdriver build 2511 packaged with -StageHostUmdData (621.47 user-mode files). Windows bugchecked: 0x0000010e (0xb, 0xffffb78cdce51380, 0xffffffffc00000bb, 0xffffe281bb4d9000) VIDEO_MEMORY_MANAGEMENT_INTERNAL. Dump: C:\WINDOWS\Minidump\122126-25406-01.dmp. After reboot the 4060 and 3050 are still on stock 621.47.
- Reboot through nv-uefi-unlocker v2.1.9 stick with ga102 assets added, no pin file: 4060 (10de:2882) SS0=0x88888888 SS1=0x8; 3050 (10de:2584, GA107) SS0=0x88888888 SS1=0x8, transaction complete; 0x2c34 skipped (no asset family). The 3050 pass took about 4 minutes (selector at 82 s, final at 271 s) and the screen sat at the RECONNECT step.
- Stock 621.47 after the unlock boot: 4060 pp512 24,219 / tg128 398; 3050 pp512 11,076 / tg128 254.
