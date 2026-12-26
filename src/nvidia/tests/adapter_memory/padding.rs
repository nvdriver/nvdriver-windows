use super::{dispatch, NvStatus, Request, Service, OWNER};

#[test]
fn generic_auxiliary_cannot_create_system_memory() {
    let mut service = Service {
        state: (0, 0),
        observed: vec![],
        status: NvStatus::OK,
    };
    let mut extent = 0x1fff;
    let result = dispatch(
        &mut service,
        Request::Auxiliary {
            owners: &[OWNER],
            handle: 0xff00_00ff,
            class: 0x3e,
            flags: 0x2010,
            extent: &mut extent,
        },
        |_, _| panic!(),
    );
    assert_eq!(result, None);
    assert!(service.observed.is_empty());
    assert_eq!(extent, 0x1fff);
}

use super::{mapping::POLICY, put, Message, Transport};
use nv_win_core::rmapi::memory::{
    mapping::Maps,
    padding::{Error, PadMaps, Route, BYTES},
};

struct Pad {
    system: bool,
    fail: u8,
    calls: Vec<u8>,
    tail: Vec<(usize, u32)>,
}

fn wide(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl Pad {
    fn call(&mut self, n: u8) -> NvStatus {
        self.calls.push(n);
        if self.fail == n {
            NvStatus(0x65)
        } else {
            NvStatus::OK
        }
    }
}

impl Transport for Pad {
    fn adapter_state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn synchronized<T>(&mut self, _: impl FnOnce(&mut Self) -> T) -> T {
        panic!()
    }
    fn send(&mut self, m: Message<'_>) -> NvStatus {
        match m {
            Message::Memory(b) if b[8] == 2 => {
                let selector = b[40] == 0x4d;
                let h = if selector { 52 } else { 51 };
                if selector {
                    assert_eq!(wide(b, 88), 0x3000);
                    assert_eq!(wide(b, 44), 0);
                } else {
                    assert_eq!(wide(b, 88), 8192);
                    assert_eq!(wide(b, 44), 0xff00_00ff);
                }
                if selector || self.system {
                    assert_eq!(wide(b, 128), 0x4000_0000);
                    assert_eq!(wide(b, 136), 0xff_ffff_ffff);
                    assert_eq!(
                        wide(b, 52),
                        0x80_0004_200a_0002 | if self.system { 0x4000 } else { 0 }
                    );
                }
                put(b, 44, h);
                put(b, 88, if selector { 0x10000 } else { 0x2001 });
                put(b, 92, 1);
                put(b, 104, 123);
                self.call(if selector { 2 } else { 1 })
            }
            Message::Memory(b) => {
                assert_eq!(b[8], 3);
                assert_eq!(b[48], 1);
                self.call(match b[44] {
                    51 => 7,
                    52 => 6,
                    _ => panic!(),
                })
            }
            Message::Free(b) => {
                assert_eq!(wide(b, 0), 11 | (21 << 32));
                assert_eq!(wide(b, 8), 0xff00_00ff | (0x56 << 32));
                self.call(8)
            }
            _ => panic!(),
        }
    }
}

impl Maps for Pad {
    fn gpu_map(&mut self, b: &mut [u8; 64]) -> NvStatus {
        let args = (wide(b, 8), wide(b, 24), wide(b, 32), wide(b, 48));
        if self.system {
            assert_eq!(args, (41 | (51 << 32), 8192, 0x8100, 123));
        } else {
            assert_eq!(args, (52 | (51 << 32), 0x2001, 0, 0));
        }
        put(b, 48, 100);
        self.call(3)
    }
    fn cpu_map(&mut self, b: &mut [u8; 48]) -> NvStatus {
        assert_eq!((wide(b, 8), wide(b, 24)), (51, 8192));
        put(b, 32, 200);
        self.call(4)
    }
    fn cpu_unmap(&mut self, b: &mut [u8; 32], active: bool) -> NvStatus {
        assert!(!active);
        assert_eq!(wide(b, 16), 200);
        self.call(5)
    }
    fn zero(&mut self, cpu: u64, len: u32) {
        assert_eq!((cpu, len), (200, 8192));
        self.call(9);
    }
}

impl PadMaps for Pad {
    fn wait(&mut self) -> i32 {
        if self.call(10) == NvStatus::OK {
            1
        } else {
            -1
        }
    }
    fn unlock(&mut self) {
        self.call(11);
    }
    fn system_memory(&mut self, b: &mut [u8; 48]) -> NvStatus {
        assert_eq!(wide(b, 8), 51 | (0x3e << 32));
        assert_eq!(
            (wide(b, 16), wide(b, 32), wide(b, 40)),
            (0x2fe0, 8191, 0x56)
        );
        self.call(12)
    }
    fn gpu_unmap(&mut self, b: &mut [u8; 48]) -> NvStatus {
        assert_eq!(
            (wide(b, 8), wide(b, 24), wide(b, 40)),
            (52 | (51 << 32), 100, 0x56)
        );
        self.call(13)
    }
    fn store(&mut self, cpu: u64, at: usize, word: u32) {
        assert_eq!(cpu, 200);
        self.tail.push((at, word));
    }
}

#[test]
fn pad_releases_each_acquired_resource_once_in_order() {
    for (system, fail, calls) in [
        (false, 1, &[1][..]),
        (false, 2, &[1, 2, 7]),
        (false, 3, &[1, 2, 3, 6, 7]),
        (false, 4, &[1, 2, 3, 4, 13, 6, 7]),
        (false, 5, &[1, 2, 3, 4, 9, 5, 13, 6, 7]),
        (false, 13, &[1, 2, 3, 4, 9, 5, 13, 6, 7]),
        (true, 10, &[10]),
        (true, 12, &[10, 1, 7, 12, 11]),
        (true, 3, &[10, 1, 7, 12, 3, 8, 11]),
        (true, 4, &[10, 1, 7, 12, 3, 11, 4, 7]),
        (true, 7, &[10, 1, 7, 12, 3, 11, 4, 9, 5, 7]),
    ] {
        let mut io = Pad {
            system,
            fail,
            calls: vec![],
            tail: vec![],
        };
        let route = if system {
            Route::System {
                dma: 41,
                option: 255,
            }
        } else {
            Route::Local
        };
        let (mut pad, result) = route.acquire(&mut io, OWNER, POLICY, true);
        if fail == 10 {
            assert_eq!(result, Err(Error::Wait(-1)));
        }
        if calls.contains(&9) {
            assert_eq!(result, Ok(()));
            assert_eq!((pad.handle(), pad.gpu(), pad.cpu()), (51, 100, 200));
            assert_eq!(
                (pad.dma(), pad.extent()),
                if system {
                    (0, 8192)
                } else {
                    (52, 0x1_0001_0000)
                }
            );
            assert_eq!(io.tail.len(), 40);
            for (i, entry) in io.tail.iter().enumerate() {
                assert_eq!(
                    *entry,
                    (
                        BYTES - 160 + i * 4,
                        if i % 2 == 0 { 0x2001_0002 } else { 0 }
                    )
                );
            }
        } else {
            assert!(result.is_err());
            assert_eq!(pad.handle(), 0);
            assert!(io.tail.is_empty());
            assert_eq!(io.calls, calls);
        }
        pad.release(&mut io);
        pad.release(&mut io);
        assert_eq!(
            (pad.handle(), pad.dma(), pad.gpu(), pad.cpu(), pad.extent()),
            (0, 0, 0, 0, 0)
        );
        assert_eq!(pad.bytes(), if calls.contains(&4) { 8192 } else { 0 });
        assert_eq!(io.calls, calls);
    }
}
