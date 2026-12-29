//! The verified GV100 stage bodies of the first engines, as callbacks of the
//! engine set (`engine_set::Bodies`): OBJMC, KernelMc, Intr, OBJTMR and
//! OBJBUS. Every other callback is answered with an outer `Err`, which the
//! dispatcher records with the callback's descriptor, slot, wrapper and
//! body; nothing here returns a status for a body that was not executed.
//!
//! A callback is matched by class, slot and body symbol, so a table that
//! names another body for the slot is unavailable too.
//!
//! | class | slot | original | Rust |
//! |---|---|---|---|
//! | OBJMC | PreInitUnlocked | `_nv043631rm` | `mc_init::pre_init_unlocked` |
//! | OBJMC | InitUnlocked | `_nv043629rm` | `mc_init::init_unlocked` |
//! | OBJMC | InitLocked | `_nv043628rm` | `mc_init::init_locked` |
//! | OBJMC | Load | `_nv043630rm` | `mc_load::load` |
//! | KernelMc | InitLocked | `_nv041564rm` | `kernel_mc::init_locked` |
//! | KernelMc | Load | `_nv041565rm` | `kernel_mc::load` |
//! | Intr | PreInitLocked | `_nv037777rm` | `intr_init::pre_init_locked` |
//! | Intr | InitUnlocked | `_nv037773rm` | `intr_init::init_unlocked` |
//! | Intr | InitLocked | `_nv037772rm` | `intr_init::init_locked` |
//! | Intr | Load | `_nv037775rm` (HAL +2f8) | constant 0 |
//! | OBJTMR | InitLocked | `_nv059663rm` | `timer::init::initialize_locked` |
//! | OBJBUS | PreInitLocked | `_nv018656rm` | `bus_stage::pre_init_locked` |
//! | OBJBUS | InitLocked | `_nv018653rm` | `bus_stage::init_locked` |
//! | OBJBUS | Load | `_nv018654rm` | `bus_stage::load` |
//! | OBJBUS | PostLoad | `_nv018655rm` | `bus_stage::post_load` |
//!
//! The constructors of these classes run when the engine objects are
//! created, not through a stage pass, and are not dispatched here. The
//! OBJTMR bodies other than InitLocked (`_nv059666rm`, `_nv059664rm`,
//! `_nv059665rm`) are unavailable: `timer::load::state_load` needs the timer
//! lists of a constructed OBJTMR.
use super::{
    bringup::ExecutedStatus,
    bus_stage,
    engine_set::{Bodies, Callback, Slot},
    intr_init, kernel_mc, mc_init, mc_load, timer,
};
use nv_win_abi::NvStatus;

pub const OBJMC: u32 = 0x9a_ad0e;
pub const KERNEL_MC: u32 = 0x38_27ff;
pub const INTR: u32 = 0xc0_6e44;
pub const OBJTMR: u32 = 0x9d_dede;
pub const OBJBUS: u32 = 0xcc_4c31;

/// The software state of the five engines, each as its constructor and
/// property binder leave it; the caller that constructs the engines owns the
/// initial values.
pub struct States {
    pub mc: mc_init::State,
    /// `None` until KernelMc InitLocked ran.
    pub kernel_mc: Option<kernel_mc::State>,
    pub intr: intr_init::State,
    pub intr_services: [u8; intr_init::SERVICE_TABLE_BYTES],
    pub timer: timer::init::InitState,
    pub bus: bus_stage::State,
    /// `OBJHDACODEC+0x218` set to `5` by `_nv034705rm` (`OBJHDACODEC InitLocked`).
    pub hdacodec_218: u32,
    /// `VirtMemAllocator+0x120` set by `_nv026118rm` -> `_nv026109rm` (`VirtMemAllocator InitLocked`).
    pub vma_120: u32,
    /// `GCX+0x1f8` and `GCX+0x1fb` set to `1` by `_nv029252rm` (`GCX PreLoad`).
    pub gcx_1f8: u8,
    pub gcx_1fb: u8,
    /// `OBJCE[0..9]+0x485` and `+0x489` set by `_nv019113rm` (`OBJCE PreLoad`).
    pub objce_485: [u8; 9],
    pub objce_489: [u8; 9],
    /// `OBJBSP[0]+0x448` incremented by `_nv018410rm` (`OBJBSP Load`).
    pub objbsp_448: u32,
    /// `OBJHWPM+0x82c` incremented by `_nv036574rm` (`OBJHWPM Load`).
    pub objhwpm_82c: u32,
    /// `KernelMemorySystem+0x290` allocated by `_nv041691rm` (`KernelMemorySystem PreInitLocked`).
    pub kmemsys_290: u32,
    /// `GraphicsManager+0x650` bit 1 set by `_nv033667rm` (`Graphics PreInitLocked`).
    pub gmgr_650: u8,
    /// `Therm+0x708e` set to `1` by `_nv059396rm` (`Therm InitLocked`).
    pub therm_708e: u8,
    /// `MemorySystem` fields set by `_nv045897rm` (`PreInitUnlocked`) & `_nv045895rm` (`PreInitLocked`).
    pub memsys_8cb5: u8,
    pub memsys_8bfc: u32,
    pub memsys_8c11: u8,
    pub memsys_8c15: u8,
    pub memsys_13e8: u64,
    pub memsys_3f58: u64,
    pub memsys_8cf1: u8,
    pub memsys_8c48: u8,
    /// `Fan+0x14c`, `+0x154`, `+0x178..+0x190` set by `_nv027162rm` (`Fan InitLocked`).
    pub fan_14c: u32,
    pub fan_154: u32,
    pub fan_178: [u32; 6],
    /// `Lpwr+0x1208` set to `u64::MAX` by `_nv043155rm` (`Lpwr PreLoad`).
    pub lpwr_1208: u64,
    /// `OBJINFOROM+0x1f80` set to `1` by `_nv037346rm` (`OBJINFOROM Load`).
    pub inforom_1f80: u8,
    /// `KernelGraphics[0]+0x1e0` allocated by `_nv041066rm` (`KernelGraphics InitLocked`).
    pub kgr_1e0: u64,
    /// `OBJBSP[0]+0x4b8` allocated by `_nv018405rm` (`OBJBSP InitLocked`).
    pub objbsp_4b8: u64,
    /// `OBJMSENC[0..3]+0x308` allocated by `_nv046437rm` (`OBJMSENC InitLocked`).
    pub objmsenc_308: [u64; 3],
    /// `KernelCE[0..9]+0x24c` & `+0x238` set by `_nv039837rm` (`KernelCE Load`).
    pub kce_24c: [u8; 9],
    pub kce_238: [u64; 9],
    /// `OBJUVM+0x230` & `+0x218` set by `_nv059806rm` (`OBJUVM InitUnlocked`).
    pub objuvm_230: u64,
    pub objuvm_218: u64,
    /// `KernelHwpm+0x118..+0x150` set by `_nv041551rm` (`KernelHwpm InitUnlocked`).
    pub khwpm_118: u32,
    pub khwpm_11c: u32,
    pub khwpm_124: u32,
    pub khwpm_130: u64,
    pub khwpm_138: u64,
    pub khwpm_140: u64,
    pub khwpm_148: u64,
    /// `OBJHWPM+0x8a0..+0x8e8` event/struct pointers allocated by `_nv036573rm` (`OBJHWPM InitUnlocked`).
    pub objhwpm_8a0: [u64; 9],
    /// `Nvlink+0xc70`, `+0xc88`, `+0xc90`, `+0x30700`, `+0x30740`, and per-link `+0xd30 + i*0x14d8`
    /// set by `_nv047699rm` (`Nvlink Load`).
    pub nvlink_c70: u64,
    pub nvlink_c88: u64,
    pub nvlink_c90: u64,
    pub nvlink_30700: u64,
    pub nvlink_30740: u32,
    pub nvlink_link_d30: [u8; 6],
    /// `OBJBIF+0xa54..+0xb98` and `+0xbcb` initialized by `_nv017792rm` (`OBJBIF InitLocked`).
    pub objbif_a54: [u8; 0x144],
    pub objbif_bcb: u8,
    /// `KernelMemorySystem+0x298` allocated by `_nv041688rm` (`KernelMemorySystem InitLocked`).
    pub kmemsys_298: u64,
    /// `MemoryManager+0x460`, `+0xbc0`, `+0xcfc` set by `_nv044120rm` (`MemoryManager InitLocked`).
    pub memmgr_460: u64,
    pub memmgr_bc0: u32,
    pub memmgr_cfc: u32,
    /// `KernelGmmu+0x490` allocated by `_nv040957rm` (`KernelGmmu InitLocked`).
    pub kgmmu_490: u64,
    /// `OBJLSFM+0x194` WPR size set by `_nv043236rm` (`OBJLSFM InitLocked`).
    pub lsfm_194: u32,
    /// `Perf` fields initialized by `_nv050986rm` (`Perf InitLocked`).
    pub perf_35d: u8,
    pub perf_35f: u8,
    pub perf_1b64: u32,
    pub perf_8e0c8: [u32; 6],
    pub perf_8e0e4: u64,
    pub perf_8f210: u64,
    /// `Perf+0x881ec` set to `1` by `_nv050987rm` (`Perf Load`).
    pub perf_881ec: u32,
    /// `Therm` fields initialized by `_nv059397rm` (`Therm Load`).
    pub therm_load: ThermLoadState,
    /// `Graphics[0]` fields set by `_nv033663rm` (`InitLocked`) & `_nv033665rm` (`Load`).
    pub gr_1589: u16,
    pub gr_1604: u32,
    pub gr_1620: u32,
    pub gr_162c: u32,
}

impl States {
    /// Zero-initialized engine state suitable for static or pool-backed storage.
    pub const fn empty() -> Self {
        Self {
            mc: mc_init::State {
                mc_1b8: 0,
                mc_1b9: 0,
                mc_1bb: 0,
                mc_1c4: 0,
                mc_1c5: 0,
                mc_1c6: 0,
                mc_1c7: 0,
                gpu_98d: 0,
                gpu_99c: 0,
                gpu_99e: 0,
                gpu_2068_337: 0,
            },
            kernel_mc: None,
            intr: intr_init::State {
                intr_3f0: 0,
                intr_3f5: 0,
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
                bus_467: 0,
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
            fan_178: [0; 6],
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
            therm_load: ThermLoadState::EMPTY,
            gr_1589: 0,
            gr_1604: 0,
            gr_1620: 0,
            gr_162c: 0,
        }
    }
}

/// `Therm` state written by `_nv059397rm` (`Therm Load`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThermLoadState {
    pub therm_348: u8,
    pub therm_34b: u8,
    pub therm_34c: u8,
    pub therm_648: u8,
    pub therm_6eb0: u32,
    pub therm_6eb4: u32,
    pub therm_6ebc: u32,
    pub therm_6ec0: u32,
    pub therm_6ec4: u32,
    pub therm_6ecc: u32,
    pub therm_705c: u32,
    pub therm_7064: u32,
    pub therm_708c: u8,
    pub therm_708d: u8,
    pub therm_7114: u32,
    pub therm_7124: u32,
    pub therm_7180: u64,
    pub therm_7788: u64,
}

impl ThermLoadState {
    pub const EMPTY: Self = Self {
        therm_348: 0,
        therm_34b: 0,
        therm_34c: 0,
        therm_648: 0,
        therm_6eb0: 0,
        therm_6eb4: 0,
        therm_6ebc: 0,
        therm_6ec0: 0,
        therm_6ec4: 0,
        therm_6ecc: 0,
        therm_705c: 0,
        therm_7064: 0,
        therm_708c: 0,
        therm_708d: 0,
        therm_7114: 0,
        therm_7124: 0,
        therm_7180: 0,
        therm_7788: 0,
    };
}

/// Values the bodies take as arguments: fields of the GPU object and of
/// other engines at the time of the call.
pub trait Arguments {
    /// GPU+90f (OBJMC InitUnlocked).
    fn gpu_90f(&mut self) -> Result<u8, NvStatus>;
    /// GPU+e00 (KernelMc Load, Intr InitUnlocked).
    fn gpu_e00(&mut self) -> Result<bool, NvStatus>;
    /// OBJMC Load.
    fn mc_load_inputs(&mut self) -> Result<mc_load::Inputs, NvStatus>;
    /// Intr+3f7, a HAL property byte (Intr InitUnlocked).
    fn intr_3f7(&mut self) -> Result<bool, NvStatus>;
    /// Whether the GPU+1f90 object exists (Intr InitLocked).
    fn gmmu_present(&mut self) -> Result<bool, NvStatus>;
    /// OBJTMR InitLocked.
    fn timer_selection(&mut self) -> Result<timer::init::Selection, NvStatus>;
}

/// Everything the fifteen bodies call.
pub trait Platform:
    Arguments
    + mc_init::PreInitServices
    + mc_init::InitLockedServices
    + mc_init::InitUnlockedServices
    + mc_load::Io
    + kernel_mc::InitServices
    + kernel_mc::LoadServices
    + intr_init::PreInitServices
    + intr_init::InitUnlockedServices
    + timer::init::Io
    + bus_stage::PreInitServices
    + bus_stage::InitServices
    + bus_stage::LoadServices
{
}

impl<T> Platform for T where
    T: Arguments
        + mc_init::PreInitServices
        + mc_init::InitLockedServices
        + mc_init::InitUnlockedServices
        + mc_load::Io
        + kernel_mc::InitServices
        + kernel_mc::LoadServices
        + intr_init::PreInitServices
        + intr_init::InitUnlockedServices
        + timer::init::Io
        + bus_stage::PreInitServices
        + bus_stage::InitServices
        + bus_stage::LoadServices
{
}

/// IsPresent of a class this module has no body for, and GPU+128.
pub trait Presence {
    fn is_present(&mut self, callback: &Callback) -> Result<bool, NvStatus>;
    fn gpu_slot_128(&mut self, descriptor: u32) -> Result<bool, NvStatus>;
}

pub struct FirstEngines<'a, P: Platform + Presence> {
    pub platform: &'a mut P,
    pub states: &'a mut States,
}

fn done(status: NvStatus) -> Result<ExecutedStatus, NvStatus> {
    Ok(ExecutedStatus::completed(status))
}

impl<P: Platform + Presence> FirstEngines<'_, P> {
    fn mc(&mut self, slot: Slot, body: u32) -> Result<ExecutedStatus, NvStatus> {
        let state = self.states.mc;
        let (state, status) = match (slot, body) {
            (Slot::PreInitUnlocked, 43631) => mc_init::pre_init_unlocked(self.platform, state)?,
            (Slot::InitLocked, 43628) => mc_init::init_locked(self.platform, state)?,
            (Slot::InitUnlocked, 43629) => {
                let gpu_90f = self.platform.gpu_90f()?;
                mc_init::init_unlocked(self.platform, state, gpu_90f)?
            }
            (Slot::Load, 43630) => {
                let inputs = self.platform.mc_load_inputs()?;
                return done(mc_load::load(self.platform, inputs)?);
            }
            _ => return Err(NvStatus::NOT_SUPPORTED),
        };
        self.states.mc = state;
        done(status)
    }

    fn kernel_mc(&mut self, slot: Slot, body: u32) -> Result<ExecutedStatus, NvStatus> {
        match (slot, body) {
            (Slot::InitLocked, 41564) => {
                let (state, status) = kernel_mc::init_locked(self.platform)?;
                self.states.kernel_mc = Some(state);
                done(status)
            }
            (Slot::Load, 41565) => {
                // Load reads what InitLocked stored; without it there is no
                // state to read.
                let state = self.states.kernel_mc.ok_or(NvStatus::NOT_SUPPORTED)?;
                let gpu_e00 = self.platform.gpu_e00()?;
                done(kernel_mc::load(self.platform, &state, gpu_e00)?)
            }
            _ => Err(NvStatus::NOT_SUPPORTED),
        }
    }

    fn intr(&mut self, slot: Slot, body: u32) -> Result<ExecutedStatus, NvStatus> {
        match (slot, body) {
            (Slot::PreInitLocked, 37777) => done(intr_init::pre_init_locked(
                self.platform,
                &mut self.states.intr,
                &mut self.states.intr_services,
            )?),
            (Slot::InitUnlocked, 37773) => {
                let intr_3f7 = self.platform.intr_3f7()?;
                let gpu_e00 = self.platform.gpu_e00()?;
                done(intr_init::init_unlocked(
                    self.platform,
                    &mut self.states.intr,
                    intr_3f7,
                    gpu_e00,
                )?)
            }
            (Slot::InitLocked, 37772) => {
                let gmmu_present = self.platform.gmmu_present()?;
                done(intr_init::init_locked(&mut self.states.intr, gmmu_present))
            }
            // The GV100 function at Intr+2f8 returns 0.
            (Slot::Load, 37775) => done(NvStatus::OK),
            _ => Err(NvStatus::NOT_SUPPORTED),
        }
    }

    fn timer(&mut self, slot: Slot, body: u32) -> Result<ExecutedStatus, NvStatus> {
        match (slot, body) {
            (Slot::InitLocked, 59663) => {
                let selection = self.platform.timer_selection()?;
                timer::init::initialize_locked(self.platform, &mut self.states.timer, &selection)
            }
            _ => Err(NvStatus::NOT_SUPPORTED),
        }
    }

    fn bus(&mut self, slot: Slot, body: u32, flags: u32) -> Result<ExecutedStatus, NvStatus> {
        let state = self.states.bus;
        let (state, status) = match (slot, body) {
            (Slot::PreInitLocked, 18656) => bus_stage::pre_init_locked(self.platform, state)?,
            (Slot::InitLocked, 18653) => {
                return done(bus_stage::init_locked(self.platform, state)?);
            }
            (Slot::Load, 18654) => bus_stage::load(self.platform, state, flags)?,
            (Slot::PostLoad, 18655) => return done(bus_stage::post_load()),
            _ => return Err(NvStatus::NOT_SUPPORTED),
        };
        self.states.bus = state;
        done(status)
    }
}

impl<P: Platform + Presence> Bodies for FirstEngines<'_, P> {
    fn call(&mut self, callback: &Callback, flags: u32) -> Result<ExecutedStatus, NvStatus> {
        // Each body is the GV100 one: the class block or the HAL slot the
        // table names must lead to it.
        let (slot, body) = (callback.slot, callback.binding.body);
        match callback.descriptor >> 8 {
            OBJMC => self.mc(slot, body),
            KERNEL_MC => self.kernel_mc(slot, body),
            INTR => self.intr(slot, body),
            OBJTMR => self.timer(slot, body),
            OBJBUS => self.bus(slot, body, flags),
            _ => Err(NvStatus::NOT_SUPPORTED),
        }
    }
    fn is_present(&mut self, callback: &Callback) -> Result<bool, NvStatus> {
        Presence::is_present(self.platform, callback)
    }
    fn gpu_slot_128(&mut self, descriptor: u32) -> Result<bool, NvStatus> {
        Presence::gpu_slot_128(self.platform, descriptor)
    }
}

#[cfg(test)]
#[path = "engine_bodies_tests.rs"]
mod tests;
