//! WDDM physical memory for the single-adapter 3Eh paging queue.
//! 621.01 140DF00A0, 1400F93E0 and 140DF1860. The CPU mapping and
//! the adapter page list are different views of one allocation.
mod mdl;
use super::policy::{self, Device, Interface, Platform, Provider, Route};
use crate::{
    dxgk::DxgkInterface,
    nt::{
        ExAllocatePool2, ExFreePoolWithTag, Handle, KeGetCurrentIrql, NtStatusRaw, Pvoid,
        MM_WRITE_COMBINED, NVWIN_POOL_TAG, POOL_FLAG_NON_PAGED, POOL_FLAG_PAGED,
    },
};
use core::{
    mem::{offset_of, size_of},
    ptr::{self, null_mut},
};

const PAGE: usize = 4096;
const HIGH: u64 = (1 << 52) - 1;

#[repr(C)]
struct Create {
    adapter: Handle,
    size: usize,
    context: usize,
    kind: u32,
    cache: u32,
    low: u64,
    high: u64,
    skip: u64,
    flags: u32,
    reserved: u32,
    physical: Handle,
    opened: Handle,
}
#[repr(C)]
struct Destroy {
    physical: Handle,
    opened: Handle,
}
#[repr(C)]
struct Map {
    physical: Handle,
    mode: u32,
    reserved: u32,
    offset: usize,
    size: usize,
    address: Pvoid,
}
#[repr(C)]
struct Unmap {
    physical: Handle,
    address: Pvoid,
    size: usize,
}
#[repr(C)]
struct Open {
    physical: Handle,
    adapter: Handle,
    opened: Handle,
}
#[repr(C)]
struct Close {
    opened: Handle,
}
#[repr(C)]
struct ListRequest {
    opened: Handle,
    offset: usize,
    size: usize,
    flags: u32,
    reserved: u32,
    list: *mut Adl,
}
#[repr(C)]
struct FreeList {
    opened: Handle,
    list: *mut Adl,
}
#[repr(C)]
struct Adl {
    count: u32,
    flags: u32,
    data: Frames,
}
#[repr(C)]
union Frames {
    base: usize,
    vector: *const usize,
}

type Acquire<T> = unsafe extern "system" fn(*mut T) -> NtStatusRaw;
type Release<T> = unsafe extern "system" fn(*const T);

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Functions {
    create: Option<Acquire<Create>>,
    destroy: Option<Release<Destroy>>,
    map: Option<Acquire<Map>>,
    unmap: Option<Release<Unmap>>,
    allocate: Option<Acquire<ListRequest>>,
    free: Option<Release<FreeList>>,
    open: Option<Acquire<Open>>,
    close: Option<Release<Close>>,
}
#[repr(C)]
struct Extension {
    prefix: [u8; 0x1f0],
    functions: Functions,
}

const _: () = {
    assert!(size_of::<Create>() == 0x50);
    assert!(offset_of!(Create, kind) == 0x18);
    assert!(offset_of!(Create, low) == 0x20);
    assert!(offset_of!(Create, flags) == 0x38);
    assert!(offset_of!(Create, physical) == 0x40);
    assert!(size_of::<Destroy>() == 16);
    assert!(size_of::<Map>() == 0x28);
    assert!(offset_of!(Map, offset) == 16);
    assert!(offset_of!(Map, address) == 0x20);
    assert!(size_of::<Unmap>() == 24);
    assert!(size_of::<Open>() == 24);
    assert!(size_of::<Close>() == 8);
    assert!(size_of::<ListRequest>() == 0x28);
    assert!(offset_of!(ListRequest, flags) == 0x18);
    assert!(offset_of!(ListRequest, list) == 0x20);
    assert!(size_of::<FreeList>() == 16);
    assert!(size_of::<Adl>() == 16);
    assert!(offset_of!(Adl, data) == 8);
    assert!(offset_of!(Extension, functions) == 0x1f0);
    assert!(offset_of!(Functions, map) == 0x10);
    assert!(offset_of!(Functions, allocate) == 0x20);
    assert!(offset_of!(Functions, open) == 0x30);
    assert!(size_of::<Extension>() == 0x230);
};

/// A zeroed manager has no callback authority.
#[repr(u8)]
#[derive(Default)]
enum Family {
    #[default]
    Absent = 0,
    Physical {
        adapter: Handle,
        functions: Functions,
    } = 1,
    Tracked(mdl::Callbacks) = 2,
}
#[derive(Default)]
pub(crate) struct Callbacks(Family);
impl Callbacks {
    /// # Safety
    /// The startup interface covers its reported size. The handle and
    /// installed callbacks remain valid through passive adapter teardown.
    pub(crate) unsafe fn load(
        table: *const DxgkInterface,
        registration: u32,
        platform: Platform,
        model: u32,
    ) -> Self {
        let Some(t) = (unsafe { table.as_ref() }) else {
            return Self::default();
        };
        let version = Interface(t.version.min(registration));
        let device = Device {
            kind: 1,
            linked: false,
            owner: None,
            provider: Provider {
                model,
                tracked: platform
                    .isolation
                    .enabled(1, false, version.flags(Default::default())),
            },
        };
        if t.device_handle.is_null() {
            return Self::default();
        }
        let route = policy::route(
            Some(device),
            device.track_gpu(platform.os),
            0,
            platform.os,
            || unsafe { KeGetCurrentIrql() },
        );
        match route {
            Ok(Route::PhysicalObject)
                if version.has_physical_family() && (t.size as usize) >= size_of::<Extension>() =>
            {
                Self(Family::Physical {
                    adapter: t.device_handle,
                    functions: unsafe { (*table.cast::<Extension>()).functions },
                })
            }
            Ok(Route::TrackedMdl) if version.has_mdl_family() => {
                let pair =
                    unsafe { mdl::Callbacks::load(table, platform.os.mapping_priority(0x10)) };
                Self(pair.map_or(Family::Absent, Family::Tracked))
            }
            _ => Self::default(),
        }
    }

    /// # Safety
    /// PASSIVE_LEVEL, exclusive adapter startup, outside all locks. The
    /// resulting owner must outlive device access and be released at
    /// PASSIVE_LEVEL before the interface becomes invalid.
    #[inline(never)]
    pub(crate) unsafe fn queue(&self, size: usize) -> Option<Allocation> {
        if unsafe { KeGetCurrentIrql() } != 0
            || size == 0
            || !size.is_multiple_of(PAGE)
            || size > u32::MAX as usize
        {
            return None;
        }
        let owner = match &self.0 {
            Family::Absent => return None,
            Family::Physical { adapter, functions } => {
                Owner::Physical(unsafe { Self::physical(*adapter, functions, size)? })
            }
            Family::Tracked(pair) => Owner::Tracked(unsafe { pair.allocate(size)? }),
        };
        Allocation::snapshot(owner, size)
    }

    #[inline(never)]
    unsafe fn physical(adapter: Handle, f: &Functions, size: usize) -> Option<Physical> {
        let release = Cleanup {
            free: f.free?,
            close: f.close?,
            unmap: f.unmap?,
            destroy: f.destroy?,
        };
        let acquire = Request {
            adapter,
            create: f.create?,
            map: f.map?,
            open: f.open?,
            allocate: f.allocate?,
            release,
        };
        for _ in 0..2 {
            let result = unsafe { acquire.attempt(size) };
            if let Some(memory) = &result {
                let count = unsafe { (*memory.list).count };
                if count.wrapping_shl(12) >= size as u32 {
                    return result;
                }
            }
            // 1400F9783 and 1400F97EE. Also executed on the final
            // failure, before releasing an undersized descriptor.
            pressure(size);
            drop(result);
        }
        None
    }
}

#[inline(never)]
fn pressure(size: usize) {
    let length = size.max(10 * PAGE);
    let pool = unsafe { ExAllocatePool2(POOL_FLAG_PAGED, length, NVWIN_POOL_TAG) };
    if !pool.is_null() {
        for i in (0..length).step_by(PAGE) {
            unsafe { ptr::read_volatile(pool.cast::<u8>().add(i).cast::<u32>()) };
        }
        unsafe { ExFreePoolWithTag(pool, NVWIN_POOL_TAG) };
    }
}

#[derive(Clone, Copy)]
struct Cleanup {
    free: Release<FreeList>,
    close: Release<Close>,
    unmap: Release<Unmap>,
    destroy: Release<Destroy>,
}
struct Request {
    adapter: Handle,
    create: Acquire<Create>,
    map: Acquire<Map>,
    open: Acquire<Open>,
    allocate: Acquire<ListRequest>,
    release: Cleanup,
}

impl Request {
    #[inline(never)]
    unsafe fn attempt(&self, size: usize) -> Option<Physical> {
        let mut create = Create {
            adapter: null_mut(),
            size,
            context: 0,
            kind: 0,
            cache: MM_WRITE_COMBINED,
            low: 0x80_0000,
            high: HIGH,
            skip: 0,
            flags: 0,
            reserved: 0,
            physical: null_mut(),
            opened: null_mut(),
        };
        if unsafe { (self.create)(&mut create) } < 0 || create.physical.is_null() {
            return None;
        }
        let physical = create.physical;
        // Track each acquisition immediately. Pair all successful WDK
        // calls even on branches where 621.01 omits explicit rollback.
        let mut owned = Physical {
            physical,
            size,
            address: null_mut(),
            opened: null_mut(),
            list: null_mut(),
            release: self.release,
        };
        let mut map = Map {
            physical,
            mode: 0,
            reserved: 0,
            offset: 0,
            size,
            address: null_mut(),
        };
        if unsafe { (self.map)(&mut map) } < 0 || map.address.is_null() {
            return None;
        }
        owned.address = map.address;
        if map.address.addr() & 7 != 0 {
            return None;
        }
        let mut open = Open {
            physical,
            adapter: self.adapter,
            opened: null_mut(),
        };
        if unsafe { (self.open)(&mut open) } < 0 || open.opened.is_null() {
            return None;
        }
        owned.opened = open.opened;
        let mut request = ListRequest {
            opened: open.opened,
            offset: 0,
            size,
            flags: 0,
            reserved: 0,
            list: null_mut(),
        };
        if unsafe { (self.allocate)(&mut request) } < 0 || request.list.is_null() {
            return None;
        }
        owned.list = request.list;
        if !request.list.is_aligned() {
            return None;
        }
        Some(owned)
    }
}

/// Mapped kernel address and adapter-visible page numbers. Retain all
/// four objects together, including across a failed RM construction.
struct Physical {
    physical: Handle,
    size: usize,
    address: Pvoid,
    opened: Handle,
    list: *mut Adl,
    release: Cleanup,
}

impl Physical {
    fn frame(&self, index: usize) -> Option<usize> {
        let adl = unsafe { &*self.list };
        if index >= adl.count as usize {
            return None;
        }
        if adl.flags & 1 != 0 {
            unsafe { adl.data.base }.checked_add(index)
        } else {
            let vector = unsafe { adl.data.vector };
            if vector.is_null() || !vector.is_aligned() {
                return None;
            }
            Some(unsafe { vector.add(index).read() })
        }
    }
}

impl Drop for Physical {
    fn drop(&mut self) {
        let r = &self.release;
        let opened = self.opened;
        let physical = self.physical;
        unsafe {
            if !self.list.is_null() {
                (r.free)(&FreeList {
                    opened,
                    list: self.list,
                });
            }
            if !opened.is_null() {
                (r.close)(&Close { opened });
            }
            if !self.address.is_null() {
                (r.unmap)(&Unmap {
                    physical,
                    address: self.address,
                    size: self.size,
                });
            }
            (r.destroy)(&Destroy {
                physical,
                opened: null_mut(),
            });
        }
    }
}

enum Owner {
    Physical(Physical),
    Tracked(mdl::Owner),
}

/// A private nonpaged snapshot corresponds to descriptor +188 in the
/// stock driver. Resolve the entire page vector at PASSIVE_LEVEL before
/// acquiring any submission lock. No worker dereferences callback data.
pub(crate) struct Allocation {
    owner: Owner,
    bytes: usize,
    pages: ptr::NonNull<u64>,
}
impl Allocation {
    #[inline(never)]
    fn snapshot(owner: Owner, bytes: usize) -> Option<Self> {
        let n = bytes / PAGE;
        let pages = ptr::NonNull::new(
            unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, n * size_of::<u64>(), NVWIN_POOL_TAG) }
                .cast(),
        )?;
        let memory = Self {
            owner,
            bytes,
            pages,
        };
        let dest = unsafe { core::slice::from_raw_parts_mut(memory.pages.as_ptr(), n) };
        for index in 0..n {
            let frame = match &memory.owner {
                Owner::Physical(d) => d.frame(index)?,
                Owner::Tracked(d) => d.frame(index)?,
            } as u64;
            if frame > HIGH >> 12 || dest[..index].contains(&(frame << 12)) {
                return None;
            }
            dest[index] = frame << 12;
        }
        Some(memory)
    }
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        match &self.owner {
            Owner::Physical(d) => d.address.cast(),
            Owner::Tracked(d) => d.address.cast(),
        }
    }
    pub(crate) fn size(&self) -> usize {
        self.bytes
    }
    pub(crate) fn page(&self, index: usize) -> Option<u64> {
        (index < self.bytes / PAGE).then(|| unsafe { self.pages.as_ptr().add(index).read() })
    }
}
impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe { ExFreePoolWithTag(self.pages.as_ptr().cast(), NVWIN_POOL_TAG) };
    }
}

#[cfg(test)]
#[path = "../../../tests/miniport/physical.rs"]
pub(crate) mod tests;
