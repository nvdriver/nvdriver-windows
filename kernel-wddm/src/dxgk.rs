//! WDDM display miniport DDI (`displib!DxgkInitialize` + `DRIVER_INITIALIZATION_DATA` + `DxgkDdi*`).
//!
//! Registration uses WDDM 2.6. The allocation includes later slots so its layout
//! can be checked against the full WDK 10.0.28000.0 table as well.

#[path = "cpu_sample.rs"]
mod cpu_sample;

use crate::admin::{
    clear_active_adapter_ctx, destroy_admin_device, ensure_admin_device_created,
    hook_major_functions, set_active_adapter_ctx,
};
use core::sync::atomic::{AtomicU32, Ordering};

static LIVE_ADAPTER_COUNT: AtomicU32 = AtomicU32::new(0);

pub(crate) struct GspLockGuard<'a> {
    lock: &'a AtomicU32,
}
impl<'a> GspLockGuard<'a> {
    fn try_acquire(lock: &'a AtomicU32) -> Option<Self> {
        lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self { lock })
    }

    #[inline(never)]
    pub(crate) fn acquire(lock: &'a AtomicU32) -> Self {
        while lock
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // IRQL-safe spin (called at both PASSIVE_LEVEL and DISPATCH_LEVEL):
            // never call KeDelayExecutionThread while state_lock may be held at DISPATCH_LEVEL.
            unsafe { crate::nt::KeStallExecutionProcessor(5) };
            core::hint::spin_loop();
        }
        Self { lock }
    }
}
impl Drop for GspLockGuard<'_> {
    fn drop(&mut self) {
        self.lock.store(0, Ordering::Release);
    }
}
use crate::gsp_session::GspRuntimeSession;
use crate::hw_exec::HwExecManager;
use crate::klog;
use crate::nt::{
    CmResourceList, DbgPrintEx, DeviceObject, DriverObject, ExAllocatePool2, ExFreePoolWithTag,
    FileObject, Handle, IoBuildDeviceIoControlRequest, IoGetDeviceObjectPointer, IoStatusBlock,
    IofCallDriver, KEvent, KeDelayExecutionThread, KeInitializeEvent, KeQueryUnbiasedInterruptTime,
    KeWaitForSingleObject, MmGetPhysicalAddress, NtStatusRaw, ObReferenceObjectByHandle,
    ObfDereferenceObject, PsCreateSystemThread, PsTerminateSystemThread, Pvoid,
    RtlInitUnicodeString, UnicodeString, ZwClose, DPFLTR_ERROR_LEVEL, DPFLTR_IHVVIDEO_ID,
    NVWIN_POOL_TAG, POOL_FLAG_NON_PAGED,
};
use crate::pci::{
    extract_all_bars_from_cm_resource_list, read_pci_cfg_snapshot, try_function_level_reset,
    write_pci_command, MappedBar0, PciCfgSnapshot,
};
use crate::sync::SpinLock;
use core::ffi::c_void;
use core::mem::{offset_of, size_of};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_abi::wddm::{
    is_supported_dxgk_interface_version, QueryAdapterInfoType,
    DRIVER_INITIALIZATION_DATA_SIZE_WDDM3_3, DXGKDDI_INTERFACE_VERSION_WDDM2_0,
    IOCTL_DXGK_INITIALIZE_V1, IOCTL_DXGK_INITIALIZE_V2, UMDRIVERPRIVATE_COMPACT_SIZE,
    UMDRIVERPRIVATE_SIZE_582, UMDRIVERPRIVATE_SIZE_621,
};
use nv_win_abi::NtStatus;
use nv_win_core::gpu::chip_arch::ArchFamily;
use nv_win_core::gpu::chip_arch::NV_PMC_BOOT_0;
use nv_win_core::gpu::display::{DisplayEngine, DisplayMode};
use nv_win_core::gpu::pci_cfg;
use nv_win_core::gpu::GpuAdapter;
use nv_win_core::gpu::MmioAccess;
use nv_win_core::gpu::ProbedIdentity;
use nv_win_core::mmu::{
    encode_dual_pde0_v3, encode_pde_v3, encode_pte_v3_with_kind, Aperture, Protection, Pte,
    V3_PDE_INVALID,
};
use nv_win_core::paging;
use nv_win_core::rmapi::{
    dispatch_escape, fill_driver_caps_baseline, fill_gpu_mmu_caps, fill_node_metadata,
    fill_page_table_level_desc, fill_query_segment4_header, fill_segment_descriptor4,
    fill_umdriver_private_with_inventory, RmServer,
};
use nv_win_core::wddm_state::{gp_lane, reserve_gp_sequence, GpContext, GP_CHANNELS, GP_LANES};
use nv_win_core::wddm_state::{preempt_ready, scheduler_node, WddmAllocationDesc, WddmState};

/// Kernel `dxgkrnl!DxgkInitialize` entry function returned by `\Device\DxgKrnl`
/// internal IOCTL `0x00230047` (or fallback `0x0023003F`).
type DxgkInitializeFn = unsafe extern "system" fn(
    *mut DriverObject,
    *const UnicodeString,
    *mut DriverInitializationData,
) -> NtStatusRaw;

/// WDK `DXGK_DEVICE_INFO` (`0x50` B) returned by `DxgkCbGetDeviceInformation` (`DXGKRNL_INTERFACE+0x18`).
#[repr(C)]
pub struct DxgkDeviceInfo {
    pub miniport_device_context: Pvoid,
    pub physical_device_object: *mut DeviceObject,
    pub device_registry_path: UnicodeString,
    pub translated_resource_list: *const CmResourceList,
    pub system_memory_size: u64,
    pub highest_physical_address: u64,
    pub agp_aperture_base: u64,
    pub agp_aperture_size: usize,
    pub docking_state: u32,
    pub _pad: u32,
}

/// Exact x64 WDK `DXGKARGCB_NOTIFY_INTERRUPT_DATA` (`d3dkmddi.h:1009`) for `DxgkCbNotifyInterrupt`.
/// Union arm starts at `+0x08` (8-byte aligned): `DmaCompleted` puts `SubmissionFenceId` at `+0x08`,
/// `NodeOrdinal` at `+0x0c`, and `EngineOrdinal` at `+0x10`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxgkArgCbNotifyInterruptData {
    /// `DXGK_INTERRUPT_TYPE`: 1 = `DMA_COMPLETED`, 11 = `MONITORED_FENCE_SIGNALED`.
    pub interrupt_type: u32,
    pub _pad0: u32,
    pub submission_fence_id: u32,
    pub node_ordinal: u32,
    pub engine_ordinal: u32,
    pub _pad1: u32,
    // The largest union arm occupies 64 bytes. VidSch can copy the
    // entire notification, including Flags at +0x48 and the final padding.
    pub payload_tail: [u64; 6],
    pub flags: u32,
    pub _pad2: u32,
}

const _: () = {
    assert!(size_of::<DxgkArgCbNotifyInterruptData>() == 0x50);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, _pad1) == 0x14);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, flags) == 0x48);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, interrupt_type) == 0x00);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, submission_fence_id) == 0x08);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, node_ordinal) == 0x0c);
    assert!(offset_of!(DxgkArgCbNotifyInterruptData, engine_ordinal) == 0x10);
};

/// Exact x64 WDDM `DXGKRNL_INTERFACE` (`dispmprt.h`) passed as arg 3 to `DxgkDdiStartDevice`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxgkInterface {
    pub size: u32,
    pub version: u32,
    pub device_handle: Handle,
    /// `+0x10`: `DxgkCbEvalAcpiMethod`
    pub dxgk_cb_eval_acpi_method: Pvoid,
    /// `+0x18`: `DxgkCbGetDeviceInformation`
    pub dxgk_cb_get_device_information:
        Option<unsafe extern "system" fn(Handle, *mut DxgkDeviceInfo) -> NtStatusRaw>,
    /// `+0x20`: `DxgkCbIndicateChildStatus`
    pub dxgk_cb_indicate_child_status: Pvoid,
    /// `+0x28`: `DxgkCbMapMemory`
    pub dxgk_cb_map_memory: Pvoid,
    /// `+0x30`: `DxgkCbQueueDpc`
    pub dxgk_cb_queue_dpc: Option<unsafe extern "system" fn(Handle) -> u8>,
    /// `+0x38`: `DxgkCbQueryServices`
    pub dxgk_cb_query_services: Pvoid,
    /// `+0x40`: `DxgkCbReadDeviceSpace`
    pub dxgk_cb_read_device_space: Pvoid,
    /// `+0x48`: `DxgkCbSynchronizeExecution`
    pub dxgk_cb_synchronize_execution: Option<
        unsafe extern "system" fn(
            Handle,
            unsafe extern "system" fn(Pvoid) -> u8,
            Pvoid,
            u32,
            *mut u8,
        ) -> NtStatusRaw,
    >,
    /// `+0x50`: `DxgkCbUnmapMemory`
    pub dxgk_cb_unmap_memory: Pvoid,
    /// `+0x58`: `DxgkCbWriteDeviceSpace`
    pub dxgk_cb_write_device_space: Pvoid,
    /// `+0x60`: `DxgkCbIsDevicePresent`
    pub dxgk_cb_is_device_present: Pvoid,
    /// `+0x68..+0x78`: `GetHandleData`, `GetHandleParent`, `EnumHandleChildren`
    pub _reserved_68_80: [Pvoid; 3],
    /// `+0x80`: `DxgkCbNotifyInterrupt`
    pub dxgk_cb_notify_interrupt:
        Option<unsafe extern "system" fn(Handle, *mut DxgkArgCbNotifyInterruptData)>,
    /// `+0x88`: `DxgkCbNotifyDpc`
    pub dxgk_cb_notify_dpc: Option<unsafe extern "system" fn(Handle)>,
    /// `+0x90`: `DxgkCbQueryVidPnInterface`
    pub dxgk_cb_query_vid_pn_interface: Pvoid,
    /// `+0x98`: `DxgkCbQueryMonitorInterface`
    pub dxgk_cb_query_monitor_interface: Pvoid,
}

const _: () = {
    assert!(offset_of!(DxgkInterface, device_handle) == 0x08);
    assert!(offset_of!(DxgkInterface, dxgk_cb_get_device_information) == 0x18);
    assert!(offset_of!(DxgkInterface, dxgk_cb_queue_dpc) == 0x30);
    assert!(offset_of!(DxgkInterface, dxgk_cb_synchronize_execution) == 0x48);
    assert!(offset_of!(DxgkInterface, dxgk_cb_notify_interrupt) == 0x80);
    assert!(offset_of!(DxgkInterface, dxgk_cb_notify_dpc) == 0x88);
    assert!(offset_of!(DxgkInterface, dxgk_cb_query_vid_pn_interface) == 0x90);
};

impl DxgkInterface {
    pub const fn empty() -> Self {
        Self {
            size: 0,
            version: 0,
            device_handle: core::ptr::null_mut(),
            dxgk_cb_eval_acpi_method: core::ptr::null_mut(),
            dxgk_cb_get_device_information: None,
            dxgk_cb_indicate_child_status: core::ptr::null_mut(),
            dxgk_cb_map_memory: core::ptr::null_mut(),
            dxgk_cb_queue_dpc: None,
            dxgk_cb_query_services: core::ptr::null_mut(),
            dxgk_cb_read_device_space: core::ptr::null_mut(),
            dxgk_cb_synchronize_execution: None,
            dxgk_cb_unmap_memory: core::ptr::null_mut(),
            dxgk_cb_write_device_space: core::ptr::null_mut(),
            dxgk_cb_is_device_present: core::ptr::null_mut(),
            _reserved_68_80: [core::ptr::null_mut(); 3],
            dxgk_cb_notify_interrupt: None,
            dxgk_cb_notify_dpc: None,
            dxgk_cb_query_vid_pn_interface: core::ptr::null_mut(),
            dxgk_cb_query_monitor_interface: core::ptr::null_mut(),
        }
    }
}

/// Work transferred from SubmitCommandVirtual to the completion poller.
/// Both run at PASSIVE_LEVEL. The poller serializes virtual packet production.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct PendingD3dSub {
    pub sequence: u32,
    pub lane: u8,
    pub indexed: bool,
    pub ch: u32,
    pub node_ord: u32,
    pub eng_ord: u32,
    pub fence_id: u32,
    pub gp_va: u64,
    pub gp_count: u32,
    pub sub_n: u8,
    pub pre_n: u16,
    pub _pad: u16,
    pub sub_counts: [u32; GP_CHANNELS],
    pub sub_offsets: [u32; GP_CHANNELS],
    pub pre_gp: [u64; paging::DESCRIPTORS],
}

impl PendingD3dSub {
    pub const fn zeroed() -> Self {
        Self {
            sequence: 0,
            lane: 0,
            indexed: false,
            ch: 0,
            node_ord: 0,
            eng_ord: 0,
            fence_id: 0,
            gp_va: 0,
            gp_count: 0,
            sub_n: 0,
            pre_n: 0,
            _pad: 0,
            sub_counts: [0; GP_CHANNELS],
            sub_offsets: [0; GP_CHANNELS],
            pre_gp: [0; paging::DESCRIPTORS],
        }
    }
}

/// Per-adapter kernel context allocated in NonPagedPool during `DxgkDdiAddDevice`.
#[repr(C)]
pub struct WddmAdapterContext {
    pub physical_device_object: *mut DeviceObject,
    pub dxgk_interface: DxgkInterface,
    pub state_lock: SpinLock,
    pub bar0_map: MappedBar0,
    pub adapter_luid: u64,
    pub bar1_pa: u64,
    pub bar1_size: u64,
    // Reserved under state_lock across physical and virtual submission.
    gp_sequences: [u32; GP_LANES],
    // Nonpaged. Its all-zero representation denotes no outstanding builds.
    paging_batches: paging::Batches<256>,
    pub d3d_q: [PendingD3dSub; 256],
    pub d3d_q_head: AtomicU32,
    pub d3d_q_tail: AtomicU32,
    pub gsp_session: *mut GspRuntimeSession,
    pub hw_exec: *mut HwExecManager,
    pub poller_thread: Pvoid,
    pub poller_stop: AtomicU32,
    pub gsp_lock: AtomicU32,
    pub last_completed_fence: [AtomicU32; 8],
    pub adapter: GpuAdapter,
    pub rm_server: RmServer,
    pub wddm_state: WddmState,
    pub display: DisplayEngine,
}

/// NonPagedPool wrapper handed back to `dxgkrnl` as `hDevice` from `DxgkDdiCreateDevice`.
#[repr(C)]
struct WddmDeviceWrapper {
    adapter: *mut WddmAdapterContext,
    handle: u32,
}

/// NonPagedPool wrapper handed back to `dxgkrnl` as `hContext` from `DxgkDdiCreateContext`.
#[repr(C)]
struct WddmContextWrapper {
    adapter: *mut WddmAdapterContext,
    handle: u32,
    node_ordinal: u32,
    physical_adapter: u32,
}

/// NonPagedPool wrapper handed back to `dxgkrnl` as `hKmdProcess` from `DxgkDdiCreateProcess`.
#[repr(C)]
struct WddmProcessWrapper {
    adapter: *mut WddmAdapterContext,
    handle: u32,
}

/// NonPagedPool wrapper handed back to `dxgkrnl` as `hAllocation` from `DxgkDdiCreateAllocation`.
#[repr(C)]
struct WddmAllocationWrapper {
    adapter: *mut WddmAdapterContext,
    handle: u32,
    width: u32,
    size: u64,
    height: u32,
    format: u32,
    pitch: u32,
    _pad: u32,
}

/// NonPagedPool wrapper handed back to `dxgkrnl` as `hHwQueue` from `DxgkDdiCreateHwQueue`.
#[repr(C)]
struct WddmHwQueueWrapper {
    adapter: *mut WddmAdapterContext,
    handle: u32,
}

/// Subset of WDDM `DXGK_START_INFO` handed to `DxgkDdiStartDevice`.
#[repr(C)]
pub struct DxgkStartInfo {
    pub required_dma_queue_entry: u32,
    pub adapter_guid: [u8; 16],
    pub adapter_luid_low: u32,
    pub adapter_luid_high: i32,
}

/// Exact WDDM `DXGKARG_ESCAPE` layout verified against `nvlddmkm.sys` (`0x140e4d14d..0x140e4d170`).
#[repr(C)]
pub struct DxgkArgEscape {
    pub h_device: Pvoid,
    pub flags: u32,
    pub _pad0: u32,
    pub private_driver_data: Pvoid,
    pub private_driver_data_size: u32,
    pub _pad1: u32,
    pub h_context: Pvoid,
    pub h_kmd_process_handle: Pvoid,
}

/// Exact WDDM `DXGKARG_QUERYADAPTERINFO` layout verified against `nvlddmkm.sys` (`0x141890de8..0x141890f85`).
#[repr(C)]
pub struct DxgkArgQueryAdapterInfo {
    pub r#type: u32,
    pub _pad0: u32,
    pub input_data: Pvoid,
    pub input_data_size: u32,
    pub _pad1: u32,
    pub output_data: Pvoid,
    pub output_data_size: u32,
    pub flags: u32,
    pub h_kmd_process_handle: Pvoid,
}

/// WDDM `DXGKARG_CREATEDEVICE` (`+0x00`: `hDevice` in/out, `+0x08`: `Flags`).
#[repr(C)]
pub struct DxgkArgCreateDevice {
    pub h_device: Pvoid,
    pub flags: u32,
    pub _pad: u32,
    pub pasid: u32,
    pub _pad1: u32,
    pub h_kmd_process: Pvoid,
}
const _: () = {
    assert!(offset_of!(DxgkArgCreateDevice, h_kmd_process) == 0x18);
    assert!(size_of::<DxgkArgCreateDevice>() == 0x20);
};

/// Exact WDK `DXGK_CONTEXTINFO` (`0x20` B, 4-byte aligned, starts at `+0x24` inside `DXGKARG_CREATECONTEXT`).
#[repr(C)]
pub struct DxgkContextInfo {
    pub dma_buffer_size: u32,
    pub dma_buffer_segment_set: u32,
    pub dma_buffer_private_data_size: u32,
    pub allocation_list_size: u32,
    pub patch_location_list_size: u32,
    pub reserved: u32,
    pub caps: u32,
    pub paging_companion_node_id: u32,
}

/// Exact WDK `DXGKARG_CREATECONTEXT` (`+0x00`: `hContext` in/out, `+0x08`: `NodeOrdinal`,
/// `+0x0c`: `EngineAffinity`, `+0x10`: `Flags`, `+0x18`: `pPrivateDriverData`,
/// `+0x20`: `PrivateDriverDataSize`, `+0x24`: `ContextInfo`).
#[repr(C)]
pub struct DxgkArgCreateContext {
    pub h_context: Pvoid,
    pub node_ordinal: u32,
    pub engine_affinity: u32,
    pub flags: u32,
    pub _pad: u32,
    pub private_driver_data: Pvoid,
    pub private_driver_data_size: u32,
    pub context_info: DxgkContextInfo,
    pub _pad_tail: u32,
}

const _: () = {
    assert!(core::mem::offset_of!(DxgkArgCreateContext, private_driver_data) == 0x18);
    assert!(core::mem::offset_of!(DxgkArgCreateContext, private_driver_data_size) == 0x20);
    assert!(core::mem::offset_of!(DxgkArgCreateContext, context_info) == 0x24);
    assert!(size_of::<DxgkContextInfo>() == 0x20);
    assert!(size_of::<DxgkArgCreateContext>() == 0x48);
};

/// Exact x64 WDK `DXGKARG_SUBMITCOMMAND` (`d3dkmddi.h`, `0x60` B).
#[repr(C)]
pub struct DxgkArgSubmitCommand {
    pub h_context: Pvoid,
    pub dma_buffer_segment_id: u32,
    pub _pad0: u32,
    pub dma_buffer_physical_address: u64,
    pub dma_buffer_size: u32,
    pub dma_buffer_submission_start_offset: u32,
    pub dma_buffer_submission_end_offset: u32,
    pub _pad1: u32,
    pub dma_buffer_private_data: Pvoid,
    pub dma_buffer_private_data_size: u32,
    pub dma_buffer_private_data_start_offset: u32,
    pub dma_buffer_private_data_end_offset: u32,
    pub submission_fence_id: u32,
    pub vid_pn_source_id: u32,
    pub flip_interval: u32,
    pub flags: u32,
    pub engine_ordinal: u32,
    pub dma_buffer_virtual_address: u64,
    pub node_ordinal: u32,
    pub _pad2: u32,
}

const _: () = {
    assert!(offset_of!(DxgkArgSubmitCommand, dma_buffer_physical_address) == 0x10);
    assert!(offset_of!(DxgkArgSubmitCommand, dma_buffer_size) == 0x18);
    assert!(offset_of!(DxgkArgSubmitCommand, submission_fence_id) == 0x3c);
    assert!(offset_of!(DxgkArgSubmitCommand, engine_ordinal) == 0x4c);
    assert!(offset_of!(DxgkArgSubmitCommand, dma_buffer_virtual_address) == 0x50);
    assert!(offset_of!(DxgkArgSubmitCommand, node_ordinal) == 0x58);
};

/// Exact x64 WDK `DXGKARG_SUBMITCOMMANDVIRTUAL` (`d3dkmddi.h:5344`, `0x40` B).
#[repr(C)]
pub struct DxgkArgSubmitCommandVirtual {
    pub h_context: Pvoid,
    pub dma_buffer_virtual_address: u64,
    pub dma_buffer_size: u32,
    pub _pad0: u32,
    pub dma_buffer_private_data: Pvoid,
    pub dma_buffer_private_data_size: u32,
    pub dma_buffer_umd_private_data_size: u32,
    pub submission_fence_id: u32,
    pub vid_pn_source_id: u32,
    pub flip_interval: u32,
    pub flags: u32,
    pub engine_ordinal: u32,
    pub node_ordinal: u32,
}

const _: () = {
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, dma_buffer_private_data) == 0x18);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, dma_buffer_private_data_size) == 0x20);
    assert!(
        offset_of!(
            DxgkArgSubmitCommandVirtual,
            dma_buffer_umd_private_data_size
        ) == 0x24
    );
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, submission_fence_id) == 0x28);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, flags) == 0x34);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, engine_ordinal) == 0x38);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, node_ordinal) == 0x3c);
    assert!(size_of::<DxgkArgSubmitCommandVirtual>() == 0x40);
};

/// WDDM `DXGKARG_PREEMPTCOMMAND` subset (`+0x00`: `PreemptionFenceId`, `+0x04`: `NodeOrdinal`).
#[repr(C)]
pub struct DxgkArgPreemptCommand {
    pub preemption_fence_id: u32,
    pub node_ordinal: u32,
    pub engine_ordinal: u32,
    pub flags: u32,
}

/// WDDM `DXGK_CHILD_STATUS` subset (`+0x00`: `Type`, `+0x04`: `ChildUid`, `+0x08`: `HotPlug.Connected`).
#[repr(C)]
pub struct DxgkChildStatus {
    pub r#type: u32,
    pub child_uid: u32,
    pub value: u8,
    pub _pad: [u8; 7],
}

/// WDDM `DXGK_DEVICE_DESCRIPTOR` (`+0x00`: `DescriptorOffset`, `+0x04`: `DescriptorLength`, `+0x08`: `DescriptorBuffer`).
#[repr(C)]
pub struct DxgkDeviceDescriptor {
    pub descriptor_offset: u32,
    pub descriptor_length: u32,
    pub descriptor_buffer: Pvoid,
}

/// WDDM `DXGKARG_ISSUPPORTEDVIDPN` (`+0x00`: `hDesiredVidPn`, `+0x08`: `IsVidPnSupported`).
#[repr(C)]
pub struct DxgkArgIsSupportedVidPn {
    pub h_desired_vid_pn: Pvoid,
    pub is_vid_pn_supported: u8,
    pub _pad: [u8; 7],
}

/// WDDM `DXGKARG_SETVIDPNSOURCEADDRESS` (`+0x00`: `VidPnSourceId`, `+0x04`: `PrimarySegment`, `+0x08`: `PrimaryAddress`).
#[repr(C)]
pub struct DxgkArgSetVidPnSourceAddress {
    pub vid_pn_source_id: u32,
    pub primary_segment: u32,
    pub primary_address: u64,
    pub h_allocation: Pvoid,
    pub context_count: u32,
    pub _pad: u32,
}

/// WDDM `DXGKARG_SETVIDPNSOURCEVISIBILITY` (`+0x00`: `VidPnSourceId`, `+0x04`: `Visible`).
#[repr(C)]
pub struct DxgkArgSetVidPnSourceVisibility {
    pub vid_pn_source_id: u32,
    pub visible: u8,
    pub _pad: [u8; 3],
}

/// WDDM `DXGKARG_GETSCANLINE` (`+0x00`: `VidPnTargetId`, `+0x04`: `InVerticalBlank`, `+0x08`: `ScanLine`).
#[repr(C)]
pub struct DxgkArgGetScanLine {
    pub vid_pn_target_id: u32,
    pub in_vertical_blank: u8,
    pub _pad: [u8; 3],
    pub scan_line: u32,
}

/// WDDM `DXGKARG_CONTROLINTERRUPT2` (`+0x00`: `InterruptType`, `+0x04`: `InterruptState`).
/// Passed **by value** (8 bytes in `RDX` on x64) to `DXGKDDI_CONTROLINTERRUPT2`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxgkArgControlInterrupt2 {
    pub interrupt_type: u32,
    pub interrupt_state: u32,
}

const _: () = assert!(core::mem::size_of::<DxgkArgControlInterrupt2>() == 8);

/// WDDM `DXGKARG_CONTROLINTERRUPT3` (`+0x00`: `InterruptType`, `+0x04`: `InterruptState`, `+0x08`: `VidPnSourceId`).
#[repr(C)]
pub struct DxgkArgControlInterrupt3 {
    pub interrupt_type: u32,
    pub interrupt_state: u32,
    pub vid_pn_source_id: u32,
}

/// WDDM `DXGKARG_SETVIDPNSOURCEADDRESSWITHMULTIPLANEOVERLAY3` header subset.
#[repr(C)]
pub struct DxgkArgSetVidPnSourceAddressMpo3 {
    pub vid_pn_source_id: u32,
    pub input_flags: u32,
    pub output_flags: u32,
    pub plane_count: u32,
}

/// WDDM `DXGKARG_CREATEPROCESS` (`+0x00`: `hDxgkProcess`, `+0x08`: `hKmdProcess` out, `+0x10`: `Flags`).
#[repr(C)]
pub struct DxgkArgCreateProcess {
    pub h_dxgk_process: Pvoid,
    pub h_kmd_process: Pvoid,
    pub flags: u32,
    pub _pad: u32,
}

/// WDDM `DXGKARG_GETROOTPAGETABLESIZE` (`+0x00`: `NumberOfPte` in/out, `+0x04`: `PhysicalAdapterIndex`).
#[repr(C)]
pub struct DxgkArgGetRootPageTableSize {
    pub number_of_pte: u32,
    pub physical_adapter_index: u32,
}

/// WDDM `DXGKARG_SETROOTPAGETABLE` (`+0x00`: `hContext`, `+0x08`: `Address` phys/segment, `+0x18`: `NumEntries`).
#[repr(C)]
pub struct DxgkArgSetRootPageTable {
    pub h_context: Pvoid,
    pub segment_id: u32,
    pub _pad0: u32,
    pub segment_offset: u64,
    pub num_entries: u32,
    pub _pad1: u32,
}

/// WDDM 2.6 map input. The two page arrays use different index widths.
#[repr(C)]
pub struct DxgkArgMapCpuHostAperture {
    pub h_allocation: Pvoid,
    pub segment_id: u16,
    pub physical_adapter_index: u16,
    pub _pad: u32,
    pub number_of_pages: u64,
    pub p_cpu_host_aperture_pages: *const u32,
    pub p_memory_segment_pages: *const u64,
}

#[repr(C)]
pub struct DxgkArgUnmapCpuHostAperture {
    pub number_of_pages: u64,
    pub p_cpu_host_aperture_pages: *const u32,
    pub segment_id: u16,
    pub physical_adapter_index: u16,
    pub _pad: u32,
}

const _: () = {
    assert!(size_of::<DxgkArgMapCpuHostAperture>() == 0x28);
    assert!(offset_of!(DxgkArgMapCpuHostAperture, segment_id) == 0x08);
    assert!(offset_of!(DxgkArgMapCpuHostAperture, physical_adapter_index) == 0x0a);
    assert!(offset_of!(DxgkArgMapCpuHostAperture, number_of_pages) == 0x10);
    assert!(offset_of!(DxgkArgMapCpuHostAperture, p_cpu_host_aperture_pages) == 0x18);
    assert!(offset_of!(DxgkArgMapCpuHostAperture, p_memory_segment_pages) == 0x20);
    assert!(size_of::<DxgkArgUnmapCpuHostAperture>() == 0x18);
    assert!(offset_of!(DxgkArgUnmapCpuHostAperture, number_of_pages) == 0x00);
    assert!(offset_of!(DxgkArgUnmapCpuHostAperture, p_cpu_host_aperture_pages) == 0x08);
    assert!(offset_of!(DxgkArgUnmapCpuHostAperture, segment_id) == 0x10);
    assert!(offset_of!(DxgkArgUnmapCpuHostAperture, physical_adapter_index) == 0x12);
};

/// Exact x64 WDK `DXGK_ALLOCATIONINFO` (`0x58` B).
#[repr(C)]
pub struct DxgkAllocationInfo {
    pub p_private_driver_data: Pvoid,
    pub private_driver_data_size: u32,
    pub alignment: u32,
    pub size: usize,
    pub pitch_aligned_size: usize,
    pub hinted_bank: u32,
    pub preferred_segment: u32,
    pub supported_read_segment_set: u32,
    pub supported_write_segment_set: u32,
    pub eviction_segment_set: u32,
    pub physical_adapter_index: u32,
    pub h_allocation: Pvoid,
    pub flags: u32,
    pub _pad0: u32,
    pub p_allocation_usage_hint: Pvoid,
    pub allocation_priority: u32,
    pub flags2: u32,
}

const _: () = {
    assert!(core::mem::offset_of!(DxgkAllocationInfo, size) == 0x10);
    assert!(core::mem::offset_of!(DxgkAllocationInfo, preferred_segment) == 0x24);
    assert!(core::mem::offset_of!(DxgkAllocationInfo, supported_read_segment_set) == 0x28);
    assert!(core::mem::offset_of!(DxgkAllocationInfo, h_allocation) == 0x38);
    assert!(core::mem::offset_of!(DxgkAllocationInfo, flags) == 0x40);
    assert!(core::mem::offset_of!(DxgkAllocationInfo, allocation_priority) == 0x50);
    assert!(size_of::<DxgkAllocationInfo>() == 0x58);
};

/// Exact x64 WDK `DXGKARG_CREATEALLOCATION` (`0x28` B).
#[repr(C)]
pub struct DxgkArgCreateAllocation {
    pub private_driver_data: Pvoid,
    pub private_driver_data_size: u32,
    pub num_allocations: u32,
    pub p_allocation_info: *mut DxgkAllocationInfo,
    pub h_resource: Pvoid,
    pub flags: u32,
    pub _pad: u32,
}

/// Exact x64 WDK `DXGKARG_DESTROYALLOCATION` (`0x20` B).
#[repr(C)]
pub struct DxgkArgDestroyAllocation {
    pub num_allocations: u32,
    pub _pad0: u32,
    pub p_allocation_list: *const Pvoid,
    pub h_resource: Pvoid,
    pub flags: u32,
    pub _pad1: u32,
}

/// Exact x64 WDK `DXGK_OPENALLOCATIONINFO` (`0x20` B).
#[repr(C)]
pub struct DxgkOpenAllocationInfo {
    pub h_allocation: u32,
    pub _pad0: u32,
    pub p_private_driver_data: Pvoid,
    pub private_driver_data_size: u32,
    pub _pad1: u32,
    pub h_device_specific_allocation: Pvoid,
}

/// Exact x64 WDK `DXGKARG_OPENALLOCATION` prefix (`0x28` B).
#[repr(C)]
pub struct DxgkArgOpenAllocation {
    pub num_allocations: u32,
    pub _pad0: u32,
    pub p_open_allocation: *mut DxgkOpenAllocationInfo,
    pub p_private_driver_data: Pvoid,
    pub private_driver_size: u32,
    pub flags: u32,
}

const _: () = {
    assert!(core::mem::offset_of!(DxgkArgCreateAllocation, p_allocation_info) == 0x10);
    assert!(core::mem::offset_of!(DxgkArgDestroyAllocation, p_allocation_list) == 0x08);
    assert!(core::mem::offset_of!(DxgkOpenAllocationInfo, h_device_specific_allocation) == 0x18);
    assert!(size_of::<DxgkOpenAllocationInfo>() == 0x20);
};

/// WDDM `DXGKARG_DESCRIBEALLOCATION` subset (`+0x00`: `hAllocation`, `+0x08`: `Width`, `+0x0c`: `Height`, `+0x10`: `Format`).
#[repr(C)]
pub struct DxgkArgDescribeAllocation {
    pub h_allocation: Pvoid,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub multisample_method: [u32; 2],
    pub refresh_rate: [u32; 2],
    pub private_driver_format_attribute: u32,
    pub flags: u32,
    pub rotation: u32,
}

/// Exact x64 WDK `DXGK_PTE` (`0x10` B, `PageAddress` is byte-addressed PA/segment offset).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxgkPte {
    pub flags: u64,
    pub page_address: u64,
}

/// Exact x64 WDK `DXGK_BUILDPAGINGBUFFER_UPDATEPAGETABLE` (`0x68` B, starts at `+0x28` of `DXGKARG_BUILDPAGINGBUFFER`).
#[repr(C)]
pub struct DxgkBuildPagingUpdatePageTable {
    pub page_table_level: u32,
    pub _pad0: u32,
    pub h_allocation: Pvoid,
    pub page_table_address_lo: u64, // CpuVirtual / GpuVirtual / GpuPhysical.SegmentId
    pub page_table_address_hi: u64, // GpuPhysical.SegmentOffset
    pub p_page_table_entries: *const DxgkPte,
    pub start_index: u32,
    pub num_page_table_entries: u32,
    pub reserved0: u32,
    pub flags: u32,
    pub driver_protection: u64,
    pub allocation_offset_in_bytes: u64,
    pub h_process: Pvoid,
    pub update_mode: u32,
    pub _pad1: u32,
    pub p_page_table_entries_64kb: *const DxgkPte,
    pub first_pte_virtual_address: u64,
}

/// Exact x64 WDK `DXGK_BUILDPAGINGBUFFER_FLUSHTLB` (`0x28` B, starts at `+0x28`).
#[repr(C)]
pub struct DxgkBuildPagingFlushTlb {
    pub root_segment_id: u32,
    pub _pad0: u32,
    pub root_segment_offset: u64,
    pub h_process: Pvoid,
    pub start_virtual_address: u64,
    pub end_virtual_address: u64,
}

/// Exact x64 WDK `DXGK_BUILDPAGINGBUFFER_FILLVIRTUAL` (`0x28` B, starts at `+0x28`).
#[repr(C)]
pub struct DxgkBuildPagingFillVirtual {
    pub h_allocation: Pvoid,
    pub allocation_offset_in_bytes: u64,
    pub fill_size_in_bytes: u64,
    pub fill_pattern: u32,
    pub _pad0: u32,
    pub destination_virtual_address: u64,
}

/// Exact x64 WDK `DXGK_BUILDPAGINGBUFFER_TRANSFERVIRTUAL` (`0x40` B, starts at `+0x28`).
#[repr(C)]
pub struct DxgkBuildPagingTransferVirtual {
    pub h_allocation: Pvoid,
    pub allocation_offset_in_bytes: u64,
    pub transfer_size_in_bytes: u64,
    pub source_virtual_address: u64,
    pub destination_virtual_address: u64,
    pub source_page_table: u64,
    pub transfer_direction: u32,
    pub flags: u32,
    pub destination_page_table: u64,
}

/// Exact x64 WDK `DXGKARG_BUILDPAGINGBUFFER` (`0x140` B; union payload at `+0x28`, `0x100` B).
#[repr(C)]
pub struct DxgkArgBuildPagingBuffer {
    pub p_dma_buffer: Pvoid,
    pub dma_size: u32,
    pub _pad0: u32,
    pub p_dma_buffer_private_data: Pvoid,
    pub dma_buffer_private_data_size: u32,
    pub operation: u32,
    pub multipass_offset: u32,
    pub _pad1: u32,
    pub payload: [u64; 32],
    pub h_system_context: Pvoid,
    pub dma_buffer_gpu_va: u64,
    pub dma_buffer_write_offset: u32,
    pub _pad2: u32,
}

const _: () = {
    assert!(size_of::<DxgkPte>() == 0x10);
    assert!(offset_of!(DxgkArgBuildPagingBuffer, operation) == 0x1c);
    assert!(offset_of!(DxgkArgBuildPagingBuffer, payload) == 0x28);
    assert!(size_of::<DxgkArgBuildPagingBuffer>() == 0x140);
    assert!(offset_of!(DxgkArgBuildPagingBuffer, h_system_context) == 0x128);
    assert!(offset_of!(DxgkArgBuildPagingBuffer, dma_buffer_gpu_va) == 0x130);
    assert!(offset_of!(DxgkArgBuildPagingBuffer, dma_buffer_write_offset) == 0x138);
    assert!(offset_of!(DxgkBuildPagingFillVirtual, destination_virtual_address) == 0x20);
    assert!(offset_of!(DxgkBuildPagingTransferVirtual, transfer_direction) == 0x30);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, page_table_address_lo) == 0x10);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, p_page_table_entries) == 0x20);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, start_index) == 0x28);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, flags) == 0x34);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, h_process) == 0x48);
    assert!(offset_of!(DxgkBuildPagingUpdatePageTable, update_mode) == 0x50);
    assert!(size_of::<DxgkBuildPagingUpdatePageTable>() == 0x68);
};

/// DXGKARG_CREATEHWQUEUE in WDK 10.0.28000.0. The native progress
/// handle is unused by this miniport.
#[repr(C)]
pub struct DxgkArgCreateHwQueue {
    pub h_hw_queue: Pvoid,
    pub flags: u32,
    pub private_driver_data_size: u32,
    pub p_private_driver_data: Pvoid,
    pub h_hw_queue_progress_fence: u32,
    pub _pad: u32,
    pub hw_queue_progress_fence_cpu_va: Pvoid,
    pub hw_queue_progress_fence_gpu_va: u64,
    pub h_hw_queue_native_progress_fence: Pvoid,
}

/// WDK d3dkmddi.h DXGKARG_SUBMITCOMMANDTOHWQUEUE. The 64-bit progress
/// value precedes the DMA address (621.47, 0x140e617ed and 0x140e617fa).
#[repr(C)]
pub struct DxgkArgSubmitCommandToHwQueue {
    pub h_hw_queue: Pvoid,
    pub hw_queue_progress_fence_id: u64,
    pub dma_buffer_virtual_address: u64,
    pub dma_buffer_size: u32,
    pub dma_buffer_private_data_size: u32,
    pub dma_buffer_private_data: Pvoid,
    pub flags: u32,
    pub _pad: u32,
    pub hw_queue_progress_fence_gpu_va: u64,
    pub hw_queue_progress_fence_cpu_va: Pvoid,
}

#[repr(C)]
struct QueryCurrentFence {
    current_fence: u32,
    node_ordinal: u32,
    engine_ordinal: u32,
}

#[repr(C)]
struct QueryDependentEngineGroup {
    node_ordinal: u32,
    engine_ordinal: u32,
    dependent_node_ordinal_mask: u64,
}

/// Exact x64 WDK `DXGKARG_SIGNALMONITOREDFENCE` (`d3dkmddi.h:5731`, `0x50` B).
#[repr(C)]
pub struct DxgkArgSignalMonitoredFence {
    pub kernel_submission_type: u32,
    pub _pad0: u32,
    pub p_dma_buffer: Pvoid,
    pub dma_buffer_gpu_va: u64,
    pub dma_size: u32,
    pub _pad1: u32,
    pub p_dma_buffer_private_data: Pvoid,
    pub dma_buffer_private_data_size: u32,
    pub multipass_offset: u32,
    pub monitored_fence_gpu_va: u64,
    pub monitored_fence_value: u64,
    pub monitored_fence_cpu_va: Pvoid,
    pub h_hw_queue: Pvoid,
}

const _: () = {
    assert!(offset_of!(DxgkArgSignalMonitoredFence, p_dma_buffer) == 0x08);
    assert!(offset_of!(DxgkArgSignalMonitoredFence, dma_size) == 0x18);
    assert!(offset_of!(DxgkArgSignalMonitoredFence, p_dma_buffer_private_data) == 0x20);
    assert!(offset_of!(DxgkArgSignalMonitoredFence, monitored_fence_gpu_va) == 0x30);
    assert!(offset_of!(DxgkArgSignalMonitoredFence, monitored_fence_value) == 0x38);
    assert!(offset_of!(DxgkArgSignalMonitoredFence, monitored_fence_cpu_va) == 0x40);
    assert!(size_of::<DxgkArgSignalMonitoredFence>() == 0x50);
};

/// Full `0x608`-byte (1,544-byte) `DRIVER_INITIALIZATION_DATA` verified from
/// `621.47` `nvlddmkm.sys` (`0x1461f0563`, `0x1461f2e10`, `0x1461f3f70`).
///
/// Allocated in NonPagedPool during `DriverEntry` to keep kernel stack frames well below 1,024 bytes.
#[repr(C)]
pub struct DriverInitializationData {
    /// Interface version registered by init_in_place.
    pub version: u32,
    pub _pad0: u32,
    /// `+0x008` (slot 1): `DxgkDdiAddDevice`
    pub dxgk_ddi_add_device:
        Option<unsafe extern "system" fn(*mut DeviceObject, *mut Pvoid) -> NtStatusRaw>,
    /// `+0x010` (slot 2): `DxgkDdiStartDevice`
    pub dxgk_ddi_start_device: Option<
        unsafe extern "system" fn(
            Pvoid,
            *const DxgkStartInfo,
            *const DxgkInterface,
            *mut u32,
            *mut u32,
        ) -> NtStatusRaw,
    >,
    /// `+0x018` (slot 3): `DxgkDdiStopDevice`
    pub dxgk_ddi_stop_device: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x020` (slot 4): `DxgkDdiRemoveDevice`
    pub dxgk_ddi_remove_device: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x028` (slot 5): `DxgkDdiDispatchIoRequest`
    pub dxgk_ddi_dispatch_io_request:
        Option<unsafe extern "system" fn(Pvoid, u32, Pvoid) -> NtStatusRaw>,
    /// `+0x030` (slot 6): `DxgkDdiInterruptRoutine` (non-paged)
    pub dxgk_ddi_interrupt_routine: Option<unsafe extern "system" fn(Pvoid, u32) -> u8>,
    /// `+0x038` (slot 7): `DxgkDdiDpcRoutine` (non-paged)
    pub dxgk_ddi_dpc_routine: Option<unsafe extern "system" fn(Pvoid)>,
    /// `+0x040` (slot 8): `DxgkDdiQueryChildRelations` (`0x141988f00`)
    pub dxgk_ddi_query_child_relations:
        Option<unsafe extern "system" fn(Pvoid, Pvoid, u32) -> NtStatusRaw>,
    /// `+0x048` (slot 9): `DxgkDdiQueryChildStatus` (`0x141989240`)
    pub dxgk_ddi_query_child_status:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkChildStatus, u8) -> NtStatusRaw>,
    /// `+0x050` (slot 10): `DxgkDdiQueryDeviceDescriptor` (`0x141989600`)
    pub dxgk_ddi_query_device_descriptor:
        Option<unsafe extern "system" fn(Pvoid, u32, *mut DxgkDeviceDescriptor) -> NtStatusRaw>,
    /// `+0x058` (slot 11): `DxgkDdiSetPowerState` (`0x141989e80`)
    pub dxgk_ddi_set_power_state:
        Option<unsafe extern "system" fn(Pvoid, u32, u32, u32) -> NtStatusRaw>,
    /// `+0x060` (slot 12): `DxgkDdiNotifyAcpiEvent`
    pub dxgk_ddi_notify_acpi_event:
        Option<unsafe extern "system" fn(Pvoid, u32, u32, Pvoid, *mut u32) -> NtStatusRaw>,
    /// `+0x068` (slot 13): `DxgkDdiResetDevice` (non-paged)
    pub dxgk_ddi_reset_device: Option<unsafe extern "system" fn(Pvoid)>,
    /// `+0x070` (slot 14): `DxgkDdiUnload`
    pub dxgk_ddi_unload: Option<unsafe extern "system" fn()>,
    /// `+0x078..+0x080`: `QueryInterface`, `ControlEtwLogging` (2 slots)
    pub dxgk_ddi_query_interface: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub dxgk_ddi_control_etw_logging: Option<unsafe extern "system" fn(u8, u32, u8)>,
    /// `+0x088` (slot 17): `DxgkDdiQueryAdapterInfo` (`0x141890db0`)
    pub dxgk_ddi_query_adapter_info:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgQueryAdapterInfo) -> NtStatusRaw>,
    /// `+0x090` (slot 18): `DxgkDdiCreateDevice` (`0x14188a770`)
    pub dxgk_ddi_create_device:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgCreateDevice) -> NtStatusRaw>,
    /// `+0x098` (slot 19): `DxgkDdiCreateAllocation` (`0x141889f60`)
    pub dxgk_ddi_create_allocation: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0a0` (slot 20): `DxgkDdiDestroyAllocation` (`0x14188b710`)
    pub dxgk_ddi_destroy_allocation: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0a8` (slot 21): `DxgkDdiDescribeAllocation` (`0x14188b4b0`)
    pub dxgk_ddi_describe_allocation:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0b0` (slot 22): `DxgkDdiGetStandardAllocationDriverData` (`0x14188ea70`)
    pub dxgk_ddi_get_standard_allocation_driver_data:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0b8` (slot 23): `DxgkDdiAcquireSwizzlingRange`
    pub dxgk_ddi_acquire_swizzling_range:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0c0` (slot 24): `DxgkDdiReleaseSwizzlingRange`
    pub dxgk_ddi_release_swizzling_range:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0c8` (slot 25): `DxgkDdiPatch`
    pub dxgk_ddi_patch: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0d0` (slot 26): `DxgkDdiSubmitCommand` (non-paged)
    pub dxgk_ddi_submit_command:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgSubmitCommand) -> NtStatusRaw>,
    /// `+0x0d8` (slot 27): `DxgkDdiPreemptCommand` (non-paged)
    pub dxgk_ddi_preempt_command:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgPreemptCommand) -> NtStatusRaw>,
    /// `+0x0e0` (slot 28): `DxgkDdiBuildPagingBuffer`
    pub dxgk_ddi_build_paging_buffer:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0e8` (slot 29): `DxgkDdiSetPalette`
    pub dxgk_ddi_set_palette: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0f0` (slot 30): `DxgkDdiSetPointerPosition`
    pub dxgk_ddi_set_pointer_position:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x0f8` (slot 31): `DxgkDdiSetPointerShape`
    pub dxgk_ddi_set_pointer_shape: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x100` (slot 32): `DxgkDdiResetFromTimeout`
    pub dxgk_ddi_reset_from_timeout: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x108` (slot 33): `DxgkDdiRestartFromTimeout`
    pub dxgk_ddi_restart_from_timeout: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x110` (slot 34): `DxgkDdiEscape`
    pub dxgk_ddi_escape:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgEscape) -> NtStatusRaw>,
    /// `+0x118` (slot 35): `DxgkDdiCollectDbgInfo`
    pub dxgk_ddi_collect_dbg_info: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x120` (slot 36): `DxgkDdiQueryCurrentFence` (WDK `dispmprt.h`)
    pub dxgk_ddi_query_current_fence:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x128` (slot 37): `DxgkDdiIsSupportedVidPn`
    pub dxgk_ddi_is_supported_vid_pn:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgIsSupportedVidPn) -> NtStatusRaw>,
    /// `+0x130` (slot 38): `DxgkDdiRecommendFunctionalVidPn` (WDK `dispmprt.h`)
    pub dxgk_ddi_recommend_functional_vid_pn:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x138` (slot 39): `DxgkDdiEnumVidPnCofuncModality`
    pub dxgk_ddi_enum_vid_pn_cofunc_modality:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x140` (slot 40): `DxgkDdiSetVidPnSourceAddress` (non-paged)
    pub dxgk_ddi_set_vid_pn_source_address: Option<
        unsafe extern "system" fn(Pvoid, *const DxgkArgSetVidPnSourceAddress) -> NtStatusRaw,
    >,
    /// `+0x148` (slot 41): `DxgkDdiSetVidPnSourceVisibility`
    pub dxgk_ddi_set_vid_pn_source_visibility: Option<
        unsafe extern "system" fn(Pvoid, *const DxgkArgSetVidPnSourceVisibility) -> NtStatusRaw,
    >,
    /// `+0x150` (slot 42): `DxgkDdiCommitVidPn`
    pub dxgk_ddi_commit_vid_pn: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x158` (slot 43): `DxgkDdiUpdateActiveVidPnPresentPath`
    pub dxgk_ddi_update_active_vid_pn_present_path:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x160` (slot 44): `DxgkDdiRecommendMonitorModes` (WDK `dispmprt.h`)
    pub dxgk_ddi_recommend_monitor_modes:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x168` (slot 45): `DxgkDdiRecommendVidPnTopology` (WDK `dispmprt.h`)
    pub dxgk_ddi_recommend_vid_pn_topology:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x170` (slot 46): `DxgkDdiGetScanLine`
    pub dxgk_ddi_get_scan_line:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgGetScanLine) -> NtStatusRaw>,
    /// `+0x178` (slot 47): `DxgkDdiStopCapture`
    pub dxgk_ddi_stop_capture: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x180` (slot 48): `DxgkDdiControlInterrupt`
    pub dxgk_ddi_control_interrupt:
        Option<unsafe extern "system" fn(Pvoid, u32, u8) -> NtStatusRaw>,
    /// `+0x188` (slot 49): `DxgkDdiCreateOverlay`
    pub _reserved_188: Pvoid,
    /// `+0x190` (slot 50): `DxgkDdiDestroyDevice`
    pub dxgk_ddi_destroy_device: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x198` (slot 51): `DxgkDdiOpenAllocation`
    pub dxgk_ddi_open_allocation: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x1a0` (slot 52): `DxgkDdiCloseAllocation`
    pub dxgk_ddi_close_allocation: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x1a8` (slot 53): `DxgkDdiRender`
    pub dxgk_ddi_render: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x1b0` (slot 54): `DxgkDdiPresent`
    pub dxgk_ddi_present: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x1b8..+0x1c8`: `UpdateOverlay`, `FlipOverlay`, `DestroyOverlay` (3 slots)
    pub _reserved_1b8_1d0: [Pvoid; 3],
    /// `+0x1d0` (slot 58): `DxgkDdiCreateContext`
    pub dxgk_ddi_create_context:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgCreateContext) -> NtStatusRaw>,
    /// `+0x1d8` (slot 59): `DxgkDdiDestroyContext`
    pub dxgk_ddi_destroy_context: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x1e0..+0x228`: WDDM 1.1 slots (10 slots)
    pub _reserved_1e0_230: [Pvoid; 10],
    /// `+0x230` (slot 70): `DxgkDdiQueryVidPnHWCapability`
    pub dxgk_ddi_query_vid_pn_hw_capability:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x238` (slot 71): `DxgkDdiSetPowerComponentFState`
    pub _reserved_238: Pvoid,
    /// `+0x240` (slot 72): `DxgkDdiQueryDependentEngineGroup`
    pub dxgk_ddi_query_dependent_engine_group:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x248` (slot 73): `DxgkDdiQueryEngineStatus`
    pub dxgk_ddi_query_engine_status:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x250` (slot 74): `DxgkDdiResetEngine`
    pub dxgk_ddi_reset_engine: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x258` (slot 75): `DxgkDdiStopDeviceAndReleasePostDisplayOwnership`
    pub dxgk_ddi_stop_device_and_release_post_display_ownership:
        Option<unsafe extern "system" fn(Pvoid, u32, Pvoid) -> NtStatusRaw>,
    /// `+0x260` (slot 76): `DxgkDdiSystemDisplayEnable`
    pub dxgk_ddi_system_display_enable: Option<
        unsafe extern "system" fn(Pvoid, u32, Pvoid, *mut u32, *mut u32, *mut u32) -> NtStatusRaw,
    >,
    /// `+0x268` (slot 77): `DxgkDdiSystemDisplayWrite`
    pub dxgk_ddi_system_display_write:
        Option<unsafe extern "system" fn(Pvoid, Pvoid, u32, u32, u32, u32, u32)>,
    /// `+0x270` (slot 78): `DxgkDdiCancelCommand`
    pub dxgk_ddi_cancel_command: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x278..+0x288`: `GetChildContainerId`, `PowerRuntimeControlRequest`, `SetVidPnMpo` (3 slots)
    pub _reserved_278_290: [Pvoid; 3],
    /// `+0x290` (slot 82): `DxgkDdiNotifySurpriseRemoval`
    pub dxgk_ddi_notify_surprise_removal:
        Option<unsafe extern "system" fn(Pvoid, u32) -> NtStatusRaw>,
    /// `+0x298` (slot 83): `DxgkDdiGetNodeMetadata`
    pub dxgk_ddi_get_node_metadata:
        Option<unsafe extern "system" fn(Pvoid, u32, Pvoid) -> NtStatusRaw>,
    /// `+0x2a0` (slot 84): `DxgkDdiSetPowerPState`
    pub _reserved_2a0: Pvoid,
    /// `+0x2a8` (slot 85): `DxgkDdiControlInterrupt2` (8-byte struct passed by value in `RDX`)
    pub dxgk_ddi_control_interrupt2:
        Option<unsafe extern "system" fn(Pvoid, DxgkArgControlInterrupt2) -> NtStatusRaw>,
    /// `+0x2b0` (slot 86): `DxgkDdiCheckMultiPlaneOverlaySupport`
    pub _reserved_2b0: Pvoid,
    /// `+0x2b8` (slot 87): `DxgkDdiCalibrateGpuClock` (mandatory in WDDM 2.0+)
    pub dxgk_ddi_calibrate_gpu_clock:
        Option<unsafe extern "system" fn(Pvoid, u32, u32, Pvoid) -> NtStatusRaw>,
    /// `+0x2c0..+0x2c8`: `FormatHistoryBuffer`, `RenderGdi` (2 slots)
    pub dxgk_ddi_format_history_buffer:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub _reserved_2c8: Pvoid,
    /// `+0x2d0` (slot 90): `DxgkDdiSubmitCommandVirtual` (non-paged)
    pub dxgk_ddi_submit_command_virtual:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgSubmitCommandVirtual) -> NtStatusRaw>,
    /// `+0x2d8` (slot 91): `DxgkDdiSetRootPageTable`
    pub dxgk_ddi_set_root_page_table:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgSetRootPageTable)>,
    /// `+0x2e0` (slot 92): `DxgkDdiGetRootPageTableSize`
    pub dxgk_ddi_get_root_page_table_size:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgGetRootPageTableSize) -> usize>,
    /// `+0x2e8` (slot 93): `DxgkDdiMapCpuHostAperture`
    pub dxgk_ddi_map_cpu_host_aperture:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgMapCpuHostAperture) -> NtStatusRaw>,
    /// `+0x2f0` (slot 94): `DxgkDdiUnmapCpuHostAperture`
    pub dxgk_ddi_unmap_cpu_host_aperture:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgUnmapCpuHostAperture) -> NtStatusRaw>,
    /// `+0x2f8` (slot 95): `DxgkDdiCheckMultiPlaneOverlaySupport2`
    pub _reserved_2f8: Pvoid,
    /// `+0x300` (slot 96): `DxgkDdiCreateProcess`
    pub dxgk_ddi_create_process:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgCreateProcess) -> NtStatusRaw>,
    /// `+0x308` (slot 97): `DxgkDdiDestroyProcess`
    pub dxgk_ddi_destroy_process: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x310..+0x328`: `SetVidPnMpo2`, `Reserved1`, `Reserved2`, `PowerRuntimeSetDeviceHandle` (4 slots)
    pub _reserved_310_330: [Pvoid; 4],
    /// `+0x330` (slot 102): `DxgkDdiSetStablePowerState` (mandatory in WDDM 2.0+)
    pub dxgk_ddi_set_stable_power_state: Option<unsafe extern "system" fn(Pvoid, Pvoid)>,
    /// `+0x338..+0x340`: `SetVideoProtectedRegion`, `CheckMultiPlaneOverlaySupport3` (2 slots)
    pub dxgk_ddi_set_video_protected_region:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub dxgk_ddi_check_multi_plane_overlay_support3:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x348` (slot 105): `DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3` (non-paged)
    pub dxgk_ddi_set_vid_pn_source_address_mpo3: Option<
        unsafe extern "system" fn(Pvoid, *mut DxgkArgSetVidPnSourceAddressMpo3) -> NtStatusRaw,
    >,
    /// `+0x350..+0x368`: WDDM 2.1 slots (4 slots)
    pub dxgk_ddi_post_multi_plane_overlay_present:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub _reserved_358: Pvoid,
    // ControlModeBehavior and UpdateMonitorLinkInfo are separate display DDIs.
    pub _reserved_360_370: [Pvoid; 2],
    /// `+0x370` (slot 110): `DxgkDdiCreateHwContext`
    pub dxgk_ddi_create_hw_context: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x378` (slot 111): `DxgkDdiDestroyHwContext`
    pub dxgk_ddi_destroy_hw_context: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x380` (slot 112): `DxgkDdiCreateHwQueue`
    pub dxgk_ddi_create_hw_queue:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgCreateHwQueue) -> NtStatusRaw>,
    /// `+0x388` (slot 113): `DxgkDdiDestroyHwQueue`
    pub dxgk_ddi_destroy_hw_queue: Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x390` (slot 114): `DxgkDdiSubmitCommandToHwQueue` (non-paged)
    pub dxgk_ddi_submit_command_to_hw_queue: Option<
        unsafe extern "system" fn(Pvoid, *const DxgkArgSubmitCommandToHwQueue) -> NtStatusRaw,
    >,
    /// `+0x398` (slot 115): `DxgkDdiSwitchToHwContextList`
    pub _reserved_398: Pvoid,
    /// `+0x3a0` (slot 116): `DxgkDdiResetHwEngine` (WDK `dispmprt.h`)
    pub dxgk_ddi_reset_hw_engine: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3a8..+0x3b0`: `CreatePeriodicFrameNotification`, `DestroyPeriodicFrameNotification` (2 slots)
    pub dxgk_ddi_create_periodic_frame_notification:
        Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    pub dxgk_ddi_destroy_periodic_frame_notification:
        Option<unsafe extern "system" fn(Pvoid) -> NtStatusRaw>,
    /// `+0x3b8` (slot 119): `DxgkDdiSetTimingsFromVidPn` (mandatory in WDDM 2.2+)
    pub dxgk_ddi_set_timings_from_vid_pn:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3c0` (slot 120): `DxgkDdiSetTargetGamma`
    pub dxgk_ddi_set_target_gamma: Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3c8` (slot 121): `DxgkDdiSetTargetContentType`
    pub dxgk_ddi_set_target_content_type:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3d0` (slot 122): `DxgkDdiSetTargetAnalogCopyProtection`
    pub dxgk_ddi_set_target_analog_copy_protection:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3d8` (slot 123): `DxgkDdiSetTargetAdjustedColorimetry`
    pub dxgk_ddi_set_target_adjusted_colorimetry:
        Option<unsafe extern "system" fn(Pvoid, u32, Pvoid) -> NtStatusRaw>,
    /// `+0x3e0` (slot 124): `DxgkDdiDisplayDetectControl`
    pub dxgk_ddi_display_detect_control:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3e8` (slot 125): `DxgkDdiQueryConnectionChange`
    pub dxgk_ddi_query_connection_change:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    /// `+0x3f0` (slot 126): `DxgkDdiExchangePreStartInfo`
    pub dxgk_ddi_exchange_pre_start_info:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub dxgk_ddi_get_multi_plane_overlay_caps:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub dxgk_ddi_get_post_composition_caps:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub _reserved_408_480: [Pvoid; 15],
    /// `+0x480` (slot 144): `DxgkDdiSignalMonitoredFence` (WDK `dispmprt.h`, non-paged)
    pub dxgk_ddi_signal_monitored_fence:
        Option<unsafe extern "system" fn(Pvoid, *mut DxgkArgSignalMonitoredFence) -> NtStatusRaw>,
    /// `+0x488` (slot 145): `DxgkDdiPresentToHwQueue` (WDK `dispmprt.h`)
    pub dxgk_ddi_present_to_hw_queue:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub _reserved_490_4b8: [Pvoid; 5],
    pub dxgk_ddi_collect_diagnostic_info:
        Option<unsafe extern "system" fn(Pvoid, Pvoid) -> NtStatusRaw>,
    pub _reserved_4c0: Pvoid,
    /// `+0x4c8` (slot 153): `DxgkDdiControlInterrupt3`
    pub dxgk_ddi_control_interrupt3:
        Option<unsafe extern "system" fn(Pvoid, *const DxgkArgControlInterrupt3) -> NtStatusRaw>,
    pub _reserved_4d0_608: [Pvoid; 39],
}

// Compile-time layout proofs verified 1:1 against WDK 10.0.28000.0 `km\dispmprt.h`.
const _: () = {
    assert!(size_of::<DriverInitializationData>() == DRIVER_INITIALIZATION_DATA_SIZE_WDDM3_3);
    assert!(offset_of!(DriverInitializationData, version) == 0x000);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_add_device) == 0x008);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_start_device) == 0x010);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_stop_device) == 0x018);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_remove_device) == 0x020);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_dispatch_io_request) == 0x028);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_interrupt_routine) == 0x030);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_dpc_routine) == 0x038);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_child_relations) == 0x040);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_child_status) == 0x048);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_device_descriptor) == 0x050);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_power_state) == 0x058);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_notify_acpi_event) == 0x060);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_reset_device) == 0x068);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_unload) == 0x070);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_interface) == 0x078);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_control_etw_logging) == 0x080);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_adapter_info) == 0x088);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_device) == 0x090);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_allocation) == 0x098);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_allocation) == 0x0a0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_describe_allocation) == 0x0a8);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_get_standard_allocation_driver_data
        ) == 0x0b0
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_acquire_swizzling_range) == 0x0b8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_release_swizzling_range) == 0x0c0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_patch) == 0x0c8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_submit_command) == 0x0d0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_preempt_command) == 0x0d8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_build_paging_buffer) == 0x0e0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_palette) == 0x0e8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_pointer_position) == 0x0f0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_pointer_shape) == 0x0f8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_reset_from_timeout) == 0x100);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_restart_from_timeout) == 0x108);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_escape) == 0x110);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_collect_dbg_info) == 0x118);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_current_fence) == 0x120);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_is_supported_vid_pn) == 0x128);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_recommend_functional_vid_pn
        ) == 0x130
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_enum_vid_pn_cofunc_modality
        ) == 0x138
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_vid_pn_source_address) == 0x140);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_set_vid_pn_source_visibility
        ) == 0x148
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_commit_vid_pn) == 0x150);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_update_active_vid_pn_present_path
        ) == 0x158
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_recommend_monitor_modes) == 0x160);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_recommend_vid_pn_topology) == 0x168);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_get_scan_line) == 0x170);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_stop_capture) == 0x178);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_control_interrupt) == 0x180);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_device) == 0x190);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_open_allocation) == 0x198);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_close_allocation) == 0x1a0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_render) == 0x1a8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_present) == 0x1b0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_context) == 0x1d0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_context) == 0x1d8);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_query_vid_pn_hw_capability
        ) == 0x230
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_stop_device_and_release_post_display_ownership
        ) == 0x258
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_system_display_enable) == 0x260);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_system_display_write) == 0x268);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_cancel_command) == 0x270);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_notify_surprise_removal) == 0x290);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_get_node_metadata) == 0x298);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_control_interrupt2) == 0x2a8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_calibrate_gpu_clock) == 0x2b8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_format_history_buffer) == 0x2c0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_submit_command_virtual) == 0x2d0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_root_page_table) == 0x2d8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_get_root_page_table_size) == 0x2e0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_map_cpu_host_aperture) == 0x2e8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_unmap_cpu_host_aperture) == 0x2f0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_process) == 0x300);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_process) == 0x308);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_stable_power_state) == 0x330);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_set_video_protected_region
        ) == 0x338
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_check_multi_plane_overlay_support3
        ) == 0x340
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_set_vid_pn_source_address_mpo3
        ) == 0x348
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_post_multi_plane_overlay_present
        ) == 0x350
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_hw_context) == 0x370);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_hw_context) == 0x378);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_create_hw_queue) == 0x380);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_destroy_hw_queue) == 0x388);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_submit_command_to_hw_queue
        ) == 0x390
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_reset_hw_engine) == 0x3a0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_timings_from_vid_pn) == 0x3b8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_target_gamma) == 0x3c0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_set_target_content_type) == 0x3c8);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_set_target_analog_copy_protection
        ) == 0x3d0
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_set_target_adjusted_colorimetry
        ) == 0x3d8
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_display_detect_control) == 0x3e0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_connection_change) == 0x3e8);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_exchange_pre_start_info) == 0x3f0);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_signal_monitored_fence) == 0x480);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_present_to_hw_queue) == 0x488);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_control_interrupt3) == 0x4c8);

    assert!(offset_of!(DxgkInterface, device_handle) == 0x08);
    assert!(offset_of!(DxgkInterface, dxgk_cb_get_device_information) == 0x18);
    assert!(offset_of!(DxgkInterface, dxgk_cb_queue_dpc) == 0x30);
    assert!(offset_of!(DxgkInterface, dxgk_cb_notify_interrupt) == 0x80);
    assert!(offset_of!(DxgkInterface, dxgk_cb_notify_dpc) == 0x88);
    assert!(offset_of!(DxgkDeviceInfo, translated_resource_list) == 0x20);
    assert!(offset_of!(DxgkDeviceInfo, system_memory_size) == 0x28);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_query_dependent_engine_group
        ) == 0x240
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_query_engine_status) == 0x248);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_reset_engine) == 0x250);
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_create_periodic_frame_notification
        ) == 0x3a8
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_destroy_periodic_frame_notification
        ) == 0x3b0
    );
    assert!(
        offset_of!(
            DriverInitializationData,
            dxgk_ddi_get_multi_plane_overlay_caps
        ) == 0x3f8
    );
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_get_post_composition_caps) == 0x400);
    assert!(offset_of!(DriverInitializationData, dxgk_ddi_collect_diagnostic_info) == 0x4b8);
    assert!(size_of::<DxgkArgCreateHwQueue>() == 0x38);
    assert!(offset_of!(DxgkArgCreateHwQueue, h_hw_queue_native_progress_fence) == 0x30);
    assert!(offset_of!(DxgkArgCreateAllocation, flags) == 0x20);
    assert!(size_of::<DxgkArgCreateAllocation>() == 0x28);
    assert!(offset_of!(DxgkArgCreateHwQueue, flags) == 0x08);
    assert!(offset_of!(DxgkArgCreateHwQueue, private_driver_data_size) == 0x0c);
    assert!(offset_of!(DxgkArgCreateHwQueue, p_private_driver_data) == 0x10);
    assert!(offset_of!(DxgkArgCreateHwQueue, h_hw_queue_progress_fence) == 0x18);
    assert!(offset_of!(DxgkArgCreateHwQueue, hw_queue_progress_fence_cpu_va) == 0x20);
    assert!(offset_of!(DxgkArgCreateHwQueue, hw_queue_progress_fence_gpu_va) == 0x28);
    assert!(size_of::<DxgkArgSubmitCommandToHwQueue>() == 0x40);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, h_hw_queue) == 0x00);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, hw_queue_progress_fence_id) == 0x08);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, dma_buffer_virtual_address) == 0x10);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, dma_buffer_size) == 0x18);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, dma_buffer_private_data_size) == 0x1c);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, dma_buffer_private_data) == 0x20);
    assert!(offset_of!(DxgkArgSubmitCommandToHwQueue, flags) == 0x28);
    assert!(
        offset_of!(
            DxgkArgSubmitCommandToHwQueue,
            hw_queue_progress_fence_gpu_va
        ) == 0x30
    );
    assert!(
        offset_of!(
            DxgkArgSubmitCommandToHwQueue,
            hw_queue_progress_fence_cpu_va
        ) == 0x38
    );
    assert!(size_of::<QueryCurrentFence>() == 0x0c);
    assert!(offset_of!(QueryCurrentFence, current_fence) == 0x00);
    assert!(offset_of!(QueryCurrentFence, node_ordinal) == 0x04);
    assert!(offset_of!(QueryCurrentFence, engine_ordinal) == 0x08);
    assert!(size_of::<QueryDependentEngineGroup>() == 0x10);
    assert!(offset_of!(QueryDependentEngineGroup, dependent_node_ordinal_mask) == 0x08);

    assert!(size_of::<DxgkStartInfo>() == 0x1c);
    assert!(offset_of!(DxgkStartInfo, adapter_luid_low) == 0x14);
    assert!(size_of::<DxgkArgEscape>() == 0x30);
    assert!(offset_of!(DxgkArgEscape, h_kmd_process_handle) == 0x28);
    assert!(offset_of!(DxgkArgEscape, h_device) == 0x00);
    assert!(offset_of!(DxgkArgEscape, flags) == 0x08);
    assert!(offset_of!(DxgkArgEscape, private_driver_data) == 0x10);
    assert!(offset_of!(DxgkArgEscape, private_driver_data_size) == 0x18);
    assert!(offset_of!(DxgkArgEscape, h_context) == 0x20);

    assert!(offset_of!(DxgkArgQueryAdapterInfo, r#type) == 0x00);
    assert!(offset_of!(DxgkArgQueryAdapterInfo, input_data) == 0x08);
    assert!(offset_of!(DxgkArgQueryAdapterInfo, input_data_size) == 0x10);
    assert!(offset_of!(DxgkArgQueryAdapterInfo, output_data) == 0x18);
    assert!(offset_of!(DxgkArgQueryAdapterInfo, output_data_size) == 0x20);

    assert!(offset_of!(DxgkArgSubmitCommandVirtual, h_context) == 0x00);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, submission_fence_id) == 0x28);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, engine_ordinal) == 0x38);
    assert!(offset_of!(DxgkArgSubmitCommandVirtual, node_ordinal) == 0x3c);
};

impl DriverInitializationData {
    /// Initializes a zeroed NonPagedPool `DriverInitializationData` in-place (zero stack footprint).
    pub unsafe fn init_in_place(dst: *mut Self) {
        unsafe {
            core::ptr::write_bytes(dst, 0, 1);
            let table = &mut *dst;
            table.version = nv_win_abi::wddm::DXGKDDI_INTERFACE_VERSION_WDDM2_6;
            table.dxgk_ddi_add_device = Some(dxgk_ddi_add_device);
            table.dxgk_ddi_start_device = Some(dxgk_ddi_start_device);
            table.dxgk_ddi_stop_device = Some(dxgk_ddi_stop_device);
            table.dxgk_ddi_remove_device = Some(dxgk_ddi_remove_device);
            table.dxgk_ddi_dispatch_io_request = Some(dxgk_ddi_dispatch_io_request);
            table.dxgk_ddi_interrupt_routine = Some(dxgk_ddi_interrupt_routine);
            table.dxgk_ddi_dpc_routine = Some(dxgk_ddi_dpc_routine);
            table.dxgk_ddi_query_child_relations = Some(dxgk_ddi_query_child_relations);
            table.dxgk_ddi_query_child_status = Some(dxgk_ddi_query_child_status);
            table.dxgk_ddi_query_device_descriptor = Some(dxgk_ddi_query_device_descriptor);
            table.dxgk_ddi_set_power_state = Some(dxgk_ddi_set_power_state);
            table.dxgk_ddi_reset_device = Some(dxgk_ddi_reset_device);
            table.dxgk_ddi_unload = Some(dxgk_ddi_unload);
            table.dxgk_ddi_query_adapter_info = Some(dxgk_ddi_query_adapter_info);
            table.dxgk_ddi_create_device = Some(dxgk_ddi_create_device);
            table.dxgk_ddi_create_allocation = Some(dxgk_ddi_create_allocation);
            table.dxgk_ddi_destroy_allocation = Some(dxgk_ddi_destroy_allocation);
            table.dxgk_ddi_describe_allocation = Some(dxgk_ddi_describe_allocation);
            table.dxgk_ddi_get_standard_allocation_driver_data =
                Some(dxgk_ddi_get_standard_allocation_driver_data);
            table.dxgk_ddi_acquire_swizzling_range = Some(dxgk_ddi_acquire_swizzling_range);
            table.dxgk_ddi_release_swizzling_range = Some(dxgk_ddi_release_swizzling_range);
            table.dxgk_ddi_patch = Some(dxgk_ddi_patch);
            table.dxgk_ddi_submit_command = Some(dxgk_ddi_submit_command);
            table.dxgk_ddi_preempt_command = Some(dxgk_ddi_preempt_command);
            table.dxgk_ddi_build_paging_buffer = Some(dxgk_ddi_build_paging_buffer);
            table.dxgk_ddi_set_palette = Some(dxgk_ddi_set_palette);
            table.dxgk_ddi_set_pointer_position = Some(dxgk_ddi_set_pointer_position);
            table.dxgk_ddi_set_pointer_shape = Some(dxgk_ddi_set_pointer_shape);
            table.dxgk_ddi_reset_from_timeout = Some(dxgk_ddi_reset_from_timeout);
            table.dxgk_ddi_restart_from_timeout = Some(dxgk_ddi_restart_from_timeout);
            table.dxgk_ddi_escape = Some(dxgk_ddi_escape);
            table.dxgk_ddi_collect_dbg_info = Some(dxgk_ddi_collect_dbg_info);
            table.dxgk_ddi_query_current_fence = Some(dxgk_ddi_query_current_fence);
            table.dxgk_ddi_is_supported_vid_pn = Some(dxgk_ddi_is_supported_vid_pn);
            table.dxgk_ddi_recommend_functional_vid_pn = Some(dxgk_ddi_recommend_functional_vid_pn);
            table.dxgk_ddi_enum_vid_pn_cofunc_modality = Some(dxgk_ddi_enum_vid_pn_cofunc_modality);
            table.dxgk_ddi_set_vid_pn_source_address = Some(dxgk_ddi_set_vid_pn_source_address);
            table.dxgk_ddi_set_vid_pn_source_visibility =
                Some(dxgk_ddi_set_vid_pn_source_visibility);
            table.dxgk_ddi_commit_vid_pn = Some(dxgk_ddi_commit_vid_pn);
            table.dxgk_ddi_update_active_vid_pn_present_path =
                Some(dxgk_ddi_update_active_vid_pn_present_path);
            table.dxgk_ddi_recommend_monitor_modes = Some(dxgk_ddi_recommend_monitor_modes);
            table.dxgk_ddi_recommend_vid_pn_topology = Some(dxgk_ddi_recommend_vid_pn_topology);
            table.dxgk_ddi_get_scan_line = Some(dxgk_ddi_get_scan_line);
            table.dxgk_ddi_control_interrupt = Some(dxgk_ddi_control_interrupt);
            table.dxgk_ddi_destroy_device = Some(dxgk_ddi_destroy_device);
            table.dxgk_ddi_open_allocation = Some(dxgk_ddi_open_allocation);
            table.dxgk_ddi_close_allocation = Some(dxgk_ddi_close_allocation);
            table.dxgk_ddi_render = Some(dxgk_ddi_render);
            table.dxgk_ddi_present = Some(dxgk_ddi_present);
            table.dxgk_ddi_create_context = Some(dxgk_ddi_create_context);
            table.dxgk_ddi_destroy_context = Some(dxgk_ddi_destroy_context);
            table.dxgk_ddi_query_vid_pn_hw_capability = Some(dxgk_ddi_query_vid_pn_hw_capability);
            table.dxgk_ddi_query_dependent_engine_group =
                Some(dxgk_ddi_query_dependent_engine_group);
            table.dxgk_ddi_query_engine_status = Some(dxgk_ddi_query_engine_status);
            table.dxgk_ddi_reset_engine = Some(dxgk_ddi_reset_engine);
            table.dxgk_ddi_stop_device_and_release_post_display_ownership =
                Some(dxgk_ddi_stop_device_and_release_post_display_ownership);
            table.dxgk_ddi_system_display_enable = Some(dxgk_ddi_system_display_enable);
            table.dxgk_ddi_system_display_write = Some(dxgk_ddi_system_display_write);
            // SchedulingCaps.CancelCommandAware is clear (0x4f). Stock
            // leaves slot 0x270 empty. CancelCommand carries byte ranges,
            // not node/engine ordinals or a submitted fence to retire.
            table.dxgk_ddi_notify_surprise_removal = Some(dxgk_ddi_notify_surprise_removal);
            table.dxgk_ddi_get_node_metadata = Some(dxgk_ddi_get_node_metadata);
            table.dxgk_ddi_control_interrupt2 = Some(dxgk_ddi_control_interrupt2);
            table.dxgk_ddi_calibrate_gpu_clock = Some(dxgk_ddi_calibrate_gpu_clock);
            table.dxgk_ddi_submit_command_virtual = Some(dxgk_ddi_submit_command_virtual);
            table.dxgk_ddi_set_root_page_table = Some(dxgk_ddi_set_root_page_table);
            table.dxgk_ddi_get_root_page_table_size = Some(dxgk_ddi_get_root_page_table_size);
            table.dxgk_ddi_map_cpu_host_aperture = Some(dxgk_ddi_map_cpu_host_aperture);
            table.dxgk_ddi_unmap_cpu_host_aperture = Some(dxgk_ddi_unmap_cpu_host_aperture);
            table.dxgk_ddi_create_process = Some(dxgk_ddi_create_process);
            table.dxgk_ddi_destroy_process = Some(dxgk_ddi_destroy_process);
            table.dxgk_ddi_set_stable_power_state = Some(dxgk_ddi_set_stable_power_state);
            table.dxgk_ddi_set_vid_pn_source_address_mpo3 =
                Some(dxgk_ddi_set_vid_pn_source_address_mpo3);
            table.dxgk_ddi_create_hw_context = Some(dxgk_ddi_create_hw_context);
            table.dxgk_ddi_destroy_hw_context = Some(dxgk_ddi_destroy_hw_context);
            table.dxgk_ddi_create_hw_queue = Some(dxgk_ddi_create_hw_queue);
            table.dxgk_ddi_destroy_hw_queue = Some(dxgk_ddi_destroy_hw_queue);
            table.dxgk_ddi_submit_command_to_hw_queue = Some(dxgk_ddi_submit_command_to_hw_queue);
            table.dxgk_ddi_reset_hw_engine = Some(dxgk_ddi_reset_hw_engine);
            table.dxgk_ddi_set_timings_from_vid_pn = Some(dxgk_ddi_set_timings_from_vid_pn);
            table.dxgk_ddi_set_target_gamma = Some(dxgk_ddi_set_target_gamma);
            table.dxgk_ddi_set_target_content_type = Some(dxgk_ddi_set_target_content_type);
            table.dxgk_ddi_set_target_analog_copy_protection =
                Some(dxgk_ddi_set_target_analog_copy_protection);
            table.dxgk_ddi_set_target_adjusted_colorimetry =
                Some(dxgk_ddi_set_target_adjusted_colorimetry);
            table.dxgk_ddi_display_detect_control = Some(dxgk_ddi_display_detect_control);
            table.dxgk_ddi_query_connection_change = Some(dxgk_ddi_query_connection_change);
            table.dxgk_ddi_exchange_pre_start_info = Some(dxgk_ddi_exchange_pre_start_info);
            table.dxgk_ddi_signal_monitored_fence = Some(dxgk_ddi_signal_monitored_fence);
            table.dxgk_ddi_present_to_hw_queue = Some(dxgk_ddi_present_to_hw_queue);
            table.dxgk_ddi_control_interrupt3 = Some(dxgk_ddi_control_interrupt3);
            table.dxgk_ddi_notify_acpi_event = Some(dxgk_ddi_notify_acpi_event);
            table.dxgk_ddi_query_interface = Some(dxgk_ddi_query_interface);
            table.dxgk_ddi_control_etw_logging = Some(dxgk_ddi_control_etw_logging);
            table.dxgk_ddi_stop_capture = Some(dxgk_ddi_stop_capture);
            table.dxgk_ddi_format_history_buffer = Some(dxgk_ddi_format_history_buffer);
            table.dxgk_ddi_set_video_protected_region = Some(dxgk_ddi_set_video_protected_region);
            table.dxgk_ddi_check_multi_plane_overlay_support3 =
                Some(dxgk_ddi_check_multi_plane_overlay_support3);
            table.dxgk_ddi_post_multi_plane_overlay_present =
                Some(dxgk_ddi_post_multi_plane_overlay_present);
            table.dxgk_ddi_create_periodic_frame_notification =
                Some(dxgk_ddi_create_periodic_frame_notification);
            table.dxgk_ddi_destroy_periodic_frame_notification =
                Some(dxgk_ddi_destroy_periodic_frame_notification);
            table.dxgk_ddi_collect_diagnostic_info = Some(dxgk_ddi_collect_diagnostic_info);
            table.dxgk_ddi_get_multi_plane_overlay_caps =
                Some(dxgk_ddi_get_multi_plane_overlay_caps);
            table.dxgk_ddi_get_post_composition_caps = Some(dxgk_ddi_get_post_composition_caps);
        }
    }
}

/// Sends an internal IOCTL to `\Device\DxgKrnl` requesting the 8-byte `pfnDxgkInitialize` pointer.
unsafe fn query_dxgkrnl_init_fn(
    dev_obj: *mut DeviceObject,
    ioctl_code: u32,
) -> Result<DxgkInitializeFn, NtStatus> {
    let mut pfn_raw: usize = 0;
    let mut event = KEvent::zeroed();
    let mut iosb = IoStatusBlock::default();
    unsafe { KeInitializeEvent(&mut event, 0, 0) };

    let irp = unsafe {
        IoBuildDeviceIoControlRequest(
            ioctl_code,
            dev_obj,
            core::ptr::null_mut(),
            0,
            (&mut pfn_raw as *mut usize).cast::<c_void>(),
            size_of::<usize>() as u32,
            1, // InternalDeviceIoControl
            &mut event,
            &mut iosb,
        )
    };
    if irp.is_null() {
        return Err(NtStatus::INSUFFICIENT_RESOURCES);
    }

    let call_st = unsafe { IofCallDriver(dev_obj, irp) };
    let final_st = if call_st == NtStatus::PENDING.raw() {
        unsafe {
            KeWaitForSingleObject(
                (&mut event as *mut KEvent).cast(),
                0,
                0,
                0,
                core::ptr::null(),
            );
        }
        NtStatus(iosb.status)
    } else {
        NtStatus(call_st)
    };

    if !final_st.is_success() {
        return Err(final_st);
    }
    if pfn_raw == 0 {
        return Err(NtStatus::UNSUCCESSFUL);
    }
    Ok(unsafe { core::mem::transmute::<usize, DxgkInitializeFn>(pfn_raw) })
}

/// Exact REA-verified `displib!DxgkInitialize` sequence (`0x1400e2b1c`).
pub unsafe fn dxgk_initialize(
    driver_object: *mut DriverObject,
    registry_path: *const UnicodeString,
    init_data: *mut DriverInitializationData,
) -> NtStatus {
    if driver_object.is_null() || registry_path.is_null() || init_data.is_null() {
        return NtStatus::INVALID_PARAMETER;
    }
    let version = unsafe { (*init_data).version };
    if !is_supported_dxgk_interface_version(version) {
        return NtStatus::REVISION_MISMATCH;
    }

    const DXGKRNL_NAME: [u16; 16] = [
        b'\\' as u16,
        b'D' as u16,
        b'e' as u16,
        b'v' as u16,
        b'i' as u16,
        b'c' as u16,
        b'e' as u16,
        b'\\' as u16,
        b'D' as u16,
        b'x' as u16,
        b'g' as u16,
        b'K' as u16,
        b'r' as u16,
        b'n' as u16,
        b'l' as u16,
        0,
    ];

    let mut dev_name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut dev_name, DXGKRNL_NAME.as_ptr()) };

    let mut file_obj: *mut FileObject = core::ptr::null_mut();
    let mut dev_obj: *mut DeviceObject = core::ptr::null_mut();
    let st = unsafe {
        IoGetDeviceObjectPointer(
            &dev_name,
            0xC000_0000, // GENERIC_READ | GENERIC_WRITE
            &mut file_obj,
            &mut dev_obj,
        )
    };
    if st < 0 || dev_obj.is_null() {
        return NtStatus(st);
    }

    let pfn_res = match unsafe { query_dxgkrnl_init_fn(dev_obj, IOCTL_DXGK_INITIALIZE_V2) } {
        Err(NtStatus::INVALID_DEVICE_REQUEST) => unsafe {
            query_dxgkrnl_init_fn(dev_obj, IOCTL_DXGK_INITIALIZE_V1)
        },
        other => other,
    };

    unsafe { ObfDereferenceObject(file_obj.cast()) };

    match pfn_res {
        Ok(pfn) => NtStatus(unsafe { pfn(driver_object, registry_path, init_data) }),
        Err(err) => err,
    }
}

/// Allocates `DriverInitializationData` in NonPagedPool, populates it, runs `dxgk_initialize`,
/// hooks `\Device\NvAdminDevice`, and frees the init table.
pub unsafe fn initialize_miniport_driver(
    driver_object: *mut DriverObject,
    registry_path: *const UnicodeString,
) -> NtStatus {
    unsafe { klog::init() };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<DriverInitializationData>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        return NtStatus::INSUFFICIENT_RESOURCES;
    }

    let init_data = raw.cast::<DriverInitializationData>();
    unsafe { DriverInitializationData::init_in_place(init_data) };
    let ddi_ver = unsafe { (*init_data).version };
    let status = unsafe { dxgk_initialize(driver_object, registry_path, init_data) };
    klog::record(
        b"DxgkInit",
        u64::from(ddi_ver),
        u64::from(status.raw() as u32),
        0,
        0,
    );
    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            DPFLTR_ERROR_LEVEL,
            c"[nvdriver_wddm] DriverEntry DxgkInitialize(ver=0x%x) -> 0x%08x\n"
                .as_ptr()
                .cast(),
            DXGKDDI_INTERFACE_VERSION_WDDM2_0,
            status.raw() as u32,
        );
    }
    unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
    if status.is_success() {
        let hook_st = unsafe { hook_major_functions(driver_object) };
        klog::record(b"HookMJ", u64::from(hook_st.raw() as u32), 0, 0, 0);
    }
    status
}

unsafe extern "system" fn dxgk_ddi_add_device(
    physical_device_object: *mut DeviceObject,
    miniport_device_context: *mut Pvoid,
) -> NtStatusRaw {
    if physical_device_object.is_null() || miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }

    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmAdapterContext>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }

    let ctx = raw.cast::<WddmAdapterContext>();
    unsafe {
        core::ptr::write_bytes(ctx, 0, 1);
        let c = &mut *ctx;
        c.physical_device_object = physical_device_object;
        c.dxgk_interface = DxgkInterface::empty();
        c.state_lock = SpinLock::uninit();
        c.state_lock.init();
        c.bar0_map = MappedBar0::unmapped();
        c.bar1_pa = 0;
        c.bar1_size = 0;
        c.d3d_q = [PendingD3dSub::zeroed(); 256];
        c.d3d_q_head = AtomicU32::new(0);
        c.d3d_q_tail = AtomicU32::new(0);
        c.gsp_session = GspRuntimeSession::alloc_uninit();
        c.hw_exec = HwExecManager::alloc_uninit();
        c.adapter = GpuAdapter::new_added();
        c.rm_server.init_zeroed();
        c.wddm_state.init_zeroed();
        c.display.init_zeroed();
        *miniport_device_context = raw;
    }
    LIVE_ADAPTER_COUNT.fetch_add(1, Ordering::AcqRel);
    let admin_st = unsafe { ensure_admin_device_created() };
    klog::record(b"AddDevice", u64::from(admin_st.raw() as u32), 0, 0, 0);
    NtStatus::SUCCESS.raw()
}

/// Records the GPU's PCI config state (Vendor/Device, Command/Status, PM cap offset, PMCSR)
/// via `DxgkCbReadDeviceSpace` and returns it. `a=0xffffffffffffffff` means config space was
/// unreadable.
#[inline(never)]
fn log_pci_cfg(tag: &[u8], ctx: &WddmAdapterContext) -> Option<PciCfgSnapshot> {
    let snap = unsafe {
        read_pci_cfg_snapshot(
            ctx.dxgk_interface.dxgk_cb_read_device_space,
            ctx.dxgk_interface.device_handle,
        )
    };
    match snap {
        Some(s) => klog::record(
            tag,
            u64::from(s.vendor_device),
            u64::from(s.command_status),
            u64::from(s.pm_cap_offset),
            u64::from(s.pmcsr),
        ),
        None => klog::record(tag, u64::MAX, 0, 0, 0),
    }
    snap
}

/// If config space is readable but PCI Command Memory Space Enable (bit 1) is clear, sets it
/// through `DxgkCbWriteDeviceSpace` and logs `PrbMemEn` (`a` = write NTSTATUS, `b` = old
/// Command, `c` = new Command) followed by a `PrbCfgM` re-read.
///
/// Observed live on an RTX 5090 behind a USB4/TB5 bridge: `PrbCfg b=0x00100404` (bus master
/// on, memory decode off, PMCSR D0), so every BAR0 read returned all-ones.
#[inline(never)]
fn ensure_memory_decode(ctx: &WddmAdapterContext, snap: Option<PciCfgSnapshot>) {
    let Some(s) = snap else {
        return;
    };
    let Some(new_cmd) = pci_cfg::memory_decode_fix(s.command_status) else {
        return;
    };
    let old_cmd = (s.command_status & 0xffff) as u16;
    let st = unsafe {
        write_pci_command(
            ctx.dxgk_interface.dxgk_cb_write_device_space,
            ctx.dxgk_interface.device_handle,
            new_cmd,
        )
    };
    klog::record(
        b"PrbMemEn",
        u64::from(st as u32),
        u64::from(old_cmd),
        u64::from(new_cmd),
        0,
    );
    let _ = log_pci_cfg(b"PrbCfgM", ctx);
}

/// Probes BAR0 and, when the GPU answers all-ones (`INSUFFICIENT_RESOURCES` = `0x1a`), records
/// why and tries to recover instead of failing immediately:
///
/// 1. `PrbCfg`: PCI config snapshot (is the function present, is Memory Space enabled, D-state);
///    if Memory Space Enable is clear, set it (`PrbMemEn`, `PrbCfgM`).
/// 2. Polls `PMC_BOOT_0` every 50 ms for up to 1 s (`PrbPoll`), then re-probes.
/// 3. One sanctioned `pci.sys` reset via `try_function_level_reset` (`PrbRst`), BAR0 remap,
///    `PrbCfg2` snapshot, final re-probe.
///
/// Motivation: bare-metal RTX 5090 behind a USB4/Thunderbolt 5 eGPU enclosure (hot-plugged,
/// not POSTed by system firmware) reaches `DxgkDdiStartDevice` with BAR0 returning
/// `0xffffffff`, while the VFIO bring-up path always received a host-prepared device.
///
/// # Safety
/// Must be called from `DxgkDdiStartDevice` at `PASSIVE_LEVEL` with `ctx.bar0_map` mapped and
/// `ctx.dxgk_interface` populated.
#[inline(never)]
unsafe fn probe_with_recovery(
    ctx: &mut WddmAdapterContext,
    bar0: PciResourceBar,
    bar1: PciResourceBar,
    bar2: PciResourceBar,
) -> Result<ProbedIdentity, nv_win_abi::NvStatus> {
    let first = ctx
        .adapter
        .start_with_bars_mmio(bar0, bar1, bar2, &ctx.bar0_map);
    match first {
        Ok(_) => return first,
        Err(e) if e != nv_win_abi::NvStatus::INSUFFICIENT_RESOURCES => return first,
        Err(_) => {}
    }

    // Step 1: explain the all-ones read, and re-enable MMIO decoding if it is off.
    let snap = log_pci_cfg(b"PrbCfg", ctx);
    ensure_memory_decode(ctx, snap);

    // Step 2: give a freshly hot-plugged device time to start decoding MMIO.
    let wait_50ms: i64 = -500_000;
    let mut polls: u32 = 0;
    while polls < 20 {
        unsafe { KeDelayExecutionThread(0, 0, &wait_50ms) };
        polls += 1;
        if ctx.bar0_map.read32(NV_PMC_BOOT_0) != u32::MAX {
            break;
        }
    }
    klog::record(
        b"PrbPoll",
        u64::from(polls),
        u64::from(ctx.bar0_map.read32(NV_PMC_BOOT_0)),
        0,
        0,
    );
    if let Ok(id) = ctx
        .adapter
        .start_with_bars_mmio(bar0, bar1, bar2, &ctx.bar0_map)
    {
        return Ok(id);
    }

    // Step 3: one sanctioned pci.sys reset (pci.sys saves/restores config and BARs).
    klog::record(b"PrbRst", 0, 0, 0, 0);
    unsafe { ctx.bar0_map.unmap() };
    let rst = unsafe { try_function_level_reset(ctx.physical_device_object) };
    klog::record(b"PrbRstSt", u64::from(rst as u32), 0, 0, 0);
    let wait_250ms: i64 = -2_500_000;
    unsafe { KeDelayExecutionThread(0, 0, &wait_250ms) };
    let Some(remapped) = (unsafe { MappedBar0::map(bar0) }) else {
        return Err(nv_win_abi::NvStatus::INSUFFICIENT_RESOURCES);
    };
    ctx.bar0_map = remapped;
    let snap2 = log_pci_cfg(b"PrbCfg2", ctx);
    ensure_memory_decode(ctx, snap2);
    ctx.adapter
        .start_with_bars_mmio(bar0, bar1, bar2, &ctx.bar0_map)
}

unsafe extern "system" fn dxgk_ddi_start_device(
    miniport_device_context: Pvoid,
    dxgk_start_info: *const DxgkStartInfo,
    dxgk_interface: *const DxgkInterface,
    number_of_video_present_sources: *mut u32,
    number_of_children: *mut u32,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || dxgk_interface.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }

    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    ctx.dxgk_interface = unsafe { *dxgk_interface };
    if !dxgk_start_info.is_null() {
        let si = unsafe { &*dxgk_start_info };
        ctx.adapter_luid =
            (u64::from(si.adapter_luid_high as u32) << 32) | u64::from(si.adapter_luid_low);
    }
    for f in &LAST_NOTIFIED_NODE_FENCE {
        f.store(0, Ordering::Release);
    }
    for f in &PENDING_PREEMPT_FENCE {
        f.store(0, Ordering::Release);
    }
    for f in &PENDING_PREEMPT_ENG {
        f.store(0, Ordering::Release);
    }
    for f in &D3D_Q_NODE_CNT {
        f.store(0, Ordering::Release);
    }
    for f in &LAST_SUBMITTED_NODE_FENCE {
        f.store(0, Ordering::Release);
    }
    for f in &LAST_PREEMPTED_NODE_FENCE {
        f.store(0, Ordering::Release);
    }
    for f in &ctx.last_completed_fence {
        f.store(0, Ordering::Release);
    }
    ctx.gp_sequences.fill(0);
    ctx.d3d_q_head.store(0, Ordering::Release);
    ctx.d3d_q_tail.store(0, Ordering::Release);
    ctx.gsp_lock.store(0, Ordering::Release);
    ctx.rm_server.init_zeroed();
    // Snapshot once at PASSIVE_LEVEL, outside the RM and hardware locks.
    // 621.01 0x1401cbf20 and 0x1400fac60. The WDK all-groups query
    // supplies the sum of active masks without restricting it to group 0.
    let processors = unsafe { crate::nt::KeQueryActiveProcessorCountEx(u16::MAX) };
    let cr4: u64;
    // SAFETY: read only the current processor's OSFXSR state.
    unsafe { core::arch::asm!("mov {}, cr4",out(reg) cr4,options(nomem,nostack,preserves_flags)) };
    let cpu = cpu_sample::capture(processors, cr4 & 0x200 != 0, || {
        let mut frequency = 0i64;
        let ticks = unsafe { crate::nt::KeQueryPerformanceCounter(&mut frequency) };
        (ticks as u64, frequency as u64)
    });
    ctx.rm_server.set_cpu_info(cpu);

    // Query translated PCI BAR resources via `DXGKRNL_INTERFACE::DxgkCbGetDeviceInformation` (`+0x18`).
    let mut dev_info = DxgkDeviceInfo {
        miniport_device_context: core::ptr::null_mut(),
        physical_device_object: core::ptr::null_mut(),
        device_registry_path: UnicodeString::empty(),
        translated_resource_list: core::ptr::null(),
        system_memory_size: 0,
        highest_physical_address: 0,
        agp_aperture_base: 0,
        agp_aperture_size: 0,
        docking_state: 0,
        _pad: 0,
    };
    if let Some(get_info) = ctx.dxgk_interface.dxgk_cb_get_device_information {
        let st = unsafe { get_info(ctx.dxgk_interface.device_handle, &mut dev_info) };
        klog::record(
            b"GetDevInf",
            u64::from(st as u32),
            dev_info.translated_resource_list as u64,
            0,
            0,
        );
        if st < 0 {
            return st;
        }
    }

    ctx.rm_server.system_memory_bytes = dev_info.system_memory_size;
    let (bar0, bar1, bar2) =
        unsafe { extract_all_bars_from_cm_resource_list(dev_info.translated_resource_list) };
    klog::record_u64x2(b"StartBAR0", bar0.physical_address, bar0.size);
    ctx.bar1_pa = bar1.physical_address;
    ctx.bar1_size = bar1.size;
    klog::record_u64x2(b"StartBAR1", bar1.physical_address, bar1.size);
    klog::record_u64x2(b"StartBAR2", bar2.physical_address, bar2.size);
    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            DPFLTR_ERROR_LEVEL,
            c"[nvdriver_wddm] StartDevice BAR0=0x%llx(0x%llx) BAR1=0x%llx(0x%llx) BAR2=0x%llx(0x%llx)\n"
                .as_ptr()
                .cast(),
            bar0.physical_address,
            bar0.size,
            bar1.physical_address,
            bar1.size,
            bar2.physical_address,
            bar2.size,
        );
    }
    let Some(mapped) = (unsafe { MappedBar0::map(bar0) }) else {
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    };
    ctx.bar0_map = mapped;

    let identity = match unsafe { probe_with_recovery(ctx, bar0, bar1, bar2) } {
        Ok(id) => id,
        Err(nv_err) => {
            klog::record(b"ProbeErr", u64::from(nv_err.0), 0, 0, 0);
            unsafe {
                DbgPrintEx(
                    DPFLTR_IHVVIDEO_ID,
                    DPFLTR_ERROR_LEVEL,
                    c"[nvdriver_wddm] StartDevice probe failed nv=0x%x\n"
                        .as_ptr()
                        .cast(),
                    nv_err.0,
                );
                ctx.bar0_map.unmap();
            }
            return NtStatus::from_nv_status(nv_err).raw();
        }
    };

    klog::record(
        b"ProbeOK",
        u64::from(identity.boot0),
        u64::from(identity.boot42),
        u64::from(identity.boot_id.chip_id),
        u64::from(identity.arch_family as u32),
    );

    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            DPFLTR_ERROR_LEVEL,
            c"[nvdriver_wddm] StartDevice probed boot0=0x%08x boot42=0x%08x chip_id=0x%x arch=%u\n"
                .as_ptr()
                .cast(),
            identity.boot0,
            identity.boot42,
            identity.boot_id.chip_id,
            identity.arch_family as u32,
        );
    }

    // Attempt live DriverStore GSP-RM boot (coherent DMA + FSP CoT + WPR2 + LibOS3 + R620 MCTP).
    // Pre-GSP GPUs or unstaged environments cleanly fall back to local RmServer mode.
    if !ctx.gsp_session.is_null() {
        let mut sbr_restart_pending = false;
        if identity.arch_family == nv_win_core::gpu::chip_arch::ArchFamily::Blackwell2 {
            // Wait up to 6 seconds for FSP GFW/ROM boot to finish (`THERM_FSP_BOOT_COMPLETE == 0xff`).
            // Right after a PCIe Secondary Bus Reset, FSP temporarily holds `WPR2_LO=0, WPR2_HI=0x0e00`
            // until FSP boot completes and clears WPR2 to `0x7ffffe00..0x0`.
            let mut waited_ms: u32 = 0;
            let mut fsp_done = ctx
                .bar0_map
                .read32(nv_win_core::gpu::fsp::THERM_FSP_BOOT_COMPLETE);
            let wait_50ms: i64 = -500_000;
            while (fsp_done & 0xff) != nv_win_core::gpu::fsp::FSP_BOOT_SUCCESS && waited_ms < 6_000
            {
                unsafe { crate::nt::KeDelayExecutionThread(0, 0, &wait_50ms) };
                waited_ms += 50;
                fsp_done = ctx
                    .bar0_map
                    .read32(nv_win_core::gpu::fsp::THERM_FSP_BOOT_COMPLETE);
            }
            let wpr_lo = ctx
                .bar0_map
                .read32(nv_win_core::gpu::gsp_boot::NV_PFB_PRI_MMU_WPR2_ADDR_LO);
            let wpr_hi = ctx
                .bar0_map
                .read32(nv_win_core::gpu::gsp_boot::NV_PFB_PRI_MMU_WPR2_ADDR_HI);
            klog::record(
                b"FspWait",
                u64::from(waited_ms),
                u64::from(fsp_done),
                u64::from(wpr_lo),
                u64::from(wpr_hi),
            );

            // If FSP boot is complete AND WPR2 is still latched from a prior abnormal GSP shutdown,
            // invoke Windows `pci.sys`'s sanctioned `GUID_DEVICE_RESET_INTERFACE_STANDARD` V2 reset
            // to clear WPR2 cleanly without rebooting the VM.
            if (fsp_done & 0xff) == nv_win_core::gpu::fsp::FSP_BOOT_SUCCESS
                && nv_win_core::gpu::gsp_boot::is_wpr2_up(&ctx.bar0_map)
            {
                klog::record(b"FlrTrig", u64::from(wpr_lo), u64::from(wpr_hi), 0, 0);
                unsafe { ctx.bar0_map.unmap() };
                let flr_st = unsafe { try_function_level_reset(ctx.physical_device_object) };
                if flr_st == crate::nt::STATUS_PENDING {
                    // Async `SecondaryBusReset` causes Windows PnP to immediately Stop/Remove/Start
                    // this device stack onto the freshly reset GPU; skip GSP boot on the dying instance.
                    klog::record(b"FlrPend", u64::from(flr_st as u32), 0, 0, 0);
                    sbr_restart_pending = true;
                } else {
                    let wait_250ms: i64 = -2_500_000;
                    unsafe { crate::nt::KeDelayExecutionThread(0, 0, &wait_250ms) };
                    if let Some(remapped) = unsafe { MappedBar0::map(bar0) } {
                        ctx.bar0_map = remapped;
                        let mut post_ms: u32 = 0;
                        let mut post_fsp = ctx
                            .bar0_map
                            .read32(nv_win_core::gpu::fsp::THERM_FSP_BOOT_COMPLETE);
                        while (post_fsp & 0xff) != nv_win_core::gpu::fsp::FSP_BOOT_SUCCESS
                            && post_ms < 6_000
                        {
                            unsafe { crate::nt::KeDelayExecutionThread(0, 0, &wait_50ms) };
                            post_ms += 50;
                            post_fsp = ctx
                                .bar0_map
                                .read32(nv_win_core::gpu::fsp::THERM_FSP_BOOT_COMPLETE);
                        }
                        klog::record(
                            b"FlrPost",
                            u64::from(flr_st as u32),
                            u64::from(post_fsp),
                            u64::from(
                                ctx.bar0_map.read32(
                                    nv_win_core::gpu::gsp_boot::NV_PFB_PRI_MMU_WPR2_ADDR_LO,
                                ),
                            ),
                            u64::from(
                                ctx.bar0_map.read32(
                                    nv_win_core::gpu::gsp_boot::NV_PFB_PRI_MMU_WPR2_ADDR_HI,
                                ),
                            ),
                        );
                    }
                }
            }
        }
        if !sbr_restart_pending {
            let pci_bus = if !dev_info.translated_resource_list.is_null() {
                let rl = unsafe { &*dev_info.translated_resource_list };
                if rl.count > 0 {
                    rl.list[0].bus_number
                } else {
                    0
                }
            } else {
                0
            };
            if pci_bus != 0 {
                ctx.rm_server.set_gpu_id(pci_bus << 8);
            }
            let gsp = unsafe { &mut *ctx.gsp_session };
            let mut gsp_res = unsafe {
                gsp.try_start_live(&mut ctx.bar0_map, identity, bar0, bar1, bar2, pci_bus)
            };
            // If GSP boot failed (e.g. prior FECS/GR fault left GPU dirty even with WPR2 clear),
            // trigger sanctioned PCIe FLR/SBR via pci.sys and retry GSP boot once.
            if !gsp.ready && gsp_res.is_err() {
                klog::record(b"GspFlr", 1, 0, 0, 0);
                unsafe { ctx.bar0_map.unmap() };
                let flr_st = unsafe { try_function_level_reset(ctx.physical_device_object) };
                if flr_st == crate::nt::STATUS_PENDING {
                    klog::record(b"FlrPend", u64::from(flr_st as u32), 1, 0, 0);
                } else {
                    let wait_250ms: i64 = -2_500_000;
                    let wait_50ms: i64 = -500_000;
                    unsafe { crate::nt::KeDelayExecutionThread(0, 0, &wait_250ms) };
                    if let Some(remapped) = unsafe { MappedBar0::map(bar0) } {
                        ctx.bar0_map = remapped;
                        let mut post_ms: u32 = 0;
                        while (ctx
                            .bar0_map
                            .read32(nv_win_core::gpu::fsp::THERM_FSP_BOOT_COMPLETE)
                            & 0xff)
                            != nv_win_core::gpu::fsp::FSP_BOOT_SUCCESS
                            && post_ms < 6_000
                        {
                            unsafe { crate::nt::KeDelayExecutionThread(0, 0, &wait_50ms) };
                            post_ms += 50;
                        }
                        gsp_res = unsafe {
                            gsp.try_start_live(
                                &mut ctx.bar0_map,
                                identity,
                                bar0,
                                bar1,
                                bar2,
                                pci_bus,
                            )
                        };
                    }
                }
            }
            if gsp.ready && gsp.static_info.fb_length != 0 {
                ctx.rm_server.set_vram_total(gsp.static_info.fb_length);
            }
            // PASSIVE_LEVEL, after the internal subdevice has been negotiated
            // and before publishing this adapter to the admin interface.
            if gsp.ready && identity.gsp_abi == nv_win_core::gpu::gsp_rpc::GspAbiVersion::R620 {
                let mut last_cmd = 0;
                let status = ctx.rm_server.engines.discover(|cmd, p| {
                    last_cmd = cmd;
                    gsp.forward_rm_control_live(&mut ctx.bar0_map, cmd, p)
                });
                gsp.r620_engines = Some(ctx.rm_server.engines);
                if status != nv_win_abi::NvStatus::OK {
                    klog::record(b"EngQuery", u64::from(status.0), u64::from(last_cmd), 0, 0);
                }
            }
            // Ensure GB202 BAR1 is in PHYSICAL VID_MEM mode (base 0) so CPU BAR1 writes
            // (D3DKMTLock2 on Segment 1) land 1:1 at the exact VRAM offset mapped by GPU PTEs.
            let b1_lo_before = ctx.bar0_map.read32(0x00b8_0f60);
            if gsp.ready && b1_lo_before != u32::MAX && (b1_lo_before & 0x200) != 0 {
                ctx.bar0_map.write32(0x00b8_0f60, 0);
                ctx.bar0_map.write32(0x00b8_0f64, 0);
                let mut spins = 0u32;
                while (ctx.bar0_map.read32(0x00b8_0f60) & 0x3) != 0 && spins < 10_000 {
                    core::hint::spin_loop();
                    spins += 1;
                }
            }
            let b1_lo_after = ctx.bar0_map.read32(0x00b8_0f60);
            let (mut b1_orig, mut b1_rd) = (0u32, 0u32);
            if gsp.ready && bar1.physical_address != 0 {
                let p = unsafe {
                    crate::nt::MmMapIoSpaceEx(
                        bar1.physical_address + 0x0010_0000,
                        0x1000,
                        crate::nt::PAGE_READWRITE | crate::nt::PAGE_NOCACHE,
                    )
                };
                if !p.is_null() {
                    let u = p.cast::<u32>();
                    b1_orig = unsafe { core::ptr::read_volatile(u) };
                    unsafe { core::ptr::write_volatile(u, 0x1234_5678) };
                    b1_rd = unsafe { core::ptr::read_volatile(u) };
                    unsafe { core::ptr::write_volatile(u, b1_orig) };
                    unsafe { crate::nt::MmUnmapIoSpace(p, 0x1000) };
                }
            }
            klog::record(
                b"Bar1Cfg",
                u64::from(b1_lo_before),
                u64::from(b1_lo_after),
                u64::from(b1_orig),
                u64::from(b1_rd),
            );
            klog::record(
                b"GspDone",
                u64::from(gsp.ready),
                u64::from(gsp_res.err().map_or(0u32, |e| e.0)),
                u64::from(pci_bus),
                u64::from(b1_lo_after),
            );
            unsafe {
                DbgPrintEx(
                    DPFLTR_IHVVIDEO_ID,
                    DPFLTR_ERROR_LEVEL,
                    c"[nvdriver_wddm] StartDevice GSP ready=%u res=0x%x\n"
                        .as_ptr()
                        .cast(),
                    u32::from(gsp.ready),
                    gsp_res.err().map_or(0u32, |e| e.0),
                );
            }
        }
    }

    set_active_adapter_ctx(ctx as *mut WddmAdapterContext);
    unsafe { start_hw_completion_poller(ctx) };

    if !number_of_video_present_sources.is_null() {
        unsafe { *number_of_video_present_sources = 1 };
    }
    if !number_of_children.is_null() {
        unsafe { *number_of_children = 1 };
    }
    unsafe { klog::flush_to_file() };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_stop_device(miniport_device_context: Pvoid) -> NtStatusRaw {
    klog::record(b"StopDevice", 0, 0, 0, 0);
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx_ptr = miniport_device_context.cast::<WddmAdapterContext>();
    clear_active_adapter_ctx(ctx_ptr);
    let ctx = unsafe { &mut *ctx_ptr };
    unsafe { stop_hw_completion_poller(ctx) };
    // Leave LAST_NOTIFIED_NODE_FENCE intact until StartDevice resets it.
    for f in &ctx.last_completed_fence {
        f.store(0, Ordering::Release);
    }
    ctx.gp_sequences.fill(0);
    ctx.d3d_q_head.store(0, Ordering::Release);
    ctx.d3d_q_tail.store(0, Ordering::Release);
    if !ctx.hw_exec.is_null() {
        let gsp_opt = if ctx.gsp_session.is_null() {
            None
        } else {
            Some(unsafe { &mut *ctx.gsp_session })
        };
        unsafe { HwExecManager::teardown_and_free(ctx.hw_exec, gsp_opt, &mut ctx.bar0_map) };
        ctx.hw_exec = core::ptr::null_mut();
    }
    if !ctx.gsp_session.is_null() {
        unsafe { (*ctx.gsp_session).stop_live(&mut ctx.bar0_map) };
    }
    ctx.rm_server.engines = nv_win_core::rmapi::engines::EngineInventory::EMPTY;
    ctx.adapter.stop();
    unsafe { ctx.bar0_map.unmap() };
    unsafe { klog::flush_to_file() };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_remove_device(miniport_device_context: Pvoid) -> NtStatusRaw {
    klog::record(b"RemoveDevice", 0, 0, 0, 0);
    unsafe { klog::flush_to_file() };
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx_ptr = miniport_device_context.cast::<WddmAdapterContext>();
    clear_active_adapter_ctx(ctx_ptr);
    let ctx = unsafe { &mut *ctx_ptr };
    unsafe { stop_hw_completion_poller(ctx) };
    if !ctx.hw_exec.is_null() {
        unsafe { HwExecManager::teardown_and_free(ctx.hw_exec, None, &mut ctx.bar0_map) };
        ctx.hw_exec = core::ptr::null_mut();
    }
    if !ctx.gsp_session.is_null() {
        unsafe { GspRuntimeSession::destroy(ctx.gsp_session) };
        ctx.gsp_session = core::ptr::null_mut();
    }
    ctx.adapter.remove();
    unsafe { ctx.bar0_map.unmap() };
    unsafe { ExFreePoolWithTag(miniport_device_context, NVWIN_POOL_TAG) };
    if LIVE_ADAPTER_COUNT.fetch_sub(1, Ordering::AcqRel) == 1 {
        unsafe { destroy_admin_device() };
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_dispatch_io_request(
    _miniport_device_context: Pvoid,
    _vid_pn_source_id: u32,
    _video_request_packet: Pvoid,
) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_query_child_relations(
    miniport_device_context: Pvoid,
    child_relations: Pvoid,
    child_relations_size: u32,
) -> NtStatusRaw {
    // Exact x64 WDK `sizeof(DXGK_CHILD_DESCRIPTOR) == 0x1c` (28 B).
    // `StartDevice` reports `*number_of_children = 1`, so `dxgkrnl` allocates `2 * 0x1c = 0x38` B
    // (1 child descriptor + 1 zero-terminated `TypeUninitialized` sentinel).
    const CHILD_DESC_SIZE: usize = 0x1c;
    if miniport_device_context.is_null()
        || child_relations.is_null()
        || (child_relations_size as usize) < CHILD_DESC_SIZE * 2
    {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let buf = unsafe {
        core::slice::from_raw_parts_mut(child_relations.cast::<u8>(), child_relations_size as usize)
    };
    for b in buf.iter_mut() {
        *b = core::hint::black_box(0);
    }
    // Entry 0: TypeVideoOutput (1), DisplayPortExternal (10), MOA_NONE (1),
    // HpdAwarenessPolled (3), AcpiUid = 0, ChildUid = 0x100.
    buf[0x00..0x04].copy_from_slice(&1u32.to_le_bytes()); // ChildDeviceType = TypeVideoOutput
    buf[0x04..0x08].copy_from_slice(&10u32.to_le_bytes()); // InterfaceTechnology = DisplayPortExternal
    buf[0x08..0x0c].copy_from_slice(&1u32.to_le_bytes()); // MonitorOrientationAwareness = D3DKMDT_MOA_NONE
    buf[0x0c] = 0; // SupportsSdtvModes = FALSE
    buf[0x10..0x14].copy_from_slice(&3u32.to_le_bytes()); // HpdAwareness = HpdAwarenessPolled
    buf[0x14..0x18].copy_from_slice(&0u32.to_le_bytes()); // AcpiUid = 0
    buf[0x18..0x1c].copy_from_slice(&0x100u32.to_le_bytes()); // ChildUid = 0x100
    klog::record(b"ChildRel", u64::from(child_relations_size), 0, 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_child_status(
    miniport_device_context: Pvoid,
    child_status: *mut DxgkChildStatus,
    _non_destructive_only: u8,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || child_status.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &*miniport_device_context.cast::<WddmAdapterContext>() };
    let uid = unsafe { (*child_status).child_uid };
    let connected = ctx
        .display
        .heads
        .iter()
        .any(|h| h.target_uid == uid && h.connected);
    unsafe { (*child_status).value = u8::from(connected) };
    klog::record(b"ChildStat", u64::from(uid), u64::from(connected), 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_device_descriptor(
    miniport_device_context: Pvoid,
    _child_uid: u32,
    descriptor: *mut DxgkDeviceDescriptor,
) -> NtStatusRaw {
    klog::record(b"QDevDesc", u64::from(_child_uid), 0, 0, 0);
    if miniport_device_context.is_null() || descriptor.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &*miniport_device_context.cast::<WddmAdapterContext>() };
    let desc = unsafe { &*descriptor };
    if desc.descriptor_buffer.is_null() || desc.descriptor_length == 0 {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let out = unsafe {
        core::slice::from_raw_parts_mut(
            desc.descriptor_buffer.cast::<u8>(),
            desc.descriptor_length as usize,
        )
    };
    match ctx.display.read_edid(desc.descriptor_offset as usize, out) {
        Ok(_) => NtStatus::SUCCESS.raw(),
        Err(e) => NtStatus::from_nv_status(e).raw(),
    }
}

unsafe extern "system" fn dxgk_ddi_recommend_functional_vid_pn(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    klog::record(b"RecVidPn", 0, 0, 0, 0);
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_is_supported_vid_pn(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgIsSupportedVidPn,
) -> NtStatusRaw {
    klog::record(b"IsSupVPn", 0, 0, 0, 0);
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    unsafe { (*args).is_vid_pn_supported = 1 };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_recommend_monitor_modes(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_enum_vid_pn_cofunc_modality(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_vid_pn_source_address(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSetVidPnSourceAddress,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    NtStatus::from_nv_status(ctx.display.flip_primary(
        arg.vid_pn_source_id,
        arg.primary_segment,
        arg.primary_address,
        1,
        Some(&mut ctx.bar0_map),
    ))
    .raw()
}

unsafe extern "system" fn dxgk_ddi_set_vid_pn_source_address_mpo3(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgSetVidPnSourceAddressMpo3,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    NtStatus::from_nv_status(ctx.display.flip_primary(
        arg.vid_pn_source_id,
        2,
        0,
        arg.plane_count,
        Some(&mut ctx.bar0_map),
    ))
    .raw()
}

unsafe extern "system" fn dxgk_ddi_set_vid_pn_source_visibility(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSetVidPnSourceVisibility,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    NtStatus::from_nv_status(
        ctx.display
            .set_visibility(arg.vid_pn_source_id, arg.visible != 0),
    )
    .raw()
}

unsafe extern "system" fn dxgk_ddi_commit_vid_pn(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
    NtStatus::from_nv_status(ctx.display.commit_mode(0, DisplayMode::UHD_4K_60)).raw()
}

unsafe extern "system" fn dxgk_ddi_update_active_vid_pn_present_path(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_get_scan_line(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgGetScanLine,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &mut *args };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    match ctx.display.get_scanline(arg.vid_pn_target_id) {
        Ok((sl, vb)) => {
            arg.scan_line = sl;
            arg.in_vertical_blank = u8::from(vb);
            NtStatus::SUCCESS.raw()
        }
        Err(e) => NtStatus::from_nv_status(e).raw(),
    }
}

unsafe extern "system" fn dxgk_ddi_control_interrupt2(
    miniport_device_context: Pvoid,
    arg: DxgkArgControlInterrupt2,
) -> NtStatusRaw {
    klog::record(
        b"CtrlInt2",
        arg.interrupt_type as u64,
        arg.interrupt_state as u64,
        0,
        0,
    );
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let enable = arg.interrupt_state != 0;
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let _ = ctx.display.control_vsync(0, enable);
    NtStatus::from_nv_status(ctx.wddm_state.control_interrupt(arg.interrupt_type, enable)).raw()
}

unsafe extern "system" fn dxgk_ddi_control_interrupt3(
    miniport_device_context: Pvoid,
    args: *const DxgkArgControlInterrupt3,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let enable = arg.interrupt_state != 0;
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let _ = ctx.display.control_vsync(arg.vid_pn_source_id, enable);
    NtStatus::from_nv_status(ctx.wddm_state.control_interrupt(arg.interrupt_type, enable)).raw()
}

unsafe extern "system" fn dxgk_ddi_set_power_state(
    miniport_device_context: Pvoid,
    _hardware_uid: u32,
    device_power_state: u32,
    _action_type: u32,
) -> NtStatusRaw {
    klog::record(
        b"SetPwr",
        u64::from(_hardware_uid),
        u64::from(device_power_state),
        u64::from(_action_type),
        0,
    );
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    NtStatus::from_nv_status(ctx.wddm_state.set_power_state(device_power_state)).raw()
}

unsafe extern "system" fn dxgk_ddi_reset_device(_miniport_device_context: Pvoid) {}
unsafe extern "system" fn dxgk_ddi_query_dependent_engine_group(
    _miniport_device_context: Pvoid,
    p_args: Pvoid,
) -> NtStatusRaw {
    if !p_args.is_null() {
        let args = unsafe { &mut *p_args.cast::<QueryDependentEngineGroup>() };
        // Our reset path currently handles only the requested node.
        args.dependent_node_ordinal_mask = 1u64.checked_shl(args.node_ordinal).unwrap_or(0);
    }
    NtStatus::SUCCESS.raw()
}
unsafe extern "system" fn dxgk_ddi_query_engine_status(
    _miniport_device_context: Pvoid,
    p_args: Pvoid,
) -> NtStatusRaw {
    if !p_args.is_null() {
        // DXGKARG_QUERYENGINESTATUS: +0x00 NodeOrdinal, +0x04 EngineOrdinal, +0x08 EngineStatus (bit 0 = Responsive)
        let w = p_args.cast::<u32>();
        unsafe { *w.add(2) = 1 };
    }
    NtStatus::SUCCESS.raw()
}
unsafe extern "system" fn dxgk_ddi_reset_engine(
    miniport_device_context: Pvoid,
    p_args: Pvoid,
) -> NtStatusRaw {
    // DXGKARG_RESETENGINE: +0x00 NodeOrdinal, +0x04 EngineOrdinal, +0x08 LastAbortedFenceId
    if !p_args.is_null() {
        let w = p_args.cast::<u32>();
        let node = unsafe { *w.add(0) };
        let eng = unsafe { *w.add(1) };
        let mut last_fence = 0u32;
        if !miniport_device_context.is_null() {
            let ctx = unsafe { &*miniport_device_context.cast::<WddmAdapterContext>() };
            if !ctx.hw_exec.is_null() {
                let hw = unsafe { &*ctx.hw_exec };
                for ch in &hw.channels {
                    if ch.in_use && ch.node_ordinal == node {
                        let sub = ch.submitted_fence.load(Ordering::Acquire);
                        let sem_va = ch.sem_cpu_va.load(Ordering::Acquire);
                        if sem_va != 0 && sub > 0 {
                            unsafe { core::ptr::write_volatile(sem_va as *mut u32, sub) };
                        }
                        ch.notified_fence.fetch_max(sub, Ordering::AcqRel);
                        if sub > last_fence {
                            last_fence = sub;
                        }
                    }
                }
                if (node as usize) < 8 {
                    PENDING_PREEMPT_FENCE[node as usize].store(0, Ordering::Release);
                    let sub_max = LAST_SUBMITTED_NODE_FENCE[node as usize].load(Ordering::Acquire);
                    if sub_max > last_fence {
                        last_fence = sub_max;
                    }
                    if last_fence > 0 {
                        LAST_NOTIFIED_NODE_FENCE[node as usize]
                            .fetch_max(last_fence, Ordering::AcqRel);
                        LAST_PREEMPTED_NODE_FENCE[node as usize]
                            .fetch_max(last_fence, Ordering::AcqRel);
                    }
                }
            }
        }
        unsafe { *w.add(2) = last_fence };
        klog::record(
            b"ResetEng",
            u64::from(node),
            u64::from(eng),
            u64::from(last_fence),
            0,
        );
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_unload() {
    klog::record(b"Unload", 0, 0, 0, 0);
    unsafe { klog::flush_to_file() };
    unsafe { destroy_admin_device() };
}

unsafe extern "system" fn dxgk_ddi_query_adapter_info(
    miniport_device_context: Pvoid,
    query: *mut DxgkArgQueryAdapterInfo,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || query.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &*miniport_device_context.cast::<WddmAdapterContext>() };
    let q = unsafe { &mut *query };
    let status = match QueryAdapterInfoType::from_raw(q.r#type) {
        Some(QueryAdapterInfoType::UmDriverPrivate) => {
            let valid_size = matches!(
                q.output_data_size as usize,
                UMDRIVERPRIVATE_SIZE_621 | UMDRIVERPRIVATE_SIZE_582 | UMDRIVERPRIVATE_COMPACT_SIZE
            );
            if q.output_data.is_null() || !valid_size {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                // Private data is delivered in the output buffer. The full
                // writer at 0x1419560f1 expects zero separate input bytes.
                match fill_umdriver_private_with_inventory(
                    ctx.adapter.identity,
                    1,
                    ctx.rm_server.gpu_id(),
                    ctx.rm_server.cpu_info(),
                    &ctx.rm_server.engines,
                    ctx.rm_server.system_memory_bytes,
                    out,
                ) {
                    Ok(()) => {
                        if out.len() == UMDRIVERPRIVATE_SIZE_621
                            && ctx.adapter.lifecycle == nv_win_core::gpu::AdapterLifecycle::Started
                        {
                            // WDK ntddk.h, 621.01 0x141975c4e. Read once for
                            // the calling thread, never cache on the adapter.
                            // SAFETY: this DDI runs at PASSIVE_LEVEL. The
                            // returned HANDLE is an ID and is never dereferenced.
                            let pid = unsafe { crate::nt::PsGetCurrentProcessId() } as usize as u32;
                            nv_win_core::rmapi::fill_private_empty_process_table(
                                ctx.adapter.identity,
                                pid,
                                out,
                            );
                        }
                        if out.len() >= 0xccb4 && ctx.adapter_luid != 0 {
                            out[0xccac..0xccb4].copy_from_slice(&ctx.adapter_luid.to_le_bytes());
                        }
                        NtStatus::SUCCESS.raw()
                    }
                    Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
                }
            }
        }
        Some(QueryAdapterInfoType::DriverCaps) => {
            if q.output_data.is_null() || q.output_data_size == 0 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                match fill_driver_caps_baseline(out) {
                    Ok(()) => NtStatus::SUCCESS.raw(),
                    Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
                }
            }
        }
        Some(QueryAdapterInfoType::NumPowerComponents) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                unsafe { *q.output_data.cast::<u32>() = 0 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(
            QueryAdapterInfoType::QuerySegment
            | QueryAdapterInfoType::QuerySegment2
            | QueryAdapterInfoType::QuerySegment3
            | QueryAdapterInfoType::QuerySegment4,
        ) => {
            if q.output_data.is_null() || q.output_data_size < 0x28 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                // Save caller-provided pSegmentDescriptor (+0x08) and stride (+0x20) before writing header.
                let desc_ptr = u64::from_le_bytes(out[0x08..0x10].try_into().unwrap()) as *mut u8;
                let in_stride = u64::from_le_bytes(out[0x20..0x28].try_into().unwrap());
                klog::record_u64x2(b"Seg4Arg", desc_ptr as u64, in_stride);
                match fill_query_segment4_header(out) {
                    Ok(()) => {
                        let stride =
                            u64::from_le_bytes(out[0x20..0x28].try_into().unwrap()) as usize;
                        if !desc_ptr.is_null() && stride >= 0x58 {
                            let aperture = nv_win_core::rmapi::coherent_aperture_bytes(
                                ctx.adapter.identity,
                                ctx.rm_server.system_memory_bytes,
                            );
                            let s0 = unsafe { core::slice::from_raw_parts_mut(desc_ptr, stride) };
                            let _ = fill_segment_descriptor4(
                                0,
                                ctx.adapter.bar1.physical_address,
                                ctx.adapter.bar1.size,
                                aperture,
                                s0,
                            );
                            let s1 = unsafe {
                                core::slice::from_raw_parts_mut(desc_ptr.add(stride), stride)
                            };
                            let _ = fill_segment_descriptor4(
                                1,
                                ctx.adapter.bar1.physical_address,
                                ctx.adapter.bar1.size,
                                aperture,
                                s1,
                            );
                        }
                        NtStatus::SUCCESS.raw()
                    }
                    Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
                }
            }
        }
        Some(QueryAdapterInfoType::GpuMmuCaps) => {
            if q.output_data.is_null() || q.output_data_size == 0 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                match fill_gpu_mmu_caps(ctx.adapter.identity, out) {
                    Ok(()) => NtStatus::SUCCESS.raw(),
                    Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
                }
            }
        }
        Some(QueryAdapterInfoType::PageTableLevelDesc) => {
            if q.output_data.is_null() || q.output_data_size < 0x14 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let level_index = if !q.input_data.is_null() && q.input_data_size >= 2 {
                    unsafe { *q.input_data.cast::<u16>() }
                } else {
                    0
                };
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                match fill_page_table_level_desc(level_index, out) {
                    Ok(()) => NtStatus::SUCCESS.raw(),
                    Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
                }
            }
        }
        Some(QueryAdapterInfoType::PhysicalAdapterCaps) => {
            if q.output_data.is_null() || q.output_data_size < 0x14 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                let in_handle = u64::from_le_bytes(out[0x08..0x10].try_into().unwrap());
                let dev_handle = ctx.dxgk_interface.device_handle as u64;
                klog::record_u64x2(b"PhysAdpH", in_handle, dev_handle);
                out.fill(0);
                // +0x00: NumExecutionNodes = 5, +0x02: PagingNodeIndex = 2
                out[0x00..0x02].copy_from_slice(&5u16.to_le_bytes());
                out[0x02..0x04].copy_from_slice(&2u16.to_le_bytes());
                // +0x08: DxgkPhysicalAdapterHandle = DXGKRNL_INTERFACE.DeviceHandle
                out[0x08..0x10].copy_from_slice(&dev_handle.to_le_bytes());
                // +0x10: Flags = GpuMmuSupported (0x2) | MovePagingSupported (0x4) | MultiEngineAware (0x8) = 0xE (stock 0x141952688)
                out[0x10..0x14].copy_from_slice(&0x0eu32.to_le_bytes());
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::DisplayDriverCapsExt) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Exact stock 621.01 DRIVERCAPS_EXT = 0x3 (SecureDisplaySupport | VirtualModeSupport)
                unsafe { *q.output_data.cast::<u32>() = 0x3 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::QueryColorimetryOverrides) => {
            if q.output_data.is_null() || q.output_data_size == 0 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                // Zeroed DXGK_COLORIMETRY signals "no EDID colorimetry overrides".
                out.fill(0);
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::NodePerfData) => {
            if q.output_data.is_null() || q.output_data_size < 0x20 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // DXGK_NODE_PERFDATA: Frequency / MaxFrequency / MaxFrequencyOC (Hz)
                let hz: u64 = 2_407_000_000;
                out[0x00..0x08].copy_from_slice(&hz.to_le_bytes());
                out[0x08..0x10].copy_from_slice(&hz.to_le_bytes());
                out[0x10..0x18].copy_from_slice(&hz.to_le_bytes());
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::AdapterPerfData) => {
            // Packed `#pragma pack(push, 1)` in `d3dkmdt.h:1493..2501` -> `sizeof(DXGK_ADAPTER_PERFDATA) == 0x35`.
            if q.output_data.is_null() || q.output_data_size < 0x35 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let mut temp_deci_c: u32 = 0;
                if !ctx.gsp_session.is_null() {
                    const THERM_BUF_LEN: usize = 0xcfc;
                    let raw = unsafe {
                        ExAllocatePool2(POOL_FLAG_NON_PAGED, THERM_BUF_LEN, NVWIN_POOL_TAG)
                    };
                    if !raw.is_null() {
                        let ctx_mut =
                            unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
                        let scratch = unsafe {
                            core::slice::from_raw_parts_mut(raw.cast::<u8>(), THERM_BUF_LEN)
                        };
                        let _gsp_guard = GspLockGuard::acquire(&ctx_mut.gsp_lock);
                        if !ctx_mut.gsp_session.is_null() {
                            let gsp = unsafe { &mut *ctx_mut.gsp_session };
                            if let Some(t) = unsafe {
                                gsp.query_live_temp_deci_c(&mut ctx_mut.bar0_map, scratch)
                            } {
                                temp_deci_c = t;
                            }
                        }
                        drop(_gsp_guard);
                        unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
                    }
                }
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // DXGK_ADAPTER_PERFDATA (d3dkmdt.h, 0x38 B):
                // +0x00 MemoryFrequency, +0x08 MaxMemoryFrequency, +0x10 MaxMemoryFrequencyOC,
                // +0x28 FanRPM, +0x2c Power (0.1%), +0x30 Temperature (0.1 C)
                let mem_hz: u64 = 14_000_000_000;
                out[0x00..0x08].copy_from_slice(&mem_hz.to_le_bytes());
                out[0x08..0x10].copy_from_slice(&mem_hz.to_le_bytes());
                out[0x10..0x18].copy_from_slice(&mem_hz.to_le_bytes());
                out[0x28..0x2c].copy_from_slice(&0u32.to_le_bytes());
                out[0x2c..0x30].copy_from_slice(&73u32.to_le_bytes());
                out[0x30..0x34].copy_from_slice(&temp_deci_c.to_le_bytes());
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::AdapterPerfDataCaps) => {
            if q.output_data.is_null() || q.output_data_size < 0x1c {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // DXGK_ADAPTER_PERFDATACAPS (d3dkmdt.h, 0x1c B)
                out[0x00..0x08].copy_from_slice(&1_792_000_000_000u64.to_le_bytes());
                out[0x08..0x10].copy_from_slice(&64_000_000_000u64.to_le_bytes());
                out[0x10..0x14].copy_from_slice(&3200u32.to_le_bytes());
                out[0x14..0x18].copy_from_slice(&900u32.to_le_bytes());
                out[0x18..0x1c].copy_from_slice(&880u32.to_le_bytes());
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::GpuVersion) => {
            if q.output_data.is_null() || q.output_data_size < 0x80 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // DXGK_GPUVERSION: BiosVersion[32] (UTF-16LE @ +0x00), GpuArchitecture[32] (@ +0x40)
                for (i, &b) in b"98.02.2E.00.01".iter().enumerate() {
                    out[i * 2] = b;
                }
                for (i, &b) in b"Blackwell (GB202)".iter().enumerate() {
                    out[0x40 + i * 2] = b;
                }
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::PowerComponentInfo) => NtStatus::INVALID_PARAMETER.raw(),
        Some(QueryAdapterInfoType::HistoryBufferPrecision) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let count = (q.output_data_size as usize) / 4;
                let out =
                    unsafe { core::slice::from_raw_parts_mut(q.output_data.cast::<u32>(), count) };
                if nv_win_core::wddm_state::history_precision(out).is_none() {
                    return NtStatus::INVALID_PARAMETER.raw();
                }
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::SegmentMemoryState) => {
            if q.output_data.is_null() || q.output_data_size < 0x10 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // Stock 0x141955e90: zero unusable memory ranges.
                NtStatus::SUCCESS.raw()
            }
        }
        Some(
            QueryAdapterInfoType::IntegratedDisplayDescriptor
            | QueryAdapterInfoType::DisplayIdDescriptor
            | QueryAdapterInfoType::IntegratedDisplayDescriptor2
            | QueryAdapterInfoType::QueryTargetGammaCaps,
        ) => NtStatus::NOT_SUPPORTED.raw(),
        Some(QueryAdapterInfoType::UefiFramebufferRanges) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::FramebufferSaveSize) => {
            if q.output_data.is_null() || q.output_data_size < 8 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                unsafe { *q.output_data.cast::<u64>() = 0 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(
            QueryAdapterInfoType::HardwareReservedRanges
            | QueryAdapterInfoType::HardwareReservedRanges2,
        ) => {
            if q.output_data.is_null() || q.output_data_size < 0x10 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::DeviceTypeCaps) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                unsafe { *q.output_data.cast::<u32>() = 0 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::WddmDeviceCaps) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Match DXGK_DRIVERCAPS.WDDMVersion (DXGKDDI_WDDMv2_6 = 0x2600).
                unsafe { *q.output_data.cast::<u32>() = 0x2600 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::GpupCaps) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Exact stock 0x141952b11: *out = 0x3
                unsafe { *q.output_data.cast::<u32>() = 0x3 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(
            QueryAdapterInfoType::ScanoutCaps
            | QueryAdapterInfoType::IommuCaps
            | QueryAdapterInfoType::UserModeSubmissionCaps
            | QueryAdapterInfoType::DirtyBitTrackingCaps,
        ) => {
            if q.output_data.is_null() || q.output_data_size == 0 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::PhysicalMemoryCaps) => {
            if q.output_data.is_null() || q.output_data_size < 8 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Exact stock 0x141952be9: 49-bit physical address mask (0x1ffffffffffff)
                unsafe { *q.output_data.cast::<u64>() = (1u64 << 49) - 1 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::NativeFenceCaps) => {
            if q.output_data.is_null() || q.output_data_size < 4 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                // Stock 0x141952cfc: MonitoredValueStride = 8 bytes.
                out[0..4].copy_from_slice(&8u32.to_le_bytes());
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::DirtyBitTrackingSegmentCaps) => {
            // Stock 0x141952cd3: STATUS_NOT_IMPLEMENTED when dirty bit tracking is disabled.
            NtStatus::NOT_IMPLEMENTED.raw()
        }
        Some(QueryAdapterInfoType::QueryPagingBufferInfo) => {
            if q.output_data.is_null() || q.output_data_size < 8 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // 621.01 0x141952d55 uses the same size getter as QuerySegment4.
                let out =
                    unsafe { core::slice::from_raw_parts_mut(q.output_data.cast::<u32>(), 2) };
                out[0] = paging::DMA_SIZE;
                out[1] = paging::PRIVATE_SIZE as u32;
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::QuerySegmentCount) => {
            if q.output_data.is_null() || q.output_data_size < 2 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Stock 0x141952da9: 3 memory segments (VRAM, Aperture, SysMem).
                unsafe { *q.output_data.cast::<u16>() = 3 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::QuerySegment5) => {
            if q.output_data.is_null() || q.output_data_size == 0 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                let out = unsafe {
                    core::slice::from_raw_parts_mut(
                        q.output_data.cast::<u8>(),
                        q.output_data_size as usize,
                    )
                };
                out.fill(0);
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::QueryMmuCount) => {
            if q.output_data.is_null() || q.output_data_size < 2 {
                NtStatus::INVALID_PARAMETER.raw()
            } else {
                // Stock 0x141952f34: 0 auxiliary MMUs.
                unsafe { *q.output_data.cast::<u16>() = 0 };
                NtStatus::SUCCESS.raw()
            }
        }
        Some(QueryAdapterInfoType::QueryMmus) => NtStatus::SUCCESS.raw(),
        _ => NtStatus::NOT_SUPPORTED.raw(),
    };
    if status != 0 && q.r#type != 37 {
        klog::record(
            b"QaiErr",
            u64::from(q.r#type),
            u64::from(q.output_data_size),
            u64::from(status as u32),
            0,
        );
    }
    if q.r#type != 24 && q.r#type != 25 {
        let _ = (
            b"QAI",
            u64::from(q.r#type),
            u64::from(q.input_data_size),
            u64::from(q.output_data_size),
            u64::from(status as u32),
        );
    }
    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            DPFLTR_ERROR_LEVEL,
            c"[nvdriver_wddm] QueryAdapterInfo(type=%u, out=%u) -> 0x%08x\n"
                .as_ptr()
                .cast(),
            q.r#type,
            q.output_data_size,
            status as u32,
        );
    }
    status
}

unsafe extern "system" fn dxgk_ddi_create_device(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgCreateDevice,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let adapter_ptr = miniport_device_context.cast::<WddmAdapterContext>();
    let ctx = unsafe { &mut *adapter_ptr };
    let arg = unsafe { &mut *args };
    let process = if arg.h_kmd_process.is_null() {
        0
    } else {
        let p = unsafe { &*arg.h_kmd_process.cast::<WddmProcessWrapper>() };
        if p.adapter != adapter_ptr {
            return NtStatus::INVALID_PARAMETER.raw();
        }
        p.handle
    };
    let device = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.wddm_state.create_device_for_process(arg.flags, process)
    };
    let handle = match device {
        Ok(h) => h,
        Err(nv_err) => return NtStatus::from_nv_status(nv_err).raw(),
    };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmDeviceWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_device(handle);
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }
    unsafe {
        let w = raw.cast::<WddmDeviceWrapper>();
        (*w).adapter = adapter_ptr;
        (*w).handle = handle;
        arg.h_device = raw;
    }
    klog::record(b"CreateDev", u64::from(handle), u64::from(arg.flags), 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_device(h_device: Pvoid) -> NtStatusRaw {
    if h_device.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let w = unsafe { &*h_device.cast::<WddmDeviceWrapper>() };
    if !w.adapter.is_null() {
        let ctx = unsafe { &mut *w.adapter };
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_device(w.handle);
    }
    unsafe { ExFreePoolWithTag(h_device, NVWIN_POOL_TAG) };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_create_allocation(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let adapter_ptr = miniport_device_context.cast::<WddmAdapterContext>();
    let ctx = unsafe { &mut *adapter_ptr };
    let arg = unsafe { &mut *args.cast::<DxgkArgCreateAllocation>() };
    if arg.num_allocations == 0 || arg.p_allocation_info.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let count = arg.num_allocations as usize;
    let infos = unsafe { core::slice::from_raw_parts_mut(arg.p_allocation_info, count) };
    let first = nv_win_core::wddm_state::create_allocation_batch(
        ctx,
        infos,
        |ctx, info| unsafe { create_allocation_record(ctx, info) },
        |ctx, info| {
            // Clear the output before dropping its backing state. No other
            // hAllocation in the caller's array belongs to this attempt.
            let raw = core::mem::replace(&mut info.h_allocation, core::ptr::null_mut());
            unsafe { release_allocation_record(ctx, raw) };
        },
    );
    match first {
        Ok(Some(handle)) if arg.flags & 1 != 0 && arg.h_resource.is_null() => {
            arg.h_resource = (0x5245_0000usize | handle as usize) as Pvoid;
        }
        Ok(_) => {}
        Err(status) => return status.raw(),
    }
    NtStatus::SUCCESS.raw()
}

/// The private buffer in info must be valid for the lifetime of this DDI.
unsafe fn create_allocation_record(
    ctx: &mut WddmAdapterContext,
    info: &mut DxgkAllocationInfo,
) -> Result<u32, NtStatus> {
    let adapter_ptr = core::ptr::from_mut(ctx);
    let mut alloc_size: u64 = 0x1000;
    let mut alloc_w: u32 = 0;
    let mut alloc_h: u32 = 0;
    let mut alloc_fmt: u32 = 0;
    let mut alloc_pitch: u32 = 0;
    let mut seg_pref: u32 = 1; // 1=VRAM, 2=SysMem, 3=VRAM|SysMem
    let mut attributes = 0u64;
    let mut usage = 0u32;
    let mut is_nvgl = false;
    if !info.p_private_driver_data.is_null() && info.private_driver_data_size >= 0x120 {
        let pdata = unsafe {
            core::slice::from_raw_parts_mut(
                info.p_private_driver_data.cast::<u8>(),
                info.private_driver_data_size as usize,
            )
        };
        let magic = u32::from_le_bytes(pdata[0..4].try_into().unwrap());
        if magic == nv_win_abi::wddm::NVL_ESC_SIGNATURE {
            let sub_magic = u32::from_le_bytes(pdata[0x0c..0x10].try_into().unwrap());
            let hdr_flags = u32::from_le_bytes(pdata[0x10..0x14].try_into().unwrap());
            // "NVDX" (D3D12/DXGI), "NVGL" (Vulkan/OpenGL), or "NV**" with hdr_flags==0x80
            // (`nvcuvid.dll` +0x6ecb VidMm-backed SysMem with pSystemMem==NULL).
            let is_nvkm = sub_magic == 0x4e56_4b4d;
            let is_nvdx = sub_magic == 0x4e56_4458
                || sub_magic == 0x4e56_474c
                || is_nvkm
                || (sub_magic == 0x4e56_2a2a && hdr_flags == 0x80);
            is_nvgl = sub_magic == 0x4e56_474c;
            attributes = u64::from_le_bytes(pdata[0x10..0x18].try_into().unwrap());
            usage = u32::from_le_bytes(pdata[0x20..0x24].try_into().unwrap());
            if is_nvdx {
                alloc_w = u32::from_le_bytes(pdata[0x30..0x34].try_into().unwrap());
                alloc_h = u32::from_le_bytes(pdata[0x34..0x38].try_into().unwrap());
                alloc_fmt = u32::from_le_bytes(pdata[0x28..0x2c].try_into().unwrap());
                alloc_pitch = u32::from_le_bytes(pdata[0x10e..0x112].try_into().unwrap());
            }
            let sz_hi = u64::from_le_bytes(pdata[0x116..0x11e].try_into().unwrap());
            let sz_lo = u64::from_le_bytes(pdata[0xce..0xd6].try_into().unwrap());
            let sz_dx = if is_nvgl {
                let s70 = u64::from(u32::from_le_bytes(pdata[0x70..0x74].try_into().unwrap()));
                let s74 = u64::from(u32::from_le_bytes(pdata[0x74..0x78].try_into().unwrap()));
                s70.max(s74)
            } else if is_nvdx {
                let s30 = u64::from(u32::from_le_bytes(pdata[0x30..0x34].try_into().unwrap()));
                let s112 = u64::from(u32::from_le_bytes(pdata[0x112..0x116].try_into().unwrap()));
                s30.max(s112)
            } else {
                0
            };
            let raw_sz = if sz_hi != 0 {
                sz_hi
            } else if sz_lo != 0 {
                sz_lo
            } else {
                sz_dx
            };
            if raw_sz != 0 {
                alloc_size = (raw_sz + 0xfff) & !0xfff;
            }
            // For chunked NVGL allocations (e.g. 72 MiB split into 32 MiB chunks via `sz_hi`),
            // `nvoglv64.dll` (`0xA7E207`) reads back `pdata[+0xCE]` to know how many bytes
            // this chunk satisfied and loops to allocate remaining chunks when `< total`.
            if is_nvdx && (sz_lo == 0 || (is_nvgl && sz_hi != 0 && sz_hi < sz_lo)) {
                pdata[0xce..0xd6].copy_from_slice(&alloc_size.to_le_bytes());
            }
            seg_pref = u32::from_le_bytes(pdata[0x72..0x76].try_into().unwrap());
        }
    }
    // DXGK_CREATEALLOCATIONFLAGS defines only Resource. Placement
    // and host access depend on the per-allocation descriptor.
    let policy = nv_win_core::wddm_state::allocation_policy(attributes, usage, seg_pref, is_nvgl);
    // Acquire wrapper storage before registering state. Pool operations
    // must stay outside the adapter state lock.
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmAllocationWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        return Err(NtStatus::NO_MEMORY);
    }
    let entry = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.wddm_state.create_allocation(&WddmAllocationDesc {
            device_handle: 0,
            size: alloc_size,
            alignment: 0x1000,
            prefer_vram: policy.preferred == 1,
            width: alloc_w,
            height: alloc_h,
            pitch: alloc_pitch,
            format: alloc_fmt,
        })
    };
    let handle = match entry {
        Ok(value) => value.handle,
        Err(e) => {
            unsafe { ExFreePoolWithTag(raw, NVWIN_POOL_TAG) };
            klog::record(
                b"CrAlErr",
                alloc_size,
                u64::from(seg_pref),
                u64::from(e.0),
                0,
            );
            return Err(NtStatus::from_nv_status(e));
        }
    };
    unsafe {
        let w = raw.cast::<WddmAllocationWrapper>();
        (*w).adapter = adapter_ptr;
        (*w).handle = handle;
        (*w).width = alloc_w;
        (*w).size = alloc_size;
        (*w).height = alloc_h;
        (*w).format = alloc_fmt;
        (*w).pitch = alloc_pitch;
        (*w)._pad = 0;
    }
    info.alignment = policy.alignment;
    info.size = alloc_size as usize;
    info.pitch_aligned_size = 0;
    info.hinted_bank = 0;
    info.preferred_segment = policy.preferred;
    info.supported_read_segment_set = policy.segments;
    info.supported_write_segment_set = policy.segments;
    info.eviction_segment_set = policy.eviction;
    info.flags = policy.flags;
    info.physical_adapter_index = 0;
    info.h_allocation = raw;
    info.allocation_priority = 0x7800_0000; // D3DDDI_ALLOCATIONPRIORITY_NORMAL
    Ok(handle)
}

/// h_alloc must be a live allocation wrapper owned by this adapter.
unsafe fn release_allocation_record(ctx: &mut WddmAdapterContext, h_alloc: Pvoid) {
    let w = unsafe { &*h_alloc.cast::<WddmAllocationWrapper>() };
    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_allocation(w.handle);
    }
    unsafe { ExFreePoolWithTag(h_alloc, NVWIN_POOL_TAG) };
}

unsafe extern "system" fn dxgk_ddi_destroy_allocation(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args.cast::<DxgkArgDestroyAllocation>() };
    if arg.num_allocations > 0 && !arg.p_allocation_list.is_null() {
        let list = unsafe {
            core::slice::from_raw_parts(arg.p_allocation_list, arg.num_allocations as usize)
        };
        for &h_alloc in list {
            if !h_alloc.is_null() {
                unsafe { release_allocation_record(ctx, h_alloc) };
            }
        }
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_describe_allocation(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let arg = unsafe { &mut *args.cast::<DxgkArgDescribeAllocation>() };
    if !arg.h_allocation.is_null() {
        let w = unsafe { &*arg.h_allocation.cast::<WddmAllocationWrapper>() };
        if w.width != 0 {
            arg.width = w.width;
        }
        if w.height != 0 {
            arg.height = w.height;
        }
        if w.format != 0 {
            arg.format = w.format;
        }
    }
    if arg.width == 0 {
        arg.width = 1;
        arg.height = 1;
    }
    if arg.format == 0 {
        arg.format = 21; // D3DDDIFMT_A8R8G8B8
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_open_allocation(h_device: Pvoid, args: Pvoid) -> NtStatusRaw {
    if h_device.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let arg = unsafe { &*args.cast::<DxgkArgOpenAllocation>() };
    if arg.num_allocations > 0 && !arg.p_open_allocation.is_null() {
        let list = unsafe {
            core::slice::from_raw_parts_mut(arg.p_open_allocation, arg.num_allocations as usize)
        };
        for item in list.iter_mut() {
            item.h_device_specific_allocation =
                (0x4F50_0000_0000usize | (item.h_allocation as usize)) as Pvoid;
            if !item.p_private_driver_data.is_null() && item.private_driver_data_size >= 0x120 {
                let pdata = unsafe {
                    core::slice::from_raw_parts_mut(
                        item.p_private_driver_data.cast::<u8>(),
                        item.private_driver_data_size as usize,
                    )
                };
                let magic = u32::from_le_bytes(pdata[0..4].try_into().unwrap());
                let sub_magic = u32::from_le_bytes(pdata[0x0c..0x10].try_into().unwrap());
                if magic == nv_win_abi::wddm::NVL_ESC_SIGNATURE
                    && (sub_magic == 0x4e56_4458
                        || sub_magic == 0x4e56_474c
                        || sub_magic == 0x4e56_4b4d)
                {
                    let sz_hi = u64::from_le_bytes(pdata[0x116..0x11e].try_into().unwrap());
                    let sz_lo = u64::from_le_bytes(pdata[0xce..0xd6].try_into().unwrap());
                    let s30 = u64::from(u32::from_le_bytes(pdata[0x30..0x34].try_into().unwrap()));
                    let s112 =
                        u64::from(u32::from_le_bytes(pdata[0x112..0x116].try_into().unwrap()));
                    let raw = if sz_hi != 0 {
                        sz_hi
                    } else if sz_lo != 0 {
                        sz_lo
                    } else {
                        s30.max(s112)
                    };
                    let aligned = if raw != 0 {
                        (raw + 0xfff) & !0xfff
                    } else {
                        0x1000
                    };
                    pdata[0xce..0xd6].copy_from_slice(&aligned.to_le_bytes());
                }
            }
        }
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_render(h_context: Pvoid, args: Pvoid) -> NtStatusRaw {
    if h_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_present(h_context: Pvoid, args: Pvoid) -> NtStatusRaw {
    // Stock nvlddmkm.sys 0x14188357c: h_context may be NULL when SupportContextlessPresent == 1.
    if args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    static PRES_LOG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if !h_context.is_null() && PRES_LOG.fetch_add(1, Ordering::Relaxed) < 8 {
        let p = args.cast::<u8>();
        let dma = unsafe { core::ptr::read_unaligned(p.cast::<u64>()) };
        let dma_sz = unsafe { core::ptr::read_unaligned(p.add(0x08).cast::<u32>()) };
        let flags = unsafe { core::ptr::read_unaligned(p.add(0x6c).cast::<u32>()) };
        klog::record(
            b"Pres",
            h_context as u64,
            u64::from(flags),
            dma,
            u64::from(dma_sz),
        );
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_present_to_hw_queue(
    h_hw_queue: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if h_hw_queue.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_create_process(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgCreateProcess,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let adapter_ptr = miniport_device_context.cast::<WddmAdapterContext>();
    let ctx = unsafe { &mut *adapter_ptr };
    let family = ctx
        .adapter
        .identity
        .map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    let handle = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        match ctx.wddm_state.create_process(family) {
            Ok(h) => h,
            Err(e) => return NtStatus::from_nv_status(e).raw(),
        }
    };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmProcessWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_process(handle);
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }
    unsafe {
        let w = raw.cast::<WddmProcessWrapper>();
        (*w).adapter = adapter_ptr;
        (*w).handle = handle;
        (*args).h_kmd_process = raw;
    }
    klog::record(b"CreateProc", u64::from(handle), 0, 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_process(
    miniport_device_context: Pvoid,
    h_kmd_process: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || h_kmd_process.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let w = unsafe { &*h_kmd_process.cast::<WddmProcessWrapper>() };
    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_process(w.handle);
    }
    unsafe { ExFreePoolWithTag(h_kmd_process, NVWIN_POOL_TAG) };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_get_root_page_table_size(
    miniport_device_context: Pvoid,
    args: *mut DxgkArgGetRootPageTableSize,
) -> usize {
    if miniport_device_context.is_null() || args.is_null() {
        return 0x1000;
    }
    let n_pte = unsafe { (*args).number_of_pte };
    let sz = ((n_pte as usize).saturating_mul(8)).max(0x1000);
    klog::record(b"RootPtSz", sz as u64, u64::from(n_pte), 0, 0);
    sz
}

#[repr(C)]
struct SyncNotifyCtx {
    dxgk_interface: *const DxgkInterface,
    data: DxgkArgCbNotifyInterruptData,
}

unsafe extern "system" fn sync_notify_dma_completed(context: Pvoid) -> u8 {
    if context.is_null() {
        return 0;
    }
    let s = unsafe { &mut *context.cast::<SyncNotifyCtx>() };
    if s.data.interrupt_type == 1 {
        let node = s.data.node_ordinal as usize;
        let fence = s.data.submission_fence_id;
        if node < 8 {
            let prev = LAST_NOTIFIED_NODE_FENCE[node].load(Ordering::Acquire);
            if fence <= prev && prev.wrapping_sub(fence) < 0x8000_0000 {
                return 0;
            }
            let aborted = LAST_PREEMPTED_NODE_FENCE[node].load(Ordering::Acquire);
            if fence <= aborted && aborted.wrapping_sub(fence) < 0x8000_0000 {
                return 0;
            }
            let sub_max = LAST_SUBMITTED_NODE_FENCE[node].load(Ordering::Acquire);
            if sub_max != 0 && fence > sub_max && fence.wrapping_sub(sub_max) < 0x8000_0000 {
                return 0;
            }
            LAST_NOTIFIED_NODE_FENCE[node].store(fence, Ordering::Release);
        }
    } else if s.data.interrupt_type == 2 {
        // DXGK_INTERRUPT_DMA_PREEMPTED:
        // +0x08 submission_fence_id = PreemptionFenceId
        // +0x0c node_ordinal        = LastCompletedFenceId
        // +0x10 engine_ordinal      = NodeOrdinal
        let node = s.data.engine_ordinal as usize;
        if node < LAST_NOTIFIED_NODE_FENCE.len() {
            // Re-sample inside SynchronizeExecution. A new submission can
            // race the deferred notification. Neither that submission nor
            // the preemption request is evidence of completed DMA.
            s.data.node_ordinal = LAST_NOTIFIED_NODE_FENCE[node].load(Ordering::Acquire);
        }
    }
    let iface = unsafe { &*s.dxgk_interface };
    if let Some(notify) = iface.dxgk_cb_notify_interrupt {
        unsafe { notify(iface.device_handle, &mut s.data) };
    }
    if let Some(queue_dpc) = iface.dxgk_cb_queue_dpc {
        let _ = unsafe { queue_dpc(iface.device_handle) };
    }
    1
}

/// Safely reports `DXGK_INTERRUPT_DMA_COMPLETED` + queues DPC at device DIRQL via
/// `DxgkCbSynchronizeExecution`. Must NOT hold `ctx.state_lock`.
static LAST_NOTIFIED_NODE_FENCE: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static D3D_Q_NODE_CNT: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

static LAST_SUBMITTED_NODE_FENCE: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static LAST_SUBMITTED_NODE_ENG: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

static LAST_PREEMPTED_NODE_FENCE: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static PENDING_PREEMPT_FENCE: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static PENDING_PREEMPT_ENG: [AtomicU32; 8] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

#[inline(never)]
unsafe fn notify_dma_completed_sync(
    ctx: &WddmAdapterContext,
    fence_id: u32,
    node_ordinal: u32,
    engine_ordinal: u32,
) {
    if (node_ordinal as usize) < 8 {
        let prev = LAST_NOTIFIED_NODE_FENCE[node_ordinal as usize].load(Ordering::Acquire);
        if fence_id <= prev && prev.wrapping_sub(fence_id) < 0x8000_0000 {
            return;
        }
        let aborted = LAST_PREEMPTED_NODE_FENCE[node_ordinal as usize].load(Ordering::Acquire);
        if fence_id <= aborted && aborted.wrapping_sub(fence_id) < 0x8000_0000 {
            return;
        }
    }
    if (node_ordinal as usize) < ctx.last_completed_fence.len() {
        ctx.last_completed_fence[node_ordinal as usize].fetch_max(fence_id, Ordering::Release);
    }
    let Some(sync_exec) = ctx.dxgk_interface.dxgk_cb_synchronize_execution else {
        return;
    };
    let mut payload = SyncNotifyCtx {
        dxgk_interface: &ctx.dxgk_interface,
        data: DxgkArgCbNotifyInterruptData {
            interrupt_type: 1, // DXGK_INTERRUPT_DMA_COMPLETED
            _pad0: 0,
            submission_fence_id: fence_id,
            node_ordinal,
            engine_ordinal,
            _pad1: 0,
            payload_tail: [0; 6],
            flags: 0,
            _pad2: 0,
        },
    };
    let mut ret: u8 = 0;
    unsafe {
        let _ = sync_exec(
            ctx.dxgk_interface.device_handle,
            sync_notify_dma_completed,
            (&mut payload as *mut SyncNotifyCtx).cast(),
            0,
            &mut ret,
        );
    }
}

/// Dedicated PASSIVE_LEVEL kernel thread that polls asynchronous GPU channel semaphores
/// and notifies `dxgkrnl` via `DxgkCbNotifyInterrupt(DXGK_INTERRUPT_DMA_COMPLETED)` as soon
/// as hardware completes each submission. Keeps `DxgkDdiSubmitCommandVirtual` non-blocking
/// so `GR0` and `COPY0` can pipeline concurrently without deadlocking `dxgmms2`.
unsafe extern "system" fn hw_completion_poller(start_ctx: Pvoid) {
    if start_ctx.is_null() {
        unsafe { PsTerminateSystemThread(0) };
        return;
    }
    let ctx = unsafe { &mut *(start_ctx.cast::<WddmAdapterContext>()) };
    while ctx.poller_stop.load(Ordering::Acquire) == 0 {
        let mut any_pending = false;
        if !ctx.hw_exec.is_null() {
            let hw = unsafe { &*ctx.hw_exec };
            hw.poller_epoch.fetch_add(1, Ordering::AcqRel);
            let now_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 };
            static LAST_NDST_US: core::sync::atomic::AtomicU64 =
                core::sync::atomic::AtomicU64::new(0);
            let prev_nd = LAST_NDST_US.load(Ordering::Relaxed);
            if now_us.saturating_sub(prev_nd) > 2_000_000 {
                let mut any_diff = false;
                let mut ni = 0usize;
                while ni < 5 {
                    if LAST_SUBMITTED_NODE_FENCE[ni].load(Ordering::Acquire)
                        != LAST_NOTIFIED_NODE_FENCE[ni].load(Ordering::Acquire)
                    {
                        any_diff = true;
                        break;
                    }
                    ni += 1;
                }
                if any_diff
                    && LAST_NDST_US
                        .compare_exchange(prev_nd, now_us, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
                {
                    klog::record(
                        b"NdSt",
                        (u64::from(LAST_SUBMITTED_NODE_FENCE[0].load(Ordering::Acquire)) << 16)
                            | u64::from(LAST_NOTIFIED_NODE_FENCE[0].load(Ordering::Acquire)),
                        (u64::from(LAST_SUBMITTED_NODE_FENCE[1].load(Ordering::Acquire)) << 16)
                            | u64::from(LAST_NOTIFIED_NODE_FENCE[1].load(Ordering::Acquire)),
                        (u64::from(LAST_SUBMITTED_NODE_FENCE[2].load(Ordering::Acquire)) << 16)
                            | u64::from(LAST_NOTIFIED_NODE_FENCE[2].load(Ordering::Acquire)),
                        (u64::from(LAST_SUBMITTED_NODE_FENCE[3].load(Ordering::Acquire)) << 16)
                            | u64::from(LAST_NOTIFIED_NODE_FENCE[3].load(Ordering::Acquire)),
                    );
                }
            }
            for ch in hw.channels.iter() {
                let sem_va = ch.sem_cpu_va.load(Ordering::Acquire);
                if sem_va == 0 {
                    continue;
                }
                let sub = ch.submitted_fence.load(Ordering::Acquire);
                let not = ch.notified_fence.load(Ordering::Acquire);
                if sub != not && sub.wrapping_sub(not) < 0x8000_0000 {
                    any_pending = true;
                    let cur = unsafe { core::ptr::read_volatile(sem_va as *const u64) } as u32;
                    let mut done = if cur.wrapping_sub(sub) < 0x8000_0000 {
                        sub
                    } else {
                        cur
                    };
                    // Compute the true TSG-wide completed fence: if any sibling is still behind its
                    // own latest `target_s`, cap `done` at `min(done, cs)` instead of blocking ALL
                    // completion notifications until the entire pipeline drains (which otherwise
                    // starves VidSch under continuous D3D12 pipelining and causes false TDRs!).
                    let mut s = 0usize;
                    while s < ch.siblings.len() {
                        let target_s = ch.siblings[s].submitted_fence.load(Ordering::Acquire);
                        if target_s != 0 {
                            let sv = ch.siblings[s].sem_cpu_va.load(Ordering::Acquire);
                            if sv != 0 {
                                let cs =
                                    unsafe { core::ptr::read_volatile(sv as *const u64) } as u32;
                                if cs.wrapping_sub(target_s) >= 0x8000_0000 {
                                    // Sibling is still behind target_s: cap done at cs if cs < done.
                                    if done.wrapping_sub(cs) < 0x8000_0000 {
                                        done = cs;
                                    }
                                }
                            }
                        }
                        s += 1;
                    }
                    if done != not && done.wrapping_sub(not) < 0x8000_0000 {
                        if ch
                            .notified_fence
                            .compare_exchange(not, done, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            ch.pending_since_us.store(now_us, Ordering::Release);
                            ch.hung_logged.store(0, Ordering::Release);
                            if done == sub {
                                ch.stall_fence.store(0, Ordering::Release);
                            }
                        }
                    } else {
                        let since = ch.pending_since_us.load(Ordering::Acquire);
                        if now_us.saturating_sub(since) > 500_000
                            && ch.hung_logged.swap(1, Ordering::AcqRel) == 0
                        {
                            klog::record(
                                b"HwHung",
                                u64::from(ch.node_ordinal),
                                u64::from(sub),
                                u64::from(cur),
                                u64::from(ch.stall_fence.load(Ordering::Acquire)),
                            );
                            klog::record_u64x2(
                                b"HwSgp",
                                ch.stall_gp0.load(Ordering::Acquire),
                                ch.stall_gp1.load(Ordering::Acquire),
                            );
                            klog::record_u64x2(
                                b"HwHgp0",
                                ch.last_gp0.load(Ordering::Acquire),
                                ch.last_gp1.load(Ordering::Acquire),
                            );
                            klog::record_u64x2(
                                b"HwHgp1",
                                ch.last_gp2.load(Ordering::Acquire),
                                ch.pb0_ring_base
                                    | (u64::from(ch.stall_gp_count.load(Ordering::Acquire)) << 48),
                            );
                            let s0_sub = ch.siblings[0].submitted_fence.load(Ordering::Acquire);
                            let s0_va = ch.siblings[0].sem_cpu_va.load(Ordering::Acquire);
                            let s0_cur = if s0_va != 0 {
                                (unsafe { core::ptr::read_volatile(s0_va as *const u64) }) as u32
                            } else {
                                0
                            };
                            let s1_sub = ch.siblings[1].submitted_fence.load(Ordering::Acquire);
                            let s1_va = ch.siblings[1].sem_cpu_va.load(Ordering::Acquire);
                            let s1_cur = if s1_va != 0 {
                                (unsafe { core::ptr::read_volatile(s1_va as *const u64) }) as u32
                            } else {
                                0
                            };
                            klog::record(
                                b"HwHsib",
                                u64::from(s0_sub),
                                u64::from(s0_cur),
                                u64::from(s1_sub),
                                u64::from(s1_cur),
                            );
                            if let Some(ref ud) = ch.userd_dma {
                                let up = ud.as_ptr().cast::<u32>();
                                let gget = unsafe { core::ptr::read_volatile(up.add(0x88 / 4)) };
                                let gput = unsafe { core::ptr::read_volatile(up.add(0x8c / 4)) };
                                let pget = unsafe { core::ptr::read_volatile(up.add(0x44 / 4)) };
                                let pput = unsafe { core::ptr::read_volatile(up.add(0x40 / 4)) };
                                klog::record(
                                    b"HwUd",
                                    u64::from(gget),
                                    u64::from(gput),
                                    u64::from(pget),
                                    u64::from(pput),
                                );
                            }
                            klog::record(
                                b"HwGr",
                                u64::from(ctx.bar0_map.read32(0x0040_0700)),
                                u64::from(ctx.bar0_map.read32(0x0040_0108)),
                                u64::from(ctx.bar0_map.read32(0x0040_0704)),
                                u64::from(ctx.bar0_map.read32(0x0040_0708)),
                            );
                            for (oci, och) in hw.channels.iter().enumerate() {
                                if och.in_use {
                                    let osub = och.submitted_fence.load(Ordering::Acquire);
                                    let onot = och.notified_fence.load(Ordering::Acquire);
                                    if osub != onot {
                                        klog::record(
                                            b"HwCh",
                                            (oci as u64) | (u64::from(och.node_ordinal) << 16),
                                            u64::from(osub),
                                            u64::from(onot),
                                            u64::from(och.context_handle),
                                        );
                                    }
                                }
                            }
                            klog::record(
                                b"HwMmu",
                                u64::from(ctx.bar0_map.read32(0x0010_0e04)),
                                u64::from(ctx.bar0_map.read32(0x0010_0e24)),
                                u64::from(ctx.bar0_map.read32(0x0010_0e28)),
                                u64::from(ctx.bar0_map.read32(0x0010_0e2c)),
                            );
                            if !ctx.gsp_session.is_null() {
                                if let Some(_gsp_guard) = GspLockGuard::try_acquire(&ctx.gsp_lock) {
                                    unsafe {
                                        (*ctx.gsp_session).drain_async_events(&mut ctx.bar0_map)
                                    };
                                }
                            }
                        }
                    }
                }
            }
        }
        // A single consumer owns the queued work until the release of head.
        while !ctx.hw_exec.is_null() {
            let head = ctx.d3d_q_head.load(Ordering::Acquire);
            let tail = ctx.d3d_q_tail.load(Ordering::Acquire);
            if head == tail {
                break;
            }
            let item = &ctx.d3d_q[(head & 255) as usize];
            any_pending = true;
            let item_ch = item.ch;
            let item_node = item.node_ord;
            let item_eng = item.eng_ord;
            let item_fence = item.fence_id;
            let item_gp_va = item.gp_va;
            let item_gp_count = item.gp_count;
            let item_sub_n = item.sub_n as usize;
            let item_pre_n = item.pre_n as usize;
            let item_sub_counts = &item.sub_counts;
            let item_sub_offsets = &item.sub_offsets;
            // Borrow in place to avoid copying up to 384 entries on the stack. The
            // producer cannot reuse this entry until head advances below.
            let item_pre_gp = &item.pre_gp[..item_pre_n];
            // Teardown can wait on the poller epoch. Never block the
            // poller behind its owner, and pin the VA and ring through PUT.
            let Some(_gsp_guard) = GspLockGuard::try_acquire(&ctx.gsp_lock) else {
                break;
            };
            let hw = unsafe { &mut *ctx.hw_exec };
            let _done_now = if let Some(ch_idx) = hw.find_channel(item_ch) {
                // Resolve every active channel before the first doorbell.
                // A missing stream cannot be treated as completed work.
                let siblings = &hw.channels[ch_idx].siblings;
                let producer = nv_win_core::wddm_state::GP_PRODUCER;
                if (item.indexed && !siblings[producer].ready)
                    || (1..item_sub_n).any(|n| item_sub_counts[n] != 0 && !siblings[n - 1].ready)
                {
                    static REPORTED: AtomicU32 = AtomicU32::new(0);
                    if REPORTED.swap(item_fence, Ordering::Relaxed) != item_fence {
                        klog::record(
                            b"D3dRoute",
                            u64::from(item_node),
                            u64::from(item_fence),
                            u64::from(item_ch),
                            item_sub_n as u64,
                        );
                    }
                    break;
                }
                if !unsafe {
                    hw.group_ready(
                        ch_idx,
                        item_fence,
                        item_gp_count,
                        item_pre_n,
                        item.indexed,
                        &item_sub_counts[..item_sub_n],
                    )
                } {
                    break;
                }
                let Some(done) = (unsafe {
                    hw.submit_d3d_async(
                        &mut ctx.bar0_map,
                        ch_idx,
                        item_gp_va,
                        item_gp_count,
                        item_sub_n,
                        item_sub_counts,
                        item_sub_offsets,
                        item_pre_gp,
                        item.indexed,
                        item.sequence,
                        item.lane as usize,
                        item_fence,
                        item_eng,
                        ctx.bar1_pa,
                        ctx.bar1_size,
                    )
                }) else {
                    // No PUT or doorbell has been published. Leave the head,
                    // sequence and fence cap intact for a later poll.
                    break;
                };
                done
            } else if nv_win_core::wddm_state::needs_channel(
                item_gp_count,
                item_pre_n,
                &item_sub_counts[..item_sub_n],
            ) {
                // Keep both the queue slot and the per-node fence cap.
                // Only empty ordering markers can retire without a channel.
                static MISSING: core::sync::atomic::AtomicU64 =
                    core::sync::atomic::AtomicU64::new(u64::MAX);
                let id = (u64::from(item_ch) << 32) | u64::from(item_fence);
                if MISSING.swap(id, Ordering::Relaxed) != id {
                    klog::record(
                        b"D3dNoCh",
                        u64::from(item_node),
                        u64::from(item_fence),
                        u64::from(item_ch),
                        u64::from(item_gp_count),
                    );
                }
                break;
            } else {
                true
            };
            if (item_node as usize) < 8 {
                D3D_Q_NODE_CNT[item_node as usize].fetch_sub(1, Ordering::AcqRel);
            }
            ctx.d3d_q_head
                .store(head.wrapping_add(1), Ordering::Release);
        }
        // Per-node strictly monotonic DMA_COMPLETED notification (matches stock nvlddmkm.sys
        // per-(NodeOrdinal, EngineOrdinal) submission ring): never advance a node's completed
        // fence past any still-queued d3d_q item or any earlier in-flight channel on that node.
        if !ctx.hw_exec.is_null() {
            let hw = unsafe { &*ctx.hw_exec };
            let qh = ctx.d3d_q_head.load(Ordering::Acquire);
            let mut ni = 0usize;
            while ni < 8 {
                let target = LAST_SUBMITTED_NODE_FENCE[ni].load(Ordering::Acquire);
                let prev_not = LAST_NOTIFIED_NODE_FENCE[ni].load(Ordering::Acquire);
                if target != prev_not && target.wrapping_sub(prev_not) < 0x8000_0000 {
                    any_pending = true;
                    // Target is published after the queue slot. A tail
                    // sampled before target could miss that slot.
                    let qt = ctx.d3d_q_tail.load(Ordering::Acquire);
                    let mut safe_done = target;
                    let mut qi = qh;
                    while qi != qt {
                        let qit = &ctx.d3d_q[(qi & 255) as usize];
                        if qit.node_ord == ni as u32 && qit.fence_id != 0 {
                            let cap = qit.fence_id.wrapping_sub(1);
                            if safe_done != cap && safe_done.wrapping_sub(cap) < 0x8000_0000 {
                                safe_done = cap;
                            }
                        }
                        qi = qi.wrapping_add(1);
                    }
                    for ch in hw.channels.iter() {
                        if ch.sem_cpu_va.load(Ordering::Acquire) == 0
                            || ch.node_ordinal != ni as u32
                        {
                            continue;
                        }
                        let sub = ch.submitted_fence.load(Ordering::Acquire);
                        let ch_not = ch.notified_fence.load(Ordering::Acquire);
                        if sub != ch_not && sub.wrapping_sub(ch_not) < 0x8000_0000 {
                            let sf = ch.stall_fence.load(Ordering::Acquire);
                            let block_f = if sf != 0 && ch_not.wrapping_sub(sf) >= 0x8000_0000 {
                                sf
                            } else {
                                ch_not.wrapping_add(1)
                            };
                            let cap = block_f.wrapping_sub(1);
                            if safe_done != cap && safe_done.wrapping_sub(cap) < 0x8000_0000 {
                                safe_done = cap;
                            }
                        }
                    }
                    if safe_done != prev_not && safe_done.wrapping_sub(prev_not) < 0x8000_0000 {
                        let eng = LAST_SUBMITTED_NODE_ENG[ni].load(Ordering::Acquire);
                        unsafe { notify_dma_completed_sync(ctx, safe_done, ni as u32, eng) };
                    }
                }
                ni += 1;
            }
        }
        // Complete any deferred async DxgkDdiPreemptCommand once the node finishes its in-flight
        // DMA buffer (DMA_BUFFER_BOUNDARY preemption) so VidSch never resubmits live GPU work.
        for (pn, pending) in PENDING_PREEMPT_FENCE.iter().enumerate() {
            let pf = pending.load(Ordering::Acquire);
            if pf == 0 {
                continue;
            }
            any_pending = true;
            let last_sub = LAST_SUBMITTED_NODE_FENCE[pn].load(Ordering::Acquire);
            let last_done = LAST_NOTIFIED_NODE_FENCE[pn].load(Ordering::Acquire);
            let queued = D3D_Q_NODE_CNT[pn].load(Ordering::Acquire) != 0;
            let pe = PENDING_PREEMPT_ENG[pn].load(Ordering::Acquire);
            // A timeout requires recovery, never a synthesized GPU write.
            if preempt_ready(last_sub, last_done, queued)
                && pending
                    .compare_exchange(pf, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                unsafe { notify_dma_preempted_sync(ctx, pf, pn as u32, pe, last_done) };
            }
        }
        // Low-latency bounded spin (up to 50 us) when work is in flight or recently active
        // (20 ms burst window) so D3D12 multi-pass frames never hit 15.6 ms timer-tick stalls;
        // yield cleanly via KeDelayExecutionThread when genuinely idle.
        static LAST_ACTIVE_US: core::sync::atomic::AtomicU64 =
            core::sync::atomic::AtomicU64::new(0);
        let cur_us = unsafe { KeQueryUnbiasedInterruptTime() / 10 };
        if any_pending {
            LAST_ACTIVE_US.store(cur_us, Ordering::Relaxed);
        }
        let recently_active =
            any_pending || cur_us.saturating_sub(LAST_ACTIVE_US.load(Ordering::Relaxed)) < 250_000;
        if recently_active {
            let spin_dl = unsafe { KeQueryUnbiasedInterruptTime() }.saturating_add(100);
            while unsafe { KeQueryUnbiasedInterruptTime() } < spin_dl
                && ctx.poller_stop.load(Ordering::Acquire) == 0
                && ctx.d3d_q_head.load(Ordering::Acquire) == ctx.d3d_q_tail.load(Ordering::Acquire)
            {
                core::hint::spin_loop();
            }
        } else {
            let interval: i64 = -10_000;
            unsafe { KeDelayExecutionThread(0, 0, &interval) };
        }
    }
    unsafe { PsTerminateSystemThread(0) };
}

unsafe fn start_hw_completion_poller(ctx: &mut WddmAdapterContext) {
    if !ctx.poller_thread.is_null() {
        return;
    }
    ctx.poller_stop.store(0, Ordering::Release);
    let mut th: Handle = core::ptr::null_mut();
    let st = unsafe {
        PsCreateSystemThread(
            &mut th,
            0x001F_03FF, // THREAD_ALL_ACCESS
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            hw_completion_poller,
            (ctx as *mut WddmAdapterContext).cast(),
        )
    };
    if st >= 0 && !th.is_null() {
        let mut obj: Pvoid = core::ptr::null_mut();
        let rst = unsafe {
            ObReferenceObjectByHandle(
                th,
                0x0010_0000, // SYNCHRONIZE
                core::ptr::null_mut(),
                0, // KernelMode
                &mut obj,
                core::ptr::null_mut(),
            )
        };
        let _ = unsafe { ZwClose(th) };
        if rst >= 0 && !obj.is_null() {
            ctx.poller_thread = obj;
        }
    }
}

unsafe fn stop_hw_completion_poller(ctx: &mut WddmAdapterContext) {
    if ctx.poller_thread.is_null() {
        return;
    }
    ctx.poller_stop.store(1, Ordering::Release);
    let _ = unsafe { KeWaitForSingleObject(ctx.poller_thread, 0, 0, 0, core::ptr::null()) };
    unsafe { ObfDereferenceObject(ctx.poller_thread) };
    ctx.poller_thread = core::ptr::null_mut();
}

/// Publish and install under the same short lock used by CPU paging.
#[inline(never)]
unsafe fn install_private_root(
    state_lock: &SpinLock,
    state: &mut WddmState,
    handle: u32,
    pa: u64,
    pde: u64,
) -> Option<()> {
    let root = unsafe { crate::nt::MmMapIoSpaceEx(pa, 0x1000, crate::nt::PAGE_READWRITE) };
    if root.is_null() {
        return None;
    }
    let result = {
        let _guard = unsafe { state_lock.lock_raise_to_dpc() };
        let result = state.publish_context_root(handle, pa, pde);
        if result.is_ok() {
            unsafe {
                core::ptr::write_volatile(
                    root.cast::<u64>().add(crate::hw_exec::KMD_PD2_INDEX),
                    pde,
                )
            };
            core::sync::atomic::fence(Ordering::SeqCst);
        }
        result
    };
    unsafe { crate::nt::MmUnmapIoSpace(root, 0x1000) };
    result.ok()
}

unsafe extern "system" fn dxgk_ddi_set_root_page_table(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSetRootPageTable,
) {
    if miniport_device_context.is_null() || args.is_null() {
        return;
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let (ctx_h, node_ord) = if arg.h_context.is_null() {
        (0u32, 0u32)
    } else {
        let cw = unsafe { &*arg.h_context.cast::<WddmContextWrapper>() };
        (cw.handle, cw.node_ordinal)
    };
    let ap = if arg.segment_id == 1 {
        Aperture::Video
    } else {
        Aperture::SystemCoherent
    };
    let members = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.wddm_state.gp_members(ctx_h)
    };
    klog::record(
        b"SetRootPT",
        u64::from(ctx_h),
        u64::from(arg.segment_id),
        arg.segment_offset,
        u64::from(arg.num_entries),
    );
    if ctx.hw_exec.is_null()
        || ctx.gsp_session.is_null()
        || arg.segment_offset == 0
        || ctx_h == 0
        || node_ord >= 5
    {
        return;
    }
    let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
    let hw = unsafe { &mut *ctx.hw_exec };
    let gsp = unsafe { &mut *ctx.gsp_session };
    // PageTableSegmentId is zero at all four levels on this adapter.
    let binding = if arg.segment_id == 0 && arg.num_entries as usize > crate::hw_exec::KMD_PD2_INDEX
    {
        unsafe { hw.bind_vaspace_live(gsp, &mut ctx.bar0_map, arg.segment_offset, ap) }
    } else {
        None
    };
    let ready = binding.and_then(|idx| {
        let pde = hw.private_pde(idx)?;
        unsafe {
            install_private_root(
                &ctx.state_lock,
                &mut ctx.wddm_state,
                ctx_h,
                arg.segment_offset,
                pde,
            )?
        };
        unsafe { hw.ensure_channel_live(gsp, &mut ctx.bar0_map, ctx_h, node_ord, idx, members) }
    });
    if ready.is_none() {
        // 621.01 0x14188903d..65 marks the context on failed dispatch.
        // The void DDI must not leave an older channel eligible for work.
        if let Some(i) = hw.find_channel(ctx_h) {
            hw.channels[i].ready = false;
        }
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.wddm_state.withdraw_context_root(ctx_h);
        klog::record(
            b"RootFail",
            u64::from(ctx_h),
            u64::from(node_ord),
            u64::from(members),
            u64::from(binding.is_some()),
        );
    }
}

unsafe extern "system" fn dxgk_ddi_map_cpu_host_aperture(
    miniport_device_context: Pvoid,
    args: *const DxgkArgMapCpuHostAperture,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let first_page = if arg.number_of_pages == 0 || arg.p_cpu_host_aperture_pages.is_null() {
        0
    } else {
        unsafe { *arg.p_cpu_host_aperture_pages }
    };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    NtStatus::from_nv_status(ctx.wddm_state.map_cpu_host_aperture(
        arg.h_allocation as u64,
        u64::from(first_page),
        arg.number_of_pages,
    ))
    .raw()
}

unsafe extern "system" fn dxgk_ddi_unmap_cpu_host_aperture(
    miniport_device_context: Pvoid,
    args: *const DxgkArgUnmapCpuHostAperture,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let first_page = if arg.number_of_pages == 0 || arg.p_cpu_host_aperture_pages.is_null() {
        0
    } else {
        unsafe { *arg.p_cpu_host_aperture_pages }
    };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let _ = ctx
        .wddm_state
        .unmap_cpu_host_aperture(u64::from(first_page));
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_create_hw_queue(
    h_context: Pvoid,
    args: *mut DxgkArgCreateHwQueue,
) -> NtStatusRaw {
    if h_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let cw = unsafe { &*h_context.cast::<WddmContextWrapper>() };
    if cw.adapter.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *cw.adapter };
    let arg = unsafe { &mut *args };
    let handle = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        match ctx
            .wddm_state
            .create_hw_queue(cw.handle, arg.hw_queue_progress_fence_gpu_va)
        {
            Ok(h) => h,
            Err(e) => return NtStatus::from_nv_status(e).raw(),
        }
    };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmHwQueueWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_hw_queue(handle);
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }
    unsafe {
        let w = raw.cast::<WddmHwQueueWrapper>();
        (*w).adapter = cw.adapter;
        (*w).handle = handle;
        arg.h_hw_queue = raw;
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_hw_queue(h_hw_queue: Pvoid) -> NtStatusRaw {
    if h_hw_queue.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let w = unsafe { &*h_hw_queue.cast::<WddmHwQueueWrapper>() };
    if !w.adapter.is_null() {
        let ctx = unsafe { &mut *w.adapter };
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_hw_queue(w.handle);
    }
    unsafe { ExFreePoolWithTag(h_hw_queue, NVWIN_POOL_TAG) };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_submit_command_to_hw_queue(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSubmitCommandToHwQueue,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let hwq_h = if arg.h_hw_queue.is_null() {
        0
    } else {
        unsafe { (*arg.h_hw_queue.cast::<WddmHwQueueWrapper>()).handle }
    };
    let family = ctx
        .adapter
        .identity
        .map_or(ArchFamily::Blackwell2, |id| id.arch_family);
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let res = ctx.wddm_state.submit_gpfifo_work(
        family,
        hwq_h,
        0,
        arg.dma_buffer_virtual_address,
        arg.dma_buffer_size,
        arg.hw_queue_progress_fence_id as u32,
        arg.hw_queue_progress_fence_id,
        true,
        Some(&mut ctx.bar0_map),
    );
    match res {
        Ok(_) => NtStatus::SUCCESS.raw(),
        Err(e) => NtStatus::from_nv_status(e).raw(),
    }
}

unsafe extern "system" fn dxgk_ddi_signal_monitored_fence(
    h_context: Pvoid,
    args: *mut DxgkArgSignalMonitoredFence,
) -> NtStatusRaw {
    if h_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let cw = unsafe { &*h_context.cast::<WddmContextWrapper>() };
    if cw.adapter.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *cw.adapter };
    let arg = unsafe { &mut *args };
    static SIG_MF_LOG: AtomicU32 = AtomicU32::new(0);
    if SIG_MF_LOG.fetch_add(1, Ordering::Relaxed) < 16 {
        klog::record(
            b"SigMF",
            (u64::from(arg.kernel_submission_type) << 32) | u64::from(arg.dma_size),
            arg.monitored_fence_gpu_va,
            arg.monitored_fence_value,
            arg.p_dma_buffer as u64,
        );
    }
    if !arg.p_dma_buffer.is_null() && arg.monitored_fence_gpu_va != 0 {
        if arg.dma_size < 32 {
            // STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER
            return 0xC01E_0001u32 as i32;
        }
        let ptr = arg.p_dma_buffer.cast::<u32>();
        unsafe {
            core::ptr::write_volatile(ptr.add(0), 0x2005_0017);
            core::ptr::write_volatile(ptr.add(1), arg.monitored_fence_gpu_va as u32);
            core::ptr::write_volatile(ptr.add(2), (arg.monitored_fence_gpu_va >> 32) as u32);
            core::ptr::write_volatile(ptr.add(3), arg.monitored_fence_value as u32);
            core::ptr::write_volatile(ptr.add(4), (arg.monitored_fence_value >> 32) as u32);
            core::ptr::write_volatile(ptr.add(5), 0x0110_0001);
            core::ptr::write_volatile(ptr.add(6), 0x2001_0008);
            core::ptr::write_volatile(ptr.add(7), 0);
            arg.p_dma_buffer = ptr.add(8).cast();
        }
    } else if !arg.monitored_fence_cpu_va.is_null() {
        unsafe {
            core::ptr::write_volatile(
                arg.monitored_fence_cpu_va.cast::<u64>(),
                arg.monitored_fence_value,
            );
        }
    }
    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx
            .wddm_state
            .signal_monitored_fence(arg.monitored_fence_value);
    }
    NtStatus::SUCCESS.raw()
}

fn standard_format(fmt: u32) -> (u32, u32) {
    // Exact stock nvlddmkm.sys 0x1418cdec0 D3DDDIFORMAT -> BPP lookup table
    let bpp: u32 = match fmt {
        0 => 0,
        28 | 41 | 50 | 85 => 8,
        23 | 24 | 25 | 26 | 40 | 51 | 70 | 80 | 81 | 111 | 0x4742_4752 | 0x3154_5844 => 16,
        21 | 22 | 31 | 32 | 34 | 35 | 64 | 75 | 77 | 112 | 114 | 119 => 32,
        36 | 113 | 115 => 64,
        116 => 128,
        _ => 32,
    };

    // Exact stock nvlddmkm.sys 0x1418ccbb0 D3DDDIFORMAT -> NV_SURFACE_FORMAT lookup table
    let nv_fmt = match fmt {
        0 => 0x42,
        21 => 0x07,           // A8R8G8B8
        22 => 0x09,           // X8R8G8B8
        23 => 0x06,           // R5G6B5
        24 => 0x04,           // X1R5G5B5
        25 => 0x03,           // A1R5G5B5
        26 => 0x05,           // A4R4G4B4
        28 => 0x24,           // A8
        31 => 0x36,           // A2B10G10R10
        32 | 33 => 0x20,      // A8B8G8R8 / X8B8G8R8
        34 => 0x0b,           // G16R16
        35 => 0x35,           // A2R10G10B10
        36 => 0x2a,           // A16B16G16R16
        40 | 51 => 0x25,      // A8P8 / A8L8
        41 | 50 | 85 => 0x00, // P8 / L8
        64 => 0x27,
        70 | 80 => 0x16, // D16
        75 => 0x17,      // D24S8
        77 => 0x19,      // D24X8
        81 => 0x01,      // L16
        111 => 0x37,     // R16F
        112 => 0x2c,     // G16R16F
        113 => 0x29,     // A16B16G16R16F
        114 => 0x2b,     // R32F
        115 => 0x32,     // G32R32F
        116 => 0x2d,     // A32B32G32R32F
        119 => 0x8b,
        0x3131_7833 => 0x43,
        0x3154_5844 => 0x10,               // DXT1
        0x3254_5844 | 0x3354_5844 => 0x11, // DXT2/3
        0x3454_5844 | 0x3554_5844 => 0x12, // DXT4/5
        0x3149_5441 => 0x40,               // ATI1
        0x3249_5441 => 0x3f,               // ATI2
        0x3631_7833 => 0x28,
        0x4742_4752 => 0x2f, // RGBG
        _ => 0x42,
    };
    (bpp, nv_fmt)
}

unsafe extern "system" fn dxgk_ddi_get_standard_allocation_driver_data(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    #[repr(C)]
    struct GetStdAllocArgs {
        std_type: u32,
        _pad0: u32,
        p_type_data: Pvoid,
        p_alloc_priv: *mut u8,
        alloc_priv_size: u32,
        _pad1: u32,
        p_res_priv: *mut u8,
        res_priv_size: u32,
        phys_adapter_idx: u32,
    }
    const _: () = {
        assert!(size_of::<GetStdAllocArgs>() == 0x30);
        assert!(offset_of!(GetStdAllocArgs, phys_adapter_idx) == 0x2c);
    };
    let a = unsafe { &mut *args.cast::<GetStdAllocArgs>() };
    // Type 6 is the WDDM 3.2 fence storage query. This WDDM 2.6
    // miniport has no such union member.
    if a.std_type == 6 {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    // Exact stock nvlddmkm.sys (0x1418c9d5f): AllocationPrivateDriverDataSize = 0x24a ("NVDA"/"NVKM").
    const NVKM_PRIV_SIZE: u32 = 0x24a;
    if a.p_alloc_priv.is_null() {
        a.alloc_priv_size = NVKM_PRIV_SIZE;
        a.res_priv_size = 0;
        return NtStatus::SUCCESS.raw();
    }
    if a.alloc_priv_size < NVKM_PRIV_SIZE {
        a.alloc_priv_size = NVKM_PRIV_SIZE;
        return NtStatus::BUFFER_TOO_SMALL.raw();
    }
    let out = unsafe { core::slice::from_raw_parts_mut(a.p_alloc_priv, NVKM_PRIV_SIZE as usize) };
    out.fill(0);
    // Stock 0x1418c90a9..0x1418c90ea: NVDA / 0x10004 / 0x24a / NVKM header
    out[0x00..0x04].copy_from_slice(&nv_win_abi::wddm::NVL_ESC_SIGNATURE.to_le_bytes()); // "NVDA"
    out[0x04..0x08].copy_from_slice(&0x0001_0004u32.to_le_bytes());
    out[0x08..0x0c].copy_from_slice(&NVKM_PRIV_SIZE.to_le_bytes());
    out[0x0c..0x10].copy_from_slice(&0x4e56_4b4du32.to_le_bytes()); // "NVKM"
    out[0x8a..0x8e].copy_from_slice(&0x7810_0000u32.to_le_bytes());
    let adapter_mask: u16 = 1u16.checked_shl(a.phys_adapter_idx.min(7)).unwrap_or(1);
    out[0x92..0x94].copy_from_slice(&adapter_mask.to_le_bytes());

    let mut nvda_flags: u64 = 0x0100_0000_0000_0000; // bit 56: StandardAllocation (stock 0x1418c9268)
    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut pitch: u32 = 0;
    let mut aligned_h: u32 = 0;
    let mut bpp_bytes: u32 = 4;
    let mut seg_pref: u32 = 1; // VRAM default
    let mut nv_fmt: u32 = 0;
    let mut total_size: u64 = 0x1000;

    if !a.p_type_data.is_null() {
        let d = a.p_type_data.cast::<u32>();
        match a.std_type {
            1 | 2 | 3 => {
                width = unsafe { *d };
                height = unsafe { *d.add(1) };
                // Staging has an output pitch in the third word. Only
                // primary and shadow supply a D3DDDIFORMAT in that word.
                let (bits, format) = if a.std_type == 3 {
                    (32, 9)
                } else {
                    standard_format(unsafe { *d.add(2) })
                };
                nv_fmt = format;
                let Some(layout) =
                    nv_win_core::wddm_state::standard_surface(a.std_type, width, height, bits)
                else {
                    return NtStatus::INVALID_PARAMETER.raw();
                };
                bpp_bytes = bits >> 3;
                pitch = layout.pitch;
                aligned_h = layout.rows;
                total_size = u64::from(pitch) * u64::from(aligned_h);
                seg_pref = layout.segments;
                nvda_flags |= layout.attributes;
                out[0x20..0x24].copy_from_slice(&layout.usage.to_le_bytes());
                out[0x122..0x126].copy_from_slice(&8u32.to_le_bytes());
                let size_code: u32 = match bpp_bytes {
                    1..=4 => bpp_bytes,
                    8 => 5,
                    16 => 6,
                    _ => 0,
                };
                out[0x11e..0x122].copy_from_slice(&size_code.to_le_bytes());
                match a.std_type {
                    1 => {
                        let source = unsafe { *d.add(5) };
                        let numerator = unsafe { *d.add(3) };
                        let denominator = unsafe { *d.add(4) };
                        out[0x48..0x4c].copy_from_slice(&source.to_le_bytes());
                        out[0x50..0x54].copy_from_slice(&numerator.to_le_bytes());
                        out[0x54..0x58].copy_from_slice(&denominator.to_le_bytes());
                    }
                    2 => unsafe { *d.add(3) = pitch },
                    _ => unsafe { *d.add(2) = pitch },
                }
            }
            4 => {
                // D3DKMDT_STANDARDALLOCATION_GDISURFACE (4, stock 0x1418c9285..0x1418c9813)
                // D3DKMDT_GDISURFACEDATA: +0x00 Width, +0x04 Height, +0x08 Format, +0x0c Type, +0x10 Flags, +0x14 Pitch (OUT)
                width = unsafe { *d.add(0) };
                height = unsafe { *d.add(1) };
                let fmt = unsafe { *d.add(2) };
                let gdi_type = unsafe { *d.add(3) };
                let (bpp, nv_surface) = standard_format(fmt);
                nv_fmt = nv_surface;
                if gdi_type == 7 {
                    // D3DKMDT_GDISURFACE_TEXTURE_CROSSADAPTER (7, stock 0x1418c96f5..0x1418c9808)
                    if bpp != 0 {
                        bpp_bytes = bpp >> 3;
                        pitch = (width.saturating_mul(bpp_bytes) + 0x7f) & !0x7f;
                        aligned_h = (height + 3) & !3;
                    } else {
                        // Format == 0 (D3D12 CrossAdapter linear buffer/texture): Width = byte size, Height = 1
                        bpp_bytes = 1;
                        pitch = width;
                        aligned_h = height.max(1);
                    }
                    // Stock 0x1418c9752: write computed Pitch back to pCreateGdiSurfaceData->Pitch!
                    unsafe { *d.add(5) = pitch };
                    total_size = u64::from(pitch)
                        .saturating_mul(u64::from(aligned_h))
                        .max(0x10000);
                    seg_pref = 0x40; // SysMem / CrossAdapter aperture
                    nvda_flags |= 0x800; // CrossAdapter bit (stock 0x1418c974d / 0x1418c9791)
                    out[0x20..0x24].copy_from_slice(&0x8100_8000u32.to_le_bytes());
                    out[0x122..0x126].copy_from_slice(&9u32.to_le_bytes());
                } else {
                    bpp_bytes = (bpp >> 3).max(1);
                    pitch = (width.saturating_mul(bpp_bytes) + 0x7f) & !0x7f;
                    aligned_h = height.max(1);
                    unsafe { *d.add(5) = pitch };
                    total_size = u64::from(pitch)
                        .saturating_mul(u64::from(aligned_h))
                        .max(0x1000);
                    seg_pref = 1;
                    out[0x122..0x126].copy_from_slice(&8u32.to_le_bytes());
                }
            }
            _ => {
                return NtStatus::INVALID_PARAMETER.raw();
            }
        }
    }

    let sz32 = total_size.min(u32::MAX as u64) as u32;
    out[0x10..0x18].copy_from_slice(&nvda_flags.to_le_bytes());
    out[0x24..0x28].copy_from_slice(&0x3u32.to_le_bytes());
    out[0x28..0x2c].copy_from_slice(&nv_fmt.to_le_bytes());
    out[0x30..0x34].copy_from_slice(&width.to_le_bytes());
    out[0x34..0x38].copy_from_slice(&height.to_le_bytes());
    out[0x38..0x3c].copy_from_slice(&1u32.to_le_bytes());
    out[0x3c..0x40].copy_from_slice(&1u32.to_le_bytes());
    out[0x40..0x48].copy_from_slice(&1u64.to_le_bytes());
    out[0x6a..0x6e].copy_from_slice(&aligned_h.to_le_bytes());
    out[0x6e..0x72].copy_from_slice(&bpp_bytes.to_le_bytes());
    out[0x72..0x76].copy_from_slice(&seg_pref.to_le_bytes());
    out[0x76..0x7a].copy_from_slice(&seg_pref.to_le_bytes());
    out[0x7a..0x7e].copy_from_slice(&seg_pref.to_le_bytes());
    out[0xce..0xd6].copy_from_slice(&total_size.to_le_bytes());
    out[0x10e..0x112].copy_from_slice(&pitch.to_le_bytes());
    out[0x112..0x116].copy_from_slice(&sz32.to_le_bytes());
    out[0x116..0x11e].copy_from_slice(&total_size.to_le_bytes());
    out[0x1ca..0x1ce].copy_from_slice(&sz32.to_le_bytes());
    out[0x1e6..0x1ea].copy_from_slice(&a.std_type.to_le_bytes());

    a.alloc_priv_size = NVKM_PRIV_SIZE;
    a.res_priv_size = 0;
    NtStatus::SUCCESS.raw()
}
unsafe extern "system" fn dxgk_ddi_create_context(
    h_device: Pvoid,
    args: *mut DxgkArgCreateContext,
) -> NtStatusRaw {
    if h_device.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let dev = unsafe { &*h_device.cast::<WddmDeviceWrapper>() };
    if dev.adapter.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *dev.adapter };
    let arg = unsafe { &mut *args };
    let handle = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        match ctx
            .wddm_state
            .create_context(dev.handle, arg.node_ordinal, arg.engine_affinity)
        {
            Ok(h) => h,
            Err(nv_err) => {
                klog::record(
                    b"CrCxErr",
                    u64::from(arg.node_ordinal),
                    u64::from(arg.flags),
                    u64::from(nv_err.0),
                    0,
                );
                return NtStatus::from_nv_status(nv_err).raw();
            }
        }
    };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmContextWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_context(handle);
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }
    let is_gdi = (arg.flags & 0x2) != 0;
    let is_va = (arg.flags & 0x4) != 0;
    let needs_dma_buf = !is_va || is_gdi;
    unsafe {
        let w = raw.cast::<WddmContextWrapper>();
        (*w).adapter = dev.adapter;
        (*w).handle = handle;
        (*w).node_ordinal = arg.node_ordinal;
        // 621.01 0x141904659, the exposed adapter count here is one.
        (*w).physical_adapter = if arg.engine_affinity == 0 {
            0
        } else {
            arg.engine_affinity.trailing_zeros()
        };
        if !arg.private_driver_data.is_null() && arg.private_driver_data_size >= 0x0db4 {
            let pdata = core::slice::from_raw_parts_mut(
                arg.private_driver_data.cast::<u8>(),
                arg.private_driver_data_size as usize,
            );
            let magic = u32::from_le_bytes(pdata[0..4].try_into().unwrap());
            if let Some(info) = GpContext::decode(pdata) {
                let ok = {
                    let _guard = ctx.state_lock.lock_raise_to_dpc();
                    if ctx.wddm_state.bind_gp(handle, info) {
                        ctx.wddm_state.set_standalone_members(handle, pdata);
                        true
                    } else {
                        let _ = ctx.wddm_state.destroy_context(handle);
                        false
                    }
                };
                if !ok {
                    klog::record(
                        b"CtxReject",
                        u64::from(handle),
                        u64::from(info.mode) << 8 | u64::from(info.index),
                        u64::from(info.name),
                        u64::from(info.parent),
                    );
                    ExFreePoolWithTag(raw, NVWIN_POOL_TAG);
                    return NtStatus::INSUFFICIENT_RESOURCES.raw();
                }
            }
            let sub_magic = u32::from_le_bytes(pdata[0x0c..0x10].try_into().unwrap());
            if magic == nv_win_abi::wddm::NVL_ESC_SIGNATURE
                && (sub_magic == 0x4e56_4458 || sub_magic == 0x4e56_474c)
            {
                pdata[0x0d70..0x0d74].copy_from_slice(&handle.to_le_bytes());
                pdata[0x0d74..0x0d78].copy_from_slice(&1u32.to_le_bytes());
                pdata[0x0d80..0x0d84].copy_from_slice(&1u32.to_le_bytes());
                pdata[0x0d90..0x0d98].copy_from_slice(&u64::from(handle).to_le_bytes());
                pdata[0x0dac..0x0db0].copy_from_slice(&0x10000u32.to_le_bytes());
                pdata[0x0db0..0x0db4].copy_from_slice(&0x4000u32.to_le_bytes());
            }
        }
        arg.h_context = raw;
        arg.context_info = DxgkContextInfo {
            dma_buffer_size: if needs_dma_buf { 0x10000 } else { 0 },
            dma_buffer_segment_set: if needs_dma_buf { 2 } else { 0 },
            dma_buffer_private_data_size: if (arg.flags & 1) != 0 { 0 } else { 0x4000 },
            allocation_list_size: if needs_dma_buf { 0x200 } else { 0 },
            patch_location_list_size: 0,
            reserved: 0,
            caps: 1, // NoPatchingRequired
            paging_companion_node_id: 0,
        };
    }
    klog::record(
        b"CreateCtx",
        u64::from(handle),
        u64::from(arg.node_ordinal),
        u64::from(arg.flags),
        u64::from(arg.private_driver_data_size),
    );
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_context(h_context: Pvoid) -> NtStatusRaw {
    if h_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let w = unsafe { &*h_context.cast::<WddmContextWrapper>() };
    paging_summary();
    klog::record(
        b"DestrCtx",
        u64::from(w.handle),
        u64::from(w.node_ordinal),
        u64::from(LAST_SUBMITTED_NODE_FENCE[2].load(Ordering::Acquire)),
        u64::from(LAST_NOTIFIED_NODE_FENCE[2].load(Ordering::Acquire)),
    );
    if w.node_ordinal == 4 {
        klog::record(
            b"NodeSt",
            (u64::from(LAST_SUBMITTED_NODE_FENCE[0].load(Ordering::Acquire)) << 16)
                | u64::from(LAST_NOTIFIED_NODE_FENCE[0].load(Ordering::Acquire)),
            (u64::from(LAST_SUBMITTED_NODE_FENCE[1].load(Ordering::Acquire)) << 16)
                | u64::from(LAST_NOTIFIED_NODE_FENCE[1].load(Ordering::Acquire)),
            (u64::from(LAST_SUBMITTED_NODE_FENCE[3].load(Ordering::Acquire)) << 16)
                | u64::from(LAST_NOTIFIED_NODE_FENCE[3].load(Ordering::Acquire)),
            (u64::from(LAST_SUBMITTED_NODE_FENCE[4].load(Ordering::Acquire)) << 16)
                | u64::from(LAST_NOTIFIED_NODE_FENCE[4].load(Ordering::Acquire)),
        );
    }
    if !w.adapter.is_null() {
        let ctx = unsafe { &mut *w.adapter };
        if !ctx.hw_exec.is_null() {
            let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
            let gsp_opt = if ctx.gsp_session.is_null() {
                None
            } else {
                Some(unsafe { &mut *ctx.gsp_session })
            };
            {
                let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
                ctx.wddm_state.withdraw_context_root(w.handle);
            }
            unsafe { (*ctx.hw_exec).destroy_channel(gsp_opt, &mut ctx.bar0_map, w.handle) };
        }
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.paging_batches.discard_context(h_context as usize);
        let _ = ctx.wddm_state.destroy_context(w.handle);
    }
    unsafe { ExFreePoolWithTag(h_context, NVWIN_POOL_TAG) };
    NtStatus::SUCCESS.raw()
}

// Temporary VM measurement. Retain only counts and first failing shapes.
// Counters 0..17 are raw WDK op frequencies, 18..23 DMA emission
// for transfer/fill/signal and submission with a nonempty range.
// 24..27 classify fills, 28..31 count lost DMA ranges and rejected ops.
static PG_OBS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
static PG_FIRST: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

fn pg_hit(i: usize) -> u32 {
    PG_OBS[i].fetch_add(1, Ordering::Relaxed)
}

#[inline(never)]
fn paging_summary() {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let n = PG_OBS[9]
        .load(Ordering::Relaxed)
        .wrapping_add(PG_OBS[8].load(Ordering::Relaxed))
        .wrapping_add(PG_OBS[16].load(Ordering::Relaxed))
        .wrapping_add(PG_OBS[31].load(Ordering::Relaxed))
        .wrapping_add(PG_OBS[21].load(Ordering::Relaxed));
    if LAST.swap(n, Ordering::Relaxed) == n {
        return;
    }
    let get = |n: usize| u64::from(PG_OBS[n].load(Ordering::Relaxed));
    for (i, label) in [
        b"Page0", b"Page1", b"Page2", b"Page3", b"Page4", b"Page5", b"Page6", b"Page7",
    ]
    .iter()
    .enumerate()
    {
        klog::record(
            *label,
            get(4 * i),
            get(4 * i + 1),
            get(4 * i + 2),
            get(4 * i + 3),
        );
    }
    for (i, f) in PG_FIRST.iter().enumerate() {
        let v = f.swap(0, Ordering::Relaxed);
        if v != 0 {
            klog::record(b"PageDif", i as u64, u64::from(v), 0, 0);
        }
    }
}

#[inline(never)]
fn paging_result(arg: &DxgkArgBuildPagingBuffer, before: Pvoid, i: usize, valid: bool) {
    if arg.p_dma_buffer != before {
        pg_hit(18 + i);
    } else if valid && pg_hit(28 + i) == 0 {
        let shape = u32::from(before.is_null())
            | (u32::from(arg.dma_buffer_gpu_va == 0) << 1)
            | (u32::from(arg.dma_buffer_gpu_va < 0x10000) << 2)
            | (u32::from(arg.p_dma_buffer_private_data.is_null()) << 3)
            | (u32::from(arg.h_system_context.is_null()) << 4)
            | (u32::from(arg.dma_buffer_gpu_va >> 32 != 0) << 5)
            | (u32::from(arg.dma_buffer_write_offset != 0) << 6)
            | (arg.dma_size.min(0x7fffff) << 8);
        PG_FIRST[i].store(shape | 0x8000_0000, Ordering::Relaxed);
    }
}

/// WDK supplies disjoint writable DMA and private ranges for the callback.
/// With the declared aperture VidMm supplies the DMA mapping at build time.
#[inline(never)]
unsafe fn build_page_dma(
    ctx: &mut WddmAdapterContext,
    arg: &mut DxgkArgBuildPagingBuffer,
    cmd: paging::Command,
) -> Result<(), NtStatusRaw> {
    if arg.p_dma_buffer.is_null()
        || arg.p_dma_buffer_private_data.is_null()
        || (arg.dma_buffer_private_data_size as usize) < paging::PRIVATE_SIZE
        || arg.p_dma_buffer as usize & 3 != 0
    {
        klog::record(
            b"PgBuild",
            u64::from(arg.operation),
            u64::from(arg.dma_size),
            u64::from(arg.dma_buffer_private_data_size),
            u64::from(arg.p_dma_buffer.is_null()),
        );
        return Err(NtStatus::INVALID_PARAMETER.raw());
    }
    let cap = arg.dma_size.min(paging::DMA_SIZE) as usize;
    let cursor = arg.p_dma_buffer as usize;
    let dma = unsafe { core::slice::from_raw_parts_mut(arg.p_dma_buffer.cast::<u32>(), cap / 4) };
    let private = unsafe {
        core::slice::from_raw_parts_mut(
            arg.p_dma_buffer_private_data.cast::<u8>(),
            paging::PRIVATE_SIZE,
        )
    };
    let id = paging::Identity {
        context: arg.h_system_context as usize,
        private: arg.p_dma_buffer_private_data as usize,
        base: arg.dma_buffer_gpu_va,
    };
    let result = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.paging_batches
            .append(id, arg.dma_buffer_write_offset, cmd, cursor, dma, private)
    };
    let n = match result {
        Ok(n) => n,
        Err(paging::Error::Full) => return Err(0xc01e_0001u32 as i32),
        Err(paging::Error::Invalid) => {
            klog::record(
                b"PgBuild",
                u64::from(arg.operation),
                u64::from(arg.dma_size),
                u64::from(arg.dma_buffer_private_data_size),
                u64::from(arg.dma_buffer_gpu_va == 0) << 8,
            );
            return Err(NtStatus::INVALID_PARAMETER.raw());
        }
    };
    // Each supported request is atomic. If it does not fit, retry it
    // unchanged on the next buffer. Preserve the WDK private cursor.
    core::sync::atomic::fence(Ordering::Release);
    arg.p_dma_buffer = unsafe { arg.p_dma_buffer.cast::<u8>().add(n).cast() };
    Ok(())
}

unsafe extern "system" fn dxgk_ddi_build_paging_buffer(
    miniport_device_context: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &mut *args.cast::<DxgkArgBuildPagingBuffer>() };
    use nv_win_core::wddm_state::PagingOperation;
    if arg.operation < 18 {
        pg_hit(arg.operation as usize);
    }
    let before = arg.p_dma_buffer;
    let operation = match PagingOperation::try_from(arg.operation) {
        Ok(op) => op,
        Err(e) => {
            if pg_hit(31) == 0 {
                PG_FIRST[3].store(arg.operation | 0x8000_0000, Ordering::Relaxed);
            }
            paging_summary();
            return NtStatus::from_nv_status(e).raw();
        }
    };
    match operation {
        PagingOperation::UpdatePageTable => {
            // DXGK_OPERATION_UPDATE_PAGE_TABLE: write native Blackwell Ver3 PDEs/dual-PDE0s/PTEs.
            let upd = unsafe {
                &*(arg
                    .payload
                    .as_ptr()
                    .cast::<DxgkBuildPagingUpdatePageTable>())
            };
            let pt_cpu = upd.page_table_address_lo as *mut u8;
            let repeat = (upd.flags & 1) != 0;
            if upd.update_mode == 0 && !pt_cpu.is_null() && !upd.p_page_table_entries.is_null() {
                let count = upd.num_page_table_entries as usize;
                let start = upd.start_index as usize;
                let mut i = 0usize;
                while i < count {
                    let src = unsafe { *upd.p_page_table_entries.add(if repeat { 0 } else { i }) };
                    let zero_pte = (src.flags & 2) != 0;
                    let valid = (src.flags & 1) != 0 && !zero_pte;
                    // GPU L2 caching (VOLATILE=0) is ONLY coherent with CPU writes for local VRAM (seg == 1, BAR1).
                    // SysMem (Aperture::SystemCoherent) MUST be VOLATILE=1 (cached=false in GPU L2) on PCIe GPUs
                    // so GPU reads always snoop CPU cache and never hit stale GPU L2 lines for pushbuffers/GPFIFO/PTEs!
                    let cached = ((src.flags >> 5) & 0x1f) == 1;
                    let ro = (src.flags & 8) != 0;
                    let seg = ((src.flags >> 5) & 0x1f) as u32;
                    let ap = if seg == 1 {
                        Aperture::Video
                    } else {
                        Aperture::SystemCoherent
                    };
                    let pa = src.page_address << 12;
                    let idx = start + i;
                    // Exact Blackwell GMMU Ver3 sparse/zero encodings (gh100/gb100 dev_mmu.h):
                    // - PTE sparse: VALID=0, PCF=NV_MMU_VER3_PTE_PCF_SPARSE (1 << 3 = 0x08)
                    // - PDE sparse: IS_PTE=0, APERTURE=0, PCF=SPARSE_ATS_NOT_ALLOWED (3 << 3 = 0x18)
                    const V3_PTE_SPARSE: u64 = 0x08;
                    const V3_PDE_SPARSE: u64 = 0x18;
                    match upd.page_table_level {
                        0 if idx < 512 => {
                            let val = if valid {
                                encode_pte_v3_with_kind(
                                    Pte {
                                        address: pa,
                                        aperture: ap,
                                        protection: if ro {
                                            Protection::ReadOnly
                                        } else {
                                            Protection::ReadWriteAtomic
                                        },
                                        cached,
                                        access_counters_disabled: true,
                                    },
                                    6, // NV_MMU_PTE_KIND_GENERIC_MEMORY (required on GB202 VID_MEM)
                                )
                                .unwrap_or(0)
                            } else if zero_pte {
                                V3_PTE_SPARSE
                            } else {
                                0
                            };
                            unsafe {
                                core::ptr::write_volatile(pt_cpu.cast::<u64>().add(idx), val)
                            };
                        }
                        1 if idx < 256 => {
                            let [lo, hi] = if valid {
                                encode_dual_pde0_v3(None, Some((pa, ap, !cached)))
                                    .unwrap_or([V3_PDE_INVALID, V3_PDE_INVALID])
                            } else if zero_pte {
                                [V3_PDE_SPARSE, V3_PDE_SPARSE]
                            } else {
                                [V3_PDE_INVALID, V3_PDE_INVALID]
                            };
                            unsafe {
                                let dst = pt_cpu.cast::<u64>().add(idx * 2);
                                core::ptr::write_volatile(dst, lo);
                                core::ptr::write_volatile(dst.add(1), hi);
                            }
                        }
                        2 | 3 if idx < 512 => {
                            if upd.page_table_level == 3 && idx == crate::hw_exec::KMD_PD2_INDEX {
                                let root = unsafe { MmGetPhysicalAddress(pt_cpu.cast()) };
                                let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
                                if let Some(pde) = ctx.wddm_state.private_root_entry(root) {
                                    unsafe {
                                        core::ptr::write_volatile(
                                            pt_cpu.cast::<u64>().add(idx),
                                            pde,
                                        )
                                    };
                                    i += 1;
                                    continue;
                                }
                                // VidMm initializes the whole PD2 before SetRoot.
                                // Complete the store under the publication lock.
                                let val = if valid {
                                    encode_pde_v3(pa, ap, !cached).unwrap_or(V3_PDE_INVALID)
                                } else if zero_pte {
                                    V3_PDE_SPARSE
                                } else {
                                    V3_PDE_INVALID
                                };
                                unsafe {
                                    core::ptr::write_volatile(pt_cpu.cast::<u64>().add(idx), val)
                                };
                                i += 1;
                                continue;
                            }
                            let val = if valid {
                                encode_pde_v3(pa, ap, !cached).unwrap_or(V3_PDE_INVALID)
                            } else if zero_pte {
                                V3_PDE_SPARSE
                            } else {
                                V3_PDE_INVALID
                            };
                            unsafe {
                                core::ptr::write_volatile(pt_cpu.cast::<u64>().add(idx), val)
                            };
                        }
                        _ => {}
                    }
                    i += 1;
                }
                core::sync::atomic::fence(Ordering::SeqCst);
            }
        }
        PagingOperation::FlushTlb => {
            // DXGK_OPERATION_FLUSH_TLB: synchronous Blackwell GB202 MMU TLB + L2 sysmem flush.
            crate::hw_exec::flush_tlb_gb202(&mut ctx.bar0_map);
        }
        PagingOperation::FillVirtual => {
            // DXGK_OPERATION_VIRTUAL_FILL, 621.01 0x14199eb30, 0x141999530.
            // Emit Blackwell DMA_COPY (0xcab5, subch 4) REMAP_CONST_A fill commands into p_dma_buffer.
            let fv = unsafe {
                core::ptr::read(arg.payload.as_ptr().cast::<DxgkBuildPagingFillVirtual>())
            };
            let dst_base = fv.destination_virtual_address;
            let total = fv.fill_size_in_bytes;
            let pat = fv.fill_pattern;
            if pat != 0 {
                pg_hit(24);
            }
            if fv.h_allocation.is_null() {
                pg_hit(25);
            }
            if total >= 0x400000 {
                pg_hit(26);
            }
            if arg.dma_buffer_gpu_va == 0 {
                pg_hit(27);
            }
            if total != 0 {
                let cmd = paging::Command::Fill {
                    dst: dst_base,
                    bytes: total,
                    pattern: pat,
                };
                if let Err(e) = unsafe { build_page_dma(ctx, arg, cmd) } {
                    return e;
                }
            }
            paging_result(arg, before, 1, dst_base != 0 && total >= 4);
        }
        PagingOperation::TransferVirtual => {
            // DXGK_OPERATION_VIRTUAL_TRANSFER (WDDM 2.0+):
            // Emit Blackwell DMA_COPY (0xcab5, subch 4) linear pitch copy into p_dma_buffer.
            let tv = unsafe {
                core::ptr::read(
                    arg.payload
                        .as_ptr()
                        .cast::<DxgkBuildPagingTransferVirtual>(),
                )
            };
            let src_base = tv.source_virtual_address;
            let dst_base = tv.destination_virtual_address;
            let total = tv.transfer_size_in_bytes;
            if total != 0 {
                let cmd = paging::Command::Transfer {
                    src: src_base,
                    dst: dst_base,
                    bytes: total,
                    direction: tv.transfer_direction,
                };
                if let Err(e) = unsafe { build_page_dma(ctx, arg, cmd) } {
                    return e;
                }
            }
            paging_result(arg, before, 0, src_base != 0 && dst_base != 0 && total != 0);
        }
        PagingOperation::Discard => {
            // DXGK_OPERATION_DISCARD_CONTENT (stock 0x14194adb5): hint only.
        }
        PagingOperation::MapAperture | PagingOperation::UnmapAperture => {
            // Aperture map/unmap. WDDM 2.6 does not expose MAP_APERTURE_SEGMENT2.
            crate::hw_exec::flush_tlb_gb202(&mut ctx.bar0_map);
        }
        PagingOperation::InitContextResource => {
            // DXGK_OPERATION_INIT_CONTEXT_RESOURCE (stock 0x14194aeee)
        }
        PagingOperation::UpdateContextAllocation => {
            // DXGK_OPERATION_UPDATE_CONTEXT_ALLOCATION (stock 0x14194af08)
            crate::hw_exec::flush_tlb_gb202(&mut ctx.bar0_map);
        }
        PagingOperation::NotifyResidency => {
            // DXGK_OPERATION_NOTIFY_RESIDENCY (stock 0x14194aeb6):
            // Track allocation residency transitions cleanly.
            #[repr(C)]
            struct NotifyResidencyArgs {
                h_allocation: Pvoid,
                seg_id: u32,
                _pad0: u32,
                seg_offset: u64,
                flags: u32,
            }
            let nr = unsafe { &*(arg.payload.as_ptr().cast::<NotifyResidencyArgs>()) };
            if (nr.flags & 1) != 0 {
                crate::hw_exec::flush_tlb_gb202(&mut ctx.bar0_map);
            }
        }
        PagingOperation::SignalMonitoredFence => {
            let cmd = paging::Command::Signal {
                dst: arg.payload[0],
                value: arg.payload[1],
            };
            if let Err(e) = unsafe { build_page_dma(ctx, arg, cmd) } {
                return e;
            }
            paging_result(arg, before, 2, true);
        }
    }
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let _ = ctx
        .wddm_state
        .build_paging_op(arg.operation, 0, 0, 0, Aperture::Video, None);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_submit_command(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSubmitCommand,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let fence_id = arg.submission_fence_id;
    let (ch, node_ord, physical) = if arg.h_context.is_null() {
        (0u32, arg.node_ordinal, arg.engine_ordinal)
    } else {
        let cw = unsafe { &*arg.h_context.cast::<WddmContextWrapper>() };
        (cw.handle, cw.node_ordinal, cw.physical_adapter)
    };
    if let Some(lane) = gp_lane(node_ord, physical) {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = reserve_gp_sequence(&mut ctx.gp_sequences, lane);
    }
    let eng_ord = arg.engine_ordinal;
    let mut completed_now = true;
    let start = arg.dma_buffer_submission_start_offset;
    let end = arg.dma_buffer_submission_end_offset;
    let sub_len = end.saturating_sub(start);
    if !ctx.hw_exec.is_null()
        && ch != 0
        && arg.dma_buffer_virtual_address >= 0x10000
        && sub_len >= 8
        && (sub_len & 3) == 0
    {
        if let Ok(gp) = nv_win_core::channels::GpEntry::encode(
            nv_win_core::channels::HostFormat::Hopper { segment_base: 0 },
            arg.dma_buffer_virtual_address
                .wrapping_add(u64::from(start)),
            sub_len,
            false,
        ) {
            let hw = unsafe { &mut *ctx.hw_exec };
            if let Some(ch_idx) = hw.find_channel(ch) {
                crate::hw_exec::flush_tlb_gb202(&mut ctx.bar0_map);
                completed_now = unsafe {
                    hw.submit_async(&mut ctx.bar0_map, ch_idx, &[gp.0], fence_id, eng_ord, 5_000)
                };
            }
        }
    }
    // The spin budget expiring leaves work outstanding. Publish only
    // after submit_async has made the channel's pending fence visible.
    if (node_ord as usize) < 8 {
        LAST_SUBMITTED_NODE_ENG[node_ord as usize].store(eng_ord, Ordering::Release);
        LAST_SUBMITTED_NODE_FENCE[node_ord as usize].fetch_max(fence_id, Ordering::AcqRel);
    }
    klog::record(
        b"Submit",
        u64::from(fence_id),
        u64::from(node_ord),
        u64::from(sub_len),
        arg.dma_buffer_virtual_address,
    );
    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.submit_command(ch, fence_id, false);
    }
    unsafe { notify_if_idle(ctx, completed_now, fence_id, node_ord, eng_ord) };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_submit_command_virtual(
    miniport_device_context: Pvoid,
    args: *const DxgkArgSubmitCommandVirtual,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let (mut ch, node_ord, physical) = if arg.h_context.is_null() {
        (0, arg.node_ordinal, arg.engine_ordinal)
    } else {
        let w = unsafe { &*arg.h_context.cast::<WddmContextWrapper>() };
        (w.handle, w.node_ordinal, w.physical_adapter)
    };
    let Some(lane) = gp_lane(node_ord, physical) else {
        return NtStatus::INVALID_PARAMETER.raw();
    };
    let fence_id = arg.submission_fence_id;
    let mut indexed = false;
    let eng_ord = arg.engine_ordinal;
    if arg.flags & 1 != 0 {
        pg_hit(21);
        if arg.dma_buffer_size != 0 && arg.dma_buffer_virtual_address != 0 {
            pg_hit(22);
        }
    }
    static PG_INTERVAL: AtomicU32 = AtomicU32::new(0);
    if PG_INTERVAL
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(1024)
    {
        paging_summary();
    }

    // Decode pre-encoded 64-bit Blackwell GPFIFO entries from nvcuda64.dll's NVDA private data.
    // CRITICAL: use `dma_buffer_umd_private_data_size` (actual UMD payload copied by dxgkrnl),
    // NOT `dma_buffer_private_data_size` (full reusable 0x400 kernel buffer with stale tail bytes!).
    let mut gp_entries = [0u64; nv_win_core::wddm_state::INLINE_GP_CAPACITY];
    let mut gp_count = 0usize;
    let mut d3d_gp_va = 0u64;
    let mut d3d_gp_count = 0u32;
    let mut d3d_sub_n = 0u8;
    let mut d3d_pre_n = 0u8;
    let mut d3d_sub_counts = [0u32; GP_CHANNELS];
    let mut d3d_sub_offsets = [0u32; GP_CHANNELS];
    let mut d3d_has_extra = false;
    let umd_priv_sz = if arg.dma_buffer_umd_private_data_size != 0 {
        arg.dma_buffer_umd_private_data_size
            .min(arg.dma_buffer_private_data_size)
    } else {
        arg.dma_buffer_private_data_size
    };
    // The KMD paging path owns its own fixed-size data. UMD payloads
    // and the contiguous fallback are distinct from the private ranges.
    let paging_dma = arg.flags & 1 != 0 && arg.dma_buffer_size != 0;
    if arg.flags & 1 == 0 && !arg.dma_buffer_private_data.is_null() && umd_priv_sz >= 0x10 {
        let pdata = unsafe {
            core::slice::from_raw_parts(
                arg.dma_buffer_private_data.cast::<u8>(),
                umd_priv_sz as usize,
            )
        };
        let magic = u32::from_le_bytes(pdata[0..4].try_into().unwrap());
        if magic == nv_win_abi::wddm::NVL_ESC_SIGNATURE {
            let off = u32::from_le_bytes(pdata[0x0c..0x10].try_into().unwrap()) as usize;
            let h18_hdr = if pdata.len() >= 0x1c {
                u32::from_le_bytes(pdata[0x18..0x1c].try_into().unwrap())
            } else {
                0
            };
            let h20_hdr = if pdata.len() >= 0x28 {
                u64::from_le_bytes(pdata[0x20..0x28].try_into().unwrap())
            } else {
                0
            };
            // Exact stock nvlddmkm.sys 0x140e3c72a + 0x140e3cf3b..0x140e3cfc1:
            // inline GPFIFO entries at off == 0x354 are ONLY used when gp_va (pdata[0x20]) == 0,
            // and bounded by h18 (pdata[0x18]) so stale tail bytes are never read.
            if (off == 0x30 || (off == 0x354 && h20_hdr == 0)) && off + 8 <= pdata.len() {
                let count = if off == 0x354 { Some(h18_hdr) } else { None };
                gp_count = nv_win_core::wddm_state::decode_inline_gp(
                    &pdata[off..],
                    count,
                    &mut gp_entries,
                );
            }
            if gp_count == 0 && off >= 0x28 {
                // NVDA private data fields (nvlddmkm.sys 0x140e3c6a0 + 0x140e59173..0x140e595a0):
                // - pdata[0x18]: primary gp_count
                // - pdata[0x20]: GPU-resident GPFIFO array base VA
                // - pdata[0x28] bit 5 (0x20): context redirect -> pdata[0x164]
                // - pdata[0x170..0x270] + pdata[0x270]: prefix GP words and inclusive last index
                // - pdata[0x274]: TSG sub-channel count (0..=16)
                // - pdata[0x27c + s*8] / pdata[0x280 + s*8]: (u32 count, u32 byte_offset) for sub-channel s
                let redirect = if pdata.len() >= 0x168 && pdata[0x28] & 0x20 != 0 {
                    Some(u32::from_le_bytes(pdata[0x164..0x168].try_into().unwrap()))
                } else {
                    None
                };
                let effective = {
                    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
                    ctx.wddm_state.effective_gp(ch, redirect)
                };
                if redirect.is_some() && effective.is_none() {
                    return NtStatus::INVALID_PARAMETER.raw();
                }
                let route = if let Some((target, role)) = effective {
                    ch = target;
                    role
                } else {
                    GpContext::default()
                };
                let h18 = if pdata.len() >= 0x1c {
                    u32::from_le_bytes(pdata[0x18..0x1c].try_into().unwrap())
                } else {
                    0
                };
                let h20 = if pdata.len() >= 0x28 {
                    u64::from_le_bytes(pdata[0x20..0x28].try_into().unwrap())
                } else {
                    0
                };
                if h20 >= 0x10000 && (h20 & 7) == 0 {
                    d3d_gp_va = h20;
                    if h18 > 0 && h18 <= 65000 {
                        d3d_gp_count = h18;
                    } else if h18 > 65000 {
                        klog::record(
                            b"D3dBig",
                            u64::from(node_ord),
                            u64::from(fence_id),
                            u64::from(h18),
                            0,
                        );
                    }
                    // Translate once, before either the scratch or streaming producer.
                    // Slot zero of an indexed prefix is independent of the scalar flag.
                    // 0x140e3c80b, 0x140e39e09: explicit alternate channel
                    // has priority over the indexed producer.
                    let group = route.indexed()
                        && off == 0x354
                        && pdata.len() >= 0x2a
                        && (pdata[0x29] & 0x20) == 0;
                    // The resident path is entered only with gp_count == 0
                    // (0x140e3c72a..731). Reuse the inline staging space.
                    let prefix = gp_entries
                        .first_chunk_mut::<{ nv_win_core::wddm_state::GP_PREFIX_CAPACITY }>()
                        .unwrap();
                    match nv_win_core::wddm_state::decode_gp_prefix(pdata, group, prefix) {
                        Some(n) => {
                            indexed = group && n != 0;
                            d3d_pre_n = n as u8;
                            d3d_has_extra = n != 0;
                        }
                        None => return NtStatus::INVALID_PARAMETER.raw(),
                    }
                    // Multi-subchannel TSG table at pdata[0x274..] for ALL nodes (0x140e5920b..0x140e59597).
                    if group && pdata.len() >= 0x284 {
                        let sub_n = u32::from_le_bytes(pdata[0x274..0x278].try_into().unwrap());
                        if sub_n != 0 && route.mode == 1 && !indexed {
                            return NtStatus::INVALID_PARAMETER.raw();
                        }
                        if sub_n > 0 && sub_n as usize <= GP_CHANNELS {
                            let lim = sub_n as usize;
                            let mut s = 0usize;
                            while s < lim && 0x284 + s * 8 <= pdata.len() {
                                let sc = u32::from_le_bytes(
                                    pdata[0x27c + s * 8..0x280 + s * 8].try_into().unwrap(),
                                );
                                let so = u32::from_le_bytes(
                                    pdata[0x280 + s * 8..0x284 + s * 8].try_into().unwrap(),
                                ) & !7u32;
                                d3d_sub_counts[s] = sc;
                                d3d_sub_offsets[s] = so;
                                if sc > 0 && (s > 0 || d3d_gp_count == 0) {
                                    d3d_has_extra = true;
                                }
                                s += 1;
                            }
                            d3d_sub_n = s as u8;
                        }
                    }
                } else if pdata.len() >= 0x278 {
                    let first_pre = u64::from_le_bytes(pdata[0x170..0x178].try_into().unwrap());
                    let last_pre = u32::from_le_bytes(pdata[0x270..0x274].try_into().unwrap());
                    let sub_n = u32::from_le_bytes(pdata[0x274..0x278].try_into().unwrap());
                    if first_pre != 0 || last_pre != 0 || sub_n != 0 || h18 != 0 {
                        klog::record(
                            b"D3dNo20",
                            u64::from(node_ord),
                            u64::from(fence_id),
                            u64::from(h18),
                            (u64::from(sub_n) << 16) | u64::from(last_pre),
                        );
                    }
                }
            } else if gp_count == 0 {
                // Unknown/D3D11/DWM NVDA layout: log and complete cleanly without slamming
                // non-GPFIFO metadata into the GB202 host engine.
                klog::record(
                    b"SubOth",
                    u64::from(ch),
                    (u64::from(node_ord) << 32) | u64::from(fence_id),
                    off as u64,
                    u64::from(umd_priv_sz),
                );
            }
        }
    }
    if !paging_dma
        && gp_count == 0
        && d3d_gp_count == 0
        && !d3d_has_extra
        && arg.dma_buffer_virtual_address >= 0x10000
        && arg.dma_buffer_size >= 8
        && (arg.dma_buffer_size & 3) == 0
    {
        if let Ok(gp) = nv_win_core::channels::GpEntry::encode(
            nv_win_core::channels::HostFormat::Hopper { segment_base: 0 },
            arg.dma_buffer_virtual_address,
            arg.dma_buffer_size,
            false,
        ) {
            gp_entries[0] = gp.0;
            gp_count = 1;
        }
    }
    let mut completed_now = true;
    let ch_in_flight = if !ctx.hw_exec.is_null() {
        let hw_ro = unsafe { &*ctx.hw_exec };
        hw_ro.find_channel(ch).map_or(false, |ci| {
            hw_ro.channels[ci].submitted_fence.load(Ordering::Acquire)
                > hw_ro.channels[ci].notified_fence.load(Ordering::Acquire)
        })
    } else {
        false
    };
    let node_q_busy =
        (node_ord as usize) < 8 && D3D_Q_NODE_CNT[node_ord as usize].load(Ordering::Acquire) > 0;
    if !ctx.hw_exec.is_null()
        && (paging_dma
            || d3d_gp_count > 0
            || d3d_has_extra
            || gp_count > 0
            || ch_in_flight
            || node_q_busy)
    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let head = ctx.d3d_q_head.load(Ordering::Acquire);
        let tail = ctx.d3d_q_tail.load(Ordering::Acquire);
        if tail.wrapping_sub(head) < 256 {
            let slot = &mut ctx.d3d_q[(tail & 255) as usize];
            // The submitted base includes the prior flush offset. Select
            // only the newly flushed spans and snapshot them in the
            // reserved queue slot before publishing the sequence or tail.
            if paging_dma {
                let id = paging::Identity {
                    context: arg.h_context as usize,
                    private: arg.dma_buffer_private_data as usize,
                    base: arg.dma_buffer_virtual_address,
                };
                match ctx.paging_batches.take(
                    id,
                    arg.dma_buffer_size,
                    arg.dma_buffer_private_data_size,
                    &mut slot.pre_gp,
                ) {
                    Ok(n) => {
                        slot.pre_n = n as u16;
                        PG_OBS[23].fetch_add(n as u32, Ordering::Relaxed);
                    }
                    Err(_) => {
                        klog::record(
                            b"PgSub",
                            2 | (u64::from(id.base == 0) << 8) | (u64::from(id.private == 0) << 9),
                            u64::from(arg.dma_buffer_size),
                            u64::from(arg.dma_buffer_private_data_size),
                            u64::from(arg.dma_buffer_umd_private_data_size),
                        );
                        return NtStatus::INVALID_PARAMETER.raw();
                    }
                }
            } else {
                let n = if d3d_gp_count == 0 && !d3d_has_extra {
                    gp_count
                } else {
                    d3d_pre_n as usize
                };
                slot.pre_n = n as u16;
                slot.pre_gp[..n].copy_from_slice(&gp_entries[..n]);
            }
            let sequence = reserve_gp_sequence(&mut ctx.gp_sequences, lane).unwrap();
            if (node_ord as usize) < 8 {
                D3D_Q_NODE_CNT[node_ord as usize].fetch_add(1, Ordering::AcqRel);
            }
            slot.sequence = sequence;
            slot.lane = lane as u8;
            slot.indexed = indexed;
            slot.ch = ch;
            slot.node_ord = node_ord;
            slot.eng_ord = eng_ord;
            slot.fence_id = fence_id;
            slot.gp_va = d3d_gp_va;
            slot.gp_count = d3d_gp_count;
            slot.sub_n = d3d_sub_n;
            slot._pad = 0;
            slot.sub_counts = d3d_sub_counts;
            slot.sub_offsets = d3d_sub_offsets;
            ctx.d3d_q_tail
                .store(tail.wrapping_add(1), Ordering::Release);
            completed_now = false;
        } else {
            klog::record(
                b"D3dDrop",
                u64::from(node_ord),
                u64::from(fence_id),
                u64::from(d3d_gp_count),
                u64::from(d3d_sub_n),
            );
            return NtStatus::INSUFFICIENT_RESOURCES.raw();
        }
    } else {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = reserve_gp_sequence(&mut ctx.gp_sequences, lane);
    }

    // Publish node submitted fence AFTER enqueueing into d3d_q or submitting to hw_exec
    // so hw_completion_poller never observes target > notified before the work is visible.
    if (node_ord as usize) < 8 {
        LAST_SUBMITTED_NODE_ENG[node_ord as usize].store(eng_ord, Ordering::Release);
        LAST_SUBMITTED_NODE_FENCE[node_ord as usize].fetch_max(fence_id, Ordering::AcqRel);
    }

    {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.submit_command(ch, fence_id, true);
    }
    unsafe { notify_if_idle(ctx, completed_now, fence_id, node_ord, eng_ord) };
    NtStatus::SUCCESS.raw()
}

#[inline(never)]
unsafe fn notify_if_idle(
    ctx: &WddmAdapterContext,
    completed_now: bool,
    fence_id: u32,
    node_ord: u32,
    eng_ord: u32,
) {
    // Fast path: notify completion immediately ONLY if hardware already finished AND no other
    // channel or queued d3d_q item on this node is still in flight (strict per-node monotonicity).
    if completed_now && fence_id != 0 {
        let mut node_busy = (node_ord as usize) < 8
            && D3D_Q_NODE_CNT[node_ord as usize].load(Ordering::Acquire) > 0;
        if !node_busy && !ctx.hw_exec.is_null() {
            let hw = unsafe { &*ctx.hw_exec };
            for c in hw.channels.iter() {
                if c.sem_cpu_va.load(Ordering::Acquire) != 0 && c.node_ordinal == node_ord {
                    let s = c.submitted_fence.load(Ordering::Acquire);
                    let n = c.notified_fence.load(Ordering::Acquire);
                    if s != n && s.wrapping_sub(n) < 0x8000_0000 {
                        node_busy = true;
                        break;
                    }
                }
            }
        }
        if !node_busy {
            unsafe { notify_dma_completed_sync(ctx, fence_id, node_ord, eng_ord) };
        }
    }
}

#[inline(never)]
unsafe fn notify_dma_preempted_sync(
    ctx: &WddmAdapterContext,
    preemption_fence_id: u32,
    node_ordinal: u32,
    engine_ordinal: u32,
    last_completed_fence_id: u32,
) {
    let Some(sync_exec) = ctx.dxgk_interface.dxgk_cb_synchronize_execution else {
        return;
    };
    let mut payload = SyncNotifyCtx {
        dxgk_interface: &ctx.dxgk_interface,
        data: DxgkArgCbNotifyInterruptData {
            interrupt_type: 2, // DXGK_INTERRUPT_DMA_PREEMPTED
            _pad0: 0,
            // WDK DmaPreempted layout: +0x08 PreemptionFenceId, +0x0C LastCompletedFenceId,
            // +0x10 NodeOrdinal, +0x14 EngineOrdinal.
            submission_fence_id: preemption_fence_id,
            node_ordinal: last_completed_fence_id,
            engine_ordinal: node_ordinal,
            _pad1: engine_ordinal,
            payload_tail: [0; 6],
            flags: 0,
            _pad2: 0,
        },
    };
    let mut ret: u8 = 0;
    unsafe {
        let _ = sync_exec(
            ctx.dxgk_interface.device_handle,
            sync_notify_dma_completed,
            (&mut payload as *mut SyncNotifyCtx).cast(),
            0,
            &mut ret,
        );
    }
}
unsafe extern "system" fn dxgk_ddi_preempt_command(
    miniport_device_context: Pvoid,
    args: *const DxgkArgPreemptCommand,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let arg = unsafe { &*args };
    let fence = arg.preemption_fence_id;
    let node_ord = arg.node_ordinal;
    let eng_ord = arg.engine_ordinal;
    klog::record(
        b"Preempt",
        u64::from(fence),
        u64::from(node_ord),
        u64::from(eng_ord),
        u64::from(arg.flags),
    );
    let last_done = if (node_ord as usize) < 8 {
        LAST_NOTIFIED_NODE_FENCE[node_ord as usize].load(Ordering::Acquire)
    } else {
        0
    };
    let last_sub = if (node_ord as usize) < 8 {
        LAST_SUBMITTED_NODE_FENCE[node_ord as usize].load(Ordering::Acquire)
    } else {
        0
    };
    let queued = D3D_Q_NODE_CNT
        .get(node_ord as usize)
        .is_some_and(|count| count.load(Ordering::Acquire) != 0);
    let st = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        ctx.wddm_state.preempt_command(fence)
    };
    if (node_ord as usize) < 8 && !preempt_ready(last_sub, last_done, queued) {
        // Node has live GPU work in flight: defer DmaPreempted until DMA_BUFFER_BOUNDARY finishes
        // in hw_completion_poller so VidSch does not resubmit already-executing GPU packets.
        PENDING_PREEMPT_ENG[node_ord as usize].store(eng_ord, Ordering::Release);
        PENDING_PREEMPT_FENCE[node_ord as usize].store(fence, Ordering::Release);
    } else {
        unsafe { notify_dma_preempted_sync(ctx, fence, node_ord, eng_ord, last_done) };
    }
    NtStatus::from_nv_status(st).raw()
}

unsafe extern "system" fn dxgk_ddi_control_interrupt(
    miniport_device_context: Pvoid,
    interrupt_type: u32,
    enable: u8,
) -> NtStatusRaw {
    klog::record(
        b"CtrlInt",
        u64::from(interrupt_type),
        u64::from(enable),
        0,
        0,
    );
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    NtStatus::from_nv_status(
        ctx.wddm_state
            .control_interrupt(interrupt_type, enable != 0),
    )
    .raw()
}

unsafe extern "system" fn dxgk_ddi_escape(
    miniport_device_context: Pvoid,
    escape: *const DxgkArgEscape,
) -> NtStatusRaw {
    if miniport_device_context.is_null() || escape.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let esc = unsafe { &*escape };
    if esc.private_driver_data.is_null() || esc.private_driver_data_size == 0 {
        return NtStatus::INVALID_PARAMETER.raw();
    }

    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let buf = unsafe {
        core::slice::from_raw_parts_mut(
            esc.private_driver_data.cast::<u8>(),
            esc.private_driver_data_size as usize,
        )
    };
    // Handle pointer-bearing `NV2080_CTRL_CMD_GR_GET_INFO` (`0x2080_1201`) at PASSIVE_LEVEL
    // before raising to DISPATCH_LEVEL (for both RM_CONTROL 0x0500_0024 and RM_CONTROL_INLINE 0x0500_002b).
    if buf.len() >= 0x50 {
        let eid = u32::from_le_bytes(buf[0x10..0x14].try_into().unwrap());
        let (gr_cnt, gr_uptr, status_off) = if eid == 0x0500_002b && buf.len() >= 0x54 {
            let cmd = u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap());
            let psize = u32::from_le_bytes(buf[0x3c..0x40].try_into().unwrap()) as usize;
            if cmd == 0x2080_1201 && psize >= 16 {
                let cnt = u32::from_le_bytes(buf[0x44..0x48].try_into().unwrap()) as usize;
                let uptr = u64::from_le_bytes(buf[0x4c..0x54].try_into().unwrap());
                (cnt, uptr, 0x40usize)
            } else {
                (0, 0, 0)
            }
        } else if eid == 0x0500_0024 && buf.len() >= 0x50 {
            let cmd = u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap());
            let params_uptr = u64::from_le_bytes(buf[0x40..0x48].try_into().unwrap());
            let psize = u32::from_le_bytes(buf[0x48..0x4c].try_into().unwrap()) as usize;
            if cmd == 0x2080_1201
                && psize >= 16
                && params_uptr >= 0x10000
                && params_uptr < 0x0000_7fff_ffff_0000
            {
                let mut hdr16 = [0u8; 16];
                unsafe {
                    core::ptr::copy_nonoverlapping(params_uptr as *const u8, hdr16.as_mut_ptr(), 16)
                };
                let cnt = u32::from_le_bytes(hdr16[0..4].try_into().unwrap()) as usize;
                let uptr = u64::from_le_bytes(hdr16[8..16].try_into().unwrap());
                (cnt, uptr, 0x4cusize)
            } else {
                (0, 0, 0)
            }
        } else {
            (0, 0, 0)
        };
        if gr_cnt > 0 && gr_cnt <= 64 && gr_uptr >= 0x10000 && gr_uptr < 0x0000_7fff_ffff_0000 {
            let bytes = gr_cnt * 8;
            let ep = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, bytes, NVWIN_POOL_TAG) };
            if !ep.is_null() {
                let eslice = unsafe { core::slice::from_raw_parts_mut(ep.cast::<u8>(), bytes) };
                unsafe {
                    core::ptr::copy_nonoverlapping(gr_uptr as *const u8, eslice.as_mut_ptr(), bytes)
                };
                nv_win_core::rmapi::fill_gr_info_entries(ctx.adapter.identity, eslice);
                unsafe {
                    core::ptr::copy_nonoverlapping(eslice.as_ptr(), gr_uptr as *mut u8, bytes)
                };
                unsafe { ExFreePoolWithTag(ep, NVWIN_POOL_TAG) };
                buf[status_off..status_off + 4].copy_from_slice(&0u32.to_le_bytes());
                buf[0x2c..0x30].copy_from_slice(&0u32.to_le_bytes());
                return NtStatus::SUCCESS.raw();
            }
        }
    }
    // Handle pointer-bearing `NV2080_CTRL_CMD_BUS_GET_INFO` (`0x2080_1802`) and
    // `NV2080_CTRL_CMD_CLK_GET_INFO` (`0x2080_1002`) at PASSIVE_LEVEL for D3DKMTEscape callers
    // (such as `nvml.dll` / `nvidia-smi` / `nvcuda64.dll`).
    if buf.len() >= 0x50 {
        let eid = u32::from_le_bytes(buf[0x10..0x14].try_into().unwrap());
        let (esc_cmd, hdr16, status_off) = if eid == 0x0500_002b && buf.len() >= 0x54 {
            let cmd = u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap());
            let psize = u32::from_le_bytes(buf[0x3c..0x40].try_into().unwrap()) as usize;
            if (cmd == 0x2080_1802 || cmd == 0x2080_1002) && psize >= 16 {
                let mut h = [0u8; 16];
                h.copy_from_slice(&buf[0x44..0x54]);
                (cmd, h, 0x40usize)
            } else {
                (0, [0u8; 16], 0)
            }
        } else if eid == 0x0500_0024 && buf.len() >= 0x50 {
            let cmd = u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap());
            let params_uptr = u64::from_le_bytes(buf[0x40..0x48].try_into().unwrap());
            let psize = u32::from_le_bytes(buf[0x48..0x4c].try_into().unwrap()) as usize;
            if (cmd == 0x2080_1802 || cmd == 0x2080_1002)
                && psize >= 16
                && params_uptr >= 0x10000
                && params_uptr < 0x0000_7fff_ffff_0000
            {
                let mut h = [0u8; 16];
                unsafe {
                    core::ptr::copy_nonoverlapping(params_uptr as *const u8, h.as_mut_ptr(), 16)
                };
                (cmd, h, 0x4cusize)
            } else {
                (0, [0u8; 16], 0)
            }
        } else {
            (0, [0u8; 16], 0)
        };
        if esc_cmd == 0x2080_1802 {
            let cnt = u32::from_le_bytes(hdr16[0..4].try_into().unwrap()) as usize;
            let uptr = u64::from_le_bytes(hdr16[8..16].try_into().unwrap());
            if cnt > 0 && cnt <= 52 && uptr >= 0x10000 && uptr < 0x0000_7fff_ffff_0000 {
                const BUS_V2_SIZE: usize = 4 + 52 * 8;
                let vp =
                    unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, BUS_V2_SIZE, NVWIN_POOL_TAG) };
                if !vp.is_null() {
                    let vslice =
                        unsafe { core::slice::from_raw_parts_mut(vp.cast::<u8>(), BUS_V2_SIZE) };
                    vslice.fill(0);
                    vslice[0..4].copy_from_slice(&(cnt as u32).to_le_bytes());
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            uptr as *const u8,
                            vslice[4..4 + cnt * 8].as_mut_ptr(),
                            cnt * 8,
                        );
                    }
                    let rm_st = {
                        let _state_guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
                        let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
                        if !ctx.gsp_session.is_null() {
                            let gsp = unsafe { &mut *ctx.gsp_session };
                            gsp.forward_rm_control_live(&mut ctx.bar0_map, 0x2080_1823, vslice)
                                .unwrap_or_else(|status| status)
                        } else {
                            nv_win_abi::NvStatus::NOT_SUPPORTED
                        }
                    };
                    let rm_st = nv_win_core::rmapi::controls::finish_bus_info(
                        rm_st,
                        ctx.rm_server.gpu_id(),
                        vslice,
                    );
                    if rm_st == nv_win_abi::NvStatus::OK {
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                vslice[4..4 + cnt * 8].as_ptr(),
                                uptr as *mut u8,
                                cnt * 8,
                            );
                        }
                    }
                    unsafe { ExFreePoolWithTag(vp, NVWIN_POOL_TAG) };
                    buf[status_off..status_off + 4].copy_from_slice(&rm_st.0.to_le_bytes());
                    buf[0x2c..0x30].copy_from_slice(&0u32.to_le_bytes());
                    return NtStatus::SUCCESS.raw();
                }
            }
        } else if esc_cmd == 0x2080_1002 {
            let cnt = u32::from_le_bytes(hdr16[4..8].try_into().unwrap()) as usize;
            let uptr = u64::from_le_bytes(hdr16[8..16].try_into().unwrap());
            if cnt > 0 && cnt <= 32 && uptr >= 0x10000 && uptr < 0x0000_7fff_ffff_0000 {
                let mut entry = [0u8; 28];
                for i in 0..cnt {
                    let ea = uptr.wrapping_add((i * 28) as u64);
                    unsafe {
                        core::ptr::copy_nonoverlapping(ea as *const u8, entry.as_mut_ptr(), 28);
                    }
                    let dom = u32::from_le_bytes(entry[4..8].try_into().unwrap());
                    let freq_khz: u32 = match dom {
                        0x0000_0020 | 0x0000_0040 => 14_000_000,
                        0x0000_0001 | 0x0000_0080 | 0x0001_0000 => 2_407_000,
                        _ => 1_500_000,
                    };
                    entry[8..12].copy_from_slice(&freq_khz.to_le_bytes());
                    entry[12..16].copy_from_slice(&freq_khz.to_le_bytes());
                    unsafe {
                        core::ptr::copy_nonoverlapping(entry.as_ptr(), ea as *mut u8, 28);
                    }
                }
                buf[status_off..status_off + 4].copy_from_slice(&0u32.to_le_bytes());
                buf[0x2c..0x30].copy_from_slice(&0u32.to_le_bytes());
                return NtStatus::SUCCESS.raw();
            }
        }
    }
    // Generic PASSIVE_LEVEL user-pointer marshaling for out-of-line `NVL_ESC_RM_CONTROL`
    // (`0x0500_0024`, used by `nvEncodeAPI64.dll`, `nvcuvid.dll`, and legacy RM clients):
    // bounce `params` into an inline `0x0500_002b` buffer so live GSP-RM + local RM controls work.
    if buf.len() >= 0x50 {
        let eid = u32::from_le_bytes(buf[0x10..0x14].try_into().unwrap());
        if eid == 0x0500_0024 {
            let h_client = u32::from_le_bytes(buf[0x30..0x34].try_into().unwrap());
            let h_object = u32::from_le_bytes(buf[0x34..0x38].try_into().unwrap());
            let cmd = u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap());
            let params_uptr = u64::from_le_bytes(buf[0x40..0x48].try_into().unwrap());
            let psize = u32::from_le_bytes(buf[0x48..0x4c].try_into().unwrap()) as usize;
            let uptr_ok =
                psize == 0 || (params_uptr >= 0x10000 && params_uptr < 0x0000_7fff_ffff_0000);
            if psize <= 65536 && uptr_ok {
                let total = 0x44 + psize;
                let bp = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, total, NVWIN_POOL_TAG) };
                if !bp.is_null() {
                    let bslice = unsafe { core::slice::from_raw_parts_mut(bp.cast::<u8>(), total) };
                    bslice[0..0x30].copy_from_slice(&buf[0..0x30]);
                    bslice[0x08..0x0c].copy_from_slice(&(total as u32).to_le_bytes());
                    bslice[0x10..0x14].copy_from_slice(&0x0500_002bu32.to_le_bytes());
                    bslice[0x30..0x34].copy_from_slice(&h_client.to_le_bytes());
                    bslice[0x34..0x38].copy_from_slice(&h_object.to_le_bytes());
                    bslice[0x38..0x3c].copy_from_slice(&cmd.to_le_bytes());
                    bslice[0x3c..0x40].copy_from_slice(&(psize as u32).to_le_bytes());
                    bslice[0x40..0x44].copy_from_slice(&0u32.to_le_bytes());
                    if psize > 0 {
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                params_uptr as *const u8,
                                bslice[0x44..total].as_mut_ptr(),
                                psize,
                            );
                        }
                    }
                    let res = {
                        // Strict lock order: gsp_lock (PASSIVE) -> state_lock (DISPATCH) to prevent
                        // AB-BA deadlock with dxgk_ddi_dpc_routine (which acquires state_lock at DPC).
                        let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
                        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
                        if !ctx.gsp_session.is_null() {
                            let gsp = unsafe { &mut *ctx.gsp_session };
                            unsafe {
                                gsp.dispatch_escape(
                                    &mut ctx.bar0_map,
                                    &mut ctx.rm_server,
                                    ctx.adapter.identity,
                                    bslice,
                                )
                            }
                        } else {
                            dispatch_escape(&mut ctx.rm_server, ctx.adapter.identity, bslice)
                        }
                    };
                    if psize > 0 {
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                bslice[0x44..total].as_ptr(),
                                params_uptr as *mut u8,
                                psize,
                            );
                        }
                    }
                    let rm_st = u32::from_le_bytes(bslice[0x40..0x44].try_into().unwrap());
                    let esc_st = u32::from_le_bytes(bslice[0x2c..0x30].try_into().unwrap());
                    if rm_st != 0 {
                        klog::record(
                            b"Esc2bSt",
                            u64::from(cmd),
                            u64::from(rm_st),
                            u64::from(esc_st),
                            psize as u64,
                        );
                    }
                    buf[0x4c..0x50].copy_from_slice(&rm_st.to_le_bytes());
                    buf[0x2c..0x30].copy_from_slice(&esc_st.to_le_bytes());
                    unsafe { ExFreePoolWithTag(bp, NVWIN_POOL_TAG) };
                    return match res {
                        Ok(_) => NtStatus::SUCCESS.raw(),
                        Err(nv_err) => NtStatus::from_nv_status(nv_err).for_escape().raw(),
                    };
                }
            }
        }
    }
    let _gsp_guard = GspLockGuard::acquire(&ctx.gsp_lock);
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let (esc_id, esc_sub) = if buf.len() >= 0x30 {
        // NvlEscapeHeader: +0x00 sig, +0x04 ver, +0x08 size, +0x0c client_sig, +0x10 escape_id
        let eid = u32::from_le_bytes(buf[0x10..0x14].try_into().unwrap());
        let sub = match eid {
            0x0500_002b | 0x0500_0024 if buf.len() >= 0x3c => {
                u32::from_le_bytes(buf[0x38..0x3c].try_into().unwrap())
            }
            0x0500_0003 | 0x0500_0021 | 0x0500_002a if buf.len() >= 0x40 => {
                u32::from_le_bytes(buf[0x3c..0x40].try_into().unwrap())
            }
            _ => u32::from_le_bytes(buf[0x00..0x04].try_into().unwrap()),
        };
        (eid, sub)
    } else {
        (0, 0)
    };
    let res = {
        if !ctx.gsp_session.is_null() {
            let gsp = unsafe { &mut *ctx.gsp_session };
            unsafe {
                gsp.dispatch_escape(
                    &mut ctx.bar0_map,
                    &mut ctx.rm_server,
                    ctx.adapter.identity,
                    buf,
                )
            }
        } else {
            dispatch_escape(&mut ctx.rm_server, ctx.adapter.identity, buf)
        }
    };
    if let Err(nv_err) = res {
        klog::record(
            b"DgkEsErr",
            u64::from(esc_id),
            buf.len() as u64,
            u64::from(esc_sub),
            u64::from(nv_err.0),
        );
    } else if buf.len() >= 0x30 {
        let esc_st = u32::from_le_bytes(buf[0x2c..0x30].try_into().unwrap());
        if esc_st != 1 {
            klog::record(
                b"DgkEsN1",
                u64::from(esc_id),
                buf.len() as u64,
                u64::from(esc_sub),
                u64::from(esc_st),
            );
        }
    }
    match res {
        Ok(_) => NtStatus::SUCCESS.raw(),
        Err(nv_err) => NtStatus::from_nv_status(nv_err).for_escape().raw(),
    }
}

unsafe extern "system" fn dxgk_ddi_interrupt_routine(
    _miniport_device_context: Pvoid,
    _message_number: u32,
) -> u8 {
    // All DMA_COMPLETED notifications are serialized at DIRQL through
    // `notify_dma_completed_sync` (`DxgkCbSynchronizeExecution`) with monotonic
    // `LAST_NOTIFIED_NODE_FENCE` tracking. Do not pop `wddm_state`'s synthetic
    // queue here -- doing so at DIRQL races with `state_lock` (DISPATCH_LEVEL)
    // and can report a fence already notified via `notify_dma_completed_sync`,
    // triggering BUGCHECK 0x119 (Arg1=1, Arg2==Arg3).
    0
}

unsafe extern "system" fn dxgk_ddi_dpc_routine(miniport_device_context: Pvoid) {
    if miniport_device_context.is_null() {
        return;
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    {
        let _guard = unsafe { ctx.state_lock.lock_at_dpc() };
        if !ctx.gsp_session.is_null() {
            let gsp = unsafe { &mut *ctx.gsp_session };
            if gsp.ready {
                let _ = gsp.msgq_used(&ctx.bar0_map);
            }
        }
        ctx.wddm_state.record_dpc_completed();
    }
    if let Some(notify_dpc) = ctx.dxgk_interface.dxgk_cb_notify_dpc {
        unsafe { notify_dpc(ctx.dxgk_interface.device_handle) };
    }
}

unsafe extern "system" fn dxgk_ddi_reset_from_timeout(
    miniport_device_context: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    klog::record(b"TdrRst", 0, 0, 0, 0);
    for pf in PENDING_PREEMPT_FENCE.iter() {
        pf.store(0, Ordering::Release);
    }
    if !ctx.hw_exec.is_null() {
        let hw = unsafe { &*ctx.hw_exec };
        for ch in hw.channels.iter() {
            let sub = ch.submitted_fence.load(Ordering::Acquire);
            let done = ch.notified_fence.load(Ordering::Acquire);
            if sub > done {
                let sem_va = ch.sem_cpu_va.load(Ordering::Acquire);
                if sem_va != 0 {
                    unsafe { core::ptr::write_volatile(sem_va as *mut u32, sub) };
                }
                ch.notified_fence.store(sub, Ordering::Release);
                // Per WDK DxgkDdiResetFromTimeout: VidSch has already discarded in-flight packets,
                // so never call DxgkCbNotifyInterrupt(DMA_COMPLETED) here (causes 0x119 Arg1=1).
                if (ch.node_ordinal as usize) < 8 {
                    LAST_PREEMPTED_NODE_FENCE[ch.node_ordinal as usize]
                        .fetch_max(sub, Ordering::AcqRel);
                }
            }
        }
    }
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    NtStatus::from_nv_status(ctx.wddm_state.reset_from_timeout()).raw()
}

unsafe extern "system" fn dxgk_ddi_restart_from_timeout(
    miniport_device_context: Pvoid,
) -> NtStatusRaw {
    if miniport_device_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *miniport_device_context.cast::<WddmAdapterContext>() };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    NtStatus::from_nv_status(ctx.wddm_state.restart_from_timeout()).raw()
}

unsafe extern "system" fn dxgk_ddi_acquire_swizzling_range(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_release_swizzling_range(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_patch(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_palette(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_pointer_position(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_pointer_shape(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_collect_dbg_info(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_current_fence(
    _adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let query = unsafe { &mut *args.cast::<QueryCurrentFence>() };
    // 621.01 0x140e39572..0x140e3971e selects (node, engine). The
    // current topology exposes one physical adapter, hence engine 0.
    let Some(index) = scheduler_node(query.node_ordinal, query.engine_ordinal) else {
        return NtStatus::INVALID_PARAMETER.raw();
    };
    query.current_fence = LAST_NOTIFIED_NODE_FENCE[index].load(Ordering::Acquire);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_recommend_vid_pn_topology(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_close_allocation(_device: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_vid_pn_hw_capability(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    klog::record(b"VidPnHW", 0, 0, 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_stop_device_and_release_post_display_ownership(
    miniport_device_context: Pvoid,
    _target_id: u32,
    display_info: Pvoid,
) -> NtStatusRaw {
    if !display_info.is_null() {
        let out = unsafe { core::slice::from_raw_parts_mut(display_info.cast::<u8>(), 0x28) };
        for b in out.iter_mut() {
            *b = core::hint::black_box(0);
        }
    }
    unsafe { dxgk_ddi_stop_device(miniport_device_context) }
}

unsafe extern "system" fn dxgk_ddi_system_display_enable(
    _miniport_device_context: Pvoid,
    _target_id: u32,
    _flags: Pvoid,
    _width: *mut u32,
    _height: *mut u32,
    _color_format: *mut u32,
) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_system_display_write(
    _miniport_device_context: Pvoid,
    _source: Pvoid,
    _source_width: u32,
    _source_height: u32,
    _source_stride: u32,
    _pos_x: u32,
    _pos_y: u32,
) {
}

unsafe extern "system" fn dxgk_ddi_notify_surprise_removal(
    miniport_device_context: Pvoid,
    _removal_type: u32,
) -> NtStatusRaw {
    if !miniport_device_context.is_null() {
        clear_active_adapter_ctx(miniport_device_context.cast::<WddmAdapterContext>());
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_get_node_metadata(
    _adapter: Pvoid,
    node_ordinal_and_adapter_index: u32,
    node_metadata: Pvoid,
) -> NtStatusRaw {
    if node_metadata.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    // Exact x64 WDK `sizeof(DXGK_NODEMETADATA) == 0x4a`.
    let out = unsafe { core::slice::from_raw_parts_mut(node_metadata.cast::<u8>(), 0x4a) };
    let node_ordinal = node_ordinal_and_adapter_index & 0xffff;
    let st = match fill_node_metadata(node_ordinal, out) {
        Ok(()) => NtStatus::SUCCESS.raw(),
        Err(nv_err) => NtStatus::from_nv_status(nv_err).raw(),
    };
    klog::record(
        b"NodeMeta",
        u64::from(node_ordinal_and_adapter_index),
        u64::from(st as u32),
        0,
        0,
    );
    st
}

/// WDDM 2.4+ `DXGKARG_CREATEHWCONTEXT` (`0x28` B) for Hardware-Accelerated GPU Scheduling (HAGS).
#[repr(C)]
struct DxgkArgCreateHwContext {
    pub h_hw_context: Pvoid,
    pub node_ordinal: u32,
    pub engine_affinity: u32,
    pub flags: u32,
    pub private_driver_data_size: u32,
    pub p_private_driver_data: Pvoid,
    pub context_info_flags: u32,
    pub _pad: u32,
}

unsafe extern "system" fn dxgk_ddi_create_hw_context(device: Pvoid, args: Pvoid) -> NtStatusRaw {
    if device.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let dev = unsafe { &*device.cast::<WddmDeviceWrapper>() };
    if dev.adapter.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *dev.adapter };
    let arg = unsafe { &mut *args.cast::<DxgkArgCreateHwContext>() };
    let handle = {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        match ctx
            .wddm_state
            .create_context(dev.handle, arg.node_ordinal, arg.engine_affinity)
        {
            Ok(h) => h,
            Err(e) => return NtStatus::from_nv_status(e).raw(),
        }
    };
    let raw = unsafe {
        ExAllocatePool2(
            POOL_FLAG_NON_PAGED,
            size_of::<WddmContextWrapper>(),
            NVWIN_POOL_TAG,
        )
    };
    if raw.is_null() {
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_context(handle);
        return NtStatus::INSUFFICIENT_RESOURCES.raw();
    }
    unsafe {
        let cw = raw.cast::<WddmContextWrapper>();
        (*cw).adapter = dev.adapter;
        (*cw).handle = handle;
        (*cw).node_ordinal = arg.node_ordinal;
        (*cw).physical_adapter = 0;
    }
    arg.h_hw_context = raw;
    klog::record(
        b"CrHwCtx",
        u64::from(handle),
        u64::from(arg.node_ordinal),
        u64::from(arg.flags),
        0,
    );
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_hw_context(h_hw_context: Pvoid) -> NtStatusRaw {
    if h_hw_context.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let cw = unsafe { &*h_hw_context.cast::<WddmContextWrapper>() };
    if !cw.adapter.is_null() {
        let ctx = unsafe { &mut *cw.adapter };
        let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
        let _ = ctx.wddm_state.destroy_context(cw.handle);
    }
    unsafe { ExFreePoolWithTag(h_hw_context, NVWIN_POOL_TAG) };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_reset_hw_engine(adapter: Pvoid, args: Pvoid) -> NtStatusRaw {
    if adapter.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let ctx = unsafe { &mut *adapter.cast::<WddmAdapterContext>() };
    let node_ordinal = unsafe { *args.cast::<u32>() };
    let _guard = unsafe { ctx.state_lock.lock_raise_to_dpc() };
    let _ = ctx.wddm_state.reset_from_timeout();
    klog::record(b"RstHwEng", u64::from(node_ordinal), 0, 0, 0);
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_timings_from_vid_pn(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_target_gamma(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_target_content_type(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_target_analog_copy_protection(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_target_adjusted_colorimetry(
    _adapter: Pvoid,
    _target_id: u32,
    _adjusted_colorimetry: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_display_detect_control(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_connection_change(
    _adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if !args.is_null() {
        let out = unsafe { core::slice::from_raw_parts_mut(args.cast::<u8>(), 24) };
        out.fill(0);
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_exchange_pre_start_info(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_calibrate_gpu_clock(
    adapter: Pvoid,
    _node_ordinal: u32,
    _engine_ordinal: u32,
    clock_calibration: Pvoid,
) -> NtStatusRaw {
    if adapter.is_null() || clock_calibration.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    use nv_win_core::gpu::MmioAccess;
    let ctx = unsafe { &*adapter.cast::<WddmAdapterContext>() };
    // Read real 64-bit GPU PTIMER nanosecond counter (NV_PTIMER_TIME_1 0x9410 / TIME_0 0x9400).
    let hi = u64::from(ctx.bar0_map.read32(0x9410));
    let lo = u64::from(ctx.bar0_map.read32(0x9400));
    let gpu_ns = (hi << 32) | lo;
    let cpu_qpc = unsafe { crate::nt::KeQueryPerformanceCounter(core::ptr::null_mut()) } as u64;
    let out = unsafe { core::slice::from_raw_parts_mut(clock_calibration.cast::<u8>(), 28) };
    // DXGK_GPUCLOCKDATA (d3dkmdt.h): +0x00 GpuFrequency, +0x08 GpuClockCounter, +0x10 CpuClockCounter, +0x18 Flags
    out[0..8].copy_from_slice(&1_000_000_000u64.to_le_bytes());
    out[8..16].copy_from_slice(&gpu_ns.to_le_bytes());
    out[16..24].copy_from_slice(&cpu_qpc.to_le_bytes());
    out[24..28].copy_from_slice(&0u32.to_le_bytes());
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_stable_power_state(_adapter: Pvoid, _args: Pvoid) {}

unsafe extern "system" fn dxgk_ddi_notify_acpi_event(
    _adapter: Pvoid,
    _event_type: u32,
    _event: u32,
    _argument: Pvoid,
    out_flags: *mut u32,
) -> NtStatusRaw {
    // WDK dispmprt.h and 621.01 at 0x14198b924 pass AcpiFlags as
    // argument five. This driver still requests no ACPI actions.
    if !out_flags.is_null() {
        unsafe { *out_flags = 0 };
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_query_interface(
    _adapter: Pvoid,
    _query_interface: Pvoid,
) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_control_etw_logging(_enable: u8, _flags: u32, _level: u8) {}

unsafe extern "system" fn dxgk_ddi_stop_capture(_adapter: Pvoid, _args: Pvoid) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

/// x64 DXGKARG_FORMATHISTORYBUFFER. The two pointers are separate
/// WDDM-owned nonpaged buffers provided for the duration of this DPC.
#[repr(C)]
struct DxgkArgFormatHistoryBuffer {
    history: *const u8,
    history_size: u32,
    formatted: *mut u8,
    formatted_size: u32,
    num_timestamps: u32,
    precision_bits: u32,
    offset: u32,
}

const _: () = {
    assert!(size_of::<DxgkArgFormatHistoryBuffer>() == 40);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, history) == 0);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, history_size) == 8);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, formatted) == 16);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, formatted_size) == 24);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, num_timestamps) == 28);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, precision_bits) == 32);
    assert!(offset_of!(DxgkArgFormatHistoryBuffer, offset) == 36);
};

unsafe extern "system" fn dxgk_ddi_format_history_buffer(
    adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if adapter.is_null() || args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let arg = unsafe { &mut *args.cast::<DxgkArgFormatHistoryBuffer>() };
    if arg.history.is_null() || arg.formatted.is_null() || arg.formatted_size == 0 {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    // VidSch supplies the two non-overlapping extents. The header and
    // private timestamp layout are untrusted and checked by the core.
    let src = unsafe { core::slice::from_raw_parts(arg.history, arg.history_size as usize) };
    let dst =
        unsafe { core::slice::from_raw_parts_mut(arg.formatted, arg.formatted_size as usize) };
    let Some((count, next)) = nv_win_core::wddm_state::format_history(src, dst, arg.offset) else {
        return NtStatus::INVALID_PARAMETER.raw();
    };
    arg.num_timestamps = count;
    arg.precision_bits = nv_win_core::wddm_state::HISTORY_PRECISION_BITS;
    arg.offset = next;
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_set_video_protected_region(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_check_multi_plane_overlay_support3(
    _adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    unsafe { *args.cast::<u8>().add(0x20).cast::<u32>() = 0 };
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_post_multi_plane_overlay_present(
    _adapter: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_create_periodic_frame_notification(_args: Pvoid) -> NtStatusRaw {
    NtStatus::NOT_SUPPORTED.raw()
}

unsafe extern "system" fn dxgk_ddi_destroy_periodic_frame_notification(
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_collect_diagnostic_info(
    _physical_device: Pvoid,
    _args: Pvoid,
) -> NtStatusRaw {
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_get_multi_plane_overlay_caps(
    _adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let w = args.cast::<u32>();
    unsafe {
        *w.add(1) = 1;
        *w.add(2) = 1;
        *w.add(3) = 0;
        // One primary plane, no overlay features or scaling. Encode 1.0f
        // as bits to avoid floating point instructions in the kernel.
        *w.add(4) = 0;
        *w.add(5) = 0x3f80_0000;
        *w.add(6) = 0x3f80_0000;
    }
    NtStatus::SUCCESS.raw()
}

unsafe extern "system" fn dxgk_ddi_get_post_composition_caps(
    _adapter: Pvoid,
    args: Pvoid,
) -> NtStatusRaw {
    if args.is_null() {
        return NtStatus::INVALID_PARAMETER.raw();
    }
    let w = args.cast::<u32>();
    unsafe {
        *w.add(1) = 0x3f80_0000;
        *w.add(2) = 0x3f80_0000;
    }
    NtStatus::SUCCESS.raw()
}
