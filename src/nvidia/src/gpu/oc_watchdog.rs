//! Safety watchdog for settings away from their default (`docs/OVERCLOCK_DESIGN.md` 4.1).
//!
//! A pure state machine: the caller samples the sensors every [`PERIOD_MS`], calls
//! [`Watchdog::tick`], carries out the one action it returns and reports how that went with
//! [`Watchdog::result`]. Nothing here touches hardware, and nothing here can switch the
//! firmware's own thermal protection off.
//!
//! - **Back off**: restore every control to its default; the workload continues.
//! - **Stop load**: steps 1 to 5 of the design, in order, each bounded.
//! - A reading that is missing for [`SENSOR_LOST_MS`] counts as too hot.
//! - A stop that ends in step 5 without having restored the defaults restores them there.
//! - A back off ends, and a stop resumes, only [`HYSTERESIS_MC`] below the back off
//!   threshold, on a tick that has a reading, and with no fault, power or fan condition
//!   standing. A back off lasts at least [`MIN_BACK_OFF_MS`] (`Limits::hold_ms`), a stop at
//!   least [`MIN_STOP_MS`]. Nothing resumes after step 5.

/// Sampling period.
pub const PERIOD_MS: u64 = 100;
/// A sensor without a reading for this long is lost.
pub const SENSOR_LOST_MS: u64 = 500;
/// After a back off the temperature is compared once, this much later.
pub const RISING_CHECK_MS: u64 = 2_000;
/// "Still rising" means at least this much above the temperature at the back off.
pub const RISING_MARGIN_MC: i32 = 1_000;
/// Bound of a step that reports [`StepResult::Pending`] (step 2, and a restore).
pub const STEP_BOUND_MS: u64 = 1_000;
/// With the load gone, the temperature must be below the stop threshold this much later.
pub const COOL_CHECK_MS: u64 = 5_000;
/// Power above the applied limit by more than [`POWER_OVER_PERCENT`] for this long backs off.
pub const POWER_OVER_MS: u64 = 1_000;
pub const POWER_OVER_PERCENT: u64 = 5;
/// A back off ends, and a stop resumes, only this far below the back off threshold.
/// Measured on the RTX 5090 without it: two back offs for one crossing of the threshold.
pub const HYSTERESIS_MC: i32 = 3_000;
/// Submissions stay refused at least this long after the load was taken off. Measured on
/// the RTX 5090 without it: the sensor fell 9 C within 100 ms of the load going away and the
/// stop lasted about 200 ms.
pub const MIN_STOP_MS: u64 = 5_000;

/// A back off is held at least this long, however fast the sensor falls. Measured on the
/// RTX 5090 with the hysteresis alone (build 20.0.16.2626): a bursty compute load moved the
/// sensor 4 to 6 C inside 2 s (55.4, 49.0, 55.2, 51.5 ...) and gave 4 back offs with 4
/// restores in 6.3 s. The hold delays only the return to watching: the stop threshold, the
/// "still rising" comparison and a lost sensor act during it as before.
pub const MIN_BACK_OFF_MS: u64 = 10_000;
/// Bounds of a test override of the hold: never shorter than the "still rising" comparison,
/// which has to happen before a back off can end.
pub const HOLD_MIN_MS: u64 = RISING_CHECK_MS;
pub const HOLD_MAX_MS: u64 = 60_000;

/// Thresholds in millidegrees Celsius, and the minimum time a back off is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub back_off_mc: i32,
    pub stop_mc: i32,
    pub hold_ms: u64,
}

impl Limits {
    pub const DEFAULT: Self = Self {
        back_off_mc: 83_000,
        stop_mc: 87_000,
        hold_ms: MIN_BACK_OFF_MS,
    };

    /// The defaults, lowered to the given whole degrees where given. A threshold can be made
    /// stricter only: a value above the default, or zero, leaves the default. The back off
    /// threshold never exceeds the stop threshold.
    pub fn stricter(back_off_c: Option<u32>, stop_c: Option<u32>) -> Self {
        let lower = |default_mc: i32, c: Option<u32>| match c {
            Some(c) if c >= 1 && (c as i64) * 1000 < i64::from(default_mc) => c as i32 * 1000,
            _ => default_mc,
        };
        let stop_mc = lower(Self::DEFAULT.stop_mc, stop_c);
        Self {
            back_off_mc: lower(Self::DEFAULT.back_off_mc, back_off_c).min(stop_mc),
            stop_mc,
            hold_ms: Self::DEFAULT.hold_ms,
        }
    }

    /// The same thresholds with the hold of a back off replaced, for tests: a value of
    /// zero or none leaves it, any other is kept inside [`HOLD_MIN_MS`]..=[`HOLD_MAX_MS`].
    pub fn with_hold_ms(self, hold_ms: Option<u32>) -> Self {
        match hold_ms {
            Some(ms) if ms != 0 => Self {
                hold_ms: u64::from(ms).clamp(HOLD_MIN_MS, HOLD_MAX_MS),
                ..self
            },
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// No setting is away from its default.
    Idle = 0,
    Watching = 1,
    /// Defaults restored, workload running.
    BackedOff = 2,
    /// Stop load step 1: refuse new submissions, discard queued ones.
    Blocking = 3,
    /// Step 2: disable and preempt every channel that owns work.
    Preempting = 4,
    /// Step 3: adapter-wide reset.
    AdapterReset = 5,
    /// Step 4: bus-level reset.
    BusReset = 6,
    /// The load is gone and submissions stay refused until the GPU has cooled.
    Stopped = 7,
    /// Step 5: the state of the GPU is not known. Final until the driver restarts.
    Unknown = 8,
}

/// Why the last back off, stop or step 5 happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    None = 0,
    Temperature = 1,
    Power = 2,
    Fan = 3,
    /// Timeout reset or firmware GPU exception.
    Fault = 4,
    SensorLost = 5,
    StillRising = 6,
    RestoreFailed = 7,
    /// Still at the stop threshold [`COOL_CHECK_MS`] after the load was taken off.
    StillHot = 8,
    /// Neither the channels nor a reset stopped the load.
    ResetFailed = 9,
}

/// What the caller has to do now. At most one per tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    None = 0,
    /// Restore every control to its default ([`restore_defaults`]).
    RestoreDefaults = 1,
    BlockSubmissions = 2,
    PreemptChannels = 3,
    AdapterReset = 4,
    BusReset = 5,
    /// Record that only the firmware's protection remains. Submissions stay refused.
    DeclareUnknown = 6,
    /// Accept submissions again.
    Resume = 7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepResult {
    Done,
    /// Not finished; the watchdog asks again until the step's bound.
    Pending,
    Failed,
    /// The driver has no such operation.
    NotAvailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Power {
    pub drawn_mw: u32,
    pub limit_mw: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fan {
    pub commanded_percent: u32,
    pub rpm: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub now_ms: u64,
    /// Any setting is away from its default.
    pub armed: bool,
    /// GPU temperature of this sample; `None` when it is missing or was not plausible.
    pub temp_mc: Option<i32>,
    pub power: Option<Power>,
    pub fan: Option<Fan>,
    /// A timeout reset or a firmware GPU exception since the last tick.
    pub fault: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watchdog {
    limits: Limits,
    state: State,
    reason: Reason,
    /// Last valid temperature and when a reading was first missing since.
    last_temp_mc: Option<i32>,
    missing_since: Option<u64>,
    power_over_since: Option<u64>,
    /// Back off: when, and the temperature then.
    backed_off_at: u64,
    backed_off_temp_mc: Option<i32>,
    rising_checked: bool,
    /// The defaults were restored (or the attempt is over) in this excursion.
    restored: bool,
    restore_failed: bool,
    /// Start of the step that is being repeated.
    step_since: Option<u64>,
    stopped_at: u64,
    cool_checked: bool,
    declared: bool,
    deepest_step: u8,
    back_offs: u32,
    stops: u32,
}

impl Watchdog {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            state: State::Idle,
            reason: Reason::None,
            last_temp_mc: None,
            missing_since: None,
            power_over_since: None,
            backed_off_at: 0,
            backed_off_temp_mc: None,
            rising_checked: false,
            restored: false,
            restore_failed: false,
            step_since: None,
            stopped_at: 0,
            cool_checked: false,
            declared: false,
            deepest_step: 0,
            back_offs: 0,
            stops: 0,
        }
    }

    pub const fn state(&self) -> State {
        self.state
    }
    pub const fn reason(&self) -> Reason {
        self.reason
    }
    pub const fn limits(&self) -> Limits {
        self.limits
    }
    /// Deepest step of the last stop (1 to 5), 0 before any.
    pub const fn deepest_step(&self) -> u8 {
        self.deepest_step
    }
    pub const fn back_offs(&self) -> u32 {
        self.back_offs
    }
    pub const fn stops(&self) -> u32 {
        self.stops
    }
    pub const fn restore_failed(&self) -> bool {
        self.restore_failed
    }
    /// Whether the caller has to keep sampling: always, except with nothing to watch.
    pub const fn active(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    /// The temperature the decisions use: the last valid reading until the sensor is lost.
    fn temp(&self, now_ms: u64) -> Option<i32> {
        match self.missing_since {
            Some(since) if now_ms.saturating_sub(since) >= SENSOR_LOST_MS => None,
            _ => self.last_temp_mc,
        }
    }

    fn begin_stop(&mut self, reason: Reason) -> Action {
        self.state = State::Blocking;
        self.reason = reason;
        self.stops = self.stops.saturating_add(1);
        self.deepest_step = 1;
        self.step_since = None;
        Action::BlockSubmissions
    }

    fn enter_stopped(&mut self, now_ms: u64) {
        self.state = State::Stopped;
        self.stopped_at = now_ms;
        self.cool_checked = false;
        self.step_since = None;
    }

    fn enter_unknown(&mut self, reason: Reason) {
        self.state = State::Unknown;
        self.reason = reason;
        self.deepest_step = 5;
        self.declared = false;
        self.step_since = None;
    }

    fn watch(&mut self, armed: bool) {
        self.state = if armed { State::Watching } else { State::Idle };
        self.restored = false;
        self.restore_failed = false;
        self.step_since = None;
        self.power_over_since = None;
    }

    /// One sample. Returns the action to carry out before the next tick.
    pub fn tick(&mut self, input: &Input) -> Action {
        let now = input.now_ms;
        match input.temp_mc {
            Some(mc) => {
                self.last_temp_mc = Some(mc);
                self.missing_since = None;
            }
            None => {
                self.missing_since.get_or_insert(now);
            }
        }
        let temp = self.temp(now);
        let at_stop = temp.is_some_and(|mc| mc >= self.limits.stop_mc);
        let power_over = input.power.is_some_and(|p| {
            u64::from(p.drawn_mw) * 100 > u64::from(p.limit_mw) * (100 + POWER_OVER_PERCENT)
        });
        let fan_stalled = input
            .fan
            .is_some_and(|f| f.commanded_percent > 0 && f.rpm == 0);
        // Cool enough to go back to watching: a reading of THIS tick (a missing reading
        // counts as too hot), the hysteresis below the back off threshold, and nothing
        // else that would back off again at once.
        let clear = input
            .temp_mc
            .is_some_and(|mc| mc < self.limits.back_off_mc.saturating_sub(HYSTERESIS_MC))
            && !input.fault
            && !power_over
            && !fan_stalled;
        match self.state {
            State::Idle => {
                if input.armed {
                    self.watch(true);
                }
                Action::None
            }
            State::Watching => {
                if !input.armed {
                    self.watch(false);
                    return Action::None;
                }
                if at_stop {
                    return self.begin_stop(Reason::Temperature);
                }
                if power_over {
                    self.power_over_since.get_or_insert(now);
                } else {
                    self.power_over_since = None;
                }
                let lost = self
                    .missing_since
                    .is_some_and(|since| now.saturating_sub(since) >= SENSOR_LOST_MS);
                let reason = if lost {
                    Reason::SensorLost
                } else if temp.is_some_and(|mc| mc >= self.limits.back_off_mc) {
                    Reason::Temperature
                } else if input.fault {
                    Reason::Fault
                } else if self
                    .power_over_since
                    .is_some_and(|since| now.saturating_sub(since) >= POWER_OVER_MS)
                {
                    Reason::Power
                } else if fan_stalled {
                    Reason::Fan
                } else {
                    return Action::None;
                };
                self.state = State::BackedOff;
                self.reason = reason;
                self.back_offs = self.back_offs.saturating_add(1);
                self.backed_off_at = now;
                self.backed_off_temp_mc = temp;
                self.rising_checked = false;
                self.restored = false;
                self.restore_failed = false;
                self.step_since = Some(now);
                Action::RestoreDefaults
            }
            State::BackedOff => {
                if at_stop {
                    return self.begin_stop(Reason::Temperature);
                }
                if !self.restored {
                    return Action::RestoreDefaults;
                }
                if !self.rising_checked && now.saturating_sub(self.backed_off_at) >= RISING_CHECK_MS
                {
                    self.rising_checked = true;
                    let rising = match (temp, self.backed_off_temp_mc) {
                        (None, _) => true,
                        (Some(mc), Some(then)) => mc >= then.saturating_add(RISING_MARGIN_MC),
                        (Some(mc), None) => mc >= self.limits.back_off_mc,
                    };
                    if rising {
                        let reason = if temp.is_none() {
                            Reason::SensorLost
                        } else {
                            Reason::StillRising
                        };
                        return self.begin_stop(reason);
                    }
                }
                // Readings can stop at any time, not only at the comparison:
                // a backed-off load without a temperature is taken off.
                if self.rising_checked && temp.is_none() {
                    return self.begin_stop(Reason::SensorLost);
                }
                // A standing fault, power or fan condition keeps the back off: one back
                // off for as long as it is reported, not one every hold time. A sensor
                // that falls fast does not end it before the hold either.
                if self.rising_checked
                    && clear
                    && now.saturating_sub(self.backed_off_at) >= self.limits.hold_ms
                {
                    self.watch(input.armed);
                }
                Action::None
            }
            State::Blocking => Action::BlockSubmissions,
            State::Preempting => {
                self.step_since.get_or_insert(now);
                Action::PreemptChannels
            }
            State::AdapterReset => Action::AdapterReset,
            State::BusReset => Action::BusReset,
            State::Stopped => {
                if !self.restored {
                    self.step_since.get_or_insert(now);
                    return Action::RestoreDefaults;
                }
                if !self.cool_checked && now.saturating_sub(self.stopped_at) >= COOL_CHECK_MS {
                    self.cool_checked = true;
                    if temp.is_none_or(|mc| mc >= self.limits.stop_mc) {
                        self.enter_unknown(Reason::StillHot);
                        self.declared = true;
                        return Action::DeclareUnknown;
                    }
                }
                if !self.restore_failed
                    && clear
                    && now.saturating_sub(self.stopped_at) >= MIN_STOP_MS
                {
                    self.watch(input.armed);
                    return Action::Resume;
                }
                Action::None
            }
            State::Unknown => {
                if !self.declared {
                    self.declared = true;
                    Action::DeclareUnknown
                } else if !self.restored {
                    // A stop that began at the stop threshold, or whose steps failed,
                    // never came through `Stopped`: the raised settings are still in
                    // place while the load cannot be confirmed gone. Take them back.
                    self.step_since.get_or_insert(now);
                    Action::RestoreDefaults
                } else {
                    Action::None
                }
            }
        }
    }

    /// How the action of the last tick went.
    pub fn result(&mut self, action: Action, result: StepResult, now_ms: u64) {
        let overdue = self
            .step_since
            .is_some_and(|since| now_ms.saturating_sub(since) >= STEP_BOUND_MS);
        match (self.state, action) {
            (State::BackedOff, Action::RestoreDefaults) => match result {
                StepResult::Done | StepResult::NotAvailable => self.restored = true,
                StepResult::Pending if !overdue => {}
                StepResult::Pending | StepResult::Failed => {
                    // The settings may still be raised: take the load off.
                    self.restored = true;
                    self.restore_failed = true;
                    let _ = self.begin_stop(Reason::RestoreFailed);
                }
            },
            (State::Blocking, Action::BlockSubmissions) => {
                self.state = State::Preempting;
                self.deepest_step = 2;
                self.step_since = None;
            }
            (State::Preempting, Action::PreemptChannels) => match result {
                StepResult::Done => self.enter_stopped(now_ms),
                StepResult::Pending if !overdue => {}
                _ => {
                    self.state = State::AdapterReset;
                    self.deepest_step = 3;
                    self.step_since = None;
                }
            },
            (State::AdapterReset, Action::AdapterReset) => match result {
                StepResult::Done => self.enter_stopped(now_ms),
                _ => {
                    self.state = State::BusReset;
                    self.deepest_step = 4;
                }
            },
            (State::BusReset, Action::BusReset) => match result {
                StepResult::Done => self.enter_stopped(now_ms),
                _ => self.enter_unknown(Reason::ResetFailed),
            },
            (State::Unknown, Action::RestoreDefaults) => match result {
                StepResult::Done | StepResult::NotAvailable => {
                    self.restored = true;
                    self.step_since = None;
                }
                StepResult::Pending if !overdue => {}
                StepResult::Pending | StepResult::Failed => {
                    self.restored = true;
                    self.restore_failed = true;
                    self.step_since = None;
                }
            },
            (State::Stopped, Action::RestoreDefaults) => match result {
                StepResult::Done | StepResult::NotAvailable => {
                    self.restored = true;
                    self.restore_failed = false;
                    self.step_since = None;
                }
                StepResult::Pending if !overdue => {}
                StepResult::Pending | StepResult::Failed => {
                    // Submissions stay refused: this state is left only with the defaults back.
                    self.restored = true;
                    self.restore_failed = true;
                    self.step_since = None;
                }
            },
            _ => {}
        }
    }
}

/// The controls a restore covers, in the order they are restored: what adds heat first, the
/// fan last, so that it keeps its commanded speed until everything else is back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Control {
    Clocks = 0,
    Voltage = 1,
    PowerLimit = 2,
    Fan = 3,
}

pub const RESTORE_ORDER: [Control; 4] = [
    Control::Clocks,
    Control::Voltage,
    Control::PowerLimit,
    Control::Fan,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Restored {
    /// The control was already at its default, or the driver cannot move it.
    NothingToRestore = 0,
    Done = 1,
    Failed = 2,
}

/// Restores every control in [`RESTORE_ORDER`]. A failure does not stop the others.
/// Returns the outcome per control, indexed by [`Control`], and the step result for
/// [`Watchdog::result`].
pub fn restore_defaults(
    mut restore: impl FnMut(Control) -> Restored,
) -> ([Restored; 4], StepResult) {
    let mut outcome = [Restored::NothingToRestore; 4];
    let mut result = StepResult::Done;
    for control in RESTORE_ORDER {
        let restored = restore(control);
        outcome[control as usize] = restored;
        if restored == Restored::Failed {
            result = StepResult::Failed;
        }
    }
    (outcome, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    const L: Limits = Limits::DEFAULT;

    fn at(now_ms: u64, temp_c: i32) -> Input {
        Input {
            now_ms,
            armed: true,
            temp_mc: Some(temp_c * 1000),
            power: None,
            fan: None,
            fault: false,
        }
    }

    fn missing(now_ms: u64) -> Input {
        Input {
            temp_mc: None,
            ..at(now_ms, 0)
        }
    }

    /// A watchdog in `Watching` at 60 C, time 0.
    fn watching() -> Watchdog {
        let mut w = Watchdog::new(L);
        assert_eq!(w.tick(&at(0, 60)), Action::None);
        assert_eq!(w.state(), State::Watching);
        w
    }

    /// Backed off at `now` with the restore done.
    fn backed_off(now: u64, temp_c: i32) -> Watchdog {
        let mut w = watching();
        assert_eq!(w.tick(&at(now, temp_c)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, now);
        assert_eq!(w.state(), State::BackedOff);
        w
    }

    /// Runs a stop to the step that reports `results[i]` for step 2, 3 and 4.
    fn stop(w: &mut Watchdog, now: u64, results: [StepResult; 3]) -> Vec<Action> {
        let mut seen = vec![];
        let mut t = now;
        for _ in 0..8 {
            let action = w.tick(&at(t, 90));
            seen.push(action);
            let result = match action {
                Action::PreemptChannels => results[0],
                Action::AdapterReset => results[1],
                Action::BusReset => results[2],
                Action::None | Action::DeclareUnknown | Action::Resume => break,
                _ => StepResult::Done,
            };
            w.result(action, result, t);
            t += PERIOD_MS;
        }
        seen
    }

    #[test]
    fn idle_until_armed_and_idle_again_when_disarmed() {
        let mut w = Watchdog::new(L);
        let mut cold = at(0, 95);
        cold.armed = false;
        // Not armed: nothing is watched, whatever the temperature.
        assert_eq!(w.tick(&cold), Action::None);
        assert_eq!(w.state(), State::Idle);
        assert!(!w.active());
        assert_eq!(w.tick(&at(100, 60)), Action::None);
        assert_eq!(w.state(), State::Watching);
        assert!(w.active());
        let mut off = at(200, 60);
        off.armed = false;
        assert_eq!(w.tick(&off), Action::None);
        assert_eq!(w.state(), State::Idle);
    }

    #[test]
    fn back_off_at_the_threshold_and_not_below() {
        let mut w = watching();
        let mut below = at(100, 0);
        below.temp_mc = Some(82_999);
        assert_eq!(w.tick(&below), Action::None);
        assert_eq!(w.state(), State::Watching);
        assert_eq!(w.tick(&at(200, 83)), Action::RestoreDefaults);
        assert_eq!(
            (w.state(), w.reason()),
            (State::BackedOff, Reason::Temperature)
        );
        assert_eq!(w.back_offs(), 1);
    }

    #[test]
    fn stop_at_the_threshold_without_a_back_off_first() {
        let mut w = watching();
        assert_eq!(w.tick(&at(100, 87)), Action::BlockSubmissions);
        assert_eq!(
            (w.state(), w.reason()),
            (State::Blocking, Reason::Temperature)
        );
        assert_eq!((w.stops(), w.back_offs(), w.deepest_step()), (1, 0, 1));
    }

    #[test]
    fn back_off_returns_to_watching_only_below_the_threshold_after_the_check() {
        let mut w = backed_off(100, 84);
        // Below the threshold at once, but the comparison has not happened yet.
        assert_eq!(w.tick(&at(200, 70)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // Not rising, still at the threshold: stays backed off.
        assert_eq!(w.tick(&at(2100, 84)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(2200, 83)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // Below the threshold but inside the hysteresis: still backed off.
        assert_eq!(w.tick(&at(2300, 82)), Action::None);
        assert_eq!(w.tick(&at(2400, 80)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // Below the hysteresis, but the back off is younger than its hold.
        assert_eq!(w.tick(&at(2500, 79)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(100 + MIN_BACK_OFF_MS - 100, 79)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(100 + MIN_BACK_OFF_MS, 79)), Action::None);
        assert_eq!(w.state(), State::Watching);
        // A new excursion backs off again.
        assert_eq!(
            w.tick(&at(200 + MIN_BACK_OFF_MS, 83)),
            Action::RestoreDefaults
        );
        assert_eq!(w.back_offs(), 2);
    }

    #[test]
    fn a_bursty_load_backs_off_once_inside_the_hold() {
        // Measured on the RTX 5090 with the hysteresis alone (threshold 55 C): readings
        // 55.4, 49.0, 55.2, 51.5, 55.6, 52.0, 55.1 gave 4 back offs in 6.3 s.
        let limits = Limits::stricter(Some(55), Some(60));
        let mut w = Watchdog::new(limits);
        w.tick(&at(0, 40));
        let mut restores = 0;
        let readings = [55_386, 48_968, 55_242, 51_535, 55_648, 51_972, 55_125];
        for (i, mc) in readings.into_iter().enumerate() {
            let now = 1000 + i as u64 * 1000;
            let mut input = at(now, 0);
            input.temp_mc = Some(mc);
            let action = w.tick(&input);
            if action == Action::RestoreDefaults {
                restores += 1;
                w.result(action, StepResult::Done, now);
            } else {
                assert_eq!(action, Action::None);
            }
            assert_eq!(w.state(), State::BackedOff);
        }
        assert_eq!((w.back_offs(), restores, w.stops()), (1, 1, 0));
        // Cool after the hold: watching again, and the next crossing is a new back off.
        assert_eq!(w.tick(&at(1000 + MIN_BACK_OFF_MS, 45)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn the_hold_does_not_delay_a_stop() {
        // Still rising at the comparison, inside the hold.
        let mut w = backed_off(100, 83);
        assert_eq!(w.tick(&at(2100, 84)), Action::BlockSubmissions);
        assert_eq!(w.reason(), Reason::StillRising);
        // The stop threshold, inside the hold and after a cool reading.
        let mut w = backed_off(100, 83);
        assert_eq!(w.tick(&at(2100, 70)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(5000, 87)), Action::BlockSubmissions);
        assert_eq!(w.reason(), Reason::Temperature);
        // Readings lost inside the hold.
        let mut w = backed_off(100, 83);
        assert_eq!(w.tick(&at(2100, 70)), Action::None);
        w.tick(&missing(3000));
        assert_eq!(w.tick(&missing(3500)), Action::BlockSubmissions);
        assert_eq!(w.reason(), Reason::SensorLost);
    }

    #[test]
    fn a_test_hold_is_kept_inside_its_bounds() {
        assert_eq!(L.with_hold_ms(None), L);
        assert_eq!(L.with_hold_ms(Some(0)), L);
        assert_eq!(L.with_hold_ms(Some(1)).hold_ms, HOLD_MIN_MS);
        assert_eq!(L.with_hold_ms(Some(4_000)).hold_ms, 4_000);
        assert_eq!(L.with_hold_ms(Some(u32::MAX)).hold_ms, HOLD_MAX_MS);
        // The thresholds are untouched, and a shorter hold is the one used.
        let limits = Limits::stricter(Some(40), Some(45)).with_hold_ms(Some(3_000));
        assert_eq!((limits.back_off_mc, limits.stop_mc), (40_000, 45_000));
        let mut w = Watchdog::new(limits);
        w.tick(&at(0, 30));
        assert_eq!(w.tick(&at(100, 41)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 100);
        assert_eq!(w.tick(&at(3000, 30)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(3100, 30)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn a_temperature_hovering_at_the_threshold_backs_off_once() {
        // Measured on the RTX 5090 without hysteresis: 65.1, 64.7 after the hold, 65.2
        // gave two back offs for one crossing.
        let mut w = backed_off(100, 83);
        for (i, c) in [83, 82, 83, 82, 84, 82, 83].into_iter().enumerate() {
            assert_eq!(w.tick(&at(2100 + i as u64 * 2000, c)), Action::None);
            assert_eq!(w.state(), State::BackedOff);
        }
        assert_eq!(w.back_offs(), 1);
    }

    #[test]
    fn a_standing_fault_backs_off_once_and_stays_backed_off_until_it_clears() {
        let mut w = watching();
        let fault = |t| Input {
            fault: true,
            ..at(t, 60)
        };
        assert_eq!(w.tick(&fault(100)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 100);
        assert_eq!(w.reason(), Reason::Fault);
        let mut t = 200;
        while t < 30_000 {
            assert_eq!(w.tick(&fault(t)), Action::None);
            assert_eq!(w.state(), State::BackedOff);
            t += PERIOD_MS;
        }
        assert_eq!((w.back_offs(), w.stops()), (1, 0));
        // The fault is no longer reported: back to watching, once the hold is over.
        let t = t.max(100 + MIN_BACK_OFF_MS);
        assert_eq!(w.tick(&at(t, 60)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn a_back_off_is_not_left_on_a_tick_without_a_reading() {
        // With the shortest hold, so that the comparison is what decides.
        let backed_off = |now: u64, temp_c: i32| {
            let mut w = Watchdog::new(L.with_hold_ms(Some(1)));
            w.tick(&at(0, 60));
            assert_eq!(w.tick(&at(now, temp_c)), Action::RestoreDefaults);
            w.result(Action::RestoreDefaults, StepResult::Done, now);
            w
        };
        let mut w = backed_off(100, 84);
        assert_eq!(w.tick(&at(2100, 70)), Action::None);
        assert_eq!(w.state(), State::Watching);
        let mut w = backed_off(100, 84);
        assert_eq!(w.tick(&at(2000, 70)), Action::None);
        // The comparison falls on a tick without a reading: the last one (70 C) is not
        // used to leave the back off.
        assert_eq!(w.tick(&missing(2100)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(2200, 70)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn still_rising_two_seconds_after_a_back_off_stops_the_load() {
        let mut w = backed_off(100, 84);
        // One tick before the bound nothing is compared.
        assert_eq!(w.tick(&at(2099, 86)), Action::None);
        assert_eq!(w.tick(&at(2100, 85)), Action::BlockSubmissions);
        assert_eq!(
            (w.state(), w.reason()),
            (State::Blocking, Reason::StillRising)
        );
        // Less than the margin is not rising.
        let mut w = backed_off(100, 84);
        let mut near = at(2100, 0);
        near.temp_mc = Some(84_999);
        assert_eq!(w.tick(&near), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // The comparison happens once.
        assert_eq!(w.tick(&at(2200, 86)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
    }

    #[test]
    fn stop_threshold_during_a_back_off_stops_the_load() {
        let mut w = backed_off(100, 84);
        assert_eq!(w.tick(&at(200, 87)), Action::BlockSubmissions);
        assert_eq!(w.reason(), Reason::Temperature);
    }

    #[test]
    fn lost_sensor_backs_off_after_500_ms_and_stops_if_it_stays_lost() {
        let mut w = watching();
        assert_eq!(w.tick(&missing(100)), Action::None);
        assert_eq!(w.tick(&missing(500)), Action::None);
        // A reading in between starts the count again.
        assert_eq!(w.tick(&at(550, 60)), Action::None);
        assert_eq!(w.tick(&missing(600)), Action::None);
        assert_eq!(w.tick(&missing(1099)), Action::None);
        assert_eq!(w.tick(&missing(1100)), Action::RestoreDefaults);
        assert_eq!(
            (w.state(), w.reason()),
            (State::BackedOff, Reason::SensorLost)
        );
        w.result(Action::RestoreDefaults, StepResult::Done, 1100);
        // Still missing at the comparison: counts as too hot.
        assert_eq!(w.tick(&missing(3000)), Action::None);
        assert_eq!(w.tick(&missing(3100)), Action::BlockSubmissions);
        assert_eq!(w.reason(), Reason::SensorLost);
    }

    #[test]
    fn readings_lost_after_the_comparison_stop_the_load() {
        // Backed off at 84 C, steady at the comparison: stays backed off.
        let mut w = backed_off(100, 84);
        assert_eq!(w.tick(&at(2100, 84)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // The readings disappear. Under 500 ms the last one still counts.
        assert_eq!(w.tick(&missing(2200)), Action::None);
        assert_eq!(w.tick(&missing(2699)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        // Lost: a backed-off load without a temperature is taken off.
        assert_eq!(w.tick(&missing(2700)), Action::BlockSubmissions);
        assert_eq!(
            (w.state(), w.reason()),
            (State::Blocking, Reason::SensorLost)
        );
        assert_eq!(w.stops(), 1);
    }

    #[test]
    fn a_short_gap_in_the_readings_after_the_comparison_is_not_a_loss() {
        let mut w = backed_off(100, 84);
        assert_eq!(w.tick(&at(2100, 84)), Action::None);
        assert_eq!(w.tick(&missing(MIN_BACK_OFF_MS + 200)), Action::None);
        assert_eq!(w.tick(&missing(MIN_BACK_OFF_MS + 600)), Action::None);
        assert_eq!(w.tick(&at(MIN_BACK_OFF_MS + 650, 79)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn lost_sensor_that_returns_cool_resumes_watching() {
        let mut w = watching();
        w.tick(&missing(100));
        assert_eq!(w.tick(&missing(600)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 600);
        assert_eq!(w.tick(&at(2600, 60)), Action::None);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(600 + MIN_BACK_OFF_MS, 60)), Action::None);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn never_sampled_is_not_a_lost_sensor_until_500_ms() {
        let mut w = Watchdog::new(L);
        assert_eq!(w.tick(&missing(0)), Action::None);
        assert_eq!(w.state(), State::Watching);
        assert_eq!(w.tick(&missing(499)), Action::None);
        assert_eq!(w.tick(&missing(500)), Action::RestoreDefaults);
        assert_eq!(w.reason(), Reason::SensorLost);
    }

    #[test]
    fn fault_backs_off() {
        let mut w = watching();
        let mut fault = at(100, 60);
        fault.fault = true;
        assert_eq!(w.tick(&fault), Action::RestoreDefaults);
        assert_eq!(w.reason(), Reason::Fault);
        w.result(Action::RestoreDefaults, StepResult::Done, 100);
        // A fault that persists does not restore again inside the excursion.
        fault.now_ms = 200;
        assert_eq!(w.tick(&fault), Action::None);
        assert_eq!(w.back_offs(), 1);
    }

    #[test]
    fn power_over_the_limit_by_more_than_five_percent_for_a_second_backs_off() {
        let power = |now, drawn_mw| Input {
            power: Some(Power {
                drawn_mw,
                limit_mw: 600_000,
            }),
            ..at(now, 60)
        };
        let mut w = watching();
        // Exactly 5 % over is not over.
        assert_eq!(w.tick(&power(100, 630_000)), Action::None);
        assert_eq!(w.tick(&power(1200, 630_000)), Action::None);
        assert_eq!(w.tick(&power(1300, 630_001)), Action::None);
        assert_eq!(w.tick(&power(2299, 640_000)), Action::None);
        assert_eq!(w.tick(&power(2300, 640_000)), Action::RestoreDefaults);
        assert_eq!(w.reason(), Reason::Power);
        // A sample inside the limit starts the second again.
        let mut w = watching();
        assert_eq!(w.tick(&power(100, 640_000)), Action::None);
        assert_eq!(w.tick(&power(900, 600_000)), Action::None);
        assert_eq!(w.tick(&power(1100, 640_000)), Action::None);
        assert_eq!(w.tick(&power(2000, 640_000)), Action::None);
        assert_eq!(w.tick(&power(2100, 640_000)), Action::RestoreDefaults);
    }

    #[test]
    fn fan_at_zero_rpm_while_commanded_backs_off() {
        let fan = |now, commanded_percent, rpm| Input {
            fan: Some(Fan {
                commanded_percent,
                rpm,
            }),
            ..at(now, 60)
        };
        let mut w = watching();
        assert_eq!(w.tick(&fan(100, 0, 0)), Action::None);
        assert_eq!(w.tick(&fan(200, 40, 900)), Action::None);
        assert_eq!(w.tick(&fan(300, 40, 0)), Action::RestoreDefaults);
        assert_eq!(w.reason(), Reason::Fan);
    }

    #[test]
    fn restore_is_asked_again_while_pending_and_escalates_at_the_bound() {
        let mut w = watching();
        assert_eq!(w.tick(&at(100, 84)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 100);
        assert_eq!(w.tick(&at(200, 84)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 1099);
        assert_eq!(w.state(), State::BackedOff);
        assert_eq!(w.tick(&at(1100, 84)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 1100);
        assert_eq!(
            (w.state(), w.reason()),
            (State::Blocking, Reason::RestoreFailed)
        );
        assert!(w.restore_failed());
    }

    #[test]
    fn failed_restore_stops_the_load_and_never_resumes() {
        let mut w = watching();
        assert_eq!(w.tick(&at(100, 84)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Failed, 100);
        assert_eq!(
            (w.state(), w.reason()),
            (State::Blocking, Reason::RestoreFailed)
        );
        assert_eq!(w.tick(&at(200, 84)), Action::BlockSubmissions);
        w.result(Action::BlockSubmissions, StepResult::Done, 200);
        assert_eq!(w.tick(&at(300, 84)), Action::PreemptChannels);
        w.result(Action::PreemptChannels, StepResult::Done, 300);
        assert_eq!(w.state(), State::Stopped);
        // Cool, but the settings may still be raised.
        for t in (400..8000).step_by(100) {
            assert_eq!(w.tick(&at(t, 50)), Action::None);
        }
        assert_eq!(w.state(), State::Stopped);
    }

    #[test]
    fn stop_runs_the_steps_in_order_and_ends_at_the_first_that_works() {
        use StepResult::{Done, Failed, NotAvailable};
        // Step 2 stops the channels.
        let mut w = watching();
        let seen = stop(&mut w, 100, [Done, Done, Done]);
        assert_eq!(
            seen[..3],
            [
                Action::BlockSubmissions,
                Action::PreemptChannels,
                Action::RestoreDefaults
            ]
        );
        assert_eq!((w.state(), w.deepest_step()), (State::Stopped, 2));
        // Step 3 resets the adapter.
        let mut w = watching();
        let seen = stop(&mut w, 100, [Failed, Done, Done]);
        assert_eq!(
            seen[..4],
            [
                Action::BlockSubmissions,
                Action::PreemptChannels,
                Action::AdapterReset,
                Action::RestoreDefaults
            ]
        );
        assert_eq!((w.state(), w.deepest_step()), (State::Stopped, 3));
        // Step 4 resets the bus.
        let mut w = watching();
        let seen = stop(&mut w, 100, [Failed, Failed, Done]);
        assert_eq!(
            seen[..5],
            [
                Action::BlockSubmissions,
                Action::PreemptChannels,
                Action::AdapterReset,
                Action::BusReset,
                Action::RestoreDefaults
            ]
        );
        assert_eq!((w.state(), w.deepest_step()), (State::Stopped, 4));
        // Nothing works, and a reset the driver does not have counts as one that failed.
        for results in [
            [Failed, Failed, Failed],
            [Failed, NotAvailable, NotAvailable],
        ] {
            let mut w = watching();
            let seen = stop(&mut w, 100, results);
            assert_eq!(
                seen,
                [
                    Action::BlockSubmissions,
                    Action::PreemptChannels,
                    Action::AdapterReset,
                    Action::BusReset,
                    Action::DeclareUnknown
                ]
            );
            assert_eq!(
                (w.state(), w.reason(), w.deepest_step()),
                (State::Unknown, Reason::ResetFailed, 5)
            );
        }
    }

    #[test]
    fn step_two_is_repeated_for_one_second_then_gives_way_to_the_reset() {
        let mut w = watching();
        assert_eq!(w.tick(&at(100, 90)), Action::BlockSubmissions);
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        assert_eq!(w.state(), State::Preempting);
        for t in (200..1200).step_by(100) {
            assert_eq!(w.tick(&at(t, 90)), Action::PreemptChannels);
            w.result(Action::PreemptChannels, StepResult::Pending, t);
            assert_eq!(w.state(), State::Preempting, "{t}");
        }
        assert_eq!(w.tick(&at(1200, 90)), Action::PreemptChannels);
        w.result(Action::PreemptChannels, StepResult::Pending, 1200);
        assert_eq!((w.state(), w.deepest_step()), (State::AdapterReset, 3));
        // A reset that is not finished when it returns has failed.
        assert_eq!(w.tick(&at(1300, 90)), Action::AdapterReset);
        w.result(Action::AdapterReset, StepResult::Pending, 1300);
        assert_eq!(w.state(), State::BusReset);
    }

    /// Stopped by step 2 at 300 ms, defaults restored.
    fn stopped() -> Watchdog {
        let mut w = watching();
        assert_eq!(w.tick(&at(100, 90)), Action::BlockSubmissions);
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        assert_eq!(w.tick(&at(200, 90)), Action::PreemptChannels);
        w.result(Action::PreemptChannels, StepResult::Done, 300);
        assert_eq!(w.tick(&at(400, 90)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 400);
        assert_eq!(w.state(), State::Stopped);
        w
    }

    #[test]
    fn stopped_resumes_only_below_the_back_off_threshold() {
        let mut w = stopped();
        assert_eq!(w.tick(&at(500, 86)), Action::None);
        assert_eq!(w.tick(&at(600, 83)), Action::None);
        assert_eq!(w.state(), State::Stopped);
        // Between the thresholds after the check: still stopped.
        assert_eq!(w.tick(&at(5300, 84)), Action::None);
        assert_eq!(w.state(), State::Stopped);
        // Below the threshold but inside the hysteresis: still stopped.
        assert_eq!(w.tick(&at(5400, 82)), Action::None);
        assert_eq!(w.tick(&at(5500, 80)), Action::None);
        assert_eq!(w.state(), State::Stopped);
        assert_eq!(w.tick(&at(5600, 79)), Action::Resume);
        assert_eq!(w.state(), State::Watching);
        // The next excursion starts from scratch.
        assert_eq!(w.tick(&at(5700, 83)), Action::RestoreDefaults);
    }

    #[test]
    fn a_stop_lasts_at_least_the_minimum_time_however_fast_the_sensor_falls() {
        // Measured on the RTX 5090: 56.3 -> 47.0 C within one tick of the load going away,
        // and the resume one tick later.
        let mut w = stopped();
        let mut t = 500;
        while t < 300 + MIN_STOP_MS {
            assert_eq!(w.tick(&at(t, 45)), Action::None, "at {t} ms");
            assert_eq!(w.state(), State::Stopped);
            t += PERIOD_MS;
        }
        assert_eq!(w.tick(&at(300 + MIN_STOP_MS, 45)), Action::Resume);
        assert_eq!(w.state(), State::Watching);
    }

    #[test]
    fn a_stop_does_not_resume_on_a_tick_without_a_reading() {
        // Measured on the RTX 5090: a resume was taken on a tick whose reading was missing,
        // from the last reading.
        let mut w = stopped();
        assert_eq!(w.tick(&at(5200, 45)), Action::None);
        assert_eq!(w.tick(&missing(5300)), Action::None);
        assert_eq!(w.tick(&missing(5400)), Action::None);
        assert_eq!(w.state(), State::Stopped);
        assert_eq!(w.tick(&at(5500, 45)), Action::Resume);
    }

    #[test]
    fn a_stop_does_not_resume_while_a_fault_is_reported() {
        let mut w = stopped();
        let fault = Input {
            fault: true,
            ..at(5400, 45)
        };
        assert_eq!(w.tick(&fault), Action::None);
        assert_eq!(w.state(), State::Stopped);
        assert_eq!(w.tick(&at(5500, 45)), Action::Resume);
    }

    #[test]
    fn stopped_and_disarmed_resumes_to_idle() {
        let mut w = stopped();
        let mut cool = at(300 + MIN_STOP_MS, 60);
        cool.armed = false;
        assert_eq!(w.tick(&cool), Action::Resume);
        assert_eq!(w.state(), State::Idle);
    }

    #[test]
    fn still_hot_five_seconds_after_the_load_is_gone_is_step_five() {
        let mut w = stopped();
        assert_eq!(w.tick(&at(5299, 87)), Action::None);
        assert_eq!(w.tick(&at(5300, 87)), Action::DeclareUnknown);
        assert_eq!(
            (w.state(), w.reason(), w.deepest_step()),
            (State::Unknown, Reason::StillHot, 5)
        );
        // A lost sensor at the check counts as hot.
        let mut w = stopped();
        w.tick(&missing(4700));
        assert_eq!(w.tick(&missing(5300)), Action::DeclareUnknown);
        // Just below the stop threshold passes the check.
        let mut w = stopped();
        let mut below = at(5300, 0);
        below.temp_mc = Some(86_999);
        assert_eq!(w.tick(&below), Action::None);
        assert_eq!(w.state(), State::Stopped);
    }

    #[test]
    fn step_five_is_final_and_declared_once() {
        let mut w = stopped();
        assert_eq!(w.tick(&at(5300, 90)), Action::DeclareUnknown);
        let mut cool = at(5400, 30);
        for armed in [true, false] {
            cool.armed = armed;
            cool.now_ms += 100;
            assert_eq!(w.tick(&cool), Action::None);
            assert_eq!(w.state(), State::Unknown);
        }
        // Reached through the resets, it is declared by the next tick, once.
        let mut w = watching();
        w.tick(&at(100, 90));
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        w.tick(&at(200, 90));
        w.result(Action::PreemptChannels, StepResult::Failed, 200);
        w.tick(&at(300, 90));
        w.result(Action::AdapterReset, StepResult::NotAvailable, 300);
        w.tick(&at(400, 90));
        w.result(Action::BusReset, StepResult::NotAvailable, 400);
        assert_eq!(w.state(), State::Unknown);
        assert_eq!(w.tick(&at(500, 30)), Action::DeclareUnknown);
        // This stop began at the stop threshold and never restored the defaults: step 5
        // takes them back, once, and stays final.
        assert_eq!(w.tick(&at(600, 30)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 600);
        assert_eq!(w.tick(&at(700, 30)), Action::None);
        assert_eq!(w.state(), State::Unknown);
        assert!(!w.restore_failed());
    }

    #[test]
    fn step_five_keeps_asking_for_the_restore_inside_its_bound_and_records_a_failure() {
        let mut w = watching();
        w.tick(&at(100, 90));
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        w.tick(&at(200, 90));
        w.result(Action::PreemptChannels, StepResult::Failed, 200);
        w.tick(&at(300, 90));
        w.result(Action::AdapterReset, StepResult::NotAvailable, 300);
        w.tick(&at(400, 90));
        w.result(Action::BusReset, StepResult::NotAvailable, 400);
        assert_eq!(w.tick(&at(500, 90)), Action::DeclareUnknown);
        let mut t = 600;
        while t < 600 + STEP_BOUND_MS {
            assert_eq!(w.tick(&at(t, 90)), Action::RestoreDefaults, "at {t} ms");
            w.result(Action::RestoreDefaults, StepResult::Pending, t);
            t += PERIOD_MS;
        }
        assert_eq!(w.tick(&at(t, 90)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, t);
        assert!(w.restore_failed());
        assert_eq!(w.tick(&at(t + 100, 90)), Action::None);
        assert_eq!(w.state(), State::Unknown);
    }

    #[test]
    fn step_five_after_a_restore_does_not_restore_again() {
        // Through `Stopped`, where the defaults were restored: nothing more to take back.
        let mut w = stopped();
        assert_eq!(w.tick(&at(5300, 88)), Action::DeclareUnknown);
        assert_eq!(w.tick(&at(5400, 88)), Action::None);
    }

    #[test]
    fn a_stop_cannot_be_disarmed() {
        let mut w = watching();
        let mut hot = at(100, 90);
        assert_eq!(w.tick(&hot), Action::BlockSubmissions);
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        hot.armed = false;
        hot.now_ms = 200;
        assert_eq!(w.tick(&hot), Action::PreemptChannels);
        assert!(w.active());
    }

    #[test]
    fn restore_after_a_stop_is_bounded_and_a_failure_keeps_submissions_refused() {
        let mut w = watching();
        w.tick(&at(100, 90));
        w.result(Action::BlockSubmissions, StepResult::Done, 100);
        w.tick(&at(200, 90));
        w.result(Action::PreemptChannels, StepResult::Done, 200);
        assert_eq!(w.tick(&at(300, 60)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 300);
        assert_eq!(w.tick(&at(1200, 60)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 1200);
        assert_eq!(w.tick(&at(1300, 60)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Pending, 1300);
        assert!(w.restore_failed());
        assert_eq!(w.tick(&at(1400, 60)), Action::None);
        assert_eq!(w.state(), State::Stopped);
    }

    #[test]
    fn limits_can_only_be_made_stricter() {
        assert_eq!(Limits::stricter(None, None), L);
        assert_eq!(Limits::stricter(Some(90), Some(95)), L);
        assert_eq!(Limits::stricter(Some(83), Some(87)), L);
        assert_eq!(Limits::stricter(Some(0), Some(0)), L);
        assert_eq!(Limits::stricter(Some(u32::MAX), Some(u32::MAX)), L);
        assert_eq!(
            Limits::stricter(Some(40), Some(45)),
            Limits {
                back_off_mc: 40_000,
                stop_mc: 45_000,
                ..L
            }
        );
        // A stop threshold below the back off threshold lowers both.
        assert_eq!(
            Limits::stricter(None, Some(50)),
            Limits {
                back_off_mc: 50_000,
                stop_mc: 50_000,
                ..L
            }
        );
        assert_eq!(
            Limits::stricter(Some(60), Some(50)),
            Limits {
                back_off_mc: 50_000,
                stop_mc: 50_000,
                ..L
            }
        );
    }

    #[test]
    fn lowered_limits_are_the_ones_used() {
        let mut w = Watchdog::new(Limits::stricter(Some(40), Some(45)));
        assert_eq!(w.limits().back_off_mc, 40_000);
        w.tick(&at(0, 30));
        assert_eq!(w.tick(&at(100, 40)), Action::RestoreDefaults);
        w.result(Action::RestoreDefaults, StepResult::Done, 100);
        assert_eq!(w.tick(&at(200, 45)), Action::BlockSubmissions);
    }

    #[test]
    fn restore_covers_every_control_in_order_and_does_not_stop_at_a_failure() {
        let mut order = vec![];
        let (outcome, result) = restore_defaults(|control| {
            order.push(control);
            match control {
                Control::PowerLimit => Restored::Done,
                _ => Restored::NothingToRestore,
            }
        });
        assert_eq!(
            order,
            [
                Control::Clocks,
                Control::Voltage,
                Control::PowerLimit,
                Control::Fan
            ]
        );
        assert_eq!(result, StepResult::Done);
        assert_eq!(outcome[Control::PowerLimit as usize], Restored::Done);
        assert_eq!(outcome[Control::Fan as usize], Restored::NothingToRestore);

        let mut order = vec![];
        let (outcome, result) = restore_defaults(|control| {
            order.push(control);
            if control == Control::Clocks {
                Restored::Failed
            } else {
                Restored::Done
            }
        });
        assert_eq!(order.len(), 4);
        assert_eq!(result, StepResult::Failed);
        assert_eq!(
            outcome,
            [
                Restored::Failed,
                Restored::Done,
                Restored::Done,
                Restored::Done
            ]
        );
    }
}
