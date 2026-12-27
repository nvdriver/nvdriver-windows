extern crate std;
use super::*;
use std::{vec, vec::Vec};
struct Backend {
    calls: Vec<Call>,
    fail: Option<Call>,
    error: Option<(Call, NvStatus)>,
    admission: Admission,
    enforce: bool,
    logs: Vec<Diagnostic>,
    update_board: bool,
    missing_query: u8,
    illumination_calls: usize,
    rom: [u8; 128],
    rom_reads: usize,
    rom_read_at: Option<usize>,
}
impl Backend {
    fn new() -> Self {
        let mut rom = [0; 128];
        rom[0x18..0x1a].copy_from_slice(&0x20u16.to_le_bytes());
        rom[0x26..0x28].copy_from_slice(&0x1f8u16.to_le_bytes());
        Self {
            calls: Vec::new(),
            fail: None,
            error: None,
            admission: Admission {
                status: NvStatus::OK,
                blocked: false,
            },
            enforce: false,
            logs: Vec::new(),
            update_board: false,
            missing_query: 0,
            illumination_calls: 0,
            rom,
            rom_reads: 0,
            rom_read_at: None,
        }
    }
}
impl illumination::Io for Backend {
    fn illumination_topology(&mut self, _: u32) -> Result<illumination::Topology, NvStatus> {
        self.illumination_calls += 1;
        if self.missing_query == 4 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(illumination::Topology {
            display: None,
            gpio: illumination::GpioRoute {
                controller_count_330: 1,
                function_controller_360: u32::MAX,
                extended_399c: false,
                function_mask_25e0: 0,
                gpio_count_25dc: 0,
                tag_75c: 0xff,
                line_controller_35d0: u32::MAX,
                route_byte_763: 0,
                binding: illumination::GpioBinding::Gv100Nv029937,
            },
        })
    }
    fn illumination_groups(&mut self) -> Result<&[illumination::Group], NvStatus> {
        if self.missing_query == 5 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(&[])
    }
    fn illumination_device_mask(&mut self, _: u32) -> Result<u32, NvStatus> {
        if self.missing_query == 6 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(1)
    }
    fn illumination_read32(&mut self, _: u64, _: u32) -> Result<u32, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn illumination_write(&mut self, _: u64, _: u32, _: u32) -> Result<ExecutedStatus, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn illumination_diagnostic(&mut self, _: illumination::Diagnostic) {}
}
impl Io for Backend {
    fn pcirom_images(&mut self, vbios: VbiosId) -> Result<pcirom::Images<'_>, NvStatus> {
        assert_eq!(vbios, VbiosId(7));
        if self.missing_query == 7 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        self.rom_reads += 1;
        self.rom_read_at = Some(self.calls.len());
        Ok(pcirom::Images {
            primary: Some(&self.rom),
            fallback: None,
            read_disabled_50: false,
        })
    }
    fn call(&mut self, c: Call, s: &mut State) -> Result<ExecutedStatus, NvStatus> {
        self.calls.push(c);
        if self.fail == Some(c) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if self.update_board && c == Call::Nv050526 {
            s.board_id_cee = 0xffff;
        }
        Ok(ExecutedStatus::completed(
            self.error
                .filter(|(op, _)| *op == c)
                .map_or(NvStatus::OK, |(_, s)| s),
        ))
    }
    fn admission(&mut self, _: &mut State) -> Result<Admission, NvStatus> {
        if self.missing_query == 1 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(Admission {
            status: self.admission.status,
            blocked: self.admission.blocked,
        })
    }
    fn vbios_250(&mut self, _: VbiosId, _: &mut State) -> Result<bool, NvStatus> {
        if self.missing_query == 3 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(self.enforce)
    }
    fn diagnostic(&mut self, d: Diagnostic) {
        self.logs.push(d)
    }
}
fn state() -> State {
    State {
        illumination: illumination::State {
            mode_6aac: 2,
            function_6ab4: 0,
            brightness_6ab8: 100,
            sli_function_6ab0: 0,
            sli_brightness_6abc: 100,
        },
        gpu_6b40: 0,
        timing_binding: PreInitTimingBinding::Nv030841,
        illumination_identity: illumination::GpuIdentity {
            physical_instance_c9c: 0,
            device_instance_cac: 0,
            within_device_cb0: 0,
        },
        runtime: RuntimeVariant::PfMonolithic,
        gpu_6d2a: false,
        word_6d3e: 0,
        flag_6d40: false,
        architecture_d00: 0x140,
        implementation_d04: 0,
        gpu_984: false,
        gpu_985: false,
        cpu: None,
        vbios: Some(Vbios {
            id: VbiosId(7),
            platform_58c: 0,
            flag_2cf: false,
            word_2d0: 0,
            flag_2d2: false,
        }),
        gpu_914: true,
        attached_915: true,
        reset_918: 0,
        gpu_69e4: 0,
        gpu_6df0: 0,
        gpu_6e00: 123,
        gpu_6e10: 456,
        board_id_cee: 0x1f8,
        board_policy_9ad: false,
        engine_2068_present: true,
        engine_2068_child_present: true,
        engine_2068_child_324_bit0: true,
        first_error_category_6990: 0,
        first_error_status_6994: NvStatus::OK,
    }
}
#[test]
fn selected_pf_preinit_order_and_cpu_signature_policy() {
    let mut io = Backend::new();
    let mut s = state();
    s.gpu_6d2a = true;
    s.vbios.as_mut().unwrap().platform_58c = 0x23;
    s.cpu = Some(CpuSignature {
        word_118: 0xaf,
        word_11c: 0x40,
    });
    assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::OK));
    assert_eq!(io.calls, vec![Call::Nv030826, Call::BasePreInit]);
    assert!(s.gpu_984);
    assert!(!s.gpu_985);
    for signature in [0x97, 0x9a] {
        s.gpu_984 = false;
        s.cpu = Some(CpuSignature {
            word_118: 6,
            word_11c: signature,
        });
        assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::OK));
        assert!(s.gpu_984);
    }
    s.gpu_984 = false;
    s.cpu = None;
    s.vbios.as_mut().unwrap().platform_58c = 0x24;
    assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::OK));
    assert!(!s.gpu_984);
    s.vbios.as_mut().unwrap().platform_58c = 0x27;
    assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::OK));
    assert!(s.gpu_985);
}
#[test]
fn preinit_failure_prevents_base_and_status_changes() {
    let mut io = Backend::new();
    let mut s = state();
    s.word_6d3e = 0x100;
    assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::NOT_SUPPORTED));
    assert_eq!(io.calls, vec![]);
    assert_eq!(s.gpu_6b40, 20_000_000);
    assert_eq!(s.first_error_category_6990, 0);
    assert_eq!(
        io.logs,
        vec![Diagnostic::PreInitFailure(NvStatus::NOT_SUPPORTED)]
    );
}
#[test]
fn selected_preinit_timing_store_precedes_rejection_without_service_defaults() {
    for (binding, expected) in [
        (PreInitTimingBinding::Nv030840, 8_000_000),
        (PreInitTimingBinding::Nv030841, 20_000_000),
    ] {
        let mut io = Backend::new();
        let mut s = state();
        s.timing_binding = binding;
        s.gpu_6b40 = 0x12345678;
        s.word_6d3e = 1;
        assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::NOT_SUPPORTED));
        assert_eq!(s.gpu_6b40, expected);
        assert!(io.calls.is_empty());
    }
}
#[test]
fn missing_group_and_device_registry_are_not_silent_empty_groups() {
    for missing in [5, 6] {
        let mut io = Backend::new();
        io.missing_query = missing;
        let mut s = state();
        s.architecture_d00 = 0x130;
        assert_eq!(load(&mut io, &mut s, 0), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(s.illumination.sli_function_6ab0, 0xff);
        assert_eq!(io.calls.last(), Some(&Call::BaseLoad(0)));
    }
}
#[test]
fn exact_pf_load_order_and_state_publications() {
    let mut io = Backend::new();
    let mut s = state();
    s.architecture_d00 = 0x130;
    assert_eq!(load(&mut io, &mut s, 0x123), Ok(NvStatus::OK));
    assert_eq!(
        io.calls,
        vec![
            Call::Engine1ec0C68(0x123),
            Call::Vbios1a0(VbiosId(7)),
            Call::Vbios248(VbiosId(7)),
            Call::BaseLoad(0x123),
            Call::Nv030852,
            Call::Nv050291,
            Call::Nv050526,
            Call::BoardNv000080(0x1f8),
            Call::Gpu5e8
        ]
    );
    assert_eq!((s.gpu_6e00, s.gpu_6e10), (0, 0));
    assert_eq!(io.illumination_calls, 2);
    assert_eq!(io.rom_reads, 1);
    assert_eq!(
        io.calls.get(io.rom_read_at.unwrap()),
        Some(&Call::BaseLoad(0x123))
    );
    assert_eq!(s.illumination.function_6ab4, 0xff);
    assert!(s.board_policy_9ad);
    assert_eq!(s.first_error_category_6990, 0);
}
#[test]
fn absent_illumination_service_stops_parent_even_though_executed_status_is_diagnostic() {
    let mut io = Backend::new();
    io.missing_query = 4;
    let mut s = state();
    s.architecture_d00 = 0x130;
    assert_eq!(load(&mut io, &mut s, 4), Err(NvStatus::NOT_SUPPORTED));
    assert_eq!(io.calls.last(), Some(&Call::BaseLoad(4)));
    assert_eq!(s.illumination.function_6ab4, 0xff);
}
#[test]
fn every_missing_required_child_stops_without_completed_status() {
    let mut baseline = Backend::new();
    let mut s = state();
    s.architecture_d00 = 0x130;
    assert_eq!(load(&mut baseline, &mut s, 4), Ok(NvStatus::OK));
    for op in baseline.calls {
        let mut io = Backend::new();
        io.fail = Some(op);
        let mut s = state();
        s.architecture_d00 = 0x130;
        assert_eq!(
            load(&mut io, &mut s, 4),
            Err(NvStatus::NOT_SUPPORTED),
            "{op:?}"
        );
        assert_eq!(io.calls.last(), Some(&op));
        assert_eq!(s.first_error_category_6990, 0);
    }
}
#[test]
fn fatal_and_diagnostic_statuses_are_distinct() {
    for op in [Call::Engine1ec0C68(0), Call::BaseLoad(0)] {
        let mut io = Backend::new();
        io.error = Some((op, NvStatus(0x35)));
        let mut s = state();
        s.architecture_d00 = 0x130;
        assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus(0x35)));
        assert_eq!(
            (s.first_error_category_6990, s.first_error_status_6994),
            (0x14, NvStatus(0x35))
        );
        assert!(!io.calls.contains(&Call::Gpu5e8));
    }
    for op in [Call::BoardNv000080(0x1f8), Call::Gpu5e8] {
        let mut io = Backend::new();
        io.error = Some((op, NvStatus(0x35)));
        let mut s = state();
        assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus::OK));
        assert_eq!(s.first_error_category_6990, 0);
        assert!(io.calls.contains(&Call::Gpu5e8));
    }
}
#[test]
fn rom_device_mismatch_is_diagnostic_and_latched_after_completed_load() {
    let mut io = Backend::new();
    let mut s = state();
    io.rom[0x26..0x28].copy_from_slice(&0x1db5u16.to_le_bytes());
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus::OK));
    assert!(io.logs.contains(&Diagnostic::PciRomDeviceMismatch {
        pci_device: 0x1f8,
        rom_device: 0x1db5
    }));
    assert_eq!(
        (s.first_error_category_6990, s.first_error_status_6994),
        (0x14, NvStatus(0x40))
    );
    assert!(io.calls.contains(&Call::Gpu5e8));
    let mut io = Backend::new();
    let mut s = state();
    io.rom[0x26..0x28].copy_from_slice(&0x1db5u16.to_le_bytes());
    io.error = Some((Call::BaseLoad(0), NvStatus(0x35)));
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus(0x35)));
    assert_eq!(s.first_error_status_6994, NvStatus(0x35));
}
#[test]
fn unavailable_image_or_missing_current_vbios_stops_before_base_load() {
    let mut io = Backend::new();
    let mut s = state();
    io.missing_query = 7;
    assert_eq!(load(&mut io, &mut s, 0), Err(NvStatus::NOT_SUPPORTED));
    assert!(!io.calls.contains(&Call::BaseLoad(0)));
    assert_eq!(s.first_error_category_6990, 0);
    let mut io = Backend::new();
    let mut s = state();
    s.vbios = None;
    assert_eq!(load(&mut io, &mut s, 0), Err(NvStatus(0x40)));
    assert!(!io.calls.contains(&Call::BaseLoad(0)));
}
#[test]
fn vbios_failure_predicate_and_first_error_retention() {
    for enforced in [false, true] {
        let mut io = Backend::new();
        io.enforce = enforced;
        io.error = Some((Call::Vbios248(VbiosId(7)), NvStatus(0x35)));
        let mut s = state();
        assert_eq!(
            load(&mut io, &mut s, 0),
            Ok(if enforced {
                NvStatus(0x35)
            } else {
                NvStatus::OK
            })
        );
        assert_eq!(io.calls.contains(&Call::BaseLoad(0)), !enforced);
    }
    let mut io = Backend::new();
    io.admission.blocked = true;
    let mut s = state();
    s.first_error_category_6990 = 77;
    s.first_error_status_6994 = NvStatus(99);
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus(0xb)));
    assert_eq!(
        (s.first_error_category_6990, s.first_error_status_6994),
        (77, NvStatus(99))
    );
}
#[test]
fn unsupported_admission_is_not_unavailable_and_can_remain_diagnostic() {
    let mut io = Backend::new();
    io.admission.status = NvStatus::NOT_SUPPORTED;
    io.admission.blocked = true;
    let mut s = state();
    s.vbios = None;
    s.gpu_69e4 = 4;
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus::OK));
    assert_eq!(
        (s.first_error_category_6990, s.first_error_status_6994),
        (0x14, NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(io.rom_reads, 0);
}
#[test]
fn attachment_and_runtime_precede_hardware_operations() {
    let mut io = Backend::new();
    let mut s = state();
    s.attached_915 = false;
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus(0xf)));
    assert!(io.calls.is_empty());
    for runtime in [RuntimeVariant::Vf, RuntimeVariant::PfKernelOnly] {
        s.runtime = runtime;
        assert_eq!(pre_init(&mut io, &mut s), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(load(&mut io, &mut s, 0), Err(NvStatus::NOT_SUPPORTED));
    }
}
#[test]
fn board_table_uses_low_word_and_does_not_recompute_after_subsidiary_work() {
    assert_eq!(board_ids::IDS.len(), 314);
    let mut io = Backend::new();
    io.update_board = true;
    let mut s = state();
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus::OK));
    assert!(s.board_policy_9ad);
    assert!(io.calls.contains(&Call::BoardNv000080(0xffff)));
    let mut s = state();
    s.board_id_cee = 0x250a;
    let mut io = Backend::new();
    assert_eq!(*board_ids::IDS.last().unwrap(), 0x7250a);
    assert_eq!(load(&mut io, &mut s, 0), Ok(NvStatus::OK));
    assert!(s.board_policy_9ad);
}
#[test]
fn unavailable_policy_queries_never_become_optional_status_or_false() {
    for query in [1, 3] {
        let mut io = Backend::new();
        io.missing_query = query;
        io.error = Some((Call::Vbios248(VbiosId(7)), NvStatus(0x35)));
        let mut s = state();
        assert_eq!(load(&mut io, &mut s, 0), Err(NvStatus::NOT_SUPPORTED));
        assert!(!io.calls.contains(&Call::BaseLoad(0)));
        assert_eq!(s.first_error_category_6990, 0);
    }
    for op in [Call::Nv030826, Call::BasePreInit] {
        let mut io = Backend::new();
        io.fail = Some(op);
        let mut s = state();
        s.gpu_6d2a = true;
        assert_eq!(pre_init(&mut io, &mut s), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(io.calls.last(), Some(&op));
    }
}
#[test]
fn recovered_preinit_guard_and_exact_pascal_predicate() {
    for (word, flag) in [(1, false), (0x100, false), (u16::MAX, false), (0, true)] {
        let mut io = Backend::new();
        let mut s = state();
        s.word_6d3e = word;
        s.flag_6d40 = flag;
        assert_eq!(pre_init(&mut io, &mut s), Ok(NvStatus::NOT_SUPPORTED));
        assert_eq!(io.calls, vec![]);
    }
    for architecture in [0x120, 0x130, 0x140, 0x160] {
        for implementation in 0..10 {
            let mut io = Backend::new();
            let mut s = state();
            s.architecture_d00 = architecture;
            s.implementation_d04 = implementation;
            io.error = Some((Call::Engine1ec0C68(0), NvStatus(0x35)));
            let selected = architecture == 0x130 && matches!(implementation, 0 | 2 | 4 | 6 | 7 | 8);
            assert_eq!(
                load(&mut io, &mut s, 0),
                Ok(if selected {
                    NvStatus(0x35)
                } else {
                    NvStatus::OK
                })
            );
            assert_eq!(io.calls.contains(&Call::Engine1ec0C68(0)), selected);
        }
    }
}
