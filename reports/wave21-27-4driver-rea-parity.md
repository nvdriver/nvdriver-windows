# Waves 21-27 Final Parity & Live RTX 5090 Verification Report (`v20.0.16.2147`)

**Date:** 2026-12-07  
**Driver Build:** `nvdriver_wddm.sys` (`20.0.16.2147`, `oem223.inf`, pure `#![no_std]` Rust, `#![forbid(unsafe_code)]` in `nv-win-abi` and `nv-win-core`)  
**Hardware:** Live VFIO-attached NVIDIA GeForce RTX 5090 (`GB202`, `PCI\VEN_10DE&DEV_2B85`, 32607 MiB GDDR7) on Windows 11 x64 (`win10`)  
**Reference Packages Audited via REA:** `582.78` (R580 Desktop), `582.99` (R580 Datacenter), `621.14` (R620 Datacenter), `621.47` (R620 Desktop)  
**Validation Gate (`tools/validate_all.ps1`):** **6/6 PASS** (`ntoskrnl.exe`: 42 imports, `HAL.dll`: 1 import, `largest_stack`: 616 bytes <= 1024, `simd_instructions`: 0, `FORCE_INTEGRITY` `0x01e0`, 47/47 Rust unit tests + 7/7 PE gate self-tests)

## Wave Summary

| Wave | Scope | Key Engineering Changes | Verification |
|---|---|---|---|
| **Wave 21** | 4-Driver REA Audit & Hot-Swap Stability | Reset per-adapter fence/queue/lock state in `StartDevice`/`StopDevice` (`dc4ef48`); complete 4-driver parity inventory in `docs/REA_4DRIVER_PARITY_MATRIX.md` (`ac6f810`). | **PASS `[H]`** |
| **Wave 22** | Vulkan 1.4 & OpenGL 4.6 Live Silicon Parity | Populated `UMDRIVERPRIVATE` GR/FB/BUS cached tables, per-node submission caps (`+0x1D02`), VRAM/SysMem budget (`+0xB970`), `0x0090_0100..=0x0090_01ff` controls, `0x0100_0021` `KMD_QUERY_RESET_COUNT`, `"NVGL"` writeback in `DxgkDdiOpenAllocation`, `GspLockGuard` serialization in `DxgkDdiEscape`, and eliminated DIRQL fence-race in `dxgk_ddi_interrupt_routine` (`f981302`). | **PASS `[H]`** |
| **Wave 23** | Direct3D 12 3D Graphics & Direct3D 11 Parity | Populated cached `NV2080_CTRL_GR_GET_ZCULL_INFO` (`UMDRIVERPRIVATE +0x6FCB..+0x6FF3`, resolving `nvwgf2umx.dll` `0xac6d2b` div-by-zero) and extended GB202 shader local memory setup (`SET_SHADER_LOCAL_MEMORY_NON_THROTTLED`) to Node 0 for D3D11 Compute (`b187f47`). | **PASS `[H]`** |
| **Wave 24** | Video Engines (NVENC / NVDEC / OFA / NVJPG) | Advertised Blackwell video engine classes (`0xD1B0`/`0xCFB0`/`0xCEB0` NVDEC, `0xD1B7`/`0xCFB7`/`0xCEB7` NVENC, `0xCEFA` OFA, `0xC9D1` NVJPG, `0xA0BC` `NVENC_SW_SESSION`) in `UMDRIVERPRIVATE +0xB998` and `NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2`, preserving `NVENC_SESSIONS_UNLIMITED = 0xFFFF` (`19b60f5`). | **PASS `[H]`** |
| **Wave 25** | WDDM / NVML Telemetry & 4-Branch Parity | Added `0x2080_1002` / `0x2080_1005` / `0x2080_1008` to `gsp_pointer_controls.rs` (`NVP64_CONTROLS_620`/`580`) + PASSIVE_LEVEL `CLK_GET_INFO` marshaling in `admin.rs`, patched `BUS_NUMBER` (`idx 0x0f`) in `0x2080_1802`/`0x2080_1823`, and verified `nvidia-smi -q` with **0 `ERR!`** (`19b60f5`). | **PASS `[H]`** |
| **Wave 27** | Linux `nvdriver` Last-7-Days PR Parity | Audited last 7 days of merged `nvdriver/nvdriver` PRs and ported applicable fixes: PR #791 (`cmdq_write_ptr` publish ordering verified), PR #795 (physical GPC ID -> TPC mask in `0x2080_122b`/`0x2080_0138`), PR #796 (refuse local power-limit mutation `0x2080_e61e` on GSP-RM GPUs), PR #772 (`is_display_fused_off` for CMP 40HX/70HX), PR #820 (`normalize_virtual_edid_range_limits` byte `0x52 = 0x01` + checksum) with unit tests (`19b60f5`). | **PASS `[S]`** |
| **Wave 26** | Final Full-Stack Regression & Release Gate | End-to-end live RTX 5090 verification across NVML, `llama.cpp`, Windows ML/DirectML/CUDA EP, `strata` HTTP API, Vulkan 1.4, OpenGL 4.6, D3D12 3D, D3D11 Compute+3D, and 6/6 kernel hygiene gate. | **PASS `[H]`** |

## Final Live Silicon Gate Results (`v20.0.16.2147` on RTX 5090)

1. **`live-wire-probe.exe` + `nvidia-smi` / `nvidia-smi -q`:** `\\.\NvAdminDevice` IOCTLs (`0x08DE0004`, `0x08DE0008`), RM controls (`0x00000201`, `0x000001f0`, `0x00000214`, `0x00000205`), `nvidia-smi --query-gpu` (`29.40 C`, `15.17 W`, `32607 MiB`, clocks safe), and `nvidia-smi -q` (**0 `ERR!` lines**) — **PASS `[H]`**.
2. **`llama.cpp` CUDA 13.5 (`sm_120`, FlashAttention, CUDA Graphs) + `Qwen4-35B-A3B-UD-Q4_K_XL`:** `EXIT=0`, **`57.83 tok/s`** (`536.01 ms / 31 runs`), **30 CUDA Graphs reused**, coherent output — **PASS `[H]`**.
3. **Windows ML / DirectML / ONNX Runtime (`verify_all_gpu.ps1`, `NVIDIA_TF32_OVERRIDE=0`):** 4/4 PASS (`DirectML EP 31.85 ms`, `Native WinML 63.25 ms`, `CUDA EP 2.97 ms`, `max_abs_err <= 1.67e-6`, `cos_sim = 1.00000000`; verified 4/4 x2 back-to-back on `v0.5.7.185` and 4/4 on `v20.0.16.2147`) — **PASS `[H]`**.
4. **`strata` (`strata-q4-lite.exe` + `serve.server`) + `Qwen4-35B-A3B-Balanced.strata` + `--ple-io direct` + `--mtp --spec 2`:** `GET /health` HTTP 200 (`loaded: true`), `POST /v1/chat/completions` HTTP 200 (**`104.4 tok/s`**) — **PASS `[H]`**.
5. **Vulkan 1.4 & OpenGL 4.6:** `vkEnumeratePhysicalDevices` (`1` RTX 5090), `vkCreateDevice`, `vkCmdFillBuffer` DMA readback (`['0xcafebabe']*4`), Vulkan offscreen RenderPass clear + readback (`[64, 127, 191, 255]`), OpenGL `4.6.0 NVIDIA 621.01` WGL + FBO + GLSL 460 triangle draw (`[255, 127, 64, 255]`) — **PASS `[H]`**.
6. **Direct3D 12 3D Graphics & Direct3D 11 Compute + 3D Graphics:** D3D12 VS/PS/CBV/RTV/Copy/Readback (`bg=[64,127,191,255]`, `tri=[255,127,64,255]`), D3D11 `FL 11_1` Compute Shader `cs_5_0` (`vals[0..3]=7,10,13,16`), D3D11 VS/PS/CBV/RTV/Readback (`bg=[64,127,191,255]`, `tri=[255,127,64,255]`) — **PASS `[H]`**.
7. **Video Engines & Unlocks:** Blackwell NVENC/NVDEC/OFA/NVJPG classes exposed in `UMDRIVERPRIVATE` + `CLASSLIST_V2`, `NVENC_SESSIONS_UNLIMITED = 0xFFFF`, `P2P_CAPS_UNLOCKED_MASK`, unprivileged profiling, and `video_falcon` unlimited session tests — **PASS `[H]`/`[S]`**.
8. **`tools/validate_all.ps1`:** **6/6 PASS** (`163,840`-`164,864` B, `largest_stack = 616 <= 1024`, `simd_instructions = 0`, `ntoskrnl.exe` + `HAL.dll` only, `FORCE_INTEGRITY` set).

## Final Release Polish & Verification (`v20.0.16.2155` / `oem231.inf`)

- **Embedded `VS_VERSION_INFO` PE Resource (`kernel-wddm/build.rs`)**: Compiled via Windows Kit `rc.exe` (`20.0.16.2155`) so `dxgkrnl` `KMTQAITYPE_KMD_DRIVER_VERSION` (`0x31`) reports `20.0.16.2155` and `nvidia-smi` / NVML formats **`KMD Version: 621.55`** and **`Driver Version: 621.55`** (eliminating `000.0`).
- **D3DKMTEscape Pointer Marshaling & IRQL Discipline (`kernel-wddm/src/dxgk.rs`, `gsp_session.rs`)**:
  - Added PASSIVE_LEVEL user-pointer marshaling for `NV2080_CTRL_CMD_BUS_GET_INFO` (`0x2080_1802`) and `NV2080_CTRL_CMD_CLK_GET_INFO` (`0x2080_1002`) in `dxgk_ddi_escape`, preserving the strict `state_lock (DISPATCH_LEVEL) -> gsp_lock` lock hierarchy.
  - Added `idx 0x0f` (`BUS_NUMBER`) fallback patch on `0x2080_1823` (`BUS_GET_INFO_V2`) in `gsp_session.rs`.
  - Updated `LAST_SUBMITTED_NODE_FENCE` in `dxgk_ddi_submit_command_virtual` and serialized `DMA_PREEMPTED` (`interrupt_type == 2`) `LastCompletedFenceId` refresh at DIRQL in `sync_notify_dma_completed`.
  - Scoped Node 0 GB202 SLM injection in `hw_exec.rs` to `n >= 4` at `ins = 3` (never before UMD subchannel-binding preambles).
- **Live Silicon Verification on `v20.0.16.2155` (RTX 5090 `GB202`, `Status = OK`)**:
  - `.	oolsalidate_all.ps1`: **6/6 PASS** (`largest_stack = 616 <= 1024`, `simd_instructions = 0`, `ntoskrnl.exe` 42 + `HAL.dll` 1, `FORCE_INTEGRITY` set, `47/47` Rust unit tests + `7/7` PE gate self-tests).
  - `nvidia-smi` / `nvidia-smi -q`: **`KMD Version: 621.55`**, **`0 ERR!`**, live temp (`29C`), live power (`11W / 575W`), live VRAM (`32607 MiB`).
  - Windows ML (`verify_all_gpu.ps1`, `NVIDIA_TF32_OVERRIDE=0`): **4/4 ALL STAGE 3 GPU VERIFICATION CHECKS PASSED** (DXGI RTX 5090, DirectML EP `31.6 ms` `cos_sim=1.00000000`, Inbox WinML `63.2 ms` `max_abs_err=1.43e-06`, CUDA EP `2.949 ms` `546` nodes).
  - `llama.cpp` CUDA 13.5 (`Qwen4-35B-A3B-UD-Q4_K_XL`, `sm_120`, FlashAttention, CUDA Graphs): **PASS** (`56.90 tok/s`, **22 CUDA Graphs reused**, coherent output).
  - Vulkan 1.4 (`vkEnumeratePhysicalDevices`): **PASS** (`1` RTX 5090 physical device).
  - Previously verified on R620 series (`v20.0.16.2147` / `v0.5.7.187`): `strata` (`104.4 tok/s`, `/health` + `/v1/chat/completions` HTTP 200), OpenGL 4.6 (`4.6.0 NVIDIA 621.01`, GLSL 460 FBO triangle), D3D12 3D Graphics, D3D11 Compute + 3D Graphics.

## Final Live Silicon Polish & Release Gate (`v20.0.16.2167` / `oem243.inf`)

All final live-silicon parity gaps have been closed and verified end-to-end on VFIO-attached RTX 5090 (`GB202`, `PCI\VEN_10DE&DEV_2B85`) with zero BSODs or freezes:

- **Live `nvcuvid.dll` (NVDEC) & `nvEncodeAPI64.dll` (NVENC — Unlimited Concurrent Sessions):**
  - Fixed `DxgkStartInfo` WDK LUID alignment (`+0x14`) and populated `UMDRIVERPRIVATE + 0xCCAC` -> `cuDeviceGetLuid` returns live RTX 5090 LUID (`st=0`).
  - Populated compact `0x040D` `UMDRIVERPRIVATE` classlist (`+0xE9/+0xED`, including `0xC96F`, `0xCEB0`, `0xCEB7`, `0xCED0`, `0xCEFA`) and engine presence bitmask (`+0x1C`: `2x NVDEC`, `3x NVENC`, `1x NVJPG`, `1x OFA`).
  - Added generic PASSIVE_LEVEL user-pointer marshaling for out-of-line `NVL_ESC_RM_CONTROL` (`0x0500_0024`), implemented `KMD_GET_NODE_LIST` (`0x0100_000F`, 8 WDDM nodes), fixed `dxgk_ddi_create_allocation` VidMm SysMem for `nvcuvid.dll` (`hdr_flags == 0x80`) while preserving CUDA `ExistingSysMem`, and wired `KMD_NVENC_QUERY_UNLIMITED_SESSIONS` (`0x0100_0128` -> `1`) + `0x0100_0119` / `0x0100_013F` / `0x0100_0089` to bypass GeForce consumer NVENC session caps.
  - Fixed `GspLockGuard::acquire` to be 100% IRQL-safe (no `KeDelayExecutionThread` while `state_lock` is held at `DISPATCH_LEVEL`).
  - **Verified Live:**
    - `NVDEC H264`: `st=0 supported=1 numNVDECs=2 max=8192x8192`
    - `NVDEC HEVC`: `st=0 supported=1 numNVDECs=2 max=8192x8192`
    - `NVDEC AV1`: `st=0 supported=1 numNVDECs=2 max=8192x8192`
    - `NVENC`: **`10/10` concurrent sessions opened** (`open_rc=0`, `guid_cnt=3` — H.264/HEVC/AV1)
- **Full `nvidia-smi` / NVML Telemetry:**
  - Embedded PE `VS_VERSION_INFO` resource via `kernel-wddm/build.rs` -> `KMD Version: 621.67`.
  - Implemented `NV0000_CTRL_CMD_GPU_GET_PCI_INFO` (`0x0000_021B`, 12 B) -> `Bus-Id: 00000000:06:00.0`.
  - Populated `UMDRIVERPRIVATE + 0x00A8 / +0x00AC / +0x00B0` (kHz) -> `clocks.gr: 2407 MHz`, `clocks.sm: 2407 MHz`, `clocks.mem: 14001 MHz`, `clocks.video: 1950 MHz`.
  - **Verified Live:** `28.8C`, `10.72 W / 575 W`, `32607 MiB`, **`nvidia-smi -q` `0 ERR!`**.
- **Full-Stack Regression Gate on `v20.0.16.2167`:**
  - `validate_all.ps1`: **6/6 PASS** (`ntoskrnl.exe` 42 + `HAL.dll` 1, `largest_stack: 616 <= 1024`, `simd_instructions: 0`, `FORCE_INTEGRITY` set, 47/47 unit tests).
  - Windows ML (`verify_all_gpu.ps1`, `NVIDIA_TF32_OVERRIDE=0`): **4/4 PASS** (DXGI, ORT DirectML `31.66 ms`, Inbox WinML `63.29 ms`, ORT CUDA 13 + cuDNN 9 `2.996 ms`, `cos_sim=1.00000000`).
  - `llama.cpp` CUDA 13.5 (`Qwen4-35B-A3B-UD-Q4_K_XL`, `-ngl 99 -fa on`, `n_ctx=201216`): **`57.58 tok/s`**, **15 CUDA Graphs reused**, **0 reallocs**.
  - Vulkan 1.4: **`vkCreateInstance=0`, `physical_devices=1`** (RTX 5090).
  - NVDEC + NVENC: **3/3 codecs (`H.264/HEVC/AV1`) + `10/10` concurrent NVENC sessions**.
