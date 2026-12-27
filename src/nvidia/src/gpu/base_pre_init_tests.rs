extern crate std;
use super::*;
use std::{collections::BTreeMap, format, string::String, vec::Vec};

#[derive(Clone, Copy)]
struct DescriptorRow {
    descriptor: u32,
    byte_48: bool,
    present: bool,
    delete: u32,
    pre_init: u32,
}
#[derive(Clone, Copy)]
struct ClassRow {
    class: u32,
    retained: bool,
    delete: u32,
}

#[derive(Default)]
struct Model {
    scalars: BTreeMap<String, u32>,
    descriptors: Vec<DescriptorRow>,
    classes: Vec<ClassRow>,
    engines: Vec<u32>,
    listing: Vec<u32>,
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
    fn executed(&mut self, name: &'static str) -> Service<ExecutedStatus> {
        self.step(name, name.into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar(name))))
    }
    fn row(&self, descriptor: u32) -> DescriptorRow {
        *self
            .descriptors
            .iter()
            .find(|row| row.descriptor == descriptor)
            .unwrap()
    }
    fn class(&self, class: u32) -> ClassRow {
        *self.classes.iter().find(|row| row.class == class).unwrap()
    }
    fn outcome<T>(&self, name: &str, value: T) -> Result<T, NvStatus> {
        match self.scalar(name) {
            0 => Ok(value),
            status => Err(NvStatus(status)),
        }
    }
}

impl Services for Model {
    fn create_prereq_tracker(&mut self) -> Service<ExecutedStatus> {
        self.executed("tracker")
    }
    fn init_branding(&mut self) -> Service<ExecutedStatus> {
        self.step("brand", "brand".into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("brand"))))
    }
    fn rtd3_gc6_data(&mut self) -> Service<()> {
        self.step("rtd3", "rtd3".into())
    }
    fn nv030279(&mut self) -> Service<()> {
        self.step("30279", "30279".into())
    }
    fn determine_self_hosted(&mut self) -> Service<()> {
        self.step("selfhost", "selfhost".into())
    }
    fn gpu_lock_owned(&mut self) -> Service<bool> {
        self.step("owner", "owner".into())?;
        Ok(self.scalar("owner") != 0)
    }
    fn firmware_handles_1fa0(&mut self) -> Service<Option<[u32; 3]>> {
        Ok((self.scalar("h1fa0") != 0).then_some([0xf100_0001, 0xf100_0002, 0xf100_0003]))
    }
    fn allocate_client_and_device(&mut self) -> Executed<[u32; 3]> {
        self.step("alloc", "alloc".into())?;
        Ok(self.outcome("alloc", [0xc1d0_0001, 0xc1d0_0002, 0xc1d0_0003]))
    }
    fn client_under_lock(&mut self, client: u32) -> Executed<u64> {
        self.step("client", format!("client:{client:x}"))?;
        Ok(self.outcome("client", 0x1111_2222_3333_4444))
    }
    fn subdevice_by_handle(&mut self, client_object: u64, subdevice: u32) -> Executed<u64> {
        self.step("subdev", format!("subdev:{client_object:x}:{subdevice:x}"))?;
        Ok(self.outcome("subdev", 0x5555_6666_7777_8888))
    }
    fn free_internal_objects(&mut self) -> Service<()> {
        self.step("free", "free".into())
    }
    fn guest_client_1fa8(&mut self) -> Service<Option<u32>> {
        Ok((self.scalar("g1fa8") != 0).then_some(0xc1e0_0077))
    }
    fn nv054215(&mut self, client: u32, object: u32) -> Service<()> {
        self.step("54215", format!("54215:{client:x}:{object:x}"))
    }
    fn system_7e(&mut self) -> Service<bool> {
        Ok(self.scalar("sys7e") != 0)
    }
    fn allocate_lock_sink(&mut self) -> Executed<u32> {
        self.step("sink", "sink".into())?;
        Ok(self.outcome("sink", 0xc1d0_0004))
    }
    fn allocate_chip_info(&mut self) -> Service<bool> {
        self.step("chipalloc", "chipalloc".into())?;
        Ok(self.scalar("chipalloc") != 0)
    }
    fn chip_info_control(&mut self, client: u32, subdevice: u32) -> Executed<ChipInfo> {
        self.step("ctrl", format!("ctrl:{client:x}:{subdevice:x}"))?;
        Ok(self.outcome(
            "ctrl",
            ChipInfo {
                byte_0: 0x5a,
                word_c: 0x1db4_10de,
                word_10: 0x1212_10de,
                word_14: 0xa1,
            },
        ))
    }
    fn free_chip_info(&mut self) -> Service<()> {
        self.step("chipfree", "chipfree".into())
    }
    fn construct_user_register_access_map(&mut self) -> Service<ExecutedStatus> {
        self.executed("map")
    }
    fn build_generic_falcon_list(&mut self) -> Service<ExecutedStatus> {
        self.executed("falcons")
    }
    fn build_video_engine_list(&mut self) -> Service<ExecutedStatus> {
        self.executed("video")
    }
    fn validate_mig(&mut self) -> Service<bool> {
        self.step("mig", "mig".into())?;
        Ok(self.scalar("migvalid") != 0)
    }
    fn nv042366(&mut self) -> Service<ExecutedStatus> {
        self.step("42366", "42366".into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("s42366"))))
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
    fn engine_byte_48(&mut self, engine: Engine) -> Service<bool> {
        Ok(self.row(engine.0 as u32).byte_48)
    }
    fn engine_is_present(&mut self, engine: Engine) -> Service<bool> {
        self.step("present", format!("present:{:x}", engine.0))?;
        Ok(self.row(engine.0 as u32).present)
    }
    fn destroy_missing_engine(&mut self, engine: Engine) -> Service<()> {
        self.step("destroy", format!("destroy:{:x}", engine.0))?;
        self.engines.retain(|key| u64::from(*key) != engine.0);
        Ok(())
    }
    fn delete_engine_class(&mut self, descriptor: u32) -> Service<ExecutedStatus> {
        self.step("delcls", format!("delcls:{descriptor:x}"))?;
        Ok(ExecutedStatus::completed(NvStatus(
            self.row(descriptor).delete,
        )))
    }
    fn class_count(&mut self) -> Service<u32> {
        Ok(self.classes.len() as u32)
    }
    fn class_at(&mut self, index: u32) -> Service<u32> {
        Ok(self.classes[index as usize].class)
    }
    fn class_retained(&mut self, class: u32) -> Service<bool> {
        self.step("retained", format!("retained:{class:x}"))?;
        Ok(self.class(class).retained)
    }
    fn nv030260(&mut self, class: u32) -> Service<ExecutedStatus> {
        self.step("30260", format!("30260:{class:x}"))?;
        Ok(ExecutedStatus::completed(NvStatus(
            self.class(class).delete,
        )))
    }
    fn nv031235(&mut self) -> Service<ExecutedStatus> {
        self.step("31235", "31235".into())?;
        Ok(ExecutedStatus::completed(NvStatus(self.scalar("s31235"))))
    }
    fn log_transition_pre(&mut self, engine: Engine) -> Service<()> {
        self.step("pre", format!("pre:{:x}", engine.0))
    }
    fn log_transition_post(&mut self, engine: Engine) -> Service<()> {
        self.step("post", format!("post:{:x}", engine.0))
    }
    fn engine_pre_init(&mut self, engine: Engine) -> Service<ExecutedStatus> {
        self.step("preinit", format!("preinit:{:x}", engine.0))?;
        Ok(ExecutedStatus::completed(NvStatus(
            self.row(engine.0 as u32).pre_init,
        )))
    }
    fn class_list_count(&mut self, descriptor: u32) -> Executed<u32> {
        self.step("lcount", format!("lcount:{descriptor:x}"))?;
        Ok(match self.listing[0] {
            0 => Ok(self.listing[1]),
            status => Err(NvStatus(status)),
        })
    }
    fn class_list_fill(&mut self, descriptor: u32, count: u32) -> Executed<u32> {
        self.step("lalloc", format!("lalloc:{:x}", count << 2))?;
        self.trace.push(format!("lfill:{descriptor:x}"));
        Ok(match self.listing[2] {
            0 => Ok(self.listing[3]),
            status => Err(NvStatus(status)),
        })
    }
    fn class_list_item(&mut self, index: u32) -> Service<u32> {
        Ok(self.listing[4 + index as usize])
    }
    fn class_list_free(&mut self) -> Service<()> {
        self.step("lfree", "lfree".into())
    }
    fn delete_class(&mut self, class: u32) -> Service<()> {
        self.step("del", format!("del:{class:x}"))
    }
    fn nv030928(&mut self) -> Service<bool> {
        self.step("30928", "30928".into())?;
        Ok(self.scalar("p30928") != 0)
    }
    fn init_optimus(&mut self) -> Service<()> {
        self.step("optimus", "optimus".into())
    }
    fn log(&mut self, code: u32, argument: Option<u32>) {
        self.trace.push(match argument {
            Some(argument) => format!("d:{code:x}:{argument:x}"),
            None => format!("d:{code:x}"),
        });
    }
    fn note(&mut self, code: u32) {
        self.trace.push(format!("n:{code:x}"));
    }
    fn assert_site(&mut self, line: u32) {
        self.trace.push(format!("a:{line:x}"));
    }
    fn assert_status(&mut self, status: NvStatus, line: u32) {
        self.trace.push(format!("s:{:x}:{line:x}", status.0));
    }
    fn assert_level4(&mut self, status: NvStatus, line: u32) {
        self.trace.push(format!("l4:{:x}:{line:x}", status.0));
    }
}

fn initial(e00: u32, mig: bool) -> State {
    State {
        gpu_e00: e00,
        client_423c: 0x7000_0001,
        device_4240: 0x7000_0002,
        subdevice_4244: 0x7000_0003,
        lock_sink_4248: 0x7000_0004,
        subdevice_object_4250: 0,
        client_object_4258: 0,
        chip_info_4358: false,
        byte_d38: 0x77,
        word_cec: 0x7000_0005,
        word_cf4: 0x7000_0006,
        word_cf8: 0x7000_0007,
        mig_92d: mig,
        mig_931: true,
        fully_constructed_52f4: false,
    }
}

fn words(text: &str, separator: char) -> Vec<u32> {
    text.split(separator)
        .filter(|word| !word.is_empty())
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
                    let row = words(row, ':');
                    model.descriptors.push(DescriptorRow {
                        descriptor: row[0],
                        byte_48: row[2] != 0,
                        present: row[3] != 0,
                        delete: row[4],
                        pre_init: row[5],
                    });
                    if row[1] != 0 {
                        model.engines.push(row[0]);
                    }
                }
            }
            "C" => {
                for row in value.split(',').filter(|row| !row.is_empty()) {
                    let row = words(row, ':');
                    model.classes.push(ClassRow {
                        class: row[0],
                        retained: row[2] != 0,
                        delete: row[3],
                    });
                    if row[1] != 0 {
                        model.engines.push(row[0]);
                    }
                }
            }
            "L" => model.listing = words(value, ':'),
            _ => {
                model
                    .scalars
                    .insert(name.into(), u32::from_str_radix(value, 16).unwrap());
            }
        }
    }
    model
}

const PLAIN: &str = "e00=0 sys7e=0 owner=1 tracker=0 brand=0 h1fa0=1 alloc=0 client=0 subdev=0 \
    g1fa8=1 sink=0 chipalloc=1 ctrl=0 map=0 falcons=0 video=0 mig=0 migvalid=1 s42366=0 \
    s31235=0 p30928=1 D=10000100:1:0:1:0:0,10000200:1:0:1:0:56 C= L=0:0:0:0";

#[test]
fn physical_pass_allocates_handles_and_runs_each_engine() {
    let mut model = parse(PLAIN);
    let mut state = initial(0, false);
    assert_eq!(pre_init(&mut model, &mut state), Ok(NvStatus::OK));
    assert!(state.fully_constructed_52f4 && state.chip_info_4358);
    assert_eq!(state.lock_sink_4248, 0);
    assert_eq!(state.word_cec, 0x1db4_10de);
    assert!(model.trace.contains(&"preinit:10000100".into()));
    // An engine that reports NOT_SUPPORTED is destroyed and its class removed.
    assert!(model.trace.contains(&"destroy:10000200".into()));
    assert_eq!(model.engines, [0x1000_0100]);
}

#[test]
fn unavailable_service_stops_the_pass_without_a_status() {
    for name in ["tracker", "alloc", "ctrl", "preinit", "optimus"] {
        let mut model = parse(PLAIN);
        model.unavailable = Some(name);
        let mut state = initial(0, false);
        assert_eq!(
            pre_init(&mut model, &mut state),
            Err(NvStatus::NOT_SUPPORTED),
            "{name}"
        );
        assert!(!model.trace.contains(&"optimus".into()));
    }
}

#[test]
#[ignore = "requires the hash-pinned original base PreInit oracle"]
fn compare_original_base_pre_init() {
    let path =
        std::env::var_os("NV_RS_GPU_BASE_PRE_INIT_ORACLE").expect("generate the oracle first");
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
        let mut state = initial(model.scalar("e00"), model.scalar("mig") != 0);
        let status = pre_init(&mut model, &mut state).unwrap();
        let actual = [
            u64::from(status.0),
            u64::from(state.client_423c),
            u64::from(state.device_4240),
            u64::from(state.subdevice_4244),
            u64::from(state.lock_sink_4248),
            state.subdevice_object_4250,
            state.client_object_4258,
            u64::from(state.chip_info_4358),
            u64::from(state.byte_d38),
            u64::from(state.word_cec),
            u64::from(state.word_cf4),
            u64::from(state.word_cf8),
            u64::from(state.mig_92d),
            u64::from(state.mig_931),
            u64::from(state.fully_constructed_52f4),
        ];
        assert_eq!(model.trace.join(" "), expected_trace, "{line}");
        assert_eq!(actual.as_slice(), outputs.as_slice(), "{line}");
        count += 1;
    }
    assert_eq!(count, 2032);
}
