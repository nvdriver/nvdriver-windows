extern crate std;
use super::*;
use std::vec::Vec;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trace {
    Read(u32),
    Write(u32),
}
struct Case {
    display: u32,
    route: u32,
    brightness: u32,
    mode: u32,
    write_status: u32,
    period: u32,
    status: u32,
    out_mode: u32,
    out_function: u32,
    out_brightness: u32,
    trace: &'static [Trace],
}
include!("pf_illumination_vectors.rs");
struct SliCase {
    display: u32,
    route: u32,
    logo_brightness: u32,
    sli_brightness: u32,
    mode: u32,
    group: u32,
    device_view: u32,
    write_status: u32,
    period: u32,
    status: u32,
    out_mode: u32,
    out_sli_function: u32,
    out_sli_brightness: u32,
    trace: &'static [Trace],
}
include!("pf_sli_vectors.rs");
struct Backend {
    topology: Topology,
    period: u32,
    status: NvStatus,
    calls: Vec<Trace>,
    diagnostics: Vec<Diagnostic>,
    fail: bool,
    groups: Vec<Group>,
    device_mask: u32,
    expected_function: u32,
    fail_groups: bool,
}
fn route() -> GpioRoute {
    GpioRoute {
        controller_count_330: 1,
        function_controller_360: 0,
        extended_399c: true,
        function_mask_25e0: 1,
        gpio_count_25dc: 64,
        tag_75c: 0x9e,
        line_controller_35d0: 0,
        route_byte_763: 0x80,
        binding: GpioBinding::Gv100Nv029937,
    }
}
impl Backend {
    fn new() -> Self {
        Self {
            topology: Topology {
                gpio: route(),
                display: None,
            },
            period: 100,
            status: NvStatus::OK,
            calls: Vec::new(),
            diagnostics: Vec::new(),
            fail: false,
            groups: Vec::new(),
            device_mask: 1,
            expected_function: LOGO_FUNCTION,
            fail_groups: false,
        }
    }
}
impl Io for Backend {
    fn illumination_topology(&mut self, function: u32) -> Result<Topology, NvStatus> {
        assert_eq!(function, self.expected_function);
        if self.fail {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(self.topology)
        }
    }
    fn illumination_groups(&mut self) -> Result<&[Group], NvStatus> {
        if self.fail_groups {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(&self.groups)
    }
    fn illumination_device_mask(&mut self, device: u32) -> Result<u32, NvStatus> {
        assert_eq!(device, 3);
        Ok(self.device_mask)
    }
    fn illumination_read32(&mut self, owner: u64, register: u32) -> Result<u32, NvStatus> {
        assert_eq!(owner, 7);
        self.calls.push(Trace::Read(register));
        if self.fail {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(if register & 0x7ff == 0x80 {
            self.period
        } else {
            0xc0000019
        })
    }
    fn illumination_write(
        &mut self,
        owner: u64,
        function: u32,
        brightness: u32,
    ) -> Result<ExecutedStatus, NvStatus> {
        assert_eq!((owner, function), (7, self.expected_function));
        self.calls.push(Trace::Write(brightness));
        if self.fail {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(ExecutedStatus::completed(self.status))
    }
    fn illumination_diagnostic(&mut self, event: Diagnostic) {
        self.diagnostics.push(event);
    }
}
#[test]
fn original_elf_wrapper_and_selected_read_callback_match_all_vectors() {
    assert_eq!(ORIGINAL_CASES.len(), 432);
    for (case_index, c) in ORIGINAL_CASES.iter().enumerate() {
        let mut io = Backend::new();
        io.status = NvStatus(c.write_status);
        io.period = c.period;
        if c.route == INVALID_INDEX {
            io.topology.gpio.function_mask_25e0 = 0;
        } else {
            io.topology.gpio.route_byte_763 = 0x80 + c.route as u8 * 4;
        }
        io.topology.display = if c.display == 0 {
            None
        } else {
            Some(Display {
                owner: 7,
                pwm_count_1ab8: if c.display == 2 { 0 } else { 2 },
                binding: if c.display == 1 {
                    DisplayBinding::NotSupported
                } else {
                    DisplayBinding::SorPwm
                },
            })
        };
        let mut state = State {
            mode_6aac: c.mode,
            function_6ab4: 0x12345678,
            brightness_6ab8: c.brightness,
            sli_function_6ab0: 0x1234,
            sli_brightness_6abc: 0x5678,
        };
        assert_eq!(
            initialize_logo(&mut io, &mut state),
            Ok(NvStatus(c.status)),
            "case{case_index}"
        );
        assert_eq!(
            state,
            State {
                mode_6aac: c.out_mode,
                function_6ab4: c.out_function,
                brightness_6ab8: c.out_brightness,
                sli_function_6ab0: 0x1234,
                sli_brightness_6abc: 0x5678,
            },
            "case{case_index}"
        );
        assert_eq!(io.calls, c.trace, "case{case_index}");
    }
}
#[test]
fn gpio_mask_bounds_and_vbios_route_are_required_before_pwm_selection() {
    let mut io = Backend::new();
    let mut r = route();
    r.function_mask_25e0 = (1 << 63) | (1 << 5);
    assert_eq!(gpio_line(r), 5);
    assert_eq!(gpio_pwm_index(&mut io, r), 0);
    r.function_mask_25e0 = 1 << 63;
    assert_eq!(gpio_line(r), 63);
    r.gpio_count_25dc = 63;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.route_byte_763 = 0xa3;
    assert_eq!(gpio_pwm_index(&mut io, r), 8);
    r.route_byte_763 = 0xa4;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r.route_byte_763 = 0x7f;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.tag_75c = 0xff;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.line_controller_35d0 = 1;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.extended_399c = false;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.binding = GpioBinding::InvalidNv029936;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    r = route();
    r.controller_count_330 = 2;
    r.function_controller_360 = 1;
    assert_eq!(gpio_pwm_index(&mut io, r), INVALID_INDEX);
    assert_eq!(io.diagnostics, [Diagnostic::UnsupportedGpioController(1)]);
}
#[test]
fn unavailable_topology_does_not_become_an_executed_success() {
    let mut io = Backend::new();
    io.fail = true;
    let mut state = State {
        mode_6aac: 2,
        function_6ab4: 0x99,
        brightness_6ab8: 100,
        sli_function_6ab0: 0,
        sli_brightness_6abc: 100,
    };
    assert_eq!(
        initialize_logo(&mut io, &mut state),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(state.function_6ab4, 0xff);
    assert_eq!((state.mode_6aac, state.brightness_6ab8), (2, 100));
}
#[test]
fn original_sli_wrapper_matches_all_cache_group_and_display_vectors() {
    assert_eq!(SLI_ORIGINAL_CASES.len(), 6144);
    for (index, c) in SLI_ORIGINAL_CASES.iter().enumerate() {
        let mut io = Backend::new();
        io.expected_function = SLI_FUNCTION;
        io.period = c.period;
        io.status = NvStatus(c.write_status);
        io.device_mask = if c.device_view == 0 { 1 } else { 3 };
        io.groups.push(Group {
            gpu_mask_0c: c.group,
            active_1c: 1,
        });
        if c.route == INVALID_INDEX {
            io.topology.gpio.function_mask_25e0 = 0;
        }
        io.topology.display = if c.display == 0 {
            None
        } else {
            Some(Display {
                owner: 7,
                pwm_count_1ab8: if c.display == 2 { 0 } else { 2 },
                binding: if c.display == 1 {
                    DisplayBinding::NotSupported
                } else {
                    DisplayBinding::SorPwm
                },
            })
        };
        let mut state = State {
            mode_6aac: c.mode,
            function_6ab4: 0x11111111,
            brightness_6ab8: c.logo_brightness,
            sli_function_6ab0: 0x12345678,
            sli_brightness_6abc: c.sli_brightness,
        };
        let identity = GpuIdentity {
            physical_instance_c9c: 0,
            device_instance_cac: 3,
            within_device_cb0: c.device_view,
        };
        assert_eq!(
            initialize_sli(&mut io, &mut state, identity),
            Ok(NvStatus(c.status)),
            "SLI{index}"
        );
        assert_eq!(
            state,
            State {
                mode_6aac: c.out_mode,
                function_6ab4: 0x11111111,
                brightness_6ab8: c.logo_brightness,
                sli_function_6ab0: c.out_sli_function,
                sli_brightness_6abc: c.out_sli_brightness
            },
            "SLI{index}"
        );
        assert_eq!(io.calls, c.trace, "SLI{index}");
    }
}
#[test]
fn largest_active_group_retains_first_tie_and_device_count_selects_index_kind() {
    let groups = [
        Group {
            gpu_mask_0c: 3,
            active_1c: 1,
        },
        Group {
            gpu_mask_0c: 5,
            active_1c: 1,
        },
        Group {
            gpu_mask_0c: 7,
            active_1c: 0,
        },
    ];
    assert_eq!(sli_group_mask(&groups, 0), 3);
    assert_eq!(sli_group_mask(&groups, 32), 3);
    assert_eq!(sli_group_mask(&groups, 31), 0);
    let groups = [
        groups[0],
        Group {
            gpu_mask_0c: 0x8f,
            active_1c: 2,
        },
        Group {
            gpu_mask_0c: 0xfffffffe,
            active_1c: 1,
        },
    ];
    assert_eq!(sli_group_mask(&groups, 0), 0x8f);
    let identity = GpuIdentity {
        physical_instance_c9c: 9,
        device_instance_cac: 3,
        within_device_cb0: 2,
    };
    assert_eq!(gpu_mask(identity, 0), 1 << 9);
    assert_eq!(gpu_mask(identity, 1), 1 << 9);
    assert_eq!(gpu_mask(identity, 3), 1 << 2);
    assert_eq!(
        gpu_mask(
            GpuIdentity {
                within_device_cb0: 34,
                ..identity
            },
            3
        ),
        1 << 2
    );
}
#[test]
fn early_display_selection_survives_missing_owned_group_registry() {
    let mut io = Backend::new();
    io.expected_function = SLI_FUNCTION;
    io.fail_groups = true;
    io.topology.display = Some(Display {
        owner: 7,
        pwm_count_1ab8: 2,
        binding: DisplayBinding::SorPwm,
    });
    let mut state = State {
        mode_6aac: 2,
        function_6ab4: LOGO_FUNCTION,
        brightness_6ab8: 100,
        sli_function_6ab0: 0x1234,
        sli_brightness_6abc: 100,
    };
    let identity = GpuIdentity {
        physical_instance_c9c: 0,
        device_instance_cac: 3,
        within_device_cb0: 0,
    };
    assert_eq!(
        initialize_sli(&mut io, &mut state, identity),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!((state.mode_6aac, state.sli_function_6ab0), (1, 0xff));
    assert!(io.calls.is_empty());
}
