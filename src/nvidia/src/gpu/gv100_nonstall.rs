//! GV100 physical-PF non-stall reporting and per-source dispatch.
use super::stall_routes::{Engine, Engines, StallRoutes};
use crate::gpu::registers::RegisterIo;
use nv_win_abi::NvStatus;

const PENDING: u32 = 0x104;
pub(super) const ENABLE: u32 = 0x144;
const SET: u32 = 0x164;
const CLEAR: u32 = 0x184;
const GPU_LOST: NvStatus = NvStatus(0xf);
const GPU_IN_FULLCHIP_RESET: NvStatus = NvStatus(0x10);
const GPU_NOT_FULL_POWER: NvStatus = NvStatus(0x11);
const INVALID_STATE: NvStatus = NvStatus(0x40);
const SERVICE_FAILED: NvStatus = NvStatus(0xffff);

/// Inputs from the same GPU's interrupt and power lifecycle.
pub struct DeviceState {
    pub reporting_enabled: bool,
    pub rail_gated: bool,
    pub connected: bool,
    pub lost: bool,
    pub access_blocked: bool,
}

/// _nv037625rm. The physical pending read precedes the reporting flag test.
/// The outer IRQ owner retains D0, register access and the initialized routes.
pub fn pending(
    io: &mut impl RegisterIo,
    state: &DeviceState,
    routes: Option<&StallRoutes<'_>>,
) -> Result<Engines, NvStatus> {
    if state.rail_gated {
        return Err(GPU_NOT_FULL_POWER);
    }
    let pending = io.read32(PENDING)?;
    if !state.reporting_enabled {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    Ok(routes.ok_or(INVALID_STATE)?.decode(pending))
}

#[derive(Debug, Eq, PartialEq)]
pub struct ServiceResult {
    pub engines: Engines,
    pub status: NvStatus,
}

/// _nv037734rm and its per-source dispatch. Take a fresh PMC1 sample after
/// qualifying the device and table. Dispatch each matching row in table order,
/// including shared bits and duplicate engine rows. The engine provider owns
/// source acknowledgment and any deferred work enqueue.
pub fn service<I: RegisterIo>(
    io: &mut I,
    state: &DeviceState,
    routes: Option<&StallRoutes<'_>>,
    mut dispatch: impl FnMut(&mut I, Engine) -> NvStatus,
) -> Result<ServiceResult, NvStatus> {
    let mut result = ServiceResult {
        engines: Engines::default(),
        status: NvStatus::OK,
    };
    if !state.reporting_enabled {
        return Ok(result);
    }
    if !state.connected || state.lost {
        result.status = GPU_LOST;
        return Ok(result);
    }
    if state.access_blocked {
        result.status = GPU_IN_FULLCHIP_RESET;
        return Ok(result);
    }
    if state.rail_gated {
        return Err(GPU_NOT_FULL_POWER);
    }
    let Some(routes) = routes else {
        result.status = INVALID_STATE;
        return Ok(result);
    };
    let pending = io.read32(PENDING)?;
    for route in routes.rows() {
        if pending & route.pmc != 0 {
            result.engines.insert(route.engine);
            if dispatch(io, route.engine) != NvStatus::OK {
                result.status = SERVICE_FAILED;
            }
        }
    }
    Ok(result)
}

/// _nv037713rm for the selected physical PCI route. Call under the GPU IRQ
/// owner's lock. This toggles reporting at the controller.
pub fn set_enabled(
    io: &mut impl RegisterIo,
    reporting_enabled: bool,
    enabled: bool,
) -> Result<(), NvStatus> {
    if reporting_enabled {
        io.write32(if enabled { SET } else { CLEAR }, u32::MAX)?;
    }
    Ok(())
}

/// _nv037779rm rundown writes SET(0) before clearing every enable bit.
pub fn disable_for_rundown(
    io: &mut impl RegisterIo,
    reporting_enabled: bool,
) -> Result<(), NvStatus> {
    if reporting_enabled {
        io.write32(SET, 0)?;
        io.write32(CLEAR, u32::MAX)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::gpu::gv100::stall_routes::Route;
    use std::vec::Vec;

    struct Registers {
        pending: u32,
        trace: Vec<(u32, Option<u32>)>,
    }

    impl RegisterIo for Registers {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.trace.push((offset, None));
            Ok(self.pending)
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.trace.push((offset, Some(value)));
            Ok(())
        }
    }

    fn state() -> DeviceState {
        DeviceState {
            reporting_enabled: true,
            rail_gated: false,
            connected: true,
            lost: false,
            access_blocked: false,
        }
    }

    #[test]
    fn fresh_sample_services_all_matching_rows_despite_a_source_error() {
        let mut io = Registers {
            pending: 0x100,
            trace: Vec::new(),
        };
        let a = Engine::new(4).unwrap();
        let b = Engine::new(178).unwrap();
        let device_rows = [Route::device(b, 8, false), Route::device(a, 8, false)];
        let routes = StallRoutes::new(&device_rows);
        let state = state();
        assert!(pending(&mut io, &state, Some(&routes)).unwrap().contains(b));
        let mut dispatched = Vec::new();
        let result = service(&mut io, &state, Some(&routes), |io, engine| {
            dispatched.push(engine);
            io.pending = 0;
            if engine == b {
                NvStatus::NOT_SUPPORTED
            } else {
                NvStatus::OK
            }
        })
        .unwrap();
        assert_eq!(dispatched, [a, b, a]);
        assert!(result.engines.contains(a) && result.engines.contains(b));
        assert_eq!(result.status, SERVICE_FAILED);
        assert_eq!(io.trace, [(PENDING, None), (PENDING, None)]);
    }

    #[test]
    fn original_pending_and_service_gate_at_different_points() {
        let mut io = Registers {
            pending: u32::MAX,
            trace: Vec::new(),
        };
        let mut state = state();
        state.rail_gated = true;
        assert_eq!(pending(&mut io, &state, None), Err(GPU_NOT_FULL_POWER));
        assert!(io.trace.is_empty());
        state.rail_gated = false;
        state.reporting_enabled = false;
        assert_eq!(pending(&mut io, &state, None), Err(NvStatus::NOT_SUPPORTED));
        state.reporting_enabled = true;
        assert_eq!(pending(&mut io, &state, None), Err(INVALID_STATE));
        assert_eq!(io.trace, [(PENDING, None), (PENDING, None)]);
        io.trace.clear();
        let no_dispatch = |_: &mut Registers, _| panic!("gated service dispatched a source");
        assert_eq!(
            service(&mut io, &state, None, no_dispatch).unwrap().status,
            INVALID_STATE
        );
        state.lost = true;
        assert_eq!(
            service(&mut io, &state, None, no_dispatch).unwrap().status,
            GPU_LOST
        );
        state.reporting_enabled = false;
        assert_eq!(
            service(&mut io, &state, None, no_dispatch).unwrap().status,
            NvStatus::OK
        );
        assert!(io.trace.is_empty());
    }

    #[test]
    fn mask_restore_and_rundown_touch_only_the_enable_registers() {
        let mut io = Registers {
            pending: 0,
            trace: Vec::new(),
        };
        set_enabled(&mut io, false, true).unwrap();
        set_enabled(&mut io, true, true).unwrap();
        set_enabled(&mut io, true, false).unwrap();
        disable_for_rundown(&mut io, true).unwrap();
        assert_eq!(
            io.trace,
            [
                (SET, Some(u32::MAX)),
                (CLEAR, Some(u32::MAX)),
                (SET, Some(0)),
                (CLEAR, Some(u32::MAX)),
            ]
        );
    }

    #[test]
    #[ignore = "requires the hash-pinned original non-stall oracle"]
    fn compare_original_nonstall() {
        use std::{fmt::Write, string::String};

        let path =
            std::env::var_os("NV_RS_GV100_NONSTALL_ORACLE").expect("generate the oracle first");
        let fixture = std::fs::read_to_string(path).unwrap();
        let device_rows = [
            Route::device(Engine::new(178).unwrap(), 8, false),
            Route::device(Engine::new(4).unwrap(), 8, false),
        ];
        let table = StallRoutes::new(&device_rows);
        let mut count = 0;
        for line in fixture.lines() {
            let (values, expected_trace) = line.split_once(';').unwrap();
            let values: Vec<u64> = values
                .split_whitespace()
                .map(|word| u64::from_str_radix(word, 16).unwrap())
                .collect();
            let [op, enabled, connected, lost, blocked, rail, available, sample, status, e0, e1, e2] =
                values.as_slice()
            else {
                panic!("malformed non-stall oracle");
            };
            let mut io = Registers {
                pending: *sample as u32,
                trace: Vec::new(),
            };
            let state = DeviceState {
                reporting_enabled: *enabled != 0,
                rail_gated: *rail != 0,
                connected: *connected != 0,
                lost: *lost != 0,
                access_blocked: *blocked != 0,
            };
            let routes = (*available != 0).then_some(&table);
            let mut dispatched = Vec::new();
            let (actual_status, engines) = if *op == 0 {
                match pending(&mut io, &state, routes) {
                    Ok(engines) => (NvStatus::OK, engines),
                    Err(status) => (status, Engines::default()),
                }
            } else {
                let result = service(&mut io, &state, routes, |_, engine| {
                    dispatched.push(engine.index());
                    if engine.index() == 178 {
                        NvStatus::NOT_SUPPORTED
                    } else {
                        NvStatus::OK
                    }
                })
                .unwrap();
                (result.status, result.engines)
            };
            assert_eq!(actual_status, NvStatus(*status as u32), "{line}");
            for index in 0..179 {
                let word = [*e0, *e1, *e2][index as usize / 64];
                assert_eq!(
                    engines.contains(Engine::new(index).unwrap()),
                    word & (1 << (index % 64)) != 0
                );
            }
            let mut actual = String::new();
            for (offset, value) in io.trace {
                assert_eq!(value, None);
                write!(actual, "r:{offset:x} ").unwrap();
            }
            for engine in dispatched {
                write!(actual, "d:{engine:x} ").unwrap();
            }
            assert_eq!(actual.trim(), expected_trace.trim(), "{line}");
            count += 1;
        }
        assert_eq!(count, 88);
    }
}
