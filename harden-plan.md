# Hardening plan: getting nvdriver-windows stable for real gaming

Status: plan approved 2026-12-23. Nothing in it is done yet; the driver is not stable for real gaming today.

Goal: a user can boot Windows on bare metal and play on nvdriver without babysitting it.
"Stable" is defined by the exit gate at the bottom, not by a feeling.

## Stage 0: close what we already know is broken (VM)
- Fix the kernel review findings raised on PR #147 (locking, adapter lifetime, overflow checks); merge.
- Timeout recovery: a GPU hang must end in a driver reset, not a blue screen (today the reset is refused).
- Vulkan device creation (#130). Without it Vulkan titles and translation layers cannot start.
- Each fix grounded in stock behaviour via REA, `validate_all` 6/6, boot guard armed.

## Stage 1: fault injection (VM)
- Force hangs, lost interrupts, failed allocations, out-of-VRAM, and app crashes mid-frame; each must recover.
- Driver restart, disable/enable, and uninstall/reinstall 50 times each with no leak and no bugcheck.
- Sleep, hibernate, fast startup, display off/on, session lock/unlock, fast user switch.
- Driver Verifier (standard set plus DDI compliance) on for every run in this stage.

## Stage 2: soak (VM)
- 12-hour loop of the four benchmarks; then 24 hours mixed (game + video playback + alt-tab script).
- Track per hour: frame time, VRAM and kernel pool use, handle counts, temperature, event log.
- How drift is judged, so two testers reach the same verdict:
  - The first hour is settling time and is not scored. Hour 2 is the reference.
  - Only matched windows are compared: the same workload at the same point of the loop, and idle points between loop iterations for memory and handles.
  - Fail if, against the reference window: median frame time is more than 3% higher or the 1% low more than 5% lower in any two consecutive hours; VRAM in use at an idle point is more than 64 MiB higher; the driver's kernel pool use at an idle point is more than 1 MiB higher and still rising over the last three hours; process or system handle counts at an idle point are more than 100 higher and still rising; steady-state GPU temperature under the same workload is more than 3 °C higher.
  - Any driver, display or application error in the event log is a failure regardless of the numbers.
- Thermal guard stays on: back off at 83 °C, kill at 87 °C.
- Tools: `perf/harness/soak.ps1` runs the loop and records the figures; `perf/harness/soak_judge.py` applies the rules above and prints PASS or FAIL with each reason. The judge's own limits are in its header: Wukong's frame time is not judged (the game writes no result file), and "kernel pool use" is the system's nonpaged pool, not a per-driver figure.

## Stage 3: game matrix (VM)
- 20 titles across DX11, DX12, Vulkan and OpenGL, ray tracing on where offered.
- Per title: launch, 30 minutes of play or its benchmark, alt-tab, resolution change, quit; compare a screenshot against stock for rendering errors.
- One issue per failure; a 1-hour fix is done on the spot, as agreed.

### Proposed matrix (2026-12-23)

Seventeen titles are installed in the test VM; three free titles are added because the installed set has almost no
Vulkan or OpenGL coverage. The API column is what the title is expected to use. What counts is the API that
presents the game's frames during the run, taken from PresentMon's present-runtime field for the game's process
(or the game's own renderer log where it writes one). The graphics DLLs a process has loaded are recorded as
supporting evidence only: a game can load several backends and draw with one.

| # | Title | Expected API | Notes |
|---:|---|---|---|
| 1 | Cyberpunk 2077 | D3D12, ray tracing | built-in benchmark; already in the paired suite |
| 2 | Black Myth: Wukong Benchmark Tool | D3D12, ray tracing | built-in benchmark; already in the paired suite |
| 3 | 3DMark (Steel Nomad, Solar Bay Extreme, Time Spy, Fire Strike) | D3D12, D3D11 | Fire Strike adds a D3D11 benchmark |
| 4 | No Man's Sky | Vulkan | blocked today by Vulkan device creation ([#130](https://github.com/nvdriver/nvdriver-windows/issues/130)) |
| 5 | Yakuza Kiwami | D3D11 | |
| 6 | Crash Bandicoot N. Sane Trilogy | D3D11 | |
| 7 | Spyro Reignited Trilogy | D3D11 | |
| 8 | LEGO City Undercover | D3D11 | |
| 9 | LEGO Party! | D3D12 or D3D11 | |
| 10 | Togges | D3D11 | ran in earlier sessions |
| 11 | Wobbly Life | D3D11 | ran in earlier sessions |
| 12 | Untitled Goose Game | D3D11 | ran in earlier sessions |
| 13 | Bluey: The Videogame | D3D11 | |
| 14 | Spiritfarer: Farewell Edition | D3D11 | |
| 15 | PHOGS! | D3D11 | |
| 16 | Lovers in a Dangerous Spacetime | D3D11 or D3D9 | |
| 17 | Heroes of Hammerwatch II | to be recorded | |
| 18 | Quake II RTX (free) | Vulkan, ray tracing | to install; blocked today by #130 |
| 19 | Dota 2 (free), run with `-vulkan` and again with `-dx11` | Vulkan, D3D11 | to install; offline demo or bot match only |
| 20 | SuperTuxKart (free, open source) | OpenGL | to install; blocked today by OpenGL framebuffer objects ([#159](https://github.com/nvdriver/nvdriver-windows/issues/159)) |

Japanese Ramen Simulator and Order of the Sinking Star are installed and serve as replacements if a title above
cannot be automated. With #130 and #159 open, titles 4, 18 and 20 and the Vulkan half of 19 cannot pass.
The exit gate therefore also requires **at least one passing title on each of D3D11, D3D12, Vulkan and OpenGL**:
18 of 20 alone could be reached with OpenGL still broken.

## Stage 4: bare metal (needs a person at the machine)
- First boot with a recovery path ready: stock package staged, boot guard armed, safe-mode instructions written down.
- Real monitor at native resolution and refresh rate, HDR, VRR, multi-monitor, hot-plug, audio over HDMI/DP.
- Fan and thermal behaviour without the hypervisor in between; idle power; sleep and wake.
- Anti-cheat reality check: list which games refuse test-signing mode. This is a signing limit, not a bug, and may decide which games are possible at all.

## Stage 5: trial weeks
- Daily gaming on nvdriver; a background logger records crashes, resets, hitches and temperatures.
- One command switches back to stock at any time.

## Exit gate ("stable for real gaming")
- Zero bugchecks and zero unrecovered hangs across stages 1–3, and two consecutive trial weeks.
- Every injected fault recovered; the 24-hour soak passes the drift rules of stage 2.
- At least 18 of 20 matrix titles pass, including at least one on each of D3D11, D3D12, Vulkan and OpenGL, with issues filed for the rest.
- Bare-metal checklist fully passed on a real monitor.
- Known limits written in the README (DLSS, anti-cheat, anything still open).

## Order and cost
- Stages 0–3 run in the VM with the guest agent, in parallel with the parity work; rough size two to three weeks.
- Stage 4 needs about two hours at the machine; stage 5 is calendar time.
- The matrix titles are proposed in stage 3; the owner may swap any of them.
