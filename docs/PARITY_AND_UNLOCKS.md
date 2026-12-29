# GPU Architecture Support, Parity Targets & Unlocked Restrictions (`nvdriver-windows`)

This document tracks the target NVIDIA discrete GPU architectures, Windows verification status, and artificial software restrictions targeted for removal in `nvdriver-windows` (`nvdriver_wddm.sys`).

Reference baselines:
- **R620 WDDM:** NVIDIA `621.47 WHQL` (RTX 5090 `GB202` primary test GPU)
- **R620 TCC:** NVIDIA `621.14` (Hopper / Blackwell DC / Rubin)
- **R580 WDDM/TCC:** NVIDIA `582.78` & `582.99` (Maxwell / Pascal / Volta V100)

For the series-level matrix and roadmap, see [README.md](../README.md). For the Waves 8–13 offline parity audit, see [reports/rea-waves-8-13-offline-parity.md](../reports/rea-waves-8-13-offline-parity.md). For the live RTX 5090 silicon bring-up reports, see [reports/wave15-live-rtx5090-bringup.md](../reports/wave15-live-rtx5090-bringup.md) and [reports/wave16-live-umd-bringup.md](../reports/wave16-live-umd-bringup.md).

---

## Measured status, 2026-12-23 (this section overrides everything below it)

The sections further down record earlier bring-up waves on earlier builds. They were not re-measured, and several of their statements do not hold on the current build. What was measured, on both drivers, on the same RTX 5090 (`GB202`) in the same VM, with one unchanged sweep ([`tools/capsweep`](../tools/capsweep/), results in [docs/capsweep/2026-12-23](capsweep/2026-12-23/DIFF.md)):

- Stock NVIDIA `32.0.16.2147`: 135 checks pass, 2 fail (both "not supported" answers), 11 cannot be tested on a virtual display.
- `nvdriver_wddm.sys` `20.0.16.2534`: 85 pass, 36 fail, 11 cannot be tested.
- `nvdriver_wddm.sys` `20.0.16.2537` ([diff](capsweep/2026-12-23/DIFF_2537.md)), repeated unchanged on `20.0.16.2540`: 92 pass, 29 fail, 11 cannot be tested. The seven records that changed are the CUDA context and kernel, the OpenCL kernel and the NVDEC capability query. From `20.0.16.2535` a forced or compute hang ends in a driver reset, not a bugcheck; from `20.0.16.2539` an adapter out of channels refuses a new context instead of hanging it.

Equal on both: all Direct3D 12 capability tiers and compute, Direct3D 11, DirectML, Vulkan 1.4 enumeration and extension sets, the OpenGL 4.6 context, the CUDA device query, NVML power limits. Not working on nvdriver, each with its issue: CUDA contexts, NVENC and OpenCL on `2534` ([#150](https://github.com/nvdriver/nvdriver-windows/issues/150), which also bugchecks through [#151](https://github.com/nvdriver/nvdriver-windows/issues/151); on `2537` CUDA contexts and OpenCL run and NVENC and NVDEC session creation fail with an error, [#164](https://github.com/nvdriver/nvdriver-windows/issues/164)); Vulkan device creation ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)); OpenGL framebuffer objects ([#159](https://github.com/nvdriver/nvdriver-windows/issues/159)); Direct3D video decode ([#160](https://github.com/nvdriver/nvdriver-windows/issues/160), [#161](https://github.com/nvdriver/nvdriver-windows/issues/161)); NVAPI ([#158](https://github.com/nvdriver/nvdriver-windows/issues/158)); NGX / DLSS ([#129](https://github.com/nvdriver/nvdriver-windows/issues/129)); hardware scheduling ([#153](https://github.com/nvdriver/nvdriver-windows/issues/153)); idle power management ([#154](https://github.com/nvdriver/nvdriver-windows/issues/154)); telemetry fields ([#155](https://github.com/nvdriver/nvdriver-windows/issues/155), [#156](https://github.com/nvdriver/nvdriver-windows/issues/156), [#157](https://github.com/nvdriver/nvdriver-windows/issues/157), [#132](https://github.com/nvdriver/nvdriver-windows/issues/132)); driver model 2.6 against 3.2 ([#152](https://github.com/nvdriver/nvdriver-windows/issues/152)).

The retracted Wave 17–27 parity tables have been removed; historical Wave 1–16 bring-up notes remain below (and in `reports/`) for reference only, and where they mention "WDDM 2.4" / "WDDM 3.3" (measured 2.6) or "unlimited NVENC sessions" / NVDEC / full encoder telemetry, the 2026-12-23 capsweep above governs.

## Unlock status, 2026-12-23

An unlock counts only when three things are written down: where stock enforces the restriction, a measurement of stock refusing, and a measurement of nvdriver doing it. By that standard **no unlock is delivered yet**.

| Targeted restriction | Lock located in stock | Stock measured refusing | nvdriver measured doing it |
|---|---|---|---|
| Consumer NVENC session cap | no | no: stock ran 12 of 12 concurrent sessions, the ceiling of the test | no: NVENC does not encode on `2534` ([#150](https://github.com/nvdriver/nvdriver-windows/issues/150)) or on `2537` ([#164](https://github.com/nvdriver/nvdriver-windows/issues/164)) |
| Virtualisation lockouts (Error 43, hypervisor penalties) | no | no: stock runs in the same passthrough VM, CUDA kernel included | runs in the VM; not a difference from stock by this measurement |
| PCIe / BAR1 peer-to-peer gating | no | not measured | not measured |
| Resizable BAR1 gating | no | not measured (the guest sees the full 32 GiB BAR1 on both drivers) | not measured |
| TCC / Datacenter mode | no | not measured | not measured |
| Encoder telemetry throttling | no | no: stock answers the encoder-session query | no: the query returns Not Supported ([#156](https://github.com/nvdriver/nvdriver-windows/issues/156)) |
| Power limit above the default range | partly, see below | not measured (no out-of-range value has been sent) | not implemented |
| Clock offsets, voltage | control families identified, see below | not measured | not implemented |

## Where stock enforces its limits

First entries of the control map that the overclocking goal needs (README mission: all control to the user, with a safety shutdown). Read from stock 621.47 and observed on a stock boot; the only value written was the default power limit. Grounding: **measured**, **read** (in the stock binary), **inferred**.

**Power limit (RTX 5090: default 575 W, minimum 400 W, maximum 600 W, all measured from `nvidia-smi -q`).**
- Transport (measured): user mode reaches the kernel through `D3DKMTEscape` with an RM-control escape; the set is RM control `0x2080E61E` on the subdevice, 12-byte parameter block with the limit in milliwatts.
- Privilege gate on stock (measured): an unelevated caller is refused with `NV_STATUS 0x1B` before any value check.
- User-mode pre-check (read): `nvidia-smi` compares the request with the minimum and maximum it obtained from NVML and prints an error without issuing the control. This check is advisory.
- Kernel check (read): the stock kernel handler for the control (`1404f5e30`) compares the request against a minimum and a maximum obtained from its power-management object and returns `0x1F` for an out-of-range value. Whether this handler or the firmware answers first on stock is not known.
- Firmware, lower bound (measured on nvdriver, 2026-12-25, build `2562`): one request of 350 W sent straight to the GSP firmware was refused with `0x1F`; the limit read back as 575 W before and after, and the policy table (`0x2080A618`: minimum 400 W, current 575 W, maximum 600 W) was unchanged. The firmware checks the lower bound itself.
- Firmware, upper bound: **not known**. Inferred only: the firmware runs the same kind of range check and would refuse above 600 W. Nothing above the default has been sent.
- nvdriver before issue [#204](https://github.com/nvdriver/nvdriver-windows/issues/204) (measured): an unelevated `nvidia-smi -pl 575` succeeded, and the request reached the firmware with no host-side check. With the fix for #204, set controls of the clock, perf, thermal/fan, voltage and power families (`0x2080_D0xx`, `E0xx`, `C5xx`, `F2xx`, `E6xx`) arriving through `D3DKMTEscape` are refused with `0x1B` for a caller without administrator rights, and the power limit is checked on the host against the range the firmware reports (`0x1F` outside it). For the clock, voltage, fan and thermal sets this is deliberately stricter than stock appears to be: stock's control table marks only the two power sets with the flag that the earlier trace associated with the `0x1B` refusal (inferred, not measured).
- Consequence for nvdriver: the host-side checks are ours to write. A value above the reported maximum stays refused until the design's two acknowledgements exist ([OVERCLOCK_DESIGN.md](OVERCLOCK_DESIGN.md) section 4.3) and the firmware's answer above 600 W has been measured at the owner approval point.

**Clocks, voltage, fan, temperature target (read in stock 621.47; nothing sent).**
- Transport (read): the NVAPI ids `0x0700_00xx` / `0x0700_01xx` used by the tuning functions are **not** kernel escapes. `nvapi64_impl.dll` resolves them in user mode into ordinary RM controls, which reach the kernel on the same RM-control escape path as `nvidia-smi`. The set controls are in the families `0x2080_D0xx` (clock), `E0xx` (perf), `C5xx` (thermal and fan), `F2xx` (voltage) and `E6xx` (power); none of those traced is in `0x2080_20xx`, the family this document named before.
- Core and memory clock offsets and per-P-state voltage (`SetPstates20`): RM `0x2080E06B` (0x1A0 bytes, holds user-mode pointers), which stock's kernel rebuilds into the flat control `0x2080E06C` (0xA518 bytes). Kernel checks read: entry counts (16 P-states, 32 clock, 32 voltage, 32 rail entries) and the P-state selector, `0x1F` otherwise. Where the offset and voltage values are range-checked below that: **not known**. nvdriver has no host-side handler for the pointer form yet and must not forward it ([#205](https://github.com/nvdriver/nvdriver-windows/issues/205)).
- Frequency-voltage curve points: RM `0x2080D02D` (0x1014 bytes). No limit on the value in user mode (read, from notes not re-read in the disassembly); kernel and firmware: not known.
- Core voltage: RM `0x2080F208` (0x188 bytes). User mode checks only the control type (read); kernel and firmware: not known.
- Fan speed: RM `0x2080C531` (0x3D4 bytes). No 0 to 100 limit in user mode (read, from notes); kernel and firmware: not known.
- Temperature target: RM `0x2080C52D` (0x5A0 bytes). No limit on the value in user mode (read, from notes); kernel and firmware: not known.
- Power target of the tuning tools: RM `0x2080E61B` (0x3634 bytes). User mode clamps to the reported minimum and maximum (read, from notes); kernel and firmware: not known.
- Tuning tools still cannot get this far on nvdriver: NVAPI enumerates the GPU since #194, but the P-state and clock queries they start with fail ([#201](https://github.com/nvdriver/nvdriver-windows/issues/201)).

**Safety shutdown (design rule, not yet implemented).** Any raised limit is opt-in and non-persistent by default; a watchdog monitors temperature and backs off automatically (the test guard today: back off at 83 °C, stop the load at 87 °C); the firmware's thermal shutdown is never disabled.

---

## GPU Architecture Support Matrix

Target coverage across all **43 discrete GPU chip tuples** (Maxwell 1 through Blackwell 2) plus **Rubin (`GR100`)**:

| Architecture Family | `PMC_BOOT_42` Arch | Representative GPUs | Boot Path | MMU Format | `nvdriver_wddm.sys` Status (Windows) |
|---|---|---|---|---|---|
| **Maxwell 1** | `0x11` | GM107, GM108 (GTX 750/750 Ti, Quadro K620/K2200) | Pre-GSP | V1 | *Offline Pre-GSP engine pipeline + GMMU V1 `[V]`; live silicon pending* |
| **Maxwell 2** | `0x12` | GM200, GM204, GM206 (GTX 960–980 Ti, Titan X, Tesla M40/M60) | Pre-GSP | V1 | *Offline Pre-GSP boot (`GM200` Devinit/MC/ACR/PMU/GR) `[V]`; live silicon pending* |
| **Pascal** | `0x13` | GP100, GP102, GP104, GP106, GP107, GP108 (Tesla P100/P40/P4, GTX 1050–1080 Ti) | Pre-GSP | V2 | *Offline Pre-GSP boot (`GP102` SEC2 ACR/PMU/GR) `[V]`; live silicon pending* |
| **Volta** | `0x14` | GV100 (Tesla V100 PCIe / SXM2 16GB & 32GB, Quadro GV100, Titan V) | Pre-GSP | V2 | *Offline Pre-GSP cold-POST + R580 `0xC115` UMD + RM unlocks `[V]`; live silicon pending* |
| **Turing** | `0x16` | TU102, TU104, TU106, TU116, TU117 (Tesla T4, RTX 2060–2080 Ti, GTX 1650–1660 Ti) | GSP-RM (`gsp_tu10x.bin`) | V2 | *Offline `gsp_split_turing` + GMMU V2 + multi-gen matrix `[V]`; live silicon pending* |
| **Ampere** | `0x17` | GA100 (`gsp_tu10x.bin`), GA102–GA107 (`gsp_ga10x.bin`) (A100, A10/A30/A40, RTX 3050–3090 Ti) | GSP-RM | V2 | *Offline `ga10x_gsp` + GMMU V2 + Ada/Ampere unlock `[V]`; live silicon pending* |
| **Hopper** | `0x18` | GH100 (H100, H200) | GSP-RM (`gsp_ga10x.bin`) | V3 | *Offline WPR2 + GMMU V3 + NVLink `[V]`; live silicon pending* |
| **Ada Lovelace** | `0x19` | AD102–AD107 (L4, L40/L40S, RTX 4060–4090, RTX 6000 Ada) | GSP-RM (`gsp_ga10x.bin`) | V2 | *Offline `ga10x_gsp` + `ada_tensor_unlock` `[V]`; live silicon pending* |
| **Blackwell 1** | `0x1a` | GB100, GB102, GB10B (B100, B200, GB200) | GSP-RM (`gsp_ga10x.bin`) | V3 | *Offline WPR2 + FSP CoT + GMMU V3 `[V]`; live silicon pending* |
| **Blackwell 2** | `0x1b` | GB202, GB203, GB205, GB206, GB207, GB20B (RTX 5050–5090, RTX PRO Blackwell) | GSP-RM (`620.x` / `580` compat) | V3 | **Wave 16 Live Silicon Verified `[H]` (`0x2b85` RTX 5090):** WDDM 2.4 (`v0.5.1.5`), full R620 GSP-RM boot & clean unload, live `nvidia-smi` (`rc=0`, zero `ERR!`, `28–29 C`, `41–43W / 575W`, `0MiB / 32607MiB`), live CUDA 13.5 discovery (`cuInit=0`, `CC 12.0`, `170` SMs live from GSP-RM), and Vulkan `nvoglv64.dll` ICD init; CUDA context/kernel launch & Vulkan device enum are Wave 17 |
| **Rubin** | `0x1c` | GR100 | GSP-RM (`620.x`) | V3 | *Offline chip decode + `.fwsignature_gr10x` + GMMU V3 `[V]`; live silicon pending* |

---

## Subsystem Status (Waves 1–16; historical, not re-measured)

| Subsystem | Status | Evidence | Notes |
|---|---|---|---|
| Repo layout & clean-room policy | **Done** | `[V]` | 1:1 mirror of `nvdriver` layout; zero proprietary artifacts in git |
| PE32+ `.sys` build & kernel hygiene gate | **Done** | `[V][H]` | `tools/validate_all.ps1` + `tools/check_kernel_module.py` (`111,616` B, `largest_stack: 552`, `simd_instructions: 0`, `ntoskrnl.exe` only: 39 imports, `46/46` Rust tests) |
| `nv-win-abi` wire/WDDM/Escape codecs | **Wave 16** | `[A][O][V][H]` | WDDM 2.4/3.3 `DRIVER_INITIALIZATION_DATA`, `0x30` B `NvlEscapeHeader` (`"NV**"`/`"NVDX"`/`"NVGL"`), `NvAdminEnumAdapters` (`0x08DE0004`) + `NvAdminIoctlHeader` (`0x08DE0008`), live-verified CUDA/Vulkan/NVML escapes & `UMDRIVERPRIVATE` (`0xCDF8`/`0x040D`) |
| `nv-win-core` GSP-RM (`GB202`) & Pre-GSP (`GM200`/`GP102`/`GV100`) | **Wave 16** | `[A][V][H]` | Live RTX 5090 R620 GSP-RM boot -> `GspReady`, live `GSP_RM_CONTROL` + `CONTINUATION_RECORD (0x47)` TX/RX up to 96 KiB, live `0x2080_852b` thermal & `0x2080_121b` SM query, clean `GMCAPI_CMD_GSP_UNLOAD` `[H]`; offline Pre-GSP `[V]` |
| `nv-win-core` VidMm/GMMU/VidSch/Display/Video | **Wave 12** | `[A][V]` | GMMU Ver1/2/3, HwQueue, GPFIFO, `SyncTimeline`, RC/TDR, 4-head Display/DCB/EDID/DP-AUX/VRR/HDCP/MPO3, NVDEC/NVENC (unlimited sessions)/OFA/NVJPG (offline `[V]`; live UMD submission is Wave 17) |
| `nv-win-core` RM server & CUDA/NVML/NVAPI controls | **Wave 16** | `[A][V][H]` | Live `nvidia-smi` (`rc=0`, zero `ERR!`) + live CUDA 13.5 `cuInit`/`cuDevice*` (`170` SMs, `32,607` MiB, `PCI_BUS=6`) + `nvoglv64.dll` ICD init `[H]` |
| `kernel-wddm` WDDM 2.4/3.3 miniport (`nvdriver_wddm.sys`) | **Wave 16** | `[A][V][H]` | **64** compile-time `offset_of!`-proven WDDM DDIs, WDDM 2.4 (`0x9006`/`0x2400`), `DXGKQAITYPE_ADAPTERPERFDATA` live GSP-RM temp, `MmCopyVirtualMemory` NVOS54 marshaling, `pci.sys` V2 SBR recovery, `\Device\NvAdminDevice` live verified `[H]` |
| Live RTX 5090 UMD Bring-Up (`nvidia-smi` / CUDA / Vulkan) | **Wave 16** | `[O][V][H]` | Live verified on `nvdriver_wddm.sys` `v0.5.1.5` (`[H]`, `reports/wave16-live-umd-bringup.md`) |

---

## Target Artificial Restrictions to Leave Unlocked (policy; see "Unlock status" above for what is measured)

Following [`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver), `nvdriver-windows` does **not** reproduce NVIDIA's software-only product-tier, brand, or virtualization lockouts where the underlying silicon supports the feature:

| Artificial Restriction in Stock NVIDIA Drivers | `nvdriver-windows` Policy |
|---|---|
| **PCIe P2P & BAR1 P2P Brand/Chipset/VFIO Gating** | Report hardware-supported PCIe & BAR1 P2P without GeForce/Titan brand denylists or VFIO VM blocks. |
| **Resizable BAR1 Gating** | Enable full Resizable BAR1 aperture support where firmware/platform exposes it. |
| **Pre-GSP / GSP-RM Generation Cutoffs** | Support Maxwell, Pascal, and Volta alongside Turing through Blackwell and Rubin in one shared `#![no_std]` Rust hardware core. |
| **vGPU / Hypervisor CPUID & Unlicensed GRID Timers** | No hypervisor CPUID penalties, no guest PCI ID allowlists, and no artificial throttling timers. |
| **Brand-Based NVENC Session & Telemetry Throttling** | No `bIsGeForce`/`bIsQuadro`/`bIsTesla` feature stripping, no consumer NVENC session cap, and full encoder telemetry. |
| **Workstation / Perf-Mode Brand Downgrades** | Enforce only genuine physical silicon limits, never artificial SKU masks. |
| **Opt-in Memory / Clock Tuning (e.g., GV100 HBM2)** | Keep safe stock clocks by default, with explicit opt-in controls and automatic rollback/restore where verified on silicon. |
