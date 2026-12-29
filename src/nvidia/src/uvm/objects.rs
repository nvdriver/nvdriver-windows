//! The RM object state the `rm_gpu_ops_*` paths read directly, as provider traits.
//!
//! Besides RM API requests (`gpu_ops::RmApi`) the original's inner functions look objects
//! up in the resource server and read fields of them: the GPU behind a device
//! (CliSetGpuContext), resource references and their classes, the VA space object, memory
//! descriptors, kernel channels. Each such read is one method here. `Objects` covers the
//! objects the RM API slices already model (client, device, subdevice, VA space); `Memory`
//! and `Channels` (in `external_ptes` and `channel`) are the interfaces the memory and
//! channel slices have to provide.
//!
//! As everywhere in `uvm`: the outer `Err` is "the provider cannot answer", the inner
//! value is what the original lookup returned.
use super::gpu_ops::Unavailable;
use nv_win_abi::NvStatus;

/// What the paths read from the GPU object a device belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuProps {
    /// gpuGetChipArch (GPU+0xd00): 0x140 for Volta.
    pub arch: u32,
    /// gpuGetChipImpl (GPU+0xd04).
    pub implementation: u32,
    /// `gpuId` (GPU+0xca4).
    pub gpu_id: u32,
    /// PDB_PROP_GPU_ZERO_FB (GPU+0x92b).
    pub zero_fb: bool,
    /// IS_MIG_IN_USE (`_nv041838rm`).
    pub mig_in_use: bool,
    /// IS_VIRTUAL (GPU+0xe00) without SR-IOV (GPU+0x4de7).
    pub virtual_without_sriov: bool,
    /// IS_VIRTUAL_WITH_HEAVY_SRIOV (GPU+0x4de7 and GPU+0x52f9).
    pub heavy_sriov: bool,
}

/// Class of a resource as the paths test it with `dynamicCast`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Client,
    Device,
    Subdevice,
    VaSpace,
    Other,
}

/// serverutilGetResourceRef (`_nv056387rm`) of an object and the facts read from the
/// reference: its class, its parent's handle and class and, when the parent is a device,
/// that device's instance (`Device::deviceInst`, +0x180).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceRef {
    pub kind: ResourceKind,
    pub parent: u32,
    pub parent_kind: ResourceKind,
    pub parent_device_instance: Option<u32>,
}

/// What the paths read from a VA space object (`OBJVASPACE` / `OBJGVASPACE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaSpaceView {
    /// vaspaceIsExternallyOwned (vtable +0xb8).
    pub externally_owned: bool,
    /// vaspaceIsAtsEnabled.
    pub ats_enabled: bool,
    /// vaspaceGetPageDirBase (vtable +0xd0): the GPU physical address
    /// (memdescGetPhysAddr, AT_GPU, offset 0) of the committed root, when one is set.
    pub page_directory: Option<u64>,
}

pub trait Objects {
    /// CliSetGpuContext (`_nv000129rm`) and, in queryFbInfo, deviceGetByHandle: the GPU
    /// of a device of a client.
    fn gpu_of_device(
        &mut self,
        client: u32,
        device: u32,
    ) -> Result<Result<GpuProps, NvStatus>, Unavailable>;
    /// serverutilGetResourceRef (`_nv056387rm`).
    fn resource_ref(
        &mut self,
        client: u32,
        object: u32,
    ) -> Result<Result<ResourceRef, NvStatus>, Unavailable>;
    /// vaspaceGetByHandleOrDeviceDefault (`_nv059844rm`) for a VA space handle of a
    /// client's device.
    fn va_space(
        &mut self,
        client: u32,
        device: u32,
        va_space: u32,
    ) -> Result<Result<VaSpaceView, NvStatus>, Unavailable>;
    /// The kernel channels of `client` under `device` whose VA space is `va_space`
    /// (kchannelGetIter over the device, `pKernelChannel->pVAS` compared), as
    /// (client, channel) handle pairs written to `out`; returns their number. The
    /// original iterates the *session's* client, so a user's channels never appear.
    fn channels_of_va_space(
        &mut self,
        client: u32,
        device: u32,
        va_space: u32,
        out: &mut [(u32, u32)],
    ) -> Result<Result<usize, NvStatus>, Unavailable>;
}

/// The lock sets the per-context entry points take around their work:
/// `_nvGpuOpsLocksAcquire` (`_nv014211rm`: the RM semaphore, the RM API lock, the lock of
/// one client, then GPU locks) and `_nvGpuOpsLocksRelease` (`_nv014212rm`). Requests
/// issued while a set is held go through `Interface::GpuLockInternal`.
///
/// The short sections in which the other entry points hold only the RM API read lock
/// around one lookup are not separate calls: an `Objects` method is that section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockSet {
    /// RM API lock for reading, client lock for writing, every GPU lock
    /// (set/unset_page_directory and the channel entry points).
    ReadAll,
    /// RM API lock for writing, client lock for writing, every GPU lock (dup_memory).
    WriteAll,
    /// RM API lock for reading, client lock for writing, no GPU lock (free_duped_handle).
    ReadNoGpu,
    /// RM API lock for reading with the force flag (flags 0xa), every GPU lock; the client
    /// lock is shared when the system's force-shared-lock property is set, which it is by
    /// default (get_external_alloc_ptes).
    ReadForcedAll,
}

pub trait Locks {
    /// `client` is the client whose lock is taken (the session's, or the user's in
    /// `retain_channel`). The status is the original's when an acquisition fails; nothing
    /// is held then.
    fn acquire(&mut self, set: LockSet, client: u32) -> Result<NvStatus, Unavailable>;
    fn release(&mut self) -> Result<(), Unavailable>;
}
