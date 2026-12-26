//! 621.01 single-member paging queue. The channel owns the GP and PB
//! views. Its VA-space owner supplies a registered alias for the shared
//! scheduler allocation and a different alias for the padding target.
//! These are not interchangeable with a channel's private fence page.
use super::{
    DmaAllocation, HwChannel, MappedBar0, MmioAccess, Ordering,
    NV_VIRTUAL_FUNCTION_DOORBELL_BAR0 as BELL, USERD_GP_GET, USERD_GP_PUT,
};
use crate::dma::physical;
use core::ptr::{self, NonNull};
use nv_win_core::{
    scheduler::{
        copy::primary::{Binding, Device, Failure, Producer, Request, Write},
        geometry::{Geometry, Ordinary, HEADER, ROWS},
        push::Writer,
        query::Paging,
        ring::{Controller, Event, Get},
        semaphore::Layout,
        TRACKING_LIMIT,
    },
    wddm_state::{PagingQueueKind, PAGING_NODE},
};

// 621.01 GB202 software profile, 583a. The ordinary paging constructor
// selects the preferred descriptor. Do not infer geometry for graphics,
// an external ring or a blocked engine from this branch.
fn paging_geometry(engine: nv_win_core::scheduler::copy::Engine, slots: u32) -> Option<Geometry> {
    if engine.role != 0x1d
        || !engine.preferred
        || engine.class != 0xcab5
        || engine.flags != 0x1020e
        || slots != 96
    {
        return None;
    }
    Ordinary {
        active: true,
        role: engine.role,
        descriptor_flags: engine.flags,
        preferred_flags: engine.flags,
        channel_flags: 0x1826,
        requested: 0,
        slots,
        buffer: 0x6000,
        held: 0x4000,
        cap45: engine.bits & (1 << 45) != 0,
        extra_reserve: false, // never consulted with descriptor bit 14 clear
    }
    .geometry()
}

/// Both mappings must already be live. The adapter's scheduler table
/// remains pinned independently of channel-local GP, USERD and PB.
pub struct Registration {
    pub binding: Binding,
    pub layout: Layout,
    pub paging: Paging,
    pub cpu: NonNull<u8>,
    pub bytes: usize,
    pub padding: PaddingAlias,
    pub rows: u32,
    pub channel_flags: u32,
}

/// Starting with an existing queue requires a quiescent publication
/// boundary and the exact next PB offset. Never infer these from a bell
/// or a completion value.
pub enum Start {
    Cold,
    Published { put: u32, cursor: u32, free: u32 },
}

// The manager is zero initialized in nonpaged storage. An explicit zero
// tag is required. Keep the producer inline so issuing and retrying work
// never requires a pool allocation.
#[repr(u8)]
#[allow(clippy::large_enum_variant)]
pub(super) enum Queue {
    Empty = 0,
    Registered(Registered) = 1,
}

#[derive(Clone, Copy)]
struct QueueView {
    base: NonNull<u8>,
    size: usize,
}

pub(super) struct Registered {
    // A provisioned service borrows the VA owner's queue until disarm.
    // An independently bound channel retains its own contiguous memory.
    view: Option<QueueView>,
    producer: Producer,
    layout: Layout,
    receipt: NonNull<u32>,
    header: usize,
    owner: (u32, u32, u32),
    gp_bytes: usize,
    pb_bytes: usize,
}

impl HwChannel {
    pub(crate) fn primary_bound(&self) -> bool {
        matches!(self.primary, Queue::Registered(_))
    }
    pub(crate) fn primary_busy(&self) -> bool {
        matches!(&self.primary, Queue::Registered(q) if q.producer.busy())
    }
    fn identity(&self) -> (u32, u32, u32) {
        (self.rm_client, self.chan_handle, self.context_handle)
    }
    fn primary_owner(&self) -> bool {
        self.in_use
            && self.node_ordinal == PAGING_NODE
            && self.engine_ordinal.load(Ordering::Acquire) == 0
            && self.num_siblings == 0
            && self.chan_handle != 0
            && self.rm_client != 0
            && self.context_handle != 0
            && self.work_submit_token != 0
            && self.gpfifo_va != 0
            && self.gpfifo_va & 7 == 0
            && self.sem_cpu_va.load(Ordering::Acquire) == 0
    }
    // 140e30480 reserves the rows before advancing the PB. A registered
    // primary borrows them from the VA's GP allocation, while ordinary
    // channels keep a private PB. Neither can substitute for the other.
    pub(super) fn tracking_backed(&self, va: &super::HwVaSpace, slot: usize) -> bool {
        use super::release::Owner;
        use nv_win_core::wddm_state::GP_HEADER_BYTES;
        const _: () = assert!(HEADER as usize == GP_HEADER_BYTES);
        match (&self.primary, &self.owner) {
            (Queue::Empty, Owner::Ordinary { device, .. }) => {
                va.owned_by(self.rm_client, *device)
                    && va.private[slot].is_some()
                    && self.fence_pb_va == super::private_pb_base(slot)
                    && self
                        .fence_pb_dma
                        .as_ref()
                        .is_some_and(|pb| pb.size() >= GP_HEADER_BYTES)
            }
            (Queue::Registered(q), Owner::Registered { device }) => {
                let (Some(view), Some(dma)) = (q.view, va.paging_backing.get()) else {
                    return false;
                };
                self.primary_owner()
                    && q.owner == self.identity()
                    && va.owned_by(self.rm_client, *device)
                    && va
                        .paging
                        .get(self.rm_client, va.gsp_vaspace_handle)
                        .is_some()
                    && va.paging_backing.slot() == Some(slot)
                    && self.gpfifo_dma.is_none()
                    && self.fence_pb_dma.is_none()
                    && self.sem_dma.is_none()
                    && view.base.as_ptr() == dma.as_ptr()
                    && view.size == dma.size()
                    && q.header == GP_HEADER_BYTES
                    && q.gp_bytes
                        .checked_add(q.header)
                        .is_some_and(|end| end <= view.size)
                    && self.gpfifo_va == super::primary_gp_base(slot)
                    && self.gpfifo_va.checked_add(q.gp_bytes as u64) == Some(self.fence_pb_va)
            }
            _ => false,
        }
    }

    /// Bind once under exclusive channel ownership before worker access.
    /// # Safety
    /// The caller owns a live GPU registration of the specified GP capacity,
    /// header, USERD, initialized padding and scheduler mappings. The CPU
    /// address covers the supplied extent of the same scheduler allocation
    /// as registered_base, and stays live until after disarm. No other
    /// producer can write this channel or race the initial cursor snapshot.
    #[inline(never)]
    pub unsafe fn bind_primary(&mut self, reg: Registration, start: Start) -> Result<(), Failure> {
        unsafe { self.bind_primary_in(reg, start, None) }
    }

    #[inline(never)]
    unsafe fn bind_primary_in(
        &mut self,
        reg: Registration,
        start: Start,
        view: Option<QueueView>,
    ) -> Result<(), Failure> {
        let b = reg.binding;
        let c = b.channel;
        if self.primary_bound() || !self.primary_owner() {
            return Err(Failure::Ownership);
        }
        if reg.padding.client != self.rm_client || c.node != reg.paging.ordinal {
            return Err(Failure::Ownership);
        }
        if b.engine.role != 0x1d
            || !b.engine.preferred
            || reg.channel_flags & 4 == 0
            || c.flags & 0x62 != 0x60
            || reg.rows <= 2
            || c.reserved_count == 0
        {
            return Err(Failure::Unsupported);
        }
        let geometry = paging_geometry(b.engine, c.reserved_count).ok_or(Failure::Unsupported)?;
        if b.capacity != geometry.entries
            || b.usable != geometry.usable_words
            || reg.rows != ROWS
            || reg.channel_flags != 0x1826
            || self.fence_pb_dma.is_some()
            || self.sem_dma.is_some()
            || self.gpfifo_va.checked_add(u64::from(geometry.tracking)) != Some(self.fence_pb_va)
        {
            return Err(Failure::Mapping);
        }
        let header = HEADER as usize;
        let gp_bytes = b.capacity as usize * 8;
        let pb_bytes = header + (b.usable as usize + 64) * 4;
        // At most 28 words for a group and 120 for the wrap decision.
        // One lane is the sole producer, and a slot remains charged
        // through retirement. Even a full retained lane cannot lap PB.
        if b.usable < 28 * TRACKING_LIMIT + 120
            || b.pb_base
                != self
                    .fence_pb_va
                    .checked_add(header as u64)
                    .ok_or(Failure::Mapping)?
            || c.tracking_base != Some(self.fence_pb_va)
            || self.fence_pb_va == 0
            || self.fence_pb_va.checked_add(pb_bytes as u64).is_none()
            || self.gpfifo_va.checked_add(gp_bytes as u64).is_none()
        {
            return Err(Failure::Mapping);
        }
        let offsets = check_surface(
            &c,
            b.engine.bits,
            &reg.layout,
            reg.paging,
            reg.cpu,
            reg.bytes,
            reg.padding,
        )?;
        let (put, free, cursor) = match start {
            Start::Cold => (0, 0, 0),
            Start::Published { put, cursor, free } => (put, free, cursor),
        };
        if put != self.gp_put {
            return Err(Failure::Ownership);
        }
        let producer = Producer::new(b, put, free, cursor)?;
        let mut storage = Storage::new(
            view,
            &mut self.gpfifo_dma,
            &mut self.userd_dma,
            gp_bytes,
            pb_bytes,
            header,
        )?;
        if matches!(start, Start::Cold) {
            // 140e30674 sets exactly the tracking DWORD at raw +40.
            storage.tracking_init();
        }
        let receipt = unsafe { reg.cpu.add(offsets.completion as usize).cast::<u32>() };
        self.primary = Queue::Registered(Registered {
            view,
            producer,
            layout: reg.layout,
            receipt,
            header,
            owner: self.identity(),
            gp_bytes,
            pb_bytes,
        });
        Ok(())
    }

    pub(crate) fn primary_receipt(&self) -> Option<u32> {
        let Queue::Registered(q) = &self.primary else {
            return None;
        };
        if !self.ready || !self.primary_owner() || self.identity() != q.owner {
            return None;
        }
        // 140e2597a reads only descriptor 508. The other rows have
        // different writers and are not evidence of CE completion.
        let value = unsafe { q.receipt.as_ptr().read_volatile() };
        load_fence();
        Some(value)
    }

    #[inline(never)]
    pub(crate) fn issue_primary(
        &mut self,
        bar: &mut MappedBar0,
        request: Request<'_>,
        record: impl FnMut(Write) -> bool,
    ) -> Result<(), Failure> {
        let owner = self.identity();
        if !self.ready || !self.primary_owner() || !bar.contains32(BELL) {
            return Err(Failure::Ownership);
        }
        let Queue::Registered(q) = &mut self.primary else {
            return Err(Failure::Ownership);
        };
        if owner != q.owner || self.gp_put != q.producer.position().published {
            return Err(Failure::Ownership);
        }
        let storage = Storage::new(
            q.view,
            &mut self.gpfifo_dma,
            &mut self.userd_dma,
            q.gp_bytes,
            q.pb_bytes,
            q.header,
        )?;
        let mut io = Io {
            storage,
            bar,
            token: &self.work_submit_token,
        };
        let result = q
            .producer
            .submit_recorded(&q.layout, request, &mut io, record);
        // A prefix can already have been published on a credit stall.
        self.gp_put = q.producer.position().published;
        result.map(|_| ())
    }
}

struct Storage<'a> {
    gp: NonNull<u8>,
    gp_bytes: usize,
    pb_bytes: usize,
    userd: &'a mut DmaAllocation,
    header: usize,
}

impl<'a> Storage<'a> {
    fn new(
        view: Option<QueueView>,
        gp: &'a mut Option<DmaAllocation>,
        userd: &'a mut Option<DmaAllocation>,
        gp_bytes: usize,
        pb_bytes: usize,
        header: usize,
    ) -> Result<Self, Failure> {
        let QueueView { base: gp, size } = match (view, gp.as_mut()) {
            (Some(view), None) => view,
            (None, Some(gp)) => QueueView {
                base: NonNull::new(gp.as_mut_ptr()).ok_or(Failure::Mapping)?,
                size: gp.size(),
            },
            _ => return Err(Failure::Ownership),
        };
        let userd = userd.as_mut().ok_or(Failure::Mapping)?;
        if (gp_bytes + pb_bytes).next_multiple_of(4096) != size
            || userd.size() < USERD_GP_PUT as usize + 4
            || gp.as_ptr().addr() & 7 != 0
            || userd.as_ptr().addr() & 3 != 0
        {
            return Err(Failure::Mapping);
        }
        Ok(Self {
            gp,
            gp_bytes,
            pb_bytes,
            userd,
            header,
        })
    }
    fn tracking_init(&mut self) {
        unsafe {
            self.gp
                .as_ptr()
                .add(self.gp_bytes + 0x40)
                .cast::<u32>()
                .write_volatile(u32::MAX);
        }
    }
}
struct Io<'a> {
    storage: Storage<'a>,
    bar: &'a mut MappedBar0,
    token: &'a u32,
}

#[inline]
fn load_fence() {
    unsafe {
        core::arch::asm!("lfence", options(nostack, preserves_flags));
    }
}

impl Controller for Io<'_> {
    fn sample(&mut self, g: Get) -> u32 {
        let s = &self.storage;
        unsafe {
            match g {
                Get::Tracking => s.gp.as_ptr().add(s.gp_bytes + 0x40),
                Get::Userd => s.userd.as_ptr().add(USERD_GP_GET as usize),
            }
            .cast::<u32>()
            .read_volatile()
        }
    }
    fn issue(&mut self, ev: Event) {
        let s = &mut self.storage;
        match ev {
            Event::Slot(i, entry) => {
                // Ring guarantees a slot below the bound GP capacity.
                assert!((i as usize) < s.gp_bytes / 8);
                unsafe {
                    s.gp.as_ptr()
                        .cast::<u64>()
                        .add(i as usize)
                        .write_volatile(entry.0);
                }
            }
            Event::Fence => unsafe {
                core::arch::asm!("sfence", options(nostack, preserves_flags));
            },
            Event::Put(p) => unsafe {
                s.userd
                    .as_mut_ptr()
                    .add(USERD_GP_PUT as usize)
                    .cast::<u32>()
                    .write_volatile(p);
            },
            Event::ReadBack => unsafe {
                let _ = s
                    .userd
                    .as_ptr()
                    .add(USERD_GP_PUT as usize)
                    .cast::<u32>()
                    .read_volatile();
            },
            Event::Doorbell => {
                // Blackwell GB202 requires full FB/MMU/L2-SysMem invalidation before
                // ringing the doorbell on CPU-written SysMem GP/PB/USERD (perf/findings.md).
                if self
                    .bar
                    .contains32(super::BAR0_L2_SYSMEM_INVALIDATE_COMPLETED)
                    && self.bar.contains32(super::BAR0_MMU_INVALIDATE)
                {
                    super::flush_tlb_gb202(self.bar);
                }
                self.bar
                    .write32(BELL, unsafe { ptr::read_volatile(self.token) });
            }
            Event::Sample(_) => unreachable!(),
        }
    }
}
static RESERVATION_WARNINGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

impl Writer for Io<'_> {
    fn reservation_warning(&mut self) {
        RESERVATION_WARNINGS.fetch_add(1, Ordering::Relaxed);
    }
    fn write(&mut self, offset: u32, words: &[u32]) {
        let s = &mut self.storage;
        let at = s.header + 4 * offset as usize;
        assert!(at <= s.pb_bytes && words.len() <= (s.pb_bytes - at) / 4);
        let p = unsafe { s.gp.as_ptr().add(s.gp_bytes + at).cast::<u32>() };
        for (i, w) in words.iter().enumerate() {
            unsafe {
                p.add(i).write_volatile(*w);
            }
        }
    }
}
impl Device for Io<'_> {
    fn descriptor(&mut self, entry: &u64) -> u64 {
        let value = unsafe { ptr::read_volatile(entry) };
        load_fence();
        value
    }
}

#[cfg(test)]
impl super::HwExecManager {
    /// Reserved private slots and auxiliary ranges of an address space.
    pub(crate) fn slot_reservations(&self, va_idx: usize) -> (usize, u32) {
        let va = &self.vaspaces[va_idx];
        (
            va.private.iter().filter(|p| p.is_some()).count(),
            va.auxiliary.iter().map(|w| w.count_ones()).sum(),
        )
    }
    pub(crate) fn test_ordinary(&mut self, index: usize, client: u32, device: u32) {
        let ch = &mut self.channels[index];
        self.vaspaces[ch.vaspace_idx].private[ch.va_slot] =
            Some(super::private::Reservation::new().unwrap());
        ch.rm_client = client;
        ch.owner = super::release::Owner::Ordinary {
            device,
            subdevice: 0,
        };
    }
}

#[cfg(test)]
impl HwChannel {
    pub(crate) fn test_client(&mut self, client: u32) {
        self.rm_client = client;
    }
}

fn check_surface(
    c: &nv_win_core::scheduler::copy::Channel,
    caps: u64,
    layout: &Layout,
    paging: Paging,
    cpu: NonNull<u8>,
    bytes: usize,
    padding: PaddingAlias,
) -> Result<nv_win_core::scheduler::semaphore::Offsets, Failure> {
    if c.node != paging.ordinal {
        return Err(Failure::Ownership);
    }
    let cpu_start = cpu.as_ptr().addr();
    let pad_start = padding.cpu.as_ptr().addr();
    let cpu_end = cpu_start.checked_add(bytes).ok_or(Failure::Mapping)?;
    let pad_end = pad_start.checked_add(PAD_BYTES).ok_or(Failure::Mapping)?;
    // The extension may start at the would-be +538 offset if cap45
    // was clear when the adapter layout was initialized.
    if (layout.base_end() == 4) != (caps & (1 << 45) != 0)
        || bytes > isize::MAX as usize
        || cpu.as_ptr().addr() & 3 != 0
        || c.mapped_bytes > bytes as u64
        || layout.capacity_bytes() as u64 > c.mapped_bytes
        || c.registered_base == 0
        || c.registered_base & 3 != 0
        || c.reserved_target != padding.gpu
        || (cpu_start < pad_end && pad_start < cpu_end)
    {
        return Err(Failure::Mapping);
    }
    let end = c
        .registered_base
        .checked_add(c.mapped_bytes)
        .ok_or(Failure::Mapping)?;
    if c.registered_base < padding.gpu + PAD_BYTES as u64 && padding.gpu < end {
        return Err(Failure::Mapping);
    }
    layout
        .offsets(c.node, c.member, c.member, c.mapped_bytes)
        .ok_or(Failure::Mapping)
}
const PAD_BYTES: usize = nv_win_core::rmapi::memory::padding::BYTES;

/// The adapter owns one allocation independently of its private VA
/// aliases. Only the single-member production path is admitted here.
pub struct Padding {
    cpu: NonNull<u8>,
}

impl Padding {
    /// # Safety
    /// Once, on the successful member-zero CPU mapping from 1418a846e.
    /// The caller owns a writable, pinned mapping of at least PAD_BYTES
    /// at allocation offset zero and excludes all concurrent consumers.
    /// It must provide the platform's visibility guarantees before use
    /// and retain the backing through quiescence and final alias release.
    #[inline(never)]
    pub unsafe fn initialize_cold(cpu: NonNull<u8>, bytes: usize) -> Result<Self, Failure> {
        if bytes < PAD_BYTES || bytes > isize::MAX as usize || cpu.as_ptr().addr() & 3 != 0 {
            return Err(Failure::Mapping);
        }
        // 1400e3bef zeroes the complete logical allocation, including
        // the tail. 1418a84d0 runs after the last successful mapping.
        for offset in 0..PAD_BYTES {
            unsafe { cpu.as_ptr().add(offset).write_volatile(0) };
        }
        nv_win_core::rmapi::memory::padding::write_tail(|offset, word| unsafe {
            cpu.as_ptr().add(offset).cast::<u32>().write_volatile(word);
        });
        Ok(Self { cpu })
    }

    /// # Safety
    /// Supply the completed offset-zero private mapping of this exact
    /// allocation in the named RM directory. The adapter-wide VA may
    /// differ. Retain the private mapping while any copy is in use.
    pub unsafe fn mapped_at(
        &self,
        client: u32,
        device: u32,
        vaspace: u32,
        gpu: u64,
    ) -> Result<PaddingAlias, Failure> {
        if client == 0 || device == 0 || vaspace == 0 {
            return Err(Failure::Ownership);
        }
        if gpu == 0 || gpu & 3 != 0 || gpu.checked_add(PAD_BYTES as u64).is_none() {
            return Err(Failure::Mapping);
        }
        Ok(PaddingAlias {
            cpu: self.cpu,
            gpu,
            client,
            device,
            vaspace,
        })
    }
}

/// A borrowed mapping. Copying this record never reinitializes memory
/// or duplicates an RM handle.
#[derive(Clone, Copy)]
pub struct PaddingAlias {
    cpu: NonNull<u8>,
    gpu: u64,
    client: u32,
    device: u32,
    vaspace: u32,
}

/// A view of the adapter's shared CPU mapping. Cloning a view to
/// register another VA must preserve every live ticket and gate.
#[derive(Clone)]
pub struct SchedulerTable {
    layout: Layout,
    paging: Paging,
    cpu: NonNull<u8>,
    bytes: usize,
}

impl SchedulerTable {
    /// # Safety
    /// Once per cold adapter, after admission to 1418b5273. The caller
    /// owns a zeroed writable mapping of bytes and an initialized layout
    /// with the adapter's stable topology and capability bits. No GPU or
    /// CPU consumer can race these stores. Keep the mapping pinned until
    /// every registered channel is disarmed and its DMA is quiescent.
    /// Do not use this for reset, resume or a channel rebind.
    #[inline(never)]
    pub unsafe fn initialize_cold(
        layout: Layout,
        paging: Paging,
        cpu: NonNull<u8>,
        bytes: usize,
    ) -> Result<Self, Failure> {
        if cpu.as_ptr().addr() & 3 != 0
            || bytes > isize::MAX as usize
            || layout.offsets(paging.ordinal, 0, 0, bytes as u64).is_none()
        {
            return Err(Failure::Mapping);
        }
        layout
            .cold_stores(bytes as u64, |index, value| {
                // 140dfba30 returns the first DWORD of a complete row.
                unsafe {
                    cpu.cast::<u32>()
                        .as_ptr()
                        .add(index as usize)
                        .write_volatile(value)
                };
            })
            .ok_or(Failure::Mapping)?;
        Ok(Self {
            layout,
            paging,
            cpu,
            bytes,
        })
    }
}

/// The VA owner supplies both aliases. Installation precedes channel
/// allocation and stays tied to that VA identity through teardown.
pub struct Surface {
    /// The allocation owner outlives the VA. No inference from a token.
    pub children: NonNull<dyn Children>,
    pub engine: nv_win_core::scheduler::copy::Engine,
    pub channel: nv_win_core::scheduler::copy::Channel,
    pub scheduler: SchedulerTable,
    pub padding: PaddingAlias,
}

#[repr(u8)]
#[allow(clippy::large_enum_variant)]
pub(super) enum Source {
    Absent = 0,
    Live {
        client: u32,
        vaspace: u32,
        view: Surface,
    } = 1,
}

impl super::HwExecManager {
    /// # Safety
    /// PASSIVE_LEVEL, exclusive startup, outside the adapter locks.
    /// See bind_primary. The VA owner must hold both aliases live and
    /// unmodified through final RM release. The system address and bytes
    /// refer to the same storage as the GPU table. Caller holds exclusive
    /// adapter access and has initialized the scheduler and padding.
    /// The Children provider stays pinned and exclusively available to
    /// this manager through the final release, including failure paths.
    /// Supply the class 3Eh physical allocation policy of this VA owner.
    #[inline(never)]
    pub unsafe fn install_paging_surface(
        &mut self,
        index: usize,
        client: u32,
        device: u32,
        view: Surface,
        page_kind: PagingQueueKind,
    ) -> Result<(), Failure> {
        let va = self.vaspaces.get_mut(index).ok_or(Failure::Ownership)?;
        if !va.attached()
            || !va.owned_by(client, device)
            || view.channel.node != view.scheduler.paging.ordinal
            || (
                view.padding.client,
                view.padding.device,
                view.padding.vaspace,
            ) != (client, device, va.gsp_vaspace_handle)
            || !matches!(va.paging, Source::Absent)
            || !matches!(va.paging_backing, Backing::Empty)
            || self
                .channels
                .iter()
                .any(|c| c.in_use && c.node_ordinal == PAGING_NODE)
        {
            return Err(Failure::Ownership);
        }
        let channel = view.channel;
        let engine = view.engine;
        let geometry =
            paging_geometry(engine, channel.reserved_count).ok_or(Failure::Unsupported)?;
        if channel.tracking_base.is_some()
            || channel.member != 0
            || channel.flags != 0xed
            || !engine.cap66
            || engine.bits & (1 << 61) != 0
            || engine.bits & ((1 << 25) | (1 << 43) | (1 << 45))
                != ((1 << 25) | (1 << 43) | (1 << 45))
            || geometry.allocation as usize > super::GPFIFO_RING_BYTES
            || nv_win_core::rmapi::schedule_descriptor(PAGING_NODE) != Some((engine.flags, 0))
        {
            return Err(Failure::Unsupported);
        }
        let table = &view.scheduler;
        check_surface(
            &channel,
            engine.bits,
            &table.layout,
            table.paging,
            table.cpu,
            table.bytes,
            view.padding,
        )?;
        let dma =
            unsafe { self.physical.queue(geometry.allocation as usize) }.ok_or(Failure::Mapping)?;
        va.paging_backing = Backing::Owned {
            slot: None,
            dma,
            page_kind,
        };
        va.paging = Source::Live {
            client,
            vaspace: va.gsp_vaspace_handle,
            view,
        };
        Ok(())
    }
}

impl Source {
    pub(super) fn get(&self, client: u32, vaspace: u32) -> Option<&Surface> {
        match self {
            Self::Live {
                client: c,
                vaspace: v,
                view,
            } if *c == client && *v == vaspace => Some(view),
            _ => None,
        }
    }
}
impl Surface {
    pub(super) fn geometry(&self) -> Option<Geometry> {
        paging_geometry(self.engine, self.channel.reserved_count)
    }
    #[inline(never)]
    pub(super) unsafe fn attach(
        &self,
        ch: &mut HwChannel,
        dma: &physical::Allocation,
    ) -> Result<(), Failure> {
        let g = self.geometry().ok_or(Failure::Unsupported)?;
        let mut channel = self.channel;
        channel.tracking_base = Some(ch.fence_pb_va);
        let binding = Binding {
            engine: self.engine,
            channel,
            capacity: g.entries,
            usable: g.usable_words,
            pb_base: ch
                .gpfifo_va
                .checked_add(u64::from(g.payload))
                .ok_or(Failure::Mapping)?,
        };
        let reg = Registration {
            binding,
            layout: self.scheduler.layout.clone(),
            paging: self.scheduler.paging,
            cpu: self.scheduler.cpu,
            bytes: self.scheduler.bytes,
            padding: self.padding,
            rows: ROWS,
            channel_flags: 0x1826,
        };
        let view = QueueView {
            base: NonNull::new(dma.as_ptr()).ok_or(Failure::Mapping)?,
            size: dma.size(),
        };
        unsafe { ch.bind_primary_in(reg, Start::Cold, Some(view)) }
    }
}

/// The service is dedicated to the VA owner. It can outlive an
/// individual creation attempt. Keep the original allocation while its
/// page tables are installed, including rejected RM allocations.
#[repr(u8)]
pub(super) enum Backing {
    Empty = 0,
    Owned {
        slot: Option<usize>,
        dma: physical::Allocation,
        page_kind: PagingQueueKind,
    } = 1,
    Retired(physical::Allocation) = 2,
}
impl Backing {
    pub(super) fn slot(&self) -> Option<usize> {
        match self {
            Self::Owned { slot, .. } => *slot,
            _ => None,
        }
    }
    pub(super) fn get(&self) -> Option<&physical::Allocation> {
        match self {
            Self::Owned { dma, .. } => Some(dma),
            _ => None,
        }
    }
    // Directory reclamation can hold a lock used at DISPATCH_LEVEL.
    // Move ownership without entering dxgkrnl or touching the ADL.
    pub(super) fn retire(&mut self) {
        if matches!(self, Self::Owned { .. })
            && let Self::Owned { dma, .. } = core::mem::replace(self, Self::Empty)
        {
            *self = Self::Retired(dma);
        }
    }
}

impl super::HwExecManager {
    /// Take under the manager lock. Drop only after releasing it.
    pub(crate) fn take_retired_queue(&mut self) -> Option<physical::Allocation> {
        if unsafe { crate::nt::KeGetCurrentIrql() } != 0 {
            return None;
        }
        let va = self
            .vaspaces
            .iter_mut()
            .find(|v| matches!(v.paging_backing, Backing::Retired(_)))?;
        match core::mem::replace(&mut va.paging_backing, Backing::Empty) {
            Backing::Retired(dma) => Some(dma),
            _ => None,
        }
    }
    #[cfg(test)]
    pub(crate) fn queue_mapping(&self, va: usize) -> Option<&physical::Allocation> {
        self.vaspaces.get(va)?.paging_backing.get()
    }
}

/// The caller supplies the RM provider that actually owns the resources.
/// A class registration or a token alone cannot assert RM admission.
pub trait Children {
    fn create(&mut self, client: u32, parent: u32, class: u32)
        -> Result<u32, nv_win_abi::NvStatus>;
    fn register_copy(&mut self, _client: u32, _parent: u32, _handle: u32) -> bool {
        true
    }
    fn unregister_copy(&mut self, _client: u32, _parent: u32, _handle: u32) {}
    fn query(
        &mut self,
        client: u32,
        parent: u32,
        command: u32,
        params: &mut [u8; 16],
    ) -> nv_win_abi::NvStatus;
    fn release(&mut self, client: u32, parent: u32, handle: u32) -> nv_win_abi::NvStatus;
}

pub(super) struct StartObjects {
    pub software: u32,
    pub bindings: nv_win_core::scheduler::bind::Bindings,
}
impl StartObjects {
    pub const NEW: Self = Self {
        software: 0,
        bindings: nv_win_core::scheduler::bind::Bindings {
            inline: None,
            twod: None,
            graphics: None,
            compute: None,
            copy: None,
            software: None,
        },
    };
}

impl Source {
    // 14197fb51 allocates 5080 before CAB5 at 14197fc12. Both
    // allocations perform 140e00467 immediately. 140e4c840 binds them
    // in the opposite order, once the group is enabled.
    #[inline(never)]
    pub(super) fn software(&mut self, parent: u32, objects: &mut StartObjects) -> bool {
        if parent == 0 || objects.software != 0 {
            return false;
        }
        let Self::Live { client, view, .. } = self else {
            return false;
        };
        let Ok(h) = unsafe { view.children.as_mut() }.create(*client, parent, 0x5080) else {
            return false;
        };
        if h == 0 || h == parent || h == *client {
            return false;
        }
        objects.software = h;
        objects.bindings.software = self.word(parent, h, 0x5080);
        objects.bindings.software.is_some()
    }
    pub(super) fn copy(&mut self, parent: u32, copy: u32, objects: &mut StartObjects) -> bool {
        if copy == 0 || copy == objects.software || objects.bindings.software.is_none() {
            return false;
        }
        let Self::Live { client, view, .. } = self else {
            return false;
        };
        if !unsafe { view.children.as_mut() }.register_copy(*client, parent, copy) {
            return false;
        }
        let Some(ce) = self.word(parent, copy, 0xcab5) else {
            return false;
        };
        objects.bindings.copy = Some(ce);
        true
    }
    pub(super) fn unregister_copy(&mut self, client: u32, parent: u32, copy: u32) {
        if let Self::Live {
            client: c, view, ..
        } = self
            && *c == client
        {
            unsafe { view.children.as_mut() }.unregister_copy(client, parent, copy);
        }
    }
    fn word(&mut self, parent: u32, handle: u32, class: u32) -> Option<u32> {
        let Self::Live { client, view, .. } = self else {
            return None;
        };
        let provider = unsafe { view.children.as_mut() };
        let mut packet = [0u8; 16];
        packet[..4].copy_from_slice(&handle.to_le_bytes());
        if provider.query(
            *client,
            parent,
            nv_win_core::rmapi::channel::GET_CLASS_ENGINE_ID,
            &mut packet,
        ) != nv_win_abi::NvStatus::OK
            || packet[8..12] != class.to_le_bytes()
        {
            return None;
        }
        Some(u32::from_le_bytes(packet[4..8].try_into().ok()?))
    }
    pub(super) fn rollback(&mut self, parent: u32, objects: &mut StartObjects) -> bool {
        if objects.software == 0 {
            return true;
        }
        let Self::Live { client, view, .. } = self else {
            return false;
        };
        if unsafe { view.children.as_mut() }.release(*client, parent, objects.software)
            != nv_win_abi::NvStatus::OK
        {
            return false;
        }
        objects.software = 0;
        true
    }
    pub(super) fn free_software(&mut self, ch: &mut HwChannel) -> bool {
        if ch.software_handle == 0 {
            return true;
        }
        let Self::Live { client, view, .. } = self else {
            return false;
        };
        if *client != ch.rm_client || ch.chan_handle == 0 {
            return false;
        }
        let owner = unsafe { view.children.as_mut() };
        if owner.release(*client, ch.chan_handle, ch.software_handle) != nv_win_abi::NvStatus::OK {
            return false;
        }
        ch.software_handle = 0;
        true
    }
}

impl HwChannel {
    #[inline(never)]
    pub(super) fn start_service(
        &mut self,
        bar: &mut MappedBar0,
        engine: u32,
        objects: StartObjects,
    ) -> Result<(), Failure> {
        if self.ready
            || !self.primary_owner()
            || !bar.contains32(BELL)
            || self.software_handle == 0
            || self.software_handle != objects.software
        {
            return Err(Failure::Ownership);
        }
        let Queue::Registered(q) = &mut self.primary else {
            return Err(Failure::Ownership);
        };
        let mut program = nv_win_core::scheduler::bind::Channel {
            role: 0x1d,
            descriptor_flags: 0x1020e,
            engine,
            flags: 0x1826,
            skip_compute_bind: false,
        }
        .prepare(2, objects.bindings, None)
        .map_err(|_| Failure::Unsupported)?;
        let storage = Storage::new(
            q.view,
            &mut self.gpfifo_dma,
            &mut self.userd_dma,
            q.gp_bytes,
            q.pb_bytes,
            q.header,
        )?;
        let mut io = Io {
            storage,
            bar,
            token: &self.work_submit_token,
        };
        let result = q.producer.start(&mut program, &mut io);
        self.gp_put = q.producer.position().published;
        result
    }
}

// The local physical 621.01 backend withdraws admission at 140e007d5,
// drops 2f8 then 308 (14198059f), then 120 and 124 (140e4b61b,
// 140e4b77f) before tearing down the mapping. Our delegated backend
// still needs its own STOP. Failure there cannot establish quiescence.
impl HwChannel {
    // Only the creator may release a service. Record uncertain ownership
    // before the first transfer. No caller may retry a potentially accepted
    // FREE, drop the remaining backing or admit work on this generation.
    #[inline(never)]
    pub(super) fn release_service(
        &mut self,
        va: &mut super::HwVaSpace,
        gsp: Option<&mut super::GspRuntimeSession>,
        bar: &mut MappedBar0,
    ) -> bool {
        use nv_win_abi::NvStatus;
        let super::release::Owner::Registered { device } = self.owner else {
            return false;
        };
        let Some(g) = gsp.filter(|s| s.ready) else {
            return false;
        };
        let client = self.rm_client;
        let parent = self.chan_handle;
        let group = self.tsg_handle;
        if self.ready
            || self.primary_bound()
            || self.num_siblings != 0
            || self.node_ordinal != PAGING_NODE
            || !va.in_use
            || client == 0
            || device == 0
            || group == 0
            || parent == 0
            || g.static_info.internal_client != client
            || g.static_info.internal_device != device
            || va.paging.get(client, va.gsp_vaspace_handle).is_none()
        {
            return false;
        }
        self.owner = super::release::Owner::Unresolved;
        g.drain_events_to_klog(bar);
        if !matches!(
            g.forward_rm_control_obj_live(
                bar,
                client,
                parent,
                super::CTRL_CHAN_STOP_CHANNEL,
                &mut [0]
            ),
            Ok(NvStatus::OK)
        ) {
            return false;
        }
        if self.copy_handle != 0 {
            if !matches!(
                g.forward_rm_free_live(bar, client, parent, self.copy_handle),
                Ok(NvStatus::OK)
            ) {
                return false;
            }
            va.paging.unregister_copy(client, parent, self.copy_handle);
            self.copy_handle = 0;
        }
        if !va.paging.free_software(self) {
            return false;
        }
        if !matches!(
            g.forward_rm_free_live(bar, client, group, parent),
            Ok(NvStatus::OK)
        ) {
            return false;
        }
        self.chan_handle = 0;
        if !matches!(
            g.forward_rm_free_live(bar, client, device, group),
            Ok(NvStatus::OK)
        ) {
            return false;
        }
        self.tsg_handle = 0;
        self.owner = super::release::Owner::Empty;
        true
    }
}

const SERVICE_CAPS: u64 = (1 << 25) | (1 << 43) | (1 << 45);
const SCHEDULER_BYTES: usize = 65536;
const SOFTWARE_HANDLE: u32 = 0xff1f_e010;
pub(super) const KMD_SCHEDULER_VA_BASE: u64 = 0x0000_00ff_f900_0000;
pub(super) const KMD_PADDING_VA_BASE: u64 = 0x0000_00ff_f902_0000;

/// Local physical-GB202 RM child table for the dedicated paging channel
/// (`5080` and `906f0101`). Uses the verified `rmapi::channel` cursor
/// and registration rules without forwarding local classes to GSP.
struct LocalChildren {
    client: u32,
    engines: nv_win_core::rmapi::engines::EngineInventory,
    route: nv_win_core::rmapi::channel::Route,
    cursor: nv_win_core::rmapi::channel::Cursor,
    software: Option<(u32, u32, nv_win_core::rmapi::channel::Object)>,
    copy: Option<(u32, u32, nv_win_core::rmapi::channel::Object)>,
}

impl LocalChildren {
    fn new(
        client: u32,
        engines: nv_win_core::rmapi::engines::EngineInventory,
        engine_id: u32,
    ) -> Result<Self, Failure> {
        let route = nv_win_core::rmapi::channel::Route::group(engine_id)
            .map_err(|_| Failure::Unsupported)?;
        route
            .registration(0x5080, &engines)
            .map_err(|_| Failure::Unsupported)?;
        route
            .registration(0xcab5, &engines)
            .map_err(|_| Failure::Unsupported)?;
        Ok(Self {
            client,
            engines,
            route,
            cursor: nv_win_core::rmapi::channel::Cursor::NEW,
            software: None,
            copy: None,
        })
    }

    fn matches(&self, client: u32, engine_id: u32) -> bool {
        self.client == client
            && nv_win_core::rmapi::channel::Route::group(engine_id).ok() == Some(self.route)
    }
}

impl Children for LocalChildren {
    fn create(
        &mut self,
        client: u32,
        parent: u32,
        class: u32,
    ) -> Result<u32, nv_win_abi::NvStatus> {
        use nv_win_abi::NvStatus;
        if client != self.client || parent == 0 || class != 0x5080 || self.software.is_some() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let reg = self.route.registration(0x5080, &self.engines)?;
        let obj = self.cursor.assign(reg, |_| false)?;
        self.software = Some((parent, SOFTWARE_HANDLE, obj));
        Ok(SOFTWARE_HANDLE)
    }

    fn register_copy(&mut self, client: u32, parent: u32, handle: u32) -> bool {
        if client != self.client || parent == 0 || handle == 0 || self.copy.is_some() {
            return false;
        }
        if !self
            .software
            .is_some_and(|(p, h, _)| p == parent && h != handle)
        {
            return false;
        }
        let Ok(reg) = self.route.registration(0xcab5, &self.engines) else {
            return false;
        };
        let Ok(obj) = self.cursor.assign(reg, |_| false) else {
            return false;
        };
        self.copy = Some((parent, handle, obj));
        true
    }

    fn unregister_copy(&mut self, client: u32, parent: u32, handle: u32) {
        if self
            .copy
            .is_some_and(|(p, h, _)| client == self.client && p == parent && h == handle)
        {
            self.copy = None;
        }
    }

    fn query(
        &mut self,
        client: u32,
        parent: u32,
        command: u32,
        params: &mut [u8; 16],
    ) -> nv_win_abi::NvStatus {
        use nv_win_abi::NvStatus;
        if client != self.client
            || parent == 0
            || command != nv_win_core::rmapi::channel::GET_CLASS_ENGINE_ID
        {
            return NvStatus::INVALID_ARGUMENT;
        }
        nv_win_core::rmapi::channel::query(client, params, |h| {
            if let Some((p, sh, obj)) = self.software
                && p == parent
                && sh == h
            {
                return Some(obj);
            }
            if let Some((p, ch, obj)) = self.copy
                && p == parent
                && ch == h
            {
                return Some(obj);
            }
            None
        })
    }

    fn release(&mut self, client: u32, parent: u32, handle: u32) -> nv_win_abi::NvStatus {
        use nv_win_abi::NvStatus;
        if self
            .software
            .is_some_and(|(p, h, _)| client == self.client && p == parent && h == handle)
        {
            self.software = None;
            if self.copy.is_some_and(|(p, _, _)| p == parent) {
                self.copy = None;
            }
            return NvStatus::OK;
        }
        NvStatus::OBJECT_NOT_FOUND
    }
}

struct AdapterSurface {
    scheduler_dma: DmaAllocation,
    padding_dma: DmaAllocation,
    table: SchedulerTable,
    padding: Padding,
    children: LocalChildren,
}

/// Pinned adapter-wide backing for the dedicated paging service.
/// Zero-initialized `HwExecManager` holds `None`. Allocated once per
/// cold adapter and dropped only after every channel and VA directory
/// has been released in `HwExecManager::teardown_and_free`.
#[repr(transparent)]
pub(super) struct Provider(Option<NonNull<AdapterSurface>>);

impl Provider {
    #[inline(never)]
    unsafe fn ensure(
        &mut self,
        client: u32,
        engines: nv_win_core::rmapi::engines::EngineInventory,
        engine_id: u32,
    ) -> Result<&mut AdapterSurface, Failure> {
        if let Some(mut ptr) = self.0 {
            let surface = unsafe { ptr.as_mut() };
            return if surface.children.matches(client, engine_id) {
                Ok(surface)
            } else {
                Err(Failure::Ownership)
            };
        }
        let children = LocalChildren::new(client, engines, engine_id)?;
        let mut scheduler_dma =
            unsafe { DmaAllocation::alloc_coherent(SCHEDULER_BYTES, super::DEFAULT_DMA_MAX_PHYS) }
                .ok_or(Failure::Mapping)?;
        let mut padding_dma =
            unsafe { DmaAllocation::alloc_coherent(PAD_BYTES, super::DEFAULT_DMA_MAX_PHYS) }
                .ok_or(Failure::Mapping)?;
        let mut layout = Layout::default();
        layout
            .initialize(
                nv_win_core::scheduler::semaphore::Topology {
                    nodes: nv_win_core::wddm_state::SCHEDULER_NODES,
                    engines: 1,
                    members: 1,
                },
                16384,
                SERVICE_CAPS,
                None,
            )
            .map_err(|_| Failure::Mapping)?;
        let sched_cpu = NonNull::new(scheduler_dma.as_mut_ptr()).ok_or(Failure::Mapping)?;
        let table = unsafe {
            SchedulerTable::initialize_cold(
                layout,
                nv_win_core::rmapi::PAGING,
                sched_cpu,
                scheduler_dma.size(),
            )?
        };
        let pad_cpu = NonNull::new(padding_dma.as_mut_ptr()).ok_or(Failure::Mapping)?;
        let padding = unsafe { Padding::initialize_cold(pad_cpu, padding_dma.size())? };
        let raw = unsafe {
            super::ExAllocatePool2(
                super::POOL_FLAG_NON_PAGED,
                core::mem::size_of::<AdapterSurface>(),
                super::NVWIN_POOL_TAG,
            )
        };
        let mut ptr = NonNull::new(raw.cast::<AdapterSurface>()).ok_or(Failure::Mapping)?;
        unsafe {
            ptr.as_ptr().write(AdapterSurface {
                scheduler_dma,
                padding_dma,
                table,
                padding,
                children,
            });
        }
        self.0 = Some(ptr);
        Ok(unsafe { ptr.as_mut() })
    }

    #[cfg(test)]
    pub(crate) fn scheduler_dma(&self) -> Option<&DmaAllocation> {
        self.0.map(|p| unsafe { &p.as_ref().scheduler_dma })
    }

    #[cfg(test)]
    pub(crate) fn padding_dma(&self) -> Option<&DmaAllocation> {
        self.0.map(|p| unsafe { &p.as_ref().padding_dma })
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(ptr) = self.0.take() {
            unsafe {
                ptr::drop_in_place(ptr.as_ptr());
                super::ExFreePoolWithTag(ptr.as_ptr().cast(), super::NVWIN_POOL_TAG);
            }
        }
    }
}

impl super::HwExecManager {
    /// Provision the adapter's pinned scheduler/padding aliases and local
    /// RM child provider for a bound VA space before `ensure_channel_live`.
    /// Idempotent for a VA space that already has a live surface. Never
    /// reseeds adapter cold stores or falls back to private DMA on error.
    /// # Safety
    /// PASSIVE_LEVEL, under the exclusive GSP/execution manager lock.
    #[allow(dead_code)]
    #[inline(never)]
    pub unsafe fn ensure_paging_surface(
        &mut self,
        va_idx: usize,
        gsp: &super::GspRuntimeSession,
        page_kind: PagingQueueKind,
    ) -> Result<(), Failure> {
        let client = gsp.static_info.internal_client;
        let device = gsp.static_info.internal_device;
        if !gsp.ready || client == 0 || device == 0 {
            return Err(Failure::Ownership);
        }
        let va = self.vaspaces.get(va_idx).ok_or(Failure::Ownership)?;
        if !va.attached() || !va.owned_by(client, device) {
            return Err(Failure::Ownership);
        }
        let va_h = va.gsp_vaspace_handle;
        if va.paging.get(client, va_h).is_some() {
            return Ok(());
        }
        let engines = gsp.r620_engines.ok_or(Failure::Unsupported)?;
        let Some(nv_win_core::rmapi::ChannelEngine::Copy(engine_id)) =
            nv_win_core::rmapi::channel_engine(PAGING_NODE, Some(&engines))
        else {
            return Err(Failure::Unsupported);
        };
        let Some((flags, 0)) = nv_win_core::rmapi::schedule_descriptor(PAGING_NODE) else {
            return Err(Failure::Unsupported);
        };
        let surface = unsafe { self.paging_provider.ensure(client, engines, engine_id)? };
        let sched_span = super::Span::dma(KMD_SCHEDULER_VA_BASE, &surface.scheduler_dma)
            .ok_or(Failure::Mapping)?;
        let pad_span =
            super::Span::dma(KMD_PADDING_VA_BASE, &surface.padding_dma).ok_or(Failure::Mapping)?;
        let scheduler = surface.table.clone();
        let padding = unsafe {
            surface
                .padding
                .mapped_at(client, device, va_h, KMD_PADDING_VA_BASE)?
        };
        let children: NonNull<dyn Children> = NonNull::from(&mut surface.children);
        if !self.vaspaces[va_idx].paging_aliases_mapped {
            unsafe {
                self.vaspaces[va_idx]
                    .map_private(&[sched_span, pad_span])
                    .ok_or(Failure::Mapping)?;
            }
            self.vaspaces[va_idx].paging_aliases_mapped = true;
        }
        let view = Surface {
            children,
            engine: nv_win_core::scheduler::copy::Engine {
                role: 0x1d,
                class: 0xcab5,
                flags,
                preferred: true,
                bits: SERVICE_CAPS,
                cap66: true,
            },
            channel: nv_win_core::scheduler::copy::Channel {
                node: scheduler.paging.ordinal,
                member: 0,
                flags: 0xed,
                registered_base: KMD_SCHEDULER_VA_BASE,
                mapped_bytes: SCHEDULER_BYTES as u64,
                reserved_target: KMD_PADDING_VA_BASE,
                reserved_count: 96,
                tracking_base: None,
            },
            scheduler,
            padding,
        };
        unsafe { self.install_paging_surface(va_idx, client, device, view, page_kind) }
    }

    #[cfg(test)]
    pub(crate) fn adapter_scheduler_dma(&self) -> Option<&DmaAllocation> {
        self.paging_provider.scheduler_dma()
    }

    #[cfg(test)]
    pub(crate) fn adapter_padding_dma(&self) -> Option<&DmaAllocation> {
        self.paging_provider.padding_dma()
    }
}
