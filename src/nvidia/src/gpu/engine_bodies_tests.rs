extern crate std;
use super::*;
use crate::gpu::{
    engine_set::{class_of, Binding, Construction, Dispatcher, EngineSet, List, Locks, Slot},
    registers::RegisterIo,
};
use std::{collections::BTreeMap, vec::Vec};

type Service<T> = Result<T, NvStatus>;
const DONE: Service<ExecutedStatus> = Ok(ExecutedStatus::completed(NvStatus::OK));
/// "The registry has no such key."
const NO_KEY: Service<Result<u32, NvStatus>> = Ok(Err(NvStatus(0x57)));

/// A GV100 with no registry key set, as a register map and call counters.
#[derive(Default)]
struct Fake {
    registers: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    calls: Vec<&'static str>,
}

impl Fake {
    fn called(&mut self, name: &'static str) {
        self.calls.push(name);
    }
}

impl RegisterIo for Fake {
    fn read32(&mut self, offset: u32) -> Service<u32> {
        Ok(self.registers.get(&offset).copied().unwrap_or(0))
    }
    fn write32(&mut self, offset: u32, value: u32) -> Service<()> {
        self.registers.insert(offset, value);
        self.writes.push((offset, value));
        Ok(())
    }
}

impl Arguments for Fake {
    fn gpu_90f(&mut self) -> Service<u8> {
        Ok(1)
    }
    fn gpu_e00(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn mc_load_inputs(&mut self) -> Service<mc_load::Inputs> {
        Ok(mc_load::Inputs {
            gpu_1f70_190a: None,
            gpu_52fc: false,
            gpu_6d29: false,
        })
    }
    fn intr_3f7(&mut self) -> Service<bool> {
        Ok(true)
    }
    fn gmmu_present(&mut self) -> Service<bool> {
        Ok(true)
    }
    fn timer_selection(&mut self) -> Service<timer::init::Selection> {
        Ok(timer::init::Selection {
            gpu_90b: false,
            timer_24e: false,
            gpu_998: false,
            gpu_69e4: 0,
            gpu_e01: false,
        })
    }
}

impl mc_init::Diagnostics for Fake {
    fn log(&mut self, _module: u32, _location: u32) -> Service<()> {
        Ok(())
    }
    fn assert_failed(&mut self, _line: u32) -> Service<()> {
        Ok(())
    }
}
impl mc_init::PreInitServices for Fake {
    fn nv031034(&mut self, _index: u32, _key: u32) -> Service<ExecutedStatus> {
        self.called("mc pre-init");
        DONE
    }
    fn disable_gr_auto(&mut self) -> Service<Result<u32, NvStatus>> {
        NO_KEY
    }
    fn nv031133(&mut self, _index: u32, _key: u32, _value: u32) -> Service<ExecutedStatus> {
        DONE
    }
}
impl mc_init::InitLockedServices for Fake {
    fn nv054113(&mut self) -> Service<bool> {
        self.called("mc init locked");
        Ok(true)
    }
    fn gpu_1ec0_present(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn nv044918(&mut self) -> Service<ExecutedStatus> {
        DONE
    }
    fn gpu_20e8_present(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn gpu_20e8_slot_1b0(&mut self) -> Service<ExecutedStatus> {
        DONE
    }
    fn gpu_2120_present(&mut self) -> Service<bool> {
        Ok(true)
    }
}
impl mc_init::InitUnlockedServices for Fake {
    fn nv054113(&mut self) -> Service<bool> {
        self.called("mc init unlocked");
        Ok(false)
    }
    fn enable_core_voltage(&mut self) -> Service<Result<u32, NvStatus>> {
        NO_KEY
    }
    fn override_idle_slowdown_settings(&mut self) -> Service<Result<u32, NvStatus>> {
        NO_KEY
    }
    fn enable_pre_exception(&mut self) -> Service<Result<u32, NvStatus>> {
        NO_KEY
    }
    fn skip_rc_on_exceptions(&mut self) -> Service<Result<u32, NvStatus>> {
        NO_KEY
    }
}
impl mc_load::Io for Fake {
    fn delay_us(&mut self, _microseconds: u32) -> Service<()> {
        self.called("mc load");
        Ok(())
    }
}
impl kernel_mc::InitServices for Fake {
    fn latency_timer_control(&mut self) -> Service<Result<u32, NvStatus>> {
        self.called("kernel mc init");
        NO_KEY
    }
    fn gpu_22f8_present(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn register_nv013997(&mut self) -> Service<()> {
        Ok(())
    }
}
impl kernel_mc::LoadServices for Fake {
    fn bus_type(&mut self) -> Service<u32> {
        self.called("kernel mc load");
        Ok(3)
    }
    fn config_read32(&mut self, _offset: u32) -> Service<Result<u32, NvStatus>> {
        Ok(Ok(0))
    }
    fn config_write32(&mut self, _offset: u32, _value: u32) -> Service<ExecutedStatus> {
        DONE
    }
}
impl intr_init::Diagnostics for Fake {
    fn print(&mut self, _line: u32, _value: u32) {}
    fn assert_failed(&mut self, _status: NvStatus, _line: u32) {}
}
impl intr_init::PreInitServices for Fake {
    fn build_table_310(&mut self, _flags: u32) -> Service<ExecutedStatus> {
        self.called("intr pre-init");
        DONE
    }
    fn free(&mut self, _allocation: u64) -> Service<()> {
        Ok(())
    }
    fn next_intr_service(&mut self, _cursor: &mut u32) -> Service<Option<u32>> {
        Ok(None)
    }
    fn register_intr_service(
        &mut self,
        _child: u32,
        _table: &mut [u8; intr_init::SERVICE_TABLE_BYTES],
    ) -> Service<()> {
        Ok(())
    }
    fn gpu_160(&mut self, _table: &mut [u8; intr_init::SERVICE_TABLE_BYTES]) -> Service<()> {
        Ok(())
    }
    fn list_clear_15c0(&mut self) -> Service<()> {
        Ok(())
    }
}
impl intr_init::InitUnlockedServices for Fake {
    fn registry_dword(&mut self, _name: &'static str) -> Service<Result<u32, NvStatus>> {
        if self.calls.last() != Some(&"intr init unlocked") {
            self.called("intr init unlocked");
        }
        NO_KEY
    }
    fn gpu_mask(&mut self) -> Service<u32> {
        Ok(1)
    }
    fn next_gpu(&mut self, _mask: u32, _cursor: &mut u32) -> Service<Option<u32>> {
        Ok(None)
    }
    fn set_gpu_intr_3f5(&mut self, _instance: u32) -> Service<()> {
        Ok(())
    }
}
impl timer::init::Io for Fake {
    fn system_time(&mut self) -> Service<timer::init::SystemTime> {
        self.called("timer init");
        Ok(timer::init::SystemTime {
            seconds: 1,
            microseconds: 2,
        })
    }
    fn diagnostic(&mut self, _diagnostic: timer::init::Diagnostic) -> Service<()> {
        Ok(())
    }
}
impl bus_stage::Diagnostics for Fake {
    fn log(&mut self, _module: u32, _location: u32) -> Service<()> {
        Ok(())
    }
    fn log_status(&mut self, _module: u32, _location: u32, _status: NvStatus) -> Service<()> {
        Ok(())
    }
    fn log_bus_timeout(
        &mut self,
        _module: u32,
        _location: u32,
        _address: u32,
        _detail: u32,
        _bit0: u32,
    ) -> Service<()> {
        Ok(())
    }
    fn assert_failed(&mut self, _line: u32) -> Service<()> {
        Ok(())
    }
    fn nv046747(&mut self, _status: NvStatus, _line: u32) -> Service<()> {
        Ok(())
    }
    fn nv046752(&mut self, _level: u32, _status: NvStatus, _line: u32) -> Service<()> {
        Ok(())
    }
}
impl bus_stage::PreInitServices for Fake {
    fn gpu_1f80_slot_168(&mut self, _argument: u32) -> Service<ExecutedStatus> {
        self.called("bus pre-init");
        DONE
    }
    fn gpu_1fb8_present(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn nv034073(&mut self, _a: u32, _b: u32, _c: u32, _d: u32) -> Service<ExecutedStatus> {
        DONE
    }
}
impl bus_stage::InitServices for Fake {
    fn gpu_slot_598(&mut self, _index: u32) -> Service<ExecutedStatus> {
        self.called("bus init");
        DONE
    }
}
impl bus_stage::LoadServices for Fake {
    fn nv030976(&mut self, _region: u32) -> Service<ExecutedStatus> {
        self.called("bus load");
        DONE
    }
    fn gpu_slot_5c8(&mut self, _region: u32) -> Service<ExecutedStatus> {
        DONE
    }
    fn gpu_1f80_slot_4e8(&mut self) -> Service<ExecutedStatus> {
        DONE
    }
    fn bar2_instance_address(&mut self) -> Service<u64> {
        Ok(0)
    }
    fn bar2_instance_aperture(&mut self) -> Service<u8> {
        Ok(0)
    }
    fn nv039553(&mut self) -> Service<ExecutedStatus> {
        DONE
    }
    fn nv036619(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn gpu_22c8_11d8_present(&mut self) -> Service<bool> {
        Ok(false)
    }
    fn nv019282(&mut self, _id: u32, byte: u8) -> Service<u8> {
        Ok(byte)
    }
    fn nv019141(&mut self, _id: u32, byte: u8) -> Service<u8> {
        Ok(byte)
    }
}
impl Presence for Fake {
    fn is_present(&mut self, _callback: &Callback) -> Service<bool> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn gpu_slot_128(&mut self, _descriptor: u32) -> Service<bool> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}

struct Held(bool);
impl Locks for Held {
    fn owned(&mut self) -> Service<bool> {
        Ok(self.0)
    }
    fn release(&mut self) -> Service<()> {
        self.0 = false;
        Ok(())
    }
    fn acquire(&mut self) -> Service<ExecutedStatus> {
        self.0 = true;
        DONE
    }
    fn not_owned(&mut self, _line: u32) -> Service<()> {
        Ok(())
    }
}

fn states() -> States {
    States {
        mc: mc_init::State {
            mc_1b8: 0,
            mc_1b9: 0,
            mc_1bb: 0,
            mc_1c4: 0,
            mc_1c5: 0,
            mc_1c6: 0,
            mc_1c7: 0,
            gpu_98d: 0,
            gpu_99c: 0x77,
            gpu_99e: 0,
            gpu_2068_337: 0,
        },
        kernel_mc: None,
        intr: intr_init::State {
            intr_3f0: 0,
            intr_3f5: 1,
            intr_3f6: 0,
            intr_448: 0,
            intr_1518: [0; 5],
            intr_1540: [0; 5],
            intr_1608: [0; 7],
            intr_1640: 0,
            intr_1668: 0,
            intr_1670: 0,
            intr_1678: 0,
            intr_1684: 0,
            intr_1688: [0; 3],
            intr_16b8: 0,
            intr_16c8: 0,
            intr_16cc: 0,
            gpu_dec: 0,
            gmmu_4a0: 0,
        },
        intr_services: [0; intr_init::SERVICE_TABLE_BYTES],
        timer: timer::init::InitState::from_owner(0),
        bus: bus_stage::State {
            bus_460: 0,
            bus_461: 0,
            bus_467: 1,
            bus_469: 0,
            bus_5e4: 0,
            bus_5e8: 0,
            bus_5f0: 0,
            bus_664: 0,
            bus_668: 0,
            gpu_4dd8: 0,
            gpu_1ec0_4384: 0,
        },
        hdacodec_218: 0,
        vma_120: 0,
        gcx_1f8: 0,
        gcx_1fb: 0,
        objce_485: [0; 9],
        objce_489: [0; 9],
        objbsp_448: 0,
        objhwpm_82c: 0,
        kmemsys_290: 0,
        gmgr_650: 0,
        therm_708e: 0,
        memsys_8cb5: 0,
        memsys_8bfc: 0,
        memsys_8c11: 0,
        memsys_8c15: 0,
        memsys_13e8: 0,
        memsys_3f58: 0,
        memsys_8cf1: 0,
        memsys_8c48: 0,
        fan_14c: 0,
        fan_154: 0,
        fan_178: [0xffff_ffff; 6],
        lpwr_1208: 0,
        inforom_1f80: 0,
        kgr_1e0: 0,
        objbsp_4b8: 0,
        objmsenc_308: [0; 3],
        kce_24c: [0; 9],
        kce_238: [0; 9],
        objuvm_230: 0,
        objuvm_218: 0,
        khwpm_118: 0,
        khwpm_11c: 0,
        khwpm_124: 0,
        khwpm_130: 0,
        khwpm_138: 0,
        khwpm_140: 0,
        khwpm_148: 0,
        objhwpm_8a0: [0; 9],
        nvlink_c70: 0,
        nvlink_c88: 0,
        nvlink_c90: 0,
        nvlink_30700: 0,
        nvlink_30740: 0,
        nvlink_link_d30: [0; 6],
        objbif_a54: [0; 0x144],
        objbif_bcb: 0,
        kmemsys_298: 0,
        memmgr_460: 0,
        memmgr_bc0: 0,
        memmgr_cfc: 0,
        kgmmu_490: 0,
        lsfm_194: 0,
        perf_35d: 0,
        perf_35f: 0,
        perf_1b64: 0,
        perf_8e0c8: [0; 6],
        perf_8e0e4: 0,
        perf_8f210: 0,
        perf_881ec: 0,
        therm_load: ThermLoadState::default(),
        gr_1589: 0,
        gr_1604: 0,
        gr_1620: 0,
        gr_162c: 0,
    }
}

/// The fifteen (class, slot) pairs this module answers.
const PLUGGED: [(u32, Slot); 15] = [
    (OBJMC, Slot::PreInitUnlocked),
    (OBJMC, Slot::InitLocked),
    (OBJMC, Slot::InitUnlocked),
    (OBJMC, Slot::Load),
    (KERNEL_MC, Slot::InitLocked),
    (KERNEL_MC, Slot::Load),
    (INTR, Slot::PreInitLocked),
    (INTR, Slot::InitLocked),
    (INTR, Slot::InitUnlocked),
    (INTR, Slot::Load),
    (OBJTMR, Slot::InitLocked),
    (OBJBUS, Slot::PreInitLocked),
    (OBJBUS, Slot::InitLocked),
    (OBJBUS, Slot::Load),
    (OBJBUS, Slot::PostLoad),
];

#[test]
fn exactly_the_plugged_bodies_answer_and_every_other_slot_is_named() {
    let mut set = EngineSet::gv100(|_| Construction::Constructed).unwrap();
    let descriptors = set.list(List::Init).to_vec();
    let mut fake = Fake::default();
    // PTIMER control with the bit the time programming requires.
    fake.registers.insert(0x9430, 0x10);
    fake.registers.insert(0x2_2438, 0x48);
    let mut states = states();
    let mut answered = Vec::new();
    let mut refused = 0;
    for slot in [
        Slot::PreInitUnlocked,
        Slot::PreInitLocked,
        Slot::InitUnlocked,
        Slot::InitLocked,
        Slot::PreLoad,
        Slot::Load,
        Slot::PostLoad,
    ] {
        for &descriptor in &descriptors {
            let mut bodies = FirstEngines {
                platform: &mut fake,
                states: &mut states,
            };
            let mut dispatcher = Dispatcher::new(&mut set, &mut bodies);
            let Some(binding) = dispatcher.binding(descriptor, slot).unwrap() else {
                continue;
            };
            match dispatcher.stage(descriptor, slot, 0) {
                Ok(executed) => {
                    assert_eq!(executed.status(), NvStatus::OK, "{descriptor:x} {slot:?}");
                    assert_eq!(dispatcher.unavailable, None);
                    answered.push((descriptor >> 8, slot));
                }
                Err(status) => {
                    // The record names the callback that has no body.
                    assert_eq!(status, NvStatus::NOT_SUPPORTED);
                    assert_eq!(
                        dispatcher.unavailable,
                        Some(Callback {
                            descriptor,
                            slot,
                            binding
                        })
                    );
                    refused += 1;
                }
            }
        }
    }
    let mut expected = PLUGGED.to_vec();
    expected.sort_by_key(|&(class, slot)| (slot.index(), class));
    answered.sort_by_key(|&(class, slot)| (slot.index(), class));
    // The loop above runs slot by slot in the order PreInitUnlocked,
    // PreInitLocked, InitUnlocked, InitLocked, .., so KernelMc InitLocked ran
    // before its Load.
    assert_eq!(answered, expected);
    // The 81 list entries, all constructed here, have 201 non-default slots
    // among these seven (the oracle's GPU, without KernelNvlink, OBJDISP,
    // KernelDisplay and OBJHDA, reaches 189 of them).
    assert_eq!(refused, 201 - 15);
    // Each body ran on the platform and left its state.
    for name in [
        "mc pre-init",
        "mc init locked",
        "mc init unlocked",
        "mc load",
        "kernel mc init",
        "kernel mc load",
        "intr pre-init",
        "intr init unlocked",
        "timer init",
        "bus pre-init",
        "bus load",
    ] {
        assert!(fake.calls.contains(&name), "{name}");
    }
    assert_eq!(states.mc.gpu_98d, 1);
    assert_eq!(states.mc.gpu_99c, 0);
    assert_eq!(
        states.kernel_mc,
        Some(kernel_mc::State {
            skip_108: false,
            latency_10c: 0x1f
        })
    );
    assert_eq!((states.intr.intr_3f6, states.intr.intr_16cc), (1, 1));
    assert_eq!(states.intr.gmmu_4a0, 0xff);
    assert_eq!(states.bus.bus_664, 8);
    assert_eq!(states.timer.busy(), 0);
    // PTIMER high word then low word, as the original's InitLocked.
    let timer: Vec<u32> = fake
        .writes
        .iter()
        .map(|&(offset, _)| offset)
        .filter(|offset| offset >> 8 == 0x94)
        .collect();
    assert_eq!(timer, [0x9410, 0x9400]);
}

#[test]
fn a_body_of_another_chip_is_not_answered() {
    let mut fake = Fake::default();
    let mut states = states();
    let mut bodies = FirstEngines {
        platform: &mut fake,
        states: &mut states,
    };
    // The right class and slot with a body the table of another chip could
    // name: no GV100 body is run for it.
    let callback = Callback {
        descriptor: OBJMC << 8,
        slot: Slot::Load,
        binding: Binding {
            wrapper: 4309,
            body: 43999,
            hal_slot: 0,
        },
    };
    assert_eq!(bodies.call(&callback, 0), Err(NvStatus::NOT_SUPPORTED));
    // KernelMc Load before its InitLocked has no state to read.
    let class = class_of(KERNEL_MC << 8).unwrap();
    let callback = Callback {
        descriptor: KERNEL_MC << 8,
        slot: Slot::Load,
        binding: class.stage[Slot::Load.index()].unwrap(),
    };
    assert_eq!(bodies.call(&callback, 0), Err(NvStatus::NOT_SUPPORTED));
    assert!(fake.calls.is_empty());
}

#[test]
fn the_dispatcher_drops_the_lock_only_for_an_unlocked_body() {
    let mut set = EngineSet::gv100(|_| Construction::Constructed).unwrap();
    let mut fake = Fake::default();
    let mut states = states();
    let mut bodies = FirstEngines {
        platform: &mut fake,
        states: &mut states,
    };
    let mut dispatcher = Dispatcher::new(&mut set, &mut bodies);
    let mut lock = Held(true);
    // OBJMC: InitUnlocked then InitLocked, lock held again afterwards.
    assert_eq!(dispatcher.init(&mut lock, OBJMC << 8), DONE);
    assert!(lock.0);
    // OBJMC PreInit: the Unlocked body, then the default Locked body.
    assert_eq!(dispatcher.pre_init(&mut lock, OBJMC << 8), DONE);
    assert_eq!(dispatcher.unavailable, None);
    assert_eq!(
        fake.calls,
        ["mc init unlocked", "mc init locked", "mc pre-init"]
    );
}
