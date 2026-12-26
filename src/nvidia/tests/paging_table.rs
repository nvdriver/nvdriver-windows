//! Constructed 621.01 fixtures. No GPU access.
use nv_win_core::{
    mmu::update::{Entry, Level, Policy, Segment, Tables, Update},
    paging::{
        builder::{Engine, Packet},
        fill::Format,
        table::{Flush, Physical, Root, Tracking},
        Batches, Command, Error, Identity, DESCRIPTORS, PRIVATE_SIZE,
    },
};

const ID: Identity = Identity {
    context: 1,
    private: 2,
    base: 0x400000,
};
const SOURCE: Update = Update {
    level: Level::Leaf,
    start: 0,
    count: 16,
    progress: 0,
    flags: 0,
    protection: 0,
    allocation_offset: 0,
    first_va: 0,
};
fn packet(offset: u32) -> Packet {
    Packet {
        cursor: 4096 + offset as usize,
        device: 1,
        offset,
        capacity: 4096 - offset,
        engine: Engine {
            member: 0,
            virtual_context: true,
            paging_flags: 0x1020e,
            wide_signal: true,
        },
    }
}
fn tracking() -> Tracking {
    Tracking {
        base: 0x75_4321_9000,
        rows: 4,
        next: 0x12345678,
    }
}
fn flush(channel: &mut Tracking) -> Flush<'_> {
    Flush {
        generation: 0x1b0,
        extended: true,
        invalidate_flag: true,
        root: Some(Root {
            address: 0x12_3456_7000,
            aperture: 0,
        }),
        start: 0x34567000,
        end: 0x3456e000,
        channel,
    }
}
struct Input(u64);
impl Tables for Input {
    fn source(&self, secondary: bool, index: u32) -> Entry {
        Entry {
            flags: if secondary { 0 } else { self.0 },
            page_address: 0x1234 + u64::from(index),
        }
    }
    fn segment(&self, id: u32) -> Segment {
        Segment::resolve(id, 2, 1, u32::from(id == 1), 0)
    }
    fn store(&mut self, _: usize, _: u64) {
        panic!("wrote a CPU page table")
    }
    fn load(&self, _: usize) -> u64 {
        panic!("read a CPU page table")
    }
    fn track(&mut self, _: u64, _: u64) {}
}
fn physical(source: &mut Input, request: Update) -> Physical<'_, Input> {
    Physical {
        table: 0x1_5766_0000,
        request,
        policy: Policy::default(),
        allocation: None,
        source,
    }
}
#[test]
fn data_copy_invalidate_fill_retains_only_the_three_executable_spans() {
    let mut b = Batches::<1>::default();
    let mut w = [0xcccc_cccc; 1024];
    let mut p = [0; PRIVATE_SIZE];
    let mut q = packet(0);
    let made = b
        .stage(ID, &mut q, physical(&mut Input(65), SOURCE), &mut w, &mut p)
        .unwrap();
    assert_eq!(
        (made.bytes, made.written.progress, made.more),
        (192, 16, false)
    );
    for i in 0..16 {
        assert_eq!(
            [w[i * 2], w[i * 2 + 1]],
            [(0x1234 + i as u32) << 12 | 0x601, 0]
        )
    }
    assert_eq!(
        &w[32..48],
        &[
            0x20028098, 0, 0, 0x20068102, 1, 0x57660000, 0xfffff000, 0xfffff000, 128, 1,
            0x20018101, 0x400000, 0x20018100, 0, 0x200180c0, 0x2186
        ]
    );
    let mut t = tracking();
    q.offset = 192;
    assert_eq!(
        b.flush(ID, &mut q, flush(&mut t), &mut w[48..], &mut p),
        Ok(88)
    );
    assert_eq!(t.next, 0x12345679);
    assert_eq!(
        &w[48..70],
        &[
            0x20038090, 0x75, 0x43219060, 0x12345678, 0x200180c0, 0xc, 0x20058017, 0x43219060,
            0x75, 0x12345678, 0, 0, 0x2004800a, 0x34567002, 0, 0x345672a0, 0x48000012, 0x2004800a,
            0, 0, 0, 0x80000000
        ]
    );
    q.offset = 280;
    let fill = Command::Fill {
        dst: 0x1_0040_0000,
        bytes: 4096,
        pattern: 0,
        format: Format::RAW32,
    };
    assert_eq!(
        b.issue(ID, &mut q, Some(fill), &mut w[70..], &mut p),
        Ok(84)
    );
    assert_eq!(
        (q.cursor, q.capacity, w[91]),
        (4096 + 364, 4096 - 364, 0xcccccccc)
    );
    let mut gp = [0; DESCRIPTORS];
    let (n, snapshot) = b.take_snapshot(ID, 364, 0, &mut gp).unwrap();
    assert_eq!((n, snapshot.sequence), (3, 3));
    assert_eq!(
        &gp[..n],
        &[
            0x400080 | (64 << 40),
            0x4000c0 | (88 << 40),
            0x400118 | (84 << 40)
        ]
    );
    assert_eq!(b.take_snapshot(ID, 364, 0, &mut gp), Err(Error::Invalid));
}
#[test]
fn capacity_and_counter_are_independent_of_root_and_descriptor_padding() {
    let mut b = Batches::<1>::default();
    let mut w = [0xaaaa_aaaa; 1024];
    let mut p = [0; PRIVATE_SIZE];
    let mut q = packet(0);
    let mut t = tracking();
    t.next = u32::MAX;
    q.capacity = 163;
    assert_eq!(
        b.flush(ID, &mut q, flush(&mut t), &mut w, &mut p),
        Err(Error::Full)
    );
    assert_eq!(
        (
            t.next,
            q.cursor,
            w[0],
            p[0x39c],
            p[0xf0],
            b.progress.issued[0]
        ),
        (u32::MAX, 4096, 0xaaaa_aaaa, 1, 0, 0)
    );
    q.capacity = 164;
    let mut f = flush(&mut t);
    f.root = None;
    f.extended = false;
    assert_eq!(b.flush(ID, &mut q, f, &mut w, &mut p), Ok(84));
    assert_eq!((w[3], w[9], t.next), (u32::MAX, u32::MAX, 0));
    assert_eq!(&w[11..16], &[0x2004800a, 0, 0, 0x2a1, 0x48000000]);
    let mut legacy = flush(&mut t);
    legacy.generation = 0x18f;
    assert_eq!(b.flush(ID, &mut packet(0), legacy, &mut w, &mut p), Ok(48));
    assert_eq!((t.next, w[0], w[1]), (0, 0x20018014, 0));
}
#[test]
fn repeated_constants_have_no_source_and_still_require_the_full_margin() {
    let mut b = Batches::<1>::default();
    let mut w = [0xaaaa_aaaa; 1024];
    let mut p = [0; PRIVATE_SIZE];
    for (flags, bits, value) in [(1, 0, 0), (1, 3, 8), (9, 3, 0)] {
        let request = Update {
            flags,
            count: 2048,
            ..SOURCE
        };
        let mut src = Input(bits);
        assert_eq!(
            b.stage(
                ID,
                &mut packet(0),
                physical(&mut src, request),
                &mut w[..514],
                &mut p
            ),
            Err(Error::Full)
        );
        let made = b
            .stage(
                ID,
                &mut packet(0),
                physical(&mut src, request),
                &mut w[..515],
                &mut p,
            )
            .unwrap();
        assert_eq!(
            (made.bytes, made.written.progress, made.more),
            (64, 2048, false)
        );
        assert_eq!(
            &w[..16],
            &[
                0x20028098, 0, 0, 0x200381c0, value, 0, 0x01130054, 0x20068102, 1, 0x57660000,
                0xfffff000, 0xfffff000, 2048, 1, 0x200180c0, 0x2586
            ]
        );
    }
}
#[test]
fn continuation_advances_source_and_destination_once() {
    let mut b = Batches::<1>::default();
    let mut w = [0; 1024];
    let mut p = [0; PRIVATE_SIZE];
    for (level, expanded, width) in [
        (Level::Leaf, false, 2),
        (Level::Middle, false, 4),
        (Level::Middle, true, 64),
        (Level::Upper, false, 2),
    ] {
        let mut request = Update {
            level,
            start: 11,
            progress: 5,
            count: 10,
            ..SOURCE
        };
        let mut src = Input(65);
        for (n, more) in [(3, true), (2, false)] {
            let mut args = physical(&mut src, request);
            args.policy.expanded = expanded;
            let mut q = packet(0);
            let made = b
                .stage(ID, &mut q, args, &mut w[..512 + 3 * width], &mut p)
                .unwrap();
            let payload = n * width;
            assert_eq!((made.bytes, made.more), (4 * payload + 64, more));
            assert_eq!(
                w[payload + 5],
                0x57660000 + (request.start + request.progress) * width as u32 * 4
            );
            assert_eq!(w[payload + 8], payload as u32 * 4);
            if level == Level::Leaf {
                assert_eq!(w[0], ((0x1234 + request.progress) << 12) | 0x601)
            }
            assert_eq!(made.written.progress, request.progress + n as u32);
            request.progress = made.written.progress;
        }
    }
}

#[test]
fn internal_page_pad_is_consumed_once_and_cannot_become_a_method() {
    let mut b = Batches::<1>::default();
    let mut words = [0xcccc_cccc; 2048];
    let mut p = [0; PRIVATE_SIZE];
    let mut q = packet(0);
    q.capacity = 8192;
    // 496 QWORDs plus two 64-byte commands end exactly at 4096.
    let first = Update {
        count: 496,
        ..SOURCE
    };
    let made = b
        .stage(
            ID,
            &mut q,
            physical(&mut Input(65), first),
            &mut words,
            &mut p,
        )
        .unwrap();
    assert_eq!((made.bytes, made.more), (4032, false));
    q.offset = 4032;
    let fill = Update { flags: 1, ..SOURCE };
    let filled = b
        .stage(
            ID,
            &mut q,
            physical(&mut Input(0), fill),
            &mut words[1008..],
            &mut p,
        )
        .unwrap();
    assert_eq!((filled.bytes, q.cursor), (72, 4096 + 4104));
    assert_eq!(&words[1024..1027], &[0, 0, 0xcccccccc]);
    q.offset = 4104;
    let mut corrupt = p;
    corrupt[0x590] ^= 4;
    let mut ch = tracking();
    assert_eq!(
        b.flush(ID, &mut q, flush(&mut ch), &mut words[1026..], &mut corrupt),
        Err(Error::Invalid)
    );
    assert_eq!(ch, tracking());
    assert_eq!(
        b.flush(ID, &mut q, flush(&mut ch), &mut words[1026..], &mut p),
        Ok(88)
    );
    let mut gp = [0; DESCRIPTORS];
    assert_eq!(b.take_snapshot(ID, 4096, 0, &mut gp), Err(Error::Invalid));
    assert_eq!(b.take_snapshot(ID, 4192, 0, &mut gp).unwrap().0, 3);
    assert_eq!(
        &gp[..3],
        &[
            0x400f80 | (64 << 40),
            0x400fc0 | (64 << 40),
            0x401008 | (88 << 40)
        ]
    );
}

#[test]
fn cancellation_between_encode_and_commit_invalidates_the_retained_prefix() {
    let mut b = Batches::<1>::default();
    let mut q = packet(0);
    let mut w = [0xcccc_cccc; 1024];
    let mut data = [0; PRIVATE_SIZE];
    let first = b
        .stage(
            ID,
            &mut q,
            physical(&mut Input(65), SOURCE),
            &mut w,
            &mut data,
        )
        .unwrap();
    q.offset = first.bytes as u32;
    let prefix = data;
    let next = b
        .prepare_table(ID, &mut q, &mut w[first.bytes / 4..], &mut data)
        .unwrap()
        .encode(physical(&mut Input(65), SOURCE))
        .unwrap();
    b.discard_context(ID.context);
    assert_eq!(next.commit(&mut b), Err(Error::Invalid));
    assert_eq!(data, prefix);
    assert_eq!(
        (q.cursor, q.capacity, b.progress.issued[0]),
        (4096 + 192, 3904, 1)
    );
    // The data may be staged in the free tail. There is no new GP entry.
    assert_eq!(w[48], 0x1234601);
    assert_eq!(
        b.take_snapshot(ID, 192, 0, &mut [0; DESCRIPTORS]),
        Err(Error::Invalid)
    );
}

#[test]
fn full_queue_does_not_stage_a_different_dma_allocation() {
    let mut b = Batches::<1>::default();
    let mut w = [0xcccc_cccc; 1024];
    let mut p = [0; PRIVATE_SIZE];
    let _ = b
        .stage(
            ID,
            &mut packet(0),
            physical(&mut Input(65), SOURCE),
            &mut w,
            &mut p,
        )
        .unwrap();
    let mut other = [0xaaaa_aaaa; 1024];
    let mut private = [0x55; PRIVATE_SIZE];
    assert_eq!(
        b.stage(
            Identity { private: 3, ..ID },
            &mut packet(0),
            physical(&mut Input(65), SOURCE),
            &mut other,
            &mut private
        ),
        Err(Error::Full)
    );
    assert_eq!(other, [0xaaaa_aaaa; 1024]);
    assert_eq!(private, [0x55; PRIVATE_SIZE]);
    assert_eq!(b.progress.issued[0], 1);
}

#[test]
fn repeated_constant_also_tracks_the_physical_table_extent() {
    struct Run(Option<(u64, u64)>);
    impl nv_win_core::paging::table::Source for Run {
        fn entry(&self, secondary: bool, i: u32) -> Entry {
            assert!(!secondary && i == 0);
            Entry::default()
        }
        fn resolve(&self, _: u32) -> Segment {
            panic!("constant has no data page")
        }
        fn record(&mut self, address: u64, bytes: u64) {
            assert!(self.0.replace((address, bytes)).is_none())
        }
    }
    let mut src = Run(None);
    let args = Physical {
        table: 0x10000,
        request: Update {
            start: 10,
            progress: 2,
            flags: 1,
            ..SOURCE
        },
        source: &mut src,
        policy: Policy::default(),
        allocation: None,
    };
    let mut b = Batches::<1>::default();
    let step = b
        .stage(
            ID,
            &mut packet(0),
            args,
            &mut [0; 1024],
            &mut [0; PRIVATE_SIZE],
        )
        .unwrap();
    assert_eq!(step.bytes, 64);
    assert_eq!(src.0, Some((0x10060, 112)));
}
