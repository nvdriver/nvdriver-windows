//! 621.01 ordinary allocation, layout results supplied at the action 13h
//! boundary. These fixtures do not issue controls or touch hardware.
use nv_win_abi::NtStatus;
use nv_win_core::wddm_state::{
    allocation::{placement::*, Metadata},
    AllocationInput,
};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Submit(Route),
    Release(Route, u32),
    Reserve,
    Free,
    RetainSpecial,
    ReleaseSpecial,
}

#[derive(Default)]
struct Services {
    cache: Option<(u8, Entry)>,
    events: Vec<Event>,
    request: Option<Packet>,
    reply: [u32; 10],
    reject: bool,
    exhaust: bool,
}

impl Provider for Services {
    type Handle = [u32; 6];

    fn submit(&mut self, route: Route, packet: &mut Packet) -> bool {
        self.events.push(Event::Submit(route));
        self.request = Some(*packet);
        for (off, v) in [0x70, 0x74, 0x8c, 0x98, 0x9c, 0xa0, 0xa4, 0xa8, 0xac, 0xb0]
            .into_iter()
            .zip(self.reply)
        {
            packet[off / 4] = v;
        }
        !self.reject
    }
    fn release(&mut self, route: Route, id: u32) {
        self.events.push(Event::Release(route, id));
    }
    fn entry(&mut self, kind: u8) -> Option<&mut Entry> {
        self.cache
            .as_mut()
            .and_then(|(k, e)| (*k == kind).then_some(e))
    }
    fn reserve(&mut self, words: [u32; 6]) -> Option<Self::Handle> {
        self.events.push(Event::Reserve);
        (!self.exhaust).then_some(words)
    }
    fn free(&mut self, handle: Self::Handle) {
        assert_eq!(handle[1], self.reply[4]);
        self.events.push(Event::Free);
    }
    fn retain_special(&mut self) {
        self.events.push(Event::RetainSpecial)
    }
    fn release_special(&mut self) {
        self.events.push(Event::ReleaseSpecial)
    }
}

const ROUTE: Route = Route {
    broadcast: true,
    index: 3,
};
const CTX: Context = Context {
    adapter: [1, 1],
    cap0: false,
    cap16: false,
    cap55: false,
    cap88: false,
    linked: false,
    check_range: false,
    padding: 1040,
    owner: 0x1234_5678_9012_3456,
    route: ROUTE,
};

fn fixture(flags: u32, attrs: u32) -> (AllocationInput, Metadata, Services) {
    let mut src = [0; AllocationInput::PRIVATE_BYTES];
    for (off, n) in [
        (0, 0x4e56_4441u32),
        (4, 0x10004),
        (8, 0x24a),
        (12, 0x4e56_4458),
        (0x72, 1),
        (0x76, 1),
        (0x7a, 1),
        (0x10e, 512),
        (0x112, 0x10001),
        (0xba, 3),
        (0xbe, 4),
        (0xc2, 127),
        (0xc6, 60),
        (0xde, flags),
        (0xe2, 0xaabb_ccdd),
        (0xf2, 15),
        (0xfe, 17),
        (0x102, 19),
        (0x106, 21),
        (0x10a, attrs),
        (0x11e, 0xabcd_0123),
        (0x122, 0x4110),
    ] {
        src[off..off + 4].copy_from_slice(&n.to_le_bytes());
    }
    let input = AllocationInput::decode(&mut src).unwrap();
    let mut m = Metadata::capture(&src);
    m.providers.page = 4096;
    m.providers.token = 0x9bac;
    let p = Services {
        reply: [42, 0x2800, 0x35, 16, 9, 0x123, 3, 6, 7, 6],
        ..Default::default()
    };
    (input, m, p)
}

fn field(p: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(p[offset..offset + 4].try_into().unwrap())
}

#[test]
fn ordinary_request_and_reopened_private_data() {
    let (input, mut m, mut p) = fixture(0x100_1048, 0x104);
    let mut r = m.place(
        &input,
        Context {
            cap16: true,
            linked: true,
            ..CTX
        },
        [8, 7, 6],
        &mut p,
    );
    assert_eq!(r.status(), Ok(()));
    assert_eq!(r.id(), 42);
    assert_eq!(r.kinds(), [8, 9, 6]);
    assert_eq!(r.metadata(), Some(&[16, 9, 3, 6, 0x123, 7]));
    assert!(r.alternate());
    assert_eq!(r.packing(), [0xabcd_2923, 0x4135]);
    let mut expected = [0; 46];
    for (o, n) in [
        (8, 0x13),
        (0x34, 3),
        (0x38, 0x801048),
        (0x3c, 4),
        (0x40, 0x11000),
        (0x48, 64),
        (0x4c, 127),
        (0x50, 512),
        (0x58, 15),
        (0x5c, 17),
        (0x68, 0x9012_3456),
        (0x6c, 0x1234_5678),
        (0x78, 8),
        (0x80, 19),
        (0x84, 21),
        (0x88, 0x104),
    ] {
        expected[o / 4] = n;
    }
    assert_eq!(p.request, Some(expected));
    for fill in [0, 0xff] {
        let mut dst = [fill; AllocationInput::PRIVATE_BYTES];
        m.publish(&input, &mut dst);
        for (off, n) in [
            (0xaa, 0x9bac),
            (0xde, 0x180_2848),
            (0xe2, 42),
            (0x10a, 0x135),
            (0x11e, 0xabcd_2923),
            (0x122, 0x4135),
            (0x1ae, 8),
            (0x1b2, 6),
        ] {
            assert_eq!(field(&dst, off), n, "field {off:x}");
        }
    }
    r.retire(&mut p);
    r.retire(&mut p);
    assert_eq!(
        p.events,
        [
            Event::Submit(ROUTE),
            Event::Reserve,
            Event::Release(ROUTE, 42),
            Event::Free
        ]
    );
}

#[test]
fn preflight_dispatch_and_constructor_status_are_independent() {
    for i in 0..5 {
        let (mut input, mut m, mut p) = fixture(0x1000, if i == 0 { 0x30 } else { 0 });
        if i == 1 {
            input.flags |= 0x40000;
        }
        p.reject = i == 2;
        if i == 3 {
            p.reply[0] = 0;
        }
        let mut r = m.place(
            &input,
            Context {
                cap0: true,
                adapter: if i == 4 { [2, 1] } else { [1, 1] },
                ..CTX
            },
            [7, 8, 6],
            &mut p,
        );
        assert_eq!(
            r.failure(),
            match i {
                0 | 1 => Some(&Failure::InvalidParameters),
                2 => Some(&Failure::Provider),
                _ => None,
            }
        );
        assert_eq!(r.status(), Err(NtStatus::NO_MEMORY));
        assert_eq!(r.active(), i >= 3);
        assert_eq!(p.request.is_some(), matches!(i, 2 | 3));
        if i < 3 {
            assert_eq!(r.kinds(), [7, 8, 6]);
        }
        r.retire(&mut p);
        assert_eq!(r.active(), i >= 3);
        if i == 3 {
            assert_eq!(
                p.events,
                [Event::Submit(ROUTE), Event::Reserve, Event::Free]
            );
        }
    }
}

#[test]
fn cached_kind_and_published_id_are_independent() {
    for (old, attr, new, effective, release) in [
        (0, 0, 42, 42, None),
        (17, 5, 42, 17, Some(42)),
        (17, 9, 42, 42, Some(42)),
        (17, 9, 0, 17, Some(0)),
        (17, 5, 1, 17, None),
    ] {
        let (input, mut m, mut p) = fixture(0, 0);
        p.cache = Some((
            7,
            Entry {
                id: old,
                attributes: attr,
            },
        ));
        p.reply[..3].copy_from_slice(&[new, 0, 5]);
        let mut r = m.place(&input, CTX, [7, 8, 6], &mut p);
        assert_eq!(r.id(), effective);
        let mut dst = [0; AllocationInput::PRIVATE_BYTES];
        m.publish(&input, &mut dst);
        assert_eq!(field(&dst, 0xe2), 0xaabb_ccdd);
        assert_eq!(
            p.events.len(),
            1 + usize::from(effective != new && new != 1)
        );
        r.retire(&mut p);
        let mut expected = vec![Event::Submit(ROUTE)];
        if let Some(id) = release {
            expected.push(Event::Release(ROUTE, id));
        }
        assert_eq!(p.events, expected);
        assert_eq!(
            p.cache.unwrap().1,
            if old == 0 {
                Entry {
                    id: new,
                    attributes: 5,
                }
            } else {
                Entry {
                    id: old,
                    attributes: attr,
                }
            }
        );
    }
}

#[test]
fn teardown_uses_current_entry_even_for_uncached_construction() {
    let (input, mut m, mut p) = fixture(0, 0);
    p.reply[1] = 0;
    let mut r = m.place(&input, CTX, [7, 8, 6], &mut p);
    p.cache = Some((
        7,
        Entry {
            id: 42,
            attributes: 0xffff,
        },
    ));
    r.retire(&mut p);
    assert_eq!(p.events, [Event::Submit(ROUTE)]);
}

#[test]
fn range_fallback_releases_before_installing_the_sentinel() {
    for (first, last, tag, shift, fallback) in [
        (3, 3, 8, 16, true),
        (3, 4, 8, 16, false),
        (u32::MAX, 0, 8, 16, false),
        (1, 0, 8, 16, true),
        (0, 0, 0, 63, true),
        (3, 3, 8, 80, true),
    ] {
        let (mut input, mut m, mut p) = fixture(0, 0);
        input.size = 2 << 16;
        p.reply[3] = shift;
        p.reply[5..8].copy_from_slice(&[tag, first, last]);
        let mut r = m.place(
            &input,
            Context {
                check_range: true,
                ..CTX
            },
            [7, 8, 6],
            &mut p,
        );
        assert_eq!(r.id(), if fallback { 1 } else { 42 });
        assert_eq!(r.alternate(), !fallback);
        assert_eq!(r.kinds(), if fallback { [6; 3] } else { [7, 9, 6] });
        assert_eq!(p.events.len(), if fallback { 4 } else { 2 });
        assert_eq!(r.metadata().is_none(), fallback);
        let mut dst = [0; AllocationInput::PRIVATE_BYTES];
        m.publish(&input, &mut dst);
        assert_eq!(field(&dst, 0xe2), 42);
        for o in [0xde, 0x11e] {
            assert_eq!(
                field(&dst, o) & 0x3c00,
                if fallback { 0x800 } else { 0x2800 }
            );
        }
        r.retire(&mut p);
        assert_eq!(
            p.events,
            [
                Event::Submit(ROUTE),
                Event::Reserve,
                Event::Release(ROUTE, 42),
                Event::Free
            ]
        );
    }
}

#[test]
fn metadata_exhaustion_preserves_placement_and_override() {
    let (input, mut m, mut p) = fixture(0, 0);
    p.exhaust = true;
    p.reply[7] = 3;
    let mut r = m.place(
        &input,
        Context {
            check_range: true,
            ..CTX
        },
        [7, 8, 6],
        &mut p,
    );
    assert_eq!(r.status(), Ok(()));
    assert_eq!(r.id(), 42);
    assert!(r.metadata().is_none());
    assert_eq!(r.kinds(), [7, 9, 6]);
    r.retire(&mut p);
    assert_eq!(
        p.events,
        [
            Event::Submit(ROUTE),
            Event::Reserve,
            Event::Release(ROUTE, 42)
        ]
    );
}

#[test]
fn bypass_preserves_layout_seeds_and_uses_distinct_retain_and_release_guards() {
    for (ctx, attr, expected) in [
        (
            Context { cap55: true, ..CTX },
            0,
            vec![Event::RetainSpecial, Event::ReleaseSpecial],
        ),
        (
            Context { cap88: true, ..CTX },
            0,
            vec![Event::RetainSpecial],
        ),
        (
            Context {
                adapter: [5, 2],
                ..CTX
            },
            0,
            vec![],
        ),
        (Context { cap55: true, ..CTX }, 1, vec![]),
        (Context { cap55: true, ..CTX }, 1 << 17, vec![]),
    ] {
        let (input, mut m, mut p) = fixture(0x1000, attr);
        let mut r = m.place(&input, ctx, [8, 7, 6], &mut p);
        assert_eq!(r.kinds(), [8, 7, 6]);
        assert_eq!(r.id(), 1);
        assert_eq!(r.packing(), [0xabcd_0123, 0x4110]);
        let mut dst = [0; AllocationInput::PRIVATE_BYTES];
        m.publish(&input, &mut dst);
        assert_eq!(field(&dst, 0x10a) & 3, if attr == 1 { 1 } else { 2 });
        r.retire(&mut p);
        assert_eq!(p.events, expected);
    }
}
