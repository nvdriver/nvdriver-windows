# Stock Windows hardware baseline: RTX 2070 (TU106 / SM75)

**Status: partial baseline; owner-reported hardware confirmed, stock capture pending.** This is the tracker worksheet for the
first RTX 2070 stock Windows capture, following upstream [issue #46](https://github.com/nvdriver/nvdriver-windows/issues/46)
and [issue #47](https://github.com/nvdriver/nvdriver-windows/issues/47).
The fork's GitHub issue creation is currently pending because Issues is disabled.

Before we start messing with the driver, let's find out what the existing one actually does.
I'm asking the GPU for receipts, not requesting its resignation.

## CPU, GPU, PCI ID, VBIOS & VRAM

| Observation | Value |
| --- | --- |
| CPU | Intel Core i7-10750H (owner-confirmed) |
| CPU topology | 6 physical cores / 12 logical threads (owner-confirmed) |
| GPU | NVIDIA GeForce RTX 2070, reported by owner from `nvidia-smi` |
| VRAM capacity | 8 GB (owner-confirmed via `nvidia-smi`; raw output not yet attached) |
| Target architecture | TU106 / SM75 (reference spec; exact PCI ID and runtime CC pending capture) |
| Reference PCI ID | 10DE:1F02 (not the test laptop's confirmed ID) |
| Actual PCI vendor:device | Pending |
| PCI subsystem vendor:device and revision | Pending |
| Segment:bus:device.function and location path | Pending |
| Actual VBIOS version | Pending |
| Raw framebuffer total (MiB) / BAR1 | Pending |
| PCI configuration-space dump (range, method, timestamp, digest) | Pending |
| Stock NVIDIA driver version, INF, provider | Pending |
| Windows build / WDDM version | Pending |
| Stock PCIe link, GSP firmware field, telemetry | Pending |
| PyTorch/CUDA build and inference correctness (optional) | Pending |
| Test environment / laptop display routing | Pending |

The owner confirmed the machine's CPU, GPU name and 8 GB VRAM on 2026-12-17.
No raw `nvidia-smi` transcript or CPU inventory was supplied, so these are owner-reported
facts, not an independently collected stock Windows trace [O] or test-driver silicon [H] result.
CPU hosts Pi, Node.js, databases and orchestration; the RTX 2070 is the intended
local inference device; RAM capacity and available memory remain unknown.
Keep the nominal spec separate from an observed value. RTX 2070 candidates are
1F02, 1F07, 1F10, 1F14, 1F50, and 1F54; do not report an RTX 2060 as a 2070.

## Test environment

Use the existing stock Windows install and NVIDIA-signed driver for inventory.
No experimental driver, test-signing, Secure Boot changes, firmware flashing,
PCI writes or resets. Do not install any third-party kernel utility on the daily
driver to get a dump. Full stock Windows evidence has not been captured yet.

### 1. Capture stock identity and telemetry (read-only)

Run in native Windows PowerShell from the repository root. The only writes are
local evidence files in the already-gitignored captures/stock directory.

~~~powershell
$Out = "captures\stock\tu106-$(Get-Date -Format yyyyMMdd-HHmmss)"
New-Item -ItemType Directory -Path $Out -Force | Out-Null

Get-CimInstance Win32_OperatingSystem |
    Select-Object Caption, Version, BuildNumber |
    ConvertTo-Json | Set-Content "$Out\windows.json"

Get-CimInstance Win32_Processor |
    Select-Object Name, NumberOfCores, NumberOfLogicalProcessors |
    ConvertTo-Json | Set-Content "$Out\cpu.json"

$gpu = Get-PnpDevice -PresentOnly -Class Display |
    Where-Object InstanceId -Like 'PCI\VEN_10DE*'

$gpu | ForEach-Object {
    $device = $_
    $keys = @('DEVPKEY_Device_HardwareIds',
              'DEVPKEY_Device_LocationPaths',
              'DEVPKEY_Device_DriverVersion',
              'DEVPKEY_Device_DriverProvider',
              'DEVPKEY_Device_DriverInfPath')
    foreach ($key in $keys) {
        Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName $key -ErrorAction Continue |
            Select-Object KeyName, Data
    }
} | ConvertTo-Json -Depth 5 | Set-Content "$Out\pnp-properties.json"

nvidia-smi --query-gpu=index,name,pci.bus_id,pci.device_id,driver_version,vbios_version,memory.total --format=csv |
    Set-Content "$Out\nvidia-inventory.csv"
nvidia-smi -q | Set-Content "$Out\nvidia-full-private.txt"

python tools\turing_inference_probe.py --driver-label stock |
    Set-Content "$Out\inference-inventory.json"
~~~

Check command exit statuses and review outputs locally; if a field is unsupported,
mark it unavailable rather than supplying a guess. Obtain WDDM version through
DxDiag's Display tab (Driver Model). Confirm the actual PCI subsystem and revision
through Device Manager > Display adapters > GPU > Properties > Details >
Hardware Ids. Do not export all system device information publicly.

The optional existing inference probe requires a compatible CUDA-enabled PyTorch.
Explicitly select the correct CUDA ordinal, not necessarily the nvidia-smi index.
Run stock only and stop on timeout or failure. See [TURING_INFERENCE.md](TURING_INFERENCE.md) and the [SGLang preflight](TURING_SGLANG.md).
A GPU discovery result is not an inference pass.

### 2. PCI configuration-space capture (separate gate)

PnP Hardware Ids are **not** a raw config dump. Record the exact PCI
segment/bus/device/function, tool and version, time, actual readable byte range,
and SHA-256 of any locally saved dump. Never infer extended config bytes.

Microsoft documents supported configuration-space access methods in
[Accessing PCI Device Configuration Space](https://learn.microsoft.com/en-us/windows-hardware/drivers/pci/accessing-pci-device-configuration-space).
Unsupported methods can cause a bugcheck. Therefore collect the raw dump only in
an already-authorized lab/debugger environment where a documented read-only
method is supported, while the stock driver is loaded. Microsoft's
[WinDbg !pci command reference](https://learn.microsoft.com/en-us/windows-hardware/drivers/debuggercmds/-pci)
describes raw output and its range/target limitations. If supported in that
environment, use a targeted read for the identified device (not a bus-wide
scan); the documented raw offset range is 00–FF. Do not use PCI write commands,
modify security settings, or try unsupported access tools. If no safe method
exists for the hardware, mark the raw dump pending. VM PCI config may differ from
bare metal; preserve the environment label, never substitute one silently.

### 3. Evidence review before upstream submission

Keep files local in captures/stock. Omit GPU UUID, unit serials, monitor serials,
process lists, user/host names, private paths, and unique platform identifiers
when posting the issue. Review dump ranges for identifying strings and addresses.
Share only needed normalized bytes/fields and sanitized summaries; do not upload
driver binaries, firmware, VBIOS images or debug dumps to Git.

## Milestones reached

- [x] Owner-reported CPU and GPU model / nominal VRAM recorded (not raw capture)
- [ ] Stock PCI identity and VRAM/VBIOS inventory
- [ ] Stock PCI configuration-space capture
- [ ] Stock Windows driver and WDDM record
- [ ] Stock inference correctness probe result (optional)
- [ ] Full six-step offline gate for experimental driver
- [ ] Clean driver bind in disposable passthrough Windows VM
- [ ] Turing firmware/engine initialization
- [ ] NVML and CUDA compute correctness
- [ ] Clean experimental unload

Do not check a box until the corresponding observation exists. Stock observations
may be tagged [O] after capture; test-driver live silicon [H] is entirely
separate. Do not load the experimental driver until the full offline gate passes
and the stock baseline has been recorded. See [TU106 port notes](TU106_PORT_NOTES.md).

## WinDbg logs, Event Viewer entries and failing DDI/RM calls

Pending. No experimental driver run; no failures or success are asserted.
