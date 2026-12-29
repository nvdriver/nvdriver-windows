extern crate std;
use super::*;
use crate::gpu::gr_load_sequence::tests::{hex, words, Replay};
use crate::gpu::gr_load_sequence::Overrides;
use std::vec::Vec;

impl UnloadIo for Replay<'_> {
    fn fecs_027643(&mut self, flags: u32) -> Result<NvStatus, ()> {
        let token = self.tokens[self.at];
        let fields: Vec<u64> = token.split(':').skip(1).map(hex).collect();
        assert!(token.starts_with("f643:"), "row {}: {token}", self.line);
        assert_eq!(fields[0], u64::from(flags), "row {}", self.line);
        self.at += 1;
        Ok(NvStatus(fields[1] as u32))
    }
    fn gpccs_method_88(&mut self, flags: u32) -> Result<NvStatus, ()> {
        let token = self.tokens[self.at];
        let fields: Vec<u64> = token.split(':').skip(1).map(hex).collect();
        assert!(token.starts_with("g88:"), "row {}: {token}", self.line);
        assert_eq!(fields[0], u64::from(flags), "row {}", self.line);
        self.at += 1;
        Ok(NvStatus(fields[1] as u32))
    }
    fn fecs_context_unload_033702(&mut self) -> Result<(), ()> {
        assert_eq!(self.tokens[self.at], "cu", "row {}", self.line);
        self.at += 1;
        Ok(())
    }
}

#[test]
#[ignore = "requires the hash-pinned original Graphics unload oracle"]
fn compare_original_graphics_unload() {
    let oracle = std::fs::read_to_string(
        std::env::var_os("NV_RS_GRAPHICS_UNLOAD_ORACLE").expect("generate the oracle first"),
    )
    .unwrap();
    let (mut compared, mut failed, mut not_loaded, mut contexts) = (0usize, 0, 0, 0);
    for (number, line) in oracle.lines().enumerate() {
        let fields: Vec<&str> = line.split(';').collect();
        if fields[0] != "U" {
            assert_eq!(fields[0], "R");
            continue;
        }
        let flags = hex(fields[1]) as u32;
        let gpu = words(fields[2]);
        let gr = words(fields[3]);
        let gpcs: Vec<Gpc> = words(fields[4])
            .iter()
            .map(|&count| Gpc {
                tpc_count: count as u32,
                word_4: 0,
                ppc_count: 0,
                graphics_tpc_count: 0,
            })
            .collect();
        assert_eq!((gr[5], gr[6]), (0, 0), "rows stay inside the scope");
        let inputs = Inputs {
            gpcs: &gpcs,
            three_d: gr[0] != 0,
            gr_188c: gr[3] as u32,
            gr_1620: gr[2] != 0,
            gpu_91d: gpu[0] != 0,
            idle: Idle {
                gr_50: gr[1] != 0,
                gpu_915: gpu[1] != 0,
                gpu_917: gpu[2] != 0,
                gpu_918: gpu[3] != 0,
                gpu_919: gpu[4] != 0,
                gpu_926: gpu[5] != 0,
            },
            refused: Refused::default(),
        };
        let mut io = Replay {
            tokens: fields[7].split_whitespace().collect(),
            at: 0,
            line: number + 1,
        };
        let done = gr[4] & 1 != 0;
        let result = unload(&mut io, &inputs, flags, done).unwrap();
        assert_eq!(io.at, io.tokens.len(), "row {}: events left", number + 1);
        let after = words(fields[6]);
        match result {
            None => {
                assert!(done);
                assert_eq!(hex(fields[5]), 0);
                assert_eq!(after[0], gr[2], "row {}", number + 1);
            }
            Some(unloaded) => {
                assert_eq!(
                    u64::from(unloaded.status.0),
                    hex(fields[5]),
                    "row {}",
                    number + 1
                );
                assert_eq!(after[0], u64::from(unloaded.gr_1620));
                // Graphics+1591 was 1 after the load.
                assert_eq!(after[1], u64::from(!unloaded.gr_1591_cleared));
                failed += usize::from(unloaded.status != NvStatus::OK);
                not_loaded += usize::from(!inputs.gr_1620);
            }
        }
        contexts += usize::from(fields[7].split_whitespace().any(|token| token == "cu"));
        compared += 1;
    }
    assert!(
        compared >= 170 && failed >= 9 && not_loaded >= 12 && contexts >= 4,
        "{compared} {failed} {not_loaded} {contexts}"
    );
}

/// Records writes and answers every read with a fixed word.
#[derive(Default)]
struct Recording {
    word_409b00: u32,
    writes: Vec<(u32, u32)>,
    reads: usize,
    falcons: Vec<(&'static str, u32)>,
    contexts: usize,
}

impl Io for Recording {
    type Unavailable = ();
    fn read(&mut self, offset: u32) -> Result<u32, ()> {
        self.reads += 1;
        Ok(match offset {
            0x409b00 => self.word_409b00,
            0x12006c => 2,
            _ => 0,
        })
    }
    fn write(&mut self, offset: u32, value: u32) -> Result<(), ()> {
        self.writes.push((offset, value));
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
        panic!("not an unload service")
    }
    fn zbc_tables(&mut self, _argument: u32) -> Result<(), ()> {
        panic!("not an unload service")
    }
    fn lpwr_feature_supported(&mut self) -> Result<bool, ()> {
        panic!("not an unload service")
    }
}

impl UnloadIo for Recording {
    fn fecs_027643(&mut self, flags: u32) -> Result<NvStatus, ()> {
        self.falcons.push(("fecs", flags));
        Ok(NvStatus::OK)
    }
    fn gpccs_method_88(&mut self, flags: u32) -> Result<NvStatus, ()> {
        self.falcons.push(("gpccs", flags));
        Ok(NvStatus(0x3d))
    }
    fn fecs_context_unload_033702(&mut self) -> Result<(), ()> {
        self.contexts += 1;
        Ok(())
    }
}

const GPCS: [Gpc; 2] = [Gpc {
    tpc_count: 2,
    word_4: 4,
    ppc_count: 1,
    graphics_tpc_count: 2,
}; 2];

fn inputs<'a>() -> Inputs<'a> {
    Inputs {
        gpcs: &GPCS,
        three_d: true,
        gr_188c: 0x400,
        gr_1620: true,
        gpu_91d: false,
        idle: Idle {
            gr_50: false,
            gpu_915: true,
            gpu_917: false,
            gpu_918: false,
            gpu_919: false,
            gpu_926: false,
        },
        refused: Refused::default(),
    }
}

#[test]
fn the_body_clears_the_enables_in_original_order() {
    let mut io = Recording::default();
    let unloaded = unload(&mut io, &inputs(), 0, false).unwrap().unwrap();
    assert_eq!(unloaded.status, NvStatus::OK);
    assert!(!unloaded.gr_1620 && unloaded.gr_1591_cleared);
    let offsets: Vec<u32> = io.writes.iter().map(|&(offset, _)| offset).collect();
    assert_eq!(
        offsets,
        [
            0x400500, 0x504508, 0x50450c, 0x504d08, 0x504d0c, 0x502c90, 0x502c94, 0x50c508,
            0x50c50c, 0x50cd08, 0x50cd0c, 0x50ac90, 0x50ac94, 0x410204, 0x410208, 0x410604,
            0x410608, 0x40013c, 0x400138, 0x400118, 0x400130, 0x40011c, 0x400134, 0x400124,
            0x409c24
        ]
    );
    assert!(io.writes.iter().all(|&(_, value)| value == 0));
    // The GPCCS status is not used by the body.
    assert_eq!(io.falcons, [("fecs", 0), ("gpccs", 0)]);
    assert_eq!(io.contexts, 0);
}

#[test]
fn flag_one_unloads_a_current_context_only() {
    let mut io = Recording {
        word_409b00: 0x8000_0000,
        ..Recording::default()
    };
    let mut state = inputs();
    state.idle.gr_50 = true; // no idle wait, so the only 0x409b00 read is the body's
    unload(&mut io, &state, 1, false).unwrap().unwrap();
    assert_eq!(io.contexts, 1);
    let mut io = Recording::default();
    unload(&mut io, &state, 1, false).unwrap().unwrap();
    assert_eq!(io.contexts, 0);
    let mut io = Recording {
        word_409b00: 0x8000_0000,
        ..Recording::default()
    };
    unload(&mut io, &state, 2, false).unwrap().unwrap();
    assert_eq!(io.contexts, 0);
}

#[test]
fn an_unloaded_graphics_only_reaches_the_falcons_with_gpu_91d() {
    let mut state = inputs();
    state.gr_1620 = false;
    let mut io = Recording::default();
    let unloaded = unload(&mut io, &state, 0, false).unwrap().unwrap();
    assert_eq!(
        (unloaded.status, unloaded.gr_1591_cleared),
        (NvStatus::OK, false)
    );
    assert!(io.writes.is_empty() && io.reads == 0 && io.falcons.is_empty());
    state.gpu_91d = true;
    let unloaded = unload(&mut io, &state, 5, false).unwrap().unwrap();
    assert_eq!(unloaded.status, NvStatus(0x3d));
    assert_eq!(io.falcons, [("fecs", 5), ("gpccs", 5)]);
    assert!(io.writes.is_empty());
}

#[test]
fn refused_inputs_and_a_done_instance_touch_nothing() {
    let cases: [fn(&mut Inputs<'_>); 3] = [
        |inputs| inputs.refused.gr_45f4 = true,
        |inputs| inputs.refused.gr_f8 = true,
        |inputs| inputs.refused.mig_or_instance = true,
    ];
    for change in cases {
        let mut state = inputs();
        change(&mut state);
        let mut io = Recording::default();
        assert!(matches!(
            unload(&mut io, &state, 0, false),
            Err(Error::Unsupported(_))
        ));
        assert!(io.writes.is_empty() && io.reads == 0);
    }
    let mut io = Recording::default();
    assert_eq!(unload(&mut io, &inputs(), 0, true), Ok(None));
    assert!(io.writes.is_empty() && io.reads == 0 && io.falcons.is_empty());
}
