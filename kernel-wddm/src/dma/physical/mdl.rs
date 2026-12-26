//! Tracked MDL route below the physical-object provider threshold.
//! 621.01 140DF041F, 1400FCC60, 140DF4011, 1400F86DE and 140DF3A20.
use super::{DxgkInterface, Handle, NtStatusRaw, Pvoid, HIGH, MM_WRITE_COMBINED, PAGE};
use crate::nt::{ExFreePoolWithTag, MmMapLockedPagesSpecifyCache, MmUnmapLockedPages};
use core::{
    mem::{offset_of, size_of},
    ptr::null_mut,
};

#[repr(C)]
struct Allocate {
    low: u64,
    high: u64,
    skip: u64,
    size: usize,
    cache: u32,
    flags: u32,
    handle: Handle,
    mdl: *mut Descriptor,
}
#[repr(C)]
struct Free {
    handle: Handle,
}
#[repr(C)]
struct Descriptor {
    next: *mut Descriptor,
    length: i16,
    flags: i16,
    process: Pvoid,
    system: Pvoid,
    start: Pvoid,
    bytes: u32,
    offset: u32,
}
type Request = unsafe extern "system" fn(Handle, *mut Allocate) -> NtStatusRaw;
type Release = unsafe extern "system" fn(Handle, *const Free) -> NtStatusRaw;
#[repr(C)]
struct Extension {
    prefix: [u8; 0x180],
    request: Option<Request>,
    release: Option<Release>,
}
const _: () = {
    assert!(size_of::<Allocate>() == 0x38);
    assert!(offset_of!(Allocate, size) == 0x18);
    assert!(offset_of!(Allocate, handle) == 0x28);
    assert!(offset_of!(Allocate, mdl) == 0x30);
    assert!(size_of::<Free>() == 8);
    assert!(size_of::<Descriptor>() == 0x30);
    assert!(offset_of!(Descriptor, bytes) == 0x28);
    assert!(offset_of!(Extension, request) == 0x180);
    assert!(offset_of!(Extension, release) == 0x188);
    assert!(size_of::<Extension>() == 0x190);
};

pub(super) struct Callbacks {
    adapter: Handle,
    request: Request,
    release: Release,
    priority: u32,
}
impl Callbacks {
    pub(super) unsafe fn load(table: *const DxgkInterface, priority: u32) -> Option<Self> {
        if (unsafe { (*table).size } as usize) < size_of::<Extension>() {
            return None;
        }
        let pair = table.cast::<Extension>();
        Some(unsafe {
            Self {
                adapter: (*table).device_handle,
                request: (*pair).request?,
                release: (*pair).release?,
                priority,
            }
        })
    }

    #[inline(never)]
    pub(super) unsafe fn allocate(&self, size: usize) -> Option<Owner> {
        for _ in 0..2 {
            let mut arg = Allocate {
                low: 0x80_0000,
                high: HIGH,
                skip: 0,
                size,
                cache: MM_WRITE_COMBINED,
                flags: 0,
                handle: null_mut(),
                mdl: null_mut(),
            };
            if unsafe { (self.request)(self.adapter, &mut arg) } < 0 {
                super::pressure(size);
                continue;
            }
            let mut owner = Owner {
                mdl: arg.mdl,
                handle: arg.handle,
                adapter: self.adapter,
                release: self.release,
                address: null_mut(),
            };
            let raw = owner.mdl;
            if raw.is_null() || owner.handle.is_null() {
                drop(owner);
                super::pressure(size);
                continue;
            }
            if !raw.is_aligned() {
                return None;
            }
            let d = unsafe { &*raw };
            if (d.bytes as usize) < size {
                super::pressure(size);
                continue;
            }
            // One complete, page-aligned descriptor. Do not remap an
            // existing system mapping or read beyond the PFN array.
            let needed = size_of::<Descriptor>() + (size / PAGE) * size_of::<usize>();
            if !d.next.is_null()
                || d.flags & 5 != 0
                || d.offset != 0
                || d.length < 0
                || (d.length as usize) < needed
            {
                return None;
            }
            // KernelMode, WC, no preferred VA, never bugcheck on failure.
            let mapped = unsafe {
                MmMapLockedPagesSpecifyCache(
                    raw.cast(),
                    0,
                    MM_WRITE_COMBINED,
                    null_mut(),
                    0,
                    self.priority,
                )
            };
            if mapped.is_null() {
                return None;
            }
            owner.address = mapped;
            if mapped.addr() & 7 != 0 {
                return None;
            }
            return Some(owner);
        }
        None
    }
}

pub(super) struct Owner {
    mdl: *mut Descriptor,
    handle: Handle,
    adapter: Handle,
    release: Release,
    pub(super) address: Pvoid,
}
impl Owner {
    /// The checked PFN array immediately follows the MDL (MmGetMdlPfnArray).
    pub(super) fn frame(&self, index: usize) -> Option<usize> {
        let d = unsafe { &*self.mdl };
        if index >= (d.bytes as usize / PAGE)
            || index
                >= (d.length as usize).saturating_sub(size_of::<Descriptor>()) / size_of::<usize>()
        {
            return None;
        }
        Some(unsafe { self.mdl.add(1).cast::<usize>().add(index).read() })
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        unsafe {
            if !self.address.is_null() {
                MmUnmapLockedPages(self.address, self.mdl.cast());
            }
            if !self.handle.is_null() {
                let status = (self.release)(
                    self.adapter,
                    &Free {
                        handle: self.handle,
                    },
                );
                if status < 0 {
                    crate::klog::record(b"MdlFree", u64::from(status as u32), 0, 0, 0);
                }
            }
            // This handle releases the backing pages. The MDL storage
            // itself is a separate allocation on the ordinary route.
            if !self.mdl.is_null() {
                ExFreePoolWithTag(self.mdl.cast(), 0);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/miniport/mdl.rs"]
pub(crate) mod tests;
