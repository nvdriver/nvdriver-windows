# nvdriver-windows Optimization Backlog (Active Beam)

Ranked by expected end-to-end FPS impact on the RTX 5090 WDDM gaming suite. Each family targets a named kernel counter and has explicit kill criteria.

---

## Family 1: Eliminate Redundant GPU MMU TLB + L2 Flushes (`flush_tlb_gb202`)
- **Bottleneck:** `dxgk_ddi_submit_command_virtual` (`dxgk.rs:5302`) and `submit_d3d_async` (`hw_exec.rs:2800`) call `flush_tlb_gb202()` unconditionally on **every single submission**. Each call performs synchronous BAR0 MMIO spin-waits and invalidates the GPU MMU TLB + L2 cache, thrashing texture/shader caches and stalling the GPU pipeline even when zero page tables changed.
- **Target counter:** `tlb_flushes_per_sec` (currently `1:1` with submits; target `< 1%` — only flush when `pt_dirty` was set by `UPDATE_PAGE_TABLE`, `map_gr_va_at`, or `bind_vaspace_live`).
- **Expected gain:** +15% to +60% FPS on draw-heavy frames (Togges, Heaven, Goose).
- **Kill criteria:** Reject if `avg FPS` gain `< 3%` across all 3 standard cases or any GPU MMU fault occurs.

## Family 2: Eliminate Artificial `100 µs` Queue Delay + `KEVENT` Immediate Poller Wakeup
- **Bottleneck:**
  1. `hw_completion_poller` (`dxgk.rs:3907`) artificially refuses to dispatch any `d3d_q` item until `now_us - item.enqueued_us >= 100` µs!
  2. When idle past the 20 ms burst window, `hw_completion_poller` sleeps via `KeDelayExecutionThread` (Windows default 15.6 ms timer tick!) instead of waking immediately on a `KEVENT` signaled by `dxgk_ddi_submit_command_virtual`.
- **Target counter:** `q_dispatch_delay_us` (currently `>= 100 µs` + up to `15,600 µs` wakeup jitter; target `< 5 µs`).
- **Expected gain:** +10% to +40% FPS and dramatically tighter 1% lows.
- **Kill criteria:** Reject if UMD ring-write race appears (0 faults required) or gain `< 3%`.

## Family 3: Page-Walk & GPFIFO Mapping Cache (Eliminate `MmMapIoSpaceEx` IPI Shootdowns)
- **Bottleneck:** On **every single D3D submission**, `read_d3d_gpfifo` -> `walk_va_to_pa` calls `MmMapIoSpaceEx` + `MmUnmapIoSpace` for PD4/PD3/PD2/PD1/PD0/PT + the GPFIFO page itself (up to 6 map/unmap pairs per submit!). On Windows x64, `MmUnmapIoSpace` triggers cross-core IPI TLB shootdowns across all vCPUs!
- **Target counter:** `mm_map_calls_per_submit` (currently 4–6; target `< 0.05` via an MRU 16-entry `(va_page -> pa, mapped_va)` cache invalidated on `pt_dirty`, plus persistent mapping of active GPFIFO ring pages).
- **Expected gain:** +20% to +100% FPS on CPU/submit-bound games (Goose, Togges, Heaven).
- **Kill criteria:** Reject if stack frame exceeds 1024 B, VA teardown leaks, or gain `< 5%`.

## Family 4: Direct Hardware Interrupt Completion (`DxgkDdiInterruptRoutine` MSI-X) & Lockless Fast-Path
- **Bottleneck:** GPU completions are currently discovered by a background polling thread (`hw_completion_poller`) instead of `DxgkDdiInterruptRoutine` notifying `DxgkCbNotifyInterrupt(DMA_COMPLETED)` directly at DIRQL on the GPU's `NON_STALL_INTERRUPT` (`0x2001_0008`). Also `dxgk_ddi_submit_command` (Node 2 paging) blocks synchronously up to `5,000 µs`.
- **Target counter:** `fence_notify_latency_us` and `dxgk_submit_cpu_us`.
- **Expected gain:** +10% to +35% FPS and tighter frame pacing (1% low).
- **Kill criteria:** Reject if DIRQL race/deadlock occurs or gain `< 8%` (structural change bar).

## Family 5: Cross-Adapter Blit / Memory Segment & Cacheability Optimization
- **Bottleneck:** In KVM/VFIO cross-adapter setups (RTX 5090 → VirtIO GPU DOD), DWM reads cross-adapter swapchain surfaces from Segment 2 (SysMem). Optimizing Segment 2 cacheability (`Cached` vs `WriteCombined`), allocation alignment, `DxgkDdiBuildPagingBuffer` `TRANSFER_VIRTUAL` batching, and removing unnecessary `state_lock` acquisitions in `submit_command_virtual` reduces frame-present wall time.
- **Target counter:** `present_copy_ms` / `MsBetweenPresents` on Togges and Unigine Heaven.
- **Expected gain:** +20% to +100% on cross-adapter-bound workloads (Togges, Heaven).
- **Kill criteria:** Reject if visual corruption or VidMm errors occur, or gain `< 5%`.
