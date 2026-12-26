# capsweep: GPU driver capability sweep

One driver-agnostic sweep that records, per capability, `PASS` / `FAIL` / `NOT TESTABLE HERE` plus the raw evidence
(version strings, counts, HRESULT / VkResult / CUresult / NVML / NVAPI codes). It was written to be run unchanged on
two drivers on the same VM and GPU and diffed. Nothing in it assumes a particular driver is installed: every test
that cannot run records a `FAIL` with the error code or exception text, and each group runs in its own subprocess
with a timeout, so a crash or hang becomes a `<group>.__process__` `FAIL` record (exit code included) and the sweep
continues.

Results of both drivers on the RTX 5090 are in [`docs/capsweep/`](../../docs/capsweep/); the stock baseline is `stock_621.47.json` / `.md` (driver 32.0.16.2147). The examples below use the directory the sweep was developed in (`C:\Temp\stockwork\capsweep`); any directory works.

## Running it on the other driver

```
cd C:\Temp\stockwork\capsweep
C:\Python314\python.exe capsweep.py --out <name>.json --md <name>.md --gpu-lock C:\Temp\stockwork\gpu.lock
```

- `--only vulkan,d3d12,...` restricts the run to some groups. Groups: `display` (WDDM queries + display list),
  `nvml` (includes nvidia-smi), `nvapi`, `vulkan`, `d3d12` (includes DXGI), `d3d11`, `opengl`, `opencl`, `cuda`,
  `directml`, `ngx`, `video_decode` (alias `nvdec`), `nvenc`.
- `--gpu-lock <dir>` takes the mkdir lock for the whole run (waits 30 s between attempts, gives up after
  `--lock-timeout` seconds, default 3600) and removes it at the end, including when a group fails. The sweep writes
  `owner.txt` (process id and boot time) into the lock; a lock whose owner is from an earlier boot or is no longer
  running, for example after a bugcheck, is taken over. A lock without `owner.txt` belongs to something else and is
  only waited for. Without the option the caller must hold the lock.
- Thermal guard of the NVENC session ramp: it stops before a new session at 83 C, kills all sessions at once at
  87 C, and also stops when `nvidia-smi` gives no temperature reading.
- `--md` renders the Markdown report through `report.py`; `python report.py a.json a.md --claims claims.json` does the
  same later. The claims section is driven by `claims.json` and always reports the driver that the JSON was taken on.
- The full run took 28 s of group time on the stock driver (`header.group_seconds` in the JSON).
- Requirements: Python 3.14 at `C:\Python314` (only the `directml` group needs the cp314 wheels below; all other
  groups are stdlib + ctypes), `nvidia-smi` on PATH for the nvidia-smi records and the thermal guard, and the two
  tool folders below. `work\` is scratch (clips, logs, per-group JSON) and can be deleted.

To compare two runs, diff the `capabilities[]` arrays by `id`: `status`, then `evidence`.

## Output format

```
{"header": {driver_version (Win32_VideoController), driver_version_nvidia_style, gpu_name, date_utc, os_build,
            win32_video_controllers, group_seconds, summary{group: {PASS, FAIL, "NOT TESTABLE HERE"}}},
 "capabilities": [{"id", "group", "status", "evidence": {...}, "detail"}, ...]}
```

No host name, user name or account data is written. `PASS` means the call or workload succeeded and its self-check
held (for example a readback matched). `FAIL` means a non-success code, an exception or a wrong result. A `FAIL` is a
statement about that one call, not a judgement: on the stock driver two records fail because the driver answers
"not supported" (`nvml.temperature_thresholds_memory_acoustic`: NVML code 3 for the memory and acoustic thresholds;
`nvapi.tach_reading`: NVAPI -104).

## What each group does

| Group | Tests |
|---|---|
| `display` | `D3DKMTQueryAdapterInfo` read-only queries (WDDM driver-model version, adapter type bits, hardware-scheduling caps, adapter perf data); enumeration of desktop displays and DXGI outputs; eleven display features listed as `NOT TESTABLE HERE` |
| `nvml` | `nvidia-smi`, `nvidia-smi -q` (every field, keyed by section path; `ERR!` and `N/A` counts), 36 `--query-gpu` fields; `nvml.dll` getters: name, UUID, PCI, temperature and thresholds, power draw, power limit / default / enforced / min / max, energy, clocks, pstate, fans, memory, utilization, encoder and decoder |
| `nvapi` | `nvapi64.dll` through `nvapi_QueryInterface`: Initialize, interface version, EnumPhysicalGPUs, full name, PCI ids, thermal settings, all clock frequencies (current / base / boost), Pstates20, PstatesInfoEx, current pstate, utilization, memory info, tach, power policies and topology, connected display ids, Unload |
| `vulkan` | `vulkan-1.dll`: instance, NVIDIA physical device, API and driver version, driver properties, device extension list, presence of feature extension sets, `vkCreateDevice`, compute smoke (hand-assembled SPIR-V writes 1024 uints to a storage buffer, read back) |
| `d3d12` | DXGI adapter description, `QueryVideoMemoryInfo` local / non-local, `D3D12CreateDevice` per feature level, max feature level, shader model, options, tiled resources, DXR, VRS, mesh shader, sampler feedback, enhanced barriers, GPU upload heaps, work graphs, compute smoke (cs_5_0, UAV buffer, readback) |
| `d3d11` | `D3D11CreateDevice` on the NVIDIA adapter (feature level), compute smoke |
| `opengl` | hidden window + WGL context, `GL_VENDOR` / `GL_RENDERER` / `GL_VERSION`, core profile through `WGL_ARB_create_context`, offscreen FBO clear + `glReadPixels` |
| `opencl` | `OpenCL.dll` ICD loader: platforms, NVIDIA device strings, a small OpenCL C kernel with readback |
| `cuda` | `nvcuda.dll`: `cuInit`, driver version, device name / memory / attributes, context, hand-written PTX through `cuModuleLoadData`, launch, readback, context destroy |
| `directml` | onnxruntime-directml: hand-built ONNX (Conv, Relu, GlobalAveragePool, Flatten, MatMul) on the NVIDIA adapter with CPU fallback disabled, compared with the CPU provider |
| `ngx` | `_nvngx.dll` in the driver store (version, exports), search for `nvngx_dlss*.dll` in installed programs, `NVSDK_NGX_D3D12_Init_Ext`, capability parameters `SuperSampling.Available`, `FrameGeneration.Available`, `SuperSamplingDenoising.Available`, shutdown |
| `video_decode` | `cuvidGetDecoderCaps` for 10 codecs x 3 chroma formats x 3 bit depths; ffmpeg decode of CPU-encoded H.264 / HEVC / AV1 clips through `cuda`, `d3d11va` and `d3d12va`, each required to stay on hardware frames and compared by MD5 with software decode; D3D11 and D3D12 decoder profile GUID lists; D3D12 video-encoder codec support |
| `nvenc` | `NvEncodeAPIGetMaxSupportedVersion`; ffmpeg encodes (H.264, HEVC, HEVC Main10, AV1, AV1 10-bit; 60 frames 1280x720, checked with ffprobe); concurrent-session ramp 1..12 |

The NVENC ramp starts one more `ffmpeg -re ... -c:v h264_nvenc` process (1280x720, 30 fps, real-time paced) at a
time and holds the earlier ones open. A session counts when its process is alive and has encoded frames. The ramp
stops at the first refusal or at 12, records the nvidia-smi session count at the peak, then tears everything down
and records the count again. Thermal guard: the GPU temperature is read before each new session and while waiting;
at 83 C no further session is started, at 87 C everything is killed, and the test is not repeated in either case.

## Downloads (each in its own folder under `tools\`)

| Folder | What | Source | Version | SHA-256 |
|---|---|---|---|---|
| `tools\ffmpeg\` | static Windows build of ffmpeg / ffprobe (used by `nvenc` and `video_decode`) | `https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip` | 9.1 essentials build (gyan.dev) | `b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd` (the zip, kept next to the extracted tree) |
| `tools\ort_dml_wheels\` | `onnxruntime_directml-1.24.4-cp314-cp314-win_amd64.whl` | PyPI, `pip download --no-deps onnxruntime-directml==1.24.4` | 1.24.4 | `51d86bb949488e572b00422f344990a4a81d982416d73b6c0e4ced2bcd423d19` |
| `tools\ort_dml_wheels\` | `numpy-2.5.5-cp314-cp314-win_amd64.whl` | PyPI, `pip download --no-deps numpy` | 2.5.5 | `20145b11776d2f7570cd61351b156a51d3a341822282095baa819d87272bc710` |
| `tools\ort_dml\` | the two wheels installed with `pip install --target tools\ort_dml --no-deps onnxruntime-directml==1.24.4 numpy` | (same) | (same) | (same wheels) |

Nothing was installed system-wide; no SDK, toolkit, game file or driver component was downloaded. If `tools\` is
missing, the `directml` group fails at import and the ffmpeg-based tests report `NOT TESTABLE HERE`.

## Known limits

- **Read-only.** NVML and NVAPI are used through getters only. The sweep never sets power, clock, voltage or fan
  state, never touches driver installation, and changes no display settings.
- **NGX ABI is inferred.** The NGX SDK is not installed. `_nvngx.dll` export names are read from the DLL, but the
  argument order of `NVSDK_NGX_D3D12_Init_Ext` and the `NVSDK_NGX_Parameter` vtable slot for `Get(name, int*)` are
  the ones public open-source NGX loaders use. The group checks the ABI empirically (a made-up parameter name must
  return an NGX error code, the real name must succeed and agree through the int and uint getters) and reports
  `NOT TESTABLE HERE` if that fails. The 64-bit and float getters returned `Fail_UnsupportedParameter` for the same
  key on the stock driver; that is recorded and not required. `NVSDK_NGX_D3D12_Shutdown1(device)` faulted with the
  inferred signature, so the group uses `NVSDK_NGX_D3D12_Shutdown()`. No DLSS frame is evaluated; "available" is
  the NGX capability answer only. The answer depends on `nvngx_dlss*.dll` copies found in installed programs.
- **NVAPI undocumented interfaces.** `nvapi.usages` and `nvapi.power_policies_topology` use layouts taken from
  public open-source monitoring tools; the return codes are measured, the decoded fields are INFERRED.
- **NVENC ceiling is 12** and the sessions come from separate ffmpeg processes. A result of 12 with
  `limit_hit: false` means "no refusal up to 12", not "unlimited".
- **Decode tests** use 60-frame 1280x720 8-bit 4:2:0 clips only. Profile names for decoder GUIDs come from a small
  built-in table; the GUID is the measurement.
- **D3D12 feature ids** above `D3D12_OPTIONS16` (work graphs, id 53) come from the public header numbering; a
  runtime that does not know an id returns an error, which is recorded.
- **No rasterised 3D and no games.** D3D12, D3D11, Vulkan and OpenCL smoke tests are compute dispatches; OpenGL is
  an FBO clear. Timings in the JSON are not benchmarks.
- **Adapter selection.** DXGI-based tests use the first hardware adapter with vendor id 0x10DE. The OpenGL test
  gets whatever ICD Windows gives a window on the primary display and fails if `GL_VENDOR` is not NVIDIA.
- **Display features** (HDR, VRR / G-SYNC, DSC, DP MST, HDMI 2.1 FRL, physical scanout and MPO, deep colour, HDMI /
  DP audio, HDCP, multi-monitor, EDID / DP-AUX) have no test; they are always listed `NOT TESTABLE HERE`, with the
  enumerated desktop displays as evidence.
- **User-mode components are looked up by name** (`nvcuda.dll`, `nvml.dll`, `nvapi64.dll`, `nvEncodeAPI64.dll`,
  `nvcuvid.dll`, `OpenCL.dll`, `vulkan-1.dll`). If a driver package does not provide one, the test records the load
  error.
- **Instantaneous readings** (temperature, power, clocks, pstate, memory use) differ from run to run.

## Files

- `capsweep.py` orchestrator; `report.py` Markdown renderer; `claims.json` claims table input.
- `helpers\common.py` shared ctypes / COM / process helpers; `helpers\g_<group>.py` one script per group, each
  runnable alone as `python g_<group>.py out.json`.
- `stock_621.47.json`, `stock_621.47.md` stock results; `progress.md` work log.
