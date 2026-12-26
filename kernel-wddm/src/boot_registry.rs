//! Registry ownership at DriverEntry and during GSP_INIT.
//! All queries, borrowed paths, handles and paged tables are restricted
//! to the synchronous PASSIVE_LEVEL startup operation.
use super::driver_settings::{self, open_name, KEY_READ};
use super::rm_pool::Buffer;
use crate::nt::{
    DeviceObject, DriverObject, ExAllocatePool2, ExFreePoolWithTag, Handle,
    IoOpenDeviceRegistryKey, IoOpenDriverRegistryKey, KeGetCurrentIrql, Pvoid, UnicodeString,
    ZwClose, ZwEnumerateValueKey, ZwQueryKey, ZwQueryValueKey, POOL_FLAG_NON_PAGED,
};
use core::{
    mem::size_of,
    ptr::{copy_nonoverlapping, from_mut, null_mut},
    sync::atomic::{AtomicPtr, AtomicU32, Ordering},
};
use nv_win_abi::{NtStatus, NvStatus};
use nv_win_core::gpu::gsp_boot::registry::{Query, Registry, Root, Sources, Storage};

const PATH_TAG: u32 = u32::from_le_bytes(*b"NvLH");

const KEY_QUERY_VALUE: u32 = 1;

struct Loaded {
    driver: AtomicPtr<DriverObject>,
    path: AtomicPtr<u16>,
    lengths: AtomicU32,
}

static LOADED: Loaded = Loaded::empty();

impl Loaded {
    const fn empty() -> Self {
        Self {
            driver: AtomicPtr::new(null_mut()),
            path: AtomicPtr::new(null_mut()),
            lengths: AtomicU32::new(0),
        }
    }

    // 1461E57C8. DriverEntry is the sole writer until registration.
    unsafe fn save(&self, driver: *mut DriverObject, path: &UnicodeString) -> Result<(), NtStatus> {
        let bytes = usize::from(path.maximum_length);
        if bytes == 0 {
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        if driver.is_null()
            || path.buffer.is_null()
            || path.length > path.maximum_length
            || path.length & 1 != 0
        {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        let ptr = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, bytes, PATH_TAG) }.cast::<u16>();
        if ptr.is_null() {
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        unsafe { copy_nonoverlapping(path.buffer.cast::<u8>(), ptr.cast::<u8>(), bytes) };
        self.lengths.store(
            u32::from(path.length) | (u32::from(path.maximum_length) << 16),
            Ordering::Relaxed,
        );
        self.path.store(ptr, Ordering::Relaxed);
        self.driver.store(driver, Ordering::Release);
        Ok(())
    }

    // Registration failure and unload exclude active startup users.
    unsafe fn clear(&self) {
        self.driver.store(null_mut(), Ordering::Release);
        let old = self.path.swap(null_mut(), Ordering::AcqRel);
        self.lengths.store(0, Ordering::Relaxed);
        if !old.is_null() {
            unsafe { ExFreePoolWithTag(old.cast(), PATH_TAG) };
        }
    }

    unsafe fn bind<'a>(
        &'a self,
        pdo: *mut DeviceObject,
        adapter: &'a UnicodeString,
        modern: bool,
    ) -> Result<Provider<'a>, NvStatus> {
        if unsafe { KeGetCurrentIrql() } != 0 {
            return Err(NvStatus::INVALID_LOCK_STATE);
        }
        let driver = self.driver.load(Ordering::Acquire);
        let lengths = self.lengths.load(Ordering::Relaxed);
        let service = UnicodeString {
            length: lengths as u16,
            maximum_length: (lengths >> 16) as u16,
            buffer: self.path.load(Ordering::Relaxed),
        };
        Ok(Provider {
            driver,
            pdo,
            adapter,
            service,
            modern,
        })
    }
}

/// DriverEntry only. Valid for the entire driver lifetime, with no extra
/// reference to the driver object. The incoming path can expire on return.
pub(super) unsafe fn publish(
    driver: *mut DriverObject,
    path: &UnicodeString,
) -> Result<(), NtStatus> {
    unsafe { LOADED.save(driver, path) }
}

/// 1461E4D7F and 14197DBF3. Only after all registration or DDI users stop.
pub(super) unsafe fn unpublish() {
    unsafe { LOADED.clear() }
}

pub struct Provider<'a> {
    driver: *mut DriverObject,
    pdo: *mut DeviceObject,
    adapter: &'a UnicodeString,
    service: UnicodeString,
    modern: bool,
}

pub struct Key(Handle);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { ZwClose(self.0) };
    }
}

fn target(buf: Option<&mut [u8]>) -> (Pvoid, u32) {
    buf.map_or((null_mut(), 0), |b| (b.as_mut_ptr().cast(), b.len() as u32))
}

fn named(path: &UnicodeString, parent: Handle) -> Option<Key> {
    let mut h = null_mut();
    let status = unsafe { open_name(path, parent, KEY_QUERY_VALUE, &mut h)? };
    if status < 0 || h.is_null() {
        None
    } else {
        Some(Key(h))
    }
}

impl Registry for Provider<'_> {
    type Key = Key;
    type Buffer = Buffer;
    fn sources(&self) -> Sources {
        Sources {
            modern: self.modern,
            device: !self.pdo.is_null(),
            adapter_path: !self.adapter.buffer.is_null(),
            service_path: !self.service.buffer.is_null(),
        }
    }
    fn open(&mut self, root: Root) -> Option<Key> {
        let mut h = null_mut();
        // 1400F4B40. Only modern roots request KEY_READ.
        let status = match root {
            Root::AdapterPath => return named(self.adapter, null_mut()),
            Root::ServicePath => return named(&self.service, null_mut()),
            Root::Device if !self.pdo.is_null() => unsafe {
                IoOpenDeviceRegistryKey(self.pdo, 2, KEY_READ, &mut h)
            },
            Root::Persistent | Root::Parameters if !self.driver.is_null() => unsafe {
                IoOpenDriverRegistryKey(
                    self.driver,
                    u32::from(root == Root::Persistent),
                    KEY_READ,
                    0,
                    &mut h,
                )
            },
            _ => return None,
        };
        if status < 0 || h.is_null() {
            None
        } else {
            Some(Key(h))
        }
    }
    fn allocate(&mut self, kind: Storage, size: u32) -> Option<Buffer> {
        match kind {
            Storage::Query => Buffer::nonpaged(size as usize),
            Storage::Table => Buffer::paged(size as usize),
        }
    }
    fn metadata(&mut self, k: &Key, output: Option<&mut [u8]>) -> Query {
        let (ptr, size) = target(output);
        let mut length = 0;
        let status = unsafe { ZwQueryKey(k.0, 2, ptr, size, &mut length) };
        Query { status, length }
    }
    fn value(&mut self, k: &Key, index: u32, output: Option<&mut [u8]>) -> Query {
        let (ptr, size) = target(output);
        let mut length = 0;
        let status = unsafe { ZwEnumerateValueKey(k.0, index, 1, ptr, size, &mut length) };
        Query { status, length }
    }
}

fn counted(s: &mut [u16]) -> UnicodeString {
    let maximum_length = core::mem::size_of_val(s) as u16;
    UnicodeString {
        length: maximum_length - 2,
        maximum_length,
        buffer: s.as_mut_ptr(),
    }
}

// Descriptors include space for a trailing NUL not counted in Length.
const fn wide<const N: usize>(s: &[u8]) -> [u16; N] {
    assert!(N == s.len() + 1);
    let mut buf = [0; N];
    let mut i = 0;
    while i < s.len() {
        buf[i] = s[i] as u16;
        i += 1;
    }
    buf
}

impl<'a> Provider<'a> {
    /// # Safety
    /// StartDevice owns the live PDO, captured adapter path and published
    /// driver state. Finish all operations and drop all returned keys and
    /// buffers at PASSIVE_LEVEL before leaving startup or clearing state.
    pub unsafe fn for_device(
        pdo: *mut DeviceObject,
        adapter: &'a UnicodeString,
    ) -> Result<Self, NvStatus> {
        unsafe {
            LOADED.bind(
                pdo,
                adapter,
                driver_settings::modern(driver_settings::platform().os),
            )
        }
    }

    // 1400F4E8E closes the parent before the query, including failed opens.
    fn relative(&mut self, root: Root) -> Option<Key> {
        let parent = self.open(root)?;
        let mut subkey = wide::<14>(br"Global\GridSW");
        named(&counted(&mut subkey), parent.0)
    }

    fn legacy(&mut self) -> Option<Key> {
        // The legacy 0060h lookup has an absolute base embedded in
        // 1400FB360, distinct from the service passed into DriverEntry.
        const PATH: &[u8] =
            br"\REGISTRY\MACHINE\SYSTEM\CurrentControlSet\Services\nvlddmkm\Global\GridSW";
        let mut path = self.allocate(Storage::Query, ((PATH.len() + 1) * 2) as u32)?;
        for (unit, &ch) in path.as_mut().as_chunks_mut::<2>().0.iter_mut().zip(PATH) {
            unit[0] = ch;
        }
        let name = UnicodeString {
            buffer: path.as_mut().as_mut_ptr().cast(),
            length: (PATH.len() * 2) as u16,
            maximum_length: path.as_ref().len() as u16,
        };
        named(&name, null_mut())
    }

    /// Value of request record 0060h. The legacy query is independent
    /// of the registry table. Modern failure retries the parameters root.
    pub fn grid_package(&mut self) -> u32 {
        if !self.modern {
            return self.legacy().and_then(read_package).unwrap_or(0);
        }
        self.relative(Root::Persistent)
            .and_then(read_package)
            .or_else(|| self.relative(Root::Parameters).and_then(read_package))
            .unwrap_or(0)
    }
}

#[inline(never)]
fn read_package(key: Key) -> Option<u32> {
    // 1400F4EE0 and 1400F50C3 use a 16-byte partial value. Only negative
    // statuses and wrong types enable fallback. Keep any unwritten bytes
    // initialized even for a malformed short DWORD.
    let mut name = wide::<10>(b"GridSwPkg");
    let mut info = [0u32; 4];
    let mut n = 0;
    let status = unsafe {
        ZwQueryValueKey(
            key.0,
            &counted(&mut name),
            2,
            from_mut(&mut info).cast(),
            size_of::<[u32; 4]>() as u32,
            &mut n,
        )
    };
    if status < 0 {
        return None;
    }
    if status != 0 {
        return Some(0);
    }
    matches!(info[1], 4 | 5).then_some(info[3])
}

#[cfg(test)]
#[path = "boot_registry_tests.rs"]
pub(super) mod tests;
