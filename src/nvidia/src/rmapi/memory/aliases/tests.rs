use super::*;

fn adapter() -> Adapter {
    Adapter {
        client: 11,
        control: 41,
        kind: 1,
        policy: Policy {
            capabilities: 0,
            global_enabled: false,
            adapter_enabled: false,
        },
        capabilities_high: 0,
        flags_19ec: 0x80,
        flags_3b6c: 0,
        flags_c2c: 0,
        member_mapping: false,
        storage_mode: 0x40,
        sources: Sources {
            scheduler: Allocation {
                handle: 51,
                bytes: 65536,
            },
            padding: Allocation {
                handle: 52,
                bytes: 8192,
            },
            common: 53,
            optional: Allocation::default(),
        },
    }
}
fn owner() -> Owner {
    Owner::new(
        Handles {
            client: 111,
            device: 121,
            subdevice: 131,
        },
        141,
    )
}
#[derive(Default)]
struct Recorder {
    maps: u32,
    duplicates: u32,
    releases: u32,
    reject: u32,
    blocked: bool,
}
impl Services for Recorder {
    fn state(&self) -> (u8, u8) {
        (if self.blocked { 2 } else { 0 }, 1)
    }
    fn request(&mut self, c: &Cache, out: Option<&Channel>, op: Request<'_>) -> NvStatus {
        match op {
            Request::Duplicate(b) => {
                assert_eq!((word(b, 0), word(b, 12), word(b, 24)), (111, 11, 0x56));
                assert_eq!(word(b, 8), word(b, 16));
                assert_eq!(word(b, 4), if word(b, 8) == FIRST { 131 } else { 121 });
                self.duplicates += 1;
            }
            Request::Map(b) => {
                assert_eq!(
                    (word(b, 0), word(b, 4), word(b, 8), word(b, 56)),
                    (111, 121, 141, 0x56)
                );
                let handle = word(b, 12);
                self.maps += 1;
                let (bytes, flags) = match handle {
                    51 => (65536, 0x110),
                    52 => (8192, 0x100),
                    53 => (0x20000, 0x100),
                    FIRST => (4096, 0x100),
                    _ => panic!(),
                };
                assert_eq!((word(b, 24), word(b, 32)), (bytes, flags));
                if handle == 53 {
                    assert_eq!(mapping::address(b, 48, NvStatus::OK), c.padding[1]);
                    assert_eq!(out.unwrap().scheduler, 51 << 16);
                }
                b[48..56].copy_from_slice(&(u64::from(handle) << 16).to_le_bytes());
                if self.reject == handle {
                    return NvStatus(0x51);
                }
            }
            Request::Free(b) => {
                assert!(out.is_none());
                let h = word(b, 8);
                assert_eq!(word(b, 4), if h == FIRST { 131 } else { 121 });
                assert_eq!(word(b, 12), 0x56);
                match h {
                    FIRST => assert_ne!(c.first, 0),
                    51 => assert_ne!(c.scheduler, 0),
                    52 | 53 => {
                        assert_eq!(c.scheduler, 0);
                        assert_ne!(c.padding[0], 0);
                    }
                    _ => panic!(),
                }
                self.releases = self.releases * 10
                    + match h {
                        FIRST => 4,
                        _ => h - 50,
                    };
                return NvStatus(0x51);
            }
            _ => panic!(),
        }
        NvStatus::OK
    }
}

#[test]
fn retry_after_second_map_failure_reuses_first_and_publishes_cleared_seed() {
    let a = adapter();
    let mut o = owner();
    o.cache.padding[1] = 0x7777;
    let mut channel = Channel {
        padding: [7, 8, 9],
        ..Channel::default()
    };
    let mut log = Recorder {
        reject: 53,
        ..Recorder::default()
    };
    assert_eq!(
        o.publish(&a, Outputs::CHANNEL, &mut channel, &mut log),
        Err(Failure::Provider(NvStatus(0x51)))
    );
    assert_eq!(channel.padding, [7, 8, 9]);
    assert_eq!(o.cache.handles, [52, 53, 0]);
    assert_eq!(o.cache.padding, [52 << 16, 0, 0]);
    log.blocked = true;
    o.publish(&a, Outputs::CHANNEL, &mut channel, &mut log)
        .unwrap();
    assert_eq!(channel.padding, [52 << 16, 0, 0]);
    assert_eq!((log.maps, log.duplicates), (3, 3));
    o.retire(&a, &mut log);
    assert_eq!(o.cache, Cache::default());
    assert_eq!(log.releases, 123);
    o.retire(&a, &mut log);
    assert_eq!(log.releases, 123);
}

#[test]
fn scheduler_failure_repeats_duplication_and_direct_alias_uses_subdevice() {
    let mut a = adapter();
    a.capabilities_high = 2;
    let mut o = owner();
    let mut channel = Channel {
        scheduler: 123,
        ..Channel::default()
    };
    let mut log = Recorder {
        reject: 51,
        ..Recorder::default()
    };
    assert!(o
        .publish(&a, Outputs::CHANNEL, &mut channel, &mut log)
        .is_err());
    assert_eq!(
        (
            o.cache.scheduler_handle,
            o.cache.scheduler,
            channel.scheduler
        ),
        (51, 0, 123)
    );
    log.reject = 0;
    o.publish(&a, Outputs::CHANNEL, &mut channel, &mut log)
        .unwrap();
    assert_eq!((log.duplicates, log.maps), (5, 5));
    assert_eq!(channel.first, u64::from(FIRST) << 16);
    o.retire(&a, &mut log);
    assert_eq!(log.releases, 4123);
    assert_eq!(o.cache, Cache::default());
}
