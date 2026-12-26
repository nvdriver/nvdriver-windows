//! Tests of `gr_fecs_start`: the embedded transcript lines and the rows of
//! `tools/check_gpu_graphics_fecs_start_binary.py`.
extern crate std;
use super::*;
use crate::gpu::fecs_mailbox::{FailureKind, Side, Window};
use std::{format, string::String, string::ToString, vec, vec::Vec};

/// Transcript lines 166380-166381 and 167029-167097 of target/trace/b3-bar0.txt:
/// (write, register, value).
const TRACED: [(bool, u32, u32); 71] = [
    (false, 0x409044, 0x0),
    (true, 0x409044, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x1),
    (false, 0x409818, 0x0),
    (true, 0x409800, 0x0),
    (true, 0x409500, 0x3fffffff),
    (true, 0x409504, 0x21),
    (true, 0x409c24, 0xe0002),
    (false, 0x17e480, 0x401c0062),
    (false, 0x12006c, 0x10),
    (false, 0x140480, 0x401c0062),
    (false, 0x142480, 0x401c0062),
    (false, 0x144480, 0x401c0062),
    (false, 0x146480, 0x401c0062),
    (false, 0x148480, 0x401c0062),
    (false, 0x14a480, 0x401c0062),
    (false, 0x14c480, 0x401c0062),
    (false, 0x14e480, 0x401c0062),
    (false, 0x150480, 0x401c0062),
    (false, 0x152480, 0x401c0062),
    (false, 0x154480, 0x401c0062),
    (false, 0x156480, 0x401c0062),
    (false, 0x158480, 0x401c0062),
    (false, 0x15a480, 0x401c0062),
    (false, 0x15c480, 0x401c0062),
    (false, 0x15e480, 0x401c0062),
    (true, 0x409800, 0x0),
    (true, 0x409500, 0x0),
    (true, 0x409504, 0x10),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x111800),
    (true, 0x409800, 0x0),
    (true, 0x409500, 0x0),
    (true, 0x409504, 0x16),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0xf0c00),
    (true, 0x409800, 0x0),
    (true, 0x409500, 0x0),
    (true, 0x409504, 0x25),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0xb300),
    (true, 0x409800, 0x0),
    (true, 0x409500, 0x0),
    (true, 0x409504, 0x1a),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x0),
    (false, 0x409800, 0x140e00),
];

#[derive(Default)]
struct Model {
    /// Values per register, consumed in order; the last one repeats.
    reads: std::collections::HashMap<u32, std::collections::VecDeque<u32>>,
    ltc: u32,
    checks: std::collections::VecDeque<u32>,
    start: u32,
    trace: Vec<String>,
}

impl Model {
    fn put(&mut self, register: u32, values: &[u32]) {
        self.reads
            .insert(register, values.iter().copied().collect());
    }
}

impl RegisterIo for Model {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = match self.reads.get_mut(&offset) {
            Some(values) if values.len() > 1 => values.pop_front().unwrap(),
            Some(values) if values.len() == 1 => values[0],
            _ if (0x14_0000..0x18_0000).contains(&offset) && offset & 0x1fff == 0x480 => self.ltc,
            _ => 0,
        };
        self.trace.push(format!("r:{offset:x}:{value:x}"));
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.trace.push(format!("w:{offset:x}:{value:x}"));
        Ok(())
    }
}

impl SubmitIo for Model {
    type Unavailable = NvStatus;
    fn prepare_submit(&mut self, _raw_method: u32) -> Result<(), NvStatus> {
        Ok(())
    }
}

impl WaitIo for Model {
    type Unavailable = NvStatus;
    fn reset_timeout(&mut self) -> Result<NvStatus, NvStatus> {
        Ok(NvStatus::OK)
    }
    fn start_timer(&mut self, window: Window) -> Result<(), NvStatus> {
        self.trace
            .push(format!("ts:{:x}:{:x}", window.interval, window.flags));
        Ok(())
    }
    fn check_timeout(&mut self) -> Result<NvStatus, NvStatus> {
        let status = self.checks.pop_front().unwrap_or(0);
        self.trace.push(format!("tc:43b:{status:x}"));
        Ok(NvStatus(status))
    }
    fn invalid_condition(&mut self, _side: Side, _operation: u32) -> Result<(), NvStatus> {
        panic!("no invalid operator is used")
    }
    fn extra_work_033180(&mut self) -> Result<(), NvStatus> {
        self.trace.push("wt".into());
        Ok(())
    }
    fn yield_049819(&mut self) -> Result<(), NvStatus> {
        self.trace.push("y".into());
        Ok(())
    }
    fn report_failure(
        &mut self,
        kind: FailureKind,
        tag: u32,
        _index: u32,
        _value: u32,
    ) -> Result<(), NvStatus> {
        let flags = match kind {
            FailureKind::Timeout => 0x300_0000,
            FailureKind::Rejected => 0x400_0000,
        };
        self.trace.push(format!("rep:{flags:x}:{tag:x}"));
        self.trace.push("dump".into());
        Ok(())
    }
}

impl Io for Model {
    fn start_falcons(&mut self) -> Result<NvStatus, NvStatus> {
        self.trace.push("start".into());
        Ok(NvStatus(self.start))
    }
    fn assertion(&mut self, line: u32) -> Result<(), NvStatus> {
        self.trace.push(format!("A:{line:x}"));
        Ok(())
    }
    fn status_report(&mut self, status: NvStatus, line: u32) -> Result<(), NvStatus> {
        self.trace.push(format!("S:{:x}:{line:x}", status.0));
        Ok(())
    }
}

impl PostUnloadIo for Model {
    fn delay_us(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        self.trace.push(format!("du:{microseconds:x}"));
        Ok(())
    }
}

fn v100() -> Inputs {
    Inputs {
        gpu_4de4: false,
        gpu_e00: false,
        gpu_1e18: 4,
        gpu_90e: false,
        gpu_4de2: false,
        mig: false,
        instance: 0,
        grinfo_0: 1,
        gr_15b1: false,
        gr_15b2: false,
        gr_15b3: false,
        gr_15c0: GV100_GR_15C0,
        three_d: true,
        gr_45f4: false,
        gpc_count: 6,
        chip: GV100,
        grinfo_530: true,
        grinfo_550: 0x28,
        max_subcontexts: 0x40,
        lpwr: Some(Lpwr {
            controls_e0: 0,
            mask_1820: 0,
        }),
    }
}

/// The values the transcript shows each register returning, in order.
fn traced_model() -> Model {
    let mut model = Model::default();
    let mut values: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    for (write, register, value) in TRACED {
        if !write {
            values.entry(register).or_default().push(value);
        }
    }
    for (register, list) in values {
        model.put(register, &list);
    }
    model
}

#[test]
fn the_traced_first_open_is_reproduced_line_for_line() {
    let mut model = traced_model();
    let mut state = State::new(GV100_BUFFERS);
    let outcome = discover(&mut model, &v100(), &mut state).unwrap();
    assert_eq!(outcome.status, NvStatus::OK);
    let accesses: Vec<String> = model
        .trace
        .iter()
        .filter(|event| event.starts_with("r:") || event.starts_with("w:"))
        .cloned()
        .collect();
    let expected: Vec<String> = TRACED
        .iter()
        .map(|(write, register, value)| {
            format!("{}:{register:x}:{value:x}", if *write { 'w' } else { 'r' })
        })
        .collect();
    assert_eq!(accesses, expected);
    // The provider call sits between the two traced ranges.
    assert_eq!(model.trace[2], "start");
    assert_eq!(&state.sizes[..4], &[0x11_1800, 0xf_0c00, 0xb300, 0x14_0e00]);
    assert_eq!(state.sizes[SPILL], 6 * 0x4b0 * 0x100);
    assert_eq!(state.sizes[PAGEPOOL], 0x2_0000);
    assert_eq!(state.sizes[RTV_CB], 0);
    assert_eq!(state.sizes[SETUP], 0);
    assert_eq!(state.grinfo_4f0, 0x800);
    assert!(state.fecs_running && outcome.started);
    assert_eq!(outcome.ready, Some(1));
    assert_eq!(outcome.mailbox6, Some(0));
    assert_eq!(
        (outcome.ltc_slices, outcome.ltc_count),
        (Some(4), Some(0x10))
    );
    assert_eq!(outcome.answered, 0xf);
    // A second call does nothing: the main size is known.
    let mut again = Model::default();
    assert_eq!(
        discover(&mut again, &v100(), &mut state).unwrap(),
        Outcome::default()
    );
    assert!(again.trace.is_empty());
}

#[test]
fn refusals_come_before_any_access() {
    let cases: [fn(&mut Inputs); 6] = [
        |inputs| inputs.gpu_4de4 = true,
        |inputs| inputs.mig = true,
        |inputs| inputs.instance = 1,
        |inputs| inputs.grinfo_0 = 0,
        |inputs| {
            inputs.lpwr = Some(Lpwr {
                controls_e0: 4,
                mask_1820: 0,
            })
        },
        |inputs| {
            inputs.lpwr = Some(Lpwr {
                controls_e0: 0,
                mask_1820: 1,
            })
        },
    ];
    for change in cases {
        let mut inputs = v100();
        change(&mut inputs);
        let mut model = Model::default();
        let mut state = State::new(GV100_BUFFERS);
        assert!(matches!(
            discover(&mut model, &inputs, &mut state),
            Err(Error::Unsupported(_))
        ));
        assert!(model.trace.is_empty());
        assert_eq!(state, State::new(GV100_BUFFERS));
    }
}

#[test]
fn a_fecs_that_never_answers_ends_with_the_timeout_status() {
    let mut model = Model {
        checks: [0, 0x65].into_iter().collect(),
        ..Model::default()
    };
    let mut state = State::new(GV100_BUFFERS);
    let outcome = discover(&mut model, &v100(), &mut state).unwrap();
    assert_eq!(outcome.status, TIMEOUT);
    assert!(outcome.started && !state.fecs_running);
    assert_eq!(outcome.ready, None);
    assert_eq!(state.sizes, [0; BUFFERS]);
    assert!(!model.trace.iter().any(|event| event.starts_with("w:4095")));
}

fn oracle(kind: &str) -> Vec<Vec<String>> {
    let path = std::env::var("NV_RS_GRAPHICS_FECS_START_ORACLE").unwrap();
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with(kind))
        .map(|line| line.split('|').map(str::to_string).collect())
        .collect()
}

fn numbers(text: &str) -> Vec<u32> {
    text.split_whitespace()
        .map(|word| u32::from_str_radix(word, 16).unwrap())
        .collect()
}

/// The read lists of a row's events: per register, in order.
fn replay(model: &mut Model, events: &str) {
    let mut values: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    for event in events.split_whitespace() {
        let fields: Vec<&str> = event.split(':').collect();
        match fields[0] {
            "r" => values
                .entry(u32::from_str_radix(fields[1], 16).unwrap())
                .or_default()
                .push(u32::from_str_radix(fields[2], 16).unwrap()),
            "tc" => model
                .checks
                .push_back(u32::from_str_radix(fields[2], 16).unwrap()),
            _ => {}
        }
    }
    for (register, list) in values {
        model.put(register, &list);
    }
}

#[test]
#[ignore = "needs NV_RS_GRAPHICS_FECS_START_ORACLE"]
fn compare_original_discovery() {
    let rows = oracle("S|");
    let (mut refused, mut failed, mut spun) = (0, 0, 0);
    for row in &rows {
        let label = row[1].as_str();
        let gpu = numbers(&row[2]);
        let gr = numbers(&row[4]);
        let grinfo = numbers(&row[5]);
        let chip = numbers(&row[7]);
        let lpwr = numbers(&row[10]);
        let inputs = Inputs {
            gpu_4de4: gpu[2] != 0,
            gpu_e00: gpu[3] != 0,
            gpu_1e18: numbers(&row[3])[0],
            gpu_90e: gpu[0] != 0,
            gpu_4de2: gpu[1] != 0,
            mig: false,
            instance: 0,
            grinfo_0: grinfo[0],
            gr_15b1: gr[0] != 0,
            gr_15b2: gr[1] != 0,
            gr_15b3: gr[2] != 0,
            gr_15c0: gr[3] != 0,
            three_d: gr[4] != 0,
            gr_45f4: gr[5] != 0,
            gpc_count: numbers(&row[6])[0],
            chip: Chip {
                id_14: chip[0],
                id_17: chip[1],
                id_1c: chip[2],
                id_1e: chip[3],
                id_25: chip[4],
                id_2f: chip[5],
            },
            grinfo_530: grinfo[11] != 0,
            grinfo_550: grinfo[12],
            max_subcontexts: numbers(&row[8])[0],
            lpwr: (lpwr[0] != 0).then_some(Lpwr {
                controls_e0: lpwr[1],
                mask_1820: lpwr[2],
            }),
        };
        // Graphics+52fc and +159e matter only with GRinfo+0 clear.
        assert_eq!((gr[6], gpu[4], gpu[5], grinfo[1]), (0, 0, 0, 0), "{label}");
        let mut state = State::new(Buffers {
            grinfo_c: grinfo[2],
            grinfo_14: grinfo[3],
            grinfo_18: grinfo[4],
            grinfo_1c: grinfo[5],
            grinfo_20: grinfo[6],
            grinfo_28: grinfo[7],
            grinfo_2c: grinfo[8],
            grinfo_40: grinfo[9],
        });
        state.sizes[MAIN] = grinfo[10];
        let mut model = Model {
            start: numbers(&row[9])[0],
            ..Model::default()
        };
        replay(&mut model, &row[15]);
        let result = discover(&mut model, &inputs, &mut state);
        // The Lpwr fixture events of the harness are not accesses.
        let expected: Vec<&str> = row[15]
            .split_whitespace()
            .filter(|event| !event.starts_with("lp:") && !event.starts_with("pg"))
            .collect();
        if lpwr[2] != 0 {
            assert!(matches!(result, Err(Error::Unsupported(_))), "{label}");
            assert!(model.trace.is_empty(), "{label}");
            refused += 1;
            continue;
        }
        assert_eq!(model.trace, expected, "{label}");
        assert!(model.checks.is_empty(), "{label}");
        let sizes = numbers(&row[12]);
        let clamped = numbers(&row[13]);
        let other = numbers(&row[14]);
        assert_eq!(state.sizes.to_vec(), sizes, "{label}");
        assert_eq!(
            vec![
                state.buffers.grinfo_c,
                state.buffers.grinfo_14,
                state.buffers.grinfo_18,
                state.buffers.grinfo_1c,
                state.buffers.grinfo_20,
                state.buffers.grinfo_28
            ],
            clamped,
            "{label}"
        );
        assert_eq!(
            (
                state.grinfo_4f0,
                u32::from(state.fecs_running),
                u32::from(state.kgr_1a9)
            ),
            (other[0], other[1], other[2]),
            "{label}"
        );
        if row[11] == "loop" {
            assert!(matches!(result, Err(Error::Unsupported(_))), "{label}");
            spun += 1;
            continue;
        }
        let outcome = result.unwrap();
        assert_eq!(format!("{:x}", outcome.status.0), row[11], "{label}");
        failed += usize::from(outcome.status != NvStatus::OK);
    }
    assert!(
        rows.len() >= 160 && refused == 2 && failed >= 40 && spun == 3,
        "{} {refused} {failed} {spun}",
        rows.len()
    );
}

#[test]
#[ignore = "needs NV_RS_GRAPHICS_FECS_START_ORACLE"]
fn compare_original_constants_and_subcontext_count() {
    let rows = oracle("C|");
    assert_eq!(rows.len(), 1);
    let word = |name: &str| {
        rows[0][1]
            .split_whitespace()
            .chain(rows[0][2].split_whitespace())
            .find_map(|item| item.strip_prefix(&format!("{name}=")))
            .map(|value| u32::from_str_radix(value, 16).unwrap())
            .unwrap()
    };
    assert_eq!(
        GV100_BUFFERS,
        Buffers {
            grinfo_c: word("c"),
            grinfo_14: word("14"),
            grinfo_18: word("18"),
            grinfo_1c: word("1c"),
            grinfo_20: word("20"),
            grinfo_28: word("28"),
            grinfo_2c: word("2c"),
            grinfo_40: word("40"),
        }
    );
    // The chip constants follow the GRinfo words; "14" and "1c" name both.
    let chip: Vec<u32> = rows[0][2]
        .split_whitespace()
        .map(|item| u32::from_str_radix(item.split_once('=').unwrap().1, 16).unwrap())
        .collect();
    assert_eq!(
        GV100,
        Chip {
            id_14: chip[0],
            id_17: chip[1],
            id_1c: chip[2],
            id_1e: chip[3],
            id_25: chip[4],
            id_2f: chip[5],
        }
    );
    assert_eq!(u32::from(GV100_GR_15C0), numbers(&rows[0][4])[0]);
    // The Lpwr control object of a GV100: no control, no mask.
    assert_eq!(&numbers(&rows[0][7])[..5], &[0; 5]);
    let rows = oracle("K|");
    let mut cases = 0;
    for row in &rows {
        let (cached, argument) = (numbers(&row[2])[0], numbers(&row[3])[0]);
        assert_eq!(numbers(&row[6])[0], 0);
        if cached != 0 || argument != 0 {
            continue;
        }
        let mut model = Model::default();
        replay(&mut model, &row[7]);
        let count = subcontext_count(&mut model, numbers(&row[1])[0] != 0).unwrap();
        assert_eq!(count, numbers(&row[4])[0], "{row:?}");
        assert_eq!(model.trace.join(" "), row[7], "{row:?}");
        cases += 1;
    }
    assert!(cases >= 20, "{cases}");
}

#[test]
#[ignore = "needs NV_RS_GRAPHICS_FECS_START_ORACLE"]
fn compare_original_unload_stages() {
    // StateUnload makes the same accesses with FECS running and the sizes
    // known as without, and keeps both.
    let rows = oracle("U|");
    assert!(rows.len() >= 48 && rows.len().is_multiple_of(2));
    for pair in rows.chunks(2) {
        assert_eq!(pair[0][1], pair[1][1]);
        assert_eq!((pair[0][3].as_str(), pair[1][3].as_str()), ("0", "1"));
        assert_eq!(pair[0][5], pair[1][5]);
        assert_eq!(pair[0][7], pair[1][7]);
        assert_eq!(pair[1][6], format!("1 {}", pair[1][4]));
    }
    let rows = oracle("P|");
    let mut post = 0;
    for row in &rows {
        if row[1] == "pre" {
            // No access, status 0, the GRinfo words unchanged.
            assert_eq!((row[3].as_str(), row[6].as_str()), ("0", ""));
            assert_eq!(row[4], row[5]);
            continue;
        }
        let mut model = Model::default();
        model.put(PMC_ENABLE, &[numbers(&row[3])[0]]);
        let status = post_unload(&mut model, numbers(&row[2])[0] != 0).unwrap();
        assert_eq!(format!("{:x}", status.0), row[4]);
        assert_eq!(model.trace.join(" "), row[6]);
        post += 1;
    }
    assert_eq!(post, 4);
}

#[test]
#[ignore = "requires the physical transcript target/trace/b3-bar0.txt"]
fn the_embedded_lines_are_the_transcript() {
    let path = std::env::var_os("NV_RS_B3_BAR0_TRANSCRIPT").expect("path of b3-bar0.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (first, last) in [(166_380, 166_381), (167_029, 167_097)] {
        for line in &lines[first - 1..last] {
            let fields: Vec<&str> = line.split_whitespace().collect();
            found.push((
                fields[0] == "W",
                u32::from_str_radix(fields[1], 16).unwrap(),
                u32::from_str_radix(fields[2].trim_start_matches("0x"), 16).unwrap(),
            ));
        }
    }
    assert_eq!(found, TRACED.to_vec());
}
