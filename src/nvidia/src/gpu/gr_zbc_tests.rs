extern crate std;
use super::*;
use crate::gpu::gr_load_sequence::tests::{
    feature_bytes, hex, inputs, non_ctx_load, row, words, Physical, Replay, CLOCK_GATING_LINES,
    FIRST_LINE, LAST_LINE,
};
use crate::gpu::memsys_zbc::tests::{oracle, setup, tables};
use std::vec::Vec;

fn zbc(text: &str) -> Zbc {
    let (disable_default_load, supported, rc_164, rc_168, gr_1593) = setup(text);
    assert!(!gr_1593, "the load sets Graphics+1593 itself");
    Zbc {
        disable_default_load,
        supported,
        rc_164,
        rc_168,
        refused: memsys_zbc::Refused::default(),
    }
}

#[test]
#[ignore = "requires the hash-pinned original ZBC oracle and the container"]
fn compare_original_load_with_the_zbc_service() {
    let oracle = oracle();
    let list = non_ctx_load();
    let (mut compared, mut reached) = (0usize, 0usize);
    for (number, line) in oracle.lines().enumerate() {
        let (kind, rest) = line.split_once(';').unwrap();
        if kind != "L" {
            continue; // V is the transcript test below
        }
        let fields: Vec<&str> = rest.split(';').collect();
        let mut load_fields: Vec<&str> = fields[..11].to_vec();
        load_fields.extend([fields[16], fields[21], fields[22]]);
        let row = row(&load_fields);
        let inputs = inputs(&row, &list);
        let mut state = tables(&fields[12..16]);
        let mut io = Replay {
            tokens: row.events.split_whitespace().collect(),
            at: 0,
            line: number + 1,
        };
        let done = row.done_mask & 1 != 0;
        let completed = load(
            &mut io,
            &inputs,
            &zbc(fields[11]),
            &mut state,
            row.flags,
            done,
        )
        .unwrap();
        assert_eq!(io.at, io.tokens.len(), "row {}: events left", number + 1);
        assert_eq!(row.status, 0, "_nv033665rm always returns 0");
        assert_eq!(state, tables(&fields[17..21]), "row {}", number + 1);
        match completed {
            Some(completed) => {
                let loaded = completed.loaded;
                assert_eq!(feature_bytes(&loaded.outputs), row.outputs[..15]);
                assert_eq!(
                    [u64::from(loaded.gr_1620), u64::from(loaded.gr_1591)],
                    row.outputs[19..21],
                    "row {}",
                    number + 1
                );
                reached += usize::from(completed.zbc_status.is_some());
            }
            None => assert!(done),
        }
        compared += 1;
    }
    assert!(compared >= 19 && reached >= 15, "{compared} {reached}");
}

/// The physical transcript with the lines of the two remaining services counted.
struct Counted<'a> {
    physical: Physical<'a>,
    status_queries: usize,
    clock_gating: usize,
}

impl Io for Counted<'_> {
    type Unavailable = ();
    fn read(&mut self, offset: u32) -> Result<u32, ()> {
        self.physical.read(offset)
    }
    fn write(&mut self, offset: u32, value: u32) -> Result<(), ()> {
        self.physical.write(offset, value)
    }
    fn timeout_start(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn timeout_check(&mut self, line: u32) -> Result<NvStatus, ()> {
        self.physical.timeout_check(line)
    }
    fn yield_now(&mut self) -> Result<(), ()> {
        self.physical.yield_now()
    }
    fn engine_busy(&mut self) -> Result<Result<bool, NvStatus>, ()> {
        self.status_queries += 1;
        self.physical.engine_busy()
    }
    fn idle_wait_trace(&mut self) -> Result<(), ()> {
        self.physical.idle_wait_trace()
    }
    fn idle_timeout_dump(&mut self) -> Result<(), ()> {
        self.physical.idle_timeout_dump()
    }
    fn vbios_overrides(&mut self) -> Result<Result<Overrides, NvStatus>, ()> {
        self.physical.vbios_overrides()
    }
    fn zbc_tables(&mut self, _argument: u32) -> Result<(), ()> {
        panic!("the ZBC service is Rust code here")
    }
    fn lpwr_feature_supported(&mut self) -> Result<bool, ()> {
        Ok(false)
    }
}

impl LoadIo for Counted<'_> {
    fn report_init_error(&mut self, status: NvStatus) -> Result<(), ()> {
        self.physical.report_init_error(status)
    }
    fn fecs_027641(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn gpccs_method_80(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn clock_gating_033505(&mut self) -> Result<(), ()> {
        self.clock_gating += 1;
        self.physical.clock_gating_033505()
    }
}

#[test]
#[ignore = "requires the oracles, the container and the physical transcript"]
fn the_whole_traced_load_is_reproduced() {
    let oracle = oracle();
    let list = non_ctx_load();
    // The state of the traced V100 as the original preparation leaves it.
    let first = oracle.lines().find(|line| line.starts_with("V;")).unwrap();
    let fields: Vec<&str> = first.split(';').skip(1).collect();
    let mut load_fields: Vec<&str> = fields[..11].to_vec();
    load_fields.extend([fields[16], fields[21], ""]);
    let row = row(&load_fields);
    let inputs = inputs(&row, &list);
    let mut state = tables(&fields[12..16]);
    assert_eq!(state, Tables::allocated());
    let transcript = std::fs::read_to_string(
        std::env::var_os("NV_RS_B3_BAR0_TRANSCRIPT").expect("path of b3-bar0.txt"),
    )
    .unwrap();
    let lines: Vec<&str> = transcript
        .lines()
        .skip(FIRST_LINE - 1)
        .take(LAST_LINE - FIRST_LINE + 1)
        .collect();
    let total = lines.len();
    assert_eq!(total, 1629);
    let mut io = Counted {
        physical: Physical { lines, at: 0 },
        status_queries: 0,
        clock_gating: 0,
    };
    let completed = load(&mut io, &inputs, &zbc(fields[11]), &mut state, 0, false)
        .unwrap()
        .unwrap();
    // Every line was consumed in order: by a Rust register access, by one of
    // the seven FIFO engine status queries (two status words each, offsets
    // checked), or by the one clock-gating pass (checked equal to the
    // PreInitLocked lines gpu/clock_gating.rs reproduces).
    assert_eq!(io.physical.at, total);
    assert_eq!((io.status_queries, io.clock_gating), (7, 1));
    let by_services = 2 * io.status_queries + CLOCK_GATING_LINES;
    assert_eq!(total - by_services, 1511);
    assert_eq!(completed.zbc_status, Some(NvStatus::OK));
    assert_eq!(completed.loaded.status, NvStatus::OK);
    assert!(completed.loaded.gr_1591 && completed.loaded.gr_1620);
    assert_eq!(state, tables(&fields[17..21]));
    assert_eq!(hex(fields[16]), 0);
    assert_eq!(words(fields[17])[..2], [0xfff0, 3]);
}

/// Counts accesses and answers every read with zero.
#[derive(Default)]
struct Counting {
    accesses: usize,
}

impl Io for Counting {
    type Unavailable = ();
    fn read(&mut self, _offset: u32) -> Result<u32, ()> {
        self.accesses += 1;
        Ok(0)
    }
    fn write(&mut self, _offset: u32, _value: u32) -> Result<(), ()> {
        self.accesses += 1;
        Ok(())
    }
    fn timeout_start(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn timeout_check(&mut self, _line: u32) -> Result<NvStatus, ()> {
        Ok(load::TIMEOUT)
    }
    fn yield_now(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn engine_busy(&mut self) -> Result<Result<bool, NvStatus>, ()> {
        Ok(Ok(false))
    }
    fn idle_wait_trace(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn idle_timeout_dump(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn vbios_overrides(&mut self) -> Result<Result<Overrides, NvStatus>, ()> {
        Ok(Err(load::GENERIC))
    }
    fn zbc_tables(&mut self, _argument: u32) -> Result<(), ()> {
        panic!("the ZBC service is Rust code here")
    }
    fn lpwr_feature_supported(&mut self) -> Result<bool, ()> {
        Ok(false)
    }
}

impl LoadIo for Counting {
    fn report_init_error(&mut self, _status: NvStatus) -> Result<(), ()> {
        Ok(())
    }
    fn fecs_027641(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn gpccs_method_80(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn clock_gating_033505(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

const GPCS: [load::Gpc; 1] = [load::Gpc {
    tpc_count: 1,
    word_4: 4,
    ppc_count: 1,
    graphics_tpc_count: 1,
}];

fn small<'a>(three_d: bool) -> Inputs<'a> {
    let buffer = load::Buffer {
        address: 0x1000,
        target: 0,
        flag: 0,
        size: 0x10000,
    };
    Inputs {
        gpu_911: true,
        gpu_52fc: false,
        gpu_915: true,
        gpu_917: false,
        gpu_918: false,
        gpu_919: false,
        gpu_926: false,
        three_d,
        gr_15a2: true,
        gr_50: false,
        base_38: 0xffff_ffff,
        gr_188c: 0x400,
        grinfo_528: 0,
        grinfo_544: 3,
        grinfo_548: 1,
        grinfo_554: 1,
        grinfo_55c: 4,
        gpcs: &GPCS,
        tile_map: &[0],
        tile_words: 1,
        buffers: [buffer; 2],
        grmgr_28b: [0, 1, 0, 1, 0, 1, 0, 1, 0, 0],
        mc_present: true,
        lpwr_present: true,
        lpwr_272: true,
        lpwr_11c0_present: true,
        non_ctx_load: &[],
        refused: load::Refused::default(),
    }
}

const ZBC: Zbc = Zbc {
    disable_default_load: false,
    supported: true,
    rc_164: 0,
    rc_168: 0,
    refused: memsys_zbc::Refused {
        restore: false,
        memsys_1339: false,
        memsys_8cd0: false,
        gr_1591: false,
        mig_in_use: false,
    },
};

#[test]
fn the_load_reaches_the_service_only_with_the_class_enable_byte() {
    let mut tables = Tables::allocated();
    let mut io = Counting::default();
    let completed = load(&mut io, &small(false), &ZBC, &mut tables, 0, false)
        .unwrap()
        .unwrap();
    assert_eq!(completed.zbc_status, None);
    assert_eq!(tables, Tables::allocated());
    let without = io.accesses;
    let mut io = Counting::default();
    let completed = load(&mut io, &small(true), &ZBC, &mut tables, 0, false)
        .unwrap()
        .unwrap();
    assert_eq!(completed.zbc_status, Some(NvStatus::OK));
    assert_eq!(tables.default_colours, 3);
    assert!(io.accesses >= without + 515);
}

#[test]
fn a_refused_service_stops_the_load_before_any_access() {
    let mut zbc = ZBC;
    zbc.refused.restore = true;
    let mut tables = Tables::allocated();
    let mut io = Counting::default();
    assert_eq!(
        load(&mut io, &small(true), &zbc, &mut tables, 0, false),
        Err(Error::Unsupported("ZBC restore mode"))
    );
    assert_eq!(io.accesses, 0);
    // Without the byte the service is not reached, so nothing is refused.
    assert!(load(&mut io, &small(false), &zbc, &mut tables, 0, false).is_ok());
    // A load the manager already marked done touches nothing.
    let mut io = Counting::default();
    assert_eq!(
        load(&mut io, &small(true), &zbc, &mut tables, 0, true),
        Ok(None)
    );
    assert_eq!(io.accesses, 0);
}
