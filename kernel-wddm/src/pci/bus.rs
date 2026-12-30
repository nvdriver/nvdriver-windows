//! PCI startup. 621.01 keeps one BUS_INTERFACE_STANDARD from AddDevice
//! until removal and uses a separate short-lived interface for each
//! ordinary StartDevice snapshot. All entry points require PASSIVE_LEVEL.
use crate::nt::{
    DeviceObject, ExAllocatePool2, ExFreePoolWithTag, IoBuildSynchronousFsdRequest,
    IoGetAttachedDeviceReference, IoGetDeviceProperty, IoStackLocationQueryInterface,
    IoStatusBlock, IofCallDriver, KEvent, KeInitializeEvent, KeWaitForSingleObject, NtStatusRaw,
    ObfDereferenceObject, Pvoid, IRP_MJ_PNP, IRP_MN_QUERY_INTERFACE, POOL_FLAG_NON_PAGED,
    STATUS_NOT_SUPPORTED_RAW, STATUS_PENDING,
};
use core::{
    mem::{offset_of, size_of},
    ptr::{from_mut, null, null_mut, NonNull},
};
use nv_win_abi::NtStatus;

pub(crate) mod inventory;

const TAG: u32 = u32::from_le_bytes(*b"NvLH");
const BUS_NUMBER: u32 = 14;
const ADDRESS: u32 = 16;

// WDK wdmguid.h GUID_BUS_INTERFACE_STANDARD, also at 140E9DEE8.
#[repr(align(4))]
struct Guid([u8; 16]);
static STANDARD: Guid = Guid([
    0x80, 0x82, 0x6b, 0x49, 0x25, 0x6f, 0xd0, 0x11, 0xbe, 0xaf, 0x08, 0x00, 0x2b, 0xe2, 0x09, 0x2f,
]);

type Data = unsafe extern "system" fn(Pvoid, u32, Pvoid, u32, u32) -> u32;
type Ref = unsafe extern "system" fn(Pvoid);

// WDK 28000 wdm.h GET_SET_DEVICE_DATA and BUS_INTERFACE_STANDARD.
// Keep the two unused translation callbacks opaque.
#[repr(C)]
struct Interface {
    size: u16,
    version: u16,
    context: Pvoid,
    reference: Option<Ref>,
    dereference: Option<Ref>,
    translate: Pvoid,
    get_dma: Pvoid,
    set: Option<Data>,
    get: Option<Data>,
}
const _: () = {
    assert!(size_of::<Interface>() == 64);
    assert!(offset_of!(Interface, context) == 8);
    assert!(offset_of!(Interface, dereference) == 0x18);
    assert!(offset_of!(Interface, set) == 0x30);
    assert!(offset_of!(Interface, get) == 0x38);
    assert!(size_of::<IoStatusBlock>() == 16);
    assert!(size_of::<KEvent>() == 24);
};

/// One acquired interface. Drop it only after the last bus consumer
/// stops. The aliases at +4950 and +4828 share a single reference.
pub(crate) struct Bus(NonNull<Interface>);

impl Drop for Bus {
    fn drop(&mut self) {
        // 141937590. QueryInterface supplies the initial reference.
        let i = unsafe { self.0.as_ref() };
        if let Some(release) = i.dereference {
            unsafe { release(i.context) };
        }
        unsafe { ExFreePoolWithTag(self.0.as_ptr().cast(), TAG) };
    }
}

impl Bus {
    /// 1419375D0. Build a synchronous PnP request on the attached stack.
    /// The I/O manager owns the IRP after dispatch, including completion
    /// before IofCallDriver returns. Only inspect our own IOSB afterward.
    #[inline(never)]
    unsafe fn query(pdo: *mut DeviceObject) -> Option<Self> {
        if pdo.is_null() {
            return None;
        }
        let ptr = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, size_of::<Interface>(), TAG) }
            .cast::<Interface>();
        // Zeroed ExAllocatePool2 supplies an empty descriptor on failure.
        let iface = Self(NonNull::new(ptr)?);
        let mut status = IoStatusBlock::default();
        let mut event = KEvent::zeroed();
        unsafe { KeInitializeEvent(&mut event, 1, 0) };
        let top = unsafe { IoGetAttachedDeviceReference(pdo) };
        if top.is_null() {
            return None;
        }
        let irp = unsafe {
            IoBuildSynchronousFsdRequest(
                u32::from(IRP_MJ_PNP),
                top,
                null_mut(),
                0,
                null(),
                &mut event,
                &mut status,
            )
        };
        if irp.is_null() {
            drop(iface);
            unsafe { ObfDereferenceObject(top.cast()) };
            return None;
        }
        // SAFETY: IoBuildSynchronousFsdRequest allocated the next
        // stack slot. All out-parameters outlive synchronous completion.
        let sent = unsafe {
            (*irp).io_status.status = STATUS_NOT_SUPPORTED_RAW;
            let next = (*irp)
                .current_stack_location
                .cast::<IoStackLocationQueryInterface>()
                .sub(1);
            (*next).major_function = IRP_MJ_PNP;
            (*next).minor_function = IRP_MN_QUERY_INTERFACE;
            (*next).interface_type = &STANDARD.0;
            (*next).size = size_of::<Interface>() as u16;
            (*next).version = 1;
            (*next).interface = ptr.cast();
            (*next).interface_specific_data = null_mut();
            IofCallDriver(top, irp)
        };
        if sent == STATUS_PENDING {
            unsafe { KeWaitForSingleObject(from_mut(&mut event).cast(), 0, 0, 0, null()) };
        }
        if sent < 0 || status.status < 0 {
            // 14193773D still returns the allocation. A failed WDK
            // query cannot grant ownership of any returned callbacks.
            unsafe { ptr.write_bytes(0, 1) };
        }
        unsafe { ObfDereferenceObject(top.cast()) };
        Some(iface)
    }

    /// # Safety
    /// AddDevice owns the live PDO at PASSIVE_LEVEL.
    pub(crate) unsafe fn attach(pdo: *mut DeviceObject) -> Result<Self, NtStatus> {
        let bus = unsafe { Self::query(pdo) }.ok_or(NtStatus::INSUFFICIENT_RESOURCES)?;
        let i = unsafe { bus.0.as_ref() };
        if i.set.is_none() || i.get.is_none() {
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        Ok(bus)
    }

    /// 1400FD0A0 uses a byte request for the capability list head.
    pub(crate) fn capabilities(&self) -> Option<u8> {
        let mut head = [0u8; 1];
        self.read(0x34, &mut head).then_some(head[0])
    }

    /// Matched PDO at PASSIVE_LEVEL (1400FCE30 / 1400FD2B0). The
    /// classification probe tests the bus callback's nonzero result.
    /// Full header acquisition below still requires an exact transfer.
    pub(crate) fn config_word(&self, offset: u32) -> Option<u32> {
        let i = unsafe { self.0.as_ref() };
        let get = i.get?;
        let mut word = 0u32;
        let count = unsafe { get(i.context, 0, from_mut(&mut word).cast(), offset, 4) };
        (count != 0).then_some(word)
    }

    fn read(&self, offset: u32, buf: &mut [u8]) -> bool {
        let i = unsafe { self.0.as_ref() };
        let Some(get) = i.get else { return false };
        let length = buf.len() as u32;
        // Space zero is PCI configuration. Writes to the standard
        // header, including PCI Command, are reserved to Windows.
        let got = unsafe { get(i.context, 0, buf.as_mut_ptr().cast(), offset, length) };
        got == length
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Snapshot {
    pub(crate) bus: u32,
    pub(crate) slot: u32,
    pub(crate) config: [u8; 256],
    field_4560: u32,
}

impl Snapshot {
    /// 1400F5EA6. Windows orders device and function differently from
    /// conventional devfn packing. Preserve the domain in the high half.
    pub(crate) fn location(&self) -> u64 {
        (u64::from(self.bus >> 8) << 32)
            | (u64::from(self.bus & 255) << 8)
            | u64::from(self.slot & 255)
    }

    /// 141936B20. The retained bus interface is independent of this read.
    /// # Safety
    /// Valid PDO during a serialized StartDevice at PASSIVE_LEVEL.
    #[inline(never)]
    pub(crate) unsafe fn capture(&mut self, pdo: *mut DeviceObject) -> NtStatusRaw {
        self.field_4560 = 1;
        self.bus = 0;
        self.slot = 0;
        nv_win_core::le::idx::zero(&mut self.config);
        if pdo.is_null() {
            return NtStatus::INVALID_PARAMETER.raw();
        }
        let mut used = 0;
        let mut addr = 0u32;
        let first = unsafe {
            IoGetDeviceProperty(
                pdo,
                BUS_NUMBER,
                4,
                from_mut(&mut self.bus).cast(),
                &mut used,
            )
        };
        if first < 0 {
            return first;
        }
        let second =
            unsafe { IoGetDeviceProperty(pdo, ADDRESS, 4, from_mut(&mut addr).cast(), &mut used) };
        if second < 0 {
            return second;
        }
        self.slot = ((addr >> 16) & 31) | ((addr & 7) << 5);
        let Some(temp) = (unsafe { Bus::query(pdo) }) else {
            return NtStatus::UNSUCCESSFUL.raw();
        };
        if !temp.read(0, &mut self.config) {
            return NtStatus::INSUFFICIENT_RESOURCES.raw();
        }
        second
    }
}

#[cfg(test)]
pub(crate) mod tests;
