//! Synthetic ordinary WDDM layouts. Compare state at the 12h control
//! boundary, before placement, with 621.01 constructor transitions.

use nv_win_abi::NtStatus;
use nv_win_core::wddm_state::{
    allocation::{
        layout::{Descriptor, Options},
        placement::Packet,
        query::*,
        Metadata,
    },
    AllocationInput,
};

const OPTIONS: Options = Options {
    cap0: false,
    cap88: false,
    extended_mask: false,
    preserve_cache: true,
    align_pitch: false,
    granularity: 0,
};
const UNIT: Component = Component {
    bytes: 0,
    alignment: 1,
};
const DEVICE: Device = Device {
    first_bytes: 0,
    first_alignment: std::num::NonZeroU32::MIN,
    components: [UNIT; 5],
    last: UNIT,
    alignment_override: None,
    segment_rounding: false,
};
const POLICY: Policy<'static> = Policy {
    device: Some(&DEVICE),
    adapter_mode: 1,
    granularity: 0,
    prefer_large: false,
    allow_promotion: false,
    aligned_pair: false,
    side_record: true,
    round_promoted_size: false,
    fixed_extent: 0,
};

fn word(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
struct Case {
    input: AllocationInput,
    m: Metadata,
    d: Descriptor,
    primary: Packet,
    out: Output,
}
impl Case {
    fn new(extra: &[(usize, u32)]) -> Self {
        let mut data = [0; AllocationInput::PRIVATE_BYTES];
        let base = [
            (0, 0x4e56_4441),
            (4, 0x10004),
            (8, 0x24a),
            (12, 0x4e56_4458),
            (0x72, 1),
            (0x76, 1),
            (0x7a, 1),
            (0x10e, 128),
            (0x112, 0x1234),
            (0x6a, 16),
            (0x30, 29),
            (0x34, 13),
            (0x58, 7),
            (0x5c, 1),
        ];
        for &(off, n) in base.iter().chain(extra) {
            data[off..off + 4].copy_from_slice(&n.to_le_bytes());
        }
        let input = AllocationInput::decode(&mut data).unwrap();
        Self {
            input,
            m: Metadata::capture(&data),
            d: Descriptor::default(),
            primary: [u32::MAX; 46],
            out: Output::default(),
        }
    }
    fn normalize(&mut self, options: Options) -> Result<(), NtStatus> {
        self.m
            .normalize_layout(&mut self.input, options, &mut self.d)
    }
    fn resolve(
        &mut self,
        policy: &Policy,
        cache: &mut Threshold,
        svc: &mut Services,
    ) -> Result<(), NtStatus> {
        Query {
            descriptor: &mut self.d,
            primary: &mut self.primary,
            output: &mut self.out,
        }
        .resolve(&mut self.m, &mut self.input, policy, cache, svc)
    }
    fn project(&self, off: usize) -> u32 {
        let mut dst = [0; AllocationInput::PRIVATE_BYTES];
        self.m.publish(&self.input, &mut dst);
        word(&dst, off)
    }
}

#[test]
fn prebuilt_pixel_units_and_public_dimensions_use_distinct_tables() {
    for (i, unit) in [1, 1, 2, 3, 4, 8, 16].into_iter().enumerate() {
        for (mode, samples, x, y) in [
            (0, 0, 0, 0),
            (1, 2, 1, 0),
            (2, 4, 1, 1),
            (3, 4, 1, 1),
            (4, 0, 0, 0),
            (5, 8, 2, 1),
            (7, 4, 1, 1),
            (8, 4, 1, 1),
            (9, 8, 2, 1),
            (10, 0, 0, 0),
        ] {
            let mut c = Case::new(&[
                (0xee, 1),
                (0xc2, 69),
                (0xc6, 47),
                (0xde, (mode << 4) | i as u32),
            ]);
            c.normalize(OPTIONS).unwrap();
            assert_eq!(c.d.width, 69);
            assert_eq!(c.d.height, 47);
            assert_eq!(c.input.pitch, 69 * unit);
            assert_eq!(c.project(0x6e), unit);
            assert_eq!(c.project(0x30), 69 >> x);
            assert_eq!(c.project(0x34), 47 >> y);
            let public = c.m.surface.describe(None, 0x2600);
            assert_eq!(
                (public.width, public.height, public.multisample),
                (69 >> x, 47 >> y, [samples, 1])
            );
        }
    }
}

#[test]
fn invalid_prebuilt_records_keep_earlier_mutations_only() {
    let mut c = Case::new(&[
        (0xee, 1),
        (0xc2, 5),
        (0xc6, 63),
        (0xde, 7),
        (0x6e, 33),
        (0xce, 888),
    ]);
    assert_eq!(c.normalize(OPTIONS), Err(NtStatus::INVALID_PARAMETER));
    assert_eq!(
        (c.d.rows, c.d.size, c.input.pitch, c.project(0x6e)),
        (63, 888, 128, 33)
    );
    let mut c = Case::new(&[(0xee, 1), (0xc2, 5), (0xc6, 63), (0xde, 3), (0x10, 1 << 26)]);
    assert_eq!(c.normalize(OPTIONS), Err(NtStatus::INVALID_PARAMETER));
    assert_eq!(
        (c.input.pitch, c.project(0x6e), c.input.extent()),
        (15, 3, 16384)
    );
    assert_eq!((c.d.rows, c.input.width), (63, 29));
}

#[test]
fn paired_normalization_preserves_the_prebuilt_height() {
    let mut c = Case::new(&[(0xee, 1), (0xc6, 32), (0x10, 1 << 26), (0xca, 64)]);
    c.normalize(Options {
        granularity: 1000,
        ..OPTIONS
    })
    .unwrap();
    assert_eq!((c.input.rows, c.d.rows, c.d.height), (16, 16, 32));
    assert_eq!((c.d.size, c.input.extent()), (5000, 5000));
    let mut c = Case::new(&[(0xee, 1), (0xc6, 3), (0xc2, 0)]);
    c.normalize(OPTIONS).unwrap();
    assert_eq!(c.input.pitch, 4096);
}

#[test]
fn fresh_record_reconstruction_and_query_flags_are_not_interchangeable() {
    for (flags, ty) in [
        (0, 2),
        (0x80, 3),
        (0x20, 2),
        (0x30, 1),
        (0x38, 0),
        (0x3a, 8),
    ] {
        let mut c = Case::new(&[
            (0x10, flags | (1 << 29)),
            (0x11e, 0x1801008),
            (0x122, 0x300004),
            (0x6e, 0),
            (0xe2, 0x1234),
            (0xf2, 0x45),
            (0xfe, 0xabcd),
            (0x102, 0x55),
        ]);
        c.d.height = 0xfeed;
        c.normalize(Options {
            extended_mask: true,
            preserve_cache: false,
            ..OPTIONS
        })
        .unwrap();
        assert_eq!(c.d.height, 0xfeed);
        assert_eq!(
            (c.d.surface_type, c.d.flags, c.d.width, c.d.rows),
            (ty, 0x40200000, 128, 16)
        );
        assert_eq!((c.d.primary, c.d.secondary), (0x1008, 0x28));
        assert_eq!(c.project(0x6e), 1);
        let r = c.m.layout_record();
        assert_eq!(
            (word(r, 0x28), word(r, 0x38), word(r, 0x44), word(r, 0x48)),
            (0, 0x45, 0xabcd, 0)
        );
        assert_eq!(r[0x3c..0x44], [255; 8]);
    }
    let mut c = Case::new(&[(0xf2, 9), (0x20, 4), (0x11e, 0x3000), (0x122, 4)]);
    c.normalize(Options {
        cap0: true,
        align_pitch: true,
        ..OPTIONS
    })
    .unwrap();
    assert_eq!(
        (c.d.primary, c.d.secondary, c.input.pitch, c.d.size),
        (0x800000, 4, 512, 8192)
    );
    let r = c.m.layout_record();
    assert_eq!(
        (word(r, 0x10), word(r, 0x14), word(r, 0x24), word(r, 0x38)),
        (128, 0x1234, 0, 0)
    );
}

#[derive(Default)]
struct Services {
    requests: Vec<Packet>,
    extent: u64,
    extra: u32,
    alignment: u32,
    kind: u32,
    post: u32,
    reject: bool,
    threshold_calls: usize,
    version: u32,
    instances: Option<Instances>,
    selector: Option<u32>,
}
impl Services {
    fn new() -> Self {
        Self {
            extent: 0x10203,
            extra: 5,
            alignment: 0x1000,
            kind: 6,
            version: 0x2600,
            ..Self::default()
        }
    }
}
impl Provider for Services {
    fn query(&mut self, q: &mut Packet) -> bool {
        self.requests.push(*q);
        if self.requests.len() > 1 {
            q[0x54 / 4] = 0x100 + self.requests.len() as u32;
            q[0x58 / 4] = 0xffff;
            return false;
        }
        q[0x38 / 4] = self.extent as u32;
        q[0x3c / 4] = (self.extent >> 32) as u32;
        q[0x48 / 4] = 1024;
        q[0x2c / 4] = self.post;
        q[0x4c / 4] = self.extra;
        q[0x50 / 4] = self.alignment;
        q[0x54 / 4] = self.kind;
        q[0x58 / 4] = 1025;
        !self.reject
    }
    fn supports_promotion(&mut self) -> bool {
        self.threshold_calls += 1;
        self.version >= 0x2100
    }
    fn instances(&mut self) -> Option<&mut Instances> {
        self.instances.as_mut()
    }
    fn segment(&mut self) -> u32 {
        self.selector.unwrap()
    }
    fn segment_granularity(&mut self, segment: u32) -> u32 {
        assert_eq!(segment, 2);
        65536
    }
}

#[test]
fn independent_alternates_consume_outputs_even_after_failure() {
    for (post, kinds) in [(0x0600_3000, [7, 2, 3]), (0x3000, [7, 7, 2])] {
        let mut c = Case::new(&[(0x11e, 0x3000)]);
        c.normalize(OPTIONS).unwrap();
        let mut svc = Services {
            post,
            kind: 7,
            ..Services::new()
        };
        c.resolve(&POLICY, &mut Threshold::default(), &mut svc)
            .unwrap();
        assert_eq!(c.out.kinds, kinds);
        assert_eq!(c.out.padding, Some(1025));
        assert_eq!(c.project(0x1ae), 7);
        assert_eq!(c.project(0x1b2), u32::from(kinds[2]));
        let mut expected = [0; 46];
        for (o, v) in [
            (8, 0x12),
            (0x28, 2),
            (0x2c, 0x803000),
            (0x30, 0x40000000),
            (0x38, 0x1234),
            (0x40, 16),
            (0x44, 128),
            (0x48, 128),
            (0x5c, 8),
        ] {
            expected[o / 4] = v;
        }
        assert_eq!(svc.requests[0], expected);
        let mut alternate = c.primary;
        if post != 0x3000 {
            alternate[0x2c / 4] = 0x3000;
            assert_eq!(svc.requests[1], alternate);
        }
        alternate[0x2c / 4] = 0x2000000;
        assert_eq!(svc.requests.last(), Some(&alternate));
        assert_eq!(c.input.extent(), 0x10203);
        assert_eq!(c.input.size, 0x20000);
        assert_eq!(c.input.pitch, 1024);
        assert_eq!(word(c.m.layout_record(), 0x1c), 0x1ffff);
    }
}

#[test]
fn late_invalid_alignment_and_invalid_kind_keep_partial_query_state() {
    for (reject, kind, alignment, expected) in [
        (true, 9, 4, NtStatus::NO_MEMORY),
        (false, 9, 4, NtStatus::INVALID_PARAMETER),
        (false, 6, 0, NtStatus::INVALID_PARAMETER),
        (false, 6, 3, NtStatus::INVALID_PARAMETER),
    ] {
        let mut c = Case::new(&[]);
        c.normalize(OPTIONS).unwrap();
        let before = c.input.size;
        let mut svc = Services {
            reject,
            kind,
            alignment,
            ..Services::new()
        };
        let mut cache = Threshold::default();
        assert_eq!(c.resolve(&POLICY, &mut cache, &mut svc), Err(expected));
        assert_eq!(c.input.size, before);
        assert_eq!(c.input.pitch, if reject { 128 } else { 1024 });
        assert_eq!(
            c.out.kinds,
            if reject {
                [0; 3]
            } else if kind == 9 {
                [9, 0, 0]
            } else {
                [6; 3]
            }
        );
        assert_eq!(c.out.alignment, if kind == 9 { 0 } else { alignment });
        assert_eq!(cache.0, None);
        assert_eq!(c.m.providers.page, 0);
    }
}

#[test]
fn absent_service_does_not_determine_the_initial_alignment() {
    for adapter_mode in [1, 2] {
        let mut c = Case::new(&[]);
        c.normalize(OPTIONS).unwrap();
        let mut svc = Services::new();
        let pol = Policy {
            device: None,
            adapter_mode,
            ..POLICY
        };
        let result = c.resolve(&pol, &mut Threshold::default(), &mut svc);
        assert!(svc.requests.is_empty());
        assert_eq!(
            c.primary[0x50 / 4],
            if adapter_mode == 1 { 0 } else { 4096 }
        );
        if adapter_mode == 1 {
            assert_eq!(result, Err(NtStatus::INVALID_PARAMETER));
        } else {
            assert_eq!(result, Ok(()));
            assert_eq!(c.out.page, 4096);
        }
    }
}

#[test]
fn threshold_is_cached_independently_of_the_promoted_size_test() {
    let mut cache = Threshold::default();
    for (n, version, page, len, alignment, calls) in [
        (0x20_0001, 0x2000, 1, 0x21_0000, 65536, 1),
        (0x20_0001, 0x2600, 1, 0x21_0000, 65536, 0),
        (0x80_0001, 0x2600, 3, 0xa0_0000, 0x20_0000, 1),
        (0x80_0001, 0x2000, 3, 0x81_0000, 0x20_0000, 1),
        (0x20_0000, 0x2600, 3, 0x20_0000, 0x20_0000, 1),
    ] {
        let mut c = Case::new(&[(0x20, 1 << 25)]);
        c.normalize(OPTIONS).unwrap();
        let mut svc = Services {
            extent: n,
            extra: 0,
            version,
            ..Services::new()
        };
        let pol = Policy {
            allow_promotion: true,
            round_promoted_size: true,
            ..POLICY
        };
        c.resolve(&pol, &mut cache, &mut svc).unwrap();
        assert_eq!(cache.0, Some(0x800000));
        assert_eq!(c.out.page, page);
        assert_eq!(c.input.size, len);
        assert_eq!(c.out.alignment, alignment);
        assert_eq!(svc.threshold_calls, calls);
    }
}

#[test]
fn forced_selector_keeps_the_earlier_alignment_step() {
    for allow in [false, true] {
        let mut c = Case::new(&[(0x18, 1 << 15)]);
        c.normalize(OPTIONS).unwrap();
        let pol = Policy {
            allow_promotion: allow,
            ..POLICY
        };
        let result = c.resolve(&pol, &mut Threshold::default(), &mut Services::new());
        if allow {
            result.unwrap();
            assert_eq!(
                (c.out.page, c.input.size, c.out.alignment),
                (3, 0x200000, 65536)
            );
        } else {
            assert_eq!(result, Err(NtStatus::INVALID_PARAMETER));
            assert_eq!(c.out.page, 4096);
            assert_eq!(c.m.providers.page, 0);
        }
    }
}

#[test]
fn special_components_stack_before_query_and_final_overrides_follow_fixed_size() {
    let mut c = Case::new(&[
        (0x20, 0x240000),
        (0x24, 0x20000000),
        (0x10, (1 << 30) | 0x400),
    ]);
    c.normalize(OPTIONS).unwrap();
    let device = Device {
        first_bytes: 9,
        first_alignment: 7.try_into().unwrap(),
        components: [Component {
            bytes: 2,
            alignment: 8,
        }; 5],
        last: Component {
            bytes: 9,
            alignment: 16,
        },
        alignment_override: Some(91),
        segment_rounding: true,
    };
    let pol = Policy {
        device: Some(&device),
        fixed_extent: 456,
        ..POLICY
    };
    let mut svc = Services {
        selector: Some(2),
        ..Services::new()
    };
    c.resolve(&pol, &mut Threshold::default(), &mut svc)
        .unwrap();
    // 9 -> 18 -> 26 -> 34 -> 42 -> 50, then 64+9.
    assert_eq!(svc.requests[0][0x38 / 4], 73);
    assert_eq!(c.input.extent(), 456);
    assert_eq!(
        (c.out.page, c.out.alignment, c.input.size),
        (4096, 91, 65536)
    );
}

#[test]
fn prior_instance_count_and_topology_produce_separate_extent_and_storage() {
    for (requested, count, extent) in [
        (None, 2, 0x1234),
        (Some(0), 0, 0),
        (Some(1), 1, 0x91a),
        (Some(4), 4, 0x40000),
    ] {
        let mut c = Case::new(&[(0x14, 1 << 31)]);
        c.normalize(OPTIONS).unwrap();
        c.d.size = 0x10000;
        let mut instances = Instances {
            count: 2,
            records: requested.map(|value| Counts {
                value,
                flags: 1 << 29,
                option18: 0x27,
                enable_bit11: true,
            }),
        };
        instances.scale(&mut c.m, &mut c.input, &mut c.d);
        assert_eq!(instances.count, count);
        assert_eq!(c.input.extent(), extent);
        assert_eq!(c.d.size, u64::from(count) << 16);
        assert_eq!(c.d.rows, 16 * count);
        assert_eq!(word(c.m.layout_record(), 0xc), c.d.rows);
        assert_eq!(
            c.m.attributes2,
            if requested.is_some() {
                (1 << 39) | (1 << 11)
            } else {
                0
            }
        );
        assert_eq!(c.project(0x4c), if requested.is_some() { 7 } else { 0 });
    }
}

#[test]
fn paging_reads_the_captured_unit_even_before_a_transient_query() {
    for (primary, width) in [1, 1, 2, 3, 4, 8, 16].into_iter().enumerate() {
        let case = Case::new(&[
            (0xee, 4),
            (0xde, 0x800 | primary as u32),
            (0x6e, 12),
            (0x28, 0xf02a),
        ]);
        let fmt = case.m.fill_surface(&case.input).unwrap().format;
        assert_eq!((fmt.width, fmt.selector), (width, 0x2a));
    }
    let invalid = Case::new(&[(0xee, 4), (0xde, 7)]);
    assert_eq!(
        invalid.m.fill_surface(&invalid.input).unwrap_err(),
        NtStatus::INVALID_PARAMETER
    );
    for (stored, width) in [(0, 1), (1, 1), (4, 4), (12, 12)] {
        let case = Case::new(&[(0x6e, stored)]);
        assert_eq!(
            case.m.fill_surface(&case.input).unwrap().format.width,
            width
        );
    }
}
