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
- Track per hour: frame time, VRAM and kernel pool use, handle counts, temperature, event log. Any upward drift is a failure.
- Thermal guard stays on: back off at 83 °C, kill at 87 °C.

## Stage 3: game matrix (VM)
- 20 titles across DX11, DX12, Vulkan and OpenGL, ray tracing on where offered.
- Per title: launch, 30 minutes of play or its benchmark, alt-tab, resolution change, quit; compare a screenshot against stock for rendering errors.
- One issue per failure; a 1-hour fix is done on the spot, as agreed.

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
- Every injected fault recovered; no drift in the 24-hour soak.
- At least 18 of 20 matrix titles pass, with issues filed for the rest.
- Bare-metal checklist fully passed on a real monitor.
- Known limits written in the README (DLSS, anti-cheat, anything still open).

## Order and cost
- Stages 0–3 run in the VM with the guest agent, in parallel with the parity work; rough size two to three weeks.
- Stage 4 needs about two hours at the machine; stage 5 is calendar time.
- Open: the list of 20 matrix titles.
