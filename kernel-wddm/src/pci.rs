//! PCIe BAR0/BAR1 resource translation and volatile MMIO implementation of `nv_win_core::gpu::MmioAccess`.

pub(crate) mod bus;
pub(crate) mod resources;
use crate::nt::{MmMapIoSpace, MmUnmapIoSpace, Pvoid};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_core::gpu::MmioAccess;

/// Uncached BAR0 MMIO mapping owned by `WddmAdapterContext`.
pub struct MappedBar0 {
    base: *mut u8,
    size: usize,
    secondary: Pvoid,
    secondary_size: usize,
}

impl MappedBar0 {
    pub(crate) fn contains32(&self, offset: u32) -> bool {
        !self.base.is_null()
            && (offset as usize)
                .checked_add(4)
                .is_some_and(|end| end <= self.size)
    }
    pub const fn unmapped() -> Self {
        Self {
            base: core::ptr::null_mut(),
            size: 0,
            secondary: core::ptr::null_mut(),
            secondary_size: 0,
        }
    }

    /// A second handle to the register mapping, for a firmware call made
    /// by a path that holds only a shared reference to the adapter. Base and
    /// length are read through a raw pointer, so no reference to the
    /// adapter's `MappedBar0` is formed, shared or exclusive. The handle
    /// does not own the mapping (it must not be unmapped) and carries no
    /// second range.
    ///
    /// # Safety
    /// `map` points to a live `MappedBar0` whose `base` and `size` are not
    /// being written: they change only in StartDevice before the adapter
    /// is published and in StopDevice after its users have drained. The
    /// handle is not used after the mapping is released.
    pub(crate) unsafe fn registers(map: *const MappedBar0) -> Self {
        unsafe {
            Self {
                base: (&raw const (*map).base).read(),
                size: (&raw const (*map).size).read(),
                ..Self::unmapped()
            }
        }
    }

    /// # Safety
    /// The caller owns this translated memory range at PASSIVE_LEVEL
    /// until unmap. 1419368B0 uses its entire length noncached.
    pub unsafe fn map(bar: PciResourceBar) -> Option<Self> {
        const NONCACHED: u32 = 0;
        let map_len = valid_length(bar.physical_address, bar.size)?;
        let va = unsafe { MmMapIoSpace(bar.physical_address, map_len, NONCACHED) };
        if va.is_null() {
            return None;
        }
        Some(Self {
            base: va.cast(),
            size: map_len,
            ..Self::unmapped()
        })
    }

    /// # Safety
    /// StartDevice owns both translated memory ranges. A failed second
    /// map leaves the first owned until common StartDevice cleanup.
    pub(crate) unsafe fn map_ranges(
        &mut self,
        first: PciResourceBar,
        second: PciResourceBar,
        limit: u64,
    ) -> bool {
        if !self.base.is_null() || !self.secondary.is_null() {
            return false;
        }
        let Some(first) = (unsafe { Self::map(first) }) else {
            return false;
        };
        *self = first;
        let length = second.size.min(limit);
        if length == 0 {
            return true;
        }
        let Some(n) = valid_length(second.physical_address, length) else {
            return false;
        };
        const WRITE_COMBINED: u32 = 2;
        let ptr = unsafe { MmMapIoSpace(second.physical_address, n, WRITE_COMBINED) };
        if ptr.is_null() {
            return false;
        }
        self.secondary = ptr;
        self.secondary_size = n;
        true
    }

    /// # Safety
    /// Exclusive owner, after quiescing all users. 141937530 releases
    /// the optional second mapping before the register mapping.
    pub unsafe fn unmap(&mut self) {
        if !self.secondary.is_null() {
            unsafe { MmUnmapIoSpace(self.secondary, self.secondary_size) };
            self.secondary = core::ptr::null_mut();
            self.secondary_size = 0;
        }
        if !self.base.is_null() && self.size != 0 {
            unsafe { MmUnmapIoSpace(self.base.cast(), self.size) };
            self.base = core::ptr::null_mut();
            self.size = 0;
        }
    }
}

fn valid_length(base: u64, len: u64) -> Option<usize> {
    base.checked_add(len.checked_sub(1)?)?;
    (base != 0 && len <= isize::MAX as u64).then_some(len as usize)
}

/// The register mapping by value: base and length read through a raw
/// pointer, so no reference to the adapter's `MappedBar0` is formed. For a
/// reader that holds none of the locks under which other paths borrow that
/// field. Valid until the mapping is released; the holder must be counted
/// by a guard that StopDevice drains first.
#[derive(Clone, Copy)]
pub(crate) struct RawBar0 {
    base: *mut u8,
    size: usize,
}

impl RawBar0 {
    /// # Safety
    /// `map` points to a live `MappedBar0` whose `base` and `size` are not
    /// being written: they change only in StartDevice before the adapter
    /// is published and in StopDevice after its users have drained.
    pub(crate) unsafe fn of(map: *const MappedBar0) -> Self {
        unsafe {
            Self {
                base: (&raw const (*map).base).read(),
                size: (&raw const (*map).size).read(),
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        if self.base.is_null() {
            0
        } else {
            self.size
        }
    }

    fn at(&self, offset: u32) -> Option<*mut u32> {
        let off = offset as usize;
        if self.base.is_null() || off.checked_add(4).is_none_or(|end| end > self.size) {
            return None;
        }
        // SAFETY: inside the mapping.
        Some(unsafe { self.base.add(off).cast::<u32>() })
    }
}

impl MmioAccess for RawBar0 {
    fn read32(&self, offset: u32) -> u32 {
        match self.at(offset) {
            // SAFETY: a mapped register word.
            Some(p) => unsafe { core::ptr::read_volatile(p) },
            None => u32::MAX,
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        #[cfg(test)]
        crate::host::count_register_write();
        if let Some(p) = self.at(offset) {
            // SAFETY: a mapped register word.
            unsafe { core::ptr::write_volatile(p, value) }
        }
    }
}

impl MmioAccess for MappedBar0 {
    fn read32(&self, offset: u32) -> u32 {
        let off = offset as usize;
        if self.base.is_null() || off.checked_add(4).is_none_or(|end| end > self.size) {
            return u32::MAX;
        }
        unsafe { core::ptr::read_volatile(self.base.add(off).cast::<u32>()) }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        #[cfg(test)]
        crate::host::count_register_write();
        let off = offset as usize;
        if self.base.is_null() || off.checked_add(4).is_none_or(|end| end > self.size) {
            return;
        }
        unsafe { core::ptr::write_volatile(self.base.add(off).cast::<u32>(), value) }
    }
}
