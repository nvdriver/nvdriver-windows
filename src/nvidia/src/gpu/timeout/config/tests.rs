use super::*;
extern crate std;
use self::std::vec::Vec;
mod vectors {
    include!("vectors.rs");
}
const GPU: GpuId = GpuId(57);
fn database() -> Database {
    Database {
        setup_flags: 0x87,
        timeout_flags: 0x10203040,
        compute_ms: 0x100000001,
        non_compute_ms: 0x200000002,
        compute_gpu_mask: 0xa5a55a5a,
    }
}
fn values(db: &Database) -> [u64; 5] {
    [
        u64::from(db.setup_flags),
        u64::from(db.timeout_flags),
        db.compute_ms,
        db.non_compute_ms,
        u64::from(db.compute_gpu_mask),
    ]
}
struct Os {
    policy: LinuxPolicy,
    vgx: bool,
    calls: usize,
    fail: Option<usize>,
}
impl Hypervisor for Os {
    fn is_vgx(&mut self) -> Result<bool, NvStatus> {
        Ok(self.vgx)
    }
}
impl OsParams for Os {
    fn params(&mut self, gpu: GpuId) -> Result<Params, NvStatus> {
        assert_eq!(gpu, GPU);
        self.calls += 1;
        if self.fail == Some(self.calls) {
            return Err(NvStatus(0x56));
        }
        linux_params(self.policy, self)
    }
}
struct Init {
    os: Os,
    db: Database,
    instance: u32,
    resets: u32,
    reset_status: NvStatus,
    reset_unavailable: bool,
    calls: Vec<&'static str>,
}
impl OsParams for Init {
    fn params(&mut self, gpu: GpuId) -> Result<Params, NvStatus> {
        self.calls.push("params");
        self.os.params(gpu)
    }
}
impl Initialize for Init {
    fn configure_thread(
        &mut self,
        gpu: GpuId,
        us: u32,
        flags: u32,
        scale: u32,
    ) -> Result<ExecutedStatus, NvStatus> {
        self.calls.push("configure");
        let policy = ThreadPolicy {
            instance: self.instance,
            compute_refs: self.os.policy.compute_refs,
            scale,
        };
        configure_thread(&mut self.db, &mut self.os, gpu, policy, us, flags)
    }
    fn reset_current(&mut self, gpu: GpuId) -> Result<ExecutedStatus, NvStatus> {
        assert_eq!(gpu, GPU);
        self.calls.push("reset");
        self.resets += 1;
        if self.reset_unavailable {
            return Err(NvStatus(0x56));
        }
        Ok(ExecutedStatus::completed(self.reset_status))
    }
}
fn os(v: u32) -> Os {
    Os {
        policy: LinuxPolicy {
            compute_refs: [0, 1, -1, i32::MIN, i32::MAX][v as usize % 5],
            gsp_client: v & 1 != 0,
            extended_gsp_init_timeout: v & 2 != 0,
            gsp_initialized: v & 4 != 0,
            emulation: v & 8 != 0,
            simulation: v & 16 != 0,
        },
        vgx: v & 64 != 0,
        calls: 0,
        fail: None,
    }
}
fn defaults(v: u32) -> Defaults {
    Defaults {
        overridden: v & 256 != 0,
        scaled: v & 8 != 0,
        default_us: 0xfedcba98,
        reset_us: 0x12345678,
        flags: 0x10,
        scale: 99,
        gpu: None,
    }
}
fn init(v: u32) -> Init {
    Init {
        os: os(v),
        db: database(),
        instance: [0, 1, 31, 32, 63, u32::MAX][v as usize % 6],
        resets: 0,
        reset_status: if v & 1 != 0 {
            NvStatus(0x65)
        } else {
            NvStatus(0xffff)
        },
        reset_unavailable: false,
        calls: Vec::new(),
    }
}
#[test]
fn whole_original_linux_defaults_setup_thread_config_and_initialization() {
    for row in vectors::CASES {
        let v = row[0] as u32;
        let mut io = init(v);
        let params = linux_params(io.os.policy, &mut io.os).unwrap();
        assert_eq!(
            [
                u64::from(params.timeout_us),
                u64::from(params.scale),
                u64::from(params.flags)
            ],
            row[1..4],
            "params {v}"
        );
        let mut db = database();
        setup(&mut db, v * 0x10001);
        assert_eq!(values(&db), row[4..9], "setup {v}");
        let mut db = database();
        let policy = ThreadPolicy {
            instance: io.instance,
            compute_refs: io.os.policy.compute_refs,
            scale: [0, 1, 60, u32::MAX][v as usize % 4],
        };
        assert_eq!(
            configure_thread(
                &mut db,
                &mut io.os,
                GPU,
                policy,
                [0, 999, 1000, u32::MAX][v as usize % 4],
                v.wrapping_mul(0x1234567)
            )
            .unwrap()
            .status(),
            NvStatus::OK
        );
        assert_eq!(values(&db), row[9..14], "direct {v}");
        let mut data = defaults(v);
        data.initialize(&mut io, GPU, v & (1 | 128 | 32) != 0)
            .unwrap();
        let observed = [
            data.overridden as u64,
            data.scaled as u64,
            u64::from(data.default_us),
            u64::from(data.reset_us),
            u64::from(data.flags),
            u64::from(data.scale),
            (data.gpu == Some(GPU)) as u64,
        ];
        assert_eq!(observed, row[14..21], "defaults {v}");
        assert_eq!(values(&io.db), row[21..26], "init db {v}");
        assert_eq!(u64::from(io.resets), row[26]);
        assert_eq!(io.calls, ["params", "configure", "reset"]);
        assert_eq!(io.os.calls, 3);
        let snapshot = data.timeout_data();
        assert_eq!(
            (snapshot.default_us, snapshot.default_flags, snapshot.gpu),
            (data.default_us, data.flags, Some(GPU))
        );
    }
}
#[test]
fn unavailable_services_preserve_partial_owned_state() {
    let mut io = init(0);
    io.os.fail = Some(1);
    let mut data = defaults(0);
    assert_eq!(data.initialize(&mut io, GPU, false), Err(NvStatus(0x56)));
    let mut expected = defaults(0);
    expected.gpu = Some(GPU);
    assert_eq!(data, expected);
    assert_eq!(io.db, database());
    assert_eq!(io.resets, 0);
    let mut io = init(0);
    io.os.fail = Some(2);
    let mut data = defaults(0);
    assert_eq!(data.initialize(&mut io, GPU, false), Err(NvStatus(0x56)));
    assert_eq!(data.default_us, 4_000_000);
    assert_eq!(data.scale, 1);
    assert_eq!(io.db.non_compute_ms, 4000);
    assert_eq!(io.db.compute_gpu_mask, database().compute_gpu_mask & !1);
    assert_eq!(io.db.compute_ms, database().compute_ms);
    assert_eq!(io.db.timeout_flags, database().timeout_flags);
    assert_eq!(io.resets, 0);
    let mut io = init(0);
    io.reset_unavailable = true;
    let mut data = defaults(0);
    assert_eq!(data.initialize(&mut io, GPU, false), Err(NvStatus(0x56)));
    assert_eq!(
        (io.db.compute_ms, io.db.non_compute_ms, io.db.timeout_flags),
        (4000, 4000, 8)
    );
    assert_eq!(io.calls, ["params", "configure", "reset"]);
}
#[test]
fn absent_hypervisor_is_unavailable_and_never_assumed_native() {
    struct Missing;
    impl Hypervisor for Missing {
        fn is_vgx(&mut self) -> Result<bool, NvStatus> {
            Err(NvStatus(0))
        }
    }
    assert_eq!(linux_params(os(0).policy, &mut Missing), Err(NvStatus(0)));
}

#[test]
fn same_owned_defaults_follow_compute_transition_and_scale_only_once() {
    let mut io = init(0);
    let mut data = defaults(0);
    data.initialize(&mut io, GPU, false).unwrap();
    assert_eq!(data.default_us, 4_000_000);
    assert_eq!(io.db.non_compute_ms, 4000);
    io.os.policy.compute_refs = 1;
    data.initialize(&mut io, GPU, false).unwrap();
    assert_eq!(data.default_us, 30_000_000);
    assert_eq!((io.db.non_compute_ms, io.db.compute_ms), (4000, 30_000));
    assert_eq!(io.db.compute_gpu_mask & 1, 1);
    io.os.policy.compute_refs = 0;
    data.initialize(&mut io, GPU, false).unwrap();
    assert_eq!(data.default_us, 4_000_000);
    assert_eq!((io.db.non_compute_ms, io.db.compute_ms), (4000, 4000));
    assert_eq!(io.db.compute_gpu_mask & 1, 0);
    io.os.policy.emulation = true;
    for _ in 0..2 {
        data.initialize(&mut io, GPU, false).unwrap();
        assert_eq!(
            (data.default_us, data.reset_us, data.scale),
            (240_000_000, 4_000_000, 60)
        );
    }
    data.overridden = true;
    io.os.policy.emulation = false;
    data.initialize(&mut io, GPU, false).unwrap();
    assert_eq!(
        (data.default_us, data.reset_us, data.scale),
        (240_000_000, 4_000_000, 1)
    );
    assert_eq!(io.resets, 6);
}
