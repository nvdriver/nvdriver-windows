extern crate std;
use self::std::vec::Vec;
use super::*;
const GPU: GpuId = GpuId(57);
struct Case {
    variant: u32,
    reads: [[u32; 2]; 4],
    expected: [u64; 9],
    events: &'static [[u64; 4]],
}
mod vectors {
    use super::Case;
    include!("vectors.rs");
}
fn initial(v: u32) -> Defaults {
    Defaults {
        overridden: v & 1 != 0,
        scaled: v & 2 != 0,
        default_us: 0x1234,
        reset_us: 0x5678,
        flags: 0x20,
        scale: 99,
        gpu: Some(GPU),
    }
}
fn database() -> Database {
    Database {
        setup_flags: 0x87,
        timeout_flags: 8,
        compute_ms: 4000,
        non_compute_ms: 4000,
        compute_gpu_mask: 5,
    }
}
struct Model {
    reads: [[u32; 2]; 4],
    events: Vec<[u64; 4]>,
    mutate: bool,
    steps: usize,
    fail: Option<usize>,
    shadow: Defaults,
    internal: u32,
}
impl Model {
    fn new(case: &Case) -> Self {
        Self {
            reads: case.reads,
            events: Vec::new(),
            mutate: case.variant & 1 != 0,
            steps: 0,
            fail: None,
            shadow: initial(case.variant),
            internal: 0xabcd,
        }
    }
    fn boundary(&mut self) -> Result<(), NvStatus> {
        self.steps += 1;
        if self.fail == Some(self.steps) {
            return Err(NvStatus(0));
        }
        Ok(())
    }
}
impl Read for Model {
    fn read(&mut self, gpu: GpuId, key: Key) -> Result<RegistryRead, NvStatus> {
        self.boundary()?;
        assert_eq!(gpu, GPU);
        let index = match key {
            Key::OverrideInternalTimeoutsMs => 0,
            Key::DefaultTimeout => 1,
            Key::DefaultTimeoutFlags => 2,
            Key::ThreadStateSetupFlags => 3,
        };
        let [status, value] = self.reads[index];
        self.events
            .push([0, index as u64, u64::from(status), u64::from(value)]);
        Ok(RegistryRead {
            status: NvStatus(status),
            value,
        })
    }
}
impl Io for Model {
    fn checkpoint(&mut self, data: &Defaults, internal_value: u32) -> Result<(), NvStatus> {
        self.boundary()?;
        self.shadow = *data;
        self.internal = internal_value;
        Ok(())
    }
    fn diagnostic(&mut self, data: &mut Defaults, event: Diagnostic) -> Result<(), NvStatus> {
        self.boundary()?;
        // Every diagnostic sees the actual preceding canonical CPU stores.
        assert_eq!(*data, self.shadow);
        let (code, value) = match event {
            Diagnostic::DefaultTimeoutUs(v) => (0, v),
            Diagnostic::InvalidDefaultFlags(v) => (1, v),
            Diagnostic::InvalidDefaultFlagsContext => (2, 0),
            Diagnostic::AssertInvalidDefaultFlags => (3, 0),
            Diagnostic::DefaultFlags(v) => (4, v),
        };
        self.events.push([1, code, u64::from(value), 0]);
        if event == Diagnostic::AssertInvalidDefaultFlags && self.mutate {
            data.flags = 0x77;
        }
        Ok(())
    }
}
impl SetupIo for Model {
    fn setup_diagnostic(&mut self, old: u32, new: u32) -> Result<(), NvStatus> {
        self.boundary()?;
        self.events.push([2, u64::from(old), u64::from(new), 0]);
        Ok(())
    }
}
#[test]
fn whole_original_override_setup_state_and_ordered_service_traces() {
    assert_eq!(vectors::CASES.len(), 1620);
    for case in vectors::CASES {
        let mut io = Model::new(case);
        let mut data = initial(case.variant);
        let mut internal = 0xabcd;
        let mut db = database();
        apply(&mut io, GPU, &mut data, &mut internal).unwrap();
        assert_eq!(io.shadow, data);
        assert_eq!(io.internal, internal);
        apply_setup(&mut io, GPU, &mut db).unwrap();
        let observed = [
            data.overridden as u64,
            data.scaled as u64,
            u64::from(data.default_us),
            u64::from(data.reset_us),
            u64::from(data.flags),
            u64::from(data.scale),
            (data.gpu == Some(GPU)) as u64,
            u64::from(internal),
            u64::from(db.setup_flags),
        ];
        assert_eq!(observed, case.expected, "state {}", case.variant);
        assert_eq!(io.events, case.events, "events {}", case.variant);
        db.setup_flags = database().setup_flags;
        assert_eq!(db, database());
    }
}
#[test]
fn every_unavailable_read_store_and_diagnostic_stops_without_success() {
    let case = Case {
        variant: 1,
        reads: [[0, 0x80000001], [0, 7], [0, 16], [0, 3]],
        expected: [0; 9],
        events: &[],
    };
    let mut complete = Model::new(&case);
    let mut data = initial(1);
    let mut internal = 0xabcd;
    apply(&mut complete, GPU, &mut data, &mut internal).unwrap();
    for at in 1..=complete.steps {
        let mut io = Model::new(&case);
        io.fail = Some(at);
        let mut data = initial(1);
        let mut internal = 0xabcd;
        assert_eq!(
            apply(&mut io, GPU, &mut data, &mut internal),
            Err(NvStatus(0))
        );
        assert_eq!(io.steps, at);
        if at == 1 {
            assert_eq!(data, initial(1));
            assert_eq!(internal, 0xabcd);
        }
        if at == 2 {
            assert_eq!(data, initial(1));
            assert_eq!(internal, 0x80000001);
        }
    }
    for at in [1, 2] {
        let mut io = Model::new(&case);
        io.fail = Some(at);
        let mut db = database();
        assert_eq!(apply_setup(&mut io, GPU, &mut db), Err(NvStatus(0)));
        assert_eq!(db, database());
        assert_eq!(io.steps, at);
    }
}
