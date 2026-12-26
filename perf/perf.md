# nvdriver-windows Performance Handbook

Operating guide for measuring and optimizing `nvdriver_wddm.sys` on Windows 11 x64 (`GeForce RTX 5090`, Blackwell `GB202`).
Modeled on the disciplined `QuixiInfer` `perf/perf.md` methodology.

**Goal:** Beat proprietary NVIDIA `nvlddmkm.sys` (`621.01`) by **>2.0× frames/sec** across all games in the standard suite at identical resolution, settings, and visual quality.

Run a disciplined loop:

1. **Name the bottleneck from counters** before editing code.
2. **Measure a clean baseline** (3 repeats, median decides, track min/max/spread).
3. **Change one factor** at a time (small, reversible).
4. **Keep only verified wins** that pass `.\tools\validate_all.ps1` (6/6) and preserve identical visual quality.
5. **Record every experiment** (win, neutral, or rejected) in `perf/optimization_status.md` so the next pass starts from evidence, not memory.

## Files Under `perf/`

| File | Purpose |
|---|---|
| `perf/perf.md` | Method: metrics, timing rules, decision bars, host reality |
| `perf/optimization_status.md` | Append-only dated experiment notebook (one entry per pass) |
| `perf/findings.md` | Distilled durable truths and rejected ideas (read before proposing) |
| `perf/backlog.md` | Active beam of 5 optimization families ranked by expected gain, with target counters & kill criteria |
| `perf/scoreboard.md` | Hill-climbable score (geometric mean FPS & ratio vs stock) at each landed win |
| `perf/harness/bench.ps1` | Historical VirtIO measurements with PresentMon and kernel counters |

## Principles

- **Identical visual quality is the contract.** Never lower resolution, disable effects, skip draw calls, or drop frames. Every landed win must pass `.\tools\validate_all.ps1` (6/6) and visual screenshot verification.
- **The end-to-end FPS & 1% low decide; kernel counters explain.** Measure real PresentMon frame times (`avg FPS`, `median FPS`, `1% low FPS`) across 3 repeats, paired with `klog` submission/completion/TLB/pagewalk counters.
- **Never merge a change unless it improves performance** beyond the repeat spread (or unlocks a concrete bottleneck with zero regression).

## Standard benchmark suite on MTT

Use the same physical RTX 5090 in the Windows guest with MTT Virtual Display Driver at 1920×1080, 60 Hz. Verify an unlocked, foreground console, Audiosrv stopped and disabled, the loaded driver image, scheduler mode, game version, API, settings and starting scene. Record background load. Do not combine older VirtIO 1280×800 results, Heaven, or Togges D3D11 with these runs.

| Workload | API | Start of measurement | Three repeats per driver |
|---|---|---|---|
| Cyberpunk 2077 2.51 High | D3D12 | Built-in benchmark, after a separate visual pass | Three complete native reports with frame CSVs |
| Togges | D3D12 | High, 100% scale, stationary Walk prompt | Three 15 s windows |
| Untitled Goose Game | D3D11 | Opening garden path after loading | Three 15 s windows |
| Wobbly Life | D3D11 | Ultra, same local sidewalk and camera | Three 15 s windows |

Allow the scene to settle before each series. Verify gameplay before and after it. Keep screenshots, debuggers and sensor sampling outside scored windows. Run separate diagnostics for utilization, clock speeds, board power and kernel counters. Identify the source and window of each reading. Fixed compatibility values cannot establish power behavior. Stop on a hang, timeout, fault or recovery event and investigate before retrying.

Use [compare_cyberpunk.py](harness/compare_cyberpunk.py) for the native reports. For the other games collect PresentMon 2.6.1 with `--process_id PID --timed 15 --terminate_after_timed --no_track_gpu --no_track_display` and a distinct `--output_file` for each window. From the repository root run the following commands.

```sh
python perf/harness/presentmon.py togges --stock s1.csv s2.csv s3.csv --candidate c1.csv c2.csv c3.csv
python -m unittest discover -s perf/harness
```

Use `goose` or `wobbly` for those titles. Omit the candidate for a stock-only summary. Each CSV must capture a single DXGI process and swap chain with consistent presentation mode, positive intervals and a continuous clock. The tool checks the 15 s window within 0.5 s and rejects duplicate timings. Exit 2 indicates invalid input. Exit 1 preserves the measurements and flags a timing problem for review. Nonzero SyncInterval, median average within 2% of 60, 30, 20 or 15 FPS, or spread above 10% withhold the timing ratio. Clustering is only a review signal. Confirm actual frame limits, visual quality, foreground status and competing load independently.

Report median run-average FPS, min, max and spread (range divided by median). Also record median frame FPS and 1% low. The latter is 1,000 divided by the ascending frame time in ms at zero-based index floor(0.99 × N). The separate slowest-percent metric uses the mean of the slowest ceil(N / 100) intervals. Rerun a triplet above 10% spread. Exclude any settings mismatch or confounding load even if spread passes. Only report the geometric mean when all four matched, uncapped comparisons qualify on the same build. The target exceeds 2.00× stock in every game.

## Decision Rules

**LAND** a change only when ALL hold:
1. `.\tools\validate_all.ps1` passes 6/6 (`cargo fmt`, `clippy -D warnings`, all tests, PE32+ hygiene gate `<= 1024 B` stack, 0 SIMD/FP, `FORCE_INTEGRITY`).
2. Visual output is verified identical (no corruption, no dropped frames, no black screen, 0 TDRs/faults).
3. Target game(s) improve by **>= 3%** (low-risk change) or **>= 8%** (structural change), and the improvement exceeds the repeat spread.
4. No other standard case regresses beyond its repeat spread.
5. A counter explains why it won.

**REJECT** otherwise — revert the change immediately and record the numbers and reason in `perf/optimization_status.md` and `perf/findings.md`.

## Host Reality

- **GPU:** NVIDIA GeForce RTX 5090 (`GB202`, 32 GiB GDDR7, VFIO passthrough, 575 W limit)
- **Host CPU:** AMD Ryzen 9 9950X (16c/32t)
- **Guest OS:** Windows 11 Pro x64 (`win10` KVM VM, MTT Virtual Display Driver at `1920×1080`)
- **Stock Reference:** NVIDIA `nvlddmkm.sys` `32.0.16.2101` (`621.01`)
- **Target Driver:** Pure-Rust `nvdriver_wddm.sys` (`kernel-wddm`)
