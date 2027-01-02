# nvdriver-windows — The Official Unofficial NVIDIA Windows Driver

<p align="center">
  <a href="https://github.com/nvdriver/nvdriver-windows/releases/download/v0.3.0/nvdriver-windows-v0.3.0-win64.msi">
    <img src="https://img.shields.io/badge/Download_Windows_Installer-v0.3.0_(.msi)-76B900?style=for-the-badge&logo=windows&logoColor=white" alt="Download Windows Installer (.msi)" />
  </a>
  <a href="https://github.com/nvdriver/nvdriver-windows/releases/tag/v0.3.0">
    <img src="https://img.shields.io/badge/GitHub_Release-v0.3.0_Alpha-blue?style=for-the-badge&logo=github" alt="GitHub Release v0.3.0" />
  </a>
  <a href="https://github.com/nvdriver/nvdriver-windows/releases/download/v0.3.0/nvdriver-windows-v0.3.0-win64.zip">
    <img src="https://img.shields.io/badge/Portable_Zip-v0.3.0_(.zip)-555555?style=for-the-badge" alt="Download Portable Zip" />
  </a>
</p>

> **Direct Download (64-bit Windows 10 / 11):** **[`nvdriver-windows-v0.3.0-win64.msi`](https://github.com/nvdriver/nvdriver-windows/releases/download/v0.3.0/nvdriver-windows-v0.3.0-win64.msi)** · [All Release Assets & SHA-256 Checksums](https://github.com/nvdriver/nvdriver-windows/releases/tag/v0.3.0) · [Quick Install & Rollback Guide](#quick-install)

<img width="1376" height="768" alt="nvdriver-windows - The Official Unofficial NVIDIA Windows Driver" src="assets/hero.jpg" />

> **Platform:** This is the **Windows** driver repository. For Linux, see **[`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver)**.

**A 100% Rust (`#![no_std]`), clean-room, open-source NVIDIA WDDM kernel-mode driver (`nvdriver_wddm.sys`) for Windows — built on the architecture and hardware research of [`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver).**

## Mission

We are working toward two goals. **Neither is achieved yet.**

1. **Parity.** Our goal is that everything the stock NVIDIA driver can do on your card, this driver does, at the same speed: every feature stock enables, and every benchmark, measured against stock on the same machine. Until then, each gap in capability or performance is a tracked defect.
2. **Unlocks.** Our goal is to find where NVIDIA's driver holds your hardware back by policy rather than by physics (a feature switched off, a function restricted, performance capped), document exactly what is locked and how, and enable it. The card you bought should do everything its silicon can do. That includes overclocking: control of the performance settings (voltage, clocks, power and the rest) belongs to the user, beyond the ranges stock allows, with a safety shutdown kept in place to prevent hardware damage.

Parity comes first: an unlock is only worth having on a driver that already matches stock.

**Where we are today.** Not at parity: see the [paired benchmarks](#paired-benchmarks-nvdriver_wddmsys-vs-stock-nvidia-62147) for measured performance against stock and the [open issues](https://github.com/nvdriver/nvdriver-windows/issues) for missing capabilities. The restrictions targeted and lifted so far are listed in [docs/PARITY_AND_UNLOCKS.md](docs/PARITY_AND_UNLOCKS.md); that inventory is incomplete.

> **Project Status: Alpha Release ([`v0.3.0`](https://github.com/nvdriver/nvdriver-windows/releases/tag/v0.3.0), `20.0.16.2511`; `main` is at `20.0.16.2552`), installable (`.msi`), measured on one RTX 5090**
> `nvdriver_wddm.sys` is **installable today** via our standard Windows Installer (**`.msi`**) or PowerShell installer ([`tools/install_driver.ps1`](tools/install_driver.ps1)). It is measured on an NVIDIA GeForce RTX 5090 (`GB202`) in a KVM/VFIO guest, where it runs **D3D12 and D3D11 games and benchmarks** (Cyberpunk 2077 2.51, Black Myth: Wukong, 3DMark Steel Nomad and Solar Bay Extreme with DXR ray tracing, Togges, Untitled Goose Game, Wobbly Life) and DirectML inference, with the same Direct3D 12 feature tiers as stock (feature level 12_2, shader model 6.8, DXR 1.2).
>
> **Honest alpha caveats.** A capability sweep run on both drivers ([results](docs/capsweep/2026-12-23/DIFF.md), 2026-12-23) passes 92 checks on `nvdriver_wddm.sys` against 135 on stock. Not working:
> - **NVENC and NVDEC**: session creation fails with an error ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)).
> - **Vulkan** device creation ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)), **OpenGL** framebuffer objects ([#159](https://github.com/nvdriver/nvdriver-windows/issues/159)), hardware **video decode** through Direct3D ([#160](https://github.com/nvdriver/nvdriver-windows/issues/160), [#161](https://github.com/nvdriver/nvdriver-windows/issues/161)), **NVAPI** ([#158](https://github.com/nvdriver/nvdriver-windows/issues/158)) and **DLSS** ([#129](https://github.com/nvdriver/nvdriver-windows/issues/129)).
> - **Hardware-accelerated GPU scheduling** ([#153](https://github.com/nvdriver/nvdriver-windows/issues/153): completion by interrupt exists behind a trial switch, off by default; hardware queues are in progress) and **idle power management** ([#154](https://github.com/nvdriver/nvdriver-windows/issues/154)); several `nvidia-smi` / NVML fields ([#155](https://github.com/nvdriver/nvdriver-windows/issues/155), [#156](https://github.com/nvdriver/nvdriver-windows/issues/156), [#157](https://github.com/nvdriver/nvdriver-windows/issues/157)).
> - **Long sessions are not proven.** A GPU hang now ends in a driver reset instead of a bugcheck, and channel slots are reused from `20.0.16.2542` on (1,000 create and release rounds pass; [#170](https://github.com/nvdriver/nvdriver-windows/issues/170) stays open for the points not yet compared with stock), but no soak test and no fault injection beyond the forced hang have run yet.
> - GPU-bound workloads reach 86–89% of the stock driver's frame rate ([paired benchmarks](#paired-benchmarks-nvdriver_wddmsys-vs-stock-nvidia-62147)).
> - Bare-metal HDMI/DP monitor output and GPUs other than `GB202` are not verified. See [Known Limitations](#known-limitations) and the [hardening plan](harden-plan.md).

---

## Paired Benchmarks: `nvdriver_wddm.sys` vs. Stock NVIDIA `621.47`

Four built-in, deterministic benchmarks, each run on **both kernel drivers on the same machine**: a physical **NVIDIA GeForce RTX 5090 (`GB202`, 32 GiB)** passed through to a Windows 11 Pro x64 guest (KVM/VFIO, Ryzen 9 9950X, 16 vCPU, 16 GiB). Both drivers use the same NVIDIA user-mode driver (`621.47`), the same settings files and the same single 1920×1080 60 Hz display, so the kernel driver is the only variable. Every number is the median of three scored runs after one discarded warm-up. Neither driver produced a TDR, a display error or an application error during the runs.

<p align="center">
  <img src="assets/bench-paired-2540.svg" width="880" alt="Paired benchmark results: nvdriver_wddm.sys 20.0.16.2540 relative to stock NVIDIA 621.47 on an RTX 5090" />
</p>

| Benchmark | API · what limits it | Stock NVIDIA `32.0.16.2147` | `nvdriver_wddm.sys` `20.0.16.2540` | nvdriver / stock |
|---|---|---:|---:|:---:|
| **Cyberpunk 2077 2.51** | D3D12 · CPU-bound (~70 FPS) | 68.68 FPS (1% low 56.15) | **70.98 FPS** (1% low 58.07) | **1.03×** |
| **Black Myth: Wukong** | UE5 D3D12 · GPU-bound | 122 FPS (5th pct 109) | **109 FPS** (5th pct 97) | **0.89×** |
| **3DMark Steel Nomad** | D3D12 · GPU-bound | 142.35 FPS (1% low 121.93) · score 14,235 | **126.83 FPS** (1% low 112.32) · score 12,683 | **0.89×** |
| **3DMark Solar Bay Extreme** | D3D12 + DXR · GPU-bound, ray tracing | 360.97 FPS (1% low 252.30) · score 51,619 | **309.05 FPS** (1% low 265.33) · score 44,193 | **0.86×** |

**How to read this.** Where the CPU sets the frame rate (Cyberpunk 2077 at these settings), the pure-Rust driver is level with stock or slightly ahead (1.03×). Where the GPU sets it, nvdriver currently delivers 89% of stock in rasterization and 86% in the ray-traced test. Stock is measured as users run it, with hardware-accelerated GPU scheduling on (its default on this card); nvdriver does not offer that yet. Two differences from stock have been found and removed so far: compressible page kinds (`20.0.16.2520`: depth, MSAA and blending cost level with stock) and upload heaps placed in video memory through the BAR1 CPU host aperture instead of system memory (`20.0.16.2530`: Wukong 101 to 110 FPS). **The cause of the GPU-bound gap is not named yet.** Measured and ruled out on Steel Nomad with same-boot A/B runs (builds `2543` to `2551`): translation-cache invalidates in the submission path, the cache attribute of system-memory pages, completion by interrupt instead of polling (1.4% slower, at 3% of the completion thread's CPU time), the graphics clock (nvdriver's is higher, at the same 575 W) and stock's timeslices. Every single-function GPU probe under sustained load is at 0.98 to 1.06 of stock; the one measured deficit is compute running beside graphics (0.06 to 0.37 of stock). What remains is how concurrent queues are scheduled: hardware queues and one channel group per context, which is the work in progress. Details are in [the register traces](perf/traces/2026-12-24-steel-nomad-bar0/README.md) and [#131](https://github.com/nvdriver/nvdriver-windows/issues/131). Settings, per-run values, spreads, driver hashes and the method are in [perf/scoreboard.md](perf/scoreboard.md).

Every screenshot below was captured during the warm-up run of that benchmark on `nvdriver_wddm.sys` `20.0.16.2540`. The build on `main` is `20.0.16.2552`. The same suite repeated on `20.0.16.2550` was level with the table (Cyberpunk 69.53 FPS, Wukong 109 FPS, Steel Nomad 12,730, Solar Bay Extreme 44,132); Cyberpunk varies by about 1 FPS between cold boots of one build, and alternating cold boots of `2551` and `2542` showed no regression (70.80 against 69.94 FPS). `2552` differs from `2550` only by review fixes and has quick runs only (Cyberpunk 70.24 FPS, Steel Nomad 12,813).

| **Cyberpunk 2077 2.51** · D3D12 · 1080p High | **Black Myth: Wukong** · UE5 D3D12 · 1080p Cinematic |
|---|---|
| [![Cyberpunk 2077 built-in benchmark running on nvdriver_wddm.sys 20.0.16.2540 (RTX 5090)](assets/bench-cyberpunk-2540.jpg)](assets/bench-cyberpunk-2540.jpg) | [![Black Myth: Wukong Benchmark Tool running on nvdriver_wddm.sys 20.0.16.2540 (RTX 5090)](assets/bench-wukong-2540.jpg)](assets/bench-wukong-2540.jpg) |
| **3DMark Steel Nomad** · D3D12 · 4K render | **3DMark Solar Bay Extreme** · D3D12 ray tracing |
| [![3DMark Steel Nomad running on nvdriver_wddm.sys 20.0.16.2540 (RTX 5090)](assets/bench-steel-nomad-2540.jpg)](assets/bench-steel-nomad-2540.jpg) | [![3DMark Solar Bay Extreme (DX12 ray tracing) running on nvdriver_wddm.sys 20.0.16.2540 (RTX 5090)](assets/bench-solar-bay-extreme-2540.jpg)](assets/bench-solar-bay-extreme-2540.jpg) |

**Not yet at parity with stock** (each has an issue): DLSS is not offered to games, so Wukong runs FSR on both drivers ([#129](https://github.com/nvdriver/nvdriver-windows/issues/129)); the Vulkan ICD enumerates the GPU but device creation fails, so the Vulkan variant of Solar Bay Extreme (stock: 50,552) cannot run yet ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)); used-VRAM, clock and version reporting differ ([#132](https://github.com/nvdriver/nvdriver-windows/issues/132)).

---

## Quick Install

Needs 64-bit Windows 10 version 2004 (build 19041) or later, or Windows 11.

### Option A — Windows Installer (`.msi`) (Recommended · No WDK Required)

1. Enable Windows Test-Signing (required for pre-WHQL alpha builds; requires Secure Boot disabled in UEFI) and reboot once:
   ```powershell
   bcdedit /set testsigning on
   ```
2. Download and double-click **`nvdriver-windows-v0.3.0-win64.msi`** from [GitHub Releases](https://github.com/nvdriver/nvdriver-windows/releases).
   The Windows Installer wizard trusts `nvdriver_wddm_test.cer`, installs `nvdriver_wddm.inf` via `pnputil`, wires your local Windows DriverStore NVIDIA UMD paths (without redistributing any proprietary binaries), and registers in **Windows Settings → Apps**.

To roll back cleanly to the stock NVIDIA driver at any time, simply uninstall **`nvdriver-windows`** from **Windows Settings → Apps** (or run `msiexec /x nvdriver-windows-v0.3.0-win64.msi`).

### Option B — Portable Zip & PowerShell Installer

1. Download and extract **`nvdriver-windows-v0.3.0-win64.zip`** from [GitHub Releases](https://github.com/nvdriver/nvdriver-windows/releases).
2. Open **PowerShell as Administrator** in the extracted folder and run:
   ```powershell
   .\install_driver.ps1
   ```
   To roll back: `.\install_driver.ps1 -Uninstall`

### Option C — Build & Install from Source

Requires Rust (`x86_64-pc-windows-msvc`), LLVM/LLD, and Windows WDK `10.0.26100.0` (see [docs/INSTALL.md](docs/INSTALL.md)):

```powershell
git clone https://github.com/nvdriver/nvdriver-windows.git
cd nvdriver-windows
.\tools\install_driver.ps1 -BuildFromSource
```

In a disposable Windows test VM, the source installer stages local UMD data in a private temporary directory. When the installed NVIDIA driver uses separate NVAPI loaders, the local package includes the matching signed 32-bit and 64-bit implementations from the same DriverStore directory. Keep this package on that machine. The default `tools/package_driver.ps1` build excludes those files.

After validating the SYS, run `tools/test_package_driver.ps1` to check staging and clean restaging with WDK Inf2Cat. This test does not install a driver.

---

## Measured Capabilities: `nvdriver_wddm.sys` vs. Stock NVIDIA `621.47`

One capability sweep ([`tools/capsweep`](tools/capsweep/)), run unchanged on both drivers on the same RTX 5090 in the same VM on 2026-12-23. Each check records pass or fail with its evidence; full results and the per-capability diffs are in [docs/capsweep/2026-12-23](docs/capsweep/2026-12-23/DIFF.md). Counts are checks passed out of checks defined for the group. The nvdriver column is the full sweep on `20.0.16.2537`, repeated unchanged on `20.0.16.2540`; on `20.0.16.2541` the CUDA, OpenCL, Direct3D 12 and Direct3D 11 groups were re-run with the same result.

| Area | Stock `621.47` | `nvdriver_wddm.sys` `20.0.16.2537` to `2541` |
|---|---|---|
| **Direct3D 12** (feature level 12_2, shader model 6.8, DXR 1.2, mesh shaders, VRS, compute) | 16 / 16 | **16 / 16**, same evidence |
| **Direct3D 11** (device, compute) | 3 / 3 | **3 / 3** |
| **DirectML** (ONNX Runtime, GPU adapter, compared with CPU) | 3 / 3 | **3 / 3** |
| **Vulkan 1.4** | 20 / 20 | 18 / 20: enumeration and extension sets equal; `vkCreateDevice` fails ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)) |
| **OpenGL 4.6** | 4 / 4 | 3 / 4: context works; framebuffer object unsupported ([#159](https://github.com/nvdriver/nvdriver-windows/issues/159)) |
| **CUDA 13.5** | 6 / 6 | **6 / 6**: context, kernel launch and readback. Fixed in `2537`; earlier builds hung the GPU ([#150](https://github.com/nvdriver/nvdriver-windows/issues/150)) |
| **OpenCL 3.0** | 4 / 4 | **4 / 4** |
| **NVENC** (H.264 / HEVC / AV1, concurrent sessions) | 9 / 9, 12 of 12 sessions | 3 / 9: the encoder session fails to open with an error, no hang ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)) |
| **Video decode** (NVDEC through CUDA, D3D11, D3D12) | 15 / 15 | 4 / 15: the CUDA path queries capabilities but decoder creation fails ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)); Direct3D decodes fail ([#160](https://github.com/nvdriver/nvdriver-windows/issues/160), [#161](https://github.com/nvdriver/nvdriver-windows/issues/161)) |
| **NGX / DLSS** | 9 / 9 | 3 / 9: initialisation fails ([#129](https://github.com/nvdriver/nvdriver-windows/issues/129)) |
| **NVML / `nvidia-smi`** | 22 / 23 | 20 / 23: returns 0 with no `ERR!`; maximum clocks, encoder sessions and process lists missing ([#155](https://github.com/nvdriver/nvdriver-windows/issues/155), [#156](https://github.com/nvdriver/nvdriver-windows/issues/156), [#157](https://github.com/nvdriver/nvdriver-windows/issues/157)) |
| **NVAPI** | 17 / 18 | 3 / 4 reached: no GPU enumerated ([#158](https://github.com/nvdriver/nvdriver-windows/issues/158)) |
| **WDDM queries** (driver model, scheduling caps, perf data) | 7 / 7 testable; model 3.2, hardware scheduling on | 6 / 7: model 2.6 ([#152](https://github.com/nvdriver/nvdriver-windows/issues/152)), no hardware scheduling ([#153](https://github.com/nvdriver/nvdriver-windows/issues/153)), no idle power management ([#154](https://github.com/nvdriver/nvdriver-windows/issues/154)) |
| **Display features** (HDR, VRR, multi-monitor and eight more) | not testable on a virtual display | not testable on a virtual display |
| **Kernel hygiene gate** (`tools\validate_all.ps1`) | not applicable | **6 / 6**: `ntoskrnl.exe` + `HAL.dll` imports only, largest stack frame 984 B, no SIMD/FP instructions, `FORCE_INTEGRITY` |

Earlier releases published CUDA application results (`llama.cpp`, ONNX Runtime), NVDEC and NVENC. Those are not reproduced and stay withdrawn: CUDA contexts work again from `20.0.16.2537` (they failed the same way on `20.0.16.2520`, so the loss is older than that build), but the largest CUDA workload measured so far is a 1,048,576-element kernel over four streams, and NVENC and NVDEC do not open a session ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)).

> Historical benchmarks, early bring-up baselines, and the full behavioral parity audit live in [perf/scoreboard.md](perf/scoreboard.md), [perf/optimization_status.md](perf/optimization_status.md), and [parity.md](parity.md).

---

## Core Objectives

1. **100% Pure `#![no_std]` Rust Kernel Miniport (`nvdriver_wddm.sys`)**
   - Zero C/C++ driver code. `#![forbid(unsafe_code)]` enforced in `nv-win-abi` and `nv-win-core`.
   - Every build passes `validate_all.ps1` (6/6): `ntoskrnl.exe` + `HAL.dll` imports only, strict per-function stack frame limit (`<= 1024 B`), zero kernel-mode SIMD/FP instructions, and `FORCE_INTEGRITY`.
2. **4-Branch Wire-Protocol Parity (R580 + R620 Desktop & Datacenter)**
   - Implements the WDDM DDIs (the driver currently reports driver model 2.6 where stock reports 3.2, [#152](https://github.com/nvdriver/nvdriver-windows/issues/152)), `D3DKMTQueryAdapterInfo`, `D3DKMTEscape`, `\\.\NvAdminDevice` IOCTLs, `UMDRIVERPRIVATE` (`0xCDF8`), and GSP-RM / Pre-GSP controls spanning R580 (`582.78` / `582.99`) and R620 (`621.14` / `621.47`) Desktop and Datacenter/Tesla branches — tracked in [docs/REA_4DRIVER_PARITY_MATRIX.md](docs/REA_4DRIVER_PARITY_MATRIX.md).
3. **No Artificial Software Locks (goal, see the [Mission](#mission))**
   - The restrictions we target are listed in [docs/PARITY_AND_UNLOCKS.md](docs/PARITY_AND_UNLOCKS.md). **None is confirmed as delivered by the 2026-12-23 measurements**: NVENC cannot encode on this build, and in the tested range (12 concurrent sessions) stock did not refuse any; stock also runs in the same passthrough VM without Error 43. PCIe peer-to-peer, Resizable BAR and TCC mode have not been measured on either driver.
   - Overclocking is part of this goal: control of power, voltage and clocks beyond the ranges stock allows, as an opt-in with a safety shutdown. The map of where each limit is enforced is in [docs/PARITY_AND_UNLOCKS.md](docs/PARITY_AND_UNLOCKS.md#where-stock-enforces-its-limits), and the approved design (kernel watchdog, trial and confirmation, a second confirmation for any power limit above the 600 W connector rating) is in [docs/OVERCLOCK_DESIGN.md](docs/OVERCLOCK_DESIGN.md). **Nothing of it is implemented yet.**

---

## GPU Support Matrix

Every discrete NVIDIA GPU series this driver targets, ordered newest (Rubin) to oldest (Maxwell 1), split by silicon family and whether the card has physical display outputs.

- **Core:** WDDM kernel miniport bring-up, Pre-GSP/GSP-RM boot, `nvidia-smi`/NVML, telemetry, clocks and power
- **CUDA:** compute, PyTorch, `llama.cpp`, NVENC/NVDEC
- **Graphics:** Direct3D 11/12, DirectML/WinML, Vulkan, and OpenGL rendering
- **Display:** Windows desktop video output (WDDM VidPn, DWM, DP/HDMI/eDP, HDR, VRR/G-Sync)
- **vs. Proprietary:** measured speedup over the proprietary NVIDIA Windows driver

**Legend:** *(blank)* = target, not started · <img src="assets/dial-25.svg" width="16" height="16" alt="25%" align="absmiddle" /> **25%** = offline HAL/firmware/RM wire-protocol wired & unit-tested · <img src="assets/dial-50.svg" width="16" height="16" alt="50%" align="absmiddle" /> **50%** = active silicon bring-up · <img src="assets/dial-75.svg" width="16" height="16" alt="75%" align="absmiddle" /> **75%** = working on silicon (some dies or partial features) · <img src="assets/dial-100.svg" width="16" height="16" alt="100%" align="absmiddle" /> **100%** = verified on silicon · `n/a` = no physical video outputs.

| GPU Series | Arch / Silicon | Core | CUDA | Graphics | Display | vs. Proprietary |
|---|---|:---:|:---:|:---:|:---:|:---:|
| **Rubin Datacenter** (`GR100`) | Rubin (`GR100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Blackwell Datacenter** (`GB300`, `GB200`, `B300`, `B200`, `B100`) | Blackwell 1 (`GB100`/`GB102`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **RTX PRO Blackwell Server** (`RTX PRO 6000 Blackwell Server`) | Blackwell 2 (`GB202`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **RTX PRO Blackwell Workstation** (`6000`-`500`, Desktop & Laptop) | Blackwell 2 (`GB202`-`GB207`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce RTX 50 Series** (`5090`-`5050`, Desktop & Laptop; `GB10`) | Blackwell 2 (`GB202`-`GB207`/`GB10B`) | <img src="assets/dial-75.svg" width="16" height="16" alt="75%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-50.svg" width="16" height="16" alt="50%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *RTX 5090: 1.02× CPU-bound, 0.86–0.89× GPU-bound* |
| **Hopper Datacenter** (`GH200`, `H200`, `H100`, `H800`, `H20`) | Hopper (`GH100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Ada Datacenter Headless** (`L20`, `L4`, `L2`) | Ada (`AD104`/`AD107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Ada Workstation & Display Datacenter** (`L40S`, `L40`, `RTX 6000`-`500 Ada`) | Ada (`AD102`-`AD107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce RTX 40 Series** (`4090`-`4050`, Desktop & Laptop) | Ada (`AD102`-`AD107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **Ampere Datacenter HBM** (`A100`, `A800`, `A30`) | Ampere (`GA100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Ampere Datacenter PCIe Headless** (`A16`, `A10`, `A10G`, `A2`) | Ampere (`GA102`/`GA107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Ampere Workstation & Display Datacenter** (`A40`, `RTX A6000`-`A400`) | Ampere (`GA102`-`GA107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce RTX 30 Series** (`3090 Ti`-`3050`, `RTX 2050`/`MX570`) | Ampere (`GA102`-`GA107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **Ampere Mining** (`CMP 170HX`, `90HX`, `70HX`) | Ampere (`GA100`/`GA102`/`GA104`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Tesla T4** | Turing (`TU104`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Quadro RTX / TITAN RTX / T-Series** (`RTX 8000`-`3000`, `T1200`-`T400`) | Turing (`TU102`-`TU117`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce RTX 20 Series** (`2080 Ti`-`2060`, Desktop & Laptop) | Turing (`TU102`-`TU106`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce GTX 16 Series** (`1660 Ti`-`1630`, Desktop & Laptop; `MX550`/`MX450`) | Turing (`TU116`-`TU117`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **Turing Mining** (`CMP 50HX`, `40HX`, `30HX`) | Turing (`TU102`/`TU106`/`TU116`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Tesla V100** (`SXM2`, `SXM3`, `PCIe 16GB/32GB`, `V100S`) | Volta (`GV100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Quadro GV100 / TITAN V** | Volta (`GV100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **CMP 100-210** | Volta (`GV100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Tesla P100** (`SXM2`, `PCIe 12GB/16GB`) | Pascal (`GP100`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Tesla P40 / P6 / P4** | Pascal (`GP102`/`GP104`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Quadro Pascal & TITAN** (`Quadro GP100`, `P6000`-`P400`, `TITAN Xp`, `TITAN X`) | Pascal (`GP100`-`GP107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce GTX 10 / GT 10 Series** (`1080 Ti`-`1010`, Desktop & Laptop; `MX350`-`MX150`) | Pascal (`GP102`-`GP108`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **Pascal Mining** (`P102-100`, `P104-100`, `P106-100`, `P106-090`) | Pascal (`GP102`-`GP106`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Tesla Maxwell** (`M60`, `M40`, `M10`, `M6`, `M4`) | Maxwell 2/1 (`GM20x`/`GM107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | `n/a` | *awaiting HW* |
| **Quadro Maxwell & TITAN** (`M6000`-`M520`, `K2200`-`K620`, `NVS 810`, `GTX TITAN X`) | Maxwell 2/1 (`GM20x`/`GM107`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce GTX 900 Series** (`980 Ti`-`950`, Desktop & Laptop) | Maxwell 2 (`GM200`-`GM206`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |
| **GeForce GTX 750 Ti / 750 / 745 & `800M`/`900M`** (`MX130`/`MX110`) | Maxwell 1 (`GM107`-`GM108`) | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | <img src="assets/dial-25.svg" width="16" height="16" alt="25%" /> | *awaiting HW* |

A row names a GPU family, not every card in it. The installer binds only the PCI device IDs listed in [`packaging/inf/nvdriver_wddm.inf`](packaging/inf/nvdriver_wddm.inf); for the RTX 40 series that is the RTX 4090 (`10DE:2684`), RTX 4060 (`10DE:2882`) and RTX 4050 Laptop (`10DE:28A1`). A card whose ID is not in that file, such as the RTX 4070 Ti SUPER (`10DE:2705`), is not bound, and `install_driver.ps1` reports that instead of success. Binding the rest of the desktop RTX 40 lineup is tracked in [#96](https://github.com/nvdriver/nvdriver-windows/pull/96); Ada chips other than `AD102` have not been started on real hardware.

Notes:
- **Live Silicon Verification:** GeForce RTX 5090 (`GB202`, Blackwell 2) is the only die run on real hardware so far; what works on it is in [Measured Capabilities](#measured-capabilities-nvdriver_wddmsys-vs-stock-nvidia-62147). All other architectures (`GR100`, `GB100`–`GB207`, `GH100`, `AD102`–`AD107`, `GA100`–`GA107`, `TU102`–`TU117`, `GV100`, `GP100`–`GP108`, `GM107`–`GM206`) have offline HAL, Pre-GSP/GSP-RM firmware/wire-protocol support, and unit tests wired (`25%`) and are ready for community hardware testing.
- **Older GPUs:** Pre-Maxwell GPUs (Kepler, Fermi, Tesla) are outside the driver scope.

---

## Known Limitations

- **Stability:** a GPU hang ends in a driver reset, not a bugcheck (builds `20.0.16.2535` to `2552`: every forced hang and 4 hangs from compute contexts recovered; [#151](https://github.com/nvdriver/nvdriver-windows/issues/151) closed), and an adapter out of channels refuses new contexts with an error instead of hanging them ([#170](https://github.com/nvdriver/nvdriver-windows/issues/170)). Still open: every hang resets the whole adapter where stock resets one channel ([#165](https://github.com/nvdriver/nvdriver-windows/issues/165)); stock's channel limit has not been compared ([#170](https://github.com/nvdriver/nvdriver-windows/issues/170); slots are reused from `2542` on); no soak test and no fault injection beyond the forced hang have run. The [hardening plan](harden-plan.md) defines what has to pass before the driver is called stable.
- **GPU-bound performance:** D3D12 games and 3DMark render correctly, but GPU-limited workloads run at 86–89% of stock 621.47 ([#131](https://github.com/nvdriver/nvdriver-windows/issues/131)). Stock uses hardware-accelerated GPU scheduling with interrupt-driven completion; nvdriver polls by default (completion by interrupt is implemented behind a trial switch but is slightly slower today) and does not offer hardware scheduling yet ([#153](https://github.com/nvdriver/nvdriver-windows/issues/153)).
- **Compute and video:** CUDA contexts and OpenCL kernels run; NVENC and NVDEC sessions do not open ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)), and hardware video decode through Direct3D fails ([#160](https://github.com/nvdriver/nvdriver-windows/issues/160), [#161](https://github.com/nvdriver/nvdriver-windows/issues/161)).
- **Vulkan and OpenGL:** the 621.47 Vulkan ICD enumerates the GPU but device creation fails ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)); OpenGL creates a 4.6 context but framebuffer objects are unsupported ([#159](https://github.com/nvdriver/nvdriver-windows/issues/159)).
- **DLSS and NVAPI:** NGX initialisation fails and NVAPI enumerates no GPU ([#129](https://github.com/nvdriver/nvdriver-windows/issues/129), [#158](https://github.com/nvdriver/nvdriver-windows/issues/158)).
- **Power:** no idle down-clocking or link power management: about 12 W at idle against 3.7 W on stock ([#154](https://github.com/nvdriver/nvdriver-windows/issues/154)).
- **Telemetry parity:** `nvidia-smi` reports 0 MiB used memory and no maximum clocks (the current clocks are live from `20.0.16.2549` on), process lists or encoder sessions, and games see 30,720 MiB of VRAM instead of 32,187 MiB ([#132](https://github.com/nvdriver/nvdriver-windows/issues/132), [#133](https://github.com/nvdriver/nvdriver-windows/issues/133), [#155](https://github.com/nvdriver/nvdriver-windows/issues/155), [#156](https://github.com/nvdriver/nvdriver-windows/issues/156), [#157](https://github.com/nvdriver/nvdriver-windows/issues/157)).
- **Driver model:** reported as WDDM 2.6; stock reports 3.2 ([#152](https://github.com/nvdriver/nvdriver-windows/issues/152)).
- **Physical Display Scanout:** the VidPn / MPO / VRR / HDR DDIs are implemented and unit-tested, but bare-metal HDMI/DisplayPort monitor output has not been hardware-verified (testing uses KVM/VFIO RTX 5090 passthrough with a virtual display).
- **Test-Signing Required:** Pre-WHQL alpha releases require `bcdedit /set testsigning on` (with Secure Boot disabled). Games with kernel anti-cheat commonly refuse to run in that mode.
- **Multi-GPU Hardware Testing:** Live Windows silicon verification is currently RTX 5090 (`GB202`) only. Have an RTX 40/30/20 or GTX 10/900 card in a test VM? Open an issue with your bring-up logs!

---

## High-Level Architecture

```mermaid
flowchart TD
    UM["Windows User-Mode Clients<br/>(Desktop / DWM · Direct3D 11/12 · DirectML · Vulkan · OpenGL · CUDA / AI)"]
    UMD["User-Mode Driver Layer (UMD)<br/>(WDDM Graphics UMD · Vulkan ICD · OpenGL · CUDA / NVENC / NVDEC)"]
    DXG["Windows Graphics Kernel<br/>(dxgkrnl.sys)"]
    KMD["nvdriver_wddm.sys - Pure #![no_std] Rust<br/>(WDDM Miniport: PCIe/DMA/MSI-X, VidPn, VidMm/VidSch, NvAdminDevice)"]
    CORE["Pure #![no_std] Rust GPU Core (#![forbid(unsafe_code)])<br/>(HALs, MMU, FIFO/Runlists, GSP-RM & Pre-GSP, NVENC/NVDEC, Telemetry)"]
    HW["NVIDIA Discrete PCIe GPUs<br/>(Maxwell · Pascal · Volta · Turing · Ampere · Ada · Hopper · Blackwell · Rubin)"]

    UM --> UMD --> DXG --> KMD --> CORE --> HW
```

---

## Roadmap

- [x] **Phase 1 — Foundation & All-Rust WDK Build Infrastructure**
  - Pure `#![no_std]` Rust WDDM miniport (`nvdriver_wddm.sys`), zero C/C++ code, 6/6 kernel hygiene gate (`validate_all.ps1`), test-signed packaging, and one-click PowerShell installer (`tools/install_driver.ps1`).
- [ ] **Phase 2 — Live Device Bring-Up, Telemetry, CUDA & Media (RTX 5090)**
  - [x] Live GSP-RM boot, `nvidia-smi` / NVML (`0 ERR!`), DirectML (D3D12), Vulkan 1.4 & OpenGL 4.6 enumeration.
  - [x] CUDA contexts and OpenCL kernels (`20.0.16.2537`, [#150](https://github.com/nvdriver/nvdriver-windows/issues/150)).
  - [ ] Reopened by the 2026-12-23 capability sweep: NVENC, NVDEC and hardware video decode do not work ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164), [#160](https://github.com/nvdriver/nvdriver-windows/issues/160), [#161](https://github.com/nvdriver/nvdriver-windows/issues/161)).
- [ ] **Phase 3 — Full 3D Gaming & Head-to-Head Benchmarks**
  - [x] Head-to-head, paired benchmarks vs. proprietary `nvlddmkm.sys` published ([perf/scoreboard.md](perf/scoreboard.md)).
  - [ ] Close the GPU-bound gap to stock (#131, #153), Vulkan device creation (#130), DLSS (#129), OpenGL framebuffer objects (#159), and the stability gate of the [hardening plan](harden-plan.md).
- [ ] **Phase 4 — Bare-Metal Display Scanout & Multi-Generation Hardware Verification**
  - Bare-metal HDMI/DP multi-monitor DWM/HDR/VRR verification, WHQL/EV signing path, and live Windows verification across Ada, Ampere, Turing, Volta, Pascal, and Maxwell hardware.

---

## Documentation

- [docs/INSTALL.md](docs/INSTALL.md): Windows WDK build prerequisites, test-VM setup, and safe rollback to stock `nvlddmkm.sys`.
- [docs/REA_4DRIVER_PARITY_MATRIX.md](docs/REA_4DRIVER_PARITY_MATRIX.md): Machine-checked 4-driver parity matrix across R580 (`582.78`/`582.99`) and R620 (`621.14`/`621.47`) Desktop & Datacenter branches.
- [docs/PARITY_AND_UNLOCKS.md](docs/PARITY_AND_UNLOCKS.md): Full 43-chip + Rubin architecture table, Windows verification status, measured capability status, targeted restrictions, and where stock enforces its limits.
- [docs/OVERCLOCK_DESIGN.md](docs/OVERCLOCK_DESIGN.md): Approved design for user control of power, clocks and voltage with a kernel watchdog; not implemented yet.
- [harden-plan.md](harden-plan.md) & [docs/BARE_METAL_CHECKLIST.md](docs/BARE_METAL_CHECKLIST.md): What has to pass before the driver is called stable, and the checklist and recovery tools for a first bare-metal boot.
- [docs/GPU_BRINGUP_GUIDE.md](docs/GPU_BRINGUP_GUIDE.md): Safe Windows GPU bring-up via disposable VFIO Windows VMs, KDNET WinDbg debugging, and crash dump capture.
- [docs/WDK_COMPAT.md](docs/WDK_COMPAT.md): Windows 10/11 WDDM & WDK compatibility rules and IRQL constraints.
- [docs/OFFLINE_TESTING.md](docs/OFFLINE_TESTING.md) & [docs/REPLAY_TESTING.md](docs/REPLAY_TESTING.md): Offline unit/oracle testing and stock Windows driver replay methodology.
- [AGENTS.md](AGENTS.md): Agent REA-first workflow, pure-Rust Windows kernel hygiene, safety rules, authorship rules, and PR review gate.
- [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md) & [HANDOFF.md](HANDOFF.md): Contribution guidelines, private vulnerability reporting, and engineering log.

---

## Clean-Room Policy & Disclaimer

- **Strict clean-room development:** This repository and its GitHub Releases contain **zero** proprietary NVIDIA binaries, firmware blobs, SDK headers, or copied/decompiled code. Any firmware or user-mode libraries required by the hardware are loaded from the user's own system at runtime and are never redistributed here.
- **Independent project:** `nvdriver-windows` is an independent, unofficial open-source project and is **not** affiliated with, endorsed by, or sponsored by NVIDIA Corporation or Microsoft Corporation. All trademarks belong to their respective owners.

---

## Maintainers

- **Eric Hartford (QuixiAI)** — founder
- **Chris Or**
- **Joshua Dorst**
- **Mike Biggerstaff**
- **Alexandre N**
- **LIghtJUNction**
- **Dino Vitale**

---

## Contributing & Credits

Interested in pure-Rust Windows WDDM kernel drivers, `#![no_std]` systems programming, 3D graphics/gaming bring-up, or testing on Maxwell–Blackwell hardware? Open an issue or PR!

Built upon the pioneering open-source work of **[`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver)** (Eric Hartford and all `nvdriver` contributors).

Everyone who has sent code is listed on the [contributors page](https://github.com/nvdriver/nvdriver-windows/graphs/contributors); each merged PR keeps its author on the commit.

The maintainers' test card is an RTX 5090 in a VFIO guest. What this repository knows about other cards and about bare metal comes from contributors who ran it on their own hardware. Merged so far:

- **[@AcidSecs](https://github.com/AcidSecs)** — bare-metal runs on an RTX PRO 4000 Blackwell (GB203) on an Intel host, which found that system-memory pages were mapped non-coherent ([#184](https://github.com/nvdriver/nvdriver-windows/pull/184)); a VFIO guest does not show that fault.
- **[@jolbol1](https://github.com/jolbol1)** — the RTX 3070 Ti (GA104) report against stock 621.47 in a VFIO guest ([`reports/rtx3070ti-ga104-vfio-2026-12-22.md`](reports/rtx3070ti-ga104-vfio-2026-12-22.md), [#188](https://github.com/nvdriver/nvdriver-windows/pull/188)).
- **[@VChernomorski](https://github.com/VChernomorski)**: bare-metal runs on an RTX 5090 in a USB4/Thunderbolt 5 eGPU enclosure, compared with stock on the same machine ([`reports/egpu-usb4-rtx5090-2026-12-14.md`](reports/egpu-usb4-rtx5090-2026-12-14.md), [#77](https://github.com/nvdriver/nvdriver-windows/pull/77)). They found that behind such an enclosure `pci.sys` leaves PCI memory decoding off when the I/O BAR gets no resource ([#61](https://github.com/nvdriver/nvdriver-windows/pull/61)), and that the timeout reset refused, with bugcheck 0x116, when nothing GPU-visible was left ([#124](https://github.com/nvdriver/nvdriver-windows/pull/124)).

A report like these, with what was run and what was not, is as welcome as code.

## License

Released under the [MIT + No Capture License (MITNC-1.1)](LICENSE).
