//! 621.01 private Device control. Synthetic owners and forwarding services.
use super::*;
use crate::mmu::process::ProcessRanges;
use core::cell::Cell;
const H: u32 = 0x3040;
const R: Handles = Handles {
    client: 0x312,
    device: 0x1001,
    subdevice: 0x2001,
};
const S: Handles = Handles { client: 0x313, ..R };

#[derive(Default)]
struct TestProvider<'a> {
    levels: Option<&'a [directory::Level<'a>]>,
    mask_big: u64,
    selector: u64,
    prep_status: u32,
    prepared: usize,
    last: Option<(usize, u64, u64, u64)>,
    context: bool,
    context_calls: usize,
    state: (u8, u8),
    no_context: bool,
    mask: u32,
    wrong: u32,
    tokens: Cell<usize>,
    flags: u8,
    route: Option<bool>,
    calls: [usize; 2],
    status: u32,
    other: usize,
}
impl Execution for TestProvider<'_> {
    fn context_present(&self) -> bool {
        !self.no_context
    }
    fn selected(&self) -> u32 {
        assert!(!self.no_context);
        self.mask
    }
    fn current_token(&self) -> u64 {
        assert_ne!(self.mask, 0);
        self.tokens.set(self.tokens.get() + 1);
        1 << 40
    }
    fn lock_owner(&self, index: u32) -> u64 {
        assert_ne!(self.mask & (1 << index), 0);
        if self.wrong & (1 << index) != 0 {
            0
        } else {
            1 << 40
        }
    }
}
impl transport::Transport for TestProvider<'_> {
    fn adapter_state(&self) -> (u8, u8) {
        self.state
    }
    fn synchronized<T>(&mut self, _: impl FnOnce(&mut Self) -> T) -> T {
        panic!("unexpected multi-owner lock")
    }
    fn send(&mut self, _: transport::Message<'_>) -> NvStatus {
        panic!("unexpected resource message")
    }
}
impl Provider for TestProvider<'_> {
    fn forwarding(&self, _: Target) -> Forwarding {
        Forwarding {
            channel: self.flags & 1 != 0,
            embedded: self.flags & 2 != 0,
            local_directory: self.flags & 4 != 0,
        }
    }
    fn device_context(&mut self, owner: Target) -> bool {
        assert_eq!(owner, Target::from(R));
        self.context_calls += 1;
        self.context
    }
    fn prepare(
        &mut self,
        owner: Target,
        space: Binding<'_>,
        address: u64,
    ) -> Result<Directory<'_>, directory::Error> {
        assert_eq!(owner, Target::from(R));
        self.prepared += 1;
        self.last = Some((space.slot(), space.low(), space.page(), address));
        if self.prep_status != 0 {
            return Err(directory::Error::Method(NvStatus(self.prep_status)));
        }
        Ok(Directory {
            levels: self.levels.ok_or(directory::Error::Unresolved)?,
            big_mask: self.mask_big,
            selector: self.selector,
        })
    }
    fn request_gpu(&mut self, _: Handles) -> Option<bool> {
        assert_ne!(self.flags, 0);
        self.route
    }
    fn forward(
        &mut self,
        route: Route,
        owner: Target,
        command: u32,
        packet: &mut [u8],
    ) -> NvStatus {
        assert_eq!(owner, Target::from(R));
        match command {
            QUERY => {
                assert_eq!(packet.len(), 208);
                packet[20] = 42;
            }
            ASSOCIATE => assert_eq!(packet, H.to_le_bytes()),
            _ => panic!("unexpected forward"),
        }
        self.calls[usize::from(route == Route::Embedded)] += 1;
        NvStatus(self.status)
    }
    fn submit(&mut self, _: Request<'_>) -> NvStatus {
        self.other += 1;
        NvStatus::NOT_SUPPORTED
    }
}
fn device(ns: &mut Namespace, owner: Handles, mode: u32) {
    ns.client(owner.client).unwrap();
    let mut p = [0; 56];
    p[4..8].copy_from_slice(&owner.client.to_le_bytes());
    p[16..20].copy_from_slice(&0x131eu32.to_le_bytes());
    p[24..32].copy_from_slice(&(4u64 << 30).to_le_bytes());
    p[48..52].copy_from_slice(&mode.to_le_bytes());
    ns.device(owner, &mut p).unwrap();
}
fn setup<'a>() -> TestProvider<'a> {
    TestProvider {
        mask: 1,
        ..TestProvider::default()
    }
}
fn alloc(ns: &mut Namespace, owner: Handles, provider: &mut TestProvider) {
    let mut ranges = ProcessRanges::new(8);
    ranges.private.bytes = 4 << 30;
    let mut packet = ranges.private.allocation();
    assert_eq!(
        ns.dispatch(
            Request::Allocate {
                owner,
                handle: H,
                class: 0x90f1,
                packet: &mut packet
            },
            provider
        ),
        Some(NvStatus::OK)
    );
}
fn bind(
    ns: &mut Namespace,
    owner: Handles,
    h: u32,
    provider: &mut TestProvider,
) -> Option<NvStatus> {
    ns.dispatch(
        Request::Associate {
            owner,
            command: ASSOCIATE,
            packet: &mut h.to_le_bytes(),
        },
        provider,
    )
}
#[test]
fn private_registration_1812_to_1809() {
    let mut ns = Namespace {
        server: RmServer::new(),
    };
    let mut provider = setup();
    device(&mut ns, R, 0);
    device(&mut ns, S, 0);
    alloc(&mut ns, R, &mut provider);
    let explicit = ns.server.resolve_va(R.client, R.device, H).unwrap();
    assert_eq!(explicit.low, 4 << 30);
    let index = ns.server.device_index(R.client, R.device).unwrap();
    assert_ne!(
        ns.server.dispatch_control_params(
            None,
            R.client,
            R.device,
            ASSOCIATE,
            &mut H.to_le_bytes()
        ),
        NvStatus::OK
    );
    assert!(ns.server.objects[index].va.is_none());
    assert_eq!(
        bind(&mut ns, S, H, &mut provider),
        Some(NvStatus::INVALID_OBJECT_HANDLE)
    );
    assert_eq!(bind(&mut ns, R, H, &mut provider), Some(NvStatus::OK));
    assert_eq!(
        bind(&mut ns, R, H, &mut provider),
        Some(NvStatus::INVALID_OBJECT_HANDLE)
    );
    assert_eq!(
        ns.server.resolve_va(R.client, R.device, 0).unwrap(),
        explicit
    );
    assert_eq!(ns.free(R.client, H), NvStatus::OK);
    assert_eq!(
        ns.server.resolve_va(R.client, R.device, 0).unwrap(),
        explicit
    );
    assert_eq!(
        ns.server.resolve_va(R.client, R.device, H),
        Err(NvStatus::OBJECT_NOT_FOUND)
    );
    alloc(&mut ns, S, &mut provider);
    assert_eq!(bind(&mut ns, S, H, &mut provider), Some(NvStatus::OK));
    let j = ns.server.device_index(S.client, S.device).unwrap();
    assert_ne!(ns.server.objects[index].va, ns.server.objects[j].va);
    for h in [R, S] {
        assert_eq!(ns.free(h.client, h.client), NvStatus::OK);
    }
    assert_eq!((provider.calls, provider.other), ([0, 0], 0));
}
#[test]
fn gates_precede_handle_validation_and_failed_transport_keeps_assignment() {
    for flags in 1..=3 {
        for target in [None, Some(false), Some(true)] {
            let mut ns = Namespace {
                server: RmServer::new(),
            };
            device(&mut ns, R, 2);
            let mut provider = TestProvider {
                flags,
                route: target,
                status: 0x56,
                ..TestProvider::default()
            };
            alloc(&mut ns, R, &mut provider);
            for (mask, wrong, absent) in
                [(1, 0, true), (0, 0, false), (0x8000_0001, 1 << 31, false)]
            {
                provider.no_context = absent;
                provider.mask = mask;
                provider.wrong = wrong;
                assert_eq!(
                    bind(&mut ns, R, 0, &mut provider),
                    Some(NvStatus::INVALID_LOCK_STATE)
                );
            }
            provider.mask = 1;
            assert_eq!(
                bind(&mut ns, R, 0, &mut provider),
                Some(NvStatus::INVALID_ARGUMENT)
            );
            assert_eq!(
                bind(&mut ns, R, R.device, &mut provider),
                Some(NvStatus::INVALID_OBJECT_HANDLE)
            );
            assert_eq!(
                bind(&mut ns, R, H, &mut provider),
                Some(NvStatus(if target.is_some() { 0x56 } else { 0x1a }))
            );
            assert_eq!(
                bind(&mut ns, R, H, &mut provider),
                Some(NvStatus::INVALID_OBJECT_HANDLE)
            );
            assert_eq!(
                provider.calls,
                [
                    usize::from(target == Some(false)),
                    usize::from(target == Some(true))
                ]
            );
            assert_eq!(
                ns.server.resolve_va(R.client, R.device, 0),
                Err(NvStatus(0x40))
            );
            assert!(ns.server.resolve_va(R.client, R.device, H).is_ok());
        }
    }
}

#[test]
fn adapter_transition_blocks_registration_but_not_release() {
    for a in 0..=4 {
        for b in 0..=4 {
            let mut ns = Namespace {
                server: RmServer::new(),
            };
            device(&mut ns, R, 0);
            let mut p = setup();
            alloc(&mut ns, R, &mut p);
            p.state = (a, b);
            let blocked = [(2, 1), (3, 1), (1, 2), (2, 2), (2, 3), (3, 3)].contains(&p.state);
            let result = bind(&mut ns, R, H, &mut p);
            assert_eq!(result, if blocked { None } else { Some(NvStatus::OK) });
            assert_eq!(
                ns.dispatch(
                    Request::Control {
                        client: R.client,
                        object: H,
                        command: 0x90f1_0104,
                        packet: &mut [0; 32]
                    },
                    &mut p
                ),
                Some(NvStatus::NOT_SUPPORTED)
            );
            assert_eq!(p.other, 1);
            assert_eq!(
                ns.dispatch(
                    Request::Free {
                        owners: &[R],
                        handle: H,
                        class: 0x90f1
                    },
                    &mut p
                ),
                Some(NvStatus::OK)
            );
            let index = ns.server.device_index(R.client, R.device).unwrap();
            assert_eq!(ns.server.objects[index].va.is_some(), !blocked);
            assert_eq!(ns.free(R.client, R.client), NvStatus::OK);
        }
    }
}
#[test]
fn query_must_resolve_assigned_va_before_provider() {
    let mut ns = Namespace {
        server: RmServer::new(),
    };
    let mut p = setup();
    device(&mut ns, R, 2);
    alloc(&mut ns, R, &mut p);
    assert_eq!(bind(&mut ns, R, H, &mut p), Some(NvStatus::OK));
    let mut packet = [0u8; 208];
    packet[..8].copy_from_slice(&(4u64 << 30).to_le_bytes());
    let mut send = |p: &mut TestProvider| {
        ns.dispatch(
            Request::Control {
                client: R.client,
                object: R.device,
                command: QUERY,
                packet: &mut packet,
            },
            p,
        )
    };
    p.mask = 0;
    let a = send(&mut p);
    p.mask = 1;
    let b = send(&mut p);
    assert_eq!(
        (a, b, p.other),
        (Some(NvStatus(0x2f)), Some(NvStatus(0x40)), 0)
    );
}

fn query(ns: &mut Namespace, p: &mut TestProvider, packet: &mut Packet) -> Option<NvStatus> {
    ns.dispatch(
        Request::Control {
            client: R.client,
            object: R.device,
            command: QUERY,
            packet,
        },
        p,
    )
}

#[test]
fn query_preserves_the_binding_and_does_not_resolve_by_handle_after_free() {
    let mut ns = Namespace {
        server: RmServer::new(),
    };
    let mut p = setup();
    device(&mut ns, R, 0);
    alloc(&mut ns, R, &mut p);
    assert_eq!(bind(&mut ns, R, H, &mut p), Some(NvStatus::OK));
    let mut packet = [0; 208];
    packet[..8].copy_from_slice(&0x1_0040_0000u64.to_le_bytes());
    p.prep_status = 0x51;
    let initial = packet;
    assert_eq!(query(&mut ns, &mut p, &mut packet), Some(NvStatus(0x28)));
    assert_eq!(packet, initial);
    let identity = p.last.unwrap();
    assert_eq!(
        (identity.1, identity.2, identity.3),
        (4 << 30, 65536, 0x1_0040_0000)
    );
    packet[0xc8..0xcc].copy_from_slice(&H.to_le_bytes());
    assert_eq!(query(&mut ns, &mut p, &mut packet), Some(NvStatus(0x28)));
    assert_eq!(p.last, Some(identity));
    assert_eq!(ns.free(R.client, H), NvStatus::OK);
    assert_eq!(
        query(&mut ns, &mut p, &mut packet),
        Some(NvStatus::OBJECT_NOT_FOUND)
    );
    assert_eq!(p.prepared, 2);
    p.prep_status = 0;
    packet = initial;
    assert_eq!(query(&mut ns, &mut p, &mut packet), None);
    assert_eq!(p.prepared, 3);
    assert_eq!(p.last, Some(identity));
    assert_eq!(p.other, 0);
}
#[test]
fn query_forwarding_uses_device_flags_and_device_context() {
    for flags in 0..8 {
        for context in [false, true] {
            let mut ns = Namespace {
                server: RmServer::new(),
            };
            let mut p = setup();
            device(&mut ns, R, 2);
            p.flags = flags;
            p.context = context;
            p.status = 0x56;
            p.route = Some(flags & 2 == 0);
            let mut packet = [0; 208];
            let dispatch = flags & 5 == 1;
            let forward = dispatch && context;
            let status = if !dispatch {
                0x40
            } else if context {
                0x56
            } else {
                0x1a
            };
            assert_eq!(query(&mut ns, &mut p, &mut packet), Some(NvStatus(status)));
            assert_eq!(p.context_calls, usize::from(dispatch));
            assert_eq!(
                p.calls,
                [
                    usize::from(forward && flags & 2 == 0),
                    usize::from(forward && flags & 2 != 0)
                ]
            );
            assert_eq!(packet[20], if forward { 42 } else { 0 });
            assert_eq!((p.prepared, p.other), (0, 0));
        }
    }
}
