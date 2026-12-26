//! R620 Windows page-vector backing policy. Decisions here describe routing,
//! not permission to call an absent callback or to elevate the WDDM version
//! advertised by the miniport. All versions are unsigned, as in 621.01.

/// DXGKRNL_INTERFACE.Version. Distinct from the negotiated DriverModel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface(pub u32);

/// The tuple of interface flags updated by the provider constructor.
/// Preserve unrelated bits if the provider is being reinitialized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderFlags {
    pub services: u32,
    pub versions: u32,
}

// (Last interface version for this ceiling, accepted model). The final
// ceiling also applies to intermediate and later interfaces above 10004h.
const MODELS: [(u32, u32); 16] = [
    (0x5023, 0x2000),
    (0x6003, 0x2100),
    (0x6010, 0x2105),
    (0x6011, 0x2106),
    (0x700a, 0x2200),
    (0x8001, 0x2300),
    (0x9006, 0x2400),
    (0xa00b, 0x2500),
    (0xb004, 0x2600),
    (0xc004, 0x2700),
    (0xd001, 0x2800),
    (0xe003, 0x2900),
    (0xf003, 0x3000),
    (0x10004, 0x3100),
    (0x11007, 0x3200),
    (u32::MAX, 0x3200),
];

/// DriverModel inputs after reading settings. The fallback is a distinct
/// global, even though both globals are initialized to the same value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Models {
    pub global: u32,
    pub fallback: u32,
}

impl Default for Models {
    fn default() -> Self {
        Self {
            global: 0x3200,
            fallback: 0x3200,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Negotiation {
    pub provider: u32,
    pub adapter: u32,
    /// No update if the adapter already owned a model.
    pub publish: bool,
}

impl Interface {
    /// 1419B1A4E. Exact-version flags and cumulative flags are separate.
    pub fn flags(self, previous: ProviderFlags) -> ProviderFlags {
        let v = self.0;
        let mut versions = previous.versions & !0x1f_ffff;
        for (i, &(boundary, _)) in MODELS[1..10].iter().enumerate() {
            versions |= u32::from(v == boundary) << i;
        }
        let at_least = [
            0x6003, 0x700a, 0x8001, 0x9006, 0xa00b, 0xb004, 0xc004, 0xd001, 0xe003, 0xf003,
            0x10004, 0x11007,
        ];
        for (i, boundary) in at_least.into_iter().enumerate() {
            versions |= u32::from(v >= boundary) << (9 + i);
        }
        let services = (previous.services & !0xf)
            | ((versions >> 9) & 0xf)
            | (u32::from(v > 0x9006) << 5)
            | (u32::from(v >= 0xb001) << 6)
            | (u32::from(v >= 0xc004) << 7)
            | (u32::from(v == 0x6011) << 8)
            | (u32::from(v >= 0xd001) << 9)
            | (u32::from(v >= 0xe003) << 10);
        ProviderFlags { services, versions }
    }

    /// 140DEDB40. Invalid values are left intact for the caller's fallback.
    pub fn validate(self, value: &mut u32) -> bool {
        if !MODELS.iter().any(|&(_, model)| model == *value) {
            return false;
        }
        for (boundary, ceiling) in MODELS {
            if self.0 <= boundary {
                *value = (*value).min(ceiling);
                return true;
            }
        }
        false
    }

    /// 1419B1D78. The seed survives failed validation.
    pub fn initial_model(self, models: Models) -> u32 {
        let mut initial = models.global;
        self.validate(&mut initial);
        initial
    }

    /// 14193A623. Keep the optional per-adapter lookup lazy. Only the
    /// normal selection path writes back through the provider setter.
    pub fn negotiate(
        self,
        models: Models,
        provider: u32,
        adapter: u32,
        read_override: impl FnOnce() -> Option<u32>,
    ) -> Negotiation {
        if adapter != 0 {
            return Negotiation {
                provider,
                adapter,
                publish: false,
            };
        }
        if self.0 < 0x1052 {
            return Negotiation {
                provider,
                adapter: 0x1000,
                publish: true,
            };
        }
        let selected = read_override()
            .and_then(|mut value| self.validate(&mut value).then_some(value))
            .unwrap_or_else(|| {
                let mut value = models.global;
                if !self.validate(&mut value) {
                    value = models.fallback;
                    self.validate(&mut value);
                }
                value
            });
        Negotiation {
            provider: selected,
            adapter: selected,
            publish: true,
        }
    }

    pub const fn has_mdl_family(self) -> bool {
        self.0 == 0x6011 || self.0 >= 0x9006
    }

    pub const fn has_physical_family(self) -> bool {
        self.0 >= 0xe003
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl Windows {
    /// 1461E21D7 and 140DF3FF3. Kernel-mode direct MDL mappings.
    pub const fn mapping_priority(self, priority: u32) -> u32 {
        if self.major > 6 || (self.major == 6 && self.minor >= 2) {
            priority | 0x4000_0000 // MdlMappingNoExecute
        } else {
            priority
        }
    }

    pub const fn callback_irql(self) -> u8 {
        if self.build < 0x651e {
            2
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isolation {
    pub enable: bool,
    pub on_sli: bool,
    pub on_wddm216: bool,
}

impl Isolation {
    /// 1461E5A87..99, 140E0DC50. Settings consume the low byte of a
    /// successful DWORD read. Missing and present-zero are distinct.
    pub fn settings(
        os: Windows,
        general: Option<u32>,
        sli: Option<u32>,
        wddm216: Option<u32>,
    ) -> Self {
        let byte = |value: u32| value as u8 != 0;
        Self {
            enable: general.is_none_or(byte),
            on_sli: sli.map_or(os.major >= 10 && os.build >= 19041, byte),
            on_wddm216: wddm216.is_some_and(byte),
        }
    }

    /// 14193A507..59F. The WDDM 2.1.6 test replaces the first result.
    pub const fn enabled(self, kind: u32, linked: bool, flags: ProviderFlags) -> bool {
        let mut selected = self.enable && flags.versions & (1 << 12) != 0;
        if flags.versions & (1 << 2) != 0 {
            selected = self.on_wddm216;
        }
        matches!(kind, 1 | 4) && selected && (!linked || self.on_sli)
    }
}

/// Global startup inputs captured before per-adapter negotiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: Windows,
    pub models: Models,
    pub isolation: Isolation,
}

/// Provider state of an adapter or its linked allocation owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub tracked: bool,
    pub model: u32,
}

impl Provider {
    pub const fn physical(self) -> bool {
        self.model >= 0x3000
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub kind: u32,
    pub provider: Provider,
    pub linked: bool,
    pub owner: Option<Provider>,
}

impl Device {
    pub const fn effective(self) -> Provider {
        if self.linked
            && let Some(owner) = self.owner
        {
            return owner;
        }
        self.provider
    }

    /// 1400F6B2C. Uses the original adapter before owner selection.
    pub const fn track_gpu(self, os: Windows) -> bool {
        os.major >= 10 && os.build >= 17069 && self.provider.tracked
    }

    /// 140DF3F50 / 140DF4030 / 140DF3B90 / 140DF3DC0. The OS mapping
    /// and PFN interpretation gates do not read the GPU's tracking bit.
    pub const fn maps_object(self) -> bool {
        let effective = self.effective();
        self.kind != 2 && effective.tracked && effective.physical()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    DirectMdl,
    /// Uses the effective provider, possibly the linked owner.
    TrackedMdl,
    /// Uses the original provider even when a linked owner qualified.
    PhysicalObject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Irql,
    OriginalProvider,
}

/// 1400F9720 and 140DF00A0. Normal type-one scatter request, OS flags
/// zero. The descriptor's flags and Windows allocation flags are distinct.
/// An error here is a failed attempt. Never retry via a different family.
pub fn route(
    device: Option<Device>,
    track_gpu: bool,
    descriptor_flags: u64,
    os: Windows,
    mut irql: impl FnMut() -> u8,
) -> Result<Route, Refused> {
    let Some(device) = device else {
        return Ok(Route::DirectMdl);
    };
    let effective = device.effective();
    if !track_gpu || descriptor_flags & (1 << 22) != 0 || !effective.tracked {
        return Ok(Route::DirectMdl);
    }
    if irql() > os.callback_irql() {
        return Err(Refused::Irql);
    }
    if !effective.physical() {
        return Ok(Route::TrackedMdl);
    }
    if irql() > os.callback_irql() {
        return Err(Refused::Irql);
    }
    if !device.provider.physical() {
        return Err(Refused::OriginalProvider);
    }
    Ok(Route::PhysicalObject)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN11: Windows = Windows {
        major: 10,
        minor: 0,
        build: 26100,
    };
    const MODERN: Provider = Provider {
        tracked: true,
        model: 0x3200,
    };
    const OLD: Provider = Provider {
        tracked: true,
        model: 0x2900,
    };
    const GPU: Device = Device {
        kind: 1,
        provider: MODERN,
        linked: false,
        owner: None,
    };

    #[test]
    fn provider_boundaries_and_invalid_models() {
        for (i, &(v, ceiling)) in MODELS.iter().enumerate() {
            for request in [0x2000, 0x2105, 0x2600, 0x3100, 0x3200] {
                let mut model = request;
                assert!(Interface(v).validate(&mut model));
                assert_eq!(model, request.min(ceiling));
                if let Some(&(_, next)) = MODELS.get(i + 1) {
                    model = request;
                    assert!(Interface(v + 1).validate(&mut model));
                    assert_eq!(model, request.min(next));
                }
            }
        }
        for invalid in [0, 0x2001, 0x2104, 0x2107, 0x2a00, 0x3300, u32::MAX] {
            let mut value = invalid;
            assert!(!Interface(0x10004).validate(&mut value));
            assert_eq!(value, invalid);
        }
        assert!(!Interface(0x6010).has_mdl_family());
        assert!(Interface(0x6011).has_mdl_family());
        assert!(!Interface(0x6012).has_mdl_family());
        assert!(Interface(0x9006).has_mdl_family());
        assert!(!Interface(0xe002).has_physical_family());
        assert!(Interface(0xe003).has_physical_family());
        assert_eq!(Interface(0xe003).initial_model(Models::default()), 0x2900);
    }

    #[test]
    fn model_selection_keeps_legacy_provider_and_orders_fallbacks() {
        let v = Interface(0x10004);
        let mut m = Models {
            global: 0x3300,
            fallback: 0x2700,
        };
        let seed = v.initial_model(m);
        assert_eq!(seed, 0x3300);
        assert_eq!(
            v.negotiate(m, seed, 0, || Some(0x3200)),
            Negotiation {
                adapter: 0x3100,
                provider: 0x3100,
                publish: true
            }
        );
        assert_eq!(v.negotiate(m, seed, 0, || Some(0x3201)).provider, 0x2700);
        m.fallback = 0x9999;
        assert_eq!(v.negotiate(m, seed, 0, || None).provider, 0x9999);
        assert_eq!(
            Interface(0x1051).negotiate(m, seed, 0, || panic!()),
            Negotiation {
                adapter: 0x1000,
                provider: seed,
                publish: true
            }
        );
        assert_eq!(
            v.negotiate(m, seed, 0x2400, || panic!()),
            Negotiation {
                adapter: 0x2400,
                provider: seed,
                publish: false
            }
        );
    }

    #[test]
    fn wddm216_replaces_general_policy_and_linked_setting_is_last() {
        let flags = |v| Interface(v).flags(ProviderFlags::default());
        let default = Isolation::settings(WIN11, None, None, None);
        assert!(default.enabled(4, true, flags(0x9006)));
        assert!(!default.enabled(2, false, flags(0x9006)));
        assert!(!default.enabled(1, false, flags(0x6011)));
        let exact = Isolation::settings(WIN11, Some(0x100), Some(0), Some(0x101));
        assert!(exact.enabled(1, false, flags(0x6011)));
        assert!(!exact.enabled(1, true, flags(0x6011)));
        assert!(!exact.enabled(1, false, flags(0x11007)));
        assert!(!exact.enabled(1, false, flags(0x6012)));
        assert!(
            !Isolation::settings(
                Windows {
                    build: 19040,
                    ..WIN11
                },
                None,
                None,
                None
            )
            .on_sli
        );
        let both = ProviderFlags {
            versions: 0x1004,
            services: 0,
        };
        assert!(!default.enabled(1, false, both));
    }

    #[test]
    fn physical_allocation_rechecks_level_and_original_provider() {
        let mut levels = [0, 1].into_iter();
        assert_eq!(
            route(Some(GPU), true, 0x200, WIN11, || levels.next().unwrap()),
            Err(Refused::Irql)
        );
        assert!(levels.next().is_none());
        assert_eq!(
            route(
                Some(GPU),
                true,
                0x200,
                Windows {
                    build: 25885,
                    ..WIN11
                },
                || 2
            ),
            Ok(Route::PhysicalObject)
        );
        assert_eq!(
            route(
                Some(GPU),
                true,
                0x200,
                Windows {
                    build: 25886,
                    ..WIN11
                },
                || 1
            ),
            Err(Refused::Irql)
        );
        let linked = Device {
            provider: OLD,
            linked: true,
            owner: Some(MODERN),
            ..GPU
        };
        assert!(linked.maps_object());
        assert_eq!(
            route(Some(linked), true, 0x200, WIN11, || 0),
            Err(Refused::OriginalProvider)
        );
        let mdls = Device {
            linked: true,
            owner: Some(OLD),
            ..GPU
        };
        let mut one = Some(0);
        assert_eq!(
            route(Some(mdls), true, 0x200, WIN11, || one.take().unwrap()),
            Ok(Route::TrackedMdl)
        );
        assert!(one.is_none());
        assert!(!mdls.maps_object());
    }

    #[test]
    fn direct_route_and_mapping_are_independent() {
        assert!(!GPU.track_gpu(Windows {
            build: 17068,
            ..WIN11
        }));
        assert!(GPU.track_gpu(Windows {
            build: 17069,
            ..WIN11
        }));
        assert_eq!(
            route(None, true, 0, WIN11, || panic!()),
            Ok(Route::DirectMdl)
        );
        assert_eq!(
            route(Some(GPU), false, 0, WIN11, || panic!()),
            Ok(Route::DirectMdl)
        );
        assert_eq!(
            route(Some(GPU), true, 1 << 22, WIN11, || panic!()),
            Ok(Route::DirectMdl)
        );
        assert!(GPU.maps_object());
        assert!(!Device { kind: 2, ..GPU }.maps_object());
        let inactive = Device {
            linked: true,
            owner: Some(Provider {
                tracked: false,
                ..MODERN
            }),
            ..GPU
        };
        assert_eq!(
            route(Some(inactive), true, 0x200, WIN11, || panic!()),
            Ok(Route::DirectMdl)
        );
        assert!(!inactive.maps_object());
        let older = Windows {
            major: 6,
            minor: 1,
            build: 7601,
        };
        assert_eq!(older.mapping_priority(0x10), 0x10);
        assert_eq!(
            Windows { minor: 2, ..older }.mapping_priority(0x10),
            0x4000_0010
        );
        assert_eq!(WIN11.mapping_priority(0x10), 0x4000_0010);
    }
}
