# nvdriver-windows Performance Findings

Distilled durable truths and rejected ideas from `perf/optimization_status.md`. Read before proposing new experiments.

## Established Truths

1. **Clock evidence (corrected 2026-12-16; live clocks wired 2026-12-20 Milestone 732).** Live R620 `0x2080_1037` hardware clocks (`+0x20` GPC, `+0x24` MCLK, `+0x28` VIDEO) are now wired into `0x2080_1002` and `0x2080_9004`. Under Cyberpunk 2077 2.51 High (`2508`), the RTX 5090 runs in P0 at full boost clocks (`~152 W`, `31% GPU`).
2. **GR Global Context Buffers in VRAM (`120.4×` geometry speedup, 2026-12-20 Milestone 732):** Allocating GPU-only GR global buffers (`BUNDLE_CB`, `PAGEPOOL`, `ATTRIBUTE_CB`, `RTV_CB`, `GFXP_POOL`, IDs 3..7) in SysMem over PCIe capped geometry throughput at `12.9 GB/s` (`467 ms` for 5.2M tris × 12 float4). Moving them to dedicated local GDDR7 VRAM (`0x7_8000_0000..0x7_8400_0000`, `Aperture::Video`, `cached: true`, `kind: 6`) lifted throughput to **`1,541.5 GB/s` (`3.92 ms`, `120.4×`)**.
3. **L2-Cached User `APERTURE` (`VOL=0`) + 64 KiB/2 MiB VRAM Pages (2026-12-20 Milestone 732):** User `APERTURE` allocations (`D3D12_HEAP_TYPE_UPLOAD` constant buffers, dynamic VBs, descriptor heaps) were mapped `VOL=1` (L2-bypassed), cutting Cyberpunk 2077 FPS by 3.3× (`21.78 -> 72.16 FPS`) and tripling Togges GPU-Util (`33% -> 10%`). Setting `Placement { cache: 4, kind: 6, alternate_kind: 6 }` when `!u.h_allocation.is_null()` (coherent via per-submit `BAR0_L2_SYSMEM_INVALIDATE`), enabling `LargePageSupported | DualPteSupported | Use64KBPages`, and setting 64 KiB / 2 MiB `LOCAL` alignment lifted 512 MiB random 64K walks `70.3×` and surpassed stock `621.01` on Cyberpunk 2077 (`72.16` vs `69.75 FPS`) at only **`31% GPU-Util`** (now CPU/KMD-bound!).
4. **Vulkan `NVGL` Segment Routing (2026-12-15, commit `1bf0733`):** Misclassifying `NVGL` bit `0x800` as `CrossAdapter` forced all 32 MiB Vulkan heaps into SysMem Segment 2 (`3.21 FPS`). Restricting `is_std_cross_adapter` to `!is_nvgl` moved Vulkan heaps to GDDR7 VRAM Segment 1, lifting 3DMark Solar Bay to **155–160 FPS** (~50× speedup).
5. **PresentMon on Cross-Adapter VirtIO DOD (2026-12-15):** PresentMon 2.6.1 must be invoked elevated with `--no_track_gpu --no_track_display` to record frame rows on `nvdriver_wddm.sys`.
6. **BAR0 traces during Steel Nomad, stock against `20.0.16.2542` (2026-12-24, `perf/traces/2026-12-24-steel-nomad-bar0/`):** Measured on the host with BAR0 trapped at run time. Stock takes about 400 interrupts a second and writes neither the user-mode doorbell `0xbb0090`, nor the translation invalidate `0xb830b0`, nor the flush `0x070000`, and does not touch `0xb80f10` / `0xb80f14` or `0x110c00..84`. nvdriver takes no interrupt, rings the doorbell 347,022 times (four per submission), issues 9,025 global invalidates and polls `0x110c80` about 1,140 times a second. At idle nvdriver makes no BAR0 access at all, so its idle power gap is not a polling cost. Rejected Ideas 1 and 2 below stay true for nvdriver as built (it needs the flush it issues); the open question is why stock does not need it.

7. **Follow-up to the BAR0 traces (2026-12-24, builds 2543 to 2551):** Same-boot A/B runs of Steel Nomad ruled out, each inside the run-to-run spread: submit-time translation invalidates, stock's cache attribute for system-memory pages, completion by interrupt (1.4 % slower, at 3 % of the completion thread's CPU time), the graphics clock (nvdriver's is higher) and stock's timeslices. All sustained-load single-function probes are at 0.98 to 1.06 of stock. The doorbell count was not tested. The cause is not named; what remains is hardware queues and the channel group layout. Table in `perf/traces/2026-12-24-steel-nomad-bar0/README.md`.

## Rejected Ideas

1. **Removing `BAR0_L2_SYSMEM_INVALIDATE` on submit (2026-12-15, Exp 1 `20.0.16.2304`):** Removing the entire `flush_tlb_gb202()` from `submit_d3d_async` / `dxgk_ddi_submit_command_virtual` caused `HwHung` / `ResetEng` on Node 2 (`0x005f404b`) because Blackwell `GB202` GPU L2 can hold stale SysMem lines without `BAR0_L2_SYSMEM_INVALIDATE`. Never skip L2 sysmem invalidation on CPU-written SysMem pushbuffers.
2. **Skipping `BAR0_MMU_INVALIDATE` (`SYS_MEMBAR | ACK_GLOBALLY`) on submit (2026-12-15, Exp 1b `20.0.16.2305`):** Splitting out `BAR0_MMU_INVALIDATE` and keeping only `BAR0_L2_SYSMEM_INVALIDATE` caused `GspEvt 0x1004` (MMU fault) + `ResetEng` on `heaven`. Keep full `flush_tlb_gb202` on submit.
3. **Measurement Trap — Locked Session (`LogonUI`) (2026-12-15):** Driver install triggers `LogonUI`; running PresentMon while locked causes `DXGI_STATUS_OCCLUDED` (~1,090 FPS false positive on `goose`). `bench.ps1` now aborts if `LogonUI` is active in the console session.
4. **32-entry MRU VA→PA cache in `read_d3d_gpfifo` (2026-12-15, Exp 4 `20.0.16.2308`):** Neutral (`goose` +0.16%, `heaven` -0.25%). `walk_va_to_pa` is not on the critical path for `goose` (62 Hz DWM-capped) or `heaven` (8.1 FPS). Reverted.
5. **Restricting `is_std_cross_adapter` to `(seg_pref & 1) == 0` (2026-12-15, Exp 5 `20.0.16.2309`):** Broke `dwm.exe` (`LogonUI=2` crash-loop) because DWM cross-adapter `NVDX` surfaces carry `seg_pref == 0x41` (`VRAM | Aperture`) with `nvda_flags & 0x800`. Keep `!is_nvgl && (nvda_flags & 0x800) != 0`.
6. **Blocking `fast_spin = 150 µs` inside `submit_d3d_async` (2026-12-15, Exp 6 `20.0.16.2311`):** Triggered `GspEvt 0x1004` / `ResetEng` by stalling `hw_completion_poller` before draining subsequent queued items. Keep `spin_us = 0` in `submit_d3d_async`.

## MTT controls on 2026-12-16

Check every active node and the Windows watchdog reports. The game process continued accumulating CPU time after GPU progress stalled on 2430. Treat a missing fresh Cyberpunk benchmark summary, hardware stall or black capture as a failed run. Validate the desktop first. DxgKrnl rejected shared local CPU-visible allocations and incompatible managed primary flags while idle on 2430.

Togges on the MTT display held 124.00 FPS across three 15-second windows with `SyncInterval=0`, VSync off and `FrameRateLimit=0`. A separate control disabled UE4 smoothing and fixed timing in Engine.ini in addition to those settings. The same stock driver then exceeded 770 FPS in the same tutorial scene. Preserve both config files for the comparison. A zero DXGI interval alone cannot establish an uncapped workload. Starting a screenshot task could pause gameplay. Keep the same foreground guard alive for the entire session, and check the scene before and after measurement.

## 2026-12-17 · Frame pacing on MTT

The game's reported minimum FPS uses different statistics from individual frame durations. On 2471 the first run reported a 12.590 minimum but the frame log yielded a 10.061 FPS 1% low. Keep paired frame logs and summaries, and exclude the entire visual pass from timing. The gap against 621.01 survives the improved control responses tested so far. FPS alone cannot distinguish power, scheduling, submission and presentation costs.

## 2026-12-17 · Togges on MTT

Windows attributed almost a full second of graphics engine activity per second to Togges in four samples immediately following timing. This counter reflects Windows accounting. The small time in Present and near-60 FPS rate with interval zero require examining queues, completion and current GPU performance state together.
