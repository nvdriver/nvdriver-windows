extern crate std;
use super::*;
use std::{format, string::String, vec::Vec};

struct Model {
    lock: NvStatus,
    sanity: Sanity,
    body: NvStatus,
    gpu_id: u32,
    e01: bool,
    p38618: bool,
    record: Option<Nv033863Record>,
    st26825: NvStatus,
    f4de7_52f9: bool,
    entry: Option<bool>,
    st60518: NvStatus,
    link: bool,
    mask: u32,
    system: bool,
    table: [ProbedGpu; PROBED_GPUS],
    unavailable: Option<&'static str>,
    held: bool,
    trace: Vec<String>,
}

fn table() -> [ProbedGpu; PROBED_GPUS] {
    let mut table = [ProbedGpu {
        gpu_id: 0,
        init_attempted: false,
        init_status: NvStatus(0xa5a5_a5a5),
    }; PROBED_GPUS];
    for (index, slot) in table.iter_mut().enumerate() {
        slot.gpu_id = 0x100 + index as u32;
    }
    table[9].gpu_id = 0x105;
    table
}

impl Default for Model {
    fn default() -> Self {
        Self {
            lock: NvStatus::OK,
            sanity: Sanity {
                gpu_908: 0,
                connected_915: true,
                gpu_917: false,
                gpu_918: 0,
                gpu_91d: false,
            },
            body: NvStatus::OK,
            gpu_id: 0x105,
            e01: false,
            p38618: false,
            record: None,
            st26825: NvStatus::OK,
            f4de7_52f9: false,
            entry: None,
            st60518: NvStatus::OK,
            link: false,
            mask: 1,
            system: false,
            table: table(),
            unavailable: None,
            held: false,
            trace: Vec::new(),
        }
    }
}

impl Model {
    fn step(&mut self, name: &'static str, token: String) -> Result<(), NvStatus> {
        if self.unavailable == Some(name) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.trace.push(token);
        Ok(())
    }
    fn body(&mut self, name: &'static str, token: String) -> Result<ExecutedStatus, NvStatus> {
        assert!(self.held);
        self.step(name, token)?;
        Ok(ExecutedStatus::completed(self.body))
    }
}

impl Services for Model {
    fn acquire_gpu_locks(&mut self) -> Result<ExecutedStatus, NvStatus> {
        self.step("lock", "lock".into())?;
        self.held = self.lock == NvStatus::OK;
        Ok(ExecutedStatus::completed(self.lock))
    }
    fn release_gpu_locks(&mut self) {
        assert!(self.held);
        self.held = false;
        self.trace.push("unlock".into());
    }
    fn sanity(&mut self) -> Result<Sanity, NvStatus> {
        assert!(self.held);
        Ok(self.sanity)
    }
    fn state_pre_init(&mut self) -> Result<ExecutedStatus, NvStatus> {
        self.body("pre", "pre".into())
    }
    fn state_init(&mut self) -> Result<ExecutedStatus, NvStatus> {
        self.body("init", "init".into())
    }
    fn state_load(&mut self, flags: u32) -> Result<ExecutedStatus, NvStatus> {
        self.body("load", format!("load:{flags:x}"))
    }
    fn record_init_status(&mut self, status: NvStatus) -> Result<(), NvStatus> {
        assert!(!self.held);
        self.step("record", "mutex".into())?;
        set_init_status(&mut self.table, self.gpu_id, status);
        self.trace.push("unmutex".into());
        Ok(())
    }
    fn gpu_e01(&mut self) -> Result<bool, NvStatus> {
        assert!(!self.held);
        Ok(self.e01)
    }
    fn nv038618(&mut self) -> Result<bool, NvStatus> {
        self.step("38618", "38618".into())?;
        Ok(self.p38618)
    }
    fn nv033863(&mut self) -> Result<Option<Nv033863Record>, NvStatus> {
        self.step("33863", "33863".into())?;
        Ok(self.record)
    }
    fn nv026825(&mut self, record: Nv033863Record) -> Result<ExecutedStatus, NvStatus> {
        self.step(
            "26825",
            format!("26825:{:x}:{:x}", record.word_8, record.byte_c),
        )?;
        Ok(ExecutedStatus::completed(self.st26825))
    }
    fn gpu_4de7_and_52f9(&mut self) -> Result<bool, NvStatus> {
        Ok(self.f4de7_52f9)
    }
    fn instance_3b124(&mut self) -> Result<Option<bool>, NvStatus> {
        Ok(self.entry)
    }
    fn nv060518(&mut self) -> Result<ExecutedStatus, NvStatus> {
        self.step("60518", "60518".into())?;
        Ok(ExecutedStatus::completed(self.st60518))
    }
    fn link_encryption(&mut self) -> Result<bool, NvStatus> {
        Ok(self.link)
    }
    fn attach_mask(&mut self) -> Result<u32, NvStatus> {
        Ok(self.mask)
    }
    fn system_encryption(&mut self) -> Result<bool, NvStatus> {
        Ok(self.system)
    }
    fn set_system_encryption(&mut self, enabled: bool) -> Result<(), NvStatus> {
        self.system = enabled;
        Ok(())
    }
    fn diagnostic(&mut self, event: Diagnostic) {
        self.trace.push(match event {
            Diagnostic::Nv033863Missing => "d:9af0000".into(),
            Diagnostic::Nv026825Failed { word_8, .. } => format!("d:9ba1000:{word_8:x}"),
            Diagnostic::Nv060518Failed(_) => "d:9cb0000".into(),
            Diagnostic::EncryptionMismatch => "d:1020000 a:102 d:9d61000:40 s:40:9d6".into(),
        });
    }
}

fn recorded(model: &Model) -> Option<(usize, NvStatus)> {
    let mut attempted = model
        .table
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.init_attempted);
    let first = attempted
        .next()
        .map(|(index, slot)| (index, slot.init_status));
    assert!(attempted.next().is_none());
    first
}

#[test]
fn pre_init_gate_and_saved_status() {
    let mut model = Model::default();
    assert_eq!(pre_init(&mut model), Ok(NvStatus::OK));
    assert_eq!(model.trace, ["lock", "pre", "unlock", "mutex", "unmutex"]);
    assert_eq!(recorded(&model), Some((5, NvStatus::OK)));

    let mut model = Model::default();
    model.sanity.connected_915 = false;
    assert_eq!(pre_init(&mut model), Ok(GPU_IS_LOST));
    assert_eq!(model.trace, ["lock", "unlock", "mutex", "unmutex"]);
    assert_eq!(recorded(&model), Some((5, GPU_IS_LOST)));

    let mut model = Model {
        lock: NvStatus::INVALID_LOCK_STATE,
        ..Model::default()
    };
    assert_eq!(pre_init(&mut model), Ok(NvStatus::INVALID_LOCK_STATE));
    assert_eq!(model.trace, ["lock", "mutex", "unmutex"]);
}

#[test]
fn unavailable_body_releases_the_lock_and_saves_nothing() {
    for (name, run) in [
        (
            "pre",
            pre_init as fn(&mut Model) -> Result<NvStatus, NvStatus>,
        ),
        ("init", init),
        ("load", |model| load(model, 0)),
    ] {
        let mut model = Model {
            unavailable: Some(name),
            ..Model::default()
        };
        assert_eq!(run(&mut model), Err(NvStatus::NOT_SUPPORTED));
        assert!(!model.held);
        assert_eq!(model.trace, ["lock", "unlock"]);
        assert_eq!(recorded(&model), None);
    }
}

#[test]
fn unavailable_load_tail_provider_is_not_a_saved_success() {
    let mut model = Model {
        p38618: true,
        unavailable: Some("33863"),
        ..Model::default()
    };
    assert_eq!(load(&mut model, 0), Err(NvStatus::NOT_SUPPORTED));
    assert_eq!(recorded(&model), None);
}

#[test]
fn encryption_mismatch_returns_without_saving() {
    let mut model = Model {
        mask: 3,
        link: true,
        ..Model::default()
    };
    assert_eq!(load(&mut model, 0), Ok(INVALID_STATE));
    assert_eq!(recorded(&model), None);
    assert!(!model.system);
}

#[test]
fn only_the_first_matching_probed_slot_is_updated() {
    let mut slots = table();
    assert!(set_init_status(&mut slots, 0x105, NvStatus(0x51)));
    assert!(slots[5].init_attempted && !slots[9].init_attempted);
    assert!(!set_init_status(&mut slots, 0xdead, NvStatus::OK));
}

#[test]
#[ignore = "requires the hash-pinned original stage oracle"]
fn compare_original_stage_wrappers() {
    let path = std::env::var_os("NV_RS_GPU_STAGE_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for line in fixture.lines() {
        let mut parts = line.split(';');
        let words = |part: &str| -> Vec<u32> {
            part.split_whitespace()
                .map(|word| u32::from_str_radix(word, 16).unwrap())
                .collect()
        };
        let inputs = words(parts.next().unwrap());
        let outputs = words(parts.next().unwrap());
        let expected_trace = parts.next().unwrap();
        let [op, lock, g908, c915, g917, g918, g91d, body, slot, flags, e01, p38618, rec, w8, c, st26825, f4de7, f52f9, entry, st60518, link, mask, sys] =
            inputs.as_slice()
        else {
            panic!("malformed stage oracle");
        };
        let mut model = Model {
            lock: NvStatus(*lock),
            sanity: Sanity {
                gpu_908: *g908,
                connected_915: *c915 != 0,
                gpu_917: *g917 != 0,
                gpu_918: *g918 as u16,
                gpu_91d: *g91d != 0,
            },
            body: NvStatus(*body),
            gpu_id: if *slot == 0xff { 0xdead } else { 0x100 + slot },
            e01: *e01 != 0,
            p38618: *p38618 != 0,
            record: (*rec != 0).then_some(Nv033863Record {
                word_8: *w8,
                byte_c: *c as u8,
            }),
            st26825: NvStatus(*st26825),
            f4de7_52f9: *f4de7 != 0 && *f52f9 != 0,
            entry: (*entry != 0).then_some(*entry == 2),
            st60518: NvStatus(*st60518),
            link: *link == 2,
            mask: *mask,
            system: *sys != 0,
            ..Model::default()
        };
        let status = match op {
            0 => pre_init(&mut model),
            1 => init(&mut model),
            _ => load(&mut model, *flags),
        }
        .unwrap();
        let (index, saved) =
            recorded(&model).map_or((0xff, 0), |(index, status)| (index as u32, status.0));
        assert_eq!(
            [status.0, index, saved, u32::from(model.system)],
            outputs.as_slice(),
            "{line}"
        );
        assert_eq!(model.trace.join(" "), expected_trace, "{line}");
        assert!(!model.held);
        count += 1;
    }
    assert_eq!(count, 16740);
}
