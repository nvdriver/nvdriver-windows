# REA Baseline: `621.47` Windows WDDM KMD / CUDA UMD Boundary

> **Version scope** — The historical 621.47 labels below are unverified for the 621.01 target. For the 621.01 KMD, see [parity observations 642–643](../../parity.md). The ordinary 050000xx carrier uses the following payloads. Sizes and offsets are hexadecimal bytes, excluding the 30-byte header.
>
> | Suffix | Operation | Size | Status offset |
> |---|---|---|---|
> | 0A, 22 | Allocate memory | 30 | 28 |
> | 0B | Allocate object without parameters | 14 | 10 |
> | 18 | Idle channels | 38 | 30 |
> | 1B, 1C | Map and unmap CPU memory | 30, 20 | 28, 18 |
> | 1D, 1E | Allocate and bind context DMA | 38, 10 | 30, 0C |
> | 20, 21 | Map and unmap GPU memory | 40, 30 | 38, 28 |
>
> Sizes describe the packet layouts. Individual branches differ in how they check length. Live stock comparisons cover selected admission failures. Successful mapping and hardware effects remain open.

Evidence tag: `[A]` Static REA inspection (`inspect_pe_imports`, `inspect_native_exports`, `inspect_binary_hardening`, `inspect_pe_load_config`, INF text inspection). No proprietary code or disassembly copied.

## 1. Kernel-Mode Miniport (`nvlddmkm.sys`, 621.47)

- **Format:** PE32+ AMD64 (`0x8664`), ImageBase `0x140000000`, `102,285,544` bytes.
- **SHA-256:** `65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`.
- **Static PE Imports (`4` kernel modules, `336` total functions):**
  - `ntoskrnl.exe`: `325` functions
  - `HAL.dll`: `4` functions (`KeStallExecutionProcessor`, `HalGetBusDataByOffset`, `HalSetBusDataByOffset`, `KeQueryPerformanceCounter`)
  - `NETIO.SYS`: `4` functions (`NmrRegisterProvider`, `NmrDeregisterProvider`, `NmrWaitForProviderDeregisterComplete`, `NmrProviderDetachClientComplete`)
  - `ksecdd.sys`: `3` functions (`BCryptOpenAlgorithmProvider`, `BCryptGenRandom`, `BCryptCloseAlgorithmProvider`)
  - **Key architectural observation:** `dxgkrnl.sys` is **not** statically imported. Like standard WDDM miniports linked with WDK `displib.lib`, `DxgkInitialize` binds dynamically to `\Device\DxgKrnl`.
- **Exports (`2`):** `nvDumpConfig`, `wPreRelocCRCCopy`.
- **Kernel Hardening & Load Config:**
  - `DYNAMIC_BASE`, `HIGH_ENTROPY_VA`, `NX_COMPAT`, `FORCE_INTEGRITY`, `GUARD_CF` enabled.
  - `LoadConfig` size `328` bytes, `guard_cf_function_count = 28,062`, `Authenticode` and `Debug` directories present.

## 2. INF Registration for RTX 5090 (`nv_dispi.inf`, 621.47)

- `DriverVer = 11/28/2026, 32.0.16.2147`
- Hardware ID: `PCI\VEN_10DE&DEV_2B85` -> `Section094` / `Section095`
- `FeatureScore = CF` (WDDM 3.2)
- Service installation (`nv_nvlddmkm_serviceInstallRS__02`):
  - `ServiceBinary = %13%\nvlddmkm.sys` (DriverStore run-from-store)
  - `ServiceType = 1` (`SERVICE_KERNEL_DRIVER`), `StartType = 3` (`SERVICE_DEMAND_START`), `LoadOrderGroup = Video`
- Interrupts (`nv_msiSupport_addreg`):
  - `Interrupt Management\MessageSignaledInterruptProperties`: `MSISupported = 1`, `MessageNumberLimit = 1`
- Runtime GSP firmware deployed alongside KMD in DriverStore: `gsp_ga10x.bin`, `gsp_tu10x.bin`.

## 3. CUDA User-Mode Driver (`nvcuda64.dll`, 621.47)

- **Static PE Imports:** `KERNEL32.dll` (`195`), `ADVAPI32.dll` (`25`), `VERSION.dll` (`3`), `bcrypt.dll` (`3`), `SHLWAPI.dll` (`2`), `GDI32.dll` (`2`: `CreateDCA`, `DeleteDC`), `USER32.dll` (`1`: `EnumDisplayDevicesA`), `ntdll.dll` (`1`: `RtlConvertSidToUnicodeString`).
- **Dynamic WDDM Thunk Surface (`25` `D3DKMT*` symbols resolved at runtime):**
  - Adapter discovery/info: `D3DKMTEnumAdapters2`, `D3DKMTEnumAdapters3`, `D3DKMTOpenAdapterFromDeviceName`, `D3DKMTOpenAdapterFromHdc`, `D3DKMTCloseAdapter`, `D3DKMTQueryAdapterInfo`
  - Device & RM escape transport: `D3DKMTCreateDevice`, `D3DKMTDestroyDevice`, **`D3DKMTEscape`**
  - Memory/residency/paging: `D3DKMTCreateAllocation`, `D3DKMTCreateAllocation2`, `D3DKMTDestroyAllocation`, `D3DKMTCreatePagingQueue`, `D3DKMTMakeResident`, `D3DKMTQueryAllocationResidency`, `D3DKMTSetAllocationPriority`, `D3DKMTLock`, `D3DKMTLock2`, `D3DKMTUnlock`, `D3DKMTUnlock2`, `D3DKMTOpenResource`, `D3DKMTQueryResourceInfo`, `D3DKMTGetSharedPrimaryHandle`
  - Command submission & sync: `D3DKMTRender`, `D3DKMTWaitForSynchronizationObjectFromCpu`

## 4. Deep REA Findings — `DriverEntry`, `displib!DxgkInitialize`, and Escape Framing (`[A]`)

### 4.1 `nvlddmkm.sys` `DriverEntry` & `displib!DxgkInitialize`
- PE Entry Point (`GsDriverEntry`): `0x1461f10d0` (`INIT`) -> calls `__security_init_cookie` (`0x1461f4dfc`) -> jumps to `DriverEntry` (`0x1461f00b0`).
- `DriverEntry` OS floor (`0x1461f0129`): requires Windows 10 (`dwMajorVersion >= 10`, `dwBuildNumber >= 0x42ad` = 17069), else returns `STATUS_NOT_SUPPORTED` (`0xC00000BB`).
- `DRIVER_INITIALIZATION_DATA` (`0x1461f055d..0x1461f05a5`):
  - Exact size: **`0x608` (1,544) bytes**.
  - Version: **`0x11007`** (observed interface value in this binary). Microsoft names it `DXGKDDI_INTERFACE_VERSION_WDDM3_2` in the [26100 SDK header](https://github.com/microsoft/win32metadata/blob/1bfb76db1c360653bdcb56512af0fdf987aceab8/generation/WinSDK/RecompiledIdlHeaders/shared/d3dukmdt.h). The [28000 SDK header](https://github.com/microsoft/win32metadata/blob/c16762d41f1bd641ff8c4389ebf16ee50747129f/generation/WinSDK/RecompiledIdlHeaders/shared/d3dukmdt.h) uses `0x11008` for the same macro.
  - Populated by `0x1461f2e10` (trampolines) and `0x1461f3f70` (backing table at `0x1413e11c8`).
  - Verified callback offsets: `+0x08` `DxgkDdiAddDevice` (`0x1419873b0`), `+0x10` `DxgkDdiStartDevice` (`0x14198a420`), `+0x18` `DxgkDdiStopDevice` (`0x14198a820`), `+0x20` `DxgkDdiRemoveDevice` (`0x141989c40`), `+0x28` `DxgkDdiDispatchIoRequest` (`0x1419876e0`), `+0x30` `DxgkDdiInterruptRoutine` (`0x1400bddd0`, non-paged), `+0x38` `DxgkDdiDpcRoutine` (non-paged), `+0x68` `DxgkDdiResetDevice` (non-paged), `+0x70` `DxgkDdiUnload`, `+0x88` `DxgkDdiQueryAdapterInfo` (`0x141890db0`), `+0x100` `DxgkDdiResetFromTimeout`, `+0x108` `DxgkDdiRestartFromTimeout`, `+0x110` `DxgkDdiEscape` (`0x14188d3b0`).
- `displib!DxgkInitialize` (`0x1400e2b1c`):
  - Validates `init_data->Version` against whitelist `{0x1052, 0x1053, 0x2005, 0x300e, 0x4002, 0x4003, 0x5023, 0x6003, 0x6010, 0x6011, 0x700a, 0x8001, 0x9006, 0xa00b, 0xb004, 0xc004, 0xd001, 0xe003, 0xf003, 0x10004}` or `>= 0x11007`, else returns `STATUS_REVISION_MISMATCH` (`0xC0000059`).
  - Opens `\Device\DxgKrnl` (`0x140ece930`, access `0xC0000000`).
  - Sends internal IOCTL **`0x00230047`** (`IOCTL_DXGK_INITIALIZE_V2`, fallback **`0x0023003F`** on `STATUS_INVALID_DEVICE_REQUEST` `0xC0000010`) with **0-byte input and 8-byte output** to retrieve `pfnDxgkInitialize`, then calls `pfnDxgkInitialize(DriverObject, RegistryPath, DriverInitializationData)`.

### 4.2 `\\.\NvAdminDevice` & Shared 48-Byte `NvlEscapeHeader`
- `nvlddmkm.sys` (`0x1419969c0`) creates `\Device\NvAdminDevice` and symbolic link `\DosDevices\NvAdminDevice` via `IoCreateDeviceSecure` (`DeviceType = 0x90de`).
- `nvcuda64.dll` (`0x1804954cf`) opens `\\.\NvAdminDevice` via `CreateFileA` and sends `DeviceIoControl` with **`dwIoControlCode = 0x08DE0008`** (`0x18028517b`), wrapping the escape payload with a 12-byte prefix (`adapter_id: u32`, `flags: u32`, `escape_size: u32`).
- Both WDDM `D3DKMTEscape` (`0x18041260c`) and `\\.\NvAdminDevice` share the exact **48-byte (`0x30`) `NvlEscapeHeader`** (validated by `nvlddmkm.sys` `0x140e4d16c`):
  - `+0x00`: `0x4E564441` (`"NVDA"`)
  - `+0x04`: `0x00010002` (version 1.2)
  - `+0x08`: total escape size in bytes (`>= 0x30`)
  - `+0x0c`: `0x4E562A2A` (`"NV**"`)
  - `+0x10`: `escape_id` (`57` distinct opcodes cataloged in `nvcuda64.dll`: `37` KMD `0x0100_xxxx`, `2` Common `0x0200_xxxx`, `18` RM `0x0500_xxxx`)
  - `+0x20`: `context_id` (preserved across zeroing in `0x180283f74`)

### 4.3 Verified `0x0500_xxxx` RM Escape Opcodes & `UMDRIVERPRIVATE` (`[A]`)
- Verified directly in `621.47` `nvcuda64.dll` (`0x180413290..0x180414c10`, all routed through `DeviceIoControl(0x08DE0008)` on `\\.\NvAdminDevice` with 12-byte `NvAdminIoctlHeader` + 48-byte `NvlEscapeHeader`):
  - `0x05000003` (`0x50` B = `0x30` + 32B `NVOS21` `RmAlloc21`)
  - `0x0500000b` (`0x44` B = `0x30` + 20B `RmConfigGet`)
  - `0x0500000c` (`0x40` B = `0x30` + 16B `NVOS00` `RmFree`)
  - `0x05000010` (`0xe8` B = `0x30` + 184B `RmVidHeapControl`)
  - `0x05000018` (`0x68` B = `0x30` + 56B `RmMapMemory`)
  - `0x0500001b` (`0x60` B = `0x30` + 48B `RmMapMemoryDma`)
  - `0x0500001c` (`0x50` B = `0x30` + 32B `RmUnmapMemoryDma`)
  - `0x05000020` (`0x70` B = `0x30` + 64B `RmAllocMemory64`)
  - `0x05000021` (`0x60` B = `0x30` + 48B `NVOS64` `RmAllocWithRights` — byte-exact match to `nv-rs-abi::RmAlloc`)
  - `0x05000024` (`0x50` B = `0x30` + 32B `NVOS54` `RmControl` — byte-exact match to `nv-rs-abi::RmControl`)
  - `0x05000026` (`0x4c` B = `0x30` + 28B `NVOS55` `RmDupObject`)
  - `0x0500002c` (`0x48` B = `0x30` + 24B `NVOS57` `RmShare`)
- Verified `DxgkDdiQueryAdapterInfo` (`nvlddmkm.sys` `0x14195f0e0` + `nvcuda64.dll` `0x180494d81`):
  - `Type = 0` (`KMTQAITYPE_UMDRIVERPRIVATE`): full buffer **`0xCDF8`** (52,728) bytes (compact legacy `0x040D`), header `0x4E564441` / `0x00010004` / `0xCDF8` / `0x4E562A2A` / `1`, returning `+0x1c` adapter/chip ID, `+0x3df8` linked GPU count, and `+0x3e04 + i*4` RM GPU IDs.
  - `Type = 1` (`DXGKQAITYPE_DRIVERCAPS`): WDDM 3.x caps populated via `0x14195e160`.
  - `Type = 29` (`0x1d`): Microsoft defines this as [`DXGKQAITYPE_WDDMDEVICECAPS`](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ne-d3dkmddi-_dxgk_queryadapterinfotype), a capabilities query. The recorded `0x3300` at `0x14195f175` does not establish a driver-model version.

The OS-reported driver model is a separate `D3DKMTQueryAdapterInfo` query (`KMTQAITYPE_DRIVERVERSION`). The [SDK enum](https://github.com/microsoft/win32metadata/blob/c16762d41f1bd641ff8c4389ebf16ee50747129f/generation/WinSDK/RecompiledIdlHeaders/shared/d3dkmthk.h) uses decimal `3200` for WDDM 3.2 and `2600` for WDDM 2.6. The paired sweep measured [3200 on stock 621.47](../../docs/capsweep/2026-12-23/stock_621.47.md) and [2600 on nvdriver build 2534](../../docs/capsweep/2026-12-23/nvdriver_2534.md).

## 5. Next REA Targets

- Wire `\Device\NvAdminDevice` `IRP_MJ_CREATE` / `IRP_MJ_CLOSE` / `IRP_MJ_DEVICE_CONTROL(0x08DE0008)` dispatch into `DriverObject->MajorFunction` after `DxgkInitialize` (matching `nvlddmkm.sys`'s hook-and-chain pattern at `0x1461f05bd..0x1461f0a15`).
- Port `nvdriver`'s `gsp_image.rs` (`gsp_ga10x.bin` ELF/section unpacker) and `GB202` FSP/GSP-RM live boot sequencer (`gsp_transport.rs`, `fsp.rs`).
- REA `DXGKQAITYPE_DRIVERCAPS` (`Type = 1`) and `DXGKQAITYPE_QUERYSEGMENT4` (`Type = 24`) required for Windows WDDM adapter start on RTX 5090.
