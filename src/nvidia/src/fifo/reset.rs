//! Exact selected MC130 domain4 FIFO reset and its BIF/Bus children.
//! Metadata records partial failure; it never grants initialized GPU authority.
use crate::gpu::registers::RegisterIo;
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    Running,
    Failed,
    Complete,
    Recovered,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    None,
    CommandDisable,
    PmcDisable,
    ResetDelay,
    PmcRestore,
    CommandRestore,
    BusFault,
    BusInterrupt,
    BusTimeout,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub phase: Phase,
    pub step: Step,
    pub saved_command: Option<u32>,
    pub saved_pmc: Option<u32>,
    /// Actual retained OBJBUS668 software interrupt mask, not a guessed zero.
    pub bus_interrupt_mask: u32,
    /// Actual GPU96c mutation observed during this scoped operation.
    pub fifo_enabled: Option<bool>,
}
impl State {
    pub const fn new(bus_interrupt_mask: u32) -> Self {
        Self {
            phase: Phase::New,
            step: Step::None,
            saved_command: None,
            saved_pmc: None,
            bus_interrupt_mask,
            fifo_enabled: None,
        }
    }
}
/// Real OS delay/TMR180 and diagnostics owners. The supplied operation IO must
/// be reused for any timer MMIO, never recursively acquire the GPU mutex.
/// No whole reset constructor or successful-default service is delegated.
pub trait Services {
    fn set_fifo_enabled(&mut self, enabled: bool);
    fn set_bus_interrupt_mask(&mut self, mask: u32);
    fn delay_us(&mut self, microseconds: u32) -> Result<NvStatus, NvStatus>;
    fn timer_delay_ns(
        &mut self,
        io: &mut impl RegisterIo,
        nanoseconds: u32,
    ) -> Result<NvStatus, NvStatus>;
    fn report_bus_error(&mut self, address: u32, detail: u32, bit0: bool);
}
pub fn run(
    io: &mut impl RegisterIo,
    services: &mut impl Services,
    state: &mut State,
) -> Result<(), NvStatus> {
    if state.phase != Phase::New {
        return Err(NvStatus(0x40));
    }
    state.phase = Phase::Running;
    match inner(io, services, state) {
        Ok(()) => {
            state.phase = Phase::Complete;
            Ok(())
        }
        Err(error) => {
            state.phase = Phase::Failed;
            Err(error)
        }
    }
}
fn inner(
    io: &mut impl RegisterIo,
    services: &mut impl Services,
    s: &mut State,
) -> Result<(), NvStatus> {
    s.step = Step::CommandDisable;
    let command = io.read32(0x88004)?;
    s.saved_command = Some(command); // saved before first possibly-visible store
    io.write32(0x88004, command & !4)?;
    s.fifo_enabled = Some(false);
    services.set_fifo_enabled(false);
    s.step = Step::PmcDisable;
    let pmc = io.read32(0x200)?;
    s.saved_pmc = Some(pmc);
    // Domain4 only:043605 has no bits15..34 to mutate; other reset-domain
    // branches in043609 are not silently substituted into this exact path.
    io.write32(0x200, pmc & !0x100)?;
    s.step = Step::ResetDelay;
    let _executed_os_status = services.delay_us(2)?;
    let _executed_timer_status = services.timer_delay_ns(io, 0)?; // real original call even for delay0
    s.step = Step::PmcRestore;
    io.write32(0x200, ((pmc & !0x100) | 0x100) & pmc)?;
    let _executed_os_status = services.delay_us(2)?;
    s.fifo_enabled = Some(true);
    services.set_fifo_enabled(true);
    s.step = Step::CommandRestore;
    io.write32(0x88004, command)?; // selected DWORD shadow accessor; preserveW1C semantics
    s.step = Step::BusFault;
    let raw = io.read32(0x1100)?;
    if raw & 8 != 0 {
        let address = io.read32(0x9084)?;
        let detail = io.read32(0x9088)?;
        services.report_bus_error(address & 0xfffffc, detail, address & 1 != 0);
        let current = io.read32(0x1100)?;
        io.write32(0x1100, current | 8)?;
    }
    s.step = Step::BusInterrupt;
    s.bus_interrupt_mask |= 0xe;
    services.set_bus_interrupt_mask(s.bus_interrupt_mask);
    io.write32(0x1140, s.bus_interrupt_mask)?;
    s.step = Step::BusTimeout;
    let timeout = io.read32(0x9080)?;
    if timeout & 0xffe000 == 0 {
        io.write32(0x9080, (timeout & 0xff000000) | 0x2000)?;
    }
    let receive = io.read32(0x88714)?;
    let duration = ((receive >> 4 & 0x7f) + 0x80) << (receive & 0xf);
    if duration < 0x460000 && receive & 0x800 != 0 {
        io.write32(0x88714, (receive & 0xfffff800) | 0xcf)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{cell::RefCell, rc::Rc, vec::Vec};
    struct ResetCase {
        args: [u32; 5],
        ops: &'static [(u32, u32, u32)],
        cache: u32,
        flag: u8,
        delay_status: u32,
    }
    include!("reset_vectors.rs");
    type Events = Rc<RefCell<Vec<(u32, u32, u32)>>>;
    struct Io {
        args: [u32; 5],
        events: Events,
        fail: Option<usize>,
    }
    impl RegisterIo for Io {
        fn read32(&mut self, reg: u32) -> Result<u32, NvStatus> {
            if self.fail == Some(self.events.borrow().len()) {
                return Err(NvStatus(0x65));
            }
            let value = match reg {
                0x88004 => self.args[0],
                0x200 => self.args[1],
                0x1100 => self.args[2],
                0x88714 => self.args[3],
                0x9080 => {
                    if self.args[4] == 0 {
                        0x11000000
                    } else {
                        0x201000
                    }
                }
                0x9084 => 0x12345,
                0x9088 => 0x67890,
                _ => panic!("unexpected register"),
            };
            self.events.borrow_mut().push((0, reg, value));
            Ok(value)
        }
        fn write32(&mut self, reg: u32, value: u32) -> Result<(), NvStatus> {
            // A rejected write is still possibly visible to real hardware.
            if self.fail == Some(self.events.borrow().len()) {
                return Err(NvStatus(0x65));
            }
            self.events.borrow_mut().push((1, reg, value));
            Ok(())
        }
    }
    struct S {
        events: Events,
        fail: Option<usize>,
        diagnostics: usize,
        executed: NvStatus,
    }
    impl Services for S {
        fn set_fifo_enabled(&mut self, enabled: bool) {
            self.events.borrow_mut().push((4, 0, u32::from(enabled)));
        }
        fn set_bus_interrupt_mask(&mut self, mask: u32) {
            self.events.borrow_mut().push((4, 1, mask));
        }
        fn delay_us(&mut self, value: u32) -> Result<NvStatus, NvStatus> {
            if self.fail == Some(self.events.borrow().len()) {
                return Err(NvStatus(0x65));
            }
            self.events.borrow_mut().push((2, value, 0));
            Ok(self.executed)
        }
        fn timer_delay_ns(
            &mut self,
            _: &mut impl RegisterIo,
            value: u32,
        ) -> Result<NvStatus, NvStatus> {
            if self.fail == Some(self.events.borrow().len()) {
                return Err(NvStatus(0x65));
            }
            self.events.borrow_mut().push((3, value, 0));
            Ok(self.executed)
        }
        fn report_bus_error(&mut self, address: u32, detail: u32, bit0: bool) {
            assert_eq!((address, detail, bit0), (0x12344, 0x67890, true));
            self.diagnostics += 1;
        }
    }
    #[test]
    fn whole_original_mc_domain4_and_real_selected_bif_bus_children_match() {
        for case in RESET_CASES {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut io = Io {
                args: case.args,
                events: events.clone(),
                fail: None,
            };
            let mut services = S {
                events: events.clone(),
                fail: None,
                diagnostics: 0,
                executed: NvStatus(case.delay_status),
            };
            let mut state = State::new(case.args[4]);
            run(&mut io, &mut services, &mut state).unwrap();
            assert_eq!(&*events.borrow(), case.ops);
            assert_eq!(state.phase, Phase::Complete);
            assert_eq!(state.bus_interrupt_mask, case.cache);
            assert_eq!(u8::from(state.fifo_enabled.unwrap()), case.flag);
            assert_eq!(services.diagnostics, usize::from(case.args[2] & 8 != 0));
        }
    }
    #[test]
    fn every_mmio_delay_failure_retains_saved_state_and_refuses_restart() {
        let case = &RESET_CASES[RESET_CASES.len() - 1];
        for failure in (0..case.ops.len()).filter(|&i| case.ops[i].0 != 4) {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut io = Io {
                args: case.args,
                events: events.clone(),
                fail: Some(failure),
            };
            let mut services = S {
                events: events.clone(),
                fail: Some(failure),
                diagnostics: 0,
                executed: NvStatus(case.delay_status),
            };
            let mut state = State::new(case.args[4]);
            assert_eq!(run(&mut io, &mut services, &mut state), Err(NvStatus(0x65)));
            assert_eq!(state.phase, Phase::Failed);
            assert_eq!(events.borrow().len(), failure);
            if failure >= 1 {
                assert_eq!(state.saved_command, Some(case.args[0]));
            }
            if failure >= 4 {
                assert_eq!(state.saved_pmc, Some(case.args[1]));
            }
            assert_eq!(run(&mut io, &mut services, &mut state), Err(NvStatus(0x40)));
        }
    }
}
