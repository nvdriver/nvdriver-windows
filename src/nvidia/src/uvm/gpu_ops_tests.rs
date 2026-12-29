//! Replays the record of the original's `rm_gpu_ops_*` paths
//! (tools/check_uvm_gpu_ops_binary.py, `target/uvm/original-gpu-ops.txt`) against
//! `uvm::gpu_ops`: every RM API request in order with its parameter bytes, the returned
//! status and every byte of the output block. Nothing is masked.
//!
//! Not compared: the assertion records of the original (`asserts` lines; the Rust code has
//! no diagnostics channel) and the `deep` session lines, which exercise the original
//! resource server below the RM API and belong to the `rmapi` module's oracle.
use super::gpu_ops::*;
use super::status;
use nv_win_abi::NvStatus;
extern crate std;
use std::{string::String, vec, vec::Vec};

fn hex(text: &str) -> u64 {
    u64::from_str_radix(text, 16).unwrap()
}

fn bytes(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|index| hex(&text[2 * index..2 * index + 2]) as u8)
        .collect()
}

/// `len:off=hex,off=hex` with the zero bytes left out.
fn sparse(text: &str) -> Vec<u8> {
    let (length, runs) = text.split_once(':').unwrap();
    let mut block = vec![0u8; hex(length) as usize];
    for run in runs.split(',').filter(|run| !run.is_empty()) {
        let (offset, data) = run.split_once('=').unwrap();
        let data = bytes(data);
        let offset = hex(offset) as usize;
        block[offset..offset + data.len()].copy_from_slice(&data);
    }
    block
}

/// The recorded RM API of one case.
struct Recorded<'a> {
    calls: Vec<&'a str>,
    next: usize,
}

impl<'a> Recorded<'a> {
    fn take(&mut self, kind: &str) -> (Vec<&'a str>, Vec<&'a str>) {
        let line = self
            .calls
            .get(self.next)
            .unwrap_or_else(|| panic!("unrecorded {kind} call"));
        self.next += 1;
        let (request, reply) = line.split_once(" -> ").unwrap();
        let request: Vec<&str> = request.split(' ').collect();
        assert_eq!(request[1], kind, "call {} of the case: {line}", self.next);
        (request[2..].to_vec(), reply.split(' ').collect())
    }
}

impl RmApi for Recorded<'_> {
    fn alloc(
        &mut self,
        client: u32,
        parent: u32,
        object: &mut u32,
        class: u32,
        params: AllocParams<'_>,
    ) -> Result<NvStatus, Unavailable> {
        let (request, reply) = self.take("alloc");
        assert_eq!(
            [
                hex(request[0]),
                hex(request[1]),
                hex(request[2]),
                hex(request[3])
            ],
            [client, parent, *object, class].map(u64::from),
            "alloc {request:?}"
        );
        let handle_in = *object;
        *object = hex(reply[1]) as u32;
        match params {
            AllocParams::None => assert_eq!((request[4], reply[2]), ("-", "-")),
            AllocParams::Handle => {
                assert_eq!(sparse(request[4]), handle_in.to_le_bytes());
                assert_eq!(sparse(reply[2]), object.to_le_bytes());
            }
            AllocParams::Bytes(block) => {
                assert_eq!(
                    sparse(request[4]),
                    block,
                    "alloc parameters of class {class:#x}"
                );
                block.copy_from_slice(&sparse(reply[2]));
            }
        }
        Ok(NvStatus(hex(reply[0]) as u32))
    }

    fn control(
        &mut self,
        client: u32,
        object: u32,
        command: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, Unavailable> {
        let (request, reply) = self.take("control");
        assert_eq!(
            [hex(request[0]), hex(request[1]), hex(request[2])],
            [client, object, command].map(u64::from),
            "control {request:?}"
        );
        assert_eq!(
            sparse(request[3]),
            params,
            "parameters of control {command:#x}"
        );
        params.copy_from_slice(&sparse(reply[1]));
        Ok(NvStatus(hex(reply[0]) as u32))
    }

    fn class_list(
        &mut self,
        client: u32,
        device: u32,
        count: &mut u32,
        classes: Option<&mut [u32]>,
    ) -> Result<NvStatus, Unavailable> {
        let (request, reply) = self.take("classlist");
        assert_eq!(
            [
                hex(request[0]),
                hex(request[1]),
                hex(request[2]),
                hex(request[3])
            ],
            [client, device, *count, u32::from(classes.is_some())].map(u64::from),
            "class list {request:?}"
        );
        *count = hex(reply[1]) as u32;
        if let (Some(buffer), true) = (classes, reply[2] != "-") {
            for (slot, class) in buffer.iter_mut().zip(reply[2].split(',')) {
                *slot = hex(class) as u32;
            }
        }
        Ok(NvStatus(hex(reply[0]) as u32))
    }

    fn free(&mut self, client: u32, object: u32) -> Result<NvStatus, Unavailable> {
        let (request, reply) = self.take("free");
        assert_eq!(
            [hex(request[0]), hex(request[1])],
            [client, object].map(u64::from)
        );
        Ok(NvStatus(hex(reply[0]) as u32))
    }

    fn share(
        &mut self,
        client: u32,
        object: u32,
        policy: &[u8; 12],
    ) -> Result<NvStatus, Unavailable> {
        let (request, reply) = self.take("share");
        assert_eq!(
            [hex(request[0]), hex(request[1])],
            [client, object].map(u64::from)
        );
        assert_eq!(bytes(request[2]), policy);
        Ok(NvStatus(hex(reply[0]) as u32))
    }
}

struct OneGpu(Option<GpuView>);
impl GpuLookup for OneGpu {
    fn gpu_from_uuid(&mut self, _: &[u8; 16]) -> Result<Option<GpuView>, Unavailable> {
        Ok(self.0)
    }
}

fn pair(text: &str) -> Option<Vec<u64>> {
    (text != "-").then(|| text.split(',').map(hex).collect())
}

/// The `gpu` line: found, accessible, ATS property, MIG property, MIG manager present,
/// GR manager initialized, GR info, GPC mask, KernelGraphics static info (flag, value),
/// memory system window, EGM base, KernelNvlink bases.
fn gpu_view(line: &str) -> Option<GpuView> {
    let field: Vec<&str> = line.split(' ').collect();
    assert_eq!(field[0], "gpu");
    if field[1] == "0" {
        return None;
    }
    Some(GpuView {
        accessible: field[2] == "1",
        ats_supported: field[3] == "1",
        // The instancing state is never enabled in the record.
        mig_in_use: false,
        gr_initialized: field[6] == "1",
        gr_info: pair(field[7]).map(|pair| GrInfo {
            tpc_per_gpc: pair[0] as u32,
            gpcs: pair[1] as u32,
        }),
        gpc_mask: hex(field[8]) as u32,
        shader_pipe_sub_count: pair(field[9])
            .filter(|pair| pair[0] != 0)
            .map(|p| p[1] as u32),
        memory_system: pair(field[10]).map(|pair| (pair[0], pair[1])),
        local_egm_base: hex(field[11]),
        nvlink: pair(field[12]).map(|pair| NvlinkBases {
            fabric: pair[0],
            fabric_egm: pair[1],
            direct_connect: pair[2],
        }),
    })
}

#[derive(Default)]
struct Counts {
    thunks: usize,
    classes: usize,
    sessions: usize,
    gpu_info: usize,
    calls: usize,
}

fn session_case(lines: &[&str], counts: &mut Counts) {
    let split = lines
        .iter()
        .position(|line| line.starts_with("ret "))
        .unwrap();
    let mut api = Recorded {
        calls: lines[..split].to_vec(),
        next: 0,
    };
    let expected: Vec<&str> = lines[split].split(' ').collect();
    if lines.len() == 1 {
        // session-destroy-null
        assert_eq!(destroy_session(&mut api, None), Ok(status::OK));
        return;
    }
    let created = create_session(&mut api).unwrap();
    assert_eq!(api.next, api.calls.len());
    counts.calls += api.next;
    match created {
        Ok(session) => {
            assert_eq!(
                expected[1..],
                ["0", &std::format!("{:x}", session.handle), "0", "0"]
            );
            assert_eq!(lines[split + 1], "destroy");
            let rest = &lines[split + 2..];
            let mut api = Recorded {
                calls: rest[..rest.len() - 1].to_vec(),
                next: 0,
            };
            assert_eq!(destroy_session(&mut api, Some(session)), Ok(status::OK));
            assert_eq!(api.next, api.calls.len());
            assert_eq!(rest[rest.len() - 1], "ret 0");
            counts.calls += api.next;
        }
        Err(result) => {
            assert_eq!(
                expected[1..],
                [&std::format!("{:x}", result.0), "-", "-", "-"]
            );
            assert_eq!(lines.len(), split + 1);
        }
    }
}

fn gpu_info_case(name: &str, lines: &[&str], scratch: &mut Scratch, counts: &mut Counts) {
    let mut gpus = OneGpu(gpu_view(lines[0]));
    let args: Vec<&str> = lines[1].split(' ').collect();
    assert_eq!(args[0], "args");
    let uuid: [u8; 16] = bytes(args[1]).try_into().unwrap();
    let end = lines.len() - 2;
    let mut api = Recorded {
        calls: lines[2..end].to_vec(),
        next: 0,
    };
    let mut info = GpuInfo([0xa5; GPU_INFO_SIZE]);
    let result = get_gpu_info(
        &mut api,
        &mut gpus,
        &uuid,
        (hex(args[2]) as u32, hex(args[3]) as u32),
        &mut info,
        scratch,
    )
    .unwrap();
    let expected: Vec<&str> = lines[end].split(' ').collect();
    assert_eq!(expected[0], "ret");
    assert_eq!(u64::from(result.0), hex(expected[1]), "status of {name}");
    assert_eq!(api.next, api.calls.len(), "RM API calls of {name}");
    assert_eq!(info.0.to_vec(), bytes(expected[2]), "UvmGpuInfo of {name}");
    assert!(lines[end + 1].starts_with("asserts "));
    counts.calls += api.next;
}

#[test]
#[ignore = "needs NV_RS_UVM_GPU_OPS_ORACLE (target/uvm/original-gpu-ops.txt)"]
fn original_gpu_ops_record_is_reproduced() {
    let path = std::env::var("NV_RS_UVM_GPU_OPS_ORACLE").unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    let mut counts = Counts::default();
    let mut scratch = std::boxed::Box::new(Scratch::ZEROED);
    let mut tested = Vec::new();
    let mut classified: Vec<(u32, ClassKind)> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        index += 1;
        let field: Vec<&str> = line.split(' ').collect();
        match field[0] {
            "thunk" => {
                let name = field[1].strip_prefix("rm_gpu_ops_").unwrap();
                let entry = ENTRY_POINTS.iter().find(|entry| entry.0 == name).unwrap();
                assert_eq!(entry.1, field[2], "inner function of {name}");
                counts.thunks += 1;
            }
            "class" => {
                let kind = match field[2] {
                    "h" => ClassKind::Host,
                    "c" => ClassKind::CopyEngine,
                    "m" => ClassKind::Compute,
                    "f" => ClassKind::FaultBuffer,
                    "a" => ClassKind::AccessCounterBuffer,
                    "s" => ClassKind::Sec2,
                    other => panic!("class kind {other}"),
                };
                classified.push((hex(field[1]) as u32, kind));
            }
            "classes-tested" => tested = field[1..].iter().map(|id| hex(id) as u32).collect(),
            "case" => {
                let end = lines[index..]
                    .iter()
                    .position(|line| line.starts_with("case ") || line.starts_with("class"))
                    .map_or(lines.len(), |offset| index + offset);
                let body = &lines[index..end];
                index = end;
                if field[1] == "session-deep" {
                    assert!(body.iter().all(|line| line.starts_with("deep ")));
                } else if field[1].starts_with("session-") {
                    session_case(body, &mut counts);
                    counts.sessions += 1;
                } else if field[1].starts_with("gpu-info-") {
                    gpu_info_case(field[1], body, &mut scratch, &mut counts);
                    counts.gpu_info += 1;
                } else {
                    panic!("unknown case {}", field[1]);
                }
            }
            other => panic!("unknown record {other}"),
        }
    }
    for &class in &tested {
        let expected = classified
            .iter()
            .find(|entry| entry.0 == class)
            .map(|entry| entry.1);
        assert_eq!(class_kind(class), expected, "class {class:#x}");
        counts.classes += 1;
    }
    assert_eq!(counts.thunks, ENTRY_POINTS.len());
    assert!(counts.classes >= 279 && counts.sessions == 6 && counts.gpu_info >= 400);
    std::println!(
        "{} thunks, {} classes, {} session cases, {} GPU information cases, {} RM API calls",
        counts.thunks,
        counts.classes,
        counts.sessions,
        counts.gpu_info,
        counts.calls
    );
}

#[test]
fn entry_point_table_is_sorted_and_refusals_name_a_producer() {
    let mut implemented = Vec::new();
    for window in ENTRY_POINTS.windows(2) {
        assert!(window[0].0 < window[1].0);
    }
    for (name, inner, needs) in ENTRY_POINTS {
        assert!(inner.starts_with("_nv") && inner.ends_with("rm"));
        match refuse(name) {
            None => {
                assert_eq!(needs, Needs::Implemented);
                implemented.push(name);
            }
            Some(Unavailable(text)) => assert!(text.contains("needs") || text.contains("V100")),
        }
    }
    assert_eq!(
        implemented,
        [
            "address_space_create",
            "address_space_destroy",
            "create_session",
            "destroy_session",
            "device_create",
            "device_destroy",
            "dup_address_space",
            "dup_memory",
            "free_duped_handle",
            "get_channel_resource_ptes",
            "get_external_alloc_ptes",
            "get_gpu_info",
            "release_channel",
            "set_page_directory",
            "unset_page_directory",
        ]
    );
    assert_eq!(refuse("no_such_entry"), None);
}

#[test]
fn link_helpers_follow_the_original_tables() {
    // NV2080_CTRL_NVLINK_STATUS_NVLINK_VERSION_*: 1.0, 2.0, 2.2, 3.0, 3.1, 4.0, 5.0.
    let links: String = [0xff, 1, 2, 4, 5, 6, 7, 8, 3, 0]
        .iter()
        .map(|&version| std::format!("{:x} ", nvlink_version_to_link(version)))
        .collect();
    assert_eq!(links, "0 2 3 3 4 4 5 6 ffffffff ffffffff ");
    // PCIe 3.0 x16, the capability a V100 reports: 8000 * 16 * 128 / 130 / 8.
    assert_eq!(pcie_link_rate_mbps(16, 3), Ok(15753));
    assert_eq!(pcie_link_rate_mbps(16, 0), Err(status::INVALID_STATE));
    assert_eq!(pcie_link_rate_mbps(16, 7), Err(status::INVALID_STATE));
    assert_eq!(class_kind(0xc36f), Some(ClassKind::Host));
    assert_eq!(class_kind(0xc3b5), Some(ClassKind::CopyEngine));
    assert_eq!(class_kind(0xc3c0), Some(ClassKind::Compute));
    assert_eq!(class_kind(0xc361), None);
}

#[test]
fn create_session_and_get_gpu_info_unwind_handles_on_unavailable() {
    struct FailAtApi {
        fail_share: bool,
        fail_control_cmd: Option<u32>,
        fail_alloc_class: Option<u32>,
        next_client: u32,
        live: Vec<(u32, u32)>,
    }

    impl RmApi for FailAtApi {
        fn alloc(
            &mut self,
            client: u32,
            _parent: u32,
            object: &mut u32,
            class: u32,
            _params: AllocParams<'_>,
        ) -> Result<NvStatus, Unavailable> {
            if self.fail_alloc_class == Some(class) {
                return Err(Unavailable("alloc unavailable"));
            }
            if class == 0 {
                self.next_client += 1;
                *object = self.next_client;
                self.live.push((*object, *object));
            } else {
                if *object == 0 {
                    *object = 0x9000 + class;
                }
                self.live.push((client, *object));
            }
            Ok(status::OK)
        }

        fn share(
            &mut self,
            _client: u32,
            _object: u32,
            _policy: &[u8; 12],
        ) -> Result<NvStatus, Unavailable> {
            if self.fail_share {
                return Err(Unavailable("share unavailable"));
            }
            Ok(status::OK)
        }

        fn control(
            &mut self,
            _client: u32,
            _object: u32,
            command: u32,
            _params: &mut [u8],
        ) -> Result<NvStatus, Unavailable> {
            if self.fail_control_cmd == Some(command) {
                return Err(Unavailable("control unavailable"));
            }
            Ok(status::OK)
        }

        fn class_list(
            &mut self,
            _client: u32,
            _device: u32,
            _count: &mut u32,
            _classes: Option<&mut [u32]>,
        ) -> Result<NvStatus, Unavailable> {
            Ok(status::OK)
        }

        fn free(&mut self, client: u32, object: u32) -> Result<NvStatus, Unavailable> {
            let pos = self
                .live
                .iter()
                .position(|&entry| entry == (client, object))
                .expect("freed handle must be live");
            self.live.remove(pos);
            Ok(status::OK)
        }
    }

    struct SingleGpu;
    impl GpuLookup for SingleGpu {
        fn gpu_from_uuid(&mut self, _uuid: &[u8; 16]) -> Result<Option<GpuView>, Unavailable> {
            Ok(Some(GpuView {
                accessible: true,
                gr_initialized: false,
                gr_info: None,
                gpc_mask: 0,
                shader_pipe_sub_count: None,
                mig_in_use: false,
                memory_system: None,
                ats_supported: false,
                local_egm_base: 0,
                nvlink: None,
            }))
        }
    }

    // 1) create_session frees allocated client when share() returns Unavailable.
    let mut api = FailAtApi {
        fail_share: true,
        fail_control_cmd: None,
        fail_alloc_class: None,
        next_client: 0xc1d0_0000,
        live: Vec::new(),
    };
    assert!(create_session(&mut api).is_err());
    assert!(api.live.is_empty());

    // 2) get_gpu_info unwinds client when 0x274 control returns Unavailable.
    let mut out = GpuInfo([0; GPU_INFO_SIZE]);
    let mut scratch = std::boxed::Box::new(Scratch::ZEROED);
    let uuid = [0x42u8; 16];
    api.fail_share = false;
    api.fail_control_cmd = Some(0x274);
    assert!(get_gpu_info(
        &mut api,
        &mut SingleGpu,
        &uuid,
        (0, 0),
        &mut out,
        &mut scratch
    )
    .is_err());
    assert!(api.live.is_empty());

    // 3) get_gpu_info unwinds client when device alloc (0x80) returns Unavailable.
    api.fail_control_cmd = None;
    api.fail_alloc_class = Some(0x80);
    assert!(get_gpu_info(
        &mut api,
        &mut SingleGpu,
        &uuid,
        (0, 0),
        &mut out,
        &mut scratch
    )
    .is_err());
    assert!(api.live.is_empty());

    // 4) get_gpu_info unwinds device + client when subdevice alloc (0x2080) returns Unavailable.
    api.fail_alloc_class = Some(0x2080);
    assert!(get_gpu_info(
        &mut api,
        &mut SingleGpu,
        &uuid,
        (0, 0),
        &mut out,
        &mut scratch
    )
    .is_err());
    assert!(api.live.is_empty());
}
