# Windows WDK, WDDM & `windows-drivers-rs` Compatibility Notes

Compatibility rules, target Windows/WDDM baselines, and kernel-mode constraints for `nvdriver_wddm.sys` (`nvdriver-windows`).

Read this document before adding Windows OS-version checks, WDDM DDI version gates, or new `windows-drivers-rs` FFI bindings.

---

## Target OS & WDDM Baselines

| Target Platform | Architecture | WDDM Baseline | Status |
|---|---|---|---|
| **Windows 11 (23H2 / 24H2+)** | `x86_64` (`x86_64-pc-windows-msvc`) | WDDM 3.1 / 3.2 | Primary target (Phase 1–4) |
| **Windows 10 (22H2)** | `x86_64` (`x86_64-pc-windows-msvc`) | WDDM 2.7 | Planned compatibility target. INF floor is build 19041 |
| **Windows 11 ARM64** | `aarch64` (`aarch64-pc-windows-msvc`) | WDDM 3.1+ | Future PCIe ARM64 target |

---

## Pure-Rust WDK Integration Rules

1. **100% Pure Rust (`#![no_std]`) via `windows-drivers-rs`:**
   - Use Microsoft's [`windows-drivers-rs`](https://github.com/microsoft/windows-drivers-rs) (`wdk`, `wdk-sys`, `wdk-alloc`, `wdk-panic`, `cargo-wdk`) rather than hand-written C/C++ shims.
   - Keep `wdk-sys` `unsafe` calls wrapped in small, audited safe Rust adapter modules.
2. **Prefer runtime DDI negotiation over compile-time OS `#ifdef`s:**
   - WDDM negotiates feature levels cleanly through `DXGK_DRIVER_INITIALIZATION_DATA` / `DRIVER_INITIALIZATION_DATA` (`Version = DXGKDDI_INTERFACE_VERSION_*`) and `DxgkDdiQueryAdapterInfo` / `DxgkDdiGetNodeMetadata`.
   - Use `MmGetSystemRoutineAddress` / `RtlGetVersion` only when an optional kernel export is unavailable on older Windows 10 builds; document every fallback in the table below.
3. **Strict IRQL discipline on every WDDM DDI:**
   - Document the exact IRQL contract in doc-comments on every `DxgkDdi*` callback:
     - `PASSIVE_LEVEL`: `DriverEntry`, `DxgkDdiAddDevice`, `DxgkDdiStartDevice`, `DxgkDdiStopDevice`, `DxgkDdiRemoveDevice`, `DxgkDdiQueryAdapterInfo`, `DxgkDdiEscape`, VidPn topology callbacks.
     - `DISPATCH_LEVEL` / `DPC`: `DxgkDdiDpcRoutine`, `DxgkDdiSubmitCommand`, `DxgkDdiPreemptCommand`, `DxgkDdiBuildPagingBuffer` (check WDK contract per DDI; never touch paged pool or wait).
     - `DIRQL` (device interrupt level): `DxgkDdiInterruptRoutine` — read/ack hardware interrupt registers only, queue DPC via `DxgkCbQueueDpc`, zero allocations, zero blocking locks.
4. **Kernel stack & floating-point / SIMD rules:**
   - Keep every kernel function stack frame `<= 1,024` bytes (`#[inline(never)]` + `ExAllocatePool2` non-paged allocations initialized in place).
   - Never rely on implicit SSE/AVX/x87 codegen in kernel paths without explicit `KeSaveExtendedProcessorState` / `KeRestoreExtendedProcessorState` guards.
   - Enforce `panic = "abort"` and zero unwind tables across all WDK / `dxgkrnl.sys` FFI boundaries.
5. **Driver signing & HVCI:**
   - Development and VFIO VM bring-up use Microsoft's documented test-signing mode (`bcdedit /set testsigning on`) inside dedicated test VMs — never undocumented signing bypasses.
   - Code and pool allocations should remain HVCI / Code Integrity clean from day one (use `POOL_FLAG_NON_PAGED` NX pool via `ExAllocatePool2`; never allocate RWX memory).

---

## Version-Specific Guards & Fallbacks

*(This table will track every Windows/WDK version guard or optional dynamic import added during Phase 1–4 implementation.)*

| Symbol / DDI | Minimum OS / WDDM | Fallback / Guard | Site |
|---|---|---|---|
| [IoOpenDriverRegistryKey](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-ioopendriverregistrykey) | Windows 10 version 1803 | Both target baselines export it. Stock 621.01 reads Parameters on builds above 17048. Legacy service-key fallback is suppressed on NT major ≥ 10 and build ≥ 25850. | DriverEntry, [settings](../kernel-wddm/src/driver_settings.rs) |
| [ExAllocatePool2](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exallocatepool2) | Windows 10 version 2004 (build 19041) | No fallback, so the INF installs from build 19041 (`NTamd64.10.0...19041`). Stock 621.47 installs from 17134 (its `nv_dispi.inf`); [#711](https://github.com/nvdriver/nvdriver-windows/issues/711) tracks that difference. The PE gate checks every import against [import-floor.csv](../kernel-wddm/defs/import-floor.csv). | Every pool allocation |
| [RtlGetVersion](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlgetversion), [ZwOpenKey](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwopenkey), [ZwQueryValueKey](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwqueryvaluekey) | Windows 2000 | Read-only at PASSIVE_LEVEL. The version test selects the stock registry path. Invalid or absent VPR settings retain the image default. | DriverEntry |
| [KeInitializeMutex](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-keinitializemutex), [KeWaitForSingleObject](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kewaitforsingleobject), [KeReleaseMutex](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kereleasemutex) | Windows 2000 | Nonpaged KMUTEX initialized in AddDevice. The poller and reset DDIs take it at PASSIVE_LEVEL before the node spinlock. No wait in submission, interrupt or DPC paths. | [sync](../kernel-wddm/src/sync.rs) |
| DxgkCbAcquireHandleData and DxgkCbReleaseHandleData | Version 5010h in the reference interface | Require the complete x64 pair through byte 12Fh and both callbacks. VidMm Open uses the typed release cookie at PASSIVE_LEVEL, outside all allocation and adapter locks. | [allocations](../kernel-wddm/src/dxgk/allocation.rs) |
| [KeAcquireInStackQueuedSpinLock](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-keacquireinstackqueuedspinlock) and [KeReleaseInStackQueuedSpinLock](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kereleaseinstackqueuedspinlock) | Windows XP | Only for the dedicated device opening list. A passive device KMUTEX precedes the queued lock. Each acquisition borrows a distinct stack slot until release. | [sync](../kernel-wddm/src/sync.rs) |
| [ZwQueryKey](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwquerykey) and [ZwEnumerateValueKey](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwenumeratevaluekey) | Both available on the Windows 10 baseline | PASSIVE_LEVEL during GSP preparation. Class 2 probes key metadata and class 1 enumerates full values. The [DriverEntry path](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nc-wdm-driver_initialize) is copied before callback registration and released on failed initialization or unload. [ExAllocatePool2](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exallocatepool2) supplies initialized nonpaged scratch and a paged table. | [boot registry](../kernel-wddm/src/boot_registry.rs) |
| [IoGetAttachedDeviceReference](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iogetattacheddevicereference), [IoBuildSynchronousFsdRequest](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iobuildsynchronousfsdrequest), [IoGetDeviceProperty](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iogetdeviceproperty) | Windows 10 baseline | PASSIVE_LEVEL. AddDevice holds one version 1 [bus interface](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ns-wdm-_bus_interface_standard) until removal. Each ordinary StartDevice reads 256 bytes through a temporary acquisition. The I/O manager frees the synchronous IRP. No writes to the [Windows-owned configuration header](https://learn.microsoft.com/en-us/windows-hardware/drivers/pci/accessing-pci-device-configuration-space), with one narrow exception through DxgkCbWriteDeviceSpace: Memory Space Enable, only when every memory BAR already holds an assigned range and the I/O BAR is the only unassigned resource (USB4 eGPU, #100, [decision](../src/nvidia/src/gpu/pci_cfg.rs)). | [PCI startup](../kernel-wddm/src/pci/bus.rs) |
| [DxgkCbAllocatePagesForMdl](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkcb_allocatepagesformdl) and the matching free callback | Windows 10 version 1803, WDDM 2.4 | Tracked physical adapter, full x64 pair through byte 18Fh, PASSIVE_LEVEL. Map once with [MmMapLockedPagesSpecifyCache](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-mmmaplockedpagesspecifycache), unmap before page release, then release the ordinary descriptor storage. | [Tracked MDL](../kernel-wddm/src/dma/physical/mdl.rs) |
| Physical memory object and [adapter address list](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-dxgk_adl) | Interface E003h or newer, provider model at least 3000h | Require all eight x64 slots through byte 22Fh and the tracked physical profile. PASSIVE_LEVEL only. Copy the adapter addresses before publication, retain the list and both handles until after directory release. The current registration remains B004h. | [Physical queue](../kernel-wddm/src/dma/physical.rs) |

## Per-start system thread

The x64 WDK 10.0.28000.0 headers and import library provide the thread and dispatcher routines used in `dxgk/poller.rs`. The OS baseline supports all of them. `THREAD_WAIT_OBJECTS` is three. The two resident notification events use the built-in wait blocks.

At PASSIVE_LEVEL, [PsCreateSystemThread](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-pscreatesystemthread) creates a kernel handle. The worker publishes its own [PsGetCurrentThread](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-psgetcurrentthread) pointer before signaling readiness or failure. The creator retains that handle to keep the object alive. [KeWaitForMultipleObjects](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kewaitformultipleobjects) uses WaitAny, Executive, KernelMode and a nonalertable, indefinite wait. [KeReadStateEvent](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kereadstateevent) checks stop after the wait. The atomic pointer and cancellation flag carry synchronization across threads.

Stop cancels and joins the thread using [KeWaitForSingleObject](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-kewaitforsingleobject) before [ZwClose](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwclose). A failed join or close leaves the owner in place for cleanup and rejects a new start. Both events are reinitialized before each fresh creation. This preserves the ownership of the 621.01 physical dispatcher. Its priority and multi-object workload have not been established for the completion poller.
