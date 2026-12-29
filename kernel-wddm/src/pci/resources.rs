//! Device information owned from StartDevice to StopDevice. The paged
//! buffers are only accessed at PASSIVE_LEVEL. Nothing borrowed from
//! DxgkCbGetDeviceInformation may be used after startup.
use crate::nt::{
    CmPartialResourceDescriptor, CmResourceList, ExAllocatePool2, ExFreePoolWithTag,
    RtlCmDecodeMemIoResource, UnicodeString, CM_RESOURCE_TYPE_MEMORY,
    CM_RESOURCE_TYPE_MEMORY_LARGE, POOL_FLAG_PAGED,
};
use core::{
    mem::size_of,
    ptr::{copy_nonoverlapping, null_mut},
};
use nv_win_abi::{wddm::PciResourceBar, NtStatus};

const TAG: u32 = u32::from_le_bytes(*b"NvLA");
const PORT: u8 = 1;
const DEVICE_SPECIFIC: u8 = 5;
const SHARED: u8 = 3;
const FULL_HEADER: u32 = 16;
const PARTIAL: u32 = size_of::<CmPartialResourceDescriptor>() as u32;

#[derive(Clone, Copy, Default)]
struct Range {
    bar: PciResourceBar,
    port: bool,
    shared: bool,
}

pub(crate) struct DeviceResources {
    list: *mut u8,
    bytes: u32,
    path: UnicodeString,
    ranges: [Range; 6],
}

// The WDK gives a variable-length list without a separate byte count.
// Its first walk relies on the OS supplying the complete structure, as
// at 141936290. Avoid forming a reference to a fictitious fixed array.
// The second walk uses our owned byte count as a hard upper bound.
unsafe fn walk(
    base: *const u8,
    limit: u32,
    mut visit: impl FnMut(*const u8, u8) -> bool,
) -> Option<u32> {
    if base.is_null() || limit < 4 {
        return None;
    }
    let groups = unsafe { base.cast::<u32>().read_unaligned() };
    let mut at = 4u32;
    if groups > (limit - at) / FULL_HEADER {
        return None;
    }
    for _ in 0..groups {
        at = at.checked_add(FULL_HEADER).filter(|&n| n <= limit)?;
        let n = unsafe { base.add(at as usize - 4).cast::<u32>().read_unaligned() };
        if n > (limit - at) / PARTIAL {
            return None;
        }
        for _ in 0..n {
            let start = at;
            at = at.checked_add(PARTIAL).filter(|&n| n <= limit)?;
            let p = unsafe { base.add(start as usize) };
            let kind = unsafe { p.read() };
            if kind == DEVICE_SPECIFIC {
                let tail = unsafe { p.add(4).cast::<u32>().read_unaligned() };
                at = at.checked_add(tail).filter(|&n| n <= limit)?;
            } else if matches!(
                kind,
                PORT | CM_RESOURCE_TYPE_MEMORY | CM_RESOURCE_TYPE_MEMORY_LARGE
            ) && !visit(p, kind)
            {
                return Some(at);
            }
        }
    }
    Some(at)
}

impl DeviceResources {
    pub(crate) fn empty() -> Self {
        Self {
            list: null_mut(),
            bytes: 0,
            path: UnicodeString::empty(),
            ranges: [Range::default(); 6],
        }
    }

    pub(crate) fn active(&self) -> bool {
        !self.path.buffer.is_null() || !self.list.is_null()
    }

    pub(crate) fn path(&self) -> &UnicodeString {
        &self.path
    }
    /// First translated full descriptor. This compatibility value can
    /// differ from DevicePropertyBusNumber and carries no slot information.
    /// # Safety
    /// PASSIVE_LEVEL during startup, while the copy is owned.
    #[cfg(test)]
    pub(crate) unsafe fn first_bus(&self) -> u32 {
        if self.list.is_null() || self.bytes < 4 + FULL_HEADER {
            return 0;
        }
        unsafe { self.list.add(8).cast::<u32>().read_unaligned() }
    }

    pub(crate) fn attributes(&self) -> (u8, u8) {
        let mut ports = 0;
        let mut shared = 0;
        for (i, r) in self.ranges.iter().enumerate() {
            ports |= u8::from(r.port) << i;
            shared |= u8::from(r.shared) << i;
        }
        (ports, shared)
    }

    /// Return only memory ranges to the MMIO consumers. An I/O port
    /// occupies its original slot and must never become a physical VA.
    pub(crate) fn memory(&self, index: usize) -> PciResourceBar {
        self.ranges
            .get(index)
            .filter(|r| !r.port)
            .map(|r| r.bar)
            .unwrap_or_default()
    }

    /// # Safety
    /// Exclusive startup at PASSIVE_LEVEL. The WDK must supply the full
    /// translated list, including every device-specific tail, and storage
    /// for MaximumLength bytes of the counted path.
    #[inline(never)]
    pub(crate) unsafe fn capture(
        &mut self,
        list: *const CmResourceList,
        path: &UnicodeString,
    ) -> Result<(), NtStatus> {
        if self.active() {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        self.bytes = 0;
        if !list.is_null() {
            let src = list.cast::<u8>();
            let size =
                unsafe { walk(src, u32::MAX, |_, _| true) }.ok_or(NtStatus::INVALID_PARAMETER)?;
            let dst = unsafe { ExAllocatePool2(POOL_FLAG_PAGED, size as usize, TAG) }.cast::<u8>();
            if dst.is_null() {
                return Err(NtStatus::INSUFFICIENT_RESOURCES);
            }
            self.list = dst;
            self.bytes = size;
            unsafe { copy_nonoverlapping(src, dst, size as usize) };
        }
        // 141936359 allocates MaximumLength, including any spare capacity.
        // The stock pool wrapper returns null without calling the OS on zero.
        let size = usize::from(path.maximum_length);
        if size != 0
            && (path.buffer.is_null() || path.length > path.maximum_length || path.length & 1 != 0)
        {
            unsafe { self.release() };
            return Err(NtStatus::INVALID_PARAMETER);
        }
        let dst = if size == 0 {
            null_mut()
        } else {
            unsafe { ExAllocatePool2(POOL_FLAG_PAGED, size, TAG) }.cast::<u8>()
        };
        if dst.is_null() {
            unsafe { self.release() };
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        unsafe { copy_nonoverlapping(path.buffer.cast::<u8>(), dst, size) };
        self.path = UnicodeString {
            length: path.length,
            maximum_length: path.maximum_length,
            buffer: dst.cast(),
        };
        Ok(())
    }

    /// # Safety
    /// PASSIVE_LEVEL after capture, while the paged list is owned.
    /// 141936750 stops decoding after the sixth relevant descriptor.
    #[inline(never)]
    pub(crate) unsafe fn decode(&mut self) -> Result<(), NtStatus> {
        for range in &mut self.ranges {
            *range = core::hint::black_box(Range::default());
        }
        if self.list.is_null() {
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        let mut i = 0;
        let mut decode = |p: *const u8, kind: u8| {
            let mut address = 0;
            let size = unsafe { RtlCmDecodeMemIoResource(p.cast(), &mut address) };
            let flags = unsafe { p.add(2).cast::<u16>().read_unaligned() };
            let shared = unsafe { p.add(1).read() } == SHARED;
            self.ranges[i] = Range {
                bar: PciResourceBar {
                    bar_index: i as u32,
                    flags: u32::from(flags),
                    physical_address: address,
                    size,
                },
                port: kind == PORT,
                shared,
            };
            i += 1;
            i < self.ranges.len()
        };
        unsafe { walk(self.list, self.bytes, &mut decode) }.ok_or(NtStatus::INVALID_PARAMETER)?;
        Ok(())
    }

    /// # Safety
    /// Sole owner at PASSIVE_LEVEL, after the last user. As at
    /// 141938158, free the list before the path and clear both pointers.
    /// The last list byte count is metadata, never an ownership test.
    pub(crate) unsafe fn release(&mut self) {
        if !self.list.is_null() {
            unsafe { ExFreePoolWithTag(self.list.cast(), TAG) };
            self.list = null_mut();
        }
        if !self.path.buffer.is_null() {
            unsafe { ExFreePoolWithTag(self.path.buffer.cast(), TAG) };
            self.path = UnicodeString::empty();
        }
        for range in &mut self.ranges {
            *range = core::hint::black_box(Range::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{fail_allocation, pool_balance};
    use std::vec::Vec;

    fn descriptor(bytes: &mut Vec<u8>, ty: u8, share: u8, flags: u16, start: u64, n: u32) {
        bytes.extend([ty, share]);
        bytes.extend(flags.to_le_bytes());
        bytes.extend(start.to_le_bytes());
        bytes.extend(n.to_le_bytes());
        bytes.extend([0; 4]);
    }

    #[test]
    fn six_ordinal_ranges_survive_long_groups_ports_and_variable_tails() {
        let mut list = Vec::new();
        for v in [2u32, 5, 11, 1, 34] {
            list.extend(v.to_le_bytes());
        }
        for _ in 0..32 {
            descriptor(&mut list, 2, 1, 0, 0, 0)
        }
        descriptor(&mut list, 3, 3, 0, 0x1234_0000, 0x1000);
        descriptor(&mut list, 5, 1, 0, 5, 0);
        list.extend([1, 2, 3, 4, 5]);
        for v in [5u32, 12, 1, 6] {
            list.extend(v.to_le_bytes());
        }
        descriptor(&mut list, 1, 1, 1, 0x3000, 0x80);
        descriptor(&mut list, 7, 3, 0x200, 0x2000_0000, 0x100);
        descriptor(&mut list, 7, 1, 0x400, 0x1_0000_0000, 0x200);
        descriptor(&mut list, 7, 1, 0x800, 0x2_0000_0000, 8);
        descriptor(&mut list, 3, 1, 0, 0xa_0000_0000, 0x4000);
        descriptor(&mut list, 3, 3, 0, 0xdead_0000, 0x1000);
        let mut name = [65u16, 66, 0, 0x1234];
        let path = UnicodeString {
            length: 4,
            maximum_length: 8,
            buffer: name.as_mut_ptr(),
        };
        let mut r = DeviceResources::empty();
        unsafe { r.capture(list.as_ptr().cast(), &path) }.unwrap();
        assert_eq!(r.bytes as usize, list.len());
        assert_eq!(pool_balance(), 2);
        list.fill(0);
        name.fill(0);
        assert_eq!(
            unsafe { core::slice::from_raw_parts(r.path().buffer, 4) },
            [65, 66, 0, 0x1234]
        );
        assert_eq!(unsafe { r.first_bus() }, 11);
        unsafe { r.decode() }.unwrap();
        assert_eq!(r.attributes(), (0b10, 0b101));
        assert_eq!(r.memory(0).physical_address, 0x1234_0000);
        assert_eq!(r.ranges[1].bar.physical_address, 0x3000);
        assert_eq!(r.memory(1), PciResourceBar::default());
        assert_eq!(r.memory(2).size, 0x10000);
        assert_eq!(r.memory(3).size, 0x2000000);
        assert_eq!(r.memory(4).size, 0x8_0000_0000);
        assert_eq!(r.memory(5).physical_address, 0xa_0000_0000);
        assert_eq!(r.memory(6), PciResourceBar::default());
        unsafe {
            r.release();
            r.release()
        };
        assert!(!r.active());
        assert_eq!(pool_balance(), 0);
        assert_eq!(r.memory(0), PciResourceBar::default());
    }

    #[test]
    fn capture_retains_no_partial_buffer_on_error() {
        let mut r = DeviceResources::empty();
        let raw = [0u32];
        let list = raw.as_ptr().cast();
        let mut c = 0u16;
        let mut path = UnicodeString {
            length: 0,
            maximum_length: 2,
            buffer: &mut c,
        };
        for failure in [1, 2] {
            fail_allocation(failure);
            assert_eq!(
                unsafe { r.capture(list, &path) },
                Err(NtStatus::INSUFFICIENT_RESOURCES)
            );
            assert!(!r.active());
            assert_eq!(r.bytes, if failure == 1 { 0 } else { 4 });
            assert_eq!(pool_balance(), 0);
        }
        assert_eq!(
            unsafe { r.capture(list, &UnicodeString::empty()) },
            Err(NtStatus::INSUFFICIENT_RESOURCES)
        );
        path.length = 4;
        assert_eq!(
            unsafe { r.capture(list, &path) },
            Err(NtStatus::INVALID_PARAMETER)
        );
        assert_eq!(pool_balance(), 0);
        path.length = 0;
        unsafe { r.capture(list, &path) }.unwrap();
        assert_eq!(unsafe { r.first_bus() }, 0);
        assert_eq!(
            unsafe { r.capture(list, &path) },
            Err(NtStatus::INVALID_PARAMETER)
        );
        assert_eq!(pool_balance(), 2);
        unsafe { r.release() };
        unsafe { r.capture(core::ptr::null(), &path) }.unwrap();
        assert_eq!(unsafe { r.decode() }, Err(NtStatus::INSUFFICIENT_RESOURCES));
        unsafe { r.release() };
        assert_eq!(pool_balance(), 0);
    }

    #[test]
    fn checked_list_walk_rejects_wraparound_and_short_owned_data() {
        let mut list = [1u32, 5, 0, 1, 1, 5, u32::MAX, 0, 0, 0];
        for n in [0, 3, 4, 19, 20, 39, 40, u32::MAX] {
            assert_eq!(unsafe { walk(list.as_ptr().cast(), n, |_, _| true) }, None);
        }
        list[6] = 0;
        assert_eq!(
            unsafe { walk(list.as_ptr().cast(), 40, |_, _| true) },
            Some(40)
        );
    }

    #[test]
    fn secondary_map_failure_keeps_first_mapping_for_common_unwind() {
        let first = PciResourceBar {
            physical_address: 0x100000,
            size: 0x800,
            ..Default::default()
        };
        let second = PciResourceBar {
            physical_address: 0x500000,
            size: 0x2000,
            ..Default::default()
        };
        for (fail, limit, n) in [
            (0, 0, 0),
            (0, 0x800, 0x800),
            (0, 0x4000, 0x2000),
            (1, 0x800, 0),
            (2, 0x800, 0),
        ] {
            let mut bar = crate::pci::MappedBar0::unmapped();
            fail_allocation(fail);
            assert_eq!(unsafe { bar.map_ranges(first, second, limit) }, fail == 0);
            assert_eq!(bar.secondary_size, n);
            assert_eq!(bar.size, if fail == 1 { 0 } else { 0x800 });
            assert_eq!(pool_balance(), isize::from(fail != 1) + isize::from(n != 0));
            unsafe {
                bar.unmap();
                bar.unmap()
            };
            assert_eq!(pool_balance(), 0);
        }
    }
}
