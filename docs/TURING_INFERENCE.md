# Turing: inference first, bragging rights later

An RTX 2070 is not obsolete just because somebody released a prettier graphics card.
This fork is going to find out how much useful local intelligence Turing can still run.

## What we're actually doing

The target is the GeForce RTX 2070 family (TU106, compute capability 7.5 / SM75).
Desktop and notebook variants matter, particularly the laptop's power and display routing.
No assumptions about the owner's exact subsystem, firmware, memory bandwidth or thermal budget.

NVIDIA's [supported GPU table](https://download.nvidia.com/XFree86/Linux-x86_64/595.84/README/supportedchips.html)
lists the device IDs below; their architecture/compute-capability table is
[here](https://developer.nvidia.com/cuda/gpus).

- 10DE:1F02
- 10DE:1F07
- 10DE:1F10
- 10DE:1F14
- 10DE:1F50
- 10DE:1F54

Some mobile Max-Q models share device IDs with other 2070 variants. Obtain the actual
subsystem ID before claiming support for any particular laptop.

The RTX 2070 ID list and TU106 sibling admission table were cross-checked against
[upstream Linux generated hardware inventory](https://github.com/nvdriver/nvdriver/blob/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9/src/nvidia/src/hardware/generated.rs) and
[pciutils v3.8.0](https://kernel.googlesource.com/pub/scm/utils/pciutils/pciutils/+/refs/tags/v3.8.0/pci.ids).
See [TU106 port notes](TU106_PORT_NOTES.md) for scope and remaining boot blockers.

## Current evidence ledger

| Layer | Status |
| --- | --- |
| PCI admission + INF matching | Implemented on this development branch; static cross-check and test fixtures |
| Turing architecture / GSP path | Existing upstream offline code, no new firmware assumptions |
| CUDA discovery | Not verified on RTX 2070 under this driver |
| FP32 / FP16 compute | Probe available; hardware execution not verified |
| Local model inference | Not verified |
| SGLang SM75 | Per-operation FP16 preflight available; not run on owner hardware |
| Laptop power/thermal/display routing | Not verified |
| Full Windows 6/6 validation gate | Pending; required before any test-driver load |

This is an experimental branch, not a release. Recognizing a PCI ID is not
the same as running a neural network. (Tragically, yes, we have to do the math.)

Upstream's [parity report](PARITY_AND_UNLOCKS.md) records live AI compute on
RTX 5090. Those results do not transfer to Turing by association.
The clean-room kernel miniport may also require compatible user-installed NVIDIA
user-mode libraries and signed firmware. Neither is bundled by this fork.

## Milestone 0: establish a stock-driver baseline

Track the exact stock Windows capture in the [TU106 baseline worksheet](TU106_STOCK_BASELINE.md), including the raw PCI config-space dump as a separate gate.

Use native Windows Python and an already-working stock NVIDIA driver.
Do not replace your display driver, disable Secure Boot, or install anything for this step.

Get the physical PCI IDs first in PowerShell:

~~~powershell
Get-PnpDevice -PresentOnly -Class Display |
  Where-Object { $_.InstanceId -like 'PCI\VEN_10DE*' } |
  ForEach-Object {
    $_ | Select-Object FriendlyName, InstanceId
    Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_HardwareIds |
      Select-Object -ExpandProperty Data
  }
~~~

Then use the new inventory probe from the repository root. It does not import PyTorch.

~~~powershell
python tools\turing_inference_probe.py --driver-label stock
~~~

If a compatible CUDA-enabled PyTorch is **already installed**, explicitly choose
the CUDA ordinal and run the bounded compute probe:

~~~powershell
python tools\turing_inference_probe.py --driver-label stock --compute --device 0
~~~

The CUDA ordinal is not necessarily the nvidia-smi index; check your device
selection. The probe rejects non-RTX-2070 and non-SM75 devices in compute mode.
It copies small deterministic tensors, runs a two-layer ReLU network on GPU in
FP32 and FP16, copies back and compares to an exact CPU reference. A wrong output,
missing CUDA, failure, or timeout is not a pass. No CPU fallback, no downloads,
no model weights, no privileged changes. The elapsed time is diagnostic, not a benchmark.
A successful inventory result alone says nothing about compute.

Collect the JSON output locally. The driver label is supplied by the operator,
not measured provenance. Independently record actual loaded driver, exact commit,
Windows build, subsystem ID, WDDM version and PyTorch/CUDA versions. Do not publish
unredacted hardware captures. Keep raw logs in the gitignored captures/stock or
captures/ours directories, as applicable.

Unit tests without GPU:

~~~powershell
python tools\test_turing_inference_probe.py
python tools\test_turing_sglang_preflight.py
powershell -NoProfile -ExecutionPolicy Bypass -File tools\validate_all.ps1
~~~

The branch-scoped Windows Actions workflow requests the same full offline gate.
A green offline result is not a hardware result. If Actions is disabled on the
fork or the runner fails, the gate remains pending.

## Milestone 1: driver bring-up in an isolated test environment

Follow [GPU_BRINGUP_GUIDE.md](GPU_BRINGUP_GUIDE.md). Only load a test-signed driver
after the full offline gate passes, in a disposable passthrough Windows VM with a
fallback display, KDNET and crash dumps. If the laptop cannot provide isolated GPU
passthrough, use a dedicated lab system instead; do not gamble with the daily driver.

- Capture exact stock behavior using matching Windows and user-mode versions.
- Validate observed chip identity, Turing GSP/engine exposure, firmware boot,
  GMMU V2 and cleanup; do not borrow Blackwell register sequences.
- Verify CUDA discovery, context create/destroy, bounded device allocation,
  host/device transfer integrity and kernel execution.
- Repeat the deterministic probe in the same VM using the experimental driver
  only after offline gate and stock baseline. Record both successful and failed steps.
- Stop on a timeout, TDR, bugcheck, or unexpected status. Keep the dump; investigate
  the underlying contract instead of patching around symptoms.

## Milestone 2: actual local inference

For the owner’s i7-10750H / 8 GB RTX 2070 machine, prioritize the [SGLang compatibility preflight](TURING_SGLANG.md) on the stock driver, using the actual inference environment (WSL or Linux if applicable). This separates CUDA, PyTorch attention and bundled kernel failures from WDDM issues. A successful stock run cannot validate the experimental miniport.


Only after the correctness probe passes:

1. Test llama.cpp with an SM75-compatible CUDA build and the same small quantized
   local GGUF on both drivers. Start with a 1B–3B model, modest context and GPU
   offload; record actual available VRAM before increasing either.
2. Compare deterministic prompt evaluation and generation. Record backend,
   GPU-offloaded layers, context, model digest, generated tokens, peak VRAM and
   prompt/generation throughput separately. Disclose any CPU offload.
3. Exercise repeated allocation/free, mixed-precision operations and long-context
   growth; document failures and performance variance, not just the prettiest run.
4. Once native compute is stable, test Ollama and optionally DirectML on the same
   model class. WSL2 GPU virtualization is a separate milestone, not inherited from
   native WDDM success.

FP16 and quantized inference are the priorities. Native BF16 and newer tensor
formats are not assumed available on Turing. Do not spoof architecture capabilities.

## Definition of done

A reproducible stock-versus-experimental comparison on the identified RTX 2070,
matching numerical results, real GPU offload, reproducible performance, no GPU
hangs, and clean unload/recovery. Only then call a workload verified.

The goal is useful local compute with receipts, not a beautifully formatted BSOD.
