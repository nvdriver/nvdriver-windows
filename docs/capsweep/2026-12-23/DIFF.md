# capsweep diff: nvdriver 20.0.16.2534 against stock 621.47 (32.0.16.2147)

Same VM, same RTX 5090 (GB202), same sweep scripts, 2026-12-23. Inputs: `stock_621.47.json` (14:45) and
`nvdriver_2534.json` (17:13 to 17:30). Raw per-key diff: `C:\Temp\agentwork\a3\rawdiff.txt` (made by `a3\rawdiff.py`).
Grounding words: MEASURED (in one of the two JSONs or a log named here), READ (stock 621.47 address from earlier REA
notes), INFERRED (my reading; not established).

## How the nvdriver JSON was produced (it is not one unchanged run)

The unchanged full sweep was started at 17:13 and **bugchecked the guest in the `cuda` group**. The JSON is therefore
assembled (`a3\assemble.py`) from these runs, all with the unchanged helper scripts unless noted:

| Groups | Source | Note |
|---|---|---|
| display, nvml, nvapi, vulkan, d3d12, d3d11, opengl, directml, ngx | one orchestrator run, `work\nv_safe.json` (17:27) | unchanged |
| opencl | first full run 17:13, `work\crashrun_1713\group_opencl.json` | unchanged; took 40.9 s (stock 0.2 s) |
| cuda | first full run (2 records written before the bugcheck); the other 3 ids are recorded FAIL | bugcheck 0x116, reproduced 2 of 2 (17:14, 17:21) |
| video_decode | `a3\nvdec_nocuda.py`, a copy of `g_nvdec.py` in which the three CUDA-context tests are recorded as FAIL "NOT RUN" | the D3D11 / D3D12 tests ran unchanged |
| nvenc | unchanged group, 2 records written, then bugcheck 0x116 in the first `h264_nvenc` encode (17:30) | run once, not repeated |

Three guest bugchecks in total (minidumps `122326-7078-01`, `122326-6187-01`, `122326-5500-01`, copies and the
kernel logs `klog_tdr_1714 / 1721 / 1730.txt` in `C:\Temp\agentwork\a3\`). Each time the guest came back on 2534,
Status OK, no boot-guard rollback.

Totals (MEASURED): stock 135 PASS / 2 FAIL / 11 NOT TESTABLE HERE (148 records); nvdriver 85 PASS / 36 FAIL /
11 NOT TESTABLE HERE (132 records; 16 stock ids were never reached because an earlier step of the group failed).

## Disparities by area

Size: **S** under 1 hour, **M** about a day, **L** larger. "First read" is the first thing to look at in stock.

### A. Compute contexts: guest bugcheck (blocks CUDA, OpenCL, NVDEC through CUDA, NVENC)

| Id(s) | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `cuda.context`, `cuda.ptx_kernel`, `cuda.context_destroy`, `cuda.__process__` | PASS (`cuCtxCreate_v2` 0, PTX kernel 1024 of 1024 correct) | **guest bugcheck 0x116** during `cuCtxCreate_v2`, 2 of 2 | L | stock context creation 140E33F20 and channel choice 140E346F0 (READ, `gap_state.md` 06:35 item 2): which channel a compute-role context gets |
| `nvenc.h264` and the 5 ids after it, `nvenc.__process__` | PASS (5 encodes, 12 of 12 sessions) | **guest bugcheck 0x116** in the first encode, 1 of 1; `nvenc.api_version` 13.1 and `nvenc.ffmpeg_tool` PASS on both | same defect | same |
| `nvdec.cuvid_caps`, `nvdec.cuda.h264 / hevc / av1` | PASS (2 NVDEC, up to 8192x8192, MD5 equal to software) | NOT RUN (they create a CUDA context) | same defect | same |
| `opencl.kernel_smoke`, `opencl.__process__` | PASS in 0.2 s | `clCreateContext` access violation reading 0x70 after 40.9 s; no bugcheck | same defect (INFERRED: OpenCL runs on the CUDA driver) | same |
| `cuda.device` | `clock_rate_khz` 2,422,000, `memory_clock_rate_khz` 14,001,000, total 32,579 MiB | both clock rates 0, total 32,607 MiB | M (see C) | see C |

What the kernel log shows, identical in all three crashes (MEASURED): the new process gets its node 0 channel in a
channel group with 8 graphics channels plus channels on nodes 1, 2, 6, 7, 8; its first node 0 submission never
starts (`HwHung`, fence submitted = done + 1, USERD GP_GET 0 / GP_PUT 3, i.e. the channel never fetched); 2.3 s
later `DxgkDdiResetFromTimeout` returns C0000001 (`RstTmoWhy 2` = GSP owner lock busy) and dxgkrnl bugchecks.
Two separate defects: (1) the channel of a compute process does not run; (2) the reset path fails instead of
recovering, which turns a hang into a bugcheck (already listed as open in `gap_state.md`: "ResetFromTimeout
C0000001 defect"). The README states that CUDA context creation and kernel launch work; on 2534 they do not.
Not established: whether this is a regression (no earlier build was tested in this session).

### B. WDDM model and scheduling

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `wddm.driver_model_version` | 3.2 (raw 3200) | 2.6 (raw 2600) | L | `DriverEntry` initialization-data version and the DRIVERCAPS answer of `DxgkDdiQueryAdapterInfo` |
| `wddm.hardware_scheduling_caps` | raw 0xB: HwSchSupported 1, HwSchEnabled 1, IndependentVidPnVSyncControl 1 | raw 0: all 0 (FAIL) | L (the job after interrupt completion) | `hwsch\HWSCH_FINDINGS.md`: mode 0, CreateHwQueue, SubmitCommandToHwQueue 140E09D00 |
| `wddm.adapter_type` | 0x231B (RuntimePowerManagement 1) | 0x031B (RuntimePowerManagement 0) | L (belongs to idle power, see C) | DRIVERCAPS runtime-power bit and the power-component DDIs |
| `vulkan.device_extensions` | 295, includes `VK_EXT_global_priority` and `VK_EXT_global_priority_query` | 293, those two missing | M (INFERRED: tied to a scheduling-priority capability the user-mode driver queries) | which kernel answer makes `nvoglv64.dll` list the two extensions |

### C. Clocks, idle power, telemetry

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `nvml.clocks`, `nvidia_smi.query_full` Max Clocks, `nvidia_smi.query_gpu_csv` clocks.max.* | max graphics / SM / video 3090 MHz, max memory 14001 MHz | all max clocks 0 MHz | M | `overclock\control_map.md`: clock GET controls (family 2080_20xxh, tables 2080A612h / 2080A618h) |
| same ids, current clocks; `nvml.pci_info`, `nvml.power_draw` | idle: 195 MHz graphics, 405 MHz memory, PCIe gen 1, 3.7 W | idle: 2407 MHz, 14001 MHz, PCIe gen 5, 12.2 W (no idle down-clocking) | L | stock runtime power management (see `wddm.adapter_type`) |
| `wddm.adapter_perfdata` | MemoryFrequency 405,000,000, MaxMemoryFrequency(OC) 14,001,000,000, Power 4 (0.4 %) | those four fields 0; temperature correct (32.6 C) | M | `DxgkDdiQueryAdapterInfo` ADAPTERPERFDATA handler |
| `nvml.encoder` | `nvmlDeviceGetEncoderSessions` 0, sampling period 100,000 us | returns 3 (Not Supported), period 200,000 us (FAIL) | M | the RM control behind encoder-session queries (trace NVML's escapes on the stock snapshot) |
| `nvml.decoder` | sampling period 100,000 us | 200,000 us | S to M, same control family as above | same |
| `nvml.process_lists` | compute and graphics process lists return 0 with 7 processes | both return 3 (Not Supported) (FAIL) | M | RM control behind `nvmlDeviceGet*RunningProcesses_v3` |
| `nvidia_smi.query_full` | Display Attached Yes, Display Active Disabled, Accounting Mode Disabled, GPU PDI <redacted>, GPU Uptime 539 s, Atomic Caps list, EGM disabled, 5 processes listed, FB used 241 MiB | Display Attached / Active N/A, Accounting Mode N/A, **GPU PDI "Invalid Argument"**, **GPU Uptime "Invalid Argument"**, Atomic Caps N/A, EGM N/A, no process list, FB used 0 MiB | M (one control each) | trace `nvidia-smi -q` escapes on stock and compare control by control |
| `nvml.identity`, nvidia-smi VBIOS Version | 98.02.2e.00.af | 98.02.2E.00.01 (last byte and letter case differ) | S to M (not done: which control supplies the string is not read yet) | the BIOS-version control answer on stock |
| `nvidia_smi.query_full` GSP Firmware Version | N/A | 620.67.01 | none: nvdriver shows more here | - |

### D. NVAPI

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `nvapi.enum_physical_gpus` | 1 GPU | `NvAPI_EnumPhysicalGPUs` returns OK with **0 GPUs** (FAIL) | M to L | trace the escapes of `nvapi64.dll` Initialize + EnumPhysicalGPUs on stock |
| 14 further `nvapi.*` ids (name, PCI ids, thermal, clocks, Pstates20, PstatesInfoEx, pstate, utilization, usages, memory, tach, power policies, display ids, unload) | 13 PASS, tach -104 | not reached (no GPU handle) | follows from the row above | - |

`nvapi.initialize` and `nvapi.interface_version` are equal on both.

### E. Vulkan, OpenGL

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `vulkan.create_device` (and `vulkan.compute_smoke`, not reached) | `vkCreateDevice` 0; 6 queue families (index 1: flags 0x000C, 2 queues) | `vkCreateDevice` **-3** (VK_ERROR_INITIALIZATION_FAILED); 5 queue families, the 0x000C family is missing | M to L | which engine the 0x000C family maps to and what `vkCreateDevice` allocates for it; start from the nvdriver kernel log during the call |
| `opengl.fbo_smoke` | framebuffer complete (0x8CD5), pixel read back | framebuffer status 0x8CDD (GL_FRAMEBUFFER_UNSUPPORTED) | M | kernel log / escape trace of the failing allocation |

Equal on both: Vulkan API 1.4.357, driver info 621.47, physical device, every feature-extension set the sweep checks
(ray tracing, video decode / encode, optical flow, mesh shader and so on); OpenGL 4.6.0 context and core profile.

### F. Direct3D and DXGI

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `dxgi.adapter_desc`, `dxgi.video_memory_info` | dedicated 32,187 MiB, local budget 31,419 MiB | dedicated 30,720 MiB, budget 29,952 MiB | M to L (the driver keeps its own windows above a fixed 30 GiB ceiling, `kernel-wddm/src/hw_exec.rs:1103`) | how stock sizes the local segment (RM heap) |
| `dxgi.adapter_desc` description | NVIDIA GeForce RTX 5090 | NVIDIA GeForce RTX 5090 (nvdriver-windows) | intended | - |

All 16 `d3d12.*` and 3 `d3d11.*` records are PASS with equal evidence: feature level 12_2, shader model 6.8,
DXR 1.2, mesh shader tier 1, VRS tier 2, sampler feedback 0.9, tiled resources tier 4, enhanced barriers, GPU upload
heaps, work graphs, both compute smoke tests. `directml.*` PASS on both (same numeric result; 0.288 ms against
0.184 ms per run, not a benchmark).

### G. Video through Direct3D

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `nvdec.d3d11va.h264 / hevc / av1` | PASS, MD5 equal to software decode | FAIL (ffmpeg: hardware decode setup or frame transfer fails) | L | the D3D11 video decode path of the user-mode driver and the engine channel it needs (NVDEC class) |
| `video.d3d11_decoder_profiles` | 30 profiles | 27: VP9 profile 0, VP9 10-bit profile 2 and `dda19dc7-93b5-49f5-a9b3-2bda28a2ce6e` missing | M | which capability answer gates the VP9 profiles |
| `video.d3d12_decode_profiles`, `video.d3d12_encoder_codecs`, `nvdec.d3d12va.*` | `ID3D12VideoDevice` present, 23 decode profiles, H.264 / HEVC / AV1 encode supported | `QueryInterface(ID3D12VideoDevice)` 0x80004002 (E_NOINTERFACE) | M (not read yet why the interface is refused) | how the stock package exposes the D3D12 video device |

### H. NGX / DLSS

| Id | Stock | nvdriver 2534 | Size | First read in stock |
|---|---|---|---|---|
| `ngx.d3d12_init` and `ngx.dlss_super_resolution`, `ngx.dlss_frame_generation`, `ngx.dlss_ray_reconstruction`, `ngx.shutdown`, `ngx.parameter_abi_check` | Init Success, all three features Available 1 | `NVSDK_NGX_D3D12_Init_Ext` 0xBAD00001 (Fail_FeatureNotSupported) for API versions 0x15, 0x14, 0x13 | M (INFERRED: NGX asks NVAPI for the GPU, see D) | the driver queries `_nvngx.dll` makes in Init |

`ngx.core_dll` and the feature-DLL search are equal.

### I. Display

`display.attached_outputs` and the 11 NOT TESTABLE HERE records differ only in the display device name. No physical
sink; nothing measured on either driver.

## What nvdriver has that stock lacks

One item: nvidia-smi shows the GSP firmware version (stock prints N/A under WDDM). Nothing else in the sweep.

## Fixes made now

None. No disparity could be grounded in stock and fixed in under an hour: each needs a stock read first, and stock
is not installed in this session. Candidates for the next stock visit, smallest first: VBIOS version string, the two
"Invalid Argument" nvidia-smi fields, the NVML sampling period.

## README / PARITY_AND_UNLOCKS claims, both columns

Claim text and sources are from `claims.json` (line numbers at repository commit 15af8af). Verdict words: **holds**
(measured on 2534), **does not hold**, **stock does this too** (so it is parity, not an unlock), **not measurable
here**.

| # | Claim (source) | Stock 621.47 | nvdriver 2534 | Verdict |
|---:|---|---|---|---|
| [#150](https://github.com/nvdriver/nvdriver-windows/issues/150) | WDDM 3.3 miniport (README:21,23,116,128) | 3.2 | 2.6 | does not hold; stock itself is 3.2 |
| [#151](https://github.com/nvdriver/nvdriver-windows/issues/151) | WDDM 2.4 miniport (PARITY:29,40,44,55,59) | 3.2 | 2.6 | does not hold as written; the two documents disagree with each other and with the measurement |
| [#152](https://github.com/nvdriver/nvdriver-windows/issues/152) | Hardware-accelerated GPU scheduling (README:192) | supported 1, enabled 1 | 0, 0 | does not hold |
| [#153](https://github.com/nvdriver/nvdriver-windows/issues/153) | Adapter perf data live temperature (PARITY:44,55) | 31.8 C | 32.6 C | holds; stock does this too. Memory frequency and power fields are 0 on nvdriver |
| [#154](https://github.com/nvdriver/nvdriver-windows/issues/154) | Vulkan 1.4, RTX 5090 enumerated (README:24,102,206; PARITY:80) | 1.4.357, 1 device, `vkCreateDevice` 0, compute PASS | 1.4.357, 1 device, `vkCreateDevice` -3 | enumeration holds; device creation does not work |
| [#155](https://github.com/nvdriver/nvdriver-windows/issues/155) | Vulkan ICD init (PARITY:29,43,60) | NVIDIA 621.47 | NVIDIA 621.47 | holds; stock does this too |
| [#156](https://github.com/nvdriver/nvdriver-windows/issues/156) | OpenGL 4.6 (README:24,102,206; PARITY:80) | 4.6.0, FBO PASS | 4.6.0, FBO FAIL | context holds; the FBO test fails |
| [#157](https://github.com/nvdriver/nvdriver-windows/issues/157) | D3D12 3D graphics and games (README:24,34-48,130,178; PARITY:80) | FL 12_2, SM 6.8, DXR 1.2, compute PASS | identical | holds for capability tiers and compute; games and FPS are not in the sweep |
| [#158](https://github.com/nvdriver/nvdriver-windows/issues/158) | D3D11 compute and games (README:24,130; PARITY:80) | FL 12_1, compute PASS | identical | holds for what the sweep measures |
| [#130](https://github.com/nvdriver/nvdriver-windows/issues/130) | DXGI adapter with 30,720 MiB (PARITY:60) | 32,187 MiB | 30,720 MiB | holds as a number; it is 1,467 MiB less than stock |
| [#159](https://github.com/nvdriver/nvdriver-windows/issues/159) | CUDA 13.5, context and kernel launch (README:24,96,129,206; PARITY:29,43,58,80) | all PASS | `cuInit` 0, 13.5, CC 12.0, 170 SMs, bus 6; context creation bugchecks the guest | device query holds; context and kernel launch do not hold on 2534 |
| [#132](https://github.com/nvdriver/nvdriver-windows/issues/132) | llama.cpp, CUDA Graphs, ONNX Runtime CUDA results | not covered | not covered | not measurable here (cannot run: needs a CUDA context) |
| [#160](https://github.com/nvdriver/nvdriver-windows/issues/160) | DirectML PASS, cos_sim 1.0 (README:24,98,130,206; PARITY:51,60,80) | PASS, 1.0000001 | PASS, 1.0000001 | holds; stock does this too |
| [#161](https://github.com/nvdriver/nvdriver-windows/issues/161) | Inbox Windows ML inference | not covered | not covered | not measurable here |
| [#129](https://github.com/nvdriver/nvdriver-windows/issues/129) | Hardware NVDEC H.264 / HEVC / AV1, 2 NVDEC, 8192x8192 (README:24,100,206) | 2 NVDEC, 9 of 9 decodes PASS | D3D11 and D3D12 decodes FAIL (6 of 6); CUDA path not run (bugcheck) | does not hold on 2534 |
| [#162](https://github.com/nvdriver/nvdriver-windows/issues/162) | Unlimited NVENC sessions, no consumer cap (README:24,101,118,206; PARITY:42,74,81) | 12 of 12 sessions, no refusal up to the test ceiling | first encode bugchecks the guest | not measurable on 2534; up to 12 sessions stock does this too, so the tested range is not an unlock |
| 17 | Full encoder telemetry (PARITY:74) | encoder sessions query OK; 12 sessions, 30 fps seen at peak | encoder sessions query returns Not Supported | does not hold; stock does this |
| 18 | nvidia-smi and `-q` rc 0, 0 ERR! (README:24,103,120,206; PARITY:29,43,57,80) | rc 0, 0 ERR!, 99 N/A | rc 0, 0 ERR!, 94 N/A, two fields "Invalid Argument" | holds; stock does this too |
| 19 | nvidia-smi values: temperature, T.Limit, power, VRAM, UUID, GSP firmware version (PARITY:29,57) | all present, GSP version N/A | all present, GSP version 620.67.01 | holds; the GSP version is the one field nvdriver shows and stock does not |
| 20 | nvidia-smi Bus-Id and clock fields (README:103; PARITY:57) | bus id, current and max clocks | bus id and current clocks; max clocks 0 | bus id holds; max clocks do not |
| 21 | NVAPI controls, telemetry, clocks, power (README:128; PARITY:43) | 1 GPU, 13 queries PASS | 0 GPUs enumerated | does not hold |
| 22 | VFIO restrictions removed, no Error 43 (README:119; PARITY:73) | runs in this passthrough VM, "Pass-Through", CUDA kernel PASS | "Pass-Through", nvidia-smi rc 0, CUDA kernel fails | stock does this too in this VM (no Error 43 seen on stock); not an unlock by this measurement |
| 23 | PCIe / BAR1 peer-to-peer, resizable BAR1 | not covered | not covered | not measurable here |
| 24 | TCC / Datacenter mode (README:120) | WDDM, `tcc_driver` 0 | WDDM, `tcc_driver` 0 | not measurable here (neither driver is in TCC mode) |
| 25 | NVDEC / NVENC / OFA / NVJPG engine classes advertised (PARITY:42,81) | cuvid caps PASS (JPEG included), encode PASS, optical-flow extension present | optical-flow extension present; cuvid and encode not measurable (bugcheck) | not measurable on 2534 beyond the extension list |
| 26 | No brand downgrades; opt-in memory / clock tuning | not covered | not covered | not measurable here |
| 27 | Desktop output: multi-monitor, HDR, VRR, MPO, HDCP, EDID | NOT TESTABLE HERE | NOT TESTABLE HERE | not measurable here (virtual display only) |
| 28 | DLSS / NGX, OpenCL, D3D12 video encode, Vulkan RT / video extensions (not claimed) | NGX init OK, OpenCL kernel PASS, D3D12 encode codecs PASS, extensions present | NGX init fails, OpenCL kernel fails, no `ID3D12VideoDevice`, extensions present | no claim; three parity gaps |
| 29 | Kernel hygiene gate, pure Rust | not covered | not covered | not a sweep subject (the repository gate checks it) |

## Issues filed from this diff

| # | Title | Area | Size |
|---:|---|---|---|
| [#150](https://github.com/nvdriver/nvdriver-windows/issues/150) | Compute-process channel never runs: CUDA context, NVENC and OpenCL hang the node 0 channel (GP_GET stays 0) | A | L |
| [#151](https://github.com/nvdriver/nvdriver-windows/issues/151) | `DxgkDdiResetFromTimeout` returns C0000001 when the GSP lock is busy, turning a hang into bugcheck 0x116 | A | M |
| [#152](https://github.com/nvdriver/nvdriver-windows/issues/152) | Driver model reported as 2.6; stock reports 3.2 | B | L |
| [#153](https://github.com/nvdriver/nvdriver-windows/issues/153) | Hardware scheduling caps 0; stock 0xB (mode 0 hardware queues) | B | L |
| [#154](https://github.com/nvdriver/nvdriver-windows/issues/154) | No runtime power management: idle clocks 2407 / 14001 MHz, PCIe gen 5, 12 W against 195 / 405 MHz, gen 1, 3.7 W | B, C | L |
| [#155](https://github.com/nvdriver/nvdriver-windows/issues/155) | Max clocks read 0 in NVML, nvidia-smi and CUDA; adapter perf data memory frequency and power 0 | C | M |
| [#156](https://github.com/nvdriver/nvdriver-windows/issues/156) | NVML encoder-session and process-list queries return Not Supported; sampling period 200 ms against 100 ms; FB used 0 | C | M |
| [#157](https://github.com/nvdriver/nvdriver-windows/issues/157) | nvidia-smi: GPU PDI and GPU Uptime "Invalid Argument"; Display Attached / Active, Accounting Mode, Atomic Caps, EGM N/A; VBIOS version string differs | C | M |
| [#158](https://github.com/nvdriver/nvdriver-windows/issues/158) | NVAPI enumerates 0 physical GPUs | D | M to L |
| [#130](https://github.com/nvdriver/nvdriver-windows/issues/130) | `vkCreateDevice` fails with -3; one queue family (0x000C, 2 queues) missing; `VK_EXT_global_priority` and `_query` missing | B, E | M to L |
| [#159](https://github.com/nvdriver/nvdriver-windows/issues/159) | OpenGL FBO reports GL_FRAMEBUFFER_UNSUPPORTED | E | M |
| [#132](https://github.com/nvdriver/nvdriver-windows/issues/132) | Dedicated video memory 30,720 MiB against 32,187 MiB | F | M to L |
| [#160](https://github.com/nvdriver/nvdriver-windows/issues/160) | D3D11 video decode fails for H.264 / HEVC / AV1; three decoder profiles missing | G | L |
| [#161](https://github.com/nvdriver/nvdriver-windows/issues/161) | `ID3D12VideoDevice` not available (no D3D12 video decode or encode) | G | M |
| [#129](https://github.com/nvdriver/nvdriver-windows/issues/129) | NGX init returns Fail_FeatureNotSupported (no DLSS features) | H | M |
| [#162](https://github.com/nvdriver/nvdriver-windows/issues/162) | README / PARITY_AND_UNLOCKS state WDDM 3.3 and 2.4, HAGS, CUDA kernel launch, NVDEC, NVENC sessions, NVAPI: not true on 2534 (claims 1, 2, 3, 11, 15, 16, 17, 21) | docs | S |
