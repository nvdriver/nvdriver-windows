//! GV100 KernelMc stage bodies: StateInitLocked _nv041564rm and StateLoad
//! _nv041565rm. Init reads the PCI latency timer policy from the registry;
//! Load writes it into bits 15:11 of PCI configuration word 0xc.
use super::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

/// PCI configuration offset of the latency timer word.
pub const CONFIG_LATENCY: u32 = 0xc;
/// Value of GPU+200 for which Load leaves the configuration word alone.
pub const BUS_TYPE_SKIPPED: u32 = 8;

/// KernelMc fields written by Init and read by Load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// KernelMc+108: the registry asked to leave the latency timer alone.
    pub skip_108: bool,
    /// KernelMc+10c: latency timer field, 0x1f unless the registry sets it.
    pub latency_10c: u32,
}

pub trait InitServices {
    /// _nv049786rm(GPU, "PciLatencyTimerControl"): the executed status and,
    /// on success, the value.
    fn latency_timer_control(&mut self) -> Result<Result<u32, NvStatus>, NvStatus>;
    /// Whether the GPU+22f8 object exists.
    fn gpu_22f8_present(&mut self) -> Result<bool, NvStatus>;
    /// _nv046906rm(GPU, GPU+22f8, _nv013997rm, 1, 0xf, KernelMc).
    fn register_nv013997(&mut self) -> Result<(), NvStatus>;
}

/// The executed status is always success.
pub fn init_locked<S: InitServices>(services: &mut S) -> Result<(State, NvStatus), NvStatus> {
    let mut state = State {
        skip_108: false,
        latency_10c: 0x1f,
    };
    if let Ok(value) = services.latency_timer_control()? {
        if value == u32::MAX {
            state.skip_108 = true;
        } else {
            state.latency_10c = (value >> 3) & 0x1f;
        }
    }
    if services.gpu_22f8_present()? {
        services.register_nv013997()?;
    }
    Ok((state, NvStatus::OK))
}

pub trait LoadServices {
    /// GPU+200, a constant 3 on GV100.
    fn bus_type(&mut self) -> Result<u32, NvStatus>;
    /// GPU+210(GPU, offset): the executed status and, on success, the word.
    fn config_read32(&mut self, offset: u32) -> Result<Result<u32, NvStatus>, NvStatus>;
    /// GPU+208(GPU, offset, value). The original ignores its result.
    fn config_write32(&mut self, offset: u32, value: u32) -> Result<ExecutedStatus, NvStatus>;
}

/// `gpu_e00` is byte GPU+e00. The executed status is always success.
pub fn load<S: LoadServices>(
    services: &mut S,
    state: &State,
    gpu_e00: bool,
) -> Result<NvStatus, NvStatus> {
    if services.bus_type()? == BUS_TYPE_SKIPPED || state.skip_108 || gpu_e00 {
        return Ok(NvStatus::OK);
    }
    if let Ok(word) = services.config_read32(CONFIG_LATENCY)? {
        let value = word & 0xffff_07ff | (state.latency_10c << 11) & 0xffff;
        services.config_write32(CONFIG_LATENCY, value)?;
    }
    Ok(NvStatus::OK)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{format, string::String, vec::Vec};

    #[derive(Default)]
    struct Model {
        registry: Option<u32>,
        present: bool,
        bus: u32,
        read: Option<u32>,
        unavailable: bool,
        trace: Vec<String>,
    }
    impl InitServices for Model {
        fn latency_timer_control(&mut self) -> Result<Result<u32, NvStatus>, NvStatus> {
            self.trace.push("reg".into());
            Ok(self.registry.ok_or(NvStatus(0x57)))
        }
        fn gpu_22f8_present(&mut self) -> Result<bool, NvStatus> {
            Ok(self.present)
        }
        fn register_nv013997(&mut self) -> Result<(), NvStatus> {
            self.trace.push("register".into());
            Ok(())
        }
    }
    impl LoadServices for Model {
        fn bus_type(&mut self) -> Result<u32, NvStatus> {
            self.trace.push("bus".into());
            Ok(self.bus)
        }
        fn config_read32(&mut self, offset: u32) -> Result<Result<u32, NvStatus>, NvStatus> {
            self.trace.push(format!("cr:{offset:x}"));
            Ok(self.read.ok_or(NvStatus(0x40)))
        }
        fn config_write32(&mut self, offset: u32, value: u32) -> Result<ExecutedStatus, NvStatus> {
            if self.unavailable {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            self.trace.push(format!("cw:{offset:x}:{value:x}"));
            Ok(ExecutedStatus::completed(NvStatus::OK))
        }
    }

    #[test]
    fn default_policy_writes_the_full_latency_field() {
        let mut model = Model {
            bus: 3,
            read: Some(0x0000_0010),
            ..Model::default()
        };
        let (state, status) = init_locked(&mut model).unwrap();
        assert_eq!(
            (state.skip_108, state.latency_10c, status),
            (false, 0x1f, NvStatus::OK)
        );
        assert_eq!(load(&mut model, &state, false), Ok(NvStatus::OK));
        assert_eq!(model.trace, ["reg", "bus", "cr:c", "cw:c:f810"]);
    }

    #[test]
    fn unavailable_config_write_is_not_a_success() {
        let mut model = Model {
            bus: 3,
            read: Some(0),
            unavailable: true,
            ..Model::default()
        };
        let state = State {
            skip_108: false,
            latency_10c: 1,
        };
        assert_eq!(
            load(&mut model, &state, false),
            Err(NvStatus::NOT_SUPPORTED)
        );
    }

    #[test]
    #[ignore = "requires the hash-pinned original KernelMc oracle"]
    fn compare_original_kernel_mc() {
        let path = std::env::var_os("NV_RS_KERNEL_MC_ORACLE").expect("generate the oracle first");
        let fixture = std::fs::read_to_string(path).unwrap();
        let mut count = 0;
        for line in fixture.lines() {
            let mut parts = line.split(';');
            let words: Vec<u32> = parts
                .next()
                .unwrap()
                .split_whitespace()
                .map(|word| u32::from_str_radix(word, 16).unwrap())
                .collect();
            let outputs: Vec<u32> = parts
                .next()
                .unwrap()
                .split_whitespace()
                .map(|word| u32::from_str_radix(word, 16).unwrap())
                .collect();
            let expected = parts.next().unwrap();
            let [registry_ok, registry, present, bus, e00, read_ok, read] = words.as_slice() else {
                panic!("malformed KernelMc oracle");
            };
            let mut model = Model {
                registry: (*registry_ok != 0).then_some(*registry),
                present: *present != 0,
                bus: *bus,
                read: (*read_ok != 0).then_some(*read),
                ..Model::default()
            };
            let (state, init_status) = init_locked(&mut model).unwrap();
            let load_status = load(&mut model, &state, *e00 != 0).unwrap();
            assert_eq!(
                [
                    init_status.0,
                    u32::from(state.skip_108),
                    state.latency_10c,
                    load_status.0
                ],
                outputs.as_slice(),
                "{line}"
            );
            assert_eq!(model.trace.join(" "), expected, "{line}");
            count += 1;
        }
        assert_eq!(count, 256);
    }
}
