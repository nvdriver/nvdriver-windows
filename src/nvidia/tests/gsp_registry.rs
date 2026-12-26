//! Table-output and lifetime fixtures derived from synthetic calls to
//! 621.01 1400F1B90 with Zw operations replaced by memory-backed keys.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::gsp_boot::{
    registry::{self, materialize, prepare, Query, Registry, Root, Sources, Storage},
    request::{Request, BAD_TABLE, SHORT},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Open(Root),
    Meta(Root),
    Read(Root, u32),
    Allocate(Storage),
    Free(Storage),
    Close(Root),
}

use Action::*;
use Root::*;

type Log = Rc<RefCell<Vec<Action>>>;

struct Key(Root, Log);
impl Drop for Key {
    fn drop(&mut self) {
        self.1.borrow_mut().push(Close(self.0));
    }
}
struct Buffer(Vec<u8>, Storage, Log);
impl Drop for Buffer {
    fn drop(&mut self) {
        self.2.borrow_mut().push(Free(self.1));
    }
}
impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

fn raw(name: &str, ty: u32, bytes: &[u8]) -> Vec<u8> {
    let mut value = vec![0; 20];
    value.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    let name_bytes = (value.len() - 20) as u32;
    let offset = value.len().next_multiple_of(4);
    value.resize(offset, 0);
    value.extend_from_slice(bytes);
    for (i, v) in [0, ty, offset as u32, bytes.len() as u32, name_bytes]
        .iter()
        .enumerate()
    {
        value[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
    value
}
fn roots(root: Root) -> usize {
    match root {
        Device | AdapterPath => 0,
        Persistent | ServicePath => 1,
        Parameters => 2,
    }
}

struct Mock {
    sources: Sources,
    values: [Vec<Vec<u8>>; 3],
    events: Log,
    fail: Option<Action>,
    replacement: Option<(usize, Vec<u8>)>,
    reads: usize,
}
impl Mock {
    fn new() -> Self {
        Self {
            sources: Sources {
                modern: true,
                device: true,
                adapter_path: true,
                service_path: true,
            },
            events: Log::default(),
            fail: None,
            replacement: None,
            reads: 0,
            values: [
                vec![raw("s", 3, b"hi")],
                vec![raw("z", 1, b"A\0\0\0")],
                vec![raw("x", 4, &0x020301ff_u32.to_le_bytes())],
            ],
        }
    }
    fn event(&self, a: Action) -> bool {
        self.events.borrow_mut().push(a);
        self.fail != Some(a)
    }
}

const FAILED: Query = Query {
    status: -1,
    length: 0,
};
fn copy(data: &[u8], out: Option<&mut [u8]>) -> Query {
    let length = data.len() as u32;
    let Some(buf) = out else {
        return Query {
            status: 0xc0000023u32 as i32,
            length,
        };
    };
    buf.copy_from_slice(data);
    Query { status: 0, length }
}
impl Registry for Mock {
    type Key = Key;
    type Buffer = Buffer;
    fn sources(&self) -> Sources {
        self.sources
    }
    fn open(&mut self, root: Root) -> Option<Key> {
        self.event(Open(root))
            .then(|| Key(root, self.events.clone()))
    }
    fn allocate(&mut self, kind: Storage, size: u32) -> Option<Buffer> {
        self.event(Allocate(kind))
            .then(|| Buffer(vec![0xa5; size as usize], kind, self.events.clone()))
    }
    fn metadata(&mut self, key: &Key, buf: Option<&mut [u8]>) -> Query {
        if !self.event(Meta(key.0)) {
            return FAILED;
        }
        let mut b = [0; 44];
        b[32..36].copy_from_slice(&(self.values[roots(key.0)].len() as u32).to_le_bytes());
        copy(&b, buf)
    }
    fn value(&mut self, key: &Key, i: u32, buf: Option<&mut [u8]>) -> Query {
        if !self.event(Read(key.0, i)) {
            return FAILED;
        }
        if buf.is_none() {
            self.reads += 1;
            if let Some((n, v)) = &self.replacement {
                if self.reads == *n {
                    self.values[roots(key.0)][i as usize] = v.clone();
                }
            }
        }
        copy(&self.values[roots(key.0)][i as usize], buf)
    }
}

#[test]
fn modern_bytes_and_cleanup_order() {
    let mut m = Mock::new();
    let mut b = [0xa5; 80];
    let mut size = 80;
    materialize(&mut m, Some(&mut b), Some(&mut size)).unwrap();
    assert_eq!(size, 66);
    let expected = [
        66u32,
        3,
        56,
        0xa5a5_a501,
        0x020301ff,
        4,
        58,
        0xa5a5_a503,
        60,
        2,
        62,
        0xa5a5_a502,
        64,
        2,
    ];
    let header: Vec<_> = expected.into_iter().flat_map(u32::to_le_bytes).collect();
    assert_eq!(b[..56], header);
    assert_eq!(&b[56..66], b"x\0z\0A\0s\0hi");
    assert_eq!(&b[66..], &[0xa5; 14]);
    let mut expected_events = Vec::new();
    for k in [Device, Persistent, Parameters] {
        expected_events.extend([Open(k), Meta(k), Allocate(Storage::Query), Meta(k)]);
    }
    for _ in 0..2 {
        for k in [Parameters, Persistent, Device] {
            expected_events.extend([
                Read(k, 0),
                Allocate(Storage::Query),
                Read(k, 0),
                Free(Storage::Query),
            ]);
        }
    }
    expected_events.extend([Free(Storage::Query); 3]);
    expected_events.extend([Close(Device), Close(Persistent), Close(Parameters)]);
    assert_eq!(*m.events.borrow(), expected_events);
}

#[test]
fn legacy_duplicates_filter_and_narrow() {
    let mut m = Mock::new();
    m.sources.modern = false;
    m.sources.device = false;
    m.values[1] = vec![
        raw("š", 1, b"Q\x01X\0?"),
        raw("ignored", 11, &[1; 8]),
        raw("bad", 3, b""),
        raw("bad", 1, b""),
    ];
    m.values[0] = vec![raw("a", 4, &[8, 7, 6, 5])];
    let mut n = 0;
    let table = prepare(&mut m, &mut n).unwrap();
    let b = table.as_ref();
    assert_eq!(n, 46);
    assert_eq!(&b[40..], b"a\0QXa\0");
    assert_eq!((b[12], b[28]), (3, 1));
    assert_eq!(&b[32..36], &[8, 7, 6, 5]);
    assert_eq!(m.events.borrow()[0], Open(AdapterPath));
    let mut bytes = [0u8; 2048];
    let result = Request::default().encode(b, Some(&mut bytes), 256);
    assert_eq!(result.status, NvStatus::OK);
    let end = result.words as usize * 8;
    assert_eq!(&bytes[end - 8..end], &0x05060708_00003071u64.to_le_bytes());
    assert!(!m.events.borrow().contains(&Free(Storage::Table)));
    drop(table);
    assert_eq!(m.events.borrow().last(), Some(&Free(Storage::Table)));
}

#[test]
fn failure_retains_size_and_releases_resources_in_acquisition_order() {
    for (fault, expected) in [
        (Open(Parameters), registry::OPEN_FAILED),
        (Meta(Parameters), registry::METADATA_FAILED),
        (Allocate(Storage::Query), registry::ALLOCATION_FAILED),
        (Allocate(Storage::Table), registry::ALLOCATION_FAILED),
    ] {
        let mut m = Mock::new();
        m.fail = Some(fault);
        let mut n = 1234;
        assert_eq!(prepare(&mut m, &mut n).err(), Some(expected));
        assert_eq!(
            n,
            if fault == Allocate(Storage::Table) {
                66
            } else {
                1234
            }
        );
        let log = m.events.borrow();
        assert_eq!(
            log.iter().filter(|&&a| a == Free(Storage::Query)).count(),
            match fault {
                Allocate(Storage::Query) => 0,
                Allocate(Storage::Table) => 6,
                _ => 2,
            }
        );
        let closed: Vec<_> = log
            .iter()
            .filter_map(|a| if let Close(k) = a { Some(*k) } else { None })
            .collect();
        assert_eq!(
            closed,
            match fault {
                Open(Parameters) => vec![Device, Persistent],
                Allocate(Storage::Query) => vec![Device],
                _ => vec![Device, Persistent, Parameters],
            }
        );
    }
}

#[test]
fn empty_short_and_skipped_reads() {
    let mut m = Mock::new();
    m.fail = Some(Read(Parameters, 0));
    let mut n = 0;
    materialize(&mut m, None, Some(&mut n)).unwrap();
    assert_eq!(n, 48);
    n -= 1;
    let mut bytes = [0xaa; 64];
    assert_eq!(
        materialize(&mut m, Some(&mut bytes), Some(&mut n)),
        Err(SHORT)
    );
    assert_eq!((bytes, n), ([0xaa; 64], 47));
    m.values[0].clear();
    m.values[1].clear();
    assert_eq!(prepare(&mut m, &mut n).err(), Some(registry::EMPTY));
    assert_eq!(n, 8);
    assert_eq!(m.events.borrow().last(), Some(&Free(Storage::Table)));
}

#[test]
fn value_churn_between_passes_never_retries_or_overwrites() {
    for (turn, length, result) in [
        (2, 8, Err(SHORT)),
        (3, 8, Err(BAD_TABLE)),
        (3, 1, Err(BAD_TABLE)),
        (3, 2, Ok(())),
        (2, 1, Ok(())),
    ] {
        let mut m = Mock::new();
        m.values[1].clear();
        m.values[2].clear();
        m.replacement = Some((turn, raw("s", 3, &vec![42; length])));
        let mut n = 0;
        let table = prepare(&mut m, &mut n);
        assert_eq!(table.as_ref().map(|_| ()).map_err(|s| *s), result);
        assert_eq!(m.reads, if result == Err(SHORT) { 2 } else { 3 });
        assert_eq!(n, if turn == 2 && length == 1 { 27 } else { 28 });
        if let Ok(t) = table {
            assert_eq!(&t.as_ref()[26..], &vec![42; length]);
        }
        assert_eq!(m.events.borrow().last(), Some(&Free(Storage::Table)));
    }
}

#[test]
fn input_precedence_and_invalid_provider_extent() {
    let mut m = Mock::new();
    m.sources.device = false;
    m.sources.service_path = false;
    let mut n = 77;
    assert_eq!(
        materialize(&mut m, None, None),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        materialize(&mut m, None, Some(&mut n)),
        Err(registry::MISSING_PATH)
    );
    m.sources.service_path = true;
    assert_eq!(
        materialize(&mut m, None, Some(&mut n)),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(m.events.borrow().is_empty());
    assert_eq!(n, 77);
    m.sources.device = true;
    m.values[0] = vec![raw("", 4, &[0; 3])];
    assert_eq!(prepare(&mut m, &mut n).err(), Some(BAD_TABLE));
}
