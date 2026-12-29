//! Synthetic 621.01 startup. Every operations script is consumed in order.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::{
    gsp_boot::{launch::*, *},
    MmioAccess,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
};

const LO: u32 = NV_PGSP_FALCON_MAILBOX0;
const HI: u32 = NV_PGSP_FALCON_MAILBOX1;
const HW: u32 = NV_PGSP_FALCON_HWCFG2;
const LOCK: u32 = FALCON_HWCFG2_RISCV_BR_PRIV_LOCKDOWN;
const ARG: u64 = 0x7890_0000_1234_0000;
const LOW: u32 = ARG as u32;
const HIGH: u32 = (ARG >> 32) as u32;
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
enum Step {
    Read(u32, u32),
    Write(u32, u32),
    Packet,
    Translate,
    Report(Observation),
    Collect,
}
use Step::*;

struct Bus(RefCell<VecDeque<Step>>);
impl Bus {
    fn next(&self) -> Step {
        self.0
            .borrow_mut()
            .pop_front()
            .expect("unexpected operation")
    }
    fn done(&self) {
        assert!(self.0.borrow().is_empty(), "{:?}", self.0)
    }
}
impl MmioAccess for &Bus {
    fn read32(&self, r: u32) -> u32 {
        let step = self.next();
        if let Read(a, v) = step {
            assert_eq!(a, r);
            v
        } else {
            panic!("unexpected read {r:x}, wanted {step:?}")
        }
    }
    fn write32(&mut self, r: u32, v: u32) {
        assert_eq!(self.next(), Write(r, v));
    }
}
struct Driver<'a>(&'a Bus, Result<(), NvStatus>);
impl Services<&Bus> for Driver<'_> {
    fn submit(&mut self, _: &mut &Bus) -> Result<(), NvStatus> {
        assert_eq!(self.0.next(), Packet);
        self.1
    }
    fn translate_arguments(&self) -> u64 {
        assert_eq!(self.0.next(), Translate);
        ARG
    }
    fn observe(&mut self, o: Observation) {
        assert_eq!(self.0.next(), Report(o))
    }
    fn collect_error(&mut self, _: &mut &Bus) {
        assert_eq!(self.0.next(), Collect)
    }
}
#[derive(Default)]
struct Tick {
    now: u64,
    increment: u64,
    checks: VecDeque<Check>,
}
impl Clock for Tick {
    fn increment_ns(&mut self) -> u64 {
        self.increment
    }
    fn now_ns(&mut self) -> u64 {
        let before = self.now;
        self.now = self.now.wrapping_add(1);
        before
    }
    fn check(&mut self) -> Check {
        self.checks
            .pop_front()
            .unwrap_or(Check::Unavailable(NvStatus(0x40)))
    }
    fn pause(&mut self) {}
}

fn run(
    operations: &[Step],
    reported: &AtomicBool,
    submitted: Result<(), NvStatus>,
) -> Result<(), NvStatus> {
    let bus = Bus(RefCell::new(
        [Write(FMC_ERROR, 0), Packet]
            .into_iter()
            .chain(operations.iter().copied())
            .collect(),
    ));
    let config = Launch {
        os_word: 0x9876,
        interval_ns: 1,
        collect_on_timeout: true,
        reported,
    };
    let result = config.execute(
        &mut &bus,
        &mut Tick::default(),
        &mut Driver(&bus, submitted),
    );
    bus.done();
    result
}

#[test]
fn native_timer_caps_and_clock_selection() {
    assert_eq!(native_interval(None, None), 1_800_000);
    assert_eq!(native_interval(Some(1), None), 1_800_000);
    assert_eq!(native_interval(None, Some(90)), 4_000_000);
    assert_eq!(native_interval(Some(0), Some(90)), 90_000_000);
    assert_eq!(native_interval(Some(6), Some(90)), 5_000_000);
    assert_eq!(native_interval(Some(1), Some(0)), 2_000_000);
    assert_eq!(
        native_interval(Some(0), Some(u32::MAX)),
        0u32.wrapping_sub(1_000_000)
    );
    let cfg = TimerConfig::new(1_800_000, true, false);
    assert_eq!(
        (cfg.raw_us, cfg.scaled_us, cfg.scale, cfg.mode),
        (1_800_000, 108_000_000, 60, 16)
    );
    assert_eq!(cfg.tick_interval_ns(true), None);
    let forced = TimerConfig::new(1_800_000, true, true);
    assert_eq!(forced.tick_interval_ns(true), Some(1_080_000_000_000));
    assert_eq!(
        TimerConfig::new(1_800_000, false, false).tick_interval_ns(false),
        Some(1_800_000_000)
    );
}

#[test]
fn deadlines_include_a_tick_and_one_last_observation() {
    let mut clock = Tick {
        increment: 1,
        ..Tick::default()
    };
    let mut n = 0;
    assert_eq!(
        wait(&mut clock, 1, || {
            n += 1;
            n == 3
        }),
        Ok(())
    );
    assert_eq!((n, clock.now), (3, 3));
    clock.checks.extend([Check::Supervised, Check::Expired]);
    n = 0;
    assert_eq!(
        wait(&mut clock, 100, || {
            n += 1;
            false
        }),
        Err(NvStatus::TIMEOUT)
    );
    assert_eq!((n, clock.now), (3, 4));
}

#[test]
fn argument_handoff_then_fresh_zero_and_active() {
    let steps = [
        Read(FMC_ERROR, 0),
        Read(HW, 0xbadf_4181),
        Read(FMC_ERROR, 0),
        Read(HW, LOCK),
        Read(LO, LOW),
        Translate,
        Read(HI, HIGH),
        Read(LO, LOW),
        Translate,
        Read(HI, HIGH + 1),
        Read(HW, LOCK),
        Read(FMC_ERROR, 0),
        Read(LO, 0),
        Write(NV_PGSP_FALCON_OS, 0x9876),
        Read(NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_ACTIVE),
    ];
    assert_eq!(run(&steps, &AtomicBool::new(false), Ok(())), Ok(()));
}

#[test]
fn no_grace_on_error_or_inactive_engine() {
    let latch = AtomicBool::new(false);
    assert_eq!(
        run(&[], &latch, Err(NvStatus::INVALID_ARGUMENT)),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    let pre = [
        Read(FMC_ERROR, 0),
        Read(HW, 1),
        Read(LO, 7),
        Translate,
        Read(HW, LOCK),
        Read(FMC_ERROR, 0),
    ];
    for last in [
        vec![Read(LO, 13), Report(Observation::Mailbox(13))],
        vec![
            Read(LO, 0),
            Write(NV_PGSP_FALCON_OS, 0x9876),
            Read(NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_HALTED),
            Read(FMC_ERROR, 22),
            Report(Observation::Scratch(22)),
        ],
        vec![
            Read(LO, 0),
            Write(NV_PGSP_FALCON_OS, 0x9876),
            Read(NV_PGSP_RISCV_CPUCTL, u32::MAX),
            Read(FMC_ERROR, 23),
            Report(Observation::Scratch(23)),
        ],
    ] {
        let mut steps = pre.to_vec();
        steps.extend(last);
        assert_eq!(run(&steps, &latch, Ok(())), Err(NvStatus(0x55)));
    }
}

#[test]
fn scratch_report_latches_but_final_error_is_resampled() {
    let latch = AtomicBool::new(false);
    let mut steps = vec![
        Read(FMC_ERROR, 1),
        Read(FMC_ERROR, 2),
        Report(Observation::Scratch(2)),
        Read(HW, 1),
        Read(LO, 0),
        Read(HW, 1),
        Read(FMC_ERROR, 4),
        Read(FMC_ERROR, 6),
        Report(Observation::Scratch(6)),
    ];
    assert_eq!(run(&steps, &latch, Ok(())), Err(NvStatus(0x55)));
    assert!(latch.load(Ordering::Relaxed));
    steps.drain(1..3);
    assert_eq!(run(&steps, &latch, Ok(())), Err(NvStatus(0x55)));
}

#[test]
fn timeout_context_depends_on_stage() {
    let start = [Read(FMC_ERROR, 0), Read(HW, 0)];
    let report = [Read(FMC_ERROR, 8), Report(Observation::Scratch(8)), Collect];
    let latch = AtomicBool::new(false);
    assert_eq!(
        run(
            &[start.as_slice(), &start, &report].concat(),
            &latch,
            Ok(())
        ),
        Err(NvStatus::TIMEOUT)
    );
    let steps = [
        Read(FMC_ERROR, 0),
        Read(HW, 1),
        Read(LO, 0),
        Read(HW, LOCK),
        Read(LO, 0),
        Read(HW, LOCK),
        Read(FMC_ERROR, 8),
        Report(Observation::Scratch(8)),
        Collect,
        Read(LO, 42),
        Read(HI, 73),
        Report(Observation::TimedOut { low: 42, high: 73 }),
    ];
    assert_eq!(run(&steps, &latch, Ok(())), Err(NvStatus::TIMEOUT));
}

#[test]
fn explicit_elapsed_and_missing_supervisor_have_different_final_samples() {
    let mut clock = Tick::default();
    let mut n = 0;
    let explicit = Deadline::start(&mut clock, 50);
    assert_eq!(
        explicit.poll_explicit(&mut clock, || {
            n += 1;
            false
        }),
        Err(NvStatus(0x40))
    );
    assert_eq!(n, 1);
    clock.checks.push_back(Check::Supervised);
    let immediate = Deadline::start(&mut clock, 1);
    assert_eq!(
        immediate.poll_explicit(&mut clock, || {
            n += 1;
            n == 3
        }),
        Ok(())
    );
    assert_eq!(clock.checks.len(), 1);
    let fallback = Deadline::start(&mut clock, 0);
    assert_eq!(
        fallback.poll(&mut clock, || {
            n += 1;
            false
        }),
        Err(NvStatus::TIMEOUT)
    );
    assert_eq!(n, 6);
}
