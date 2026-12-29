# WDDM version steps from 2.6 to 3.2 (issues #152, #153, #175)

Binary: `nvlddmkm.sys` of 621.47, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`,
image base `0x140000000`. Headers: WDK and SDK 10.0.28000.

READ: read-only Ghidra analysis or header inspection. DOC: Microsoft
documentation. INFERRED: a conclusion neither states. OBSERVED: a result
from the linked prior capsweep. No new runtime results are reported here.

## Registration, headers and the OS-reported driver model

- READ: 621.47 `DriverEntry` at `0x1461f00b0` registers
  `DRIVER_INITIALIZATION_DATA` of `0x608` bytes with interface `0x11007`.
  The SDK 26100 header calls that value `DXGKDDI_INTERFACE_VERSION_WDDM3_2`;
  SDK 28000 defines the same macro as `0x11008`. See [#445] for both pinned
  headers and the registration trace.
- OBSERVED (prior capsweep, linked in [#445]): `KMTQAITYPE_DRIVERVERSION`
  returned decimal `3200` on stock 621.47 and `2600` on nvdriver build 2534.
  Windows reports these driver-model values separately from DDI registration.
  The miniport's query ordinal `29` is `DXGKQAITYPE_WDDMDEVICECAPS`, a caps
  query; the recorded `0x3300` there is not a version measurement.

## Internal stock capability paths (READ)

- `0x1419473f0` picks the WDDM version from the `DriverModel` setting;
  `0x140e13b40` clamps it by interface version (`0xC004` allows `0x2700`,
  `0xF003` `0x3000`, `0x10004` `0x3100`).
- DRIVERCAPS `0x14195e160`: `SchedulingCaps` `0x4F`, version at `+0x150`.
  From `0x2700`: `MiscCaps` bit 4 (`IndependentVidPnVSyncControl`) from a
  per-chip query. From `0x2900`: `MaxHwQueuedFlips` at `+0x244` and
  `MemoryManagementCaps` bit 14. From `0x3000`: `MiscCaps` bit 6
  (`DisplayableSupport`) from a per-chip query.
- DDI slots filled that belong to scheduling: `CreateHwQueue`,
  `DestroyHwQueue`, `SubmitCommandToHwQueue`, `ResetHwEngine`,
  `SetSchedulingLogBuffer`, `SetupPriorityBands`, `NotifyFocusPresent`,
  `SetContextSchedulingProperties`, `SuspendContext` (`0x14189cd40`),
  `ResumeContext` (`0x14189b750`), `ResumeHwEngine`, `PresentToHwQueue`.
- Left empty although the version is 3.2: `CreateHwContext`,
  `DestroyHwContext`, `SwitchToHwContextList`, `UpdateHwContextState`, all
  doorbell, native fence, dirty tracking and live migration slots.

## Steps (headers)

Table size is the header-defined prefix of `DRIVER_INITIALIZATION_DATA`
at that version. Stock slot population alone does not establish which
callbacks the OS requires.

| Version | Table | New DDIs | Other additions |
|---|---|---|---|
| 2.6 `0xB004` | `0x4C8` | Baseline for this comparison | |
| 2.7 `0xC004` | `0x4D0` | `ControlInterrupt3` | `IndependentVidPnVSyncControl`, `IoMmuSecureModeRequired`, GPU-P copy engine fields, `Hdr10MetadataSupport` |
| 2.8 `0xD001` | `0x4D0` | none | `NoHybridDiscreteDListDllSupport` |
| 2.9 `0xE003` | `0x4F0` | `SetFlipQueueLogBuffer`, `UpdateFlipQueueLog`, `CancelQueuedFlips`, `SetInterruptTargetPresentId` | query types 34, 35; `MaxHwQueuedFlips`; aperture caps |
| 3.0 `0xF003` | `0x510` | `SetAllocationBackingStore`, `CreateCpuEvent`, `DestroyCpuEvent`, `CancelFlips` | `DisplayableSupport`, backing-store and CPU-event caps |
| 3.1 `0x10004` | `0x560` | 10 slots: 4 native fence (`0x510..0x528`), 5 doorbell/work-submission (`0x530..0x550`), `Reserved4` (`0x558`) | query types 36 to 38, `NativeGpuFence` |
| 3.2 `0x11007` (26100), `0x11008` (28000) | `0x608` | 21 slots: memory basis, dirty tracking, live migration, virtualization, native fence open/close/logs, `CollectDbgInfo2`, `NotifyContextPriorityChange`, `ResetDisplayEngine` | query types 39 to 48, feature interface |

Since 2.9 a driver reports optional features to the OS through the feature
query interface (`GUID_WDDM_INTERFACE_FEATURE` at 3.2, `DXGK_FEATURE_*`).
`DxgkDdiQueryInterface` of nvdriver returns `STATUS_NOT_SUPPORTED`.

Table size, callback presence and handled query IDs do not show what
`dxgkrnl` requires at registration or adapter start.

## Hardware queues need more than the version

- DOC: [D3DKMT_WDDM_2_7_CAPS](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmdt/ns-d3dkmdt-d3dkmt_wddm_2_7_caps)
  describes hardware-scheduling caps as introduced in 2.7, while the
  [WDDM overview](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/windows-vista-display-driver-model-design-guide)
  lists hardware-accelerated GPU scheduling under 2.6. The minimum interface
  for HAGS is therefore not established from these sources alone. Ordinary
  hardware-queue DDIs existed earlier still.
- The queue DDIs, context suspend and resume and the scheduling log arrived in
  headers 2.2 to 2.5, so a 2.6 table already has room for them. The
  [Rust table audit] confirms the registered `0xB004` version and
  `0x4C8`-byte prefix; `ControlInterrupt3` sits outside that prefix.
- DOC (`DXGKDDI_SUSPENDCONTEXT`): the call takes a context off the GPU,
  returns `STATUS_PENDING` and is completed by an interrupt carrying the
  suspend fence; without it within the TDR timeout the engine is reset.
- [#404] traces stock context suspend/resume, the suspend-fence interrupt and
  engine resume. GPU cutoff and pending completion still need evidence.
- [#430] maps stock priority bands, focus Present, context scheduling
  properties and log-buffer registration. [#435] resolves initial scheduler
  object dispatch and follows the type-5 message transport. Its final
  recipient, log-buffer writer and old-buffer lifetime remain unresolved.

## Node roles 16h, 17h, 18h (#175)

READ: `0x1419515e0` names them `Compute_0`, `Graphics_1`, `Compute_1`.
Whether they are required for hardware scheduling is not established.

## Open

- The minimum interface, registered callbacks and caps required by `dxgkrnl`
  for ordinary hardware queues and for HAGS, including its registration and
  adapter-start checks.
- Which of the 3.0 DDIs the OS calls without a matching cap.

[#404]: https://github.com/nvdriver/nvdriver-windows/blob/48754b237710c1d7cafc588a5f51676f5e0c3ef5/analysis/closed-driver-621/wddm-hw-suspend.md
[#430]: https://github.com/nvdriver/nvdriver-windows/blob/9234b7162f5001663d6251592cac2c7ed0d28799/analysis/closed-driver-621/wddm-hw-scheduler-callbacks.md
[#435]: https://github.com/nvdriver/nvdriver-windows/blob/4a65267608a894b2cbd6bd1256a363aa64cf4faa/analysis/closed-driver-621/wddm-hw-scheduler-callbacks.md#scheduler-objects-initial-dispatch-mapping-a
[#445]: https://github.com/nvdriver/nvdriver-windows/blob/1fc7f3c317b21f10c69159377f0c8a89916cbcdf/analysis/closed-driver-621/wddm-kmd-umd-boundary.md#41-nvlddmkmsys-driverentry--displibdxgkinitialize
[Rust table audit]: https://github.com/nvdriver/nvdriver-windows/blob/9a397bd0ad8657a3b7e25138a682740800c448cd/analysis/closed-driver-621/wddm-submission-audit.md
