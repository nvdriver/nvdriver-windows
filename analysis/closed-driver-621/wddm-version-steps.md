# WDDM version steps from 2.6 to 3.2 (issues #152, #153, #175)

Static analysis and headers only. Binary: `nvlddmkm.sys` of 621.47, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`,
image base `0x140000000`. Headers: WDK and SDK 10.0.28000.

READ: seen in read-only Ghidra disassembly/decompilation or a header, not
verified through the REA tool. DOC: Microsoft documentation. INFERRED: a
conclusion neither states. Nothing here ran.

## What stock registers and answers (READ)

- `DriverEntry` `0x1461f00b0`: `DRIVER_INITIALIZATION_DATA` of `0x608` bytes,
  version `0x11007` (3.2).
- `0x1419473f0` picks the WDDM version from the `DriverModel` setting;
  `0x140e13b40` clamps it by interface version (`0xC004` allows `0x2700`,
  `0xF003` `0x3000`, `0x10004` `0x3100`).
- DRIVERCAPS `0x14195e160`: `SchedulingCaps` `0x4F`, version at `+0x150`.
  From `0x2700`: `MiscCaps` bit 4 (`IndependentVidPnVSyncControl`) from a
  per-chip query. From `0x2900`: `MaxHwQueuedFlips` at `+0x244` and
  `MemoryManagementCaps` bit 14. From `0x3000`: `MiscCaps` bit 6
  (`DisplayableSupport`) from a per-chip query.
- No DRIVERCAPS field switches hardware scheduling on. `D3DKMT_WDDM_2_7_CAPS`
  is filled by the OS; `0xB` is supported, enabled, independent VSync.
- DDI slots filled that belong to scheduling: `CreateHwQueue`,
  `DestroyHwQueue`, `SubmitCommandToHwQueue`, `ResetHwEngine`,
  `SetSchedulingLogBuffer`, `SetupPriorityBands`, `NotifyFocusPresent`,
  `SetContextSchedulingProperties`, `SuspendContext` (`0x14189cd40`),
  `ResumeContext` (`0x14189b750`), `ResumeHwEngine`, `PresentToHwQueue`.
- Left empty although the version is 3.2: `CreateHwContext`,
  `DestroyHwContext`, `SwitchToHwContextList`, `UpdateHwContextState`, all
  doorbell, native fence, dirty tracking and live migration slots.

## Steps (headers)

Table size is the part of `DRIVER_INITIALIZATION_DATA` that exists at that
version. "Required" is only stated where a source says it.

| Version | Table | New DDIs | Other additions | nvdriver | Required |
|---|---|---|---|---|---|
| 2.6 `0xB004` | `0x4C8` | (today) | | registered | |
| 2.7 `0xC004` | `0x4D0` | `ControlInterrupt3` | `IndependentVidPnVSyncControl`, `IoMmuSecureModeRequired`, GPU-P copy engine fields, `Hdr10MetadataSupport` | DDI written, not registered | `ControlInterrupt3` optional with independent VSync cap 0; remaining contracts not established |
| 2.8 `0xD001` | `0x4D0` | none | `NoHybridDiscreteDListDllSupport` | cap 0 | optional |
| 2.9 `0xE003` | `0x4F0` | `SetFlipQueueLogBuffer`, `UpdateFlipQueueLog`, `CancelQueuedFlips`, `SetInterruptTargetPresentId` | query types 34, 35; `MaxHwQueuedFlips`; aperture caps | no DDI; query types handled | INFERRED: flip queue DDIs only with hardware flip queue |
| 3.0 `0xF003` | `0x510` | `SetAllocationBackingStore`, `CreateCpuEvent`, `DestroyCpuEvent`, `CancelFlips` | `DisplayableSupport`, backing-store and CPU-event caps | no DDI | not established; stock fills all four |
| 3.1 `0x10004` | `0x560` | 4 native fence, 5 doorbell | query types 36 to 38, `NativeGpuFence` | no DDI; query types handled | stock leaves them empty |
| 3.2 `0x11007` | `0x608` | 21 slots: memory basis, dirty tracking, live migration, virtualization, native fence open/close/logs, `CollectDbgInfo2`, `NotifyContextPriorityChange`, `ResetDisplayEngine` | query types 39 to 48, feature interface | no DDI; query types 39, 40, 42 to 46 handled, 41, 47, 48 not | not established; stock fills only `CollectDbgInfo2` and `NotifyContextPriorityChange` |

Since 2.9 a driver reports optional features to the OS through the feature
query interface (`GUID_WDDM_INTERFACE_FEATURE` at 3.2, `DXGK_FEATURE_*`).
`DxgkDdiQueryInterface` of nvdriver returns `STATUS_NOT_SUPPORTED`.

What `dxgkrnl` does when something is missing was not read: no Windows
`dxgkrnl.sys` was analysed.

## Hardware queues need more than the version

- DOC: [D3DKMT_WDDM_2_7_CAPS](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmdt/ns-d3dkmdt-d3dkmt_wddm_2_7_caps)
  describes hardware-scheduling caps as introduced in 2.7, while the
  [WDDM overview](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/windows-vista-display-driver-model-design-guide)
  lists hardware-accelerated GPU scheduling under 2.6. The minimum interface
  for HAGS is therefore not established from these sources alone. Ordinary
  hardware-queue DDIs existed earlier still.
- The queue DDIs, context suspend and resume and the scheduling log arrived in
  headers 2.2 to 2.5, so a 2.6 table already has room for them. nvdriver
  registers the queue DDIs but none of `SuspendContext`, `ResumeContext`,
  `ResumeHwEngine`, `SetContextSchedulingProperties`,
  `SetSchedulingLogBuffer`, `SetupPriorityBands`, `NotifyFocusPresent`.
- DOC (`DXGKDDI_SUSPENDCONTEXT`): the call takes a context off the GPU,
  returns `STATUS_PENDING` and is completed by an interrupt carrying the
  suspend fence; without it within the TDR timeout the engine is reset.
- INFERRED: a node that reports `ContextSchedulingSupported` without these
  callbacks is unsafe.

## Node roles 16h, 17h, 18h (#175)

READ: `0x1419515e0` names them `Compute_0`, `Graphics_1`, `Compute_1`.
Whether they are required for hardware scheduling is not established.

## Open

- `dxgkrnl` checks at registration and adapter start per version.
- The handlers behind the scheduling slots listed above.
- Which of the 3.0 DDIs the OS calls without a matching cap.
