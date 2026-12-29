extern crate std;
use super::*;
use std::{collections::BTreeMap, format, string::String, vec::Vec};

const TIME: u64 = 0x1111_0000_1111_0001;
const CLIENT: u32 = 0xc1d0_0001;
const SUBDEVICE: u32 = 0xc1d0_0003;
const CA4: u32 = 0x4100;
const C9C: u32 = 3;
/// Outer error the model's capacity sink names.
const OVERFLOW: NvStatus = NvStatus(0xffff_ffff);

#[derive(Clone, Copy)]
struct DescriptorRow {
    descriptor: u32,
    post_load: u32,
    lock: u32,
    word_4c: u32,
}
#[derive(Clone, Copy)]
struct GpuRow {
    own: bool,
    byte_52f3: bool,
    word_ca4: u32,
    word_c9c: u32,
    set: u32,
    remove: u32,
}

/// GPU identities: 0 is this GPU, 1 + index the object of a list row.
#[derive(Default)]
struct Model {
    scalars: BTreeMap<String, u32>,
    descriptors: Vec<DescriptorRow>,
    engines: Vec<u32>,
    gpus: Vec<GpuRow>,
    calls: BTreeMap<&'static str, u32>,
    last_lock: u32,
    allocated: u64,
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
    /// Fields of this GPU when the list has no row for it.
    fn own(&self) -> GpuRow {
        self.gpus
            .iter()
            .copied()
            .find(|row| row.own)
            .unwrap_or(GpuRow {
                own: true,
                byte_52f3: false,
                word_ca4: CA4,
                word_c9c: C9C,
                set: 0,
                remove: 0,
            })
    }
    fn gpu(&self, gpu: Gpu) -> GpuRow {
        match gpu.0 {
            0 => self.own(),
            identity => self.gpus[identity as usize - 1],
        }
    }
    fn control(
        &mut self,
        name: &'static str,
        gpu: Gpu,
        (client, subdevice): (u32, u32),
        rest: String,
    ) -> Service<()> {
        self.step(
            name,
            format!("{name}:{:x}:{client:x}:{subdevice:x}:{rest}", gpu.0),
        )
    }
}

fn hex(words: &[u32]) -> String {
    words
        .iter()
        .map(|word| format!("{word:x}"))
        .collect::<Vec<_>>()
        .join(":")
}

impl Services for Model {
    fn performance_counter(&mut self) -> Executed<u64> {
        self.step("perf", "perf".into())?;
        Ok(match self.scalar("perf") {
            0 => Ok(TIME),
            status => Err(NvStatus(status)),
        })
    }
    fn gpu_23b0_byte_260(&mut self) -> Service<bool> {
        Ok(self.scalar("o260") != 0)
    }
    fn gpu_23b0_method_1d8(&mut self) -> Service<ExecutedStatus> {
        self.executed("method", "s1d8")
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
    fn engine_post_load(&mut self, engine: Engine, flags: u32) -> Service<ExecutedStatus> {
        self.step("postload", format!("postload:{:x}:{flags:x}", engine.0))?;
        let row = self.row(engine);
        self.last_lock = row.lock;
        Ok(ExecutedStatus::completed(NvStatus(row.post_load)))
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
    fn nv036619(&mut self) -> Service<bool> {
        self.step("hyper", "hyper".into())?;
        let name = ["hyper1", "hyper2"][self.numbered("hyper") as usize];
        Ok(self.scalar(name) != 0)
    }
    fn nv042363(&mut self) -> Service<u8> {
        self.step("42363", "42363".into())?;
        Ok(self.scalar("vcfg") as u8)
    }
    fn control_2080400b(
        &mut self,
        client: u32,
        subdevice: u32,
        value: u8,
    ) -> Service<ExecutedStatus> {
        self.step(
            "vgpucfg",
            format!("vgpucfg:{client:x}:{subdevice:x}:{value:x}"),
        )?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("svcfg"))))
    }
    fn allocate(&mut self, size: u32) -> Service<Option<Buffer>> {
        self.step("alloc", format!("alloc:{size:x}"))?;
        if self.numbered("alloc") + 1 == self.scalar("allocfail") {
            return Ok(None);
        }
        self.allocated += 1;
        Ok(Some(Buffer(self.allocated)))
    }
    fn free(&mut self, buffer: Option<Buffer>) -> Service<()> {
        self.step(
            "free",
            format!("free:{:x}", buffer.map_or(0, |buffer| buffer.0)),
        )
    }
    fn zero(&mut self, buffer: Buffer, size: u32) -> Service<()> {
        self.step("zero", format!("zero:{:x}:{size:x}", buffer.0))
    }
    fn attach_info(&mut self) -> Executed<(u32, u32)> {
        self.step("info", "info".into())?;
        Ok(match self.scalar("attach") {
            0 => Ok((0x7e57, self.scalar("amask"))),
            status => Err(NvStatus(status)),
        })
    }
    fn next_gpu(&mut self, mask: u32, iterator: &mut u32) -> Service<Option<Gpu>> {
        self.step("next", format!("next:{mask:x}:{iterator:x}"))?;
        let index = *iterator as usize;
        let returned = self.calls.get("next").copied().unwrap_or(0);
        if index < self.gpus.len() && returned < self.scalar("limit") {
            self.numbered("next");
            *iterator += 1;
            let identity = if self.gpus[index].own { 0 } else { index + 1 };
            return Ok(Some(Gpu(identity as u64)));
        }
        Ok(None)
    }
    fn this_gpu(&mut self) -> Service<Gpu> {
        Ok(Gpu(0))
    }
    fn gpu_byte_52f3(&mut self, gpu: Gpu) -> Service<bool> {
        Ok(self.gpu(gpu).byte_52f3)
    }
    fn gpu_word_ca4(&mut self, gpu: Gpu) -> Service<u32> {
        Ok(self.gpu(gpu).word_ca4)
    }
    fn gpu_word_c9c(&mut self, gpu: Gpu) -> Service<u32> {
        Ok(self.gpu(gpu).word_c9c)
    }
    fn gpu_word_423c(&mut self, gpu: Gpu) -> Service<u32> {
        Ok(match gpu.0 {
            0 => CLIENT,
            identity => 0xc1e0_0001 + ((identity as u32 - 1) << 8),
        })
    }
    fn gpu_word_4244(&mut self, gpu: Gpu) -> Service<u32> {
        Ok(match gpu.0 {
            0 => SUBDEVICE,
            identity => 0xc1e0_0003 + ((identity as u32 - 1) << 8),
        })
    }
    fn p2p_caps(
        &mut self,
        gpu_ids: [u32; 2],
        count: u32,
        info: &mut PeerInfo,
    ) -> Service<ExecutedStatus> {
        self.step("p2p", format!("p2p:{}:{count:x}", hex(&gpu_ids)))?;
        let index = self.numbered("p2p");
        if index + 1 == self.scalar("p2pfail") {
            return Ok(ExecutedStatus::completed(NvStatus(self.scalar("p2pst"))));
        }
        info.p2p_caps = 0xca00_0000 + index;
        info.optimal_read_ces = 0x0d00_0000 + index;
        info.optimal_write_ces = 0x0e00_0000 + index;
        for (step, byte) in info.caps_status.iter_mut().enumerate() {
            *byte = (index as usize + step) as u8;
        }
        info.bus_peer_id = 0xb000_0000 + index;
        info.bus_egm_peer_id = 0xe900_0000 + index;
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
    fn control_20800ab5(
        &mut self,
        gpu: Gpu,
        handles: (u32, u32),
        buffer: Buffer,
        params: &SetP2pCaps,
    ) -> Service<ExecutedStatus> {
        let (used, rest) = params.infos.split_at(params.count as usize);
        assert!(rest.iter().all(|info| *info == PeerInfo::ZERO));
        let mut token = format!("{:x}:{:x}", buffer.0, params.count);
        for info in used {
            let status: String = info
                .caps_status
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            token += &format!(
                "/{}:{status}:{}",
                hex(&[
                    info.gpu_id,
                    info.gpu_instance,
                    info.p2p_caps,
                    info.optimal_read_ces,
                    info.optimal_write_ces
                ]),
                hex(&[info.bus_peer_id, info.bus_egm_peer_id])
            );
        }
        self.control("set", gpu, handles, token)?;
        Ok(ExecutedStatus::completed(NvStatus(self.gpu(gpu).set)))
    }
    fn control_20800ab6(
        &mut self,
        gpu: Gpu,
        handles: (u32, u32),
        params: &RemoveP2pCaps,
    ) -> Service<ExecutedStatus> {
        let (used, rest) = params.gpu_ids.split_at(params.count as usize);
        assert!(rest.iter().all(|word| *word == 0));
        let token = format!("{:x}:{}", params.count, hex(used));
        self.control("remove", gpu, handles, token)?;
        Ok(ExecutedStatus::completed(NvStatus(self.gpu(gpu).remove)))
    }
    fn nv042370(&mut self) -> Service<ExecutedStatus> {
        self.executed("42370", "types")
    }
    fn control_2080013f(
        &mut self,
        client: u32,
        subdevice: u32,
        buffer: Buffer,
    ) -> Service<ExecutedStatus> {
        self.step(
            "board",
            format!("board:{client:x}:{subdevice:x}:{:x}", buffer.0),
        )?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("board"))))
    }
    fn nv030360(&mut self) -> Service<ExecutedStatus> {
        self.executed("30360", "fabric")
    }
    fn gpu_448(&mut self) -> Service<bool> {
        self.step("reboot", "reboot".into())?;
        Ok(self.scalar("reboot") & 0xff != 0)
    }
    fn nv031135(&mut self) -> Service<()> {
        self.step("31135", "31135".into())
    }
    fn capacity_exceeded(&mut self) -> NvStatus {
        self.trace.push("overflow".into());
        OVERFLOW
    }
    fn log(&mut self, code: u32, argument: Option<u32>) {
        self.trace.push(match argument {
            Some(argument) => format!("d:{code:x}:{argument:x}"),
            None => format!("d:{code:x}"),
        });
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
    fn check_status_level4(&mut self, status: NvStatus, line: u32) {
        self.trace.push(format!("c:4:{:x}:{line:x}", status.0));
    }
}

fn initial(model: &Model) -> State {
    let own = model.own();
    State {
        gpu_e00: model.scalar("e00"),
        gpu_c9c: own.word_c9c,
        gpu_ca4: own.word_ca4,
        gpu_23b0: model.scalar("g23b0") != 0,
        client_423c: CLIENT,
        subdevice_4244: SUBDEVICE,
        gpu_543e: model.scalar("g543e") != 0,
        gpu_97e: model.scalar("g97e") != 0,
        gpu_6901: true,
        gpu_4360: None,
        failure_6990: model.scalar("rec"),
        failure_6994: 0x7000_0009,
        retained_p2p_buffers: [None; 3],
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
                        post_load: row[2],
                        lock: row[3],
                        word_4c: row[4],
                    });
                    if row[1] != 0 {
                        model.engines.push(row[0]);
                    }
                }
            }
            "G" => {
                for row in value.split(',').filter(|row| !row.is_empty()) {
                    let row = words(row);
                    model.gpus.push(GpuRow {
                        own: row[0] != 0,
                        byte_52f3: row[1] != 0,
                        word_ca4: row[2],
                        word_c9c: row[3],
                        set: row[4],
                        remove: row[5],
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

const PLAIN: &str = "flags=0 perf=0 e00=0 g23b0=1 o260=1 s1d8=0 g543e=0 rec=0 clr=0 hyper1=0 \
    hyper2=0 vcfg=1 svcfg=0 allocfail=0 attach=0 amask=1d p2pfail=0 p2pst=40 limit=ffffffff \
    types=0 board=0 fabric=0 reboot=0 g97e=0 \
    D=10000100:1:0:0:4c01,10000200:0:0:0:4c02,10000300:1:56:0:4c03 \
    G=0:1:4200:1:0:0,0:0:4300:2:0:0,1:0:4100:3:0:0,0:1:4400:4:0:0";

fn with(change: &str) -> Model {
    let mut model = parse(PLAIN);
    let changed = parse(change);
    model.scalars.extend(changed.scalars);
    if change.contains("D=") {
        model.descriptors = changed.descriptors;
        model.engines = changed.engines;
    }
    if change.contains("G=") {
        model.gpus = changed.gpus;
    }
    model
}

#[test]
fn plain_pass_runs_each_engine_and_fills_the_board_block() {
    let mut model = parse(PLAIN);
    let mut state = initial(&model);
    let mut scratch = P2pScratch::ZERO;
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus::OK)
    );
    assert_eq!(state.gpu_4360, Some(Buffer(1)));
    assert_eq!((state.failure_6990, state.gpu_6901), (0, true));
    assert_eq!(
        model.trace.join(" "),
        "perf method e:10000100 pre:10000100:6 postload:10000100:0 post:10000100:6 unlock lock \
         e:10000200 e:10000300 pre:10000300:6 postload:10000300:0 post:10000300:6 unlock lock \
         hyper alloc:88 zero:1:88 board:c1d00001:c1d00003:1 hyper 30360 reboot"
    );

    // A failed board control frees the block; a required reboot is latched once.
    let mut model = with("board=56 reboot=1");
    let mut state = initial(&model);
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus::OK)
    );
    assert_eq!(state.gpu_4360, None);
    assert!(state.gpu_97e && !state.gpu_6901);
    assert!(model
        .trace
        .join(" ")
        .ends_with("free:1 hyper 30360 reboot 31135"));
}

#[test]
fn engine_failures_fill_the_first_failure_record_once() {
    let mut model = with("D=10000100:1:51:0:4c01");
    let mut state = initial(&model);
    let mut scratch = P2pScratch::ZERO;
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus(0x51))
    );
    assert_eq!(
        (state.failure_6990, state.failure_6994),
        (FAILURE_POST_LOAD_ENGINE, 0x51)
    );
    assert_eq!(
        model.trace.last().unwrap(),
        &format!("store:6:4c01:{TIME:x}:0")
    );

    // A failed lock reacquire is an unknown failure.
    let mut model = with("D=10000100:1:0:40:4c01");
    let mut state = initial(&model);
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus(0x40))
    );
    assert_eq!(state.failure_6990, FAILURE_POST_LOAD_UNKNOWN);

    // A populated record is left alone and no transition details are stored.
    let mut model = with("rec=77 D=10000100:1:1f:0:4c01");
    let mut state = initial(&model);
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus(0x1f))
    );
    assert_eq!(
        (state.failure_6990, state.failure_6994),
        (0x77, 0x7000_0009)
    );
    assert!(!model.trace.iter().any(|token| token.starts_with("store")));
}

#[test]
fn p2p_caps_reach_every_visited_gpu_and_are_removed_after_a_failure() {
    let mut model = with("e00=100 g543e=1");
    let mut state = initial(&model);
    let mut scratch = P2pScratch::ZERO;
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus::OK)
    );
    let trace = model.trace.join(" ");
    // Loaded GPUs learn about this GPU; this GPU learns about all three.
    assert!(trace.contains("p2p:4200:4100:2 set:1:c1e00001:c1e00003:1:1/4100:3:"));
    assert!(trace.contains("p2p:4100:4200:2 p2p:4100:4100:1 p2p:4100:4400:2 set:0:"));
    assert!(!trace.contains("set:2:") && !trace.contains("remove"));
    // The three blocks are freed before _nv042370rm; the board block is the fourth.
    assert!(trace.ends_with(
        "free:1 free:2 free:3 42370 alloc:88 zero:4:88 board:c1d00001:c1d00003:4 hyper 30360 \
         reboot"
    ));
    assert_eq!(state.gpu_4360, Some(Buffer(4)));
    assert_eq!(state.retained_p2p_buffers, [None; 3]);

    // The control fails on the last GPU: the two before it are undone.
    let mut model = with("e00=100 g543e=1 G=0:1:4200:1:0:0,1:0:4100:3:0:0,0:1:4400:4:1f:0");
    let mut state = initial(&model);
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Ok(NvStatus(0x1f))
    );
    assert_eq!(
        (state.failure_6990, state.failure_6994),
        (FAILURE_POST_LOAD_UNKNOWN, 0x1f)
    );
    assert!(model.trace.join(" ").ends_with(
        "d:f7d1000:1f c:4:1f:f7d next:1d:0 remove:1:c1e00001:c1e00003:1:4100 next:1d:1 \
         next:1d:0 next:1d:1 next:1d:2 next:1d:3 remove:0:c1d00001:c1d00003:3:4200:4100:4400 \
         next:1d:2 free:1 free:2 free:3 d:10581000:1f c:4:1f:1058"
    ));
}

#[test]
fn unavailable_service_stops_the_pass_without_a_status() {
    let mut scratch = P2pScratch::ZERO;
    for name in [
        "perf", "method", "postload", "lock", "hyper", "alloc", "info", "next", "p2p", "set",
        "free", "42370", "30360", "reboot",
    ] {
        let mut model = with("e00=100 g543e=1");
        model.unavailable = Some(name);
        let mut state = initial(&model);
        // The method runs only without a GSP client.
        if name == "method" {
            state.gpu_e00 = 0;
        }
        assert_eq!(
            post_load(&mut model, &mut state, &mut scratch, 0),
            Err(NvStatus::NOT_SUPPORTED),
            "{name}"
        );
        assert_eq!(state.failure_6990, 0);
        assert!(!model.trace.contains(&"reboot".into()));
    }
}

#[test]
fn p2p_outer_errors_free_every_acquired_buffer() {
    let mut scratch = P2pScratch::ZERO;
    // Outer errors during attach_info, zero, and control_20800ab5 must free
    // all three temporary P2P buffers instead of leaking them.
    for name in ["info", "zero", "next", "p2p", "set"] {
        let mut model = with("e00=100 g543e=1");
        model.unavailable = Some(name);
        let mut state = initial(&model);
        assert_eq!(
            post_load(&mut model, &mut state, &mut scratch, 0),
            Err(NvStatus::NOT_SUPPORTED),
            "{name}"
        );
        let trace = model.trace.join(" ");
        assert!(
            trace.ends_with("free:1 free:2 free:3"),
            "{name} leaked P2P buffers: {trace}"
        );
        assert_eq!(state.retained_p2p_buffers, [None; 3]);
    }
}

#[test]
fn p2p_outer_error_during_later_alloc_frees_prior_buffers_and_failing_free_retains_handle() {
    struct CustomFail {
        inner: Model,
        alloc_err_on: Option<u32>,
        alloc_count: u32,
        fail_free_id: Option<u64>,
    }

    impl Services for CustomFail {
        fn performance_counter(&mut self) -> Executed<u64> {
            self.inner.performance_counter()
        }
        fn gpu_23b0_byte_260(&mut self) -> Service<bool> {
            self.inner.gpu_23b0_byte_260()
        }
        fn gpu_23b0_method_1d8(&mut self) -> Service<ExecutedStatus> {
            self.inner.gpu_23b0_method_1d8()
        }
        fn descriptor_count(&mut self) -> Service<u32> {
            self.inner.descriptor_count()
        }
        fn descriptor(&mut self, index: u32) -> Service<u32> {
            self.inner.descriptor(index)
        }
        fn engine(&mut self, descriptor: u32) -> Service<Option<Engine>> {
            self.inner.engine(descriptor)
        }
        fn engine_word_4c(&mut self, engine: Engine) -> Service<u32> {
            self.inner.engine_word_4c(engine)
        }
        fn log_transition_pre(&mut self, engine: Engine, transition: u32) -> Service<()> {
            self.inner.log_transition_pre(engine, transition)
        }
        fn log_transition_post(&mut self, engine: Engine, transition: u32) -> Service<()> {
            self.inner.log_transition_post(engine, transition)
        }
        fn engine_post_load(&mut self, engine: Engine, flags: u32) -> Service<ExecutedStatus> {
            self.inner.engine_post_load(engine, flags)
        }
        fn release_gpu_locks(&mut self) -> Service<()> {
            self.inner.release_gpu_locks()
        }
        fn acquire_gpu_locks(&mut self) -> Service<ExecutedStatus> {
            self.inner.acquire_gpu_locks()
        }
        fn store_engine_failure(
            &mut self,
            state: &mut State,
            transition: u32,
            word_4c: u32,
            start: u64,
            index: u32,
        ) -> Service<()> {
            self.inner
                .store_engine_failure(state, transition, word_4c, start, index)
        }
        fn nv036619(&mut self) -> Service<bool> {
            self.inner.nv036619()
        }
        fn nv042363(&mut self) -> Service<u8> {
            self.inner.nv042363()
        }
        fn control_2080400b(
            &mut self,
            client: u32,
            subdevice: u32,
            value: u8,
        ) -> Service<ExecutedStatus> {
            self.inner.control_2080400b(client, subdevice, value)
        }
        fn allocate(&mut self, size: u32) -> Service<Option<Buffer>> {
            self.alloc_count += 1;
            if self.alloc_err_on == Some(self.alloc_count) {
                return Err(NvStatus::INSUFFICIENT_RESOURCES);
            }
            self.inner.allocate(size)
        }
        fn free(&mut self, buffer: Option<Buffer>) -> Service<()> {
            if let (Some(target), Some(buf)) = (self.fail_free_id, buffer) {
                if buf.0 == target {
                    self.inner.trace.push(format!("free_err:{:x}", buf.0));
                    return Err(NvStatus::STATE_IN_USE);
                }
            }
            self.inner.free(buffer)
        }
        fn zero(&mut self, buffer: Buffer, size: u32) -> Service<()> {
            self.inner.zero(buffer, size)
        }
        fn attach_info(&mut self) -> Executed<(u32, u32)> {
            self.inner.attach_info()
        }
        fn next_gpu(&mut self, mask: u32, iterator: &mut u32) -> Service<Option<Gpu>> {
            self.inner.next_gpu(mask, iterator)
        }
        fn this_gpu(&mut self) -> Service<Gpu> {
            self.inner.this_gpu()
        }
        fn gpu_byte_52f3(&mut self, gpu: Gpu) -> Service<bool> {
            self.inner.gpu_byte_52f3(gpu)
        }
        fn gpu_word_ca4(&mut self, gpu: Gpu) -> Service<u32> {
            self.inner.gpu_word_ca4(gpu)
        }
        fn gpu_word_c9c(&mut self, gpu: Gpu) -> Service<u32> {
            self.inner.gpu_word_c9c(gpu)
        }
        fn gpu_word_423c(&mut self, gpu: Gpu) -> Service<u32> {
            self.inner.gpu_word_423c(gpu)
        }
        fn gpu_word_4244(&mut self, gpu: Gpu) -> Service<u32> {
            self.inner.gpu_word_4244(gpu)
        }
        fn p2p_caps(
            &mut self,
            gpu_ids: [u32; 2],
            count: u32,
            info: &mut PeerInfo,
        ) -> Service<ExecutedStatus> {
            self.inner.p2p_caps(gpu_ids, count, info)
        }
        fn control_20800ab5(
            &mut self,
            gpu: Gpu,
            handles: (u32, u32),
            buffer: Buffer,
            params: &SetP2pCaps,
        ) -> Service<ExecutedStatus> {
            self.inner.control_20800ab5(gpu, handles, buffer, params)
        }
        fn control_20800ab6(
            &mut self,
            gpu: Gpu,
            handles: (u32, u32),
            params: &RemoveP2pCaps,
        ) -> Service<ExecutedStatus> {
            self.inner.control_20800ab6(gpu, handles, params)
        }
        fn nv042370(&mut self) -> Service<ExecutedStatus> {
            self.inner.nv042370()
        }
        fn control_2080013f(
            &mut self,
            client: u32,
            subdevice: u32,
            buffer: Buffer,
        ) -> Service<ExecutedStatus> {
            self.inner.control_2080013f(client, subdevice, buffer)
        }
        fn nv030360(&mut self) -> Service<ExecutedStatus> {
            self.inner.nv030360()
        }
        fn gpu_448(&mut self) -> Service<bool> {
            self.inner.gpu_448()
        }
        fn nv031135(&mut self) -> Service<()> {
            self.inner.nv031135()
        }
        fn capacity_exceeded(&mut self) -> NvStatus {
            self.inner.capacity_exceeded()
        }
        fn log(&mut self, code: u32, argument: Option<u32>) {
            self.inner.log(code, argument)
        }
        fn assert_site(&mut self, line: u32) {
            self.inner.assert_site(line)
        }
        fn assert_status(&mut self, status: NvStatus, line: u32) {
            self.inner.assert_status(status, line)
        }
        fn check_level4(&mut self, line: u32) {
            self.inner.check_level4(line)
        }
        fn check_status_level4(&mut self, status: NvStatus, line: u32) {
            self.inner.check_status_level4(status, line)
        }
    }

    let mut scratch = P2pScratch::ZERO;

    // 2nd allocate returns Err -> 1st buffer is freed.
    let mut svc = CustomFail {
        inner: with("e00=100 g543e=1"),
        alloc_err_on: Some(2),
        alloc_count: 0,
        fail_free_id: None,
    };
    let mut state = initial(&svc.inner);
    assert_eq!(
        post_load(&mut svc, &mut state, &mut scratch, 0),
        Err(NvStatus::INSUFFICIENT_RESOURCES)
    );
    assert!(svc.inner.trace.join(" ").ends_with("alloc:504 free:1"));
    assert_eq!(state.retained_p2p_buffers, [None; 3]);

    // 3rd allocate returns Err -> 1st and 2nd buffers are freed.
    let mut svc = CustomFail {
        inner: with("e00=100 g543e=1"),
        alloc_err_on: Some(3),
        alloc_count: 0,
        fail_free_id: None,
    };
    let mut state = initial(&svc.inner);
    assert_eq!(
        post_load(&mut svc, &mut state, &mut scratch, 0),
        Err(NvStatus::INSUFFICIENT_RESOURCES)
    );
    assert!(svc
        .inner
        .trace
        .join(" ")
        .ends_with("alloc:504 alloc:80 free:1 free:2"));
    assert_eq!(state.retained_p2p_buffers, [None; 3]);

    // Failing free on buffer 1 still frees buffers 2 & 3 and retains buffer 1
    // until retry_free_retained succeeds.
    let mut svc = CustomFail {
        inner: with("e00=100 g543e=1"),
        alloc_err_on: None,
        alloc_count: 0,
        fail_free_id: Some(1),
    };
    let mut state = initial(&svc.inner);
    assert_eq!(
        post_load(&mut svc, &mut state, &mut scratch, 0),
        Err(NvStatus::STATE_IN_USE)
    );
    assert!(svc
        .inner
        .trace
        .join(" ")
        .ends_with("free_err:1 free:2 free:3"));
    assert_eq!(state.retained_p2p_buffers, [Some(Buffer(1)), None, None]);

    // Re-entering post_load while retained_p2p_buffers still holds an unfreed
    // handle rejects with STATE_IN_USE and preserves the retained handle.
    let mut retry_svc = CustomFail {
        inner: with("e00=100 g543e=1"),
        alloc_err_on: None,
        alloc_count: 0,
        fail_free_id: None,
    };
    assert_eq!(
        post_load(&mut retry_svc, &mut state, &mut scratch, 0),
        Err(NvStatus::STATE_IN_USE)
    );
    assert_eq!(state.retained_p2p_buffers, [Some(Buffer(1)), None, None]);

    svc.fail_free_id = None;
    assert_eq!(state.retry_free_retained(&mut svc), Ok(()));
    assert_eq!(state.retained_p2p_buffers, [None; 3]);
    assert_eq!(svc.inner.trace.last().unwrap(), "free:1");

    // Outer error during board block zero frees gpu_4360 cleanly; if free also
    // fails, gpu_4360 stays populated so the caller retains ownership.
    let mut model = with("board=0");
    model.unavailable = Some("zero");
    let mut state = initial(&model);
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(state.gpu_4360, None);
    assert!(model.trace.join(" ").ends_with("alloc:88 free:1"));

    let mut svc = CustomFail {
        inner: with("board=0"),
        alloc_err_on: None,
        alloc_count: 0,
        fail_free_id: Some(1),
    };
    svc.inner.unavailable = Some("board");
    let mut state = initial(&svc.inner);
    assert_eq!(
        post_load(&mut svc, &mut state, &mut scratch, 0),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(state.gpu_4360, Some(Buffer(1)));
}

#[test]
fn a_thirty_third_visited_gpu_ends_in_the_capacity_sink() {
    let rows: Vec<String> = (0..33)
        .map(|index| format!("{}:1:{:x}:0:0:0", u32::from(index == 0), 0x5000 + index))
        .collect();
    let mut model = with(&format!("e00=100 g543e=1 G={}", rows.join(",")));
    let mut state = initial(&model);
    let mut scratch = P2pScratch::ZERO;
    assert_eq!(
        post_load(&mut model, &mut state, &mut scratch, 0),
        Err(OVERFLOW)
    );
    assert!(model
        .trace
        .join(" ")
        .ends_with("overflow free:1 free:2 free:3"));
    assert!(!model.trace.iter().any(|token| token.starts_with("set")));
}

#[test]
#[ignore = "requires the hash-pinned original base PostLoad oracle"]
fn compare_original_base_post_load() {
    let path =
        std::env::var_os("NV_RS_GPU_BASE_POST_LOAD_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    let mut scratch = P2pScratch::ZERO;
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
        let status = match post_load(&mut model, &mut state, &mut scratch, flags) {
            Ok(status) => status.0,
            Err(status) => panic!("unavailable service {status:?}: {line}"),
        };
        let actual = [
            u64::from(status),
            u64::from(state.failure_6990),
            u64::from(state.failure_6994),
            u64::from(state.gpu_97e),
            u64::from(state.gpu_6901),
            state.gpu_4360.map_or(0, |buffer| buffer.0),
        ];
        assert_eq!(model.trace.join(" "), expected_trace, "{line}");
        assert_eq!(actual.as_slice(), outputs.as_slice(), "{line}");
        count += 1;
    }
    assert_eq!(count, 4540);
}
