//! Windows RM pool buffers. Nonpaged descriptor 140103740 is used at
//! IRQL <= DISPATCH_LEVEL. The paged descriptor 140103750 is used by
//! registry tables at PASSIVE_LEVEL.
use crate::nt::{
    ExAllocatePool2, ExFreePoolWithTag, KeGetCurrentIrql, POOL_FLAG_NON_PAGED, POOL_FLAG_PAGED,
};
use nv_win_abi::NvStatus;
use nv_win_core::rmapi::RmServer;

const TABLE_TAG: u32 = u32::from_le_bytes(*b"NVRM");

pub struct Buffer {
    base: *mut u8,
    len: usize,
}
impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        // ExAllocatePool2 initializes the complete allocation.
        unsafe { core::slice::from_raw_parts(self.base, self.len) }
    }
}
impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.base, self.len) }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { ExFreePoolWithTag(self.base.cast(), TABLE_TAG) };
    }
}

impl Buffer {
    fn allocate(bytes: usize, flags: u64) -> Option<Self> {
        if bytes == 0 || bytes > isize::MAX as usize {
            return None;
        }
        let base = unsafe { ExAllocatePool2(flags, bytes, TABLE_TAG) }.cast::<u8>();
        if base.is_null() {
            None
        } else {
            Some(Self { base, len: bytes })
        }
    }

    pub(super) fn nonpaged(bytes: usize) -> Option<Self> {
        if unsafe { KeGetCurrentIrql() } > 2 {
            return None;
        }
        Self::allocate(bytes, POOL_FLAG_NON_PAGED)
    }

    pub(super) fn paged(bytes: usize) -> Option<Self> {
        if unsafe { KeGetCurrentIrql() } > 1 {
            return None;
        }
        Self::allocate(bytes, POOL_FLAG_PAGED)
    }
}

fn control_storage(bytes: usize, visit: &mut dyn FnMut(&mut [u8]) -> NvStatus) -> NvStatus {
    let Some(mut storage) = Buffer::nonpaged(bytes) else {
        return NvStatus(0x51);
    };
    visit(storage.as_mut())
}

pub(crate) fn initialize(server: &mut RmServer) {
    server.init_zeroed();
    server.host_bridge = crate::pci::bus::inventory::bridge();
    server.set_control_storage(control_storage);
    server.set_time_source(system_time_unix_ns);
    server.set_elapsed_source(interrupt_time_ns);
}

/// Time since boot in nanoseconds, for `GPU_UPTIME`. It does not move when the system
/// clock is set. Any IRQL.
fn interrupt_time_ns() -> u64 {
    shared_interrupt_time().saturating_mul(100)
}

/// `KUSER_SHARED_DATA.InterruptTime` (`KSYSTEM_TIME` at +0x08), read as
/// `KeQueryInterruptTime` does.
#[cfg(not(test))]
fn shared_interrupt_time() -> u64 {
    const INTERRUPT_TIME: *const u32 = 0xFFFF_F780_0000_0008usize as *const u32;
    loop {
        // SAFETY: the page is always mapped and readable in kernel mode.
        let (high1, low, high2) = unsafe {
            (
                core::ptr::read_volatile(INTERRUPT_TIME.add(1)),
                core::ptr::read_volatile(INTERRUPT_TIME),
                core::ptr::read_volatile(INTERRUPT_TIME.add(2)),
            )
        };
        if high1 == high2 {
            return (u64::from(high1) << 32) | u64::from(low);
        }
        core::hint::spin_loop();
    }
}

/// Host tests have no shared system page.
#[cfg(test)]
fn shared_interrupt_time() -> u64 {
    0
}

/// System time as nanoseconds since 1970, for `TIMER_GET_TIME` (stock answers it in host
/// RM in this time base). Any IRQL: reads the shared system page, no call.
fn system_time_unix_ns() -> u64 {
    nv_win_core::rmapi::stock_local::unix_ns_from_system_time(shared_system_time())
}

/// `KUSER_SHARED_DATA.SystemTime` (`KSYSTEM_TIME` at +0x14 of the page mapped at
/// `0xFFFFF780_00000000` in every x64 kernel address space). The two high words are
/// compared so a read across an update is retried, as `KeQuerySystemTime` does.
#[cfg(not(test))]
fn shared_system_time() -> u64 {
    const SYSTEM_TIME: *const u32 = 0xFFFF_F780_0000_0014usize as *const u32;
    loop {
        // SAFETY: the page is always mapped and readable in kernel mode.
        let (high1, low, high2) = unsafe {
            (
                core::ptr::read_volatile(SYSTEM_TIME.add(1)),
                core::ptr::read_volatile(SYSTEM_TIME),
                core::ptr::read_volatile(SYSTEM_TIME.add(2)),
            )
        };
        if high1 == high2 {
            return (u64::from(high1) << 32) | u64::from(low);
        }
        core::hint::spin_loop();
    }
}

/// Host tests have no shared system page: 2026-12-25 00:00:00 UTC.
#[cfg(test)]
fn shared_system_time() -> u64 {
    116_444_736_000_000_000 + 1_798_156_800 * 10_000_000
}

/// 1400F5E1B and 141757420. Keep the device group alive independently
/// of the physical object, including the interval before BAR probing.
#[derive(Default)]
pub(crate) struct DeviceGroup {
    slot: u32,
    storage: Option<Buffer>,
}

impl DeviceGroup {
    // One physical GPU per WDDM adapter. A new owner has no other object
    // in the physical instance table. Construction precedes publication.
    pub(crate) fn begin(&mut self, server: &mut RmServer) -> Result<u32, NvStatus> {
        if self.storage.is_some() {
            return Err(NvStatus::STATE_IN_USE);
        }
        let mut physical = 0;
        let occupied = if server.device_groups().instance() < 32 {
            1u32 << server.device_groups().instance()
        } else {
            0
        };
        let status =
            nv_win_core::rmapi::groups::DeviceGroups::select_instance(occupied, &mut physical);
        if status != NvStatus::OK {
            return Err(status);
        }
        let status = server.device_groups_mut().create_singleton(
            physical,
            &mut self.slot,
            |_, membership| {
                let mut group = Buffer::nonpaged(0xe0).ok_or(NvStatus(0x51))?;
                // 140184104. No external object addresses or vtables in the Rust owner.
                group.as_mut()[0x50..0x54].copy_from_slice(&membership.to_le_bytes());
                self.storage = Some(group);
                Ok(())
            },
        );
        if status != NvStatus::OK {
            return Err(status);
        }
        let group = self
            .storage
            .as_ref()
            .ok_or(NvStatus::OBJECT_NOT_FOUND)?
            .as_ref();
        let mask = u32::from_le_bytes([group[0x50], group[0x51], group[0x52], group[0x53]]);
        if server.device_groups().mask(self.slot) != Some(mask) {
            self.end(server);
            return Err(NvStatus(0x25));
        }
        Ok(mask.trailing_zeros())
    }

    pub(crate) fn end(&mut self, server: &mut RmServer) {
        if let Some(storage) = self.storage.take() {
            let _ = server.device_groups_mut().release_singleton(self.slot);
            drop(storage);
        }
    }
}
