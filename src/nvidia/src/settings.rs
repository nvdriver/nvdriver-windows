//! DriverEntry configuration for the Windows miniport. NVIDIA 621.01
//! 14195ae90 selects the key, 141959a60 reads a DWORD and 1461e472d
//! copies just its low byte into a byte-width configuration entry.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriverKey {
    Parameters,
    Service,
}

pub const BUFFERS_IN_FLIGHT: &str = "BuffersInFlight";
pub const TRACKING_ARRAY: &str = "dmaTrackingDataArraySize";
pub const CHECK_PROGRESS: &str = "checkForIsrBufferIDProgressAtDpc";
pub const VPR_PAGING_CONTEXT: &str = "WDDMv21EnableVprPagingContext";

#[derive(Clone, Copy)]
pub struct Value {
    pub kind: u32,
    pub len: u32,
    pub bytes: [u8; 4],
}

impl Value {
    pub fn dword(self) -> Option<u32> {
        // REG_BINARY has an exact length check. Types 4 and 5 use
        // the same byte order. Refuse a short read of any type.
        match (self.kind, self.len) {
            (3, 4) | (4 | 5, 4..) => Some(u32::from_le_bytes(self.bytes)),
            _ => None,
        }
    }
}

/// Backend handles stay private to one read and are closed on all
/// outcomes, including malformed values and fallback.
pub trait DriverRegistry {
    type Key;
    fn open(&self, key: DriverKey) -> Option<Self::Key>;
    fn query(&self, key: &Self::Key, name: &str) -> Option<Value>;
    fn close(&self, key: Self::Key);
}

/// 14195AF0D..B01A and 140E0DCB0. Each attempt opens its own key.
/// The legacy fallback uses the incoming DriverEntry path.
fn driver_value<R: DriverRegistry, T>(
    registry: &R,
    major: u32,
    build: u32,
    name: &str,
    decode: impl Fn(Value) -> Option<T>,
) -> Option<T> {
    let read = |source| {
        let key = registry.open(source)?;
        let result = registry.query(&key, name);
        registry.close(key);
        decode(result?)
    };
    if build > 0x4298
        && let Some(value) = read(DriverKey::Parameters)
    {
        return Some(value);
    }
    if major >= 10 && build >= 0x64fa {
        return None;
    }
    read(DriverKey::Service)
}

pub fn driver_dword<R: DriverRegistry>(
    registry: &R,
    major: u32,
    build: u32,
    name: &str,
) -> Option<u32> {
    driver_value(registry, major, build, name, Value::dword)
}

/// 1461E46B2..4768. The descriptor walker also tries the eight-byte
/// reader on a failed DWORD. Its result cannot replace a narrow field.
/// Only the type/size acceptance is needed to decide legacy fallback.
fn narrow<R: DriverRegistry>(registry: &R, major: u32, build: u32, name: &str) -> Option<u32> {
    let value = driver_dword(registry, major, build, name);
    if value.is_none() {
        let _ = driver_value(registry, major, build, name, |v| {
            (v.kind == 11 || (v.kind == 3 && v.len == 8)).then_some(())
        });
    }
    value
}

pub fn vpr_setting<R: DriverRegistry>(registry: &R, major: u32, build: u32) -> u8 {
    // 1461e5bd6 initializes 1413f432e to zero before row 5bh is read.
    driver_dword(registry, major, build, VPR_PAGING_CONTEXT).unwrap_or(0) as u8
}

/// One-byte settings in 1461e3110, stored as predicates after applying
/// the matching OS tests. Configured values use only their low byte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreemptionSettings(u8);

pub const PREEMPTION_NAMES: [&str; 6] = [
    "EnableMidBufferPreemption",
    "EnableAsyncMidBufferPreemption",
    "EnableSCGMidBufferPreemption",
    "EnableCEPreemption",
    "DisableCudaContextPreemption",
    "EnableKMBufferResetEngineOnNonSLI",
];

impl PreemptionSettings {
    /// 140e0db40, 140e0dbb0 and 140e0dbf0 use unsigned comparisons.
    pub fn from_bytes(major: u32, build: u32, values: [u8; 6]) -> Self {
        let [mid, asynchronous, scg, copy, disable_cuda, kernel] = values;
        let enabled = [
            major >= 10 && build >= 0x2b2a && mid != 0,
            asynchronous != 0,
            scg != 0,
            copy != 0,
            major >= 10 && build >= 0x3f7c && disable_cuda == 0,
            kernel != 0,
        ];
        let mut bits = 0;
        for (index, flag) in enabled.into_iter().enumerate() {
            bits |= u8::from(flag) << index;
        }
        Self(bits)
    }

    pub const fn packed(self) -> u8 {
        self.0
    }
    pub const fn unpack(bits: u8) -> Self {
        Self(bits)
    }
    pub fn mid_buffer(self) -> bool {
        self.0 & 1 != 0
    }
    pub fn asynchronous(self) -> bool {
        self.0 & 2 != 0
    }
    pub fn scg(self) -> bool {
        self.0 & 4 != 0
    }
    pub fn copy_engine(self) -> bool {
        self.0 & 8 != 0
    }
    pub fn cuda(self) -> bool {
        self.0 & 16 != 0
    }
    pub fn kernel_reset(self) -> bool {
        self.0 & 32 != 0
    }
}

fn preemption_defaults(major: u32, build: u32) -> [u8; 6] {
    // 1461E5A5F..74, 1461E5AF5, 1461E5B1F..39.
    [
        u8::from(major >= 10 && build >= 0x2b2a),
        1,
        0,
        1,
        u8::from(major < 10 || build < 0x42ad),
        0,
    ]
}

// The isolation rows occur between the first four preemption entries
// and the reset/CUDA entries. The standalone reader skips that group.
fn read_preemption<T>(
    major: u32,
    build: u32,
    read: impl Fn(&str) -> Option<u32>,
    between: impl FnOnce() -> T,
) -> (PreemptionSettings, T) {
    let mut values = preemption_defaults(major, build);
    let mut preempt = |index: usize| {
        if let Some(value) = read(PREEMPTION_NAMES[index]) {
            values[index] = value as u8;
        }
    };
    for index in [0, 3, 1, 2] {
        preempt(index);
    } // 42, 43, 46, 47
    let middle = between();
    preempt(5); // 64
    preempt(4); // 71
    (PreemptionSettings::from_bytes(major, build, values), middle)
}

pub fn preemption_settings<R: DriverRegistry>(
    registry: &R,
    major: u32,
    build: u32,
) -> PreemptionSettings {
    read_preemption(
        major,
        build,
        |name| narrow(registry, major, build, name),
        || (),
    )
    .0
}

pub const REAL_TIME_RUNLIST: &str = "RealTimeRunlist";
pub const REAL_TIME_LIMIT: &str = "RealTimeRunlistLimitMs";

/// 1461E59BF..59D0, before reading the two driver overrides. Keep
/// the whole byte for the adapter query, even for a noncanonical value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Runlist {
    pub enabled: u8,
    pub limit_ms: u32,
}

impl Default for Runlist {
    fn default() -> Self {
        Self {
            enabled: 0,
            limit_ms: 5,
        }
    }
}
pub const DRIVER_MODEL: &str = "DriverModel";
pub const IOMMU: [&str; 3] = [
    "EnableIoMmu",
    "EnableIoMmuOnSLI",
    "EnableIommuIsolationOnWDDM216",
];

/// Projection of the 1461E3110 global table used by the miniport.
/// The model and isolation defaults depend on the provider and OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Startup {
    pub runlist: Runlist,
    pub buffers_in_flight: u32,
    pub check_progress: u8,
    pub emulator: u32,
    pub emulator_clock: u32,
    pub model: Option<u32>,
    pub isolation: [Option<u32>; 3],
    pub preemption: PreemptionSettings,
    pub vpr: u8,
}

impl Startup {
    pub fn read<R: DriverRegistry>(registry: &R, major: u32, build: u32) -> Self {
        let read = |name: &str| narrow(registry, major, build, name);
        let defaults = Runlist::default();
        let runlist = Runlist {
            enabled: read(REAL_TIME_RUNLIST).map_or(defaults.enabled, |v| v as u8),
            limit_ms: read(REAL_TIME_LIMIT).unwrap_or(defaults.limit_ms),
        };
        let buffers_in_flight = read(BUFFERS_IN_FLIGHT)
            .unwrap_or(crate::scheduler::DEFAULT_IN_FLIGHT)
            .min(crate::scheduler::DEFAULT_IN_FLIGHT); // 2
        let emulator = read("Emulator").unwrap_or(0); // 16
        let emulator_clock = read("EmuCalibrateGPUClock").unwrap_or(0); // 17
        let model = read(DRIVER_MODEL); // 23
        let (preemption, isolation) = read_preemption(major, build, read, || IOMMU.map(read)); // 53..55
        let vpr = read(VPR_PAGING_CONTEXT).unwrap_or(0) as u8; // 91
        let check_progress = read(CHECK_PROGRESS).unwrap_or(1) as u8; // 136
        Self {
            runlist,
            buffers_in_flight,
            check_progress,
            emulator,
            emulator_clock,
            model,
            isolation,
            preemption,
            vpr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Keys {
        opened: Cell<u32>,
        closed: Cell<u32>,
        parameters: Option<Value>,
        service: Option<Value>,
    }

    impl DriverRegistry for Keys {
        type Key = DriverKey;
        fn open(&self, key: DriverKey) -> Option<Self::Key> {
            // Earlier keys must be released before trying the next.
            assert_eq!(self.opened.get(), self.closed.get());
            self.opened.set(self.opened.get() + 1);
            Some(key)
        }
        fn query(&self, key: &Self::Key, name: &str) -> Option<Value> {
            assert_eq!(name, "WDDMv21EnableVprPagingContext");
            match key {
                DriverKey::Parameters => self.parameters,
                DriverKey::Service => self.service,
            }
        }
        fn close(&self, _: Self::Key) {
            self.closed.set(self.closed.get() + 1);
        }
    }
    #[test]
    fn precedence_fallback_and_byte_width() {
        let mut k = Keys {
            opened: Cell::new(0),
            closed: Cell::new(0),
            parameters: None,
            service: Some(Value {
                kind: 4,
                len: 4,
                bytes: 257u32.to_le_bytes(),
            }),
        };
        for (major, build, count, value) in [
            (10, 17048, 1, 1),
            (10, 17049, 2, 1),
            (10, 25849, 2, 1),
            (10, 25850, 1, 0),
            (6, 25850, 2, 1),
        ] {
            let before = k.opened.get();
            assert_eq!(vpr_setting(&k, major, build), value);
            assert_eq!(k.closed.get(), before + count);
            assert_eq!(k.closed.get(), k.opened.get());
        }
        for (kind, len, value) in [
            (3, 3, 1),
            (3, 4, 2),
            (4, 4, 2),
            (5, 4, 2),
            (5, 0, 1),
            (11, 8, 1),
        ] {
            k.parameters = Some(Value {
                kind,
                len,
                bytes: [2, 3, 4, 5],
            });
            assert_eq!(vpr_setting(&k, 10, 22000), value);
            assert_eq!(k.opened.get(), k.closed.get());
        }
    }

    #[test]
    fn failed_dword_reopens_for_wide_values_without_narrowing_them() {
        for (build, kind, len, count) in [
            (17048, 11, 8, 2),
            (17049, 3, 8, 3),
            (25849, 11, 8, 3),
            (25849, 3, 7, 4),
            (25850, 3, 8, 2),
            (26300, 4, 4, 1),
        ] {
            let registry = Keys {
                opened: Cell::new(0),
                closed: Cell::new(0),
                parameters: Some(Value {
                    kind,
                    len,
                    bytes: 9u32.to_le_bytes(),
                }),
                service: None,
            };
            assert_eq!(
                narrow(&registry, 10, build, VPR_PAGING_CONTEXT),
                (kind == 4).then_some(9)
            );
            assert_eq!(registry.opened.get(), count);
            assert_eq!(registry.closed.get(), count);
        }
    }

    #[test]
    fn missing_settings_preserve_os_defaults_and_probe_every_supported_row() {
        struct Absent(Cell<u32>);
        impl DriverRegistry for Absent {
            type Key = ();
            fn open(&self, source: DriverKey) -> Option<()> {
                assert_eq!(source, DriverKey::Parameters);
                self.0.set(self.0.get() + 1);
                None
            }
            fn query(&self, _: &(), _: &str) -> Option<Value> {
                panic!()
            }
            fn close(&self, _: ()) {
                panic!()
            }
        }
        let absent = Absent(Cell::new(0));
        let startup = Startup::read(&absent, 10, 26300);
        assert_eq!(absent.0.get(), 34);
        assert_eq!((startup.buffers_in_flight, startup.check_progress), (32, 1));
        assert_eq!(
            startup.runlist,
            Runlist {
                enabled: 0,
                limit_ms: 5
            }
        );
        assert_eq!(startup.emulator, 0);
        assert_eq!(startup.emulator_clock, 0);
        assert_eq!(startup.model, None);
        assert_eq!(startup.isolation, [None; 3]);
        assert_eq!(startup.vpr, 0);
        assert!(startup.preemption.mid_buffer() && startup.preemption.cuda());
        assert_eq!(startup.preemption, preemption_settings(&absent, 10, 26300));
    }
}
