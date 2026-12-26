# WDDM VidPn Display, MPO3 & VSync DDI Surface (`621.47`)

**Reference Binary:** `nvlddmkm.sys` 621.47 (R620, [registration interface `0x11007`](wddm-kmd-umd-boundary.md))

**Evidence Tag:** `[A]` Static disassembly (`0x1461f2e10` trampoline assignments & `0x1461f3f70` alphabetical `PAGE_K`/`_KTEXT` backing table).

---

## 1. Verified `DRIVER_INITIALIZATION_DATA` VidPn / Display Slots (`[A]`)

| Byte Offset | Slot | WDDM DDI Name | `621.47` Trampoline | Backing VA | Section / IRQL |
|---|---|---|---|---|---|
| `+0x040` | 8 | `DxgkDdiQueryChildRelations` | `0x141998b60` | `0x141988f00` | `PAGE_K` (PASSIVE) |
| `+0x048` | 9 | `DxgkDdiQueryChildStatus` | `0x141998b70` | `0x141989240` | `PAGE_K` (PASSIVE) |
| `+0x050` | 10 | `DxgkDdiQueryDeviceDescriptor` | `0x141998b80` | `0x141989600` | `PAGE_K` (PASSIVE) |
| `+0x120` | 36 | `DxgkDdiRecommendFunctionalVidPn` | `0x141998f40` | `0x141891550` | `PAGE_K` (PASSIVE) |
| `+0x128` | 37 | `DxgkDdiIsSupportedVidPn` | `0x141998ea0` | `0x14188ed70` | `PAGE_K` (PASSIVE) |
| `+0x130` | 38 | `DxgkDdiRecommendMonitorModes` | `0x141998f80` | `0x141892090` | `PAGE_K` (PASSIVE) |
| `+0x138` | 39 | `DxgkDdiEnumVidPnCofuncModality` | `0x141998e00` | `0x14188cdb0` | `PAGE_K` (PASSIVE) |
| `+0x140` | 40 | `DxgkDdiSetVidPnSourceAddress` | `0x140e75d20` | `0x140e077f0` | `_KTEXT` (DIRQL/DISPATCH) |
| `+0x148` | 41 | `DxgkDdiSetVidPnSourceVisibility` | `0x141999110` | `0x1418982d0` | `PAGE_K` (PASSIVE) |
| `+0x150` | 42 | `DxgkDdiCommitVidPn` | `0x141998ca0` | `0x141888cd0` | `PAGE_K` (PASSIVE) |
| `+0x158` | 43 | `DxgkDdiUpdateActiveVidPnPresentPath` | `0x141999170` | `0x141899600` | `PAGE_K` (PASSIVE) |
| `+0x170` | 46 | `DxgkDdiGetScanLine` | `0x141998e80` | `0x14188e590` | `PAGE_K` (PASSIVE) |
| `+0x180` | 48 | `DxgkDdiControlInterrupt` | `0x141998cb0` | `0x141888e00` | `PAGE_K` (PASSIVE) |
| `+0x2a8` | 85 | `DxgkDdiControlInterrupt2` | `0x141998cc0` | `0x1418892a0` | `PAGE_K` (PASSIVE) |
| `+0x348` | 105 | `DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3` | `0x140e75d30` | `0x140e07d90` | `_KTEXT` (DIRQL/DISPATCH) |
| `+0x4c8` | 153 | `DxgkDdiControlInterrupt3` | `0x141998cd0` | `0x141889720` | `PAGE_K` (PASSIVE) |

---

## 2. Key WDK `DXGKARG_*` Display Structures (`d3dkmddi.h`)

- `DXGK_DEVICE_DESCRIPTOR` (`+0x00` `DescriptorOffset: u32`, `+0x04` `DescriptorLength: u32`, `+0x08` `DescriptorBuffer: PVOID`) — EDID 1.4 / DisplayID 2.0 read via `DxgkDdiQueryDeviceDescriptor`.
- `DXGKARG_ISSUPPORTEDVIDPN` (`+0x00` `hDesiredVidPn: HANDLE`, `+0x08` `IsVidPnSupported: BOOLEAN`).
- `DXGKARG_SETVIDPNSOURCEADDRESS` (`+0x00` `VidPnSourceId: u32`, `+0x04` `PrimarySegment: u32`, `+0x08` `PrimaryAddress: u64`, `+0x10` `hAllocation: HANDLE`, `+0x18` `ContextCount: u32`).
- `DXGKARG_SETVIDPNSOURCEVISIBILITY` (`+0x00` `VidPnSourceId: u32`, `+0x04` `Visible: BOOLEAN`).
- `DXGKARG_GETSCANLINE` (`+0x00` `VidPnTargetId: u32`, `+0x04` `InVerticalBlank: BOOLEAN`, `+0x08` `ScanLine: u32`).
- `DXGKARG_CONTROLINTERRUPT2` (`+0x00` `InterruptType: u32`, `+0x04` `InterruptState: u32`).
- `DXGKARG_CONTROLINTERRUPT3` (`+0x00` `InterruptType: u32`, `+0x04` `InterruptState: u32`, `+0x08` `VidPnSourceId: u32`).
