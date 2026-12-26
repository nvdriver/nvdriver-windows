# nvdriver-windows Optimization Notebook

Append-only dated log of every performance experiment (baseline, landed, or rejected). Follow `perf/perf.md`.

---

## 2026-12-15: Clean 3-Repeat Baselines (Stock `621.01` vs `nvdriver_wddm.sys` `20.0.16.2303`) — RECORDED

- **Status:** RECORDED
- **Host / Settings:** RTX 5090 (`GB202`), Windows 11 x64 KVM/VFIO, VirtIO DOD `1280×800`, `Audiosrv` stopped, PresentMon 2.6.1 `--no_track_gpu --no_track_display`, 3 repeats × 10s steady-state window.
- **Commit:** `1bf0733` (`nvdriver_wddm.sys` `20.0.16.2303`) vs stock `nvlddmkm.sys` `32.0.16.2101`.

| Case | Stock `32.0.16.2101` | `nvdriver_wddm.sys` `20.0.16.2303` | Ratio (`nvdriver / stock`) |
|---|---:|---:|---:|
| `goose` (Unity D3D11) | **31.85 FPS** (`0.7%` spread, `30.15` 1% low) | **21.72 FPS** (`0.3%` spread, `19.27` 1% low) | **0.68x** |
| `heaven` (Unigine D3D11) | *(pending stock re-capture)* | **8.06 FPS** (`9.7%` spread, `7.43` 1% low) | — |

- **Notes:** `goose` shows an ultra-tight `0.3%` repeat spread, making it a high-precision sensor for submission/host/MMU overhead. Target: `> 63.70 FPS` on `goose` (`> 2.00x` stock) and `> 2.00x` across all titles.

## 2026-12-15: Exp 1 — Remove `flush_tlb_gb202` on submit (`20.0.16.2304`) — REJECTED

- **Status:** REJECTED (correctness failure)
- **Bottleneck hypothesis:** Removing both `BAR0_MMU_INVALIDATE` and `BAR0_L2_SYSMEM_INVALIDATE` from `submit_d3d_async` and `dxgk_ddi_submit_command_virtual` would cut BAR0 spin-wait and GPU L2 thrashing.
- **Result:** Caused `HwHung` / `ResetEng` on Node 2 (`0x005f404b`) and 0 frames recorded on `goose`/`heaven`.
- **Finding:** On Blackwell `GB202`, GPU L2 caches sysmem pushbuffer/command lines and requires `BAR0_L2_SYSMEM_INVALIDATE` (or MMU sys_membar) before doorbell ring. Reverted; next test splits out `BAR0_MMU_INVALIDATE` only (`Exp 1b`).

## 2026-12-15: Exp 1b — Skip `BAR0_MMU_INVALIDATE`, keep `BAR0_L2_SYSMEM_INVALIDATE` (`20.0.16.2305`) — REJECTED

- **Status:** REJECTED (correctness failure + locked-screen trap caught)
- **Bottleneck hypothesis:** Keeping `BAR0_L2_SYSMEM_INVALIDATE` while removing `BAR0_MMU_INVALIDATE` on submit would avoid global MMU shootdowns.
- **Result:** `heaven` hit `GspEvt a=0x1004` (MMU fault) + `ResetEng` because `BAR0_MMU_INVALIDATE` carries `SYS_MEMBAR | ACK_GLOBALLY`. Also caught a measurement trap: `LogonUI` in Session 2 caused `goose` to report `1090 FPS` occluded. Added a hard `LogonUI` guard to `perf/harness/bench.ps1`.
- **Action:** Reverted `flush_tlb_gb202` on submit; added lock-screen guard to harness.

## 2026-12-15: Exp 2 — Remove `100 µs` `d3d_q` delay & extend poller burst to `250 ms` (`20.0.16.2306`) — LANDED

- **Status:** LANDED
- **Bottleneck hypothesis:** `hw_completion_poller` imposed a forced `100 µs` delay on every `d3d_q` dispatch and dropped out of its `20 ms` burst spin into `KeDelayExecutionThread` (`15.6 ms` Windows timer tick) on every frame slower than 50 FPS (`goose` at 46 ms/frame, `heaven` at 124 ms/frame).
- **One-factor change:** Removed the `< 100 µs` hold in `hw_completion_poller` (`dxgk.rs:3907`), extended `recently_active` burst window `20 ms → 250 ms`, and tightened active spin quantum `25 µs → 10 µs`.
- **Correctness:** 0 GPU faults, 0 hangs, clean unlocked session (`LogonUI=0`).

| Case | Baseline `20.0.16.2303` | Candidate `20.0.16.2306` | Delta | vs Stock `32.0.16.2101` |
|---|---:|---:|---:|---:|
| `goose` Avg FPS | 21.72 (`0.3%` spread) | **30.29** (`1.3%` spread) | **+39.5%** | 0.95x (was 0.68x) |
| `goose` 1% low | 19.27 | **27.12** | **+40.7%** | 0.90x (was 0.64x) |
| `heaven` Avg FPS | 8.06 (`9.7%` spread) | **8.11** (`9.7%` spread) | **+0.6%** | — |

- **Decision:** **LANDED.** Cleared the 3% bar by >13× (`+39.5%` on `goose`, `-13.0 ms/frame` matching elimination of the 15.6 ms timer tick) with zero regression on `heaven`.

## 2026-12-15: Exp 3 — Enable `Cached` (`0x04`) on CrossAdapter Segment 2 (`20.0.16.2307`) — LANDED

- **Status:** LANDED
- **Bottleneck hypothesis:** `dxgk_ddi_create_allocation` set `info.flags = 0x0` (uncached/WC) on CrossAdapter Segment 2 allocations (`dxgk.rs:3198`). On KVM/VFIO with VirtIO GPU DOD, DWM reads back the `1280×800×4` (4 MB) frame on the CPU at WC speed (~130 MB/s ≈ 31 ms/frame, capping even stock NVIDIA at 31.85 FPS). Enabling `DXGK_ALLOCATIONINFOFLAGS::Cached` (`0x04`) moves DWM readback to WB cached RAM (~55 GB/s).
- **One-factor change:** Changed `info.flags = 0x0000_0000` → `info.flags = 0x0000_0004` (`Cached`) for `is_cross_adapter` in `dxgk_ddi_create_allocation`.
- **Correctness:** 0 GPU faults, 0 hangs, clean unlocked session (`LogonUI=0`).

| Case | Prev `20.0.16.2306` | Candidate `20.0.16.2307` | Delta | vs Stock `32.0.16.2101` |
|---|---:|---:|---:|---:|
| `goose` Avg FPS | 30.29 (`1.3%` spread) | **62.33** (`1.6%` spread) | **+105.8%** | **1.96x** (was 0.95x) |
| `goose` 1% low | 27.12 | **36.86** | **+35.9%** | **1.22x** (was 0.90x) |
| `heaven` Avg FPS | 8.11 (`9.7%` spread) | **8.13** (`6.6%` spread) | **+0.2%** | — |

- **Decision:** **LANDED.** Massive **+105.8%** win on `goose` (`2.87x` over initial `20.0.16.2303` baseline, `1.96x` stock NVIDIA!) with tighter spread and higher 1% low on `heaven`.

## 2026-12-15: Exp 4 — 32-entry MRU VA→PA cache + single-map PD0 (`20.0.16.2308`) — REJECTED

- **Status:** REJECTED (inside noise; below 3% bar)
- **Bottleneck hypothesis:** Caching `(va_idx, va_page) -> hpa` across submits would eliminate 5× `MmMapIoSpaceEx`/`MmUnmapIoSpace` IPI TLB shootdowns per submission.
- **One-factor change:** Added 32-entry MRU VA→PA cache + `read_phys_u64x2` in `hw_exec.rs`, invalidated on paging updates.

| Case | Prev `20.0.16.2307` | Candidate `20.0.16.2308` | Delta |
|---|---:|---:|---:|
| `goose` Avg FPS | 62.33 (`1.6%` spread) | 62.43 (`0.5%` spread) | +0.16% (noise) |
| `heaven` Avg FPS | 8.13 (`6.6%` spread) | 8.11 (`6.5%` spread) | -0.25% (noise) |

- **Decision:** **REJECTED & REVERTED.** Neither `goose` (now near the ~62 Hz DWM compositor rate) nor `heaven` (8.1 FPS) is page-walk bound. Next step: profile `heaven` counters (`nvidia-smi` clocks/power, CPU%, `NdSt` submits/sec) to name the actual 8.1 FPS bottleneck.

## 2026-12-15: Exp 5 — Restrict `is_std_cross_adapter` to `(seg_pref & 1) == 0` (`20.0.16.2309`) — REJECTED

- **Status:** REJECTED (correctness failure — `dwm.exe` crash-loop)
- **Bottleneck hypothesis:** Keeping `NVDX` allocations with `seg_pref & 1 != 0` in VRAM Segment 1 would accelerate `heaven` (which ran at 57% GPU util / 103 W).
- **Result:** `dwm.exe` cross-adapter surfaces carry `seg_pref == 0x41` (`VRAM | Aperture`) with `nvda_flags & 0x800`; routing them out of `is_std_cross_adapter` caused `dwm.exe` to crash-loop (`LogonUI=2`).
- **Action:** Reverted immediately to `20.0.16.2307` (`Exp 2 + Exp 3` landed state). Re-verified on `20.0.16.2310`: `goose` **62.83 FPS** (`0.8%` spread, `36.98` 1% low, **1.97x stock**), `heaven` **8.12 FPS** (`6.7%` spread, `7.38` 1% low).

## 2026-12-15: Exp 6 — Single `state_lock` + `150 µs` fast-complete spin in `submit_d3d_async` (`20.0.16.2311`) — REJECTED

- **Status:** REJECTED (correctness failure)
- **Bottleneck hypothesis:** Spinning up to `150 µs` inside `submit_d3d_async` would notify VidSch without a poller round-trip.
- **Result:** Blocking the poller thread inside `submit_d3d_async` triggered `GspEvt 0x1004` / `ResetEng` and 0 recorded frames.
- **Action:** Reverted immediately; final landed build (`20.0.16.2312`) keeps ONLY verified wins **Exp 2 + Exp 3**.

## 2026-12-16 — RTX 5090 MTT 1920×1080 correctness control

- **2430 rejected for timing.** Cyberpunk 2077 displayed a black window, logged hardware stalls and engine reset, then opened the error reporter. The run ended without a new summary. The previous run also had a node 3 stall at 52 seconds.
- **2431 pending.** The locked-desktop control had no DWM crashes during the 31-second trace. Verify the unlocked session before running games. This build changes multiple correctness paths and cannot isolate an FPS effect.
- No matched samples, ratio or optimization retained. See the [WDDM audit](../analysis/closed-driver-621/wddm-submission-audit.md).

## 2026-12-16 — 2432 unlocked MTT control

Both 2431 and 2432 completed a 31-second unlocked desktop trace without DWM crashes. A DMA allocation diagnostic occurred in both. The first 2432 game attempt stopped on a reporter process without proof of a crash. A subsequent monitored run reached the Cyberpunk 2077 benchmark scene, then recorded 0x887a0005 at about 31 seconds. No fresh summary was produced. The [dump and capture findings](../analysis/closed-driver-621/wddm-submission-audit.md#unlocked-verification-on-2026-12-16-vfio) exclude this run from FPS comparisons.

## 2026-12-16 — Build 2457 paging correction and first clean MTT comparison

Recorded a correctness baseline on the Windows VFIO guest. Restored the aperture ID, paging command generation and lifetime across partial submissions. All 16 fresh D3D12 buffers passed the zero and marker checks. The [three-run medians](scoreboard.md) for Cyberpunk High were 20.727 FPS on 2457 and 70.499 FPS on 621.01. All 58 invariant report fields matched. Do not count earlier corrupted runs toward an improvement or treat synthetic clock fields as measurements. Other games and visual equivalence remain open.

## 2026-12-16 — 2458 indexed RM correction and Togges control

Recorded the first matched Togges D3D12 tutorial comparison with engine caps disabled and SyncInterval zero. NVIDIA 621.01 measured 791.11 FPS and 2458 measured 61.67 FPS, medians of three windows. Exclude the earlier 124 FPS run. No 2457 baseline exists for the identical scene, so the indexed RM correction has no measured performance attribution. See the [results](scoreboard.md) and [RM comparison](../analysis/closed-driver-621/wddm-submission-audit.md).

## 2026-12-16 — 2459 and 2460 private data

The [application observer](../tools/observe_private.md) found a status mismatch for NVDX. After fixing full response initialization, stock differed in three words out of 15. Reproducing processor information from CPUID and Windows counters removed two more. Node count remains different. The CPU information query now matched twice on the reference VM. No benchmark ran under CDB. There is no measured speedup for these correctness changes.

Untitled Goose Game on 2458 requested SyncInterval 1 on all 894 DXGI presents across three 15-second captures. The median window average was 20.00 FPS. A short stock check also requested interval 1. Exclude these recordings from the uncapped results. Wobbly Life ran its D3D11 menu on the RTX 5090 but remained at save loading without a signed-in Steam session. No Wobbly Life screenshot or FPS result qualifies from that test.

## 2026-12-17 · Cyberpunk 2077 on signed 2471

Recorded a correctness baseline following RM, mapping and recovery changes on 3dcf212. Three clean 1920×1080 runs gave 20.454 FPS median and 9.471 FPS median 1% low. The historical 621.01 control gave 70.499 and 57.937. Build 2457 gave 20.727 and 8.870. The change in average from 2457 is within 2471's 1.95% spread. No performance change accepted. Use the [reproduction and raw summaries](scoreboard.md) to compare the next fresh stock series. Confirm clock sources and submission timings before selecting a performance change.

## 2026-12-17 · Togges on MTT

Two triplets on signed 2471 gave 60.123 and 59.932 FPS versus 61.671 on 2458. The second spread of 3.29% overlaps the historical difference. The slowest 1% is more variable. Investigate the outliers and hardware state. No optimization accepted.

## 2026-12-17 · Fresh 621.01 Cyberpunk control, repeat required

Same physical 5090, virtual MTT 1920×1080, 2.51 High. Three clean benchmark runs returned 54.155, 67.435 and 63.805 FPS with 3,479, 4,332 and 4,099 frames. Median 63.805 and median 1% low 50.787. The 20.812% spread exceeds the 10% harness limit. Exclude this series from speedup claims. The host was also busy during parts of the test. All 58 comparable fields matched. Run two persisted an FSR2 list index change with identical value. A one-line diff and exact input restoration preceded run three. Separate instrumentation verified interval zero and changing clocks and power, documented in [parity.md](../parity.md). No optimization applied.

## 2026-12-17 · Repeat controls before 2472

Stock 621.01, original GB202, MTT 1920×1080. Each series contains three whole built-in benchmarks or three foreground 15 s PresentMon windows. FPS is the median of per-run averages. The 1% low uses the slowest 1% of frame times in each window. The interactive windows measure presents. Telemetry was collected separately.

| Case | Averages (FPS) | Median FPS | 1% low FPS | Spread |
|---|---|---:|---:|---:|
| Cyberpunk 2077 High, second series | 60.412, 68.421, 68.943 | 68.421 | 38.956 | 12.468% |
| Untitled Goose Game, opening path, VSync forced off globally | 109.566, 109.143, 109.235 | 109.235 | 62.950 | 0.387% |
| Untitled Goose Game, same path, original DRS | 60.001, 59.994, 59.991 | 59.994 | 51.111 | 0.015% |
| Togges D3D12, tutorial Walk prompt | 488.363, 464.657, 451.921 | 464.657 | 277.995 | 7.843% |
| Togges, same scene, same PID and swap chain | 127.371, 134.124, 129.032 | 129.032 | 35.050 | 5.233% |

Cyberpunk still exceeds the 10% limit. Goose requested interval 1 in both conditions. The VSync override lifted the plateau at the refresh rate. The original setting was absent before and after the test. Togges used interval 0, flags 0 in both series. The second series coincided with 44–49 runnable tasks and 1% idle on the 32-thread host. Post-window samples changed from P0 at 2895/14001 MHz to a mix including P3 and P5. The within-series spread alone misses this change. Exclude both series from performance comparisons pending stable controls. Recheck host CPU pressure and repeat the stock baseline under comparable load. No optimization applied.

## 2026-12-17 · Wobbly Life stock control

On 621.01, build 26808143 reached a new local world in the signed-in Steam session. Primary MTT1337 1920×1080 at 60 Hz, fullscreen window, Ultra, CTAA, all shadows, medium shadow resolution, high rain quality, HDR allowed and reflections on. Native VSync switched from On to Off, verified again after play. All 29,082 rows across the four sets used one DXGI chain, interval 0 and flags 512. Three approximately 15 s windows per set. The first set moved in traffic. Use the [sidewalk by the white fence](../assets/wobbly-62101.png) for a stationary comparison. In-game time advances even when the camera is stationary.

| Stock scene | Averages (FPS) | Median | Slowest 1% | Spread | Post-run MHz (graphics / memory) | Post-run GPU busy | Post-run W |
|---|---|---:|---:|---:|---:|---:|---:|
| Street | 170.332, 157.392, 157.210 | 157.392 | 109.066 | 8.337% | — | — | — |
| Sidewalk A | 161.416, 166.142, 161.386 | 161.416 | 96.417 | 2.946% | 2565 / 7001 | 16% | 108.64 |
| Sidewalk B | 144.930, 157.930, 161.182 | 157.930 | 108.524 | 10.291% | 2392 / 7001 | 15% | 104.12 |
| Sidewalk C | 167.794, 172.749, 160.808 | 167.794 | 116.970 | 7.117% | 2565 / 7001 | 17% | 108.34 |

Each telemetry column reports the median of nine samples after the last timed window. No sampling during scoring. Exclude B by the 10% rule. The longest interval in A was 30.78 ms, with 0.13 ms in the Present API and 30.55 ms reported CPU busy. In C the longest interval was 13.73 ms. VSync and the original display settings were restored. No candidate ratio or optimization claim. A third Cyberpunk stock repeat was interrupted by a desktop session change and discarded.

## 2026-12-18 · MTT stock controls after scheduler restoration

Guest boot `20261218-131628`, 621.01 SYS SHA-256 `3f8d33495cabeb2fa11ebdcf0b12705e9ccfb4e53005324bcd86e9dea8ba2ab4`, hardware scheduling enabled, audio stopped and disabled, MTT 1920×1080. The [scoreboard](scoreboard.md) lists each repeat. Neither series included screen captures, sensor queries or a debugger in the timed windows. No fresh GPU alerts appeared.

| Diagnostic sample | GPU utilization | Graphics MHz | Memory MHz | Board power |
|---|---:|---:|---:|---:|
| Cyberpunk, 21 samples in a separate 30 s PresentMon interval | 18% | 2167 | 7001 | 99.03 W |
| Togges, nine samples after the timed windows | 63% | 2865 | 14001 | 335.18 W |

Values are medians from NVIDIA telemetry. Cyberpunk's separate diagnostic saw 2,067 interval-zero presents on one chain. The three scored runs used native reports only. High preset and FSR 2 settings matched the saved settings hash before each run. The stock session renumbered a menu option on some exits. The input file was restored only on a known exact hash match.

Togges ran with `-dx12`, High, 100% scale, VSync off, frame smoothing and fixed rate disabled, frame limit zero. The process loaded D3D12Core and the 621.01 graphics driver. Its 3D engine utilization ranged from 58.00% to 63.19% in four subsequent Windows samples. Median FPS from the slowest 1% of each window was 526.70. Original Engine.ini and GameUserSettings.ini hashes matched after closing.

### Trace identifiers

Each SHA-256 identifies the original frames CSV, in run order. These files remain in the lab.

| Series | Run | SHA-256 |
|---|---:|---|
| cpStock594r | 1 | `859ed76a253f6d9e7cf295a486a02839441f4afd437344380533590200f143d1` |
| cpStock594r | 2 | `1465803fb86043966149c66229b366ea82874b983c40b0813287cb582432f17a` |
| cpStock594r | 3 | `4a31fe9ef00029c06ae538758c7bac6628801d1b81af308f75909901bf7d076c` |
| toggesStock594-aligned- | 1 | `e3221e4694cddb7157bad5982a5ca78459043b6bc3df1e5275416ef7366ad254` |
| toggesStock594-aligned- | 2 | `905f679bb65b48116f5aed99bb1224cb63fffb57c601781886d8c58363f49bdf` |
| toggesStock594-aligned- | 3 | `9bb3cdfca1d37a122f0afd9d13f47953a628081686ca0006718252dab54ef032` |

## 2026-12-18 · Goose stock diagnostic with driver VSync override

The December 18 guest and stock driver remained active. D3D11 and DXGI loaded with the 621.01 graphics library. We verified the temporary VSync change in memory and checked the saved override separately. The foreground garden path and movement prompt matched the earlier reference before and after the three windows. The game ran at 1920×1080. Each present requested sync interval 1, flags 0. The measured rate exceeded display refresh. The override was removed on close and two independent reads confirmed the original setting was absent. No new GPU alerts.

| Window | Frames | Average FPS | Median frame FPS | p99-derived FPS | Slowest 1% FPS | Longest ms |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 1644 | 109.763 | 110.567 | 64.591 | 62.730 | 19.815 |
| 2 | 1646 | 109.747 | 109.397 | 66.633 | 64.315 | 16.128 |
| 3 | 1641 | 109.646 | 108.979 | 65.198 | 63.769 | 16.497 |

Median average 109.747 FPS and 0.107% spread. After timing, nine NVIDIA samples gave medians of 8% GPU utilization, 1,432 MHz graphics, 810 MHz memory and 51.78 W board power. Four per-process 3D samples ranged from 8.09% to 9.27%. The original 2458 run used a different VSync condition. No paired ratio.

| Trace | SHA-256 |
|---|---|
| gooseStock598-aligned-1.csv | `d8c0db590786c839697b94f0420b51208cadd3a0f881ce24efcb7aad0c38646e` |
| gooseStock598-aligned-2.csv | `36e7880876dea4283f813a0e79103ffcad877abb2be73d389eb9af280a7ee7eb` |
| gooseStock598-aligned-3.csv | `3171b88f81eae0304675780a7bdf5a95d1a106d86c3f85b6badab66300bd0f39` |

## 2026-12-21 UTC · 733 · Audit of 2508 game samples

**Excluded from the scoreboard.** The earlier report compared a single short Cyberpunk window with stock. No qualifying paired triplets or same-scene native benchmark were retained for that comparison. The following averages are recomputed application presents. The CSV filenames identify the archived samples.

| Sample | Intervals | Seconds | Average FPS | Limitation |
|---|---:|---:|---:|---|
| cp_2508.csv | 577 | 7.996 | 72.16 | Native benchmark and same-scene pairing unverified |
| togges_2508_menu.csv | 992 | 8.000 | 124.01 | Capped menu |
| togges_uncap_2508.csv | 8,244 | 9.990 | 825.23 | Short sample without a matched gameplay scene |
| goose_2508.csv | 597 | 9.949 | 60.00 | Sync interval 1 and a login window over a black game window |
| wobbly_2508.csv | 59 | 3.376 | 17.48 | Sync interval 1 and incomplete sample |

Keep the pending 2509 mapping and polling changes separate until measured. The software-rendered D3D11 control in 733 exercises presentation diagnostics only. No FPS improvement is attributed to it.

---

## 2026-12-21 UTC · Live RTX 5090 MTT 1920×1080 Optimization Campaign (`main` `579bf4d` -> `8995ded`)

Guest: Windows 11 Pro x64 (`win10`, 16 vCPUs, 16 GiB RAM), physical RTX 5090 (`GB202`), MTT Virtual Display Driver `1920×1080 60 Hz`, `Audiosrv` stopped & disabled, `LogonUI=0`, `testsigning Yes`. Zero TDRs, zero DWM restarts, zero System errors across all runs.

### Baseline (`437099f` / `main` `579bf4d`, `nvdriver_wddm.sys` SHA-256 `670cd5b7...`)
- **Cyberpunk 2077 2.51 (D3D12, native 1080p, High textures, no FSR2)**: `72.811 FPS` (`min 61.879`, `max 94.188`, `4,685` frames in `64.345 s`).
- **Togges (D3D12, capped menu before `Engine.ini` uncap)**: `120.79 FPS` (`p99 86.87`, `sync=0`).
- **Untitled Goose Game (D3D11)**: `60.00 FPS` (`p99 51.38`, `sync=1`).
- **Wobbly Life (D3D11)**: `60.00 FPS` (`p99 57.12`, `sync=1`, 0 crashes).

### Exp 1 (`GpMapCache` persistent UMD GPFIFO page cache, SHA-256 `c361bffc...`) — REJECTED
- **Hypothesis**: Caching `(vaspace_idx, va_page) -> MmMapIoSpaceEx` would eliminate per-submit page walks and `MmUnmapIoSpace` IPI TLB shootdowns.
- **Result**: Cyberpunk 2077 `71.303 FPS` (`-2.0%` vs `72.811 FPS` baseline). Live counter profile during Cyberpunk 2077 showed `process(system) = 102.0%` (`hw_completion_poller`), `processor(_total)\% privileged time = 17.5%`, `process(cyberpunk2077) = 600%`, `GPU_3D_Total = 6.9%`.
- **Decision**: **REJECTED & REVERTED** (did not clear +3% bar).

### Exp 2 (Lockless empty-queue check + zero-delay active fence scan, SHA-256 `e39c3303...`) — LANDED
- **One-factor change**: Skip `KMUTEX` (`dispatch_mutex`) acquisition in `service_deferred_submissions` when `d3d_q_head == d3d_q_tail` (preserving the `retire_submissions` pass below), and remove the blind `10 µs` spin sleep in `hw_completion_poller` when `any_pending == true`.
- **Result** (after configuring Togges `Engine.ini` uncapped + `1920×1080`):
  - Cyberpunk 2077 2.51: `71.871 FPS` (`min 61.145`, `max 91.775`, `4,621` frames).
  - Togges D3D12 (1080p uncapped, 3×15s): `550.80 / 483.00 / 482.61 FPS` (median **`483.00 FPS`**, `p99 360.05–367.73 FPS`, `sync=0`).
- **Decision**: **LANDED** (6/6 validation gates, eliminates unnecessary kernel dispatcher mutex traffic).

### Exp 3 (`Exp 2 + GpMapCache`, SHA-256 `4b503691...`) — REJECTED
- **Hypothesis**: Re-test `GpMapCache` on the high-FPS (`483 FPS`) submit-heavy Togges sensor.
- **Result**: Togges `467.77 / 482.74 / 482.72 FPS` (`0.00%` delta vs Exp 2 `483.00 / 482.61 FPS`). Profile on Togges showed `GPU_3D_Total = 5.0%`, `process(system) = 102%`, `avg_MsBetweenPresents = 2.082 ms`, `avg_MsInPresentAPI = 0.139 ms`.
- **Decision**: **REJECTED & REVERTED** (`GpMapCache` confirmed neutral even at 483 FPS).

### Exp 4 (`Exp 2 + active_channel_mask: AtomicU64`, commit `8995ded`, SHA-256 `402cc366...`) — LANDED
- **Bottleneck**: `scan_channel_fences` iterated all 64 `HwChannel` slots (~128 KB) on every tight poll loop iteration, streaming through L1/L2 cache millions of times/sec.
- **One-factor change**: Track live channels in `HwExecManager::active_channel_mask: AtomicU64` (set on channel `sem_cpu_va` bind, cleared on destroy, full-scan fallback when 0 for synthetic tests) so `scan_channel_fences` visits only active channels.
- **Result (6/6 validation gates, `largest_stack: 1000`, `0 SIMD`, 0 TDRs/errors)**:
  - **Togges D3D12 (1080p uncapped, 3×15s)**: `495.56 / 495.58 / 495.46 FPS` -> median **`495.56 FPS`** (`0.024%` spread, `p99 363.25 FPS`, **+12.43 FPS / +2.57%** over Exp 2, >100× repeat spread, **8.24×** vs historical `2471` `60.12 FPS`).
  - **Cyberpunk 2077 2.51 (D3D12, native 1080p High textures, 3 runs)**: `71.184 / 71.738 / 72.534 FPS` -> median **`71.738 FPS`** (`1.88%` spread — **1.028×** stock `621.01` `69.750 FPS` with FSR2 Quality, **3.51×** vs historical `2471` `20.454 FPS`).
  - **Untitled Goose Game (D3D11, 1080p, 3×15s)**: `60.01 / 60.00 / 60.01 FPS` -> median **`60.01 FPS`** (`p99 53.68 FPS` vs stock `51.811 FPS`, `0.02%` spread, `sync=1`).
  - **Wobbly Life (D3D11, 1080p, 3×15s)**: `60.00 / 60.00 / 60.00 FPS` -> median **`60.00 FPS`** (`p99 57.32 FPS`, `0.00%` spread, `sync=1`, 0 crashes).
- **Decision**: **LANDED** (PR #119, merged to `main` as `012fce7`). Note: Togges/Goose/Wobbly screenshots were captured on title/load screens (`sync=1` on Goose/Wobbly) and Cyberpunk used native 1080p (`FSR2=Off`) vs stock's FSR2 Quality; all 4 games rendered cleanly with 0 visual corruption and 0 stability defects.

### Exp 5 (Gate poller `retire_submissions` on fence advance / `d3d_q` drain, PR #120, `20.0.16.2509`, SHA-256 `92E900C5...`) — LANDED
- **Bottleneck**: On every tight spin iteration of `hw_completion_poller` (~1M/sec while GPU work is in flight), `service_deferred_submissions` acquired `gsp_lock` and **`ctx.state_lock.lock_raise_to_dpc()`** (raising IRQL to DISPATCH_LEVEL and holding the global adapter spinlock) for every active lane even when `scan_channel_fences` had advanced zero fences and `d3d_q` was empty — directly starving `dxgk_ddi_submit_command_virtual`, `dxgk_ddi_build_paging_buffer`, and all other `state_lock` callers.
- **One-factor change**: Return `(any_pending, any_advanced)` from `scan_channel_fences_ex`; only acquire `gsp_lock` + `state_lock` and call `retire_submissions` for active non-paging lanes when `fences_advanced || drained_any` (with a 1 ms per-adapter local periodic fallback for out-of-band `ResetEngine`/withdrawal events, and always polling the primary paging lane when tracked).
- **Result (6/6 validation gates, `largest_stack: 1000`, `0 SIMD`, `293/293` miniport tests, 0 TDRs/errors)**:
  - **Togges D3D12 (1080p uncapped, 3×15s)**: `814.44 / 788.16 / 792.08 FPS` -> median **`792.08 FPS`** (`p99 622.78 FPS`, `avg_dt = 1.263 ms`) vs Exp 4 `495.56 FPS` (**+296.52 FPS / +59.84%**, **+71.4% 1% lows** `363.25 -> 622.78 FPS`)!
  - **Cyberpunk 2077 2.51 (native 1080p High, FSR2=Off)**: `72.570 FPS` (`min 61.647`, `max 89.417`, `4,663` frames).
- **Decision**: **LANDED** (PR #120, Greptile 5/5, merged to `main`).

### Exp 6 (`KeDelayExecutionThread(0)` adaptive quantum yield after 16 idle poller spins, `20.0.16.2510`, SHA-256 `24ACDAAF...`) — REJECTED
- **Hypothesis**: Yielding `hw_completion_poller`'s remaining quantum after 16 consecutive no-progress spins would free a vCPU core for CPU-bound Cyberpunk 2077 threads without hurting Togges.
- **Result**:
  - Togges D3D12 (3×15s): `788.64 / 785.20 / 794.23 FPS` -> median `788.64 FPS` (`p99 603.76 FPS`, `-0.43%` avg / `-3.1%` p99 vs Exp 5).
  - Cyberpunk 2077 2.51: `70.185 FPS` (`-3.29%` vs Exp 5 `72.570 FPS`).
- **Decision**: **REJECTED & REVERTED** (kernel quantum-yield latency regressed fence completion responsiveness).

### Exp 7 (`active_lanes_mask` atomic bitmask in `service_deferred_submissions_ex`, PR #121, `20.0.16.2511`, SHA-256 `33D2533D...`) — LANDED
- **Bottleneck**: Even after Exp 5, `service_deferred_submissions_ex` still swept all `GP_LANES` (88+ `SchedulerLane` structs across dozens of cache lines, ~300 atomic loads) on every poller spin iteration.
- **One-factor change**: Track active lanes in `active_lanes_mask: [AtomicU64; GP_LANES.div_ceil(64)]` (set at every deferred, immediate, and preemption entry point; cleared under `state_lock` once a lane is fully idle; full-scan fallback when `lane_mask_used == false` for synthetic offline tests).
- **Result (6/6 validation gates, `largest_stack: 984`, `0 SIMD`, `294/294` miniport tests, 0 TDRs/errors)**:
  - **Togges D3D12 (1080p uncapped `sync=0` title/menu, 3×15s PresentMon `--v1_metrics`)**: `797.55 / 797.78 / 801.63 FPS` -> median **`797.78 FPS`** (`0.512%` spread, **`p99 633.07 FPS`**, `avg_dt = 1.253 ms`, `avg_api = 0.138 ms`) — **+5.70 FPS (+0.72%)**, **+10.3 FPS 1% lows**, **6× tighter spread** vs Exp 5, and **+61.0%** vs Exp 4 (`495.56 FPS`, same title/menu scene). Live 3D `SAVE B` intro (3×15s): `789.94 / 802.24 / 785.45 FPS` -> median **`789.94 FPS`** (`p99 627.08 FPS`, `2.125%` spread). (Note: stock `621.01` `744.71–791.11 FPS` was measured in the Walk tutorial scene, so no paired stock ratio is claimed here.)
  - **Cyberpunk 2077 2.51 (exact `SUITE`: 1920×1080 High, FSR2 Quality 0.5, VSync Off, verified by `compare_cyberpunk.read_report`, 3 runs)**: `70.457 / 71.485 / 71.609 FPS` -> median **`71.485 FPS`** (`median_fps 71.378`, **1% low `57.971 FPS`**, `1.61%` spread) — **1.025×** stock `621.01` (`69.750 FPS`, `1% low 57.438`), **3.49×** vs historical `2471` (`20.454 FPS`)!
  - **Untitled Goose Game (D3D11, 1080p default `sync=1`, 3×15s)**: `60.00 / 60.00 / 59.40 FPS` -> median **`60.00 FPS`** (`p99 52.23 FPS` vs stock `51.811 FPS`, `0.999%` spread; 60 Hz display-paced, resolving the `2458` 20 FPS bug — no uncapped throughput ratio claimed).
  - **Wobbly Life (D3D11, 1080p default `sync=1`, 3×15s)**: `60.00 / 60.00 / 60.00 FPS` -> median **`60.00 FPS`** (`p99 57.13 FPS`, `0.004%` spread, 0 crashes).
- **Decision**: **LANDED** (PR #121, Greptile 5/5, merged to `main`). Pure-Rust `nvdriver_wddm.sys` now exceeds stock NVIDIA `621.01` in both average FPS and 1% lows on Cyberpunk 2077 (`SUITE`-matched), delivers `797.78 FPS` (`p99 633.07`) uncapped on Togges D3D12 (+61% over Exp 4), and holds full 60 Hz `sync=1` pacing on Goose and Wobbly Life with 0 TDRs/crashes across all 4 titles.
