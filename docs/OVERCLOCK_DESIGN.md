# User control of power, clocks and voltage: design for approval

Status: **proposal, nothing implemented.** No value above the stock defaults has been written to the GPU, and none
will be until the owner approves this design. The firmware's own thermal shutdown is never disabled by anything
described here.

The goal comes from the [mission](../README.md#mission): where NVIDIA restricts what the hardware can do, document
it and hand control to the user, with a safety shutdown that prevents hardware damage.

Grounding tags: **MEASURED** (observed on the RTX 5090 with stock 621.47), **READ** (found in the stock binaries),
**INFERRED**, **DECISION** (a choice of this design; the items the owner is asked to approve are listed at the end).

## 1. What stock allows today

| Control | Stock range on the RTX 5090 | Where the limit is enforced | Grounding |
|---|---|---|---|
| Board power limit | 400 W to 600 W, default 575 W | privilege check and range check in the kernel driver's handler of RM control `0x2080E61E`; `nvidia-smi` repeats the range check in user mode | MEASURED range and privilege refusal; READ range check |
| | | whether the GSP firmware enforces its own ceiling above 600 W | **not known** |
| Core and memory clock offsets | set through NVAPI by tuning tools | RM control family `0x2080_20xx`; parameter layout and range checks | **not traced** |
| Core voltage offset | set through NVAPI by tuning tools | not identified | **not traced** |
| Fan speed | automatic curve; manual through NVAPI | not identified | **not traced** |
| Temperature target | fixed by the vendor | not identified | **not traced** |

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
- **Stop load** (default 87 °C, or temperature still rising 2 s after a back off): in addition, stop submitting
  work to the GPU until the temperature is below the back-off threshold; applications see a device-removed error.
- **Fault** (a timeout reset, a GPU exception reported by the firmware, a lost sensor reading for 500 ms): restore
  defaults. A raised setting never survives a driver reset.
- A missing or implausible sensor reading counts as too hot. The watchdog cannot be switched off while a setting
  is away from its default; it can only be made stricter.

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

### 4.4 Stability run

A built-in sequence the tool can start: a GPU load for a chosen time (default 10 min) with the watchdog active,
recording peak temperatures, power, clock, fan speed, corrected and uncorrected error counts and any reset. The
result is stored with the values tested. Only a passed run makes values eligible for "apply at start".

## 5. Interface

- **Kernel:** requests on the existing administrator-only control device (`\\.\NvAdminDevice`): query capabilities
  and ranges, apply (starts a trial), confirm, restore defaults, read watchdog state and log.
- **Tool:** a command-line program in `tools/` for all of the above. No setting is applied by installing the driver.
- **Existing tools:** `nvidia-smi -pl` works through the stock control within the stock range. Tuning tools that use
  NVAPI need NVAPI to enumerate the GPU first ([#158](https://github.com/nvdriver/nvdriver-windows/issues/158));
  requests from them go through the same watchdog and trial rules.

## 6. Work order

1. Trace on stock, read-only: the SET layouts and range checks of the clock, voltage and fan controls; what the
   firmware answers to an out-of-range power limit request **in the direction of safety only** (a value below the
   minimum), which shows whether the firmware checks the range itself without raising anything.
2. Implement the watchdog and the restore-defaults path, and prove them in the VM with default-range values only:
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

## 8. Decisions asked of the owner

1. The principle in 4.3: values beyond the connector rating are allowed with an explicit acknowledgement, not
   refused. (Alternative: refuse above the connector rating.)
2. Watchdog thresholds 83 °C back off and 87 °C stop load as defaults, user-adjustable only within the bounds in
   section 3.
3. Trial time 30 s and the step bounds in 4.2.
4. "Apply at start" only after a passed stability run.
5. Approval to send, on stock, one power limit request below the minimum (step 1 of the work order). It cannot
   raise anything; it is listed because it is a write outside the default range.
