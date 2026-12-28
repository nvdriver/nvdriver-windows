//! Read-only access to global DriverEntry settings and the per-device
//! model and tracking settings. Registry calls require PASSIVE_LEVEL. Queries keep
//! no key, PDO, borrowed string or DriverEntry pointer beyond the call.
use crate::dma::policy::{Interface, Isolation, Models, Platform, Windows};
use crate::nt::{
    DeviceObject, DriverObject, Handle, IoOpenDeviceRegistryKey, IoOpenDriverRegistryKey,
    ObjectAttributes, OsVersionInfoEx, RtlGetVersion, UnicodeString, ZwClose, ZwOpenKey,
    ZwQueryValueKey, OBJ_CASE_INSENSITIVE, OBJ_KERNEL_HANDLE,
};
use core::{
    mem::size_of,
    ptr::{from_mut, null_mut},
    sync::atomic::{AtomicU32, AtomicU8, Ordering},
};
use nv_win_core::settings::{self, DriverKey, DriverRegistry, Value};

use nv_win_core::rmapi::runlist;
pub(super) static RUNLIST: runlist::Policy = runlist::Policy::new(settings::Runlist {
    enabled: 0,
    limit_ms: 5,
});
static DOWNGRADES: AtomicU32 = AtomicU32::new(0);

pub(super) struct Roles;
impl runlist::Roles for Roles {
    fn ordinal(&mut self, role: u32) -> Option<u32> {
        nv_win_core::rmapi::role_ordinal(role)
    }
    fn graphics_flags(&mut self) -> u32 {
        // The compact profile has exactly one graphics descriptor.
        nv_win_core::rmapi::role_ordinal(1)
            .and_then(nv_win_core::rmapi::schedule_descriptor)
            .map_or(u32::MAX, |d| d.0)
    }
    fn downgrade(&mut self, _: u32, _: u32, _: u32) {
        DOWNGRADES.fetch_add(1, Ordering::Relaxed);
    }
}

static EMULATOR_CLOCK: AtomicU32 = AtomicU32::new(0);
static EMULATOR: AtomicU32 = AtomicU32::new(0);
static MAJOR: AtomicU32 = AtomicU32::new(0);
static MINOR: AtomicU32 = AtomicU32::new(0);
static MODEL: AtomicU32 = AtomicU32::new(0x3200);
static ISOLATION: AtomicU8 = AtomicU8::new(1);
static BUILD: AtomicU32 = AtomicU32::new(0);
static PREEMPTION: AtomicU8 = AtomicU8::new(0);
static BUFFERS_IN_FLIGHT: AtomicU32 = AtomicU32::new(nv_win_core::scheduler::DEFAULT_IN_FLIGHT);
static CHECK_PROGRESS: AtomicU8 = AtomicU8::new(1);
static VPR_SETTING: AtomicU8 = AtomicU8::new(0);
pub(super) const KEY_READ: u32 = 0x20019;
const DRIVER_REG_KEY_PARAMETERS: u32 = 0;
const KEY_VALUE_PARTIAL_INFORMATION: u32 = 2;

struct Registry<'a> {
    driver: *mut DriverObject,
    path: &'a UnicodeString,
}

#[repr(C)]
#[derive(Default)]
struct PartialValue {
    title: u32,
    kind: u32,
    len: u32,
    data: [u8; 8],
}
const _: () = assert!(size_of::<PartialValue>() == 20);

impl DriverRegistry for Registry<'_> {
    type Key = Handle;

    fn open(&self, source: DriverKey) -> Option<Handle> {
        let mut key = null_mut();
        // SAFETY: DriverEntry owns the live object and incoming path
        // during these synchronous calls. All access is read-only.
        let status = match source {
            DriverKey::Parameters => unsafe {
                IoOpenDriverRegistryKey(
                    self.driver,
                    DRIVER_REG_KEY_PARAMETERS,
                    KEY_READ,
                    0,
                    &mut key,
                )
            },
            DriverKey::Service => unsafe { open_path(self.path, &mut key)? },
        };
        (status >= 0 && !key.is_null()).then_some(key)
    }

    #[inline(never)]
    fn query(&self, key: &Handle, name: &str) -> Option<Value> {
        // SAFETY: the registry walker supplies our successfully opened key.
        unsafe { query_value(*key, name) }
    }

    fn close(&self, key: Handle) {
        // The caller transfers the single successful open here.
        unsafe { ZwClose(key) };
    }
}

unsafe fn open_path(path: &UnicodeString, key: &mut Handle) -> Option<i32> {
    unsafe { open_name(path, null_mut(), KEY_READ, key) }
}

/// PASSIVE_LEVEL. Caller holds the backing name and optional root handle.
pub(super) unsafe fn open_name(
    path: &UnicodeString,
    root: Handle,
    access: u32,
    key: &mut Handle,
) -> Option<i32> {
    let mut path = *path;
    if path.length == 0
        || path.buffer.is_null()
        || path.length > path.maximum_length
        || path.length & 1 != 0
    {
        return None;
    }
    let attrs = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: root,
        object_name: &mut path,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };
    Some(unsafe { ZwOpenKey(key, access, &attrs) })
}

#[inline(never)]
unsafe fn query_value(key: Handle, name: &str) -> Option<Value> {
    let mut buf = [0u16; 64];
    let mut count = 0;
    for c in name.encode_utf16() {
        *buf.get_mut(count)? = c;
        count += 1;
    }
    let len = (count * 2) as u16;
    let name = UnicodeString {
        length: len,
        maximum_length: len,
        buffer: buf.as_mut_ptr(),
    };
    let mut data = PartialValue::default();
    let mut used = 0;
    // 141959a60 uses a 20-byte partial value. The buffer and
    // counted name stay live until ZwQueryValueKey returns.
    let status = unsafe {
        ZwQueryValueKey(
            key,
            &name,
            KEY_VALUE_PARTIAL_INFORMATION,
            from_mut(&mut data).cast(),
            size_of::<PartialValue>() as u32,
            &mut used,
        )
    };
    if status != 0 || !(16..=20).contains(&used) || data.len > used - 12 {
        return None;
    }
    Some(Value {
        kind: data.kind,
        len: data.len,
        bytes: [data.data[0], data.data[1], data.data[2], data.data[3]],
    })
}

/// A switch for an experiment or a diagnosis. The key is created by the
/// experimenter, normally as a volatile key so that no switch outlives a
/// boot; nothing in an installed package creates it.
///
/// # Safety
/// PASSIVE_LEVEL.
#[inline(never)]
pub(super) unsafe fn trial_dword(name: &str) -> Option<u32> {
    const TEXT: &[u8; 71] =
        b"\\Registry\\Machine\\System\\CurrentControlSet\\Services\\nvdriver_wddm\\Trial";
    let mut buf = crate::klog::ascii_utf16(TEXT);
    let path = UnicodeString {
        length: (TEXT.len() * 2) as u16,
        maximum_length: (TEXT.len() * 2) as u16,
        buffer: buf.as_mut_ptr(),
    };
    let mut key = null_mut();
    let status = unsafe { open_name(&path, null_mut(), KEY_READ, &mut key)? };
    if status < 0 || key.is_null() {
        return None;
    }
    let value = unsafe { query_value(key, name) };
    unsafe { ZwClose(key) };
    value?.dword()
}

/// DriverModel is the only consumer of the mutable driver-wide choice.
/// 141939D40 and 14193A623 publish to the same global. Each device
/// retains its own adapter choice across subsequent StartDevice calls.
#[derive(Default)]
pub(super) struct DeviceModel {
    adapter: AtomicU32,
    provider: AtomicU32,
}

impl DeviceModel {
    pub(super) fn adapter(&self) -> u32 {
        self.adapter.load(Ordering::Acquire)
    }

    pub(super) fn provider(&self) -> u32 {
        self.provider.load(Ordering::Acquire)
    }

    /// # Safety
    /// Run at PASSIVE_LEVEL with adapter startup or query serialization.
    /// The PDO and any supplied registry path must be live for this call.
    /// No borrowed string or handle escapes the call.
    #[inline(never)]
    pub(super) unsafe fn select(
        &self,
        os: Windows,
        pdo: *mut DeviceObject,
        path: &UnicodeString,
        version: u32,
        start: bool,
    ) -> u32 {
        let interface = Interface(version);
        let models = Models {
            global: MODEL.load(Ordering::Acquire),
            ..Models::default()
        };
        // Rebuilding the provider at StartDevice precedes the cached
        // adapter check. An early query does not rebuild that provider.
        let seed = if start {
            interface.initial_model(models)
        } else {
            self.provider()
        };
        let chosen = interface.negotiate(models, seed, self.adapter(), || unsafe {
            device_dword(os, pdo, path, settings::DRIVER_MODEL)
        });
        self.provider.store(chosen.provider, Ordering::Release);
        if chosen.publish {
            self.adapter.store(chosen.adapter, Ordering::Release);
            MODEL.store(chosen.adapter, Ordering::Release);
        }
        chosen.adapter
    }
}

/// 14195C7C0, 141959590 and 141959F70. Ordinary unlinked device, before
/// the optional external override service is initialized. A failed PDO
/// lookup on newer systems never retries through the legacy path.
unsafe fn device_dword(
    os: Windows,
    pdo: *mut DeviceObject,
    path: &UnicodeString,
    name: &str,
) -> Option<u32> {
    let mut key = null_mut();
    let status = if modern(os) {
        if pdo.is_null() {
            return None;
        }
        const PLUGPLAY_REGKEY_DRIVER: u32 = 2;
        unsafe { IoOpenDeviceRegistryKey(pdo, PLUGPLAY_REGKEY_DRIVER, KEY_READ, &mut key) }
    } else {
        unsafe { open_path(path, &mut key)? }
    };
    if status < 0 || key.is_null() {
        return None;
    }
    let value = unsafe { query_value(key, name) };
    unsafe { ZwClose(key) };
    value?.dword()
}

/// 1419A8858. StartDevice owns the live PDO and the legacy path
/// throughout both independent selector-2 reads at PASSIVE_LEVEL.
pub(super) unsafe fn tracking(
    os: Windows,
    pdo: *mut DeviceObject,
    path: &UnicodeString,
) -> nv_win_core::scheduler::TrackingConfig {
    let limit = unsafe { device_dword(os, pdo, path, settings::BUFFERS_IN_FLIGHT) };
    let depth = unsafe { device_dword(os, pdo, path, settings::TRACKING_ARRAY) };
    nv_win_core::scheduler::TrackingConfig::resolve(
        BUFFERS_IN_FLIGHT.load(Ordering::Acquire),
        CHECK_PROGRESS.load(Ordering::Acquire),
        limit,
        depth,
    )
}

/// Called once with the non-null DriverEntry arguments before
/// registering callbacks with dxgkrnl. Both objects must remain live.
#[inline(never)]
pub(super) unsafe fn init(driver: *mut DriverObject, path: &UnicodeString) {
    // SAFETY: zero is valid for every scalar and the service-pack array.
    let mut version: OsVersionInfoEx = unsafe { core::mem::zeroed() };
    version.size = size_of::<OsVersionInfoEx>() as u32;
    unsafe { RtlGetVersion(&mut version) };
    let registry = Registry { driver, path };
    let os = Windows {
        major: version.major,
        minor: version.minor,
        build: version.build,
    };
    let config = settings::Startup::read(&registry, os.major, os.build);
    let [general, sli, old] = config.isolation;
    let isolation = Isolation::settings(os, general, sli, old);
    let bits = u8::from(isolation.enable)
        | (u8::from(isolation.on_sli) << 1)
        | (u8::from(isolation.on_wddm216) << 2);
    MAJOR.store(os.major, Ordering::Release);
    MINOR.store(os.minor, Ordering::Release);
    BUILD.store(os.build, Ordering::Release);
    MODEL.store(
        config.model.unwrap_or(Models::default().global),
        Ordering::Release,
    );
    ISOLATION.store(bits, Ordering::Release);
    VPR_SETTING.store(config.vpr, Ordering::Release);
    PREEMPTION.store(config.preemption.packed(), Ordering::Release);
    RUNLIST.initialize(config.runlist);
    BUFFERS_IN_FLIGHT.store(config.buffers_in_flight, Ordering::Release);
    CHECK_PROGRESS.store(config.check_progress, Ordering::Release);
    EMULATOR.store(config.emulator, Ordering::Release);
    EMULATOR_CLOCK.store(config.emulator_clock, Ordering::Release);
}

pub(super) fn emulator_clock() -> bool {
    EMULATOR_CLOCK.load(Ordering::Acquire) != 0
}

pub(super) fn emulator() -> bool {
    EMULATOR.load(Ordering::Acquire) != 0
}

pub(super) fn modern(os: Windows) -> bool {
    os.major >= 10 && os.build >= 25850
}

pub(super) fn platform() -> Platform {
    // DriverEntry completes all stores before registering AddDevice.
    let bits = ISOLATION.load(Ordering::Acquire);
    Platform {
        os: Windows {
            major: MAJOR.load(Ordering::Acquire),
            minor: MINOR.load(Ordering::Acquire),
            build: BUILD.load(Ordering::Acquire),
        },
        models: Models {
            global: MODEL.load(Ordering::Acquire),
            ..Models::default()
        },
        isolation: Isolation {
            enable: bits & 1 != 0,
            on_sli: bits & 2 != 0,
            on_wddm216: bits & 4 != 0,
        },
    }
}

pub(super) fn preemption() -> settings::PreemptionSettings {
    settings::PreemptionSettings::unpack(PREEMPTION.load(Ordering::Acquire))
}

pub(super) fn vpr_setting() -> u8 {
    VPR_SETTING.load(Ordering::Acquire)
}

#[cfg(test)]
impl DeviceModel {
    pub(super) fn existing(adapter: u32, provider: u32) -> Self {
        Self {
            adapter: AtomicU32::new(adapter),
            provider: AtomicU32::new(provider),
        }
    }
}

#[cfg(test)]
static SETTINGS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub(super) fn with_model(value: u32, f: impl FnOnce()) {
    let _lock = SETTINGS_LOCK.lock().unwrap();
    let previous = MODEL.swap(value, Ordering::AcqRel);
    f();
    MODEL.store(previous, Ordering::Release);
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::boot_registry::tests as boot;
    use super::*;
    use core::ffi::c_void;
    use std::cell::RefCell;
    use std::vec::Vec;

    // Exercise the actual handle, length and name boundaries with an
    // isolated WDK implementation. No system keys are opened by tests.
    std::thread_local! {
        static EVENTS:RefCell<Vec<(u32,u32)>>=const{RefCell::new(Vec::new())};
        static TRIAL: std::cell::Cell<Option<Option<u32>>> = const { std::cell::Cell::new(None) };
    }

    pub(crate) fn with_trial(value: Option<u32>, register: impl FnOnce()) {
        TRIAL.set(Some(value));
        register();
        TRIAL.set(None);
        let expected = if let Some(v) = value {
            std::vec![(8, KEY_READ), (9, v), (10, 0)]
        } else {
            std::vec![(8, KEY_READ)]
        };
        EVENTS.with_borrow(|events| {
            assert!(events.iter().copied().filter(|e| e.0 >= 8).eq(expected));
        });
    }
    fn event(kind: u32, val: u32) {
        EVENTS.with(|s| s.borrow_mut().push((kind, val)));
    }
    #[unsafe(no_mangle)]
    unsafe extern "system" fn IoOpenDriverRegistryKey(
        driver: *mut DriverObject,
        ty: u32,
        access: u32,
        flags: u32,
        out: *mut Handle,
    ) -> i32 {
        if boot::active() {
            return unsafe { boot::driver(driver, ty, access, flags, out) };
        }
        event(1, access);
        if driver.is_null() || ty != 0 || flags != 0 {
            return -1;
        }
        unsafe {
            *out = 1usize as Handle;
        }
        0
    }
    #[unsafe(no_mangle)]
    unsafe extern "system" fn IoOpenDeviceRegistryKey(
        pdo: *mut DeviceObject,
        ty: u32,
        access: u32,
        out: *mut Handle,
    ) -> i32 {
        if boot::active() {
            return unsafe { boot::device(pdo, ty, access, out) };
        }
        event(7, access);
        if pdo.is_null() || ty != 2 || access != KEY_READ || pdo as usize == 2 {
            return -1;
        }
        unsafe {
            *out = 3usize as Handle;
        }
        0
    }
    #[unsafe(no_mangle)]
    unsafe extern "system" fn ZwOpenKey(
        out: *mut Handle,
        access: u32,
        attrs: *const ObjectAttributes,
    ) -> i32 {
        if boot::active() {
            return unsafe { boot::named(out, access, attrs) };
        }
        event(2, access);
        if attrs.is_null() {
            return -1;
        }
        let attrs = unsafe { &*attrs };
        if attrs.length != 48 || attrs.attributes != 0x240 || attrs.object_name.is_null() {
            return -1;
        }
        if let Some(value) = TRIAL.get() {
            let name = unsafe { &*attrs.object_name };
            if !name.buffer.is_null() && name.length == 142 {
                let path =
                    unsafe { core::slice::from_raw_parts(name.buffer, name.length as usize / 2) };
                let trial =
                    r"\Registry\Machine\System\CurrentControlSet\Services\nvdriver_wddm\Trial";
                if path.iter().copied().eq(trial.encode_utf16()) {
                    event(8, access);
                    if value.is_none() {
                        return 0xc0000034_u32 as i32;
                    }
                    unsafe { *out = 0x153usize as Handle };
                    return 0;
                }
            }
        }
        unsafe {
            *out = 2usize as Handle;
        }
        0
    }
    #[unsafe(no_mangle)]
    unsafe extern "system" fn ZwQueryValueKey(
        key: Handle,
        name: *const UnicodeString,
        class: u32,
        out: *mut c_void,
        size: u32,
        used: *mut u32,
    ) -> i32 {
        if boot::active() {
            return unsafe { boot::query(key, name, class, out, size, used) };
        }
        event(3, key as u32);
        if size != 20 || class != 2 || name.is_null() {
            return -1;
        }
        let name = unsafe { &*name };
        let text = unsafe { core::slice::from_raw_parts(name.buffer, (name.length / 2) as usize) };
        if key as usize == 0x153 && text.iter().copied().eq("Wddm".encode_utf16()) {
            if let Some(Some(value)) = TRIAL.get() {
                event(9, value);
                let p = unsafe { &mut *out.cast::<PartialValue>() };
                p.kind = 4;
                p.len = 4;
                p.data[..4].copy_from_slice(&value.to_le_bytes());
                unsafe { *used = 16 };
                return 0;
            }
        }
        let names = core::iter::once(settings::VPR_PAGING_CONTEXT)
            .chain(settings::PREEMPTION_NAMES)
            .chain(["Emulator", settings::DRIVER_MODEL])
            .chain(settings::IOMMU)
            .chain([
                "EmuCalibrateGPUClock",
                settings::REAL_TIME_RUNLIST,
                settings::REAL_TIME_LIMIT,
                settings::BUFFERS_IN_FLIGHT,
                settings::CHECK_PROGRESS,
                settings::TRACKING_ARRAY,
            ]);
        let Some(which) = names
            .into_iter()
            .position(|s| text.iter().copied().eq(s.encode_utf16()))
        else {
            return -1;
        };
        event(6, which as u32);
        let p = unsafe { &mut *out.cast::<PartialValue>() };
        p.kind = if key as usize == 1 { 3 } else { 5 };
        p.len = if key as usize == 1 { 3 } else { 4 };
        let value = [
            257u32, 0x100, 2, 3, 4, 5, 0x101, 0x100, 0x2900, 0x100, 0x102, 0x101, 5, 0x102,
            0x10001, 47, 0x100, 37,
        ][which];
        p.data[..4].copy_from_slice(&value.to_le_bytes());
        unsafe {
            *used = 12 + p.len;
        }
        0
    }
    #[unsafe(no_mangle)]
    unsafe extern "system" fn ZwClose(key: Handle) -> i32 {
        if key as usize == 0x153 && TRIAL.get().is_some() {
            event(10, 0);
            return 0;
        }
        if let Some(status) = crate::host::worker::try_close(key) {
            return status;
        }
        if crate::firmware::tests::close_file(key) {
            return 0;
        }
        if boot::active() {
            return unsafe { boot::close(key) };
        }
        event(4, key as u32);
        0
    }

    #[unsafe(no_mangle)]
    unsafe extern "system" fn RtlGetVersion(out: *mut OsVersionInfoEx) -> i32 {
        let v = unsafe { &mut *out };
        event(5, v.size);
        v.major = 10;
        v.build = 25849;
        0
    }

    #[test]
    fn driver_entry_reads_the_low_byte_and_releases_both_handles() {
        let _lock = SETTINGS_LOCK.lock().unwrap();
        let mut name = [65u16];
        let path = UnicodeString {
            length: 2,
            maximum_length: 2,
            buffer: name.as_mut_ptr(),
        };
        unsafe { init(core::ptr::dangling_mut::<DriverObject>(), &path) };
        let setting = vpr_setting();
        VPR_SETTING.store(0, Ordering::Release);
        let cfg = preemption();
        assert!(emulator());
        assert!(emulator_clock());
        assert_eq!(BUFFERS_IN_FLIGHT.swap(32, Ordering::AcqRel), 32);
        assert_eq!(CHECK_PROGRESS.swap(1, Ordering::AcqRel), 0);
        assert_eq!(RUNLIST.enabled(), 2);
        assert_eq!(RUNLIST.limit_ms(), 0x10001);
        RUNLIST.initialize(settings::Runlist::default());
        EMULATOR_CLOCK.store(0, Ordering::Release);
        EMULATOR.store(0, Ordering::Release);
        let platform = platform();
        assert_eq!(
            platform.os,
            Windows {
                major: 10,
                minor: 0,
                build: 25849
            }
        );
        assert_eq!(
            platform.models,
            Models {
                global: 0x2900,
                fallback: 0x3200
            }
        );
        assert_eq!(
            platform.isolation,
            Isolation {
                enable: false,
                on_sli: true,
                on_wddm216: true
            }
        );
        MAJOR.store(0, Ordering::Release);
        MINOR.store(0, Ordering::Release);
        MODEL.store(0x3200, Ordering::Release);
        ISOLATION.store(1, Ordering::Release);
        BUILD.store(0, Ordering::Release);
        PREEMPTION.store(0, Ordering::Release);
        assert_eq!(setting, 1);
        assert!(!cfg.mid_buffer() && cfg.asynchronous() && cfg.scg());
        assert!(cfg.copy_engine() && !cfg.cuda() && cfg.kernel_reset());
        EVENTS.with(|s| {
            let mut expected = std::vec![(5, 284)];
            // Descriptor order, independent of the test's value indices.
            for i in [13, 14, 15, 7, 12, 8, 1, 4, 2, 3, 9, 10, 11, 6, 5, 0, 16] {
                expected.extend([
                    (1, 0x20019),
                    (3, 1),
                    (6, i),
                    (4, 1),
                    (2, 0x20019),
                    (3, 2),
                    (6, i),
                    (4, 2),
                ]);
            }
            assert_eq!(*s.borrow(), expected);
        });
    }

    #[test]
    fn device_key_and_legacy_path_are_exclusive_and_restart_preserves_the_adapter() {
        with_model(0x3200, || {
            let mut name = [65u16];
            let path = UnicodeString {
                length: 2,
                maximum_length: 2,
                buffer: name.as_mut_ptr(),
            };
            let os = Windows {
                major: 10,
                minor: 0,
                build: 25850,
            };
            for (build, pdo, model, events) in [
                (
                    25849,
                    1usize,
                    0x2900,
                    &[(2, KEY_READ), (3, 2), (6, 8), (4, 2)][..],
                ),
                (
                    25850,
                    1,
                    0x2900,
                    &[(7, KEY_READ), (3, 3), (6, 8), (4, 3)][..],
                ),
                (25850, 2, 0x3200, &[(7, KEY_READ)][..]),
            ] {
                MODEL.store(0x3200, Ordering::Release);
                let m = DeviceModel::default();
                let adapter = unsafe {
                    m.select(
                        Windows { build, ..os },
                        pdo as *mut DeviceObject,
                        &path,
                        0x11007,
                        true,
                    )
                };
                assert_eq!(
                    (adapter, m.adapter(), m.provider(), platform().models.global),
                    (model, model, model, model)
                );
                EVENTS.with(|s| assert_eq!(s.take(), events));
                // Another adapter can lower the global while this one is stopped.
                MODEL.store(0x2106, Ordering::Release);
                let restart =
                    unsafe { m.select(os, pdo as *mut DeviceObject, &path, 0xb004, true) };
                assert_eq!(
                    (restart, m.adapter(), m.provider(), platform().models.global),
                    (model, model, 0x2106, 0x2106)
                );
                EVENTS.with(|s| assert!(s.take().is_empty()));
            }
        });
    }

    #[test]
    fn tracking_reads_both_device_values_even_after_a_failed_open() {
        let _lock = SETTINGS_LOCK.lock().unwrap();
        let mut text = [65u16];
        let path = UnicodeString {
            length: 2,
            maximum_length: 2,
            buffer: text.as_mut_ptr(),
        };
        for (build, pdo, open, key) in [(25849, 1, 2, 2), (25850, 1, 7, 3), (25850, 2, 7, 0)] {
            let os = Windows {
                major: 10,
                minor: 0,
                build,
            };
            let cfg = unsafe { tracking(os, pdo as *mut DeviceObject, &path) };
            assert_eq!(cfg.in_flight, 32);
            assert_eq!(cfg.depth, if key == 0 { 32 } else { 37 });
            assert!(cfg.extended);
            let mut events = Vec::new();
            for i in [15, 17] {
                events.push((open, KEY_READ));
                if key != 0 {
                    events.extend([(3, key), (6, i), (4, key)]);
                }
            }
            EVENTS.with(|s| assert_eq!(s.take(), events));
        }
    }
}
