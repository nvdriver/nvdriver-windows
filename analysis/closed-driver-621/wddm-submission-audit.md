# RTX 5090 WDDM submission and allocation audit

2026-12-16 · Windows x64 · GB202 · base `68aa96389186f754a3fac9a6402b93789fcdc965` plus the inherited 2430 changes

The earlier operation list assigns 45 of its 122 entries a different name from the WDK field at that offset. This includes placeholders. Five of the incorrect labels also occur as active registrations in the inherited miniport. Those five can dispatch to handlers with incompatible arguments. The main submission, recovery and allocation paths also have independent behavioral gaps.

## Scope and method [A, D, V]

The [callback inventory](wddm-callback-inventory.csv) covers the version word and every eight-byte pointer position through 0x600. It records the field name, earlier label, each Rust registration and three addresses per build. Addresses are preferred image VAs at base 0x140000000. Store identifies the registration instruction. Entry is the pointer it writes. Resolved identifies a forwarding jump or a target retrieved from an initialized indirect cell. A blank resolved field leaves the entry itself available for review. A blank entry means this constructor did not show a store. Runtime selection, alternate initialization, virtualization overrides and capability negotiation may change availability.

For each image, inspect the INIT routine that fills the caller's DRIVER_INITIALIZATION_DATA. Match the RIP-relative address materialization immediately preceding each pointer store. Map the destination displacement using WDK dispmprt.h. Resolve targets independently. For example, in 621.01 the constructor at 0x1461e4e20 and the backing initializer at 0x1461e5f80 have different roles. Decode the Rust repr(C) fields and reserved arrays independently and compare only fields assigned in init_in_place. Slot 0x348 uses the abbreviation MPO3 for the correct operation.

| nvlddmkm.sys | Registration constructor | SHA-256 |
|---|---|---|
| 621.01 | 0x1461e4e20 | `3f8d33495cabeb2fa11ebdcf0b12705e9ccfb4e53005324bcd86e9dea8ba2ab4` |
| 621.47 | 0x1461f2e10 | `65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774` |
| 621.14 | 0x1461e7e20 | `447c10f368d19db5f9dae9cceb690918d761f0d361d98017b7a68a54d99c6ba5` |
| 582.78 | 0x146b68e70 | `ae93846067fbb17327d0fc970ce23c533922e811199830d5ac469523c9ca78a3` |
| 582.99 | 0x146b66e70 | `0d7d65614d4de27eb8eaf5aed3f8ecfa113343ffcf0ba15ef401eb297a570e6d` |

Each constructor has 151 stores including five conditional ones at 0x160, 0x168, 0x3b8, 0x3e0 and 0x3e8. The static pass resolves 135 forwarding targets per image, including register shuffles before an indirect call and the tail jump from CalibrateGpuClock. The remaining 16 entries are functions with their own unwind records at 0x4a8, 0x4b0 and 0x560 through 0x5c8. The inventory leaves their secondary targets blank. These counts measure registration coverage only. The following detailed control-flow analysis concerns 621.01 except where specified. Guest Codex used read-only REA PE unwind inspection and the guest LLVM listings to verify the producer, commit helpers and allocation writer. Independent PE decoding covered the remaining images and the caller chains. No binaries, header copies or instruction listings belong in the repository.

On the Windows guest, header-only Clang probes against WDK 10.0.28000.0 with matching graphics type headers passed 223 assertions at 0x11008 and 183 at 0xb004. An additional allocation and exclusive-access probe checked 22 sizes and offsets at 0xb004. The full table is 0x608 bytes. WDDM 2.6, the version actually registered here, has a 0x4c8-byte prefix. The later ControlInterrupt3 assignment falls outside it. 100 pointer fields are assigned within the candidate prefix. Of 127 stock stores within the same span, 98 coincide with candidate slots and 29 lack a candidate registration. CreateHwContext and DestroyHwContext are Rust assignments without a corresponding store in these constructors. Some missing entries are optional or depend on capabilities. There is no reason to populate them with success stubs.

## Corrected callback and argument contracts [D, V]

| 2430 slot | WDK field occupying that slot | Intended function | Correct slot | 621.01 target |
|---|---|---|---|---|
| 0x360 | ControlModeBehavior | CreatePeriodicFrameNotification | 0x3a8 | 0x14187dbd0 |
| 0x368 | UpdateMonitorLinkInfo | DestroyPeriodicFrameNotification | 0x3b0 | 0x14187ef30 |
| 0x450 | SetVirtualMachineData | CollectDiagnosticInfo | 0x4b8 | 0x14187ba80 |
| 0x458 | BeginExclusiveAccess | GetMultiPlaneOverlayCaps | 0x3f8 | 0x1418807c0 |
| 0x460 | EndExclusiveAccess | GetPostCompositionCaps | 0x400 | 0x141880e80 |

The periodic callbacks each take a single argument. Exclusive-access arguments contain one 32-bit word. Both former capability handlers wrote past that bound if invoked through the wrong slots. There is no dynamic evidence tying these calls to a specific crash. Moving the handlers corrects dispatch. Periodic notifications remain unsupported and diagnostic collection remains incomplete.

The earlier list also confused 0x238, 0x258 and 0x290 with engine status, engine reset and cancellation. The actual DDIs there are SetPowerComponentFState, StopDeviceAndReleasePostDisplayOwnership and NotifySurpriseRemoval. The notification at 0x430 is NotifyFocusPresent. SignalMonitoredFence is at 0x480. See the [hardware queue layout](wddm-vidmm-vidsch.md). The 56-byte creation record carries CPU and GPU addresses at 0x20 and 0x28, then the native progress handle at 0x30. The 64-byte submit record places the 64-bit progress ID before the DMA address. The 621.47 reads in 0x140e61790 agree. Correct layouts do not establish hardware queue execution or native fence support.

## Callback prototypes and record sizes [A, D, V]

Clang on the Windows guest lowered calls through the WDK table for all 100 assigned callbacks available at 0xb004 and all 101 at 0x11008. The 100 common signatures matched between versions. The inventory's `wdk_x64_abi` column records return and parameter widths. The check treats 64-bit pointers, integer arguments and a by-value eight-byte ControlInterrupt2 record separately. It cannot distinguish two different structures passed by pointer. Use the layout probes for that. A further 30 WDK assertions passed against the 2.6 records.

The `rust_body` column classifies the candidate by inspecting complete function bodies after removing comments. Of 101 registered callbacks, 19 simply return success, six only return unsupported, four are empty and the interrupt routine always returns zero. The other 71 require individual review. A trivial function can be valid for an unadvertised feature. For example, ReleaseSwizzlingRange pairs with an unsupported acquire. Prioritize operations used by advertised capabilities. ResetDevice and SetStablePowerState are empty, Patch and CloseAllocation return success without doing work and QueryEngineStatus always reports responsive.

| Area | Independent evidence | Change in 2432 |
|---|---|---|
| ACPI notification at slot 0x060 | The 621.01 forwarding thunk at 0x14198b924 passes the fifth argument. 0x14197b494 loads it and 0x14197b80f–0x14197b827 conditionally writes back 32 bits. | The port expected seven arguments and used the seventh for the output pointer. Correct the table and handler to five. The existing zero action policy remains. Vendor event handling still needs work. |
| [Interrupt notification](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkargcb_notify_interrupt_data) | Guest build 26300. Public symbols identify dxgkrnl!DxgNotifyInterruptCB at 0x140034040 and dxgmms2!VidSchDdiNotifyInterrupt at 0x140023790. With the record in RDX the worker at 0x140023b20 can read flags at +0x48 (0x140023c44). Conditional copies at 0x1400239f5–0x140023a1c, 0x140023c9b–0x140023cd1 and 0x140023d75–0x140023dab include the last 16 bytes. | Provide all 80 bytes for DMA completion and preemption, including zero flags and trailing padding. The previous 64-byte caller object stopped inside the union. Keep the payload offsets and pass an in/out pointer. |
| [Map](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_mapcpuhostaperture) and [unmap](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_unmapcpuhostaperture) | At 0x14188237e–0x141882390 stock reads the segment-page array pointer at +0x20 and CPU-page array pointer at +0x18 before dispatch at 0x141882459. Unmap forwards the record at 0x14188c378–0x14188c385. WDK sizes are 40 and 24 bytes. | The map handler read a count from padding at +0x0c. The actual 64-bit count is at +0x10. Correct both arrays, the unmap tail, and the widths of the saved handle and count. The first-page bookkeeping remains incomplete. Actual aperture programming and full page-array handling are outstanding. |
| Start and escape | The WDK probe places AdapterLuid at +0x14 in a 28-byte start record and hKmdProcessHandle at +0x28 in a 48-byte escape record. | Remove the extra start word and include the escape tail. |

Guest Codex checked the NVIDIA and Windows scheduler unwind ranges with REA. The addresses above refer to the image named in each row. None of these discrepancies alone identifies the cause of the game timeout.

## Completion, preemption and reset [D]

| Operation | Evidence in 621.01 | Candidate and remaining work |
|---|---|---|
| QueryCurrentFence, 0x120 | 0x141884550 → 0x140e39500. At 0x140e39707–0x140e3971e the node and engine select a per-engine record using 8 × node + engine. The completed value comes from +0x26dc. | Select the requested node, validating engine zero on the single physical adapter. The five published nodes share the topology constant. The port still uses its notification watermark. |
| PreemptCommand, 0x0d8 | 0x140de1510 → 0x140df5430 → 0x140e2d410. Pending state at +0x3754, distinct IDs at +0x384c and +0x3c2c. 0x140e2d537–0x140e2d580 saves a request, with a separate dispatch at 0x140e2d5a1. | Keep DMA-boundary preemption. The request ID and submitted watermark cannot advance completed DMA. Remove the 1.5 s forced retirement. Re-read LastCompletedFenceId under synchronized notification. Mid-buffer preemption remains open. |
| CancelCommand, 0x270 | No store found. Scheduling capability value 0x4f at 0x14195125d has CancelCommandAware clear. Byte offsets 0x14 and 0x18 describe ranges. | Unregister the old handler that treated range data as scheduler state. |
| QueryDependentEngineGroup, 0x240 | 0x141884820 dispatches through +0x30. The output mask is 64 bits. | Write the full width. The self-only group still needs an actual reset dependency model. |
| QueryEngineStatus, 0x248 | 0x1418849c0 dispatches through +0x38. | Rust always reports responsive. No progress query has been ported. |
| ResetEngine, 0x250 | 0x1418875b0 via 0x1418a3790 dispatches through +0x40. | Rust writes a submitted value into CPU-visible semaphore memory and updates software state. It still lacks the hardware abort and recovery sequence. Reset paths can therefore still report unearned progress. |

The legacy submit path now honors an outstanding fast-spin result. The completion poller samples the queue tail after the target, and queued work on a different node no longer prevents preemption. The abstract state machine updates completion on a dequeued interrupt. Its test now checks that neither submission nor preemption advances the recorded fence.

## Submission control flow [D]

The indexed producer spans 0x140e58bd0–0x140e59c88, end exclusive, confirmed by the PE unwind table. Its caller at 0x140e5771c–0x140e5778f tests the owner, channel identities and descriptor bit 6 at +0x388. This is one branch of the scheduler. Applying it to every submit would be incorrect.

| Stage | 621.01 evidence | What the port missed |
|---|---|---|
| Translation | 0x140e3cac9–0x140e3cb0f bounds the record count at 16 and checks the pre-entry bound. 0x140e3cb77–0x140e3cbff transfers 0x18c bytes from the payload at +0x160 after the header. 0x140e3cd10–0x140e3cd41 checks each active index. | The port reduces the count to eight. The producer offsets +0x3a8, +0x4a8, +0x4ac and +0x4b4 correspond to wire offsets +0x170, +0x270, +0x274 and +0x27c on this branch. Mode-dependent validation is incomplete. |
| Inline work | 0x140e3cf3b–0x140e3cfc1 copies a byte range computed from source positions at +0x354. At 0x140e3cd66 certain modes add a selected subcount. | The old reader could substitute tail entries for zero slots. The candidate bounds the source range and queues the full 64-entry frontend capacity. Wider payloads and additional mode-specific counts still need work. |
| Initial synchronization | 0x140e58d0e, 0x140e58edf and 0x140e58efa–0x140e58f37 test indexed bytes and cached identity. Device bit 14 is tested at 0x140e58cff. 0x140e58f4e–0x140e59123 handles the previous sequence, conditional extra sequence and marker, and the shared producer at semaphore base +0x20. | The Rust paths always supply an empty synchronization tuple. The producer still exists on the matching-identity path when the initial block is enabled. An unconditional wait for every sibling would introduce a different dependency. |
| Producer and siblings | 0x140e59190–0x140e591a8 includes the last pre-entry. 0x140e59220–0x140e5959f visits indices from zero up to the exclusive count. 0x140e59378 selects a shared acquire. 0x140e59556 conditionally signals channel-local producer progress at +0x40. | Rust folds record zero into the primary and subtracts one for siblings. The ownership mapping requires proof. A producer counter cannot substitute for a DMA completion fence. |
| Additional channel | 0x140e595ad–0x140e598f0 resolves another channel and conditionally acquires the shared sequence. 0x140e5992f–0x140e59c4a records state and returns to the original producer. | The additional channel's identity, tracking and finalization remain unresolved. |
| Publication | All seven direct calls to 0x140e30130 use immediate mode. The first is at 0x140e59123. 0x140e2fe60 splits ranges at 0xfffffc bytes, appends and orders stores, publishes changed PUT at USERD +0x8c, then conditionally reads back and rings a separate token. 0x140e2ff94–0x140e30025 refreshes credits from +0x88 or an alternate source. | Masked wrapping alone provides no capacity protection. Reconstruct credit exhaustion, partial mapping failures and publication gates before optimizing. |

The old 33–64 entry bypass permitted concurrent mutation outside the poller. Queue capacity is still finite. The full-queue path can drop a submission and the missing-channel and missing-buffer paths can report success. These are correctness blockers. A generic busy status would violate the [SubmitCommandVirtual return contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_submitcommandvirtual). Documented header annotations require PASSIVE_LEVEL. Removed the side-effecting hang dump, including doorbell replays, and the per-submit mapping of a node-specific debug page. Bounded hang, fence, USERD, GR and MMU records remain.

## Desktop allocation failures [D, V, VFIO]

The 621.01 CreateAllocation path goes from 0x14187cf60 through 0x1418a3390, 0x1418c7b30, 0x1418cd310 and 0x1418cfd80. It checks each 0x58-byte allocation record. At 0x1418c7e97–0x1418c7eda it validates the NVDA header, version, declared and actual 0x24a-byte sizes and subtype. At 0x1418c7f16 it skips the 16-byte header. The constructor at 0x1418ca060 therefore consumes a payload pointer. Its offsets must be rebased when reading wire data.

| Step | Stock evidence | Consequence |
|---|---|---|
| Private data | 0x1418ca132–0x1418ca14e loads the low bytes at wire +0x72, +0x76 and +0x7a separately. 0x1418ca1c7–0x1418ca1da copies private attributes to object +0xd8. 0x1418ca335–0x1418ca338 maps wire +0x20 to object +0x20. | NVIDIA attributes, segment preferences and [Windows creation flags](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgk_createallocationflags) have different meanings. Only Resource is documented in the Windows flags. |
| Memory policy | 0x1418d12a0 reconciles the masks. 0x1418d15fb–0x1418d160a can force local storage. 0x1418d1a39–0x1418d1a6a handles the 0x40 class. 0x1418d1b07–0x1418d1bc6 handles access suppression and overrides. | Private bit 11 alone cannot identify a cross-adapter surface. The miniport uses its two-segment projection. It retains separate handling of NVGL. Mixed masks, independent read/write sets, eviction and adapter capability paths still need validation. |
| Output | At 0x1418d5260 stock clears the record, then writes +0x24 from object +0x90, +0x28/+0x2c from bytes +0x78/+0x79 and +0x30 from the temporary descriptor. At 0x1418d52e7–0x1418d532e object +0xe8 bits 26, 21 and 16 produce CpuVisible, Cached and ExistingSysMem. | The inherited unconditional Cached assignment and the two tests of reserved Windows bits were unsound. See [WDK allocation flags](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgk_allocationinfoflags_wddm2_0). |
| Shared primary | Standard type 1 selects 0x1418c9ace. At 0x1418c9b86–0x1418c9bb8 it requests local memory and attribute base 0xa. At 0x1418c9ca4 it sets usage 0x804. 0x1418c9d39–0x1418c9d56 adds 0x800 from build 0x291b onward. The build field is +0xc in the RtlGetVersion result populated at 0x1461e56f4. | The two-segment driver must permit local memory with bit 11 set. A shared primary cannot unconditionally request CPU visibility in a local segment. Device-dependent private flags remain open. |
| Shadow and staging | Types 2 and 3 select 0x1418c994d and 0x1418c984d. They select 0x40, align rows to 128 bytes and return pitch at +0xc and +8 respectively. Shadow storage rounds height to eight rows. Staging is 32 bpp. | The old implementation read an output as an input and did not return pitch. Type 6 is fence storage in newer interfaces. Reading an existing-heap size from its union was invalid. |

## Partial allocation failure [D, V]

Guest REA confirmed the 621.01 allocation worker at 0x1418c7b30–0x1418c84f3 and release helper at 0x140e2cb80–0x140e2cbe2. Stock records successful creates at 0x1418c7f2c–0x1418c7f53. On failure it scans owned objects in ascending order, clears each hAllocation at +0x38 and drops the corresponding state (0x1418c823f–0x1418c83b5). Temporary tracker entries are freed in reverse order on both failure (0x1418c83ca–0x1418c8407) and success (0x1418c80bf–0x1418c80fe). Object creation failure returns STATUS_NO_MEMORY at 0x1418c812b, consistent with the [CreateAllocation contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_createallocation).

In 2431 and earlier, a failed pool allocation leaked the current state record and the previously created batch. Build 2432 reserves wrapper storage first. The successful prefix identifies every owned allocation. Failures release the unpublished wrapper if present, clear the earlier outputs and reuse the normal destroy path. Resource publication follows batch success. Offline fault injection at each of four positions checks order, no release of foreign entries and the original error. A success case checks all handles survive. This verifies the batch logic only. Kernel pool failures have not been induced on the VM. The fixed state table still permits untracked handles after 8,192 entries. Resource ownership, private validation, capability-dependent formats and usage hints remain open.


## Verification record

- **Inherited 2430, VFIO.** The earlier run's own saved output reported a node 3 stall at 52 seconds. A 130-second process lifetime did not demonstrate completed GPU work. A separate 240-second-limit run showed a black window at 45 and 70 seconds. It was stopped after error reporting appeared. No fresh Cyberpunk summary was produced. The ring log contains HwHung on 0, 2 and 3 and ResetEng on 0. The node 3 sample showed submitted 0xd48, current 0xd46. The event alone does not identify the failing GPU instruction. WinDbg classified all three live dumps (guest 23:36, 00:01 and 00:02) as LKD_0x141_IMAGE_nvdriver_wddm.sys.
- **2430 desktop, VFIO.** 58 DWM errors over four minutes while idle. Public symbols place the failure at dwmcore!MilFailFastForHR+0x24, exception 0xc00001ad. 12,167 MiB physical memory was available at sampling. In a separate 12-second ETW window DxgKrnl event 494 recorded 15 rejections of CPU-visible shared allocations capable of local placement, 15 failed CDD primary allocations and 12 incompatible ManagedPrimary flag combinations. DXGI reported 18 E_OUTOFMEMORY events. The OS rejected allocation contracts. Free RAM alone cannot diagnose this failure.
- **Candidate 2431, offline.** All six validation gates passed. 55 Rust tests and seven PE fixture tests passed. Largest stack frame 952 bytes, zero flagged SIMD instructions. The linker reported LNK4216 on DriverEntry. SignTool verified the signed SYS against the package catalog.
- **2431 locked desktop, VFIO.** Normal PnP install selected oem327.inf and 20.0.16.2431 on the RTX 5090. MTT remained 1920×1080 with VirtIO disabled. A 31-second ETW window on the sign-in desktop showed the same DWM PID throughout, zero DWM failures and no repeat of the two allocation rejections. 34 invalid status diagnostics remained. The sign-in desktop differs from the gaming session. This control cannot establish game performance or isolate a single causal change.

## Escape status diagnostics [D, V, VFIO]

Both ETW samples contained exactly 34 invalid-status records, each carrying STATUS_NOT_SUPPORTED (0xc00000bb). The events came from the same process, PID 2972. DxgKrnl event 494 showed call IDs 2016 and 5022, bracketed by escape events 105 and 106. The guest's dxgkrnl symbols and call sites at 0x14043dfcf and 0x1402e7ea2 identify DxgkEscape and DXGADAPTER::DdiEscape. The miniport also logged 34 DgkEsErr records with NV status 0x56 in a burst. This identifies a return-value problem independent of gaming. It does not establish the cause of the node 3 stall.

In 621.01 the [DxgkDdiEscape](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_escape) entry at 0x1418803b0 jumps to 0x14188ffd0. The call at 0x1418900be goes through 0x1418a3580 to dispatch slot +0xb8. The filter at 0x1418900c3–0x14189017e preserves nonnegative results and errors 0xc000000d, 0xc0000017, 0xc000001d, 0xc0000096 and 0xc01e0009. It translates other errors to STATUS_ILLEGAL_INSTRUCTION (0xc000001d). Apply this only at the escape boundary. The payload and other DDI return paths are unchanged.

**2432 offline, 2026-12-16.** The status filter, allocation rollback and remaining ABI changes passed all six gates with 59 Rust tests and seven PE tests. SignTool verified the signed SYS against the catalog. Largest frame 952 bytes, zero flagged SIMD instructions. The existing DriverEntry linker warning remains. The following checks used the signed package on the guest.

## Unlocked verification on 2026-12-16 [VFIO]

Normal guest restarts restored the unlocked nvrdptest session on both builds. The console locked again during the change from 2431 to 2432 even though the DWM process stayed alive. No automatic sign-in setting was changed. After reboot the active 2432 DriverStore SYS matched SHA-256 `9410681bf58108216711b6301578300c0d9aebb1ee6f3ea2e4c878fabb187258`. The display was MTT 1920×1080 with VirtIO disabled.

Each 31-second unlocked startup trace had zero DWM crashes and no repeated shared or managed primary rejection. Neither trace reproduced the earlier invalid escape status diagnostics, including the 2431 control. This pair cannot establish an effect from the 2432 status filter. Each trace did show one contiguous DMA buffer allocation failure with two downstream messages. Adapter pairing and invalid source ID events also remained.

The first 2432 Cyberpunk check was invalidated by the runner after 1.18 seconds. The reporter process can be present without a visible window while the game renders. The corrected monitor observed both processes and checked the on-disk crash record separately.

The built-in benchmark reached El Coyote Cojo at 1920×1080 with the frame limiter and VSync off. The verified 30-second capture has SHA-256 `52bdcdd61f0007d7d4b3a80c30960f9150f6273f3d27f0e3e924a2ddd101b2d1`. At 01:31:10 local guest time a fresh REDengine report recorded device removal (0x887a0005). There was no benchmark summary. The diagnostic run is excluded from performance results.

- The game dump points to an explicit breakpoint at Cyberpunk2077+0x390bc33 (0x80000003). This identifies the engine's assertion site.
- The engine recorded 48 finished and 110 unstarted command lists. DRED returned a zero page fault address and no automatic breadcrumb output. No new WATCHDOG dump or miniport HwHung, ResetEng or D3dDrop appeared in the captured windows. Polling can miss a short-lived event.
- A second application fault at 01:31:15 involved CrashReporter.exe in nvd3dumx.dll 32.0.16.2101 at +0x2505d8. This came after the game failure. The two faults require independent attribution.
- The failure cannot yet be assigned to an individual GPU command. Trace the first device-removal event and correlate its context, queue and last completed fence against the stock path before changing submission logic.

## Rechecking the port [V]

Run `python tools/check_wddm_callbacks.py` from the repository root. Gate 5 invokes this check before the Rust compiler checks the actual offsets. All 101 assignments, including one beyond the registered prefix, now have corresponding Rust offset assertions. A negative control reinstating all five incorrect proof values failed at all five offsets. A swapped-handler control and the old seven-argument ACPI handler also failed. Keeping the old label, WDK field and actual assignments separate makes disagreements visible even when the code and its own assertions share the same mistake.

A separate seven-assertion WDK probe verified the DXGKRNL_INTERFACE callbacks and DXGK_DEVICE_INFO size. The old VidSch notes placed interrupt and DPC notifications at +0x60 and +0x68. Those positions identify IsDevicePresent and GetHandleData. The Rust bindings already used the correct +0x80 and +0x88 offsets.

Before scoring a run, require an unlocked desktop, a clean DWM control, a new benchmark summary where available and verified in-world frames. Stop on a watchdog report, unearned completion, dropped submission, renderer crash or stalled hardware. Record timing only from three matched runs per driver with caps disabled and equal image quality.

## History buffers and residency, 2026-12-16

Two failures share the same final DXGI error. The ETW journal distinguishes them. The guest was running Windows build 26300 with the same MTT display, game settings and GPU. Times below are from the guest.

| Run [VFIO] | First relevant failure | Consequence |
|---|---|---|
| 2432 trace432a, PID 7808 | At 02:38:36.920, DxgKrnl 494 rejected a history allocation. Direct3D12 100 reported SubmitCommand 0xc0000001 at 02:38:36.941. | 0x887a0005 by 02:38:36.943. The game thread polled a fence. CDB confirmed REDengine's 120 s watchdog breakpoint. |
| 2432 trace432b, PID 15172, fresh boot, history keyword off | At 02:46:35.1579634, Direct3D12 100 reported MakeResident 0xc0000017. | UMD removal at .1580511, device removal at .1580589. CDB confirmed the GPU assertion. |
| 2432 mem432c, PID 13464, history keyword off | Three DxgKrnl 339 failures starting 02:48:39.245139, each with NumBytesToTrim 1,540,505. | MakeResident 0xc0000017 then 0x887a0005. CDB confirmed the GPU assertion. |
| 2433 hist433a, PID 16056, history keyword on | No invalid history report. An in-world capture at 30 s. At 02:51:45.9997989, MakeResident 0xc0000017 with NumBytesToTrim 8,905,113. | Device removed by 02:51:46.0007961. The engine log agrees. CDB could not open this partial minidump because it lacked the system information stream. |

No new OS watchdog, WHEA event or compositor crash in these checks. The two history-enabled traces use different keyword sets. The stock flag derivation and Windows validator independently establish the contract. A successful benchmark requires a fresh report.

### History path [A, D, V]

Guest Codex checked the exception directory of 621.01 and the Windows scheduler through read-only REA. The private allocation record starts with a 16-byte header. Its first attribute word at wire +0x10 reaches object +0xd8 at 0x1418ca1da. Bit 59 initially enables CPU access at 0x1418d1a19. Later restrictions at 0x1418d1b3c and 0x1418d1b95 can clear access. The independent HistoryBuffer flag at output +0x40 bit 14 comes from bit 59 at 0x1418d5372–0x1418d538a. Build 2433 carries it on both placement paths. Tests isolate all 64 input bits and cover combined flags.

On this Windows build dxgmms2!VidMmValidateHistoryBuffers at 0x140098bf0 walks the allocation list. The clear-bit branch at 0x140098c1e reaches the diagnostic at 0x140098c9a and STATUS_UNSUCCESSFUL at 0x140098ce2. A separate signed reference count at allocation +0xa8 must be at least two. Altering notification watermarks cannot repair this earlier validation failure.

The 621.01 precision query at 0x141954240 validates four bytes per node before writing. Node +4 bit 21 selects zero, otherwise it reads node +0x150. Windows VidSchiProcessHistoryBuffer at 0x1400414bc takes the direct path for a nonzero precision. Zero leads to the formatter at 0x1400416e1, with a 0xfc00-byte output and a continuation check at 0x1400417ec. The candidate still reports a fixed 64 bits on five nodes. Stock's per-node selection requires further topology evidence.

The stock format path goes from 0x140de1250 through 0x140df5370 to 0x140e46910–0x140e46b7b. Invalid pointers or a zero output extent fail with STATUS_INVALID_PARAMETER. A missing hardware width fails with STATUS_NOT_IMPLEMENTED. For eight bytes of private data, the first word supplies an extra skip bounded by 16 and the next byte's low bit selects paired records. Packed mode copies consecutive timestamps. Paired mode takes the second 64-bit value from each pair. Continuation advances in input bytes. The paired branch at 0x140e46a8b returns without a visible count store. The candidate deliberately reports the actual count for both formats to comply with the [WDK output contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_formathistorybuffer). It rejects malformed extents before copying and supports whole timestamps only. The [DPC callback](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_formathistorybuffer) requires no allocation or waits. A guest WDK probe checked 17 layout assertions. This callback has no demonstrated role in the MakeResident failure.

### Allocation output coverage [A, D]

Use wire offsets, including the 16-byte header, and decimal bit positions. The second attribute word starts at +0x18, usage at +0x20, format metadata at +0x11e. The constructor at 0x1418ca060 installs a method table at 0x140e9a5a8. Its +0x50, +0x58, +0x98 and +0xa0 getters test usage bit 2, first attribute bit 8, metadata bit 17 and first attribute bit 60. Distinguish object feature predicates from capabilities supplied by the adapter.

| WDDM bit [flags](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgk_allocationinfoflags_wddm2_0) | 621.01 source and final writer | Port status |
|---|---|---|
| 0, 2 | Object +0xe8 bits 26 and 21. At 0x1418d1a39, placement +0x75 bit 6 sets both and replaces attribute bit 11 with placement bit 0. Usage mask 0x240000 clears visibility. Hardware protection clears both. | Partial. The aperture and mixed-placement rules differ. |
| 3, 4 | Usage 0x240000 sets Protected. First attribute bit 24 sets ExistingSysMem. See 0x1418d1c74 and 0x1418d530d–0x1418d532e. | Protected absent. ExistingSysMem depends on the port's chosen placement. |
| 7 | Format metadata bit 17 with effective host access and local read or write permission. The capability queried via +0x158 can replace it with object +0xe8 bit 24 at 0x1418d540e. | Absent. Resolve capability overrides before enabling. |
| 8, 9 | First attribute bits 8 and 9 feed Overlay and Capture. 0x1418d200d–0x1418d2032 can additionally set Capture. | Absent. |
| 13 | 0x1418d544d requires an adapter +0x1a8 predicate. | Reserved on the registered WDDM 2.6 interface. Leave clear. |
| 14 | HistoryBuffer, independent of CPU visibility. | Fixed in 2433. |
| 15, 16 | 0x1418d1ca3–0x1418d1d7a derives physical access from usage bits 2, 18 and 21, attribute bits 8, 9 or 60, second word bit 17 or a capability-dependent path. It copies the result to explicit residency. Later physical access overrides at 0x1418d2032 and 0x1418d54a5 need not set residency. | Absent. Physical access and residency require actual address and paging support. |
| 17 | First attribute bit 10 reaches 0x1418d53d2 after capability validation. | No hardware protection implementation. Advertising it would be incorrect. |

Additional omissions include validating version 1, exact declared and actual length 0x24a and a nonzero subtype at 0x1418c7e97, plus an adapter-specific check before construction. At 0x1418ca0ac–0x1418ca11f, attribute bit 50 selects the 64-bit size at +0x116 or the 32-bit size at +0x112. The initial value also considers the low 32 bits of pitch times the +0x6a multiplier. Metadata bit 17 can replace it at 0x1418ca528. Later allocation alignment and private writeback still need independent verification. Priority begins at +0x8a or 0x78100000 and reaches +0x50 at 0x1418d54c0. The Rust allocation wrapper uses a constant. Pitch-aligned size, maximum renaming length, usage hints and conditional tail flags are incomplete.

### Placement and filtering [A, D]

The private fields at +0x72, +0x76 and +0x7a initially retain mask 0xeb. At 0x1418d12a0 the write request is restricted to the read request, each field independently substitutes 2 for 8 and empty requests receive defaults. Protected and existing-memory cases have separate capability and placement checks. Usage 0x240000 overrides all three fields. The port consumes only the first field and exposes identical read and write masks.

The following offsets are virtual methods of the segment provider returned via adapter +0x1e8. They are not hardware segment IDs. The helper at 0x1419389c0 extends across five unwind entries through 0x141938c59. In order, request 0x01 selects methods +0xd0 and +0xd8, 0x02 selects +0xb0 and +0xc8, 0x20 selects +0xb0, 0x40 selects +0xc0, 0x08 selects +0xb0 and +0xc8, and 0x80 selects +0xb8. Ordinary IDs other than 0 and 15 contribute one bit at ID minus one.

The filter at 0x1418cee60 continues beyond the first unwind boundary. The guest REA check identified both additional fragments. The initial range filters +0xc8 according to access, usage and provider state, then excludes +0xd0 and +0xd8 for first attribute bit 12. With multiple provider entries, usage bits 2 or 25, first attribute bit 8 or the +0x288 getter enable a further scan. That getter at 0x1400a6080 requires internal +0xe8 bit 19 and a nonzero +0x1c0 mask 0x3000.

- 0x1418cf0d4–0x1418cf213 scans candidates 0 through 17 per provider index via +0x1a0. A match filters +0xd0 for index zero and +0xd8 otherwise.
- 0x1418cf213–0x1418cf38d independently checks first attribute bit 15 and compares provider +0x190 results for indices 0 and 1. The +0xd0 branch at 0x1418cf34c uses a raw shift count. The +0xd8 branch at 0x1418cf35e decrements it first. Verify the adapter-specific meaning before generalizing.

At 0x1418d16b6 each mask is translated separately. An explicit placement at object +0xd0 with type 5 at +0xd4 can supersede translation. At 0x1418cfbd0 the first preference comes from the third input. Remaining classes from the intersection are visited in order 1, 0x80, 0x2a as class 2, then 0x40. The writer at 0x1418d5830 replaces five ID bits at offsets 0, 6, 12, 18 and 24 while preserving each direction bit. The caller can repeat the last choice in slot four. At 0x1418d1855 capacity is checked against the union of eligible segments. Failure there can return 0xc0000017 during creation. The observed failure was later, during MakeResident. The numeric status alone cannot identify the failing routine.

The core had the aperture and VRAM segment ID constants swapped relative to both live descriptor writers. The candidate aligns its bookkeeping with local 1 and aperture 2. This does not identify the stock IDs or change the live descriptors. The provider topology, physical backing rules and actual per-allocation inputs remain separate dependencies.

### Matched allocation lifetime control [O, VFIO]

Count DxgKrnl event 33 for the game's hProcessId. Pair event 34 by hVidMmGlobalAlloc across all PIDs, including cleanup on system threads. Use the window from 15 seconds inclusive to 40 seconds exclusive after the first memory counter sample, before either application exited. The two traces use the same DxgKrnl 0x400000c4 mask. The custom circular trace retains the entire measurement window. Earlier startup activity rolled out. Compare allocation lifetimes over equal elapsed time, without assuming identical frame progression.

| Measurement | 2432 mem432c | NVIDIA 621.01 stock621mem |
|---|---:|---:|
| Approximate dedicated usage at 40 s, MiB | 5,103 | 5,339 |
| Approximate shared usage at 40 s, MiB | 6,713 | 196 |
| Total created in window, MiB | 4,100 | 2,308 |
| Of these, still live at 40 s, MiB | 3,892 | 2,023 |
| Of these, 128 KiB, 140 KiB or 1 MiB with event flags 1 or 5, still live, MiB | 3,641.18 | 0.25 |

On 2432 this last set contains 14,511, 4,837 and 1,166 objects respectively. No matched destroy within the window. Usage declined sharply during teardown. Stock completed a fresh summary with identical settings. The excess is specific to the running workload. The evidence does not establish an OS leak after process exit or justify changing a memory limit. Size and event flags are diagnostic groupings only. They cannot be used as allocation policy.

## Reuse, allocation retries and indexed submission [A, D, VFIO]

The two KMDs loaded the same 621.01 user-mode driver, SHA-256 `bb6c170021de9a722eb16c6368faafda0266831d6ba9e8e343bce131f35949dc`. Guest Codex verified the function ranges with REA. The following addresses use image base 0x180000000 for nvwgf2umx.dll and 0x140000000 for nvlddmkm.sys.

### Reason for the allocation growth

Process-filtered DxgKrnl event 33 call stacks, 14 seconds after a 10-second delay, no lost events. These are diagnostic windows. The game progresses at a different rate under each driver.

| Stack | Stock 621.01 | 2434 |
|---|---:|---:|
| 128 KiB first attempt through 0x18024a9cf and 0x1803878e8 | 2 | 0 |
| 128 KiB retry through 0x18024a9f8 and 0x1803878e8 | 0 | 8,388 |
| 140 KiB retry through the same two sites | 0 | 2,796 |
| 1 MiB allocation through 0x1802de4a7 | 1 | 682 |

At 0x18024a8d4–0x18024a919, reuse requires the completed value for every active lane to reach that buffer's requirement. At 0x18024a9ca–0x18024a9f8 a negative first attempt and caller flag 0x20 enable the retry. 0x18038774b–0x180387753 conditionally changes the allocation policy on the first attempt. The 1 MiB path is separate.

The live tracker used table 0x183d13c30, virtual slot +0x38 at 0x1805abe50. This reads native 64-bit values. Table 0x183d13bd0 shares it. 0x183d13c90 uses a 32-bit reconstruction at 0x180492f00. For lane zero the source comes from the object at tracker +0xf0, pointer array +0x210. If both feature bytes +0x2c and +0x27 are set the second source at +0x350 participates by minimum. Other lanes use +0x250, +0x290 and +0x2d0. The refresh rejects values above submitted, monotonically updates lane readings and 0x180218b50 reduces them across participating devices.

On 2434 two comparisons in the same submission showed mask 1, one device, no secondary gate, submitted 32,288 and required 12. The mapped source, lane reading and completed cache all held **7**. The first allocation then returned 0x8007000e. The debugger detach caused a single-step application exception at the final breakpoint, confirmed in the dump. Exclude the launch from timing. This proves the reuse failure on these candidates. Neither ETW nor a software scheduler watermark can substitute for GPU progress.

### Which command was omitted

The temporary 2435 trace sampled 13 indexed submissions with a 0x354-byte header. All 13 had flags zero, a nonzero external GPFIFO base, nonzero first prefix, inclusive last index zero, and **two** channel descriptors. Descriptor 0 was empty. Descriptor 1 held 1–3 entries at byte offset 0x20000 or 0x80000. The port omitted the prefix in every one.

- 0x140e3cb77–0x140e3cbff copies the indexed block in modes 1 and 2. 0x140e3cd43–0x140e3cd7c marks indexed data and first-word presence separately. 0x140e3d31c copies a singleton when the independent wire flag 2 is set.
- 0x140e3cc21–0x140e3cca4 distinguishes mode 1 validation of the first word from mode 2 validation through a positive last index. The preceding 0x140e3cac9–0x140e3caeb caps the descriptor count at 16. The source holds 32 GP words before the metadata.
- 0x140e59173–0x140e591a8 processes slot zero before testing the inclusive upper bound. 0x140e30070–0x140e30123 appends a complete qword and advances the ring. The descriptor loop at 0x140e59220–0x140e5959f instead uses an exclusive count. 0x140e5946a–0x140e594d9 converts a byte offset to GP units and applies the per-device stride.
- 0x140e58d0e and 0x140e58edf read separate state bytes at +0x38c and +0x394. The former gates descriptor and main work. The latter gates the initial producer. 0x140e59c11 marks the former, while 0x140e53948–0x140e53969 marks the latter and records progress. Replaying a partial submission needs both pieces of state.

The safe Rust decoder tests reproduce the observed packet shape and check all 32 valid last indices, scalar overlap, malformed bounds, zero slots and truncation. Distinct stock context modes still require explicit ownership. A populated descriptor table is evidence for the captured indexed path. An unrelated zero-filled block alone cannot identify the mode.

### Failed 2436 routing

2436 decoded the prefix but retained the inherited mapping onto the main ring. KD confirmed two 0x141 live dumps in System during install and sign-in. No game ran. The first retained stalled work on node 3 had a prefix followed by the main work, primary GET 0 PUT 8 and a pending sibling. A separate desktop node stalled afterwards. Restore of 2434 via Windows driver selection and a normal guest reboot produced a healthy desktop with no new dump. Do not use 2436.

### Channel ownership and live waits

At 0x141903568–0x1419035c7 the graphics context path validates its 0xdf5-byte input and at 0x141903af2–0x141903afc takes bits 7:5 of wire +0x14 as mode. The alternate 0xc84-byte object at 0x141909bb0 has a different contract. 0x1419825ae installs table 0x140e9f748. Its concrete methods resolve the three roles below.

| Role | Object and method | Evidence |
|---|---|---|
| Physical adapter index | Context +0x84 through slot +0x38 | 0x1400a7f40 |
| Main | Context +0x2c8 through slot +0x58 | 0x1400a7f50, 0x140e595ad–0x140e595c8 |
| Indexed descriptor | Owner at context +0x460, owner +0x360 + 8 × i through slot +0x120 | 0x1400be0d0, 0x140e591f3, 0x140e59220–0x140e59240 |
| Producer | Context +0x478, separately allocated | 0x141983625, 0x141983731–0x141983740, 0x140e58c9a–0x140e58cc3 |

The owner stores its base channel in slot zero at 0x14198345e. An ordinary child enters its selected owner slot at 0x1419836f8. Its local main channel at +0x2c8 and +0x470 can differ from the owner's main channel. 0x141983910–0x141983934 assigns distinct role bits. Either role gets the 0x10000010 allocation flags at 0x1419820bf–0x1419820cb. The producer requests 0x400 entries and inherits geometry at 0x141981e05–0x141981e3c.

On 2437, with indexed prefixes withheld, the first 96-byte prefix contained **two waits followed by two 64-bit releases**. It waited on offsets 8 and 0x20 of a synchronization block for 11, then signaled 11 at offset zero and a separate mapped location with page offset 0x5c0. Later groups targeted 14 and 20 in one prefix, then 30. The page offset agrees with the earlier UMD observation in another process. This does not identify the same physical page across launches. The waits are real dependencies. Executing them ahead of the work on the same ring introduces a cycle. Discarding the commands loses the progress signals.

2438 allocates a separate producer in the eighth auxiliary slot of the existing 1 MiB TSG window. The first seven auxiliary slots remain available to ordinary indexed work. The producer publishes a shared value at +0x20 before work, independent of the final hardware completion. The consumer acquires on a producer identity transition. 0x140e590ef–0x140e59123, 0x140e59378–0x140e59465 and 0x140e597a0–0x140e5985e are the reference paths. Main and indexed work use their own channels and the producer publishes its UMD waits and releases at the end. All participating channels contribute to completion. Both small and large resident submissions share that path. The diagnostic command sampling has been removed.

This implementation uses the miniport's own per-node fence number and channel handle/token identity. The host sequence, previous-context dependency, capability bit 14, descriptor mask, full multi-context ownership and pressure on ring capacity still require verification. Single-owner routing cannot be extrapolated to a complete sixteen-descriptor implementation.

## Ownership, sequence and queue storage follow-up, 2026-12-16

[VM] The 2438 startup trace recorded zero allocation retries through the earlier UMD retry path over 14 seconds, down from 11,184 on 2434. The first complete benchmark report in this series followed. It covered 1,189 frames in 67.29 s, averaging 17.67 FPS with screenshot collection enabled. Exclude it from timings. All 58 nonvariable report fields matched the stock control. The GPU name, driver version string and reported memory differed. Identical output quality remains unverified.

[A/D] Five further read-only guest REA reviews checked exception-directory coverage on the same 621.01 image. The instruction and vtable data below come from separate offline decoding of the matching PE. Unwind metadata establishes function boundaries only. No driver binary, listing or proprietary headers are included.

| State that must remain distinct | Stock evidence | Port change |
|---|---|---|
| Windows fence vs internal sequence | 0x140e3c49e copies virtual +0x28 to normalized +0x3c. 0x140e3a193–0x140e3a1ed increments a global and a separate wrapping per-lane DWORD. 0x140e3a3a5–0x140e3a3af writes global, lane and OS values at record +0x28, +0x2c and +0x30. 0x140e3acf8, 0x140e3b210, 0x140e576d6, 0x140e5777a and 0x140e58bf4 pass the lane value to the producer. | 2439 reserves the lane serial under the submission lock. Only the OS fence is reported to Windows. |
| Node and physical adapter | 0x141904514, 0x141904640–0x14190467e, 0x1400a7f40, 0x140e39c4e–0x140e39c73 | Cache index is node × 8 + physical adapter. The exposed configuration has one adapter. |
| RM client, channel and doorbell | 0x14009f125, 0x1419821a7, 0x140e4a8a8–0x140e4a93f, 0x140e58efa–0x140e58f37, 0x140e3b37d–0x140e3b3a0 | Compare RM client and channel for transitions. The work-submit token is used to ring the queue. |
| Queue sync vs UMD and completion addresses | 0x141981e0f, 0x14198018a, 0x140e30628–0x140e30674 | Reserve four 32-byte records at the original pushbuffer GPU base. Slot 1 is the producer signal, slot 2 the progress marker. Slot 0 has a conditional stock completion role. Slot 3 remains unidentified. |
| Reservation vs publication | 0x140e59119–0x140e59123 flushes the producer release through 0x140e30130 and 0x140e2fec9. 0x140e59190–0x140e591a8 appends the inclusive list. 0x140e59465, 0x140e5985e and 0x140e59c4a publish descriptor acquire, main acquire and later producer completion. | The producer release precedes dependent work. Its waiting list is published with completion. The staged command record allocator is specific to this port. |
| GPU progress vs OS completion | 0x140e30097–0x140e30120, 0x140e303bf–0x140e3044d, 0x140e59525–0x140e59556 and 0x140e38b91–0x140e38bc4 | Stock writes pre-append PUT to slot 2. The initial marker is all ones. Single append preserves a spare slot. Bulk reservation accepts equality. The port currently keeps spare space for an entire batch and checks PB retirement, a stricter admission condition than stock. |

[VM] **Reject 2439 for release.** The 03:52:41 Windows watchdog mini dump recorded 0x141 in the PnP transition, before reboot or game launch. KD identified the 2439 image by timestamp 6B227B4E, size 3A000 and checksum 36D34. The scheduler checked progress, reset an engine and collected triage information. The mini dump did not include the queue. No particular command can be blamed from that stack. The next boot at 03:52:58 and an isolated 28-second startup observation had no new watchdog or compositor failure.

[VM] During that observation three node 3 pairs used owner IDs 4, 7 and 9 in mode 1, with children 5, 8 and 10 in mode 3 at slot 1. Each child named its owner before the owner's first SetRootPageTable. Ordinary desktop contexts used mode 0 with slot hint 15.

[A/D] 2440 implements device-local lookup and attachment. 0x141903a62 copies the context's own ID from +0x20. 0x1419832b1 and 0x141923ef0 resolve parent +0xd54. 0x140e1cca0 checks eligible unique IDs, and 0x140e3c750–0x140e3c7a2 performs redirect before role selection. 0x141983450 and 0x141985372 promote an ordinary parent. 0x141983625 requests a producer with 0x400 entries. 0x1419836f8 installs the ordinary child. The slot index alone does not invoke grouped creation. At 0x1419839dc and 0x141983a85–0x141983c20, zero role follows a separate list of up to 31 explicit auxiliaries. The indexed packet carries at most 16 descriptors. Virtual address placement within the port's existing auxiliary window is local to this implementation.

[V] The first 2440 build exceeded the kernel stack gate at 1,032 bytes. Reusing the mutually exclusive inline and resident staging space reduced the largest frame to 776 bytes. All six validation gates passed, including 77 Rust tests and seven PE gate tests.

Open work includes exact stock cross-device and wildcard lookup, late attachment and destruction, child-local mode 2 submission, conditional shared predecessor and slot-0 signals, alternate capability paths, empty-main WFI, large ranges, mapping failures, queue saturation and recovery. The single-owner implementation does not prove those paths. A successful launch alone cannot establish parity.

### Reproduce failures on a second launch and check channel setup

[VM] 2440 installed and restarted without a fresh watchdog. In the diagnostic run the built-in benchmark wrote a new summary after 1,309 frames in 66.358 seconds. All 58 invariant fields agreed with stock. The frame at 70 seconds shows bright red pavement and blue shadows. Exclude the result. This is separate from the settings guard. The game's rewrite after the earlier 2438 run left the selected scaler at FSR 2 but changed its dynamic index from 2 to 1 and disabled Reflex. Retest both drivers using the same input.

[VM] A second 2440 launch stopped after 3.36 seconds. On node 3, the primary was at fence 0x5206 with 0x5207 submitted. The first auxiliary had already reached 0x5207. The 04:09:20 WATCHDOG dump shows a 0x141 engine reset on the image with timestamp 6B227DC7 and checksum 33ADA. The GSP fault was logged after the reset. It cannot establish which operation stalled. No games ran during the subsequent recovery or 2441 attach test.

[A/D] One repeatable error predates the submission changes. The inherited GrProm log combined two 32-bit results into one field printed at half that width. It showed 0x57 on MAIN and the port unconditionally continued. Older host logs contain that status with both choices of target handle. A nonzero instance pointer is insufficient proof of success.

[A/D] In 621.01, 0x1405b2f07 invokes the context builder. The FWCLIENT selector at 0x1405b38f0 supplies IDs 0, 1, 2, 9, 10, 11 for non-legacy compute and 0 through 11 for graphics. At 0x1405b3c5d, 0x1405b3c9b and 0x1405b3ca7 the builder combines independent physical initialization and virtual mapping results in a single entry and counts it once. It sends nothing for an empty result. The physical writer at 0x140460142–155 sets both trailing bytes, while 0x1404604af clears the second on successful mapping. The external owner check is at 0x140460355. The parent of the graphics object at 0x1405b3d26–36 is its channel. The TSG owns shared backing. The driver checks the 0x230-byte control result at 0x1405b3d83 before marking initialization. Cross-check against the public RM functions kgrobjPromoteContext, kgrctxPrepareInitializeCtxBuffer, kgrctxPreparePromoteCtxBuffer and nvGpuOpsBindChannelResources.

[V/VM] 2441 separated initialization from binding in the external address space used here. It passed six gates and 79 Rust tests. During PnP attach all 16 physical requests succeeded. The first had three entries, the remaining 15 had two. All 16 virtual binds failed with 0x57 on seven entries. The driver withheld scheduling, and the monitor stopped the run. Restored the signed 2440 desktop package and restarted the guest normally. No new watchdog or compositor failure was observed during the failed attach. The phase ordering between object allocation and scheduling is specific to this port.

### Match ordinary WDDM channel authority to the ordinary register map

[A/D] Windows guest REA checked the PE ranges in stock 621.01 and the ELF notes of the guest's installed GSP image. The instruction analysis used matching files outside the repository. GSP SHA-256 is 6c4de07caa7f494a44419f3cad67bfda95de4304f057985da03cd7756a1c533d. Firmware addresses below refer to the embedded RV64 ELF at file offset 0x1e3040, load base 0x1000000.

* The stock channel constructor at 0x1402b7398–3fc derives a level from the caller. The ordinary path stores zero at 0x1402b73de. At 0x1402b63cd–3e1 and 0x1402b6447–45b the RPC encoder replaces only the two low bits in the 0x178-byte record's internal flags. The inherited primary and auxiliary constructors selected a kernel level for user submissions.
* The GSP reader at 0x180fbd0–bd6 (also 0x180fdfa and 0x1810312) saves these bits in the channel. The ordinary channel must use ordinary mapping ID 10. The public RM routines kchannelConstruct and kgrctxGetRegisterAccessMapId confirm the distinction.
* GSP command 0x2080012b at 0x1ab72c8 dispatches to 0x13690f0. The VA pass at 0x136a440 checks the nonmapped byte. 0x136a504–530 resolves global indices via 0x13eaa48 and table 0x1b194b4. IDs 10 and 11 map to distinct slots. MAIN causes the final binding work at 0x136aa94, including 0x139441c. At 0x13951b4 and 0x1395d46–dae the channel level and platform predicates select a VA list. The lookup at 0x1395d78 can return 0x57 from 0x102ba08 if no matching entry exists. That branch is a static explanation to check on hardware. Other lookups can yield the same status.
* Both queue constructors now request the user level, preserve scheduling and notifier fields and disallow the privileged-channel flag. No extra access map is provided. This is restricted to the port's user workload paths.

[VM] 2442 disproved the initial register-map hypothesis for this error. All 13 observed virtual binds still returned 0x57. A 04:24 WATCHDOG dump on the 2442 image (timestamp 6B2282AE, checksum 3596F) recorded a 0x141 on node 2 at fence 3. Stopped and examined the dump before recovery. The map failure branch at 0x13961ee in fact rejoins the path at 0x139621a with a zero word. Keep the ordinary user authority on both queue types as a separate correction.

### Restore the missing FECS event buffer

[VM] 2443 temporarily read the numeric identifiers added to the GSP log during failed requests. All 15 physical initializations succeeded. Each of the 15 failed seven-entry virtual binds emitted 0x2e4068. Three other identifiers appeared only on the first call. No additional watchdog was observed. The numeric probe was removed after the diagnosis.

[A/D] The guest analyst verified PE ranges with REA on 621.01 SHA-256 3f8d33495cabeb2fa11ebdcf0b12705e9ccfb4e53005324bcd86e9dea8ba2ab4 and the firmware build ID 5f4d1faf2700469cec71fd72bbbc656ba939cc39. The following findings come from the matching disassembly, firmware trace and public NVIDIA RM definitions.

* GSP at 0x136ab38 emits that identifier after the failed call at 0x136ab24. In 0x19f83d4 the VAS key at +0x220 selects the global VA list at +0x388. This is index 6 at +0x208 with stride 0x40. Mapping function 0x13eaa48 and table 0x1b194b4 identify external ID 9, FECS_EVENT. The lookup at 0x19f8454 calls 0x102b9d8. A missing key returns 0x57 at 0x102ba08. The normal path writes the address to header words +0xb4 and +0xb0 at 0x19f84c2 and 0x19f84c8. The caller's conditional path was active on this guest.
* Stock 0x1403dfdca requests 0x680 bytes and selects an engine record of 0xd0 bytes. Stock 0x1407738f2 and 0x1407738f8 read the size and alignment of property 0x17, between the GFXP control block and the ordinary register map. The previous list skipped that pair. The allocator tests a nonzero size and context logging support, selects descriptor +0x30 and adds flags 0x2400 at 0x140773957. The public RM definitions specify contiguous, GPU-privileged backing. The guest uses one physical function and engine GR0. Other logging policies and virtual functions remain unverified.
* The classifier at 0x1406afcc8 maps 0xce97 to graphics and 0xcec0 to compute. Both candidate lists contain ID 9. A group without an explicit context share uses the legacy selection (public RM kchannelConstruct, stock selector 0x1405b39e5). Dispatch tables 0x1404601c4 and 0x14046022c route ID 9 to global slot 6. At 0x1404600e9 and 0x1404600f4, an initialized or missing descriptor contributes no physical entry. GSP at 0x1369f70 rejects duplicate backing. The KMD tracks initialization per resource, commits only on successful response, and supplies the VA for each channel's context association. Backing and VA ownership have different lifetimes.
* The driver now protects its reserved GR range while keeping submission rings and fences user accessible. The privileged RW atomic uncached ACD encoding comes from the public Ver3 PCF definitions. No corresponding live stock PTE capture was made.

[V/VM] 2444 passed all six gates with 83 Rust tests, seven PE tests and a maximum stack frame of 776 bytes. The live firmware reported 0x10000 bytes aligned to 0x1000 for ID 9. PnP attach saw one four-entry initialization followed by 14 two-entry initializations. All 15 eight-entry VA binds returned zero. This verifies the missing binding correction on this configuration. It does not establish visual parity, repeated game stability, or performance.

### Compare stock software scheduling and per-role GR requests

[VM] 2444 bound all 15 observed contexts. Cyberpunk still failed with a black frame, DXGI device removal and a fresh WATCHDOG report on node 0. The 04:39 dump for the 2444 image (timestamp 6B22861D, checksum 3F8DE) records 0x141 with 0xcde submitted and 0xcdc last notified. The successful bind only established that one setup operation had been corrected.

[O] Use two queues and a 64 by 64 RGBA8 texture. Clear to red, clear the right half to cyan, transition to COMMON, signal on direct, wait on copy, read back respecting the row pitch and signal 2. Require both the fence and 4,096 correct pixels. SHA256 of the offscreen diagnostic was 431A57038A08A257AECAE085F5DA5CC04AEAA38BE933709B13A078D8FBEAD6F3. NVIDIA 32.0.16.2101 produced digest e24025c5. The default driver used eight hardware queues and six hardware submissions. The guest showed no equivalent active R620 pair for this driver. For the separate software scheduling reference, dxdiag confirmed hardware scheduling disabled. Two repeats matched on all 14 sampled KMT operations (eight context creations and six submissions) and pixel output. The guest was returned to its original absent override and dxdiag verified hardware scheduling enabled.

[VM] 2444 reached fence 2 with digest 76efddc5, all pixels wrong. The observer paired 63 requests with 63 replies, saw 17 asynchronous events and reconciled both cursors. Compare the allocation subsequence separately from the channel's backing and control operations. The first observed primary order deviation was sequence 1383 (compute before copy). The first failed producer request was 1391 (CE97 after a successful CEC0). The 2D and inline requests also failed. All nine copy attempts were rejected. The group cleanup then destroyed the primary. The completion path removed the work even though channel lookup failed.

[D] The Windows guest agent used REA to verify PE ranges for the stock image listed above. Instructions at 0x14196b4f0 enumerate engine IDs. The pointer-free control at 0x141943719 uses a 0x154 byte buffer on the same build. The driver and GSP dispatch tables agree on 0x154 and 0x90 for 20800170 and 20800147. At 0x14196ca50, intersect the available engines, the GR0 partner list for that runqueue and the eligible ID ranges 9..18 and 52..61. Accept a single bit. 0x14196b5f6 supplies the primary fallback 11. The secondary inherits it only below architecture 0x1a0. GB202 is 0x1b0.

[D] 0x14197fb80 checks descriptor mask 0x02080000. On the clear branch 0x141980a30 precedes 0x141980d70. 0x141983820 tags producer and indexed child differently. The producer skips the first helper's objects and 3D. The indexed child takes only its selected copy engine if present, then compute because its constructor also sets descriptor bit 24. The direct standalone constructor at 0x141983c06 does not set either auxiliary role bit. Token query failure propagates at 0x14197fd05. 2445 covers the ordinary GB202 object profile. The full capability table at 0x1418da670, negative tags and alternative dispatch remain outside this proof.

[V] The mock calls the same allocation function as the kernel. Checks include an extra, missing or wrong object, rejection at each stage, malformed lengths, duplicate engines, zero or ambiguous partner sets and an empty ordering marker. A matching request is discarded by the streaming comparator. Its report separates order differences from RM rejections and records cursor gaps or missing pairs. Stock's native hardware stream is not available on this setup. This model tests a subset of requests inferred from disassembly. It cannot establish bytewise equivalence or cross-driver timing.

[VM] The first 2445 direct/copy repeat matched all 4096 pixels at e24025c5. 94 paired requests and replies, zero cursor gap. All 16 GR/CE class allocations satisfied the expected order and no RM status error occurred. Both auxiliary channels initialized (HwSibs 2/2). A second run with the KMT debugger also matched every pixel. KMT operation counts match stock software scheduling at 8 creates and 6 submissions. Some node and private data shapes still differ. Compare the exact fields on the next software stock pass.

### 2445 visual and timing gate

[VM] The built-in Cyberpunk 2077 benchmark reached its summary with 1,280 frames in 69.934 seconds. Over the diagnostic interval 569 requests paired with 569 replies, all 103 monitored allocations followed the role model, both queue cursors reconciled, and the kernel health samples stayed clean. The 70-second capture showed severe red and blue color errors outdoors. The same scene on 621.01 using identical settings at launch looked normal. Exclude 2445 from timing and optimization scoring. Control messages do not cover the contents of the GPU command stream.

[O] With stock hardware scheduling restored, MTT 1920×1080, High, FSR2, Reflex off, VSync off, fpsClamp -1, all three uninstrumented repeats agreed on 58 invariant summary fields. The input SHA-256 was 80C95F0DDD581E75897242A4D3A8FA8CF84E17591A01D53FF60C4D725F5D7498 before each launch. The game changed the FSR2 menu index from 1 to 2 on exit with the selection unchanged. Preserve the rewritten file and restore the exact input only for this known difference.

| Stock run | Frames | Duration (s) | Average FPS |
|---|---:|---:|---:|
| 1 | 4530 | 64.247 | 70.509 |
| 2 | 4510 | 64.247 | 70.197 |
| 3 | 4529 | 64.242 | 70.499 |

Median 70.499 FPS. Spread 0.44%. Other runs with debugging or screenshots are excluded.

### Windows node and packet comparisons

[O,VM] Fourteen sampled operations under software scheduling on the same offscreen workload, two stable stock runs, one 2445 comparison, correct pixels. Substituting only the differing field reproduced the full stock digest of each differing sample. This evidence covers sampled fields, without recording addresses, memory contents or arbitrary application commands.

| Zero-based request | Field | NVIDIA | 2445 |
|---|---|---|---|
| 1, 2, 11 | Node ordinal | 5 | 2 |
| 3 | Node ordinal | 4 | 1 |
| 5, 6 | Node ordinal | 12 | 3 |
| 8 | Private +0x18 | 7 | 5 |
| 9 | Private +0x18 | 3 | 1 |
| 10 | Private +0x18 | 9 | 5 |

[D] 0x140e3bd96 reads the outer private pointer. After validating NVDA, version, size sentinel and offset, 0x140e3c141 takes outer +0x10. This becomes the third argument at 0x140e3c398 and 0x140e3c3a8. The count at 0x140e3c70b is inner +8, hence outer +0x18. It is distinct from flags at outer +0x28. The count difference exists before the kernel receives the submission. It does not prove missing work or identify any particular semaphore operation.

[D] The node writer at 0x1419578a4 calls 0x1419442a0. The table has up to 31 rows of 40 bytes. The count at +0x77ff follows the rows at +0x7327. Engine IDs select public metadata via 0x1419440e0. The branch table at +0x1944264 indexes +0x1944244. The name selector at 0x1419444d0 maps ID + 1 via +0x19447c8 and +0x194476c. For internal IDs 23 and 24 the WDK type is OTHER with names Graphics_1 and Compute_1. Public type 7 denotes Overlay. 0x141944236 rejects an invalid ordinal. The 621.01 return address in the guest's REA range report confirms this callback is distinct from the private table writer.

[O] NVIDIA 32.0.16.2101 default hardware scheduling advertised 17 rows. The public and private tables were read directly via D3DKMTQueryAdapterInfo types 25 and 0 on the same physical render adapter, filtering indirect display entries. The WDK packs D3DKMT_NODEMETADATA to 0x4e, including the four-byte ordinal. Comparing ordinal numbers across scheduling modes is unreliable.

[O] The stock software scheduler advertised 21 rows. Stock ordinals 0, 4, 5, 12 and 14 correspond to engine IDs 1, 11, 12, 23 and 24. Those IDs match the port's five internal IDs in order. Each public row reports GPU MMU and zero flags. Public type and name are 3D, Copy, Copy with empty names followed by OTHER Graphics_1 and OTHER Compute_1. Compared by ID, private +0x14 is four on all five. +0x0c is one for 1/23/24. +0x18 is one for 1/11/12. The remaining measured fields match. The table at 0x1419442a0 initializes its entire unused capacity. At 0x18021b4a7..e8 the 621.01 D3D user-mode library translates private ID to ordinal and caches +8 and +0xc independently for each ID.

[V] 2446 keeps five scheduler nodes and derives both the public and private tables from one list. Tests compare each measured row byte-for-byte, check zeroed unused space, invalid ordinals, short buffers and output bounds. No new hardware queues, preemption modes or active engines were added.

### Compare the live adapter and the Rust core by engine ID

[VM] 2446 passed the public and private summary checks on all five engines. The direct and asynchronous D3D12 compute, draw and copy workload produced the same RGBA8 and RGBA16F results as stock across 262,144 pixels. Cyberpunk 2077 still showed red pavement and blue shadows. Exclude the timing. The 120-second observer also reported an orphan reply at 2070 and a missing reply at 2448. Equal transport totals and equal final cursors did not establish a complete comparison. No causal attribution to the driver.

[O/V] A user-mode harness issues `D3DKMTQueryAdapterInfo` to the live render adapter and sends the equivalent request to a separate process linked with the checkout's `nv-win-core`. The mock owns no device. It uses the adapter bus from PnP and the LUID from enumeration. The mock first matched 2446 with zero differing bytes in the 52,728-byte block and the five public 74-byte payloads. The received blocks stay in memory. Only mismatches and coverage counts are retained. This covers the adapter query path. It cannot observe stock memory transactions or certify game submissions.

[O] Stock 621.01 with default hardware scheduling exposed 17 nodes. With software scheduling it exposed 21. The latter provides the matching five engine IDs for comparison. The absent 16 engines stay unadvertised. Raw count and bitmap differences can remain after all five supported engines match by ID. The independent D3D12 test also saw the conditional count and engine fields from the direct query. The scheduler override was removed and stock hardware scheduling verified active again before loading 2447.

[D] REA verified the PE ranges of the private writer and node serializers. `0x141956a38..0x141956c87` clears 0x2117 bytes and iterates the full inventory. Two masks and 31 bytes precede 31 records of 0x110 bytes. Eligible records keep their original ordinals. Engine flag 0x40 sets the first mask bit and adds 0x20 to the record. Flag 0x10 sets the second mask bit and adds 0x40. The other two tested flags add 0x100 and 0x80. `0x14195787e` and `0x1419442a0` separately export the 40-byte summaries. The D3D library at `0x18021b4a7` resolves ID to ordinal. Some consumers of the +8 value are guarded by a class comparison against 0xcb97. No change to GB202 submission length follows from the attachment correction alone.

| Engine ID | Stock software ordinal | Port ordinal | Record +0 | +8 | +0xc |
|---|---|---|---|---|---|
| 1 | 0 | 0 | 0x1b4 | 2 | 9 |
| 11 | 4 | 1 | 0x1b0 | 2 | 13 |
| 12 | 5 | 2 | 0x1b0 | 2 | 14 |
| 23 | 12 | 3 | 0x1b4 | 2 | 9 |
| 24 | 14 | 4 | 0x1a4 | 2 | 9 |

[D/O] A fixed 0x180 in eight rows contradicted every supported engine. Hardware scheduling off did not suppress 0x1b4. All five ordinal bits were set in the first mask, none in the second. The attachment bytes and other DWORDs were zero. The writer at `0x141956562..0x141956718` conditionally publishes +0x3df8. +0x3dfc always receives the underlying count. +0x3e04 is a separate array at `0x141956816`. At `0x1419564e6..0x141956526`, both +0xccd4 and +0xccd8 require a capability absent on the tested adapter.

[V/VM] 2447 passed six gates with 90 Rust tests and a 776-byte largest stack frame. Live software-scheduled stock and the new shadow matched all attachment bytes and both per-engine mask bits on the five shared IDs. Live 2447 reproduced the shadow across all six queries. Memory measurements and the segment table are still different. The user-mode library reads the latter at `0x18021b5d4..0x18021b632`. Do not substitute the fixed budgets at +0xb968..+0xb978 for the independently enumerated segment list at +0x7803.

## 2448 and the missing cached system memory waits

[O] The same 621.01 Direct3D DLL (SHA-256 beginning bb6c170021de9a72) ran the same small offscreen D3D12 clear and copy under both KMDs. With software scheduling, the first difference among eight context creates and six submissions after ordinal normalization was the number of GP entries. The zero-based indices count both operations. A data watch in the disposable test process located the actual UMD writer. No game process was debugged.

| Call | NVIDIA | 2447 | Missing zero-based wait slots | Words in stock span immediately before each wait |
|---|---:|---:|---|---|
| 8 | 7 | 5 | 1 | 13 |
| 9 | 3 | 1 | 1 | 18 |
| 10 | 9 | 5 | 1, 5 | 13, 2 |

[D/O] The upper DWORD of a GP entry encodes word count in bits 30 through 10. Bit 31 is SYNC_WAIT. With zero length and opcode zero, the observed 0x8000020000000000 is a waiting NOP. Both 0x1805b76f6 and 0x1805b7a77 emitted waits on stock. A literal search alone missed both writers because the instruction sequence constructs the flag bits. The dispatch at 0x1801f1e5f depends on the adapter-private FB capability bit at +0x127, mode at +0x100, local policy, flags and queue. The test observed mode 2, FB byte 0x0b, local +0x324 and +0x822 both one, private +0x189f equal to 0x06400600. Several other sites consume the same condition. For instance, 0x1803c05d7 distinguishes mode 2 from mode 1. Inserting waits manually cannot reproduce the companion paths.

[D] The Windows guest REA service independently identified the PE unwind ranges. Instruction analysis used the same stock files. At 0x14196ad27..ae81, the driver collects host, framebuffer, FIFO and graphics capability groups. At 0x14196b2bb..4b0, FB byte 0 bit 3 permits the cache query. Successful write-through (RM 0) becomes UMD 2. Writeback (RM 1) becomes 1. Unsupported, failed and unknown results leave mode 0. At 0x141956266 the serializer receives the adapter substructure and the response after its 32-byte header. At 0x1419506a4..8ae it writes L2 KiB, mode and the packed capability tables. GR byte 1 bit 5 also feeds +0xa4 via 0x14196ae7b and 0x1419505f2. The UMD owns its local policies.

| Fixed-size RM command | Response bytes | Adapter-private range or derived value |
|---|---:|---|
| 0x00801402 | 3 | +0x124 through +0x126 |
| 0x00801307 | 3 | +0x127 through +0x129 |
| 0x00801713 | 2 | +0x12a through +0x12b |
| 0x00801109 | 48 | first 23 bytes to +0x12c through +0x142. Default input route. Byte 40 marks populated. |
| 0x20801315 | 16 | DWORD at +4 determines +0x100 |

[O/V] For these five commands, the live stock client and CPU-only Rust responder disagreed five times on 2447 and zero times on 2448. The previous FIFO constant 0x0080170d selects a pointer-bearing channel-list request. It stays outside the fixed-size path. The KMT comparison cleared 18 differing bytes without adding new ones. There were still 4,623 differing bytes outside the normalized engine regions, four ordinal changes and 16 stock-only engine IDs. The Rust profile models the observed single GB202 and default route. It does not implement arbitrary multi-GPU routing or infer physical cache state on other chips. Validation passed six gates with 92 Rust tests, seven PE cases and a largest frame of 776 bytes.

## Cross-checking submission, translation and recovery on GB202

[VM] 2448 recovered all four previously missing waits. With the same 621.01 UMD, all 14 context and submission shapes matched the normalized stock reference. The three affected lists also matched all 19 GP entry lengths and flags, including the positions of the waits. Both the 4,096-pixel fixture and the four 65,536-pixel compute variants passed. Cyberpunk still showed abnormal red and blue lighting. All 58 comparable benchmark settings matched and all 569 observed firmware transactions paired, including 103 checked allocations. Successful request pairing and correct GP list shapes alone cannot establish rendered equivalence.

[VM] 2449 added counters to compare dispatch decisions. On PnP attach a 21-entry list yielded no readable entries. Channel 7 advanced to PUT 2 for fence 27. KD confirmed a 0x141 engine timeout. Two root constructions eight milliseconds apart logged the same low 32 bits of the PD2 address and distinct PD4s. The first context was still active. Truncation prevents proving that these were the same physical root.

[D] The x64 WDK create-device record is 32 bytes and includes hKmdProcess at +0x18. The path through 0x14187d83a, 0x1418a33f0 and 0x141920f00 reads the field at 0x141920f72 and passes it to construction at 0x141920fa4. The miniport had been looking up a context handle in the process table and ignoring the failure. At 0x14188903d..65 the stock path marks context state on root failure. At 0x140e594d9 an ordinary transfer failure branches to 0x140e5967f and returns STATUS_INSUFFICIENT_RESOURCES. The earlier port silently skipped both unreadable GP entries and valid zero-valued NOPs.

[V] In 2450 a device binds the process and contexts reach the process through the device. SetRootPageTable owns hardware VA-space creation under the GSP lock. Paging reads published entries for the full root under the state lock. The driver withdraws the private mapping on teardown and disarms stale channel bindings on failure. It copies whole GP spans in page-bounded pieces into unpublished ring slots and only publishes the group after all spans succeed. Tests cover the six page splits and shared roots. Validation passed six gates, 94 Rust tests, seven PE cases, maximum frame 792 bytes. The private PD2[3] window still needs a reservation audit.

[VM] On 2450 the synthetic outputs again matched. The first Cyberpunk diagnostic showed normal lighting at the sampled scenes. The settings and transaction counts matched the 2448 diagnostic. Of 38,912 submissions in the last counter snapshot, 26,031 were indexed. The route comparison exposed 78 noninitial predecessor transitions without the stock previous-sequence dependency. No sampled predecessor was visibly pending. The specialized path at 0x140e58bd0 uses a lane-scoped acquire and additional releases. Its ordinary and deferred siblings at 0x140e576b0 and 0x140e546c0 still require comparison before porting the shared dependency.

[VM] The second launch on the same boot failed after about three seconds. KD confirmed a 0x141 in VidSchiResetEngine. Node 3, channel 0x28, PUT 92, fence 0x6854 and completed 0x6853 were observed. A 0x1004 recovery report seen during teardown identified exception 31 and PTE fault type 2 at VA 0x10c961000. All 122 transactions paired, 26 allocations were checked and no GP transfer failure was recorded. Neither timing nor the late event proves which mapping operation was responsible. The guest recovered by an ordinary Windows restart.

[D] Query 13 dispatches through 0x141951fd0 and image RVA 0x1952fd4 to 0x1419526f0. The stock GPU_PHYSICAL path advertises three levels, dual PTEs and bit 5 clear. Geometry is supplied by 0x141951e00. Paging operation 11 goes through 0x14194ac50 and 0x1419a32d0 to leaf and directory builders 0x14199dc30 and 0x1419a29f0. The 0x14199a330 path emits GPU page commands. The 0x141995cc0 and 0x141996e70 paths emit GPU invalidations. The current port writes four levels of system-memory tables from the CPU. It has no equivalent GPU submission dependency. In 2451 the port declares its actual CPU update constraint using [PageTableUpdateRequireAddressSpaceIdle](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgk_gpummucaps). Whether concurrent page changes caused the observed fault remains open.

[V] 2451 decodes bounded R620 v17_02 recovery events at the common receive point before reuse of the scratch buffer. An asynchronous caller previously interpreted the payload length as a byte offset. Events that arrive between synchronous replies now follow the same decoder. 0x1005 remains a distinct queued-fault notification. All six gates passed, 95 Rust tests and seven PE cases, maximum frame 792 bytes. The two comparison tools have optional first-difference termination. Matching payloads remain in memory and only mismatch metadata and totals are reported.

[VM] After a clean 2451 boot, six query comparisons and five fixed-size RM comparisons against the Rust model passed on the miniport. The 4,096-pixel workload had 1,005 paired transactions and 166 checked allocations. The graphics and separate compute paths produced the expected RGBA8 and FP16 digests. These tests do not duplicate the stock driver's in-game firmware stream. No active V2 R620 ring was established on the stock system. Its absence cannot count as an identical trace.

## Virtual paging and application-visible initialization

[VM] Two 2451 Cyberpunk runs had incorrect lighting despite matching all 58 comparable settings. All 570 and 171 observed firmware exchanges paired, including 103 and 34 checked allocations. Neither run qualifies for a performance comparison.

[D] The WDDM 2.6 dispatch table at 0x14194ac50 uses 8 for virtual transfer and 9 for virtual fill. Operation 14 takes the unsupported branch at 0x14194af3c. Treating GPU addresses in this union as CPU pointers was invalid. The virtual DMA path at 0x141994e80 checks the CPU cursor and initializes private state on a page boundary. It stores the supplied GPU base at private offset 0x38, including a zero base. The helper at 0x14194ab60 appends entries at 0x590, indexed by the count at 0xf0. At 0x141995660 the driver advances the CPU DMA cursor and leaves the private cursor fixed. The branches at 0x140e3802b and 0x140e3807c distinguish absolute and relative command locations. The segment and paging queries at 0x141952546 and 0x141952d55 share a size getter at 0x1419518f0. The default sizes are 128 KiB of DMA and 0x1190 private bytes.

[V] 2452 aligned the opcode table and removed the invalid CPU copy. All six gates passed, 96 Rust tests, seven PE tests and a maximum frame of 760 bytes.

[VM] 2452 emitted no DMA on any of 379 valid fills during attach. A diagnostic game run added 6,014 fills and four transfers. All were skipped. The supplied build GPU base was zero on all fills. All 570 observed firmware exchanges paired and the lighting remained incorrect. A separate D3D12 probe used 16 new 8 MiB committed DEFAULT buffers with heap flags NONE. Of 33,554,432 DWORDs, 33,338,586 were nonzero and 31,457,280 equaled the previous test pattern. All explicit writes read back correctly. Only aggregate counts were retained. This isolates a reproducible initialization discrepancy. Its contribution to the game rendering error remains unproven.

[D] The ordinary backed zero-fill path at 0x141999530 emits 21 DWORDs for a short row. The linear transfer at 0x141999110 uses 11 DWORDs. The monitored signal path at 0x140e1ebd0 uses mode 4. The initial implementation covers raw buffers. Typed conversions and residency still require separate verification.

[V] 2453 passed the six gates with 100 Rust tests and seven PE cases, maximum frame 792 bytes.

[VM] 2453 failed at attach. KD showed 0x119 parameter 1 equal to 2 and STATUS_NOT_SUPPORTED from the first paging submission via VidSchiSubmitPagingCommand. The x64 virtual submission recorded a zero GPU base, 84 DMA bytes, a private pointer, zero private size, paging flag 1, fence 1 and node 2. The new submission check rejected it before publication. No game ran. Only the offending driver package was removed in Windows Recovery. The verified 2452 image was restored and passed the post-boot health check.

[D] On dxgmms2 10.0.26100.10248, 0x1400c95e6..645 and 0x14001c9ec..a2b pass the private pointer plus the starting offset and report the difference of private cursors. Zero usage is possible with a fixed block. This alone proves neither its accessible extent nor that the GPU base maps to the DMA storage.

### Verifying the DMA mapping

[D] The [WDK segment contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgk_querysegmentout4) uses one-based descriptor IDs. The legacy segment writers at 0x141952434 and 0x141952546 share the defaults above. Query **11** reaches 0x141955a00 through 0x1419527d8. At 0x141955ba9..be0 it writes the ID from adapter offset 0xd044 and the same allocation sizes. This refines the earlier attribution of the query addresses. Its descriptor writer uses vtable offset 0x218. The 0x208 writer uses the older 0x48 stride.

[D] On the discrete adapter path the constructor at 0x1419b3bd0 installs the table at 0x140e98500. The aperture builder increments the descriptor count and stores its ID at 0x1419b4551. Under bit 3 of the configuration byte at 0x228 the coherent aperture supplies the paging ID at 0x1419b4648. The getter at 0x14009f5c0 reads field 0x5ac. At 0x14193b8e6 the driver saves this ID, checks it against zero and fails startup if invalid. The separate mask at 0xd040 is not an ID. The port has one nonlocal aperture at descriptor 2. This does not establish the numeric ID or configuration flags of the stock driver on this system.

[VM] On 2454 all 335 sampled fills had a zero build GPUVA despite the full private capacity. The nonblocking probe skipped 33 busy-lock cases. It matched the system context by identity without dereferencing it. For each of 302 completed walks the DMA mapping was missing at PD0 and the two fill destination endpoints were present. These were repeated checks at zero, not 302 different missing pages. On 2455 the aperture ID changed from 0 to 2. All 335 build addresses were nonzero. Of those, 287 walks completed, 48 skipped the busy lock. All 287 DMA translations equaled the physical address of the CPU cursor, and both destination endpoints were mapped. Neither diagnostic issued a paging fill.

[D] On the guest OS, SetupForBuildPagingBufferIteration at 0x1400be507..568 takes both the private base and the DMA address from the same VidMm object as VidSchiSubmitPagingCommand. These fields are independent of private bytes consumed. At 0x140e3bf05 NVIDIA handles the fixed private data separately from the UMD size comparison.

### Partial flushes of a paging buffer

[VM] 2456 restored command generation and associated validated private ranges with the original context, private storage and GPU address. It passed six gates with 103 Rust tests, seven PE cases and an 808-byte maximum frame. It failed during driver installation. Both installation and Windows automatic boot recovery dumps show VIDEO_MEMORY_MANAGEMENT_INTERNAL 0x10e, parameter 1 equal to 0xb. KD traced STATUS_INVALID_PARAMETER from BuildPagingBuffer via FillAllocationUsingGpuVa. Both WDK argument records show operation 9, CPU cursor and byte offset 84, DMA GPU base 0x420000, remaining bytes 0x1ffac, private capacity 0x1190 and a one MiB fill at 0x440000. Only the new package was removed in WinRE. 2455 was restored and passed restart and health checks.

[D] The Windows memory manager at 0x1400b5865..899 flushes the byte delta, advances the flush cursors at 0x1400b5a11..34 and resets them at 0x1400b5b03..b1b only on replacement. The scheduler adds the previous flush offset to the GPU address at 0x1400c95fd..606. A negative result other than STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER follows the failure path at 0x1400b2074..7b and 0x1400b214d..175.

[D] NVIDIA continues a non-page-aligned cursor at 0x141994f47. The ordinary absolute branch at 0x140e3802b..075 skips prior nonempty descriptors and stops at the end of the requested span. The offset branch at 0x140e3807c..bf tests both descriptor endpoints. Type 7 and 8 markers have separate behavior. These are distinct from ordinary copy-engine requests.

[V] In 2456 submitting the first fill cleared all builder state. A second append then returned the precise failure above. The dumps establish the continuation tuple but omit the preceding interleaving. A second failure in the same implementation required the original address and total length for every submission. Version 2457 preserves state until generation change or context teardown, matches build boundaries, excludes padding and copies only the selected entries to the reserved queue slot. The hardware list can hold all 384 paging entries independently of the UMD inline limit. Tests cover partial flush before and after appending the second command, shifted GPU addresses, disjoint ranges, rollover, full capacity and stale or overlapping intervals. All six gates passed with 105 Rust tests, seven PE cases and an 824-byte maximum frame.

[VM] Signed 2457 SHA-256 `7af272b55bcc093e43743d231d38ba76088f49fc34271ba4d872672a63787f10`. Attach generated and submitted 353 of 353 fills. A D3D12 probe read 16 freshly committed 8 MiB DEFAULT buffers with heap flags NONE before writing and verifying its own marker. It retained only counts. 2452 returned nonzero words in all 16 buffers, including 31,457,280 DWORDs equal to the prior marker. 2457 returned zero nonzero words across all 33,554,432 DWORDs. Both wrote and read the marker correctly. This distinguishes missing initialization from a failure to write the buffer.

[VM] The offscreen test matched all 4,096 pixels. All 1,005 observed exchanges paired, with 166 checked allocations. Four compute and graphics variants passed across 262,144 pixels. The Rust responder agreed with the installed port on six adapter queries and five fixed-size RM controls. The two Cyberpunk diagnostic launches showed normal lighting in sampled interiors and outdoors. The first capture was interrupted by log file contention and excluded. In the second launch, all 171 observed firmware requests paired with replies and 34 allocations passed the model. Pairing measures coverage. This observer compares selected allocation roles against disassembly and does not see the stock game's firmware traffic. Three separate [timed repetitions](../../perf/scoreboard.md) completed with no new driver alerts or watchdog dumps.

[D] The frequency path in stock node and adapter performance queries at 0x141952acb and 0x141952add goes through 0x1419551f0 and 0x141953090. The common resolver at 0x14194e550 uses mode 2, with a cached path, domain mapping and scaling. 0x1405392a0 collects a clock sample. The PMUMON branch asks for one latest sample with 0x20801037 and a 0x1788-byte buffer. Programmed and active GPC are separate fields. Fixed frequency fields in the port do not establish live clock rates.

## Comparing the same adapter and RM calls in memory

[O/VM] On the verified 621.01 Windows guest, 16 untouched DEFAULT buffers gave the same result as 2457. All 33,554,432 DWORDs read zero. All subsequent writes matched. The five fixed-size capability queries matched the Rust responder. The first adapter query still differed at 4,625 offsets outside the normalized engine areas. The first two were 0x20 and 0x25. NVIDIA reported bus type 3 and framebuffer width 512. The port's summary omitted both values. Its own private tables contained both, but its separate BUS control returned 2 and its framebuffer control treated index 5 as width.

[D] The private writer at 0x141956257..266 passes adapter +0x19e8 and output +0x20 to 0x141950510. The first two DWORDs come from adapter +0x19f0 and +0x19f4. BUS 0x20801823 index zero sets the former at 0x1419695aa. FB 0x20801301 uses 69 indexed entries. At 0x141969a3a..a55, index 0x0b supplies the width in bits and 0x1b supplies L2 in bytes. The summary converts L2 to KiB. Both fields clear on failure. On PCIe, the cache builder at 0x14196a930..997 issues one BUS query per index through 0x33. A failed query leaves sentinel index 0x34. Serializer ranges at 0x141950906..a50 include the FB and BUS caches at 0x11ab and 0x13d3.

[D] BUS V2 has a 0x1a4-byte payload. 0x14041d0a0 checks counts 1 through 52. 0x14041cf5e clears the offending out-of-range entry and returns 0x1f immediately. 0x14041ce9d and 0x14041cec1 split one maximum GPU VA size in bytes at shifts 20 and 52. The two values are the low and high halves in MiB. [O] GB202 returned (0, 0x20). A zero low half is valid. This is distinct from installed memory. Four paths in the port had replaced zero with 0x10000. 0x14041cee7 reads the PCI bus from device identity. The miniport obtains the guest bus number from translated PnP resources.

[D] FB V2 uses a 0x404-byte payload. Its outer method at 0x140414060 checks readiness before count 1 through 128. The observed 69-entry inventory is within this range. The worker at 0x140411e80 has a pending set, a BAR1 callback for index 5 at 0x1404121cb, and conditional delegation at 0x140412dec. Copyback at 0x140412f90 checks the returned indices. The CPU profile covers the observed inventory. It does not model every firmware decision or other GPU families.

[V] Build 2458 shares the profile between the adapter summary, cached tables and CPU queries. The transport preserves the returned aperture words. Synthetic tests exercise both inventory layouts, reversed and repeated indices, partial failure, bad sizes and counts and preservation of nonzero live values. All six validation gates passed, 107 Rust tests and seven PE cases, largest frame 824 bytes. Signed image SHA-256 `bcc5ac7dd4d072507db6f77bb96a4536adab52092417ac771eae083db2aacbee`.

[O/V] Run `tools/compare_gb202.py --live --first-difference` and `live-wire-probe.exe --compare-gb202 --first-difference` only in the test guest. Each process issues equivalent requests to the live adapter and an in-memory Rust responder. The latter tool covers five fixed controls, 52 single-index BUS calls and one 69-entry FB V2 call. Exit 0 means all checked calls matched, 1 indicates differences and 2 indicates incomplete coverage. Omit the final option for a complete sweep. Only differences and totals persist. These are probe-generated requests. Neither tool duplicates a game's command stream, and the CPU responder owns no physical device.

[O/V] 2458 against live 621.01 removed exactly the differences at 0x20 and 0x25 in the adapter test. 4,623 differing offsets remain outside the normalized node areas. The next offsets, 0x40 and 0x44, use CPU type, capabilities and MHz through control 0x102 at 0x1402dda60 and 0x141969658. The port currently returns zeros. The RM sweep moved from 28 to 10 differing replies out of 58. The first remaining mismatch at BUS index 7 was detected on the thirteenth call. Nine PCIe link fields and one framebuffer response still differed.

[D/O] 0x1401384d7 calls 0x140139050 for index 7. The generation portion of 0x14 and 0x2d comes through 0x140338740. 0x140138210 selects different sources for root, downstream and upstream paths. In two separate probes, the live speed code changed from 1 at idle to 2 with a D3D12 application running, while the snapshot stayed at 5. The FB response differs for 0x12, 0x13, 0x16, 0x1d and 0x1f, which cover free regions and BAR1 availability. Keep reporting these differences. A static snapshot cannot establish the live values.

[VM] On a fresh 2458 boot with the signed image verified, the installed miniport and CPU responder agreed across all six adapter queries and 58 controls. Comparing the loaded port to the same core tests transport and integration. Use the separate 621.01 results above to track parity. The 16-buffer readback again found zero nonzero DWORDs and zero write mismatches. Four direct and asynchronous graphics and compute variants matched all 262,144 pixels. A separate direct/copy run matched 4,096 pixels, with 73 paired firmware exchanges, 10 modeled allocations and no trailing cursor gap. This is partial workload coverage.

## Observing a workload query

[O/VM] A Windows SDK user-mode debugger observed the first full `KMTQAITYPE_UMDRIVERPRIVATE` request on startup of a D3D12 copy test and a separate offline launch of Togges. The client supplied `NVDX`. Live NVIDIA 621.01 returned success. Replaying that header directly into the 2458 CPU responder returned `STATUS_INVALID_PARAMETER`. The **installed** 2458 miniport also returned success on the copy test, so this discrepancy establishes an error in direct replay. It does not establish a game failure in the installed driver.

[D] Guest REA verified PE ranges on the stock 621.01 pair. In nvwgf2umx.dll, 0x18051ebd3 and 0x180a2c3a1 store 0x4e564458, while 0x180a5fdf0 stores 0x4e562a2a. 0x141952228 routes size 0x40d to the compact writer. 0x1419560f1 expects zero separate input bytes. The full writer checks its output pointer and exact length, replaces all five header DWORDs, and clears bytes 0x14 through 0xcdf7 before population. The 621.47 writer at 0x1419631b0 and 582.78 writer at 0x141a254e0 follow the same rules for their respective lengths. The 0x14 input flag can select internal adapter bookkeeping under additional gates. Those side effects remain outside this serializer. Escape validation is separate.

[V] The new test failed before the change with status 31. It checks both sizes, zeroed and nonzero buffers, multiple client tags, output initialization and rejection of malformed lengths before any write. 2459 passed the six gates. Two live 621.01 workload comparisons using its Rust core matched status. Three of 15 response words differed in both cases.

[D] At 0x1401cbf20 the driver caches processor features. 0x1401cc770 and 0x1401cc3e0 classify Intel and AMD from CPUID. The jump tables dispatch on the combined Intel model and the AMD family key. 0x1401ccac0 handles topology after the capability mask. 0x1400f0290 measures a wrapping low TSC delta against KeQueryPerformanceCounter, with a separate high-frequency counter path. 0x1402dda60 exports 0x6c bytes including the processor count, cache sizes and name. 0x141969689..69b pack type and shifted capabilities and copy MHz. The call at 0x141956257 supplies the base offsets used by the two copies at 0x141950568..571.

[O/V] Two live 621.01 comparisons of control 0x102 with the 2460 model found **zero** differences, down from 11 fields on 2459. The fields at private offsets 0x40 and 0x44 changed from zero to 0x1e581a38 and 4292 MHz on this VM, matching the two workloads. A wider probe dropped six differing byte offsets, all in these two fields, leaving 4,617 outside the engine-normalized areas. Active processor count and TSC are sampled independently. Future measurements may disagree and must be reported. Processor extension fields at +0x64 and +0x68 were zero in these runs. Their nonzero platform and object-specific behavior remains unresolved.

| CPU responder | 621.01 first private request on both D3D12 workloads | Remaining differences |
|---|---|---|
| 2458 | Different status | No payload comparison |
| 2459 | Same status, 12 of 15 fields equal | CPU capabilities and type, MHz, node count |
| 2460 | Same status, 14 of 15 fields equal | Node count, 17 vs 5 |

The real adapter used hardware scheduling. The mock exposes five supported software nodes. Keep this mismatch until the underlying scheduling paths exist. The [observer instructions](../../tools/observe_private.md) describe the coverage limits and tests. These are diagnostics. No timed run includes a debugger.

[VM] Signed 2460 SHA-256 `bbab0632af833f68925fd340a1ec79249fcfd90f0c33f8528959e580a6646d2d` passed 6/6, 111 workspace tests, seven PE cases and an 824-byte maximum frame. After a clean boot its installed miniport agreed with its CPU model on all 15 observed Togges words, six adapter calls, 58 control requests and the CPU control. All 16 fresh DEFAULT buffers were zero and readback matched. The four draw and compute variants matched 262,144 pixels. The separate direct and copy workload matched 4,096 pixels, paired 73 firmware transactions and checked 10 modeled object allocations without a cursor gap.

### Physical engines and scheduler nodes

[A/D] Guest REA verified the stock 621.01 function ranges below. Instruction analysis separates three different views of the adapter.

* At 0x14012b250, supported classes select candidates in a 57-record table. 0x1404aa440 filters by ownership, translates to public IDs and substitutes eligible copy-engine aliases in place. The flat 0x20800170 control has a count followed by 84 DWORD slots, 340 bytes altogether. Internal engine 40 maps to public ID 63. Sorting this list numerically changes its meaning.
* 0x1404aa700 implements 0x20800123 through the same routine. 0x14196b4f0 requests that list, then 0x14196b520 builds the two 64-bit availability words at adapter +0x1b38 and +0x1b40. 0x141957ef8 copies them into unaligned offsets +0x1c and +0x24 of the 0x40d private reply. Membership alone cannot establish ordering. The CPU test takes membership from a separate KMT call and applies the 53 enabled records in translated table order. A copy instance occupies its original slot even if it moves into the high word. Unknown or ambiguous bits stop the comparison.
* 0x141943c30 constructs the scheduler topology. 0x141940920 walks 149 candidate descriptors against availability, class masks and scheduling policy. 0x141943f40 selects scheduling flags. The copy, compute and optional builders at 0x1419402a0, 0x141943d40 and 0x141940750 can derive multiple nodes. 0x141944ed0 prunes the resulting topology, 0x141945100 reconciles masks and 0x1419442a0 serializes it. The scheduler node count at +0x77ff cannot be inferred from the RM count.

[O] The two stock runs show 17 hardware-scheduled nodes and 21 software-scheduled nodes. The latter adds IDs 22, 23, 36 and 24 in descriptor order. The port supports five. Publishing additional nodes requires the corresponding context, submission, fence, completion and reset paths.

[D/O] In the scheduler builder, 0x141943719 and 0x14194383e request 0x20800170 and 0x20800184 in sequence. The second request takes the 84 ID slots, excluding the count. The internal provider at 0x1404aa180 fills parallel property arrays at +0x150 and +0x2a0. The equivalent **user-mode** request on the tested 621.01 build returned 0x1b (insufficient permissions). It supplied no attribute evidence. Do not forward the kernel property request to the GSP. The specific upstream permission check remains unlocated.

[O] A direct paired run held the 2460 replies in host memory through a normal guest restart. 621.01 returned 13 engines against nine on 2460. Twelve slots differed, in addition to the count. The tool declined to compare the subsequent attributes because the selectors differed. A separate identical-input comparison found 0x1b on stock and 0x56 in the old CPU handler. The prior 58 control probes did not cover these commands.

[D/V] The former CPU enumeration used a fixed nine-entry array and accepted an eight-byte buffer. Compact KMT used a separate constant video-engine mask. In 2461, device initialization queries the negotiated R620 subdevice once at PASSIVE_LEVEL before publishing the adapter. The Windows kit dispmprt.h declares this IRQL for StartDevice and StopDevice. The 621.01 KMD and R620 firmware control descriptors agree on size 0x154. The port validates the returned size, count and IDs, retains the hardware order, and derives both mask words from it. The cache is cleared across device lifetimes. An unavailable inventory cannot return the previous list. The CPU-only model uses mask inversion solely in the test tool. See [paired comparison](../../tools/observe_private.md#compare-engine-discovery).

[VM] Signed 2461 SHA-256 `160c96aa8d0f8d6d81194c127ae5478b74c1cdcf7eda1bab29ddc84c6d9b49c7` passed all six gates with 114 workspace tests, seven PE checks and an 824-byte maximum stack frame. On the RTX 5090, the direct comparison with 621.01 found all 13 stock engines in order, with two extra public IDs, 15 and 16, inserted starting at slot four. The stock and custom low masks were 0x8008404430486202 and 0x800840443049e202, XOR 0x18000. With membership supplied from their respective compact KMT replies, the CPU order test agreed separately with each driver. Both returned the expected user-mode denial for the properties. This checks ordering and user-visible status only. No internal property payload was tested.

[VM] 2461 agreed with its CPU responder on six adapter queries, 58 other controls and 15 fields in the first Togges request. One separate 0x102 control run measured 4292 MHz at device startup and 4291 MHz in the CPU process. The comparison reports the difference. All 16 fresh buffers were zero. All 262,144 graphics and compute pixels and 4,096 direct/copy pixels matched. The port's firmware observer paired 73 exchanges with no cursor loss and checked 10 allocation roles. The NVIDIA firmware stream remains unobserved.

[D] 0x14028fed5 filters the ordinary enumeration path. GPU byte +0xa6e gates a rule for copy instances other than zero. 0x1403bd8e0 consults a hardware mask first. When unavailable, it checks selector zero at 0x1403d7b40 for a partner ID 1–8. A further fallback inspects the cached inventory. 0x1404a9bc0 implements the public 0x20800147 command, which also checks the class. The WDDM consumer at 0x14196ca50 selects GR partners from an already filtered list. Neither alias substitution nor the scheduler count removes IDs from this list.

### Copy-engine class synchronization

[VM] The paired 0x20800147 tests on 2461 and 621.01 returned identical partner lists for five copy engines. The partner hypothesis failed on both missing IDs. The count-only form of 0x20800124 on NVIDIA showed at least one class on each of the three visible copies and zero classes for the other two. This 16-byte request contains the ID, zero count and a null output pointer. See 0x1404a9710 and 0x140282480. There is no evidence for an engine-ID exception list.

[A/D] REA verified the 621.01 function boundaries. Instruction analysis shows how physical copy engines and the host class view become synchronized.

* 0x140504f20 clears a four-byte output. It visits up to 20 CE instances, calls the refresh callback at +0x270 for objects marked at +0x4c4 and propagates failures. A second pass gathers the +0x4c3 flags by instance. The call can change CE state.
* 0x14031bdb0 issues 0x20802a06 with the physical RM client and internal subdevice. For each existing instance the result sets the stub flag at +0x285. 0x140282350 removes all class entries keyed by 0x793ceb00 OR instance. 0x140281fd0 restores eligible missing class/key pairs when the bit clears. 0x14012b250 rebuilds the engine list. The local path at 0x14031bf00 reads the object flags directly. The kernel and firmware control descriptors at 0x140ebd180 and firmware offset 0xc9f008 both specify four bytes.
* 0x14031eff0 and 0x140320150 call slot +0x138 during initialization. 0x14031bb20 calls that slot before mapping work and again after a successful mapping update. The exact dynamic target on this adapter was not observed. No mapping changes are required by the synchronization routine.

[V] 2463 projects the class removal onto a fresh firmware inventory once at R620 startup. It uses the negotiated handles. No user-mode escape can invoke that internal refresh via the flat R620 forwarding path. Copy IDs 9–18, 52–61 and 64–83 map to instances by subtracting 9, 42 and 64 respectively. No per-ID policy is encoded. Both wire sizes are checked. A failed or malformed discovery cannot publish a partial or stale list. The adapter and GR partner selection use the same snapshot. Tests exercise reappearance, high aliases, malformed discovery and error status. This covers startup visibility. The full stock mutable class database and runtime remapping lifecycle are still outside this implementation.

[VM] Signed 2463 SHA-256 `fbaf4cd91c69d7274f11af79290b4f19fcccf04ada058e427d191dcc49a795f6` passed all six gates, 115 Rust tests and seven PE checks. The largest frame was 824 bytes. Comparing 621.01 and 2463 through a binary pipe across the guest restart found zero differences in the ordered 13-entry engine response and both compact mask words. The second control matched the user-mode denial. The test does not reveal the internal NVIDIA mask or grant property payload coverage.

[VM] All six adapter queries, 58 RM checks, 16 fresh-buffer tests, 262,144 rendered and compute pixels and 4,096 direct/copy pixels passed. CPU sampling differed by one MHz. The port observer paired 114 requests and replies with no cursor gaps and checked 22 allocation roles against the REA model. This is a bounded observation window, which can include other clients.

### Whole-buffer workload comparison

[A/D] The copy at 0x1419506ec uses the same adapter mask words as 0x141957ef8. The 0xcdf8 private response exposes them at +0x1d3 and +0x1db. At 0x1418b49e6 the start record's AdapterLuid at +0x14 is copied to adapter +0xcb98. 0x141957738 places it at +0xccac. The [full observer](../../tools/observe_private.md#compare-the-complete-first-request) checks the original input and response in RAM and discards the raw debugger stream. The status must match before payload comparison. Raw byte totals include dynamic fields and padding.

[D/V] The first complete Togges comparison on 621.01 found 4,706 different bytes in 418 ranges. The first difference at +0x48 was system memory. The stock vtable chain through 0x1419b1570 and 0x1419b1a40 uses DxgkCbGetDeviceInformation (interface +0x18). DXGK_DEVICE_INFO.SystemMemorySize at +0x28 goes to object +0x2c8, returned by 0x140ded800. At 0x14196963e the output is the low DWORD of whole MiB rounded up to a multiple of eight. The Windows kit layout verifies both offsets. The CPU tool uses GlobalMemoryStatusEx. After this change in 2462 the first difference was +0x4c, with 4,704 bytes in 417 ranges. 2462 passed offline validation and its changes were first installed with 2463.

[VM] On installed 2463 the unseeded Togges comparison found ten different bytes, eight in the engine mask and two in the LUID. Supplying the two independent calls as context eliminated both ranges. A fresh CPU speed measurement differed at +0x44 by one MHz. Supplying compact membership to the responder tests serialization but cannot detect a shared engine discovery error. The separate paired tests above cover that issue.

### Coherent aperture size

[A/D] 0x1419b53a0 clears policy bit 4 and sets bit 8 at 0x1419b577d. For the discrete two-segment profile without reservations or overrides, 0x1419b3620 and 0x1419b6780 derive two budgets of half raw physical memory, each at least 64 MiB and rounded down to 4 KiB. 0x1419b4750 accounts for reservations before 0x1419b6b20 merges the budgets into +0x660. 0x1419b3da0 emits one coherent descriptor. 0x1419b4642 aliases selector +0x5ac to +0x5a8. The full reply reads the same size in whole MiB at +0x4c and +0x50. +0x54 is separate and was zero. This computation never uses the rounded +0x48 field.

[D] 0x1419b5bd0 exports descriptor Size and CommitLimit from different internal words at +0x240 and +0x248 with 0x58 stride. 0x1419b6210 sets the latter, 0x1419b62d0 updates size and 0x1419b4f30 computes a separate aggregate budget. No call chain establishes that this budget is the per-segment limit. The x64 WDK D3DKMT_QUERYSTATISTICS is 808 bytes with LUID +4, result +24, segment aperture flag +64 and selector +800.

[VM] Windows reported 17,109,008,384 bytes of physical memory. On 621.01 both D3D12 workloads returned 16,316 MiB in both private fields. OS statistics returned three segments and two aperture limits, one equal to the calculated size and one all-ones value. The owner of the latter remains unresolved. 2464 uses the merged size for the existing two-segment R620 profile and keeps its finite CommitLimit equal to Size. The port has no extra reservation or optional aperture. No segment or scheduler node was added. Other policies require separate analysis.

### Installed build 2464

[VM] Signed SYS SHA-256 `f0d3175956f57b6a079e98766f5c6ed68732303c98aa88113abd620776f2d125` passed six validation gates, 116 workspace tests and seven PE checks. The maximum frame was 824 bytes. The offline observer passed three tests, the wire tool passed nine including the same observer tests, and the Python comparator passed its self-test.

The host retained bounded binary packets in memory during the normal guest reboot from 621.01 to 2464. The PCI bus, version, target device, display, binary hashes and guest health were checked. Matching payloads were discarded.

| Paired test | Result |
|---|---|
| 0x20800170, compact KMT mask | Same 13 IDs in order and both 64-bit words |
| 0x20800184 | Both denied access, no attributes tested |
| QueryStatistics | Same segment count and same multiset of two aperture limits |

Separate tests used each installed driver and the same Rust responder with enumerated LUID and compact membership. Each row compares every byte of the first real 0xcdf8 request's successful response. There is no persisted full response. CPU sampling can vary by one MHz between the kernel and user processes.

| Installed driver | D3D12 workload | Different bytes out of 52,728 | Ranges | First difference |
|---|---|---:|---:|---|
| 621.01 | Togges | 4,690 | 414 | +0x5a |
| 621.01 | Direct and copy queues | 4,691 | 415 | +0x44, then +0x5a |
| 2464 | Togges | 1 | 1 | +0x44, 4292 vs 4291 MHz |
| 2464 | Direct and copy queues | 0 | 0 | None |

Both NVIDIA runs matched the memory fields. NVIDIA exposed 17 scheduler nodes, the Rust implementation five. The normalized first-difference probe counted 4,603 changed bytes outside the per-engine areas, down from 4,607 with 2462. Normalized totals exclude separately compared regions. The 2464 integration probe matched all six adapter queries, the CPU control and 58 other controls. All 33,554,432 words in 16 fresh buffers were clean. Four graphics and compute cases matched 262,144 pixels in total. The separate direct/copy test matched 4,096 pixels. A concurrent port-only firmware window paired 114 requests and replies and checked 22 allocation roles with zero cursor loss. No new health alerts were detected. These diagnostics do not measure FPS or establish NVIDIA firmware traffic parity.

### One class inventory and two derived capability banks

[VM] The first mismatch after the aperture fix was +0x5a. The full 2464 response already contained all 140 class IDs in NVIDIA order. Compact KMT returned 17 and RM control 0x00800292 returned 21. Both shorter lists started with 0x80 instead of 0x0f. On the same 621.01 card the three lists agreed at every slot. Testing the full query in isolation had missed two stale producers and the features derived from membership.

[A/D] 0x140428e20 (0x00800201) and 0x140428da0 (0x00800292) use 0x140282480 with the all-engine selector 0xb33b1500. The V2 inline reply has a count followed by 200 slots in 0x324 bytes. Overflow returns 0x3a after 200 entries. Zero is a valid ID. Preserve unused caller slots. At 0x141969db9 WDDM uses the pointer form twice, first for count and then for IDs. It checks the 200-entry bound and caches the count at adapter +0x36a0 and IDs at +0x36a4. 0x14195716e and 0x141958103 expose those data at full +0xb998/+0xb99c and compact +0xe9/+0xed.

[D] 0x14196ccf0 selects the first supported class in each priority group. The primary table has 84 candidates in 13 groups. The secondary has eight in four groups. Table priority determines the winner even if enumeration order changes. A secondary winner sets its own bit and bit 31 of its bank. A primary winner ending in 0x97 gates the graphics properties path at 0x141956c8e. The serializer at 0x141950785 copies the two 128-bit banks from adapter +0x1a2c/+0x1a3c to response +0x58 through +0x77.

[VM] Build 2465 centralized the existing measured single-GB202 R620 profile in [classes.rs](../../src/nvidia/src/rmapi/classes.rs). This is a fixed inventory. It does not discover classes dynamically or establish support for other chips or partitions. On both NVIDIA workloads the new Rust responder eliminated all eleven byte mismatches in these banks. Togges differed by 4,680 bytes and the direct/copy test by 4,679. The next common difference was +0x7a. Build 2465 passed validation offline and was first installed as part of 2466.

### Defaults and the preliminary memory budget

[A/D] 0x14196a187 initializes adapter +0x31a8 to 0x20000. 0x14196b1bb through 0x14196b1e3 initialize +0x31c8 through +0x31d4 to 0x8000, 0x8000, 0x20000 and 0x20000. 0x141956266 passes adapter +0x19e8 and response +0x20 to the serializer. 0x14195058c through 0x1419505e3 populate the five corresponding DWORDs at +0x78, +0x94, +0x98, +0x9c and +0xa0. The graphics flag at +0xa4 has a separate source.

[D/V] 0x14195701b and 0x14195704b use slot +0xf0, resolved to 0x14009f3f0. Both read the preliminary budget at segment state +0x640. The first writes a 64-bit byte count at +0xb978 and the second its low 32 bits at +0xbccc. On the measured profile, with no reservations, floor half the raw RAM, clamp to at least 64 MiB and round down to a 4 KiB boundary. For 17,109,008,384 bytes this gives 8,554,504,192 bytes. The +0x4c and +0x50 MiB fields use the merged +0x660 size. Build 2466 replaced the previous fixed 16 GiB value and derives both representations from one calculation.

### Installed build 2466

[VM] Signed SYS SHA-256 `736bbe76f18a0588b1e655d73171c1af4b57664679a841d1954946b7639fca93`. All six validation gates passed, including 120 workspace tests and seven PE tests. The largest stack frame was 824 bytes. The host held one engine packet and one aperture packet in memory over the guest driver switch. Paired checks and model checks cover different questions.

| Comparison | Result on the RTX 5090 |
|---|---|
| 621.01 and 2466 installed in turn | Same 13 engine IDs in order, both mask words, three segments and both aperture limits |
| 0x20800184 | Same access denial, no property payload checked |
| Full KMT, compact KMT and RM V2 within each installation | All three ordered lists agree on 140 IDs on both drivers |
| Five initialization words and preliminary budget on both installations | All match their independently derived values |
| Installed 2466 against its Rust model | Six adapter queries, CPU control and 58 other RM controls agree |

The first private adapter request of each workload was compared in memory with the Rust core using independent enumeration and compact mask queries as context. Every byte counts, including padding, per-engine regions and dynamic fields. The difference count measures one response per run.

| Installed driver | Workload | Different bytes out of 52,728 | Ranges | First difference |
|---|---|---:|---:|---|
| 621.01 | Togges | 4,668 | 402 | +0x44, then +0xa8 |
| 621.01 | Direct and copy queues | 4,668 | 402 | +0x44, then +0xa8 |
| 2466 | Togges | 0 | 0 | None |
| 2466 | Direct and copy queues | 0 | 0 | None |

The five defaults and two views of the budget removed twelve differing bytes in both stock runs. CPU speed at +0x44 was 4,292 versus 4,291 MHz. NVIDIA exposed 17 scheduler nodes at +0x77ff and the port supports five. The separate normalized query counted 4,580 different bytes outside the engine areas. Its first difference was +0xa8.

All 33,554,432 words in 16 fresh buffers were clean, with zero write/read mismatches. The four graphics and compute tests matched 262,144 pixels in total. The separate direct/copy workload matched 4,096 pixels. A port-only firmware observation paired 113 of 113 exchanges, checked 22 allocation roles and saw zero cursor loss. No new driver or watchdog alerts were detected. There is no corresponding NVIDIA firmware stream in these measurements.

### Clock sources and write order

[A/D] The first non-CPU difference at +0xa8 is part of twelve DWORDs. The earlier cache copy alone cannot explain their values. At 0x1419696b1 the initialization path calls 0x14194e550 with selector 2 and caches six words at +0x31e0 through +0x31f4. The serializer at 0x141950604 seeds four response fields at +0xa8, +0xac, +0xb4 and +0xb8. At 0x1419565ca a conditional path can copy 0x48 bytes at adapter +0x210e8. The normal branch at 0x141956647 calls the resolver again with selector 2. On success 0x141956654 through 0x1419566c5 overwrite all twelve fields.

[D] The resolver returns three 0x18-byte records for logical domains 1, 4 and 8. For each row, the output is three consecutive DWORDs, one per domain. The guard on the adapter cache includes the response +0x14 value after the initial clear. Whether this branch is taken in the measured workload remains unproven.

| Output row | Offset within each record | Source |
|---|---:|---|
| +0xa8 | +4 | Current values, shared snapshot or a direct query |
| +0xb4 | +8 | First selector of 0x2080a028 |
| +0xc0 | +0xc | Second selector of 0x2080a028 |
| +0xcc | +0x14 | 0x2080a026 or first-selector fallback |

[D] 0x20809009, 0x20809064 and 0x20809001 provide logical support, mapping and physical support. The direct path selects 0x20801037 or 0x20809004 using adapter +0x3b6c bit 3. A failed PMUMON call does not imply a retry with the alternate control. A complete shared sample can already be scaled. The direct path uses a widened product and integer division by 100. 0x2080a0a7 selects the two performance records. 0x2080a06e caps memory values before scaling. Several internal failure paths still reach a zero resolver status at 0x14194faf4. Successful KMT status alone cannot establish freshness or even the presence of a clock sample.

[V] Build 2466 uses three fixed current values in the GB202 private response and leaves the other nine words zero. The observer now reports differences for every word in this family. No clock policy or hardware programming was changed. A live implementation still needs verified cache ownership, synchronization, sample age and failure handling. The clock values alone do not explain the FPS deficit.

### Direct comparison of installed drivers

[VM] The [paired NVDX test](../../tools/observe_private.md#compare-the-same-full-nvdx-query-across-boots) issues the fixed 0x180a2c3a1 form with +0x14 clear on each driver. It checks the entire output without using the CPU serializer. A host process held the first successful reply in memory over a normal guest reboot. Only differing offsets, changed approved fields and counts were saved. This test uses a fixed input and each installation's actual OS context. Separate workloads exercise the application's request.

In the first comparison, 2466 was the reference. The NVIDIA response differed by 4,673 bytes in 403 ranges. All twelve clock words differed. NVIDIA reported 285,000 kHz for graphics and 810,000 kHz for memory during this query. A separate NVIDIA Togges launch reported 2,452,000 kHz for graphics, while the direct/copy workload reported 2,422,000 kHz. Both workload runs differed from the Rust model in eleven clock words. The graphics field in the model and the installed port was fixed at 2,407,000 kHz.

The Togges run in this second series differed at 4,668 bytes in 401 ranges. The direct/copy run differed at 4,667 bytes in 401 ranges. The only additional offsets in the first direct driver comparison were in the current clock fields and Windows adapter ID. Agreement on differing offsets is weaker than agreement on field values.

[A/D] Separate invocations of the same probe on NVIDIA changed two bytes at +0x7c6f and +0x7c70. At 0x141957b14 the driver passes the record beginning at +0x7c6f to 0x141975bc0. When both context pointers are present, 0x141975c4e calls PsGetCurrentProcessId through import slot 0x140e5d1f0. The store at 0x141975c54 writes the low DWORD. 0x141979c30 checks for a matching process record and uses the PID 4 record if the exact key is absent. This lookup leaves the original PID intact. A missing record or an empty exact record can leave the count at +4 zero. Replacing this behavior with a constant or deleting the differing bytes would lose information.

[VM] With NVIDIA as reference and 2466 as the reader, the direct comparison produced the same 4,673 differing offsets in 403 ranges. Each process independently checked its local PID and enumerated LUID. Two separate NVIDIA probes matched both identities even though two raw bytes of the PID changed. Both installations matched their respective adapter LUIDs. Only NVIDIA matched the calling PID. The second sample also changed the reported NVIDIA graphics clock to 195,000 kHz, while the port continued to report 2,407,000 kHz.

### Process record initialization and ownership

[A/D] The adapter initialization at 0x1418a9709 invokes 0x141979420 with adapter +0x5270. It creates or reuses the context at +0x930. At 0x141979720 the code sets up its +0x2f98 table object if absent. 0x141979be0 calls 0x1400bcc00, which starts the count at zero and clears four pointers. The 41 metadata positions do not create process registrations. The inner object can be absent after allocation failure or teardown at 0x141979b70. The record writer is conditional on both objects. A normal empty table still has a caller PID.

[D] The full response is cleared before the process lookup. The record at +0x7c6f contains a DWORD PID, a DWORD count and four 0x34-byte slots. If registered, up to four qualifying records can be selected from 41 source slots. The DWORD at +0x7d47 is a separate policy result. The other route at 0x1419784b0 takes an independent input and can substitute a caller ID. Full-query initialization does not establish those control semantics.

[V] The 10.0.28000.0 WDK declares DXGKDDI_QUERYADAPTERINFO at PASSIVE_LEVEL and PsGetCurrentProcessId as returning HANDLE. Build 2467 takes the low 32 bits per successful full query for the started R620 GB202 adapter. It models the initialized, empty table. The port has no registration producer. It leaves the separate policy word alone. The tests cover two PIDs with the same low 16 bits, the system PID, boundary bytes, reused buffers, an absent identity and unrelated layouts. No PID is stored on the adapter.

The workload observer takes the caller ID from the debugger at entry. The Python controller supplies its own ID through the responder's input pipe. Neither obtains the expected ID from the KMT response. Both discard the value after processing and omit it from the report. This distinguishes a per-caller field from a constant or a copied reference.

### Installed build 2467

[V] Signed SYS SHA-256 `ebfc3b84573c348a78c5c23ec8abad8c1c1afc973f81aad518d46ccce6bdb085`. All six gates passed, including 121 workspace tests and seven PE checks. The largest frame was 824 bytes. The wire tool passed 13 tests including all four observer tests. The Python controller passed its self-test.

[VM] On NVIDIA, both live workloads agreed with the 2467 responder over the entire 0xd8-byte process region. Relative to the previous observer, both lost the two PID differences. In Togges, the CPU speed and memory clock fields changed by one and three bytes respectively. The direct/copy test had no new differences. Raw totals include every changed byte. The normalized standalone query counted 4,578 differing offsets outside the engine regions.

[VM] 621.01 and 2467 were each queried twice in separate processes. A bounded pipe carried one reference reply and two local identity checks over a normal guest reboot. Raw differences between installations remained at 4,673 bytes in 403 ranges. All twelve clock words differed in the direct test. The adapter and caller checks now both agree. Two separate port processes differed only in two PID bytes. Two NVIDIA processes differed in two PID bytes and nine current-clock bytes. The enabled test in each process compared the whole DWORD against its own PID. No output contains the PID or LUID.

| Fixed NVDX input | Different bytes | Ranges | Caller relationship | Adapter relationship |
|---|---:|---:|---|---|
| 621.01 vs 621.01 | 11 | 4 | Agrees | Agrees |
| 2467 vs 2467 | 2 | 1 | Agrees | Agrees |
| 2467 vs 621.01 | 4,673 | 403 | Agrees | Agrees |

In the same paired run the two drivers again agreed on both engine mask words, the 13 ordered IDs, segment count and both aperture limits. Both denied the property request. No property data was compared. Differences between the direct test's offset set and either NVIDIA workload's offset set were confined to the CPU speed, current clocks, PID and adapter LUID.

| Installed driver vs Rust responder | First application request | Different bytes out of 52,728 | Ranges | Clock words differing |
|---|---|---:|---:|---:|
| 621.01 | Togges | 4,670 | 402 | 12 |
| 621.01 | Direct and copy queues | 4,665 | 400 | 11 |
| 2467 | Togges | 0 | 0 | 0 |
| 2467 | Direct and copy queues | 1 | 1 | 0 |

The single byte on 2467 was CPU speed at +0x44, 4,292 versus 4,291 MHz. The following independent 2467 tests passed. All three class lists agreed on 140 entries. The five defaults and preliminary memory budget agreed with the separate calculation. Six adapter queries, the CPU control and 58 other RM controls agreed with the model. All 33,554,432 words across sixteen fresh buffers were zero and all subsequent writes matched. Four graphics and compute tests matched 262,144 pixels. The direct/copy test matched 4,096 pixels. A concurrent 2467 firmware window paired all 73 requests and responses, checked ten allocation roles and lost no cursor positions. No new kernel alerts or watchdog dumps were detected.

The matched model tests cover the port's integration. The installed comparisons still show fixed clocks, different scheduler counts and many unclassified offsets. These tests provide no new FPS data, stock firmware capture, or full-game replay.
