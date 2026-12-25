# User control of power, clocks and voltage: design

Status: **approved by the owner on 2026-12-24 (section 8). Implemented so far: step 1 of the work order (trace and
the below-minimum request), the host-side gate of issue #204, and the code of step 2 (watchdog, thermal channels,
restore-defaults path; section 4.1.1), which runs only behind a test switch and has not run on hardware yet.
Not implemented: the adapter-wide reset and the bus-level reset of 4.1 steps 3 and 4 (a stop that needs them
goes to step 5), the power and fan inputs of the watchdog, the trial, and any interface that raises a setting.**
No value above the stock defaults has been written to the GPU yet. The firmware's own thermal shutdown is never
disabled by anything described here.

The goal comes from the [mission](../README.md#mission): where NVIDIA restricts what the hardware can do, document
it and hand control to the user, with a safety shutdown that prevents hardware damage.

Grounding tags: **MEASURED** (observed on the RTX 5090 with stock 621.47), **READ** (found in the stock binaries),
**INFERRED**, **DECISION** (a choice of this design; the items the owner is asked to approve are listed at the end).

## 1. What stock allows today

| Control | Stock range on the RTX 5090 | Where the limit is enforced | Grounding |
|---|---|---|---|
| Board power limit | 400 W to 600 W, default 575 W | privilege check and range check in the kernel driver's handler of RM control `0x2080E61E`; `nvidia-smi` repeats the range check in user mode | MEASURED range and privilege refusal; READ range check |
| | | the GSP firmware refuses a value below the minimum itself (350 W: status `0x1F`, limit unchanged) | MEASURED on nvdriver, 2026-12-25 |
| | | whether the GSP firmware enforces its own ceiling above 600 W | **not known** (INFERRED: same kind of check) |
| Core and memory clock offsets, per-P-state voltage | set through NVAPI `SetPstates20` | RM control `0x2080E06B` (holds user-mode pointers), rebuilt by the kernel into flat `0x2080E06C`. Kernel checks entry counts and the P-state selector (READ); where the values are range-checked below that | READ; value checks **not known** |
| Frequency-voltage curve points | set through NVAPI | RM control `0x2080D02D`; no value limit in user mode | READ (from notes); kernel and firmware **not known** |
| Core voltage | set through NVAPI | RM control `0x2080F208`; user mode checks the control type only | READ; kernel and firmware **not known** |
| Fan speed | automatic curve; manual through NVAPI | RM control `0x2080C531`; no 0 to 100 limit in user mode | READ (from notes); kernel and firmware **not known** |
| Temperature target | set through NVAPI | RM control `0x2080C52D`; no value limit in user mode | READ (from notes); kernel and firmware **not known** |
| Power target of the tuning tools | set through NVAPI | RM control `0x2080E61B`; user mode clamps to the reported range | READ (from notes); kernel and firmware **not known** |

How the tuning requests travel (READ): the NVAPI ids `0x0700_00xx` / `0x0700_01xx` are not kernel escapes. NVAPI resolves
them in user mode into the RM controls above, which reach the kernel on the same RM-control escape path as
`nvidia-smi`. The set controls are in the families `0x2080_D0xx` (clock), `E0xx` (perf), `C5xx` (thermal and fan),
`F2xx` (voltage) and `E6xx` (power), not in `0x2080_20xx` as an earlier version of this table said.

State of nvdriver (2026-12-25): set controls of those five families that arrive through `D3DKMTEscape` are refused
with `0x1B` unless the caller has administrator rights, and a power limit outside the range the firmware reports is
refused with `0x1F` on the host, for administrators too
([#204](https://github.com/nvdriver/nvdriver-windows/issues/204)). A value above the reported maximum therefore
cannot be sent at all until the acknowledgements of section 4.3 are implemented. The pointer form `0x2080E06B` is
not forwarded to the firmware ([#205](https://github.com/nvdriver/nvdriver-windows/issues/205)).

The full trace of the power limit is in [PARITY_AND_UNLOCKS.md](PARITY_AND_UNLOCKS.md#where-stock-enforces-its-limits).

The driver side of each limit is ours to write. The firmware side is not: `nvdriver_wddm.sys` loads NVIDIA's signed
GSP firmware unchanged, so a ceiling inside the firmware is a hard boundary for this project (INFERRED until each
control is traced).

## 2. Principles

1. **Stock behaviour by default.** Without an explicit action by an administrator, every limit is what stock
   applies. Nothing in this design changes a default.
2. **The user decides, the driver informs.** The driver does not refuse a value because a vendor table says so. It
   refuses only what the firmware refuses, and it states, before applying, which protection a value passes (section 4).
3. **A raised setting is a trial until the user confirms it.** It reverts on its own unless confirmed, and it does
   not survive a restart unless the user asks for that after a completed stability run.
4. **Protection never depends on user mode.** The watchdog that reverts settings runs in the kernel driver and
   works when the tool that applied the setting has crashed or the desktop is frozen.
5. **Reverting is always safe and always possible.** One request restores every control to its default, from any
   state, and the watchdog uses that same path.
6. **The firmware's thermal protection stays on.** No control here touches the firmware's shutdown temperature or
   its slowdown behaviour.

## 3. Controls offered

| Control | Unit | Default range (as stock) | Extended range |
|---|---|---|---|
| Power limit | W | 400 to 600 | above 600 up to what the firmware accepts, see 4.3 |
| Core clock offset | MHz | the range stock's NVAPI path accepts | up to what the firmware accepts |
| Memory clock offset | MHz | as above | as above |
| Core voltage offset | mV or % | as above | as above |
| Fan floor / manual fan speed | % | as stock | 0 to 100; a fan setting below the automatic curve is treated as a raised setting |
| Temperature limit used by the watchdog | °C | 83 back off, 87 shut down load | may be lowered freely; may be raised only up to 3 °C below the firmware's slowdown threshold as reported by the GPU |

Each control exists in the design only once its stock path is traced (transport, parameters, both range checks).
Until then it is listed here and absent from the driver.

## 4. Protection layers

### 4.1 Kernel watchdog (always on while any setting is away from its default)

- Samples GPU temperature, hot-spot and memory temperature where reported, board power, fan tachometer, and the
  driver's own error counters. Period 100 ms.
- **Back off** (default 83 °C, or power above the applied limit by more than 5% for one second, or a fan that
  reads 0 rpm while commanded above 0): restore every control to its default, log the reason, tell the user
  interface. The workload keeps running.
- **Stop load** (default 87 °C, or temperature still rising 2 s after a back off): in addition, take the load off
  the GPU, in this order, each step bounded:
  1. Refuse new submissions and discard work that is queued in the driver but not yet given to the GPU.
  2. Disable and preempt every channel that is running or has work pending, the same operation the timeout
     reset uses to remove a hung channel. Bound: 1 s for all channels to report idle.
  3. If any channel has not stopped within that bound, perform the adapter-wide reset, which tears down all
     channels and leaves the GPU with default settings and no work. Bound: the reset's own timeout.
  4. If the adapter-wide reset fails, the driver knows neither whether work has stopped nor which settings are
     active. It keeps submissions blocked and requests a hardware reset of the device through the bus (a
     function-level or secondary-bus reset), which stops the GPU regardless of its state. **The driver has no
     such reset today**; it has to be traced on stock, implemented and verified by fault injection before any
     raised setting is offered. Until it exists, a failed adapter-wide reset leads directly to step 5.
  5. If that also fails, the state of the GPU is **unknown**: submissions stay blocked, the event is logged and
     shown, and only the firmware's own slowdown and shutdown remain as protection. The same holds when the
     load is gone (steps 1 to 4 succeeded) but the temperature is still at or above the threshold 5 s later.
     In neither case does the driver resume work on its own.
  Applications see a device-removed error. Work resumes only when the temperature is below the back-off
  threshold and, after step 3 or later, only for newly created devices; after step 5 only after a restart.
- **Fault** (a timeout reset, a GPU exception reported by the firmware, a lost sensor reading for 500 ms): restore
  defaults. A raised setting never survives a driver reset.
- A missing or implausible sensor reading counts as too hot. The watchdog cannot be switched off while a setting
  is away from its default; it can only be made stricter.

#### 4.1.1 What is implemented (work order step 2, build 20.0.16.2605)

State of the code, not of the proof: none of this has run on a GPU yet. Everything below is covered by host
tests only, and the watchdog runs only with the test switch described at the end.

- **Decisions** (`src/nvidia/src/gpu/oc_watchdog.rs`, a state machine without hardware access): the thresholds
  and bounds of 4.1 as written. Choices the text above leaves open, made here: the thresholds apply to the GPU
  temperature (the channel `nvidia-smi` shows), while hot-spot and memory temperature are read and reported
  but have no threshold yet; a sensor is "lost" after 500 ms without a reading, and until then the last reading
  is used; "still rising" means at least 1 °C above the temperature at the back off, compared once, 2 s later;
  after a back off the watchdog stays backed off for those 2 s even if the temperature falls at once; a restore
  that fails or cannot be done within 1 s stops the load, and submissions then stay refused until a restart.
- **Temperatures** (`src/nvidia/src/gpu/thermal_channels.rs`, `GspRuntimeSession::poll_thermal`): GPU, hot-spot
  and memory junction in one request (`0x2080853B`), after the channel list (`0x2080853A`). The list layout on
  the 620 firmware is MEASURED on one RTX 5090. The layout of the temperature reply on that firmware is
  INFERRED from its size alone. The channels are therefore used only after their GPU temperature agreed with
  the single read (`0x2080852B`) within 20 °C once per firmware start; otherwise, and after three replies
  without a plausible value, the single read is used. A value outside the channel's own range or outside
  -40..150 °C is treated as missing.
- **Restore defaults**: the power limit is set back to the value the firmware reported at the first read of the
  policy table after its start (INFERRED to be the default: that read precedes every set this driver forwards),
  through the same range check as any other set, and only if a set was forwarded since. Clock, voltage and fan
  restores are stubs that report "nothing to restore", because the driver cannot move those controls; they are
  called in the order clocks, voltage, power limit, fan.
- **Stop load, as implemented on the completion thread** (`kernel-wddm/src/dxgk/oc.rs`):
  1. Queued work of client contexts is reported to Windows as faulted, in order, and its context takes no more
     work (the existing path of work whose channel is gone). Paging work is not refused.
  2. Every client channel that owns work is torn down in GSP-RM with the routine of the timeout reset. For work
     that was in flight Windows is expected to follow with its own timeout reset. Not measured.
  3. **Not available.** The only adapter-wide reset in the driver is the one Windows starts
     (`DxgkDdiResetFromTimeout`); it discards scheduler state in step with Dxgkrnl and cannot be started by
     the driver. The step reports "not available" and the watchdog goes on.
  4. **Not available.** There is no bus-level reset. It still has to be traced on stock, implemented and
     verified by fault injection **before any raised setting is offered**.
  5. As designed: submissions stay refused until the device restarts.
  So today a stop either ends at step 2 or at step 5.
- **Not sampled yet**: board power, fan tachometer and the firmware's exception reports. The state machine has
  these inputs and tests for them; the driver does not feed them.
- **Reading the state**: `IOCTL_NV_ADMIN_OC_STATE` on the control device, read-only, no elevation needed. Every
  transition is in the kernel log (`OcWd`, `OcRestore`, `OcPwrDef`, `OcStopCh`, `OcRefuse`, `OcUnknown`,
  `ThermMap`, `ThermRaw`, `ThermSrc`).
- **Test switch**: bit `0x4000000` of `Trial\Exp` makes the watchdog run as if a setting were away from its
  default. `Trial\OcBackOffC` and `Trial\OcStopC` lower the thresholds (whole degrees; a value above the
  default is ignored). `Trial\OcForce` injects faults: 1 drops the sensor reading, 2 reports a fault, 4 reports
  step 2 as failed after carrying it out. Without the test bit the watchdog does not run, because no interface
  of this build moves a setting above its default.
- **Open, found while implementing**: the range check of issue #204 accepts a power limit up to the firmware's
  maximum (600 W on the measured card), which is above its default (575 W), from an administrator. The watchdog
  does not arm on that today. Work order step 3 has to arm it on any limit above the default, or refuse such a
  limit until then.

### 4.2 Trial and confirmation

- Applying a raised setting starts a trial of 30 s. Without a confirmation in that time the driver restores the
  previous values on its own.
- Steps are bounded per request (proposal: 25 W, 25 MHz core, 100 MHz memory, 10 mV), so a typing error cannot
  jump to an extreme. Reaching a far value takes several confirmed steps.
- Settings are volatile. They are gone after a restart, a sleep/resume, a driver reset or a bugcheck.
- "Apply at start" is a separate request. It is accepted only for a set of values that has completed a stability
  run (4.4) on this GPU, and it is cancelled by any fault while those values are active. On the next start after a
  bugcheck or an unclean shutdown the driver starts with defaults and says why.

### 4.3 Stating what a value exceeds

Before applying, the driver reports which of these the requested values pass, and the tool shows it and asks for
the matching acknowledgement:

| Boundary | Example on the RTX 5090 | Acknowledgement |
|---|---|---|
| Stock range | power limit above 600 W | "outside the range NVIDIA allows" |
| Connector rating | sustained board power above what the 12V-2x6 connector (600 W) and the slot (75 W) are rated for | "exceeds the rating of the power connector; connector and cable heating is not measured by the GPU" |
| Firmware refusal | a value the GSP firmware rejects | cannot be applied; reported as the hardware boundary |

The connector row matters because that heat is outside the GPU's sensors: the watchdog cannot see a connector
overheating. The driver can state it; it cannot protect against it.

**Second confirmation above 600 W (owner's condition, 2026-12-24).** A power limit above 600 W needs two separate
confirmations, not one. After the acknowledgements in the table, the tool asks again, on its own prompt:
"Are you sure? This may damage your hardware." Only an explicit yes to that second prompt sends the request.

- The second confirmation is required every time a value above 600 W is applied, including each step of a
  raise. It is never remembered.
- **At start.** A power limit above 600 W is never applied at start, because nobody is there to confirm it.
  A stored set that contains one is not applied at all: the GPU starts on its defaults, and the tool offers the
  stored set for applying with both confirmations. The driver does not substitute 600 W, because that would be
  a combination no stability run has passed (section 4.4). A user who wants settings applied at start keeps the
  power limit of that set at 600 W or below.
- **What the driver enforces.** A request above 600 W must carry both acknowledgements as separate fields, and the
  driver refuses it otherwise, so a tool cannot reach that range by leaving one out. The driver cannot verify
  that a person was actually asked: an administrator's script that fills in both fields is taken as the
  administrator's own decision. Tools in this repository must ask the two questions separately and must offer no
  option that answers the second one in advance.
- There is no switch that turns the second confirmation off.

## 4.4 Stability run

A built-in sequence the tool can start: a GPU load for a chosen time (minimum and default 10 min) with the
watchdog active, recording peak temperatures, power, clock, fan speed, corrected and uncorrected error counts and
any reset. The result is stored with the values tested.

The run **passes** only if all of these hold from its first to its last second:
- the tested values were the active values throughout (no watchdog back off, no stop load, no trial rollback, no
  restore to defaults for any reason);
- no driver reset, no GPU exception reported by the firmware, no uncorrected memory error, no bugcheck;
- no lost sensor reading, and the peak temperature stayed below the back-off threshold;
- the load ran for the full time and its result check, where the load has one, matched.

Anything else is a failed run, including a run that reaches its end at restored defaults. Only a passed run makes
values eligible for "apply at start", and only that exact set of values.

## 5. Interface

- **Kernel:** requests on the existing administrator-only control device (`\\.\NvAdminDevice`): query capabilities
  and ranges, apply (starts a trial), confirm, restore defaults, read watchdog state and log.
- **Tool:** a command-line program in `tools/` for all of the above. No setting is applied by installing the driver.
- **Existing tools:** `nvidia-smi -pl` works through the stock control within the stock range. Tuning tools that use
  NVAPI need NVAPI to enumerate the GPU first ([#158](https://github.com/nvdriver/nvdriver-windows/issues/158));
  requests from them go through the same watchdog and trial rules.

## 6. Work order

1. Trace on stock, read-only: the SET layouts and range checks of the clock, voltage and fan controls.
   Whether the firmware checks the power-limit range itself cannot be learned from stock, because stock's kernel
   handler rejects an out-of-range request before it reaches the firmware. It can be learned on nvdriver, where
   the host-side handler is ours: send one request **below the minimum** (the direction that cannot raise
   anything) straight to the firmware and record its answer. A refusal shows that the firmware checks the lower
   bound; an acceptance shows that it does not (the default is then restored at once). Either result says
   nothing certain about the upper bound: what the firmware does above 600 W stays **unknown** until an
   above-maximum request is sent, and that is an owner approval point (step 4).
2. Implement the watchdog, the restore-defaults path and the bus-level reset of 4.1 step 4, and prove them in the
   VM with default-range values only (the reset by fault injection: a forced hang with the adapter-wide reset
   made to fail):
   lower the watchdog thresholds below the idle temperature and check that each stage triggers and restores.
3. Implement the power limit within the stock range (parity with `nvidia-smi -pl`), then trial and confirmation.
4. **Owner approval point:** first request above a stock default. Each new control and each extended range starts
   with the smallest step, in the VM, with temperature and power logged.
5. Clock offsets, voltage, fan, in that order, each after its trace.

## 7. What this design does not do

- It does not modify, patch or replace the GSP firmware or the VBIOS.
- It does not disable or raise the firmware's thermal slowdown or shutdown.
- It does not measure or protect against heating of the power connector or cable.
- It does not make a setting persistent without a passed stability run and a separate request.

## 8. Decisions (approved by the owner, 2026-12-24)

All five are approved. Decision 1 is approved with one condition added by the owner: a second "are you sure, you
may damage your hardware" confirmation for any power limit above 600 W (section 4.3).

1. The principle in 4.3: values beyond the connector rating are allowed with an explicit acknowledgement, not
   refused, and above 600 W with the second confirmation.
2. Watchdog thresholds 83 °C back off and 87 °C stop load as defaults, user-adjustable only within the bounds in
   section 3.
3. Trial time 30 s and the step bounds in 4.2.
4. "Apply at start" only after a passed stability run.
5. Approval to send, on nvdriver, one power limit request below the minimum directly to the firmware (step 1 of
   the work order). It cannot raise anything; it is listed because it is a write outside the default range.
