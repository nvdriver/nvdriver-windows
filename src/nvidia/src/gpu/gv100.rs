//! Runtime selector corrected by original constructor audit: PF monolithic is
//! runtime3 / RM HALindex2. VF uses HALindex0. Full physical GPU phase wrappers
//! remain required; base engine passes are not complete monolithic initialization.
//! Actual GV100 monolithic engine binding tables from original580.178.04 RM.
//! HAL architecture0x14/implementation0 maps to index0x23; original factory
//! callbacks return100 order records and75 presence records. Later dynamic
//! construction may remove absent engines; descriptors are not readiness.
/// Original _nv006055 maps this runtime value to RM HALindex2. There is no
/// implicit/default monolithic selection from a zeroed RM selector.
pub const PF_MONOLITHIC_RUNTIME_VALUE: u32 = 3;
pub const PF_MONOLITHIC_HAL_INDEX: u16 = 2;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildOrder {
    pub class_id: u32,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildPresence {
    pub class_id: u32,
    pub concrete_class_id: u32,
    pub instances: u32,
    pub object_bytes: u32,
}
#[rustfmt::skip]
#[path="gv100_data.rs"]
mod generated;
pub use generated::{
    DESTROY_DESCRIPTORS, INIT_DESCRIPTORS, LOAD_DESCRIPTORS, ORDER, PRESENT, UNLOAD_DESCRIPTORS,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Init,
    Load,
    Unload,
    Destroy,
}
pub const fn descriptors(stage: Transition) -> &'static [u32] {
    match stage {
        Transition::Init => &INIT_DESCRIPTORS,
        Transition::Load => &LOAD_DESCRIPTORS,
        Transition::Unload => &UNLOAD_DESCRIPTORS,
        Transition::Destroy => &DESTROY_DESCRIPTORS,
    }
}
pub fn presence(descriptor: u32) -> Option<&'static ChildPresence> {
    let class = descriptor >> 8;
    let instance = descriptor & 255;
    PRESENT
        .iter()
        .find(|p| p.class_id == class && instance < p.instances)
}
/// Returns only statically declared object storage. Per-engine constructors can
/// allocate additional memory and fail independently; this is not a VRAM budget.
pub fn declared_object_bytes() -> u64 {
    PRESENT
        .iter()
        .map(|p| u64::from(p.object_bytes) * u64::from(p.instances))
        .sum()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_table_bounds_and_first_engine() {
        assert_eq!(ORDER.len(), 100);
        assert_eq!(PRESENT.len(), 75);
        assert_eq!(INIT_DESCRIPTORS.len(), 81);
        assert_eq!(INIT_DESCRIPTORS[0], 0x5dc77200);
        assert!(declared_object_bytes() > 0);
        for stage in [
            Transition::Init,
            Transition::Load,
            Transition::Unload,
            Transition::Destroy,
        ] {
            for &desc in descriptors(stage) {
                assert!(presence(desc).is_some());
            }
        }
    }
    #[test]
    fn unload_destroy_reverse_instances_and_terminal_vbios() {
        assert_eq!(UNLOAD_DESCRIPTORS.last(), Some(&0x5dc77200));
        assert_eq!(DESTROY_DESCRIPTORS.last(), Some(&0x5dc77200));
        for p in PRESENT.iter().filter(|p| p.instances > 1) {
            let forward = INIT_DESCRIPTORS
                .iter()
                .filter(|d| **d >> 8 == p.class_id)
                .map(|d| d & 255);
            assert!(forward.eq(0..p.instances));
            let reverse = DESTROY_DESCRIPTORS
                .iter()
                .filter(|d| **d >> 8 == p.class_id)
                .map(|d| d & 255);
            assert!(reverse.eq((0..p.instances).rev()));
        }
    }
    #[test]
    fn polymorphic_metadata_and_instance_boundaries() {
        assert!(PRESENT.iter().any(|p| p.class_id != p.concrete_class_id));
        for p in PRESENT {
            assert!(presence((p.class_id << 8) | (p.instances - 1)).is_some());
            if p.instances < 256 {
                assert!(presence((p.class_id << 8) | p.instances).is_none());
            }
        }
    }
}

/// Software fields updated by the verified opening of OBJBIF StateInit.
/// Numeric names avoid assigning undocumented feature meanings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BifDiscovery {
    pub flag_953: bool,
    pub link_code_9a4: u32,
    pub register_8c1c0: u32,
    pub config_88: u32,
}
/// Verified two-read prefix only: _nv017578 -> _nv017567, software offset
/// setup _nv017574, then _nv017701. Later callbacks remain required.
/// Caller must own/serialize an accessible GV100 BAR0 mapping and enforce
/// register interception/state policy before supplying the physical backend.
pub fn discover_bif_prefix<B: super::registers::RegisterIo>(
    io: &mut B,
    previous_flag_953: bool,
    previous_link_code_9a4: u32,
) -> Result<BifDiscovery, nv_win_abi::NvStatus> {
    let register_8c1c0 = io.read32(0x8c1c0)?;
    let config_88 = io.read32(0x88088)?;
    let code = (config_88 >> 16) & 15;
    Ok(BifDiscovery {
        flag_953: previous_flag_953 || register_8c1c0 & 4 != 0,
        link_code_9a4: if (1..=6).contains(&code) {
            code
        } else {
            previous_link_code_9a4
        },
        register_8c1c0,
        config_88,
    })
}
fn update_register<B: super::registers::RegisterIo>(
    io: &mut B,
    offset: u32,
    clear: u32,
    set: u32,
) -> Result<(), nv_win_abi::NvStatus> {
    let old = io.read32(offset)?;
    io.write32(offset, (old & !clear) | set)
}
/// Exact RMW primitive _nv017644. Higher-level applicability must be determined
/// before calling; this helper alone does not decide PCI power-management policy.
pub fn set_bif_8814c_bit21<B: super::registers::RegisterIo>(
    io: &mut B,
    enabled: bool,
) -> Result<(), nv_win_abi::NvStatus> {
    update_register(io, 0x8814c, 1 << 21, if enabled { 1 << 21 } else { 0 })
}
/// Exact _nv017320 primitive. No claim it may be reordered around other Load work.
pub fn clear_bif_8814c_bits24_25<B: super::registers::RegisterIo>(
    io: &mut B,
) -> Result<(), nv_win_abi::NvStatus> {
    update_register(io, 0x8814c, 3 << 24, 0)
}
/// Exact _nv017657(enable)/_nv017654(disable) RMW primitives.
pub fn set_bif_8841c_bit28<B: super::registers::RegisterIo>(
    io: &mut B,
    enabled: bool,
) -> Result<(), nv_win_abi::NvStatus> {
    update_register(io, 0x8841c, 1 << 28, if enabled { 1 << 28 } else { 0 })
}

#[cfg(test)]
mod bif_tests {
    extern crate std;
    use super::super::registers::RegisterIo;
    use super::*;
    use nv_win_abi::NvStatus;
    use std::vec::Vec;
    struct Io {
        values: [u32; 2],
        reads: usize,
        fail: Option<usize>,
        trace: Vec<(u32, Option<u32>)>,
    }
    impl RegisterIo for Io {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.trace.push((offset, None));
            let n = self.reads;
            self.reads += 1;
            if self.fail == Some(n) {
                return Err(NvStatus(0x51));
            }
            Ok(self.values[n.min(1)])
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.trace.push((offset, Some(value)));
            Ok(())
        }
    }
    #[test]
    fn original_read_order_and_retained_software_state() {
        let mut io = Io {
            values: [4, 3 << 16],
            reads: 0,
            fail: None,
            trace: Vec::new(),
        };
        let r = discover_bif_prefix(&mut io, false, 1).unwrap();
        assert!(r.flag_953);
        assert_eq!(r.link_code_9a4, 3);
        assert_eq!(io.trace.as_slice(), &[(0x8c1c0, None), (0x88088, None)]);
        let mut io = Io {
            values: [0, 15 << 16],
            reads: 0,
            fail: None,
            trace: Vec::new(),
        };
        let r = discover_bif_prefix(&mut io, true, 4).unwrap();
        assert!(r.flag_953);
        assert_eq!(r.link_code_9a4, 4);
    }
    #[test]
    fn read_failure_stops_and_never_writes() {
        let mut io = Io {
            values: [0; 2],
            reads: 0,
            fail: Some(0),
            trace: Vec::new(),
        };
        assert_eq!(discover_bif_prefix(&mut io, false, 0), Err(NvStatus(0x51)));
        assert_eq!(io.trace.len(), 1);
        assert!(io.trace.iter().all(|x| x.1.is_none()));
    }
    #[test]
    fn rmw_preserves_unrelated_bits() {
        let mut io = Io {
            values: [u32::MAX; 2],
            reads: 0,
            fail: None,
            trace: Vec::new(),
        };
        clear_bif_8814c_bits24_25(&mut io).unwrap();
        assert_eq!(io.trace[1], (0x8814c, Some(0xfcffffff)));
        io.trace.clear();
        io.reads = 0;
        set_bif_8814c_bit21(&mut io, false).unwrap();
        assert_eq!(io.trace[1], (0x8814c, Some(0xffdfffff)));
        io.trace.clear();
        io.reads = 0;
        set_bif_8841c_bit28(&mut io, false).unwrap();
        assert_eq!(io.trace[1], (0x8841c, Some(0xefffffff)));
    }
}

#[path = "gv100_load.rs"]
pub mod load;
#[path = "gv100_nonstall.rs"]
pub mod nonstall;
#[path = "gv100_power.rs"]
pub mod power;
#[path = "gv100_stall.rs"]
pub mod stall;
#[path = "gv100_stall_routes.rs"]
pub mod stall_routes;

/// Exact selected original first-engine callback within base StatePreInit: class5dc772 OBJVBIOS,
/// EngState vtable+0x40->_nv004494->primary vtable+0xb8->_nv060193;
/// GV100 +0x1e8 binding _nv059948 returns false, so this callback returns0.
/// Full PF monolithic GPU+0xb0 is _nv031221; its mandatory work precedes the
/// base _nv031220 engine pass. This callback does not stand in for that wrapper.
pub const fn vbios_pre_init_monolithic_gv100() -> nv_win_abi::NvStatus {
    nv_win_abi::NvStatus(0)
}
