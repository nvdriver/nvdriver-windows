//! Original060180 and source-prefix063ccf98 initialization policy, GV100 PF.
//! Register interfaces belong to the actual owning factory; no winner selected.
use super::{registers::RegisterIo, RuntimeVariant};
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub initialized_1728: bool,
    pub gpu_929: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    _private: (),
}
impl Selection {
    pub fn select(
        architecture: u32,
        implementation: u32,
        runtime: RuntimeVariant,
    ) -> Result<Self, NvStatus> {
        if architecture == 0x14 && implementation == 0 && runtime == RuntimeVariant::PfMonolithic {
            Ok(Self { _private: () })
        } else {
            Err(NvStatus::NOT_SUPPORTED)
        }
    }
}
/// Actual display object/child lifetime must span the entire operation.
/// interface is the real Display3d38+50 register interface; not an assumed BAR0
/// mapping. Missing display/child and disabled190a are retained as real facts.
pub struct Display<'a, I: RegisterIo> {
    pub disabled_190a: bool,
    pub child_1a70_present: bool,
    pub display_ip: u16,
    pub interface: &'a mut I,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Register(NvStatus),
    UnresolvedDisplayBinding,
}
/// Exact selected060180 algorithm: eligible child capability read occurs even
/// when strap bit0 is clear. No speculative short-circuit removes this access.
pub fn query<B: RegisterIo, D: RegisterIo>(
    _: Selection,
    state: &State,
    boot: &mut B,
    display: Option<Display<'_, D>>,
) -> Result<u8, Error> {
    if state.initialized_1728 {
        return Ok(state.gpu_929);
    }
    //006018 chip-HAL35 +238=060173, not060174/1400.
    let strap = (boot.read32(0x1580).map_err(Error::Register)? & 1) as u8;
    let Some(display) = display else {
        return Ok(strap);
    };
    if display.disabled_190a || !display.child_1a70_present {
        return Ok(strap);
    }
    if display.display_ip >= 64 {
        return Err(Error::UnresolvedDisplayBinding);
    }
    //006019 +50=060357,+90=060341. Under190a=false, selector81 uses
    //direct byte projection of original+100 base, not the special88 remap.
    let base = if display.display_ip == 9 { 0x625400 } else { 0 };
    let capability = display
        .interface
        .read32(base + 0x80)
        .map_err(Error::Register)?;
    if strap & ((capability >> 8) as u8) & 1 == 0 {
        return Ok(strap);
    }
    //005963 original+518 and actual type3 register selector outcomes.
    let (register, expected) = match display.display_ip {
        3..=8 => (0x610490, 5),            //024177 ->023280
        9..=11 | 14..=18 => (0x610630, 7), //024179 ->023283
        _ => return Ok(0),                 //20 exact024175=false; others selector NV56
    };
    let value = display
        .interface
        .read32(register)
        .map_err(Error::Register)?;
    Ok(u8::from((value >> 16) & 0x1f == expected))
}
/// Actual059933 call site sets929 only for a nonzero queried byte, never clears
/// an existing value on zero, then commits1728. OS access failures are explicit
/// safety errors and leave state unchanged rather than invent original status.
pub fn initialize<B: RegisterIo, D: RegisterIo>(
    selection: Selection,
    state: &mut State,
    boot: &mut B,
    display: Option<Display<'_, D>>,
) -> Result<u8, Error> {
    let value = query(selection, state, boot, display)?;
    if value != 0 {
        state.gpu_929 = 1;
    }
    state.initialized_1728 = true;
    Ok(value)
}
#[cfg(test)]
mod tests {
    extern crate std;
    use self::std::{cell::RefCell, rc::Rc, vec::Vec};
    use super::*;
    struct Case {
        spec: [u32; 9],
        queried: u8,
        gpu929: u8,
        initialized: u8,
        count: usize,
        trace: [[u32; 2]; 3],
    }
    include!("rom_source_vectors.rs");
    struct Io {
        route: u32,
        values: [u32; 3],
        trace: Rc<RefCell<Vec<[u32; 2]>>>,
        fail: bool,
    }
    impl RegisterIo for Io {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.trace.borrow_mut().push([self.route, offset]);
            if self.fail {
                return Err(NvStatus(0x40));
            }
            match (self.route, offset) {
                (1, 0x1580) => Ok(self.values[0]),
                (2, 0x80 | 0x625480) => Ok(self.values[1]),
                (2, 0x610490 | 0x610630) => Ok(self.values[2]),
                _ => panic!("unrecovered interface read"),
            }
        }
        fn write32(&mut self, _: u32, _: u32) -> Result<(), NvStatus> {
            panic!("policy must never write registers")
        }
    }
    fn selected() -> Selection {
        Selection::select(0x14, 0, RuntimeVariant::PfMonolithic).unwrap()
    }
    #[test]
    fn original_register_order_bit_policy_and_parent_state_updates_match() {
        for (index, c) in SOURCE_CASES.iter().enumerate() {
            let trace = Rc::new(RefCell::new(Vec::new()));
            let mut boot = Io {
                route: 1,
                values: [c.spec[6], c.spec[7], c.spec[8]],
                trace: trace.clone(),
                fail: false,
            };
            let mut interface = Io {
                route: 2,
                values: boot.values,
                trace: trace.clone(),
                fail: false,
            };
            let mut state = State {
                initialized_1728: c.spec[0] != 0,
                gpu_929: c.spec[1] as u8,
            };
            let display = if c.spec[2] != 0 {
                Some(Display {
                    disabled_190a: c.spec[3] != 0,
                    child_1a70_present: c.spec[4] != 0,
                    display_ip: c.spec[5] as u16,
                    interface: &mut interface,
                })
            } else {
                None
            };
            let value = initialize(selected(), &mut state, &mut boot, display).unwrap();
            assert_eq!(
                (value, state.gpu_929, u8::from(state.initialized_1728)),
                (c.queried, c.gpu929, c.initialized),
                "case {index}"
            );
            assert_eq!(
                trace.borrow().as_slice(),
                &c.trace[..c.count],
                "case {index}"
            );
        }
    }
    #[test]
    fn unavailable_io_binding_and_unsupported_factory_never_commit_state() {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut boot = Io {
            route: 1,
            values: [0, 0x100, 7 << 16],
            trace: trace.clone(),
            fail: false,
        };
        let mut interface = Io {
            route: 2,
            values: boot.values,
            trace: trace.clone(),
            fail: true,
        };
        let original = State {
            initialized_1728: false,
            gpu_929: 0xa5,
        };
        let mut state = original;
        assert_eq!(
            initialize(
                selected(),
                &mut state,
                &mut boot,
                Some(Display {
                    disabled_190a: false,
                    child_1a70_present: true,
                    display_ip: 9,
                    interface: &mut interface
                })
            ),
            Err(Error::Register(NvStatus(0x40)))
        );
        assert_eq!(state, original);
        // strap0 still requires capability read before any decision.
        assert_eq!(*trace.borrow(), [[1, 0x1580], [2, 0x625480]]);
        trace.borrow_mut().clear();
        assert_eq!(
            initialize(
                selected(),
                &mut state,
                &mut boot,
                Some(Display {
                    disabled_190a: false,
                    child_1a70_present: true,
                    display_ip: 64,
                    interface: &mut interface
                })
            ),
            Err(Error::UnresolvedDisplayBinding)
        );
        assert_eq!(state, original);
        assert_eq!(*trace.borrow(), [[1, 0x1580]]);
        boot.fail = true;
        assert_eq!(
            initialize(selected(), &mut state, &mut boot, None::<Display<Io>>),
            Err(Error::Register(NvStatus(0x40)))
        );
        assert_eq!(state, original);
        for runtime in [RuntimeVariant::PfKernelOnly, RuntimeVariant::Vf] {
            assert_eq!(
                Selection::select(0x14, 0, runtime),
                Err(NvStatus::NOT_SUPPORTED)
            );
        }
        assert_eq!(
            Selection::select(0x14, 1, RuntimeVariant::PfMonolithic),
            Err(NvStatus::NOT_SUPPORTED)
        );
    }
}
