//! GB203 R620 NV00DE. One unnamed pagefile section per reader, never a
//! user mapping of the firmware DMA allocation. All MM calls and accesses
//! to the pageable system view run at PASSIVE_LEVEL outside both spinlocks.
use super::{GspLockGuard, WddmAdapterContext};
use crate::nt::{self, Handle, Pvoid};
use crate::sync::{DispatchMutex, SpinLock};
use core::cell::UnsafeCell;
use core::ptr::{null_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};
use nv_win_abi::wddm::{
    esc_id, RmMapMemory, RmUnmapMemory, NVL_ESC_CLIENT_SIGNATURE, NVL_ESC_HEADER_BYTES,
    NVL_ESC_STATUS_SUCCESS,
};
use nv_win_abi::{NvStatus, Wire};
use nv_win_core::le::idx;
use nv_win_core::rmapi::{rusd, status, RmServer};

const CURRENT: Handle = usize::MAX as Handle;
const PAGE: usize = rusd::SHADOW_GSP_OFFSET;
const _: () = assert!(PAGE == 4096 && rusd::SHARED_DATA_BYTES_620 <= PAGE);

struct Section(Handle);

impl Drop for Section {
    fn drop(&mut self) {
        unsafe { nt::ZwClose(self.0) };
    }
}

impl Section {
    fn create() -> Option<Self> {
        let attrs = nt::ObjectAttributes {
            length: size_of::<nt::ObjectAttributes>() as u32,
            root_directory: null_mut(),
            object_name: null_mut(),
            attributes: nt::OBJ_KERNEL_HANDLE,
            security_descriptor: null_mut(),
            security_quality_of_service: null_mut(),
        };
        let mut section = null_mut();
        // SECTION_MAP_WRITE | SECTION_MAP_READ, SEC_COMMIT, no file or name.
        let st = unsafe {
            nt::ZwCreateSection(
                &mut section,
                6,
                &attrs,
                &(PAGE as i64),
                nt::PAGE_READWRITE,
                0x0800_0000,
                null_mut(),
            )
        };
        if st < 0 {
            None
        } else {
            Some(Self(section))
        }
    }

    fn system_view(&self) -> Option<Pvoid> {
        let mut object = null_mut();
        // Only the private handle returned by ZwCreateSection can reach this call.
        if unsafe {
            nt::ObReferenceObjectByHandle(self.0, 0, null_mut(), 0, &mut object, null_mut())
        } < 0
        {
            return None;
        }
        let mut base = null_mut();
        let mut size = PAGE;
        let st = unsafe { nt::MmMapViewInSystemSpace(object, &mut base, &mut size) };
        unsafe { nt::ObfDereferenceObject(object) };
        if st < 0 {
            return None;
        }
        if size != PAGE || base.addr() & (PAGE - 1) != 0 || base.is_null() {
            unsafe { nt::MmUnmapViewInSystemSpace(base) };
            return None;
        }
        Some(base)
    }

    fn user_view(&self) -> Option<Pvoid> {
        let mut base = null_mut();
        let mut size = PAGE;
        // ViewUnmap, PAGE_READONLY. No caller-supplied address or protection.
        let st = unsafe {
            nt::ZwMapViewOfSection(
                self.0,
                CURRENT,
                &mut base,
                0,
                0,
                null_mut(),
                &mut size,
                2,
                0,
                2,
            )
        };
        if st < 0 {
            return None;
        }
        if size != PAGE || base.is_null() || base.addr() & (PAGE - 1) != 0 {
            unsafe { nt::ZwUnmapViewOfSection(CURRENT, base) };
            return None;
        }
        Some(base)
    }
}

struct CopyPage {
    source: *const u8,
    destination: Pvoid,
}

impl rusd::ShadowIo for CopyPage {
    fn load(&self, off: usize) -> u64 {
        let (p, at) = if off >= PAGE {
            (self.source, off - PAGE)
        } else {
            (self.destination.cast_const().cast(), off)
        };
        if at & 7 != 0 || at > rusd::SHARED_DATA_BYTES_620 - 8 {
            return 0;
        }
        // SAFETY: both mappings cover one page. No Rust borrow of live DMA.
        unsafe { read_volatile(p.add(at).cast()) }
    }

    fn store(&mut self, off: usize, value: u64) {
        if off & 7 == 0 && off <= rusd::SHARED_DATA_BYTES_620 - 8 {
            unsafe { write_volatile(self.destination.byte_add(off).cast(), value) };
        }
    }
}

// Zero-valid in the nonpaged adapter. The user address is never dereferenced.
struct View {
    system: Pvoid,
    user: Pvoid,
}

impl View {
    fn retire(&mut self) {
        if !self.system.is_null() {
            // The process may already be gone. Windows owns any remaining
            // user view; invalidate it before retiring our last reference.
            for i in 0..rusd::SHARED_DATA_BYTES_620 / 8 {
                unsafe { write_volatile(self.system.cast::<u64>().add(i), 0) };
            }
            unsafe { nt::MmUnmapViewInSystemSpace(self.system) };
            self.system = null_mut();
            self.user = null_mut();
        }
    }

    fn create(&mut self, source: *const u8) -> Option<Pvoid> {
        let section = Section::create()?;
        self.system = section.system_view()?;
        rusd::refresh_wddm_view(&mut CopyPage {
            source,
            destination: self.system,
        });
        self.user = section.user_view()?;
        Some(self.user)
    }
}

pub(super) struct Views {
    mutex: DispatchMutex,
    end: AtomicUsize,
    slots: UnsafeCell<[View; rusd::VIEW_SLOTS]>,
}

impl Views {
    pub(super) unsafe fn init(&self) {
        unsafe { self.mutex.init() };
    }
}

// Lock order: view mutex, then a short state or GSP acquisition, never both.
// The worker and the request each pin the start generation until return.
unsafe fn state<T>(ctx: *mut WddmAdapterContext, f: impl FnOnce(&mut RmServer) -> T) -> T {
    let _guard = unsafe { (*ctx).state_lock.lock_raise_to_dpc() };
    f(unsafe { &mut (*ctx).rm_server })
}

unsafe fn source(ctx: *mut WddmAdapterContext, worker: bool) -> Option<*const u8> {
    let lock = unsafe { &(*ctx).gsp_lock };
    let _guard = if worker {
        GspLockGuard::try_acquire(lock)?
    } else {
        unsafe { GspLockGuard::acquire_passive(lock) }
    };
    unsafe { (*ctx).gsp_session.as_ref() }?.readings_source()
}

pub(crate) fn is_view_escape(id: u32) -> bool {
    matches!(id, esc_id::RM_MAP_MEMORY | esc_id::RM_UNMAP_MEMORY)
}

/// Caller holds a live adapter reference and supplies the validated escape,
/// without the admin prefix. Only complete a refused ordinary CPU mapping.
#[inline(never)]
pub(crate) unsafe fn complete(ctx: *mut WddmAdapterContext, buf: &mut [u8]) {
    if buf.len() < NVL_ESC_HEADER_BYTES
        || idx::u32(buf, 12) != NVL_ESC_CLIENT_SIGNATURE
        || idx::u32(buf, 0x14) != 1
        || idx::u32(buf, 0x2c) != NVL_ESC_STATUS_SUCCESS
        || SpinLock::current_irql() != nt::PASSIVE_LEVEL
        || !unsafe { (*ctx).access.running() }
    {
        return;
    }
    let pid = crate::process_exit::current_process();
    if unsafe { nt::PsGetProcessId(nt::IoGetCurrentProcess()) } as u64 != pid {
        return;
    }
    let views = unsafe { &(*ctx).views };
    let Some(_guard) = (unsafe { views.mutex.acquire() }) else {
        return;
    };
    let id = idx::u32(buf, 0x10);
    let b = &mut buf[NVL_ESC_HEADER_BYTES..];
    if id == esc_id::RM_MAP_MEMORY && b.len() == RmMapMemory::SIZE {
        let Ok(mut p) = RmMapMemory::decode(b) else {
            return;
        };
        if p.status != NvStatus::NOT_SUPPORTED.0 {
            return;
        }
        let Some(src) = (unsafe { source(ctx, false) }) else {
            return;
        };
        let Some(i) = (unsafe { state(ctx, |s| s.begin_readings_map(pid, &p)) }) else {
            return;
        };
        let view = unsafe { &mut (*views.slots.get())[i] };
        view.retire();
        let address = view.create(src);
        let committed = unsafe { state(ctx, |s| s.finish_readings_map(i, address.is_some())) };
        if committed {
            views.end.fetch_max(i + 1, Ordering::Release);
            p.linear_address = view.user as u64;
            p.status = NvStatus::OK.0;
        } else {
            if let Some(base) = address {
                unsafe { nt::ZwUnmapViewOfSection(CURRENT, base) };
            }
            view.retire();
            p.status = if address.is_some() {
                status::INVALID_OBJECT_HANDLE.0
            } else {
                status::NO_MEMORY.0
            };
        }
        let _ = p.encode(b);
    } else if id == esc_id::RM_UNMAP_MEMORY && b.len() == RmUnmapMemory::SIZE {
        let Ok(mut p) = RmUnmapMemory::decode(b) else {
            return;
        };
        if p.status != NvStatus::NOT_SUPPORTED.0 {
            return;
        }
        let Some(i) = (unsafe { state(ctx, |s| s.readings_unmap_slot(pid, &p)) }) else {
            return;
        };
        let view = unsafe { &mut (*views.slots.get())[i] };
        if p.linear_address != view.user as u64 {
            return;
        }
        let st = unsafe { nt::ZwUnmapViewOfSection(CURRENT, view.user) };
        unsafe { state(ctx, |s| s.clear_readings_map(i)) };
        view.retire();
        p.status = if st >= 0 {
            NvStatus::OK.0
        } else {
            status::INVALID_ADDRESS.0
        };
        let _ = p.encode(b);
    }
}

/// PASSIVE_LEVEL. The completion thread never waits for a mapping.
#[inline(never)]
pub(super) unsafe fn refresh(ctx: *mut WddmAdapterContext) {
    let views = unsafe { &(*ctx).views };
    if views.end.load(Ordering::Acquire) == 0 {
        return;
    }
    let Some(_guard) = (unsafe { views.mutex.acquire_within(0) }) else {
        return;
    };
    let src = unsafe { source(ctx, true) };
    let mut end = 0;
    for i in 0..views.end.load(Ordering::Relaxed) {
        let view = unsafe { &mut (*views.slots.get())[i] };
        if view.system.is_null() {
            continue;
        }
        if !unsafe { state(ctx, |s| s.readings_mapped(i)) } {
            view.retire();
            continue;
        }
        end = i + 1;
        if let Some(source) = src {
            rusd::refresh_wddm_view(&mut CopyPage {
                source,
                destination: view.system,
            });
        }
    }
    views.end.store(end, Ordering::Release);
}

/// PASSIVE_LEVEL after unpublishing the adapter and joining its worker.
pub(super) unsafe fn stop(ctx: *mut WddmAdapterContext) {
    let views = unsafe { &(*ctx).views };
    let end = views.end.swap(0, Ordering::AcqRel);
    for i in 0..end {
        let view = unsafe { &mut (*views.slots.get())[i] };
        if !view.system.is_null() {
            unsafe { state(ctx, |s| s.clear_readings_map(i)) };
            view.retire();
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/miniport/readings.rs"]
pub(crate) mod tests;
