extern crate std;
use super::*;
use std::{collections::BTreeMap, format, string::String, vec::Vec};

const TIMES: [u64; 2] = [0x1111_0000_1111_0001, 0x2222_0000_2222_0002];
const CA4: u32 = 0x4100;
const CONTROL_VALUE: u64 = 0x1234_5678_0020_0000;
const INSTANCE_VALUE: u64 = 0x0000_0009_0400_0000;
/// Outer error the model's UD2 sink names.
const TRAPPED: NvStatus = NvStatus(0xffff_ffff);

#[derive(Clone, Copy)]
struct DescriptorRow {
    descriptor: u32,
    pre_load: u32,
    pre_load_lock: u32,
    load: u32,
    load_lock: u32,
    word_4c: u32,
}
#[derive(Clone, Copy)]
struct PeerRow {
    word_908: u32,
    byte_90c: bool,
    post_load: u32,
}

/// GPU identities: 0 is this GPU, 1 the parent object, 2 onward the peers.
#[derive(Default)]
struct Model {
    scalars: BTreeMap<String, u32>,
    descriptors: Vec<DescriptorRow>,
    engines: Vec<u32>,
    peers: Vec<PeerRow>,
    calls: BTreeMap<&'static str, u32>,
    last_lock: u32,
    cleared: u64,
    unavailable: Option<&'static str>,
    trace: Vec<String>,
}

impl Model {
    fn scalar(&self, name: &str) -> u32 {
        self.scalars[name]
    }
    fn step(&mut self, name: &'static str, token: String) -> Service<()> {
        if self.unavailable == Some(name) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.trace.push(token);
        Ok(())
    }
    fn executed(&mut self, name: &'static str, scalar: &str) -> Service<ExecutedStatus> {
        self.step(name, name.into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar(scalar))))
    }
    fn numbered(&mut self, name: &'static str) -> u32 {
        let count = self.calls.entry(name).or_default();
        *count += 1;
        *count - 1
    }
    fn row(&self, engine: Engine) -> DescriptorRow {
        *self
            .descriptors
            .iter()
            .find(|row| u64::from(row.descriptor) == engine.0)
            .unwrap()
    }
    fn peer(&self, gpu: Gpu) -> PeerRow {
        self.peers[gpu.0 as usize - 2]
    }
}

impl Services for Model {
    fn performance_counter(&mut self) -> Executed<u64> {
        self.step("perf", "perf".into())?;
        let index = self.numbered("perf") as usize;
        Ok(match self.scalar(["perf1", "perf2"][index]) {
            0 => Ok(TIMES[index]),
            status => Err(NvStatus(status)),
        })
    }
    fn nv013521(&mut self) -> Service<()> {
        self.step("13521", "13521".into())
    }
    fn nv060495(&mut self) -> Service<ExecutedStatus> {
        self.executed("60495", "s60495")
    }
    fn init_sriov(&mut self, state: &mut State) -> Service<ExecutedStatus> {
        self.step("sriov", "sriov".into())?;
        match self.scalar("sriovset") {
            0 => {}
            value => state.gpu_4de7 = value == 1,
        }
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("sriov"))))
    }
    fn create_default_client_share(&mut self) -> Service<ExecutedStatus> {
        self.executed("share", "share")
    }
    fn nv030693(&mut self) -> Service<Option<u64>> {
        self.step("30693", "30693".into())?;
        Ok((self.scalar("rpcobj") != 0).then_some(0x528))
    }
    fn nv030693_method_528(&mut self, object: u64) -> Service<ExecutedStatus> {
        assert_eq!(object, 0x528);
        self.executed("rpc", "rpc")
    }
    fn bc_enabled(&mut self) -> Service<bool> {
        self.step("bc", "bc".into())?;
        let index = self.numbered("bc").min(31);
        Ok((self.scalar("bc") >> index) & 1 != 0)
    }
    fn descriptor_count(&mut self) -> Service<u32> {
        Ok(self.descriptors.len() as u32)
    }
    fn descriptor(&mut self, index: u32) -> Service<u32> {
        Ok(self.descriptors[index as usize].descriptor)
    }
    fn engine(&mut self, descriptor: u32) -> Service<Option<Engine>> {
        self.step("engine", format!("e:{descriptor:x}"))?;
        Ok(self
            .engines
            .contains(&descriptor)
            .then_some(Engine(u64::from(descriptor))))
    }
    fn engine_word_4c(&mut self, engine: Engine) -> Service<u32> {
        Ok(self.row(engine).word_4c)
    }
    fn log_transition_pre(&mut self, engine: Engine, transition: u32) -> Service<()> {
        self.step("pre", format!("pre:{:x}:{transition:x}", engine.0))
    }
    fn log_transition_post(&mut self, engine: Engine, transition: u32) -> Service<()> {
        self.step("post", format!("post:{:x}:{transition:x}", engine.0))
    }
    fn engine_pre_load(&mut self, engine: Engine, flags: u32) -> Service<ExecutedStatus> {
        self.step("preload", format!("preload:{:x}:{flags:x}", engine.0))?;
        let row = self.row(engine);
        self.last_lock = row.pre_load_lock;
        Ok(ExecutedStatus::completed(NvStatus(row.pre_load)))
    }
    fn engine_load(&mut self, engine: Engine, flags: u32) -> Service<ExecutedStatus> {
        self.step("load", format!("load:{:x}:{flags:x}", engine.0))?;
        let row = self.row(engine);
        self.last_lock = row.load_lock;
        Ok(ExecutedStatus::completed(NvStatus(row.load)))
    }
    fn release_gpu_locks(&mut self) -> Service<()> {
        self.step("unlock", "unlock".into())
    }
    fn acquire_gpu_locks(&mut self) -> Service<ExecutedStatus> {
        self.step("lock", "lock".into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.last_lock)))
    }
    fn store_engine_failure(
        &mut self,
        state: &mut State,
        transition: u32,
        word_4c: u32,
        start: u64,
        index: u32,
    ) -> Service<()> {
        self.step(
            "store",
            format!("store:{transition:x}:{word_4c:x}:{start:x}:{index:x}"),
        )?;
        if self.scalar("clr") != 0 {
            state.failure_6990 = 0;
        }
        Ok(())
    }
    fn nv060467(&mut self) -> Service<()> {
        self.step("60467", "60467".into())
    }
    fn nv060465(&mut self) -> Service<ExecutedStatus> {
        self.executed("60465", "s60465")
    }
    fn nv030853(&mut self) -> Service<ExecutedStatus> {
        self.executed("30853", "s30853")
    }
    fn control_2080017e(&mut self, client: u32, subdevice: u32) -> Executed<u64> {
        self.step("ctrl", format!("ctrl:{client:x}:{subdevice:x}"))?;
        Ok(match self.scalar("ctrl") {
            0 => Ok(CONTROL_VALUE),
            status => Err(NvStatus(status)),
        })
    }
    fn instance_quad_ab90(&mut self, instance: u32) -> Service<Option<u64>> {
        assert_eq!(instance, self.scalar("c9c"));
        Ok((self.scalar("inst") != 0).then_some(INSTANCE_VALUE))
    }
    fn invalid_instruction(&mut self) -> NvStatus {
        self.trace.push("trap".into());
        TRAPPED
    }
    fn nv031447(&mut self) -> Service<u32> {
        self.step("count", "count".into())?;
        let name = match self.numbered("count") {
            0 => "count1",
            _ => "count2",
        };
        Ok(self.scalar(name))
    }
    fn post_load(&mut self, state: &mut State, gpu: Gpu, flags: u32) -> Service<ExecutedStatus> {
        self.step("postload", format!("postload:{:x}:{flags:x}", gpu.0))?;
        let status = match gpu.0 {
            0 => self.scalar("post"),
            1 => self.scalar("ppost"),
            _ => self.peer(gpu).post_load,
        };
        // The fixture's PostLoad may record its own failure for this GPU.
        if gpu.0 == 0 && status != 0 && self.scalar("plrec") != 0 {
            state.failure_6990 = 0x15;
            state.failure_6994 = status;
        }
        Ok(ExecutedStatus::completed(NvStatus(status)))
    }
    fn this_gpu(&mut self) -> Service<Gpu> {
        Ok(Gpu(0))
    }
    fn gpu_word_908(&mut self, gpu: Gpu) -> Service<u32> {
        if self.unavailable == Some("g908") {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(match gpu.0 {
            0 => self.scalar("g908"),
            1 => self.scalar("p908"),
            _ => self.peer(gpu).word_908,
        })
    }
    fn gpu_byte_90c(&mut self, gpu: Gpu) -> Service<bool> {
        Ok(match gpu.0 {
            0 => self.scalar("g90c") != 0,
            1 => self.scalar("p90c") != 0,
            _ => self.peer(gpu).byte_90c,
        })
    }
    fn gpu_word_c9c(&mut self, gpu: Gpu) -> Service<u32> {
        Ok(match gpu.0 {
            0 => self.scalar("c9c"),
            1 => self.scalar("pc9c"),
            _ => unreachable!("only the parent's instance is read"),
        })
    }
    fn clear_gpu_948_9a6(&mut self, gpu: Gpu) -> Service<()> {
        if self.unavailable == Some("clear") {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.cleared |= 1 << gpu.0;
        Ok(())
    }
    fn attach_info(&mut self) -> Service<(u32, u32)> {
        self.step("info", "info".into())?;
        Ok((self.scalar("acnt"), self.scalar("amask")))
    }
    fn next_gpu(&mut self, mask: u32, iterator: &mut u32) -> Service<Option<Gpu>> {
        self.step("next", format!("next:{mask:x}:{iterator:x}"))?;
        if (*iterator as usize) < self.peers.len() {
            *iterator += 1;
            return Ok(Some(Gpu(u64::from(*iterator) + 1)));
        }
        Ok(None)
    }
    fn nv031415(&mut self) -> Service<u32> {
        self.step("31415", "31415".into())?;
        Ok(0x5a5a_0001)
    }
    fn nv031475(&mut self, value: u32) -> Service<()> {
        self.step("31475", format!("31475:{value:x}"))
    }
    fn nv000797(&mut self) -> Service<()> {
        self.step("797", "797".into())
    }
    fn nv031494(&mut self, value: u32) -> Service<()> {
        self.step("31494", format!("31494:{value:x}:1"))
    }
    fn nv031407(&mut self) -> Service<u64> {
        self.step("31407", "31407".into())?;
        Ok(0x3_1407)
    }
    fn nv031407_word_50(&mut self, object: u64) -> Service<u32> {
        assert_eq!(object, 0x3_1407);
        Ok(self.scalar("w50"))
    }
    fn device_gpu_mask(&mut self, cac: u32) -> Service<u32> {
        self.step("devmask", format!("devmask:{cac:x}"))?;
        Ok(self.scalar("devmask"))
    }
    fn parent_gpu(&mut self) -> Service<Gpu> {
        self.step("parent", "parent".into())?;
        Ok(Gpu(u64::from(self.scalar("parent"))))
    }
    fn nv031478(&mut self, begin: bool) -> Service<()> {
        self.step("31478", format!("31478:{:x}", u32::from(begin)))
    }
    fn set_bc_enabled(&mut self, enabled: bool) -> Service<()> {
        self.step("bcset", format!("bcset:{:x}", u32::from(enabled)))
    }
    fn nv036619(&mut self) -> Service<bool> {
        self.step("hyper", "hyper".into())?;
        Ok(self.scalar("hyper") != 0)
    }
    fn nv041837(&mut self) -> Service<bool> {
        self.step("mig", "mig".into())?;
        Ok(self.scalar("mig") != 0)
    }
    fn nv031288(&mut self, instance: u32, gpu_ca4: u32) -> Service<ExecutedStatus> {
        self.step("31288", format!("31288:{instance:x}:{gpu_ca4:x}"))?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("s31288"))))
    }
    fn nv043825(&mut self) -> Service<ExecutedStatus> {
        self.executed("pma", "pma")
    }
    fn log(&mut self, code: u32, argument: Option<u32>) {
        self.trace.push(match argument {
            Some(argument) => format!("d:{code:x}:{argument:x}"),
            None => format!("d:{code:x}"),
        });
    }
    fn log2(&mut self, code: u32, first: u32, second: u32) {
        self.trace.push(format!("d:{code:x}:{first:x}:{second:x}"));
    }
    fn assert_site(&mut self, line: u32) {
        self.trace.push(format!("a:{line:x}"));
    }
    fn assert_status(&mut self, status: NvStatus, line: u32) {
        self.trace.push(format!("s:{:x}:{line:x}", status.0));
    }
    fn check_level4(&mut self, line: u32) {
        self.trace.push(format!("l:4:{line:x}"));
    }
}

fn initial(model: &Model) -> State {
    State {
        gpu_e00: model.scalar("e00"),
        gpu_c9c: model.scalar("c9c"),
        gpu_ca4: CA4,
        gpu_cac: model.scalar("cac"),
        gpu_95c: model.scalar("g95c") != 0,
        gpu_1fc8: model.scalar("g1fc8") != 0,
        client_423c: 0xc1d0_0001,
        subdevice_4244: 0xc1d0_0003,
        gpu_4de7: model.scalar("g4de7") != 0,
        gpu_52f9: model.scalar("g52f9") != 0,
        gpu_543e: model.scalar("g543e") != 0,
        gpu_5440: model.scalar("g5440") != 0,
        gpu_4138: 0xdead_beef_dead_beef,
        gpu_4218: 0x7777_7777_7777_7777,
        gpu_52f1: false,
        gpu_52f3: false,
        failure_6990: model.scalar("rec"),
        failure_6994: 0x7000_0009,
    }
}

fn words(text: &str) -> Vec<u32> {
    text.split(':')
        .map(|word| u32::from_str_radix(word, 16).unwrap())
        .collect()
}

fn parse(inputs: &str) -> Model {
    let mut model = Model::default();
    for field in inputs.split_whitespace() {
        let (name, value) = field.split_once('=').unwrap();
        match name {
            "D" => {
                for row in value.split(',').filter(|row| !row.is_empty()) {
                    let row = words(row);
                    model.descriptors.push(DescriptorRow {
                        descriptor: row[0],
                        pre_load: row[2],
                        pre_load_lock: row[3],
                        load: row[4],
                        load_lock: row[5],
                        word_4c: row[6],
                    });
                    if row[1] != 0 {
                        model.engines.push(row[0]);
                    }
                }
            }
            "G" => {
                for row in value.split(',').filter(|row| !row.is_empty()) {
                    let row = words(row);
                    model.peers.push(PeerRow {
                        word_908: row[0],
                        byte_90c: row[1] != 0,
                        post_load: row[2],
                    });
                }
            }
            _ => {
                model
                    .scalars
                    .insert(name.into(), u32::from_str_radix(value, 16).unwrap());
            }
        }
    }
    model
}

const PLAIN: &str = "flags=0 perf1=0 perf2=0 g4de7=0 g52f9=0 g543e=0 e00=0 c9c=3 cac=0 g95c=0 \
    g5440=0 g90c=0 g908=0 g1fc8=0 rec=0 s60495=0 sriov=0 sriovset=0 rpcobj=1 rpc=0 share=0 bc=0 \
    s60465=0 s30853=0 ctrl=0 inst=1 count1=1 count2=1 post=0 plrec=0 clr=0 acnt=1 amask=8 w50=8 \
    devmask=18 parent=0 pc9c=4 p908=0 p90c=0 ppost=0 hyper=0 mig=0 s31288=0 pma=0 \
    D=10000100:1:0:0:0:0:4c01,10000200:0:0:0:0:0:4c02,10000300:1:56:0:56:0:4c03 G=";

fn with(change: &str) -> Model {
    let mut model = parse(PLAIN);
    let changed = parse(change);
    model.scalars.extend(changed.scalars);
    if change.contains("D=") {
        model.descriptors = changed.descriptors;
        model.engines = changed.engines;
    }
    if change.contains("G=") {
        model.peers = changed.peers;
    }
    model
}

#[test]
fn plain_pass_loads_each_engine_and_marks_the_gpu_loaded() {
    let mut model = parse(PLAIN);
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Ok(NvStatus::OK));
    assert!(!state.gpu_52f1 && state.gpu_52f3);
    assert_eq!((state.gpu_4138, state.gpu_4218), (0, CONTROL_VALUE));
    assert_eq!(state.failure_6990, 0);
    let trace = model.trace.join(" ");
    // Both loops run every present engine and reacquire the locks after each.
    assert!(trace
        .contains("pre:10000100:4 preload:10000100:0 post:10000100:4 bc unlock lock e:10000200"));
    assert!(trace.contains("load:10000300:0 post:10000300:5 bc unlock lock 30853"));
    assert!(trace.ends_with("count postload:0:0 hyper pma"));
}

#[test]
fn engine_failures_fill_the_first_failure_record_once() {
    let mut model = with("D=10000100:1:0:0:51:0:4c01");
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Ok(NvStatus(0x51)));
    assert_eq!(
        (state.failure_6990, state.failure_6994),
        (FAILURE_LOAD_ENGINE, 0x51)
    );
    // The Load indicator stays set and the loaded flag is never written.
    assert!(state.gpu_52f1 && !state.gpu_52f3);
    assert_eq!(
        model.trace.last().unwrap(),
        &format!("store:5:4c01:{:x}:0", TIMES[0])
    );

    let mut model = with("D=10000100:1:1f:0:0:0:4c01");
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Ok(NvStatus(0x1f)));
    assert_eq!(state.failure_6990, FAILURE_PRE_LOAD_ENGINE);
    assert!(!state.gpu_52f1);

    // A populated record is left alone and no transition details are stored.
    let mut model = with("rec=77 D=10000100:1:1f:0:0:0:4c01");
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Ok(NvStatus(0x1f)));
    assert_eq!(
        (state.failure_6990, state.failure_6994),
        (0x77, 0x7000_0009)
    );
    assert!(!model.trace.iter().any(|token| token.starts_with("store")));
}

#[test]
fn unavailable_service_stops_the_pass_without_a_status() {
    for name in [
        "perf", "sriov", "share", "preload", "load", "ctrl", "postload", "pma",
    ] {
        let mut model = parse(PLAIN);
        model.unavailable = Some(name);
        let mut state = initial(&model);
        assert_eq!(
            load(&mut model, &mut state, 0),
            Err(NvStatus::NOT_SUPPORTED),
            "{name}"
        );
        // GPU+52f3 is written before the last callee, as in the original.
        assert_eq!(state.gpu_52f3, name == "pma");
        assert!(!model.trace.contains(&"pma".into()));
    }
}

#[test]
fn missing_instance_entry_ends_in_the_invalid_instruction_sink() {
    let mut model = with("g4de7=1 e00=1 inst=0");
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Err(TRAPPED));
    assert!(model.trace.join(" ").ends_with("d:1d5d0000 a:1d5d trap"));
    let mut model = with("g4de7=1 e00=1");
    let mut state = initial(&model);
    assert_eq!(load(&mut model, &mut state, 0), Ok(NvStatus::OK));
    assert_eq!(state.gpu_4218, INSTANCE_VALUE);
}

#[test]
fn multi_gpu_broadcast_outer_errors_restore_bc_and_exit_thread_section() {
    // Outer errors during next_gpu, clear, and post_load must always restore
    // broadcast mode (bcset:1) and exit the thread section (31478:0).
    for fail in ["g908", "next", "clear", "postload"] {
        let mut model = with("count1=2 count2=2 bc=ffffffff w50=0 G=0:0:0");
        model.unavailable = Some(fail);
        let mut state = initial(&model);
        assert_eq!(
            load(&mut model, &mut state, 0),
            Err(NvStatus::NOT_SUPPORTED),
            "{fail}"
        );
        let trace = model.trace.join(" ");
        assert!(
            trace.ends_with("bcset:1 31478:0"),
            "{fail} left broadcast/thread state open: {trace}"
        );
        let enters = model.trace.iter().filter(|t| *t == "31478:1").count();
        let exits = model.trace.iter().filter(|t| *t == "31478:0").count();
        assert_eq!(enters, exits, "{fail} unbalanced 31478: {trace}");
    }

    // Outer error during broadcast_begin (set_bc_enabled(false) failing after
    // nv031478(true)) must still exit the thread section (31478:0).
    let mut model = with("count1=2 count2=2 bc=ffffffff w50=0 G=0:0:0");
    model.unavailable = Some("bcset");
    let mut state = initial(&model);
    assert_eq!(
        load(&mut model, &mut state, 0),
        Err(NvStatus::NOT_SUPPORTED)
    );
    let trace = model.trace.join(" ");
    assert!(
        trace.ends_with("31478:1 parent 31478:0"),
        "broadcast_begin failure left thread section open: {trace}"
    );
}

#[test]
#[ignore = "requires the hash-pinned original base Load oracle"]
fn compare_original_base_load() {
    let path = std::env::var_os("NV_RS_GPU_BASE_LOAD_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for line in fixture.lines() {
        let mut parts = line.split(';');
        let mut model = parse(parts.next().unwrap());
        let outputs: Vec<u64> = parts
            .next()
            .unwrap()
            .split_whitespace()
            .map(|word| u64::from_str_radix(word, 16).unwrap())
            .collect();
        let expected_trace = parts.next().unwrap();
        let mut state = initial(&model);
        let flags = model.scalar("flags");
        let (trapped, status) = match load(&mut model, &mut state, flags) {
            Ok(status) => (0, status.0),
            Err(TRAPPED) => (1, 0),
            Err(status) => panic!("unavailable service {status:?}: {line}"),
        };
        let actual = [
            trapped,
            u64::from(status),
            state.gpu_4138,
            u64::from(state.gpu_52f1),
            u64::from(state.gpu_52f3),
            state.gpu_4218,
            u64::from(state.failure_6990),
            u64::from(state.failure_6994),
            model.cleared,
            model.cleared,
        ];
        assert_eq!(model.trace.join(" "), expected_trace, "{line}");
        assert_eq!(actual.as_slice(), outputs.as_slice(), "{line}");
        count += 1;
    }
    assert_eq!(count, 7450);
}
