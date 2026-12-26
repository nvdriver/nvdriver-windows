//! Regression cases at the 621.01 selector, secondary policy and
//! DXGK_ALLOCATIONINFO boundaries. All provider answers are synthetic.

use nv_win_abi::NtStatus;
use nv_win_core::{segments::Selectors, wddm_state::allocation::access::*};

const MODERN: Versions = Versions {
    major: 10,
    build: 17069,
    provider: 0x3000,
};
const CAPS: Capabilities = Capabilities {
    cap19: true,
    cap78: true,
};
const ORDINARY: Options = Options {
    option5: false,
    option6: false,
    option7: false,
    option8: false,
    option9: false,
    has_adapter: true,
    has_controller: true,
    resource_bit: false,
    listed: false,
    share_store: false,
};

fn state(read: u8, write: u8, preferred: u8) -> State {
    State {
        selectors: Selectors {
            read,
            write,
            preferred,
            explicit: 7,
        },
        attributes: 0,
        secondary: 0,
        internal: 0,
        extension: 0x10,
        usage: 0,
    }
}

fn selectors(s: State) -> [u8; 3] {
    assert_eq!(s.selectors.explicit, 7);
    [s.selectors.read, s.selectors.write, s.selectors.preferred]
}

#[test]
fn write_restriction_precedes_folding_and_failure_preserves_prior_writes() {
    let mut s = state(2, 8, 8);
    s.secondary = 1 << 17;
    assert_eq!(
        s.select(
            MODERN,
            Capabilities {
                cap78: false,
                ..CAPS
            }
        ),
        Err(NtStatus::INVALID_PARAMETER)
    );
    assert_eq!(selectors(s), [2, 0, 2]);
    s.select(MODERN, CAPS).unwrap();
    assert_eq!(selectors(s), [1, 1, 2]);
    let mut zero = state(0, 1, 0);
    zero.select(MODERN, CAPS).unwrap();
    assert_eq!(selectors(zero), [2; 3]);
}

#[test]
fn either_capability_can_satisfy_selector_but_pin_requires_its_own() {
    for cap19 in [false, true] {
        for cap78 in [false, true] {
            let mut s = state(2, 2, 8);
            s.secondary = 1 << 17;
            s.attributes = 0x402;
            assert_eq!(
                s.select(MODERN, Capabilities { cap19, cap78 }).is_ok(),
                cap19 || cap78
            );
            if cap19 || cap78 {
                assert_eq!(selectors(s), [1, 1, 2]);
                assert_eq!(s.restrict(cap19, 0x3000, 0, false, ORDINARY).is_ok(), cap19);
                assert_ne!(s.attributes & 0x40000, 0);
                assert_eq!(s.attributes & 0x800 != 0, cap19);
            }
        }
    }
}

#[test]
fn existing_checks_are_unsigned_and_precede_bit_removal_and_usage_override() {
    for (major, build, reject) in [
        (9, u32::MAX, false),
        (10, 17068, false),
        (10, 17069, true),
        (11, 0, false),
        (10, u32::MAX, true),
    ] {
        let mut s = state(3, 1, 8);
        s.internal = 1 << 16;
        s.attributes = 2;
        s.usage = 0x200000;
        let result = s.select(
            Versions {
                major,
                build,
                ..MODERN
            },
            CAPS,
        );
        assert_eq!(result.is_err(), reject);
        assert_eq!(selectors(s), if reject { [3, 1, 2] } else { [1; 3] });
    }
    let mut s = state(3, 1, 2);
    s.internal = 1 << 16;
    s.select(MODERN, CAPS).unwrap();
    assert_eq!(selectors(s), [2, 0, 2]);
}

#[test]
fn primary_override_uses_model_cpu_visibility_and_both_usage_bits() {
    for (provider, visible, usage, expected) in [
        (0x2fff, true, 4, 1),
        (0x3000, true, 4, 0x40),
        (0x3000, false, 4, 1),
        (0x2fff, false, 0x14, 1),
        (0x2fff, false, 0x1000004, 1),
        (0x3000, false, 0x1000014, 2),
        (0x3000, false, 0x1200014, 1),
    ] {
        let mut s = state(0x40, 0x40, 0x40);
        s.attributes = 0x800;
        s.internal = u32::from(visible) << 26;
        s.usage = usage;
        s.select(Versions { provider, ..MODERN }, CAPS).unwrap();
        assert_eq!(selectors(s), [expected; 3]);
    }
}

#[test]
fn history_survives_cpu_visibility_restrictions_and_cached_mask_recomputes_d11() {
    for (read, attr, usage, after, flags) in [
        (0x40, 0x800, 0, 0, 5),
        (0x41, 0, 0, 0x800, 5),
        (1, 1 << 59, 0x40000, (1 << 59) | 0x800, 0x1c008),
        (1, (1 << 59) | 0x400, 0, (1 << 59) | 0xc00, 0x24000),
    ] {
        let mut s = state(read, read, 1);
        s.attributes = attr;
        s.usage = usage;
        s.restrict(true, 0x3000, 0, false, ORDINARY).unwrap();
        assert_eq!(s.attributes, after);
        assert_eq!(s.publish(0x3000, 4096, false, false).flags, flags);
    }
}

#[test]
fn prebuilt_layout_preserves_surface_attributes_and_fresh_is_additive() {
    for (prebuilt, attr, usage, expected) in [
        (true, 2, 0, 2),
        (false, 2, 0, 0x40002),
        (false, 0x40000, 0, 0x40000),
        (true, 1 << 35, 4, 0),
        (false, 1 << 35, 4, 0x40000),
    ] {
        let mut s = state(2, 2, 2);
        s.attributes = attr;
        s.usage = usage;
        s.restrict(false, 0x3000, 0, prebuilt, ORDINARY).unwrap();
        assert_eq!(s.attributes, expected);
    }
}

#[test]
fn resource_rejection_preserves_changes_before_option9_and_skips_extension() {
    let mut s = state(2, 2, 2);
    s.attributes = 0xa;
    s.secondary = (1 << 21) | (1 << 23);
    s.extension = 0x18;
    let opts = Options {
        option6: true,
        option7: true,
        option8: true,
        resource_bit: true,
        share_store: true,
        ..ORDINARY
    };
    assert_eq!(
        s.restrict(false, 0x3000, 0, false, opts),
        Err(NtStatus::INVALID_PARAMETER)
    );
    assert_eq!(s.secondary, (1 << 19) | (1 << 21) | (1 << 23) | (1 << 25));
    assert_eq!(s.attributes, (1 << 63) | (1 << 58) | (1 << 54) | 0x4000a);
    assert_eq!(s.extension, 0x18);
    s.restrict(
        false,
        0x3000,
        0,
        false,
        Options {
            option9: true,
            ..opts
        },
    )
    .unwrap();
    assert_eq!(s.extension, 0x14);
    assert_eq!(s.secondary & (1 << 20), 0);
}

#[test]
fn registration_is_recomputed_and_option7_prefers_secondary_bit26() {
    let opts = Options {
        option6: true,
        option7: true,
        option8: true,
        listed: true,
        ..ORDINARY
    };
    let mut s = state(1, 1, 1);
    s.attributes = (1 << 63) | 0x4000a;
    s.secondary = (1 << 7) | (1 << 26);
    s.restrict(false, 0x3000, 0, false, opts).unwrap();
    assert_eq!(s.attributes, 0x4000a);
    assert_eq!(
        s.secondary,
        (1 << 7) | (1 << 11) | (1 << 19) | (1 << 20) | (1 << 26)
    );
    s.secondary = 0;
    s.restrict(false, 0x3000, 0, false, opts).unwrap();
    assert_eq!(s.attributes, 0x4000a | (1 << 58) | (1 << 54));
    assert_ne!(s.secondary & (1 << 25), 0);
}

#[test]
fn notification_copy_precedes_late_physical_and_map_aperture_overrides() {
    for (provider, flags) in [(0x28ff, 1), (0x2900, 0xa201)] {
        let mut s = state(2, 2, 2);
        s.secondary = (1 << 23) | (1 << 27);
        s.internal = 1 << 23;
        s.restrict(
            false,
            provider,
            0,
            false,
            Options {
                share_store: true,
                ..ORDINARY
            },
        )
        .unwrap();
        assert_eq!(s.extension, 0x1c);
        assert_eq!(
            s.publish(provider, 65536, true, false),
            Publication {
                flags,
                flags2: 1,
                alignment: 65536
            }
        );
        assert_eq!(s.publish(provider, 4096, false, true).flags, flags | 0x8000);
    }
}

#[test]
fn projection_uses_distinct_provider_thresholds_and_alignment_override() {
    let mut s = state(1, 1, 1);
    s.secondary = 1 << 17;
    s.attributes = 1 << 40;
    s.usage = 1 << 17;
    s.restrict(false, 0x2900, 1 << 17, false, ORDINARY).unwrap();
    for (provider, flags) in [
        (0x20ff, 0x18081),
        (0x2100, 0x18001),
        (0x28ff, 0x18001),
        (0x2900, 0x1a001),
    ] {
        assert_eq!(
            s.publish(provider, 0x1000, true, false),
            Publication {
                flags,
                flags2: 0,
                alignment: 0x2000_0000
            }
        );
    }
}
