use super::{put, Message, NvStatus, Policy, Resource, Transport, OWNER};
use nv_win_core::rmapi::memory::{
    mapping::{Error, Maps, Table},
    Failure,
};

pub(super) const POLICY: Policy = Policy {
    capabilities: 1 << 17,
    global_enabled: false,
    adapter_enabled: false,
};

struct Mapping {
    state: (u8, u8),
    fail: Option<u8>,
    calls: Vec<u8>,
}

impl Mapping {
    fn new(fail: Option<u8>) -> Self {
        Self {
            state: (0, 0),
            fail,
            calls: vec![],
        }
    }
    fn record(&mut self, op: u8) -> NvStatus {
        self.calls.push(op);
        if self.fail == Some(op) {
            NvStatus(0x65)
        } else {
            NvStatus::OK
        }
    }
}

fn wide(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl Transport for Mapping {
    fn adapter_state(&self) -> (u8, u8) {
        self.state
    }
    fn synchronized<T>(&mut self, _: impl FnOnce(&mut Self) -> T) -> T {
        panic!("single adapter")
    }
    fn send(&mut self, message: Message<'_>) -> NvStatus {
        let Message::Memory(b) = message else {
            panic!()
        };
        match b[8] {
            2 => {
                assert_eq!(wide(b, 88), 0x10000);
                put(b, 44, 123);
                b[88..96].copy_from_slice(&0x1_0002_0000u64.to_le_bytes());
                self.record(1)
            }
            3 => {
                assert_eq!((b[44], b[48]), (123, 1));
                self.record(6)
            }
            _ => panic!(),
        }
    }
}

impl Maps for Mapping {
    fn gpu_map(&mut self, b: &mut [u8; 64]) -> NvStatus {
        assert_eq!(wide(b, 0), 11 | (21 << 32));
        assert_eq!(wide(b, 8), 41 | (123 << 32));
        assert_eq!(
            (wide(b, 24), wide(b, 32), wide(b, 48), wide(b, 56)),
            (0x10000, 0x110, 88, 0x56)
        );
        put(b, 48, 77);
        self.record(2)
    }
    fn cpu_map(&mut self, b: &mut [u8; 48]) -> NvStatus {
        assert_eq!(wide(b, 0), 11 | (31 << 32));
        assert_eq!(
            (wide(b, 8), wide(b, 24), wide(b, 32), wide(b, 40)),
            (123, 0x20000, 0, 0x56)
        );
        if self.fail != Some(0) {
            put(b, 32, 99);
        }
        self.record(3)
    }
    fn zero(&mut self, cpu: u64, bytes: u32) {
        assert_eq!((cpu, bytes), (99, 0x10000));
        self.record(4);
    }
    fn cpu_unmap(&mut self, b: &mut [u8; 32], active: bool) -> NvStatus {
        assert!(active);
        assert_eq!(wide(b, 0), 11 | (31 << 32));
        assert_eq!((wide(b, 8), wide(b, 16), wide(b, 24)), (123, 99, 0x56));
        self.record(5)
    }
}

fn request() -> Table {
    Table {
        mode: 1,
        storage_mode: 0x40,
        words: 0x4000,
        dma: 41,
        gpu: 88,
    }
}

#[test]
fn teardown_preserves_gpu_result_after_each_stopping_point() {
    let failed = Some(NvStatus(0x65));
    for (fail, gpu, expected, calls) in [
        (
            Some(1),
            88,
            Err(Error::Backing(Failure::Provider(NvStatus(0x65)))),
            &[1][..],
        ),
        (Some(2), 0, Err(Error::Gpu(failed)), &[1, 2, 6]),
        (Some(3), 77, Err(Error::Cpu(failed)), &[1, 2, 3, 6]),
        (
            Some(0),
            77,
            Err(Error::Cpu(Some(NvStatus::OK))),
            &[1, 2, 3, 6],
        ),
        (Some(5), 77, Ok(()), &[1, 2, 3, 4, 5, 6]),
        (Some(6), 77, Ok(()), &[1, 2, 3, 4, 5, 6]),
        (None, 77, Ok(()), &[1, 2, 3, 4, 5, 6]),
    ] {
        let mut io = Mapping::new(fail);
        let (mut table, result) = request().acquire(&mut io, OWNER, POLICY);
        assert_eq!(result, expected);
        assert_eq!(table.cpu(), if result.is_ok() { 99 } else { 0 });
        assert_eq!(table.handle(), if fail == Some(1) { 0 } else { 123 });
        assert_ne!(io.calls.last(), Some(&6));
        io.state = (2, 1);
        table.release(&mut io);
        table.release(&mut io);
        assert_eq!(
            (table.gpu(), table.cpu(), table.handle(), table.words()),
            (gpu, 0, 0, 0)
        );
        assert_eq!(io.calls, calls);
    }
}

#[test]
fn blocked_gpu_and_cpu_have_different_copyback_rules() {
    let mut io = Mapping::new(None);
    let a = Resource::Scheduler {
        mode: 1,
        words: 0x4000,
    }
    .acquire(&mut io, OWNER, POLICY)
    .unwrap();
    io.state = (1, 2);
    let mut gpu = 88;
    let mut cpu = 66;
    assert_eq!(a.map_gpu(&mut io, 41, 0x10000, 0x110, &mut gpu), None);
    assert_eq!(a.map_cpu(&mut io, 0x20000, &mut cpu), None);
    assert_eq!((gpu, cpu), (0, 66));
    assert_eq!(a.release(&mut io), Some(NvStatus::OK));
    assert_eq!(io.calls, [1, 6]);
}
