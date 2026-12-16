//! The test pilot (`autotest = 1`, development only): `autotest_key`, pressed while stopped in the driver's seat
//! of a car whose gearbox is taken over, drives a short scripted test through the same path as the driver (an
//! H-pattern gear command and the pedals, routed by gear by [`crate::drive`]; steering held centred) and logs
//! `autotest: step <x> PASS|FAIL (<measured>)` per step, then `autotest: summary n/8 PASS`.
//!
//! Steps (each at most [`STEP_TIMEOUT_MS`]); the throttle stays at 0 until the step's gear is shown (a, b, d, f),
//! so it never drives in the gear being left (or brakes to reverse on LT while 1st is still engaged):
//! - a: 1st, throttle 0.5 until 20 km/h (gear 1 shown);
//! - b: 2nd, throttle 0.5 for 2 s or until 35 km/h (gear 2 shown); skipped (neither pass nor fail) when the box
//!   allows fewer than 2 forward gears (run 7: a car allowing 1st only coasted with the throttle withheld);
//! - c: brake 1.0 to a stop; from under [`pedals::STOPPED_KMH`] (the brake pedal is let go there, the handbrake
//!   holds, R13) a 1.5 s window: never below -1 km/h (run 8: it rocks back to -0.51 on the handbrake), under 2 km/h
//!   throughout, truly stopped ([`TRUE_STOP_KMH`]) and not speeding up at its end;
//! - d: neutral; from when N is shown, throttle 1.0 for 1 s (the revs rise, the car stays under 2 km/h);
//! - e: 1st at a standstill (gear 1 shown, the car stays put; the downshift test is skipped);
//! - f: reverse, throttle 0.4 until -5 km/h (gear R shown, no gear change once R is shown: no R/1 flapping);
//! - g: brake 1.0 to a stop, then a 1 s window as in c, never above +1 km/h (no forward lurch);
//! - h: brake 1.0 throughout; 1st (gear 1 shown), then neutral for 0.5 s (gear N shown, no other gear change, under
//!   2 km/h throughout): a real N, 1st engaged under it (our neutral keeps the engaged gear: straight from R,
//!   Sequential and Automatic would hold R after the test); then control goes back to the driver, our neutral kept
//!   in every gear mode until their first input ([`AfterPilot`]).
//!
//! Aborted at once, every input released and the normal routing back, when the driver touches any real input (a
//! pad, the wheel, any key but the trigger key; the trigger key pressed again too), leaves the seat, the gearbox
//! link changes, the game window loses focus, the vehicle's matrix speed is distrusted, the speed passes
//! [`MAX_KMH`], no speed is read for [`SPEED_LOST_MS`], fake-wheel mode changes, or a step times out. Start on a
//! straight, empty road with the wheel centred: the steering stays centred.
//!
//! [`Pilot`] is the pure state machine; [`Watch`] reads the real inputs (through [`Inputs`]) for it; [`update`]
//! is the runtime's tick.

use game_gta6_xbox_1021::{PlayerVehicle, VehicleKind};
use wheel_core::pedals;
use wheel_core::types::{GearCommand, PadOut, WheelInput};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::xinput_hook;

/// A step not done after this long fails, and the test stops.
pub(crate) const STEP_TIMEOUT_MS: u64 = 8000;
/// Faster than this (km/h, either way) the test stops.
pub(crate) const MAX_KMH: f32 = 40.0;
/// The car must be slower than this (km/h, either way) to start, and stay under it while it should stand still.
pub(crate) const START_KMH: f32 = 2.0;
/// No speed reading for this long stops the test.
pub(crate) const SPEED_LOST_MS: u64 = 1000;
/// Under this (km/h, either way) the car is truly stopped (end of steps c and g).
pub(crate) const TRUE_STOP_KMH: f32 = 0.5;
/// The wheel must be within this (share of the physical range) of the centre to start.
pub(crate) const START_CENTRED: f32 = 0.03;

const STEPS: usize = 8;
const NAMES: [char; STEPS] = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'];

/// What the pilot drives with this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Controls {
    pub command: GearCommand,
    pub throttle: f32,
    pub brake: f32,
}

impl Controls {
    /// The wheel input standing in for the driver's: steering centred, no clutch, no buttons.
    pub(crate) fn input(&self) -> WheelInput {
        WheelInput { steer: 0.0, gas: self.throttle, brake: self.brake, clutch: 0.0, buttons: 0, pov: None }
    }
}

/// What one tick knows about the car.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sample {
    pub now_ms: u64,
    /// The vehicle's own (matrix) speed, km/h, + forward, - backward.
    pub speed_kmh: Option<f32>,
    /// The matrix speed is trusted (the gearbox does not contradict it).
    pub trusted: bool,
    /// The gear the acquired gearbox shows (-1 R, 0 N); None: no gearbox acquired (or lost).
    pub gear: Option<i32>,
    pub rpm: f32,
    /// The acquired gearbox and the exact link's gearbox (0: none).
    pub identity: (u64, u64),
    /// The car's exact link is known but its gearbox has not run since the player got in (a parked car).
    pub waiting: bool,
    /// The forward gears the acquired gearbox allows (None: not known yet).
    pub forward_gears: Option<i32>,
    /// The vehicle the player drives (seated driver), if any.
    pub vehicle: Option<usize>,
    pub focused: bool,
}

/// What one tick sends: the controls while the test runs, and lines for the log.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Out {
    pub controls: Option<Controls>,
    pub lines: Vec<String>,
    /// The test stopped this tick (finished or aborted).
    pub ended: bool,
}

/// One step's measurements.
#[derive(Clone, Copy, Debug, Default)]
struct Track {
    start_ms: u64,
    start_kmh: f32,
    start_rpm: f32,
    min_kmh: f32,
    max_kmh: f32,
    peak_rpm: f32,
    /// When the step's gear was first shown.
    gear_ok_ms: Option<u64>,
    gear: Option<i32>,
    /// Shown-gear changes after the step's gear was first shown.
    flips: u32,
    /// Steps c and g: when the car first went under [`pedals::STOPPED_KMH`] (the hold window), at what speed, and
    /// the largest |speed| since.
    slow_ms: Option<u64>,
    slow_kmh: f32,
    win_max_abs: f32,
    /// Step h: when N was first shown after 1st.
    neutral_ms: Option<u64>,
}

impl Track {
    fn new(now: u64, kmh: f32, rpm: f32, gear: Option<i32>) -> Self {
        Track {
            start_ms: now,
            start_kmh: kmh,
            start_rpm: rpm,
            min_kmh: kmh,
            max_kmh: kmh,
            peak_rpm: rpm,
            gear,
            ..Track::default()
        }
    }

    fn see(&mut self, step: usize, now: u64, kmh: f32, rpm: f32, gear: Option<i32>) {
        if self.gear_ok_ms.is_some() && gear != self.gear {
            self.flips += 1;
        }
        self.gear = gear;
        if self.gear_ok_ms.is_none() && gear == expected_gear(step) {
            self.gear_ok_ms = Some(now);
            if step == 3 {
                // Neutral: the revs and the speed are measured from when it is shown.
                self.start_rpm = rpm;
                self.peak_rpm = rpm;
                self.min_kmh = kmh;
                self.max_kmh = kmh;
            }
        }
        self.min_kmh = self.min_kmh.min(kmh);
        self.max_kmh = self.max_kmh.max(kmh);
        if rpm.is_finite() {
            self.peak_rpm = self.peak_rpm.max(rpm);
        }
        if (step == 2 || step == 6) && self.slow_ms.is_none() && kmh.abs() < pedals::STOPPED_KMH {
            self.slow_ms = Some(now);
            self.slow_kmh = kmh;
        }
        if self.slow_ms.is_some() {
            self.win_max_abs = self.win_max_abs.max(kmh.abs());
        }
        if step == 7 && self.gear_ok_ms.is_some() && self.neutral_ms.is_none() && gear == Some(0) {
            self.neutral_ms = Some(now);
        }
    }

    fn max_abs(&self) -> f32 {
        self.min_kmh.abs().max(self.max_kmh.abs())
    }
}

/// The running test.
#[derive(Debug)]
struct Run {
    vehicle: usize,
    identity: (u64, u64),
    step: usize,
    track: Track,
    passed: u32,
    failed: Vec<char>,
    /// Steps not run for this car (neither passed nor failed).
    skipped: Vec<char>,
    kmh: f32,
    /// When a speed was last read.
    speed_ms: u64,
    /// When steps c and g were last traced ([`Pilot::stop_trace`]).
    trace_ms: Option<u64>,
}

/// The test pilot.
#[derive(Debug, Default)]
pub(crate) struct Pilot {
    run: Option<Run>,
}

/// The step's controls; `shown`: the step's gear is shown (until then no throttle).
fn controls(step: usize, shown: bool) -> Controls {
    let c = |command, throttle: f32, brake| Controls { command, throttle: if shown { throttle } else { 0.0 }, brake };
    match step {
        0 => c(GearCommand::Hold(1), 0.5, 0.0),
        1 => c(GearCommand::Hold(2), 0.5, 0.0),
        2 => c(GearCommand::Hold(2), 0.0, 1.0),
        3 => c(GearCommand::Hold(0), 1.0, 0.0),
        4 => c(GearCommand::Hold(1), 0.0, 0.0),
        5 => c(GearCommand::Hold(-1), 0.4, 0.0),
        6 => c(GearCommand::Hold(-1), 0.0, 1.0),
        // h: 1st until it is shown, then neutral over it (a real N); the brake held throughout (R13 holds the car, its
        // drive cut), never any throttle.
        _ if shown => c(GearCommand::Hold(0), 0.0, 1.0),
        _ => c(GearCommand::Hold(1), 0.0, 1.0),
    }
}

fn expected_gear(step: usize) -> Option<i32> {
    Some(match step {
        // h: 1st first, then N over it.
        0 | 4 | 7 => 1,
        1 | 2 => 2,
        5 | 6 => -1,
        _ => 0,
    })
}

fn describe(step: usize) -> &'static str {
    match step {
        0 => "1st, throttle 0.5 until 20 km/h",
        1 => "2nd, throttle 0.5 for 2 s (or until 35 km/h)",
        2 => "brake 1.0 to a stop, held 1.5 s (no reverse: never below -1 km/h)",
        3 => "neutral, throttle 1.0 for 1 s (the revs rise, the car stays put)",
        4 => "1st at a standstill (downshift test skipped)",
        5 => "reverse, throttle 0.4 until -5 km/h (gear R, no R/1 flapping)",
        6 => "brake 1.0 to a stop, held 1 s (no forward lurch: never above +1 km/h)",
        _ => "brake held; 1st, then neutral for 0.5 s (a real N: 1st engaged under it), then control back to the driver",
    }
}

fn name(step: usize) -> char {
    NAMES.get(step).copied().unwrap_or('?')
}

/// A gear as the dashboard shows it.
fn gear_name(g: Option<i32>) -> String {
    match g {
        Some(-1) => "R".to_owned(),
        Some(0) => "N".to_owned(),
        Some(n) => n.to_string(),
        None => "?".to_owned(),
    }
}

fn secs(ms: u64) -> f32 {
    ms as f32 / 1000.0
}

fn after(at: Option<u64>, start: u64) -> String {
    at.map_or("never".to_owned(), |t| format!("{} ms", t.saturating_sub(start)))
}

/// Steps c and g: the verdict at the end of the hold window (`hold_ms` from going under 2 km/h).
fn stop_verdict(step: usize, t: &Track, now: u64, kmh: f32, hold_ms: u64) -> Option<(bool, String)> {
    let slow = t.slow_ms.filter(|&s| now.saturating_sub(s) >= hold_ms)?;
    let end = kmh.abs();
    // Under 2 km/h all through the window, truly stopped at its end, and not speeding up.
    let calm = t.win_max_abs < START_KMH && end < TRUE_STOP_KMH && end <= t.slow_kmh.abs() + 0.1;
    let (bound, extreme) = if step == 2 {
        (t.min_kmh >= -1.0, format!("lowest {:+.2} km/h", t.min_kmh))
    } else {
        (t.max_kmh <= 1.0, format!("highest {:+.2} km/h", t.max_kmh))
    };
    Some((
        calm && bound,
        format!(
            "under 2 km/h after {:.2} s at {:+.2} km/h (brake released), held {:.1} s; end {:+.2} km/h, at most \
             {:.2} km/h in the hold, {extreme}, gear {}",
            secs(slow.saturating_sub(t.start_ms)),
            t.slow_kmh,
            secs(hold_ms),
            kmh,
            t.win_max_abs,
            gear_name(t.gear)
        ),
    ))
}

/// The step's verdict once it is done: `(passed, measured)`; None while it goes on.
fn verdict(step: usize, t: &Track, now: u64, kmh: f32) -> Option<(bool, String)> {
    let el = now.saturating_sub(t.start_ms);
    let took = secs(el);
    match step {
        0 => (kmh >= 20.0).then(|| {
            (
                t.gear == Some(1),
                format!(
                    "gear {}, {:.1} -> {:.1} km/h in {took:.2} s, rpm peak {:.0}",
                    gear_name(t.gear),
                    t.start_kmh,
                    kmh,
                    t.peak_rpm
                ),
            )
        }),
        1 => (el >= 2000 || kmh >= 35.0).then(|| {
            (
                t.gear == Some(2),
                format!(
                    "gear {} (2 shown after {}), {:.1} -> {:.1} km/h in {took:.2} s",
                    gear_name(t.gear),
                    after(t.gear_ok_ms, t.start_ms),
                    t.start_kmh,
                    kmh
                ),
            )
        }),
        2 => stop_verdict(step, t, now, kmh, 1500),
        3 => t.gear_ok_ms.filter(|&s| now.saturating_sub(s) >= 1000).map(|s| {
            let rise = t.peak_rpm - t.start_rpm;
            let needed = (t.start_rpm * 0.15).max(300.0);
            (
                rise >= needed && t.max_abs() < START_KMH,
                format!(
                    "N shown after {} ms; rpm {:.0} -> peak {:.0} ({:+.0}, needed +{needed:.0}), |speed| at most \
                     {:.2} km/h, gear {}",
                    s.saturating_sub(t.start_ms),
                    t.start_rpm,
                    t.peak_rpm,
                    rise,
                    t.max_abs(),
                    gear_name(t.gear)
                ),
            )
        }),
        4 => t.gear_ok_ms.filter(|&s| now.saturating_sub(s) >= 500).map(|s| {
            (
                t.max_abs() < START_KMH,
                format!(
                    "gear 1 shown after {} ms, |speed| at most {:.2} km/h; downshift test skipped",
                    s.saturating_sub(t.start_ms),
                    t.max_abs()
                ),
            )
        }),
        5 => (kmh <= -5.0).then(|| {
            (
                t.gear == Some(-1) && t.flips == 0,
                format!(
                    "gear {} (R shown after {}), {:.1} -> {:.1} km/h in {took:.2} s, {} gear change(s) after R",
                    gear_name(t.gear),
                    after(t.gear_ok_ms, t.start_ms),
                    t.start_kmh,
                    kmh,
                    t.flips
                ),
            )
        }),
        6 => stop_verdict(step, t, now, kmh, 1000),
        // A real N: shown 0.5 s over 1st (our neutral keeps the engaged gear: straight from R it would keep R, and
        // Sequential or Automatic would hold R once the driver has the car back).
        _ => t.neutral_ms.filter(|&n| now.saturating_sub(n) >= 500).map(|n| {
            (
                // Steady: the one change (1 to N) only, never an N/1/N flap; held by the brake throughout.
                t.gear == Some(0) && t.flips == 1 && t.max_abs() < START_KMH,
                format!(
                    "gear {}, 1st engaged under it: 1 shown after {}, N {} ms later; |speed| at most {:.2} km/h, {} gear \
                     change(s) after 1",
                    gear_name(t.gear),
                    after(t.gear_ok_ms, t.start_ms),
                    n.saturating_sub(t.gear_ok_ms.unwrap_or(n)),
                    t.max_abs(),
                    t.flips
                ),
            )
        }),
    }
}

impl Pilot {
    /// Whether the test runs (the pilot drives).
    pub(crate) fn active(&self) -> bool {
        self.run.is_some()
    }

    /// Steps c and g, for the next in-game run: R13's handbrake, the drive cut and the speed, every 250 ms.
    pub(crate) fn stop_trace(&mut self, now_ms: u64, handbrake: bool, cut: bool, kmh: Option<f32>) -> Option<String> {
        let run = self.run.as_mut().filter(|r| r.step == 2 || r.step == 6)?;
        if run.trace_ms.is_some_and(|t| now_ms.saturating_sub(t) < 250) {
            return None;
        }
        run.trace_ms = Some(now_ms);
        let speed = kmh.map_or("?".to_owned(), |v| format!("{v:+.2}"));
        Some(format!(
            "autotest: step {}: handbrake {}, drive cut {}, {speed} km/h",
            name(run.step),
            u8::from(handbrake),
            u8::from(cut)
        ))
    }

    /// The trigger key was pressed: starts the test when everything is ready, else logs why not. `seat`: the
    /// player's vehicle; `input`: the wheel (or fake wheel) input, None without one; `touched`: a real input in use.
    pub(crate) fn start(
        &mut self,
        seat: Option<PlayerVehicle>,
        s: &Sample,
        input: Option<WheelInput>,
        touched: Option<&str>,
    ) -> Out {
        if self.run.is_some() {
            return Out::default();
        }
        let refusal = match seat {
            _ if !s.focused => Some("the game window is not focused".to_owned()),
            // Told on foot and on bikes too (run 6: nothing was logged on a bike), before any car check.
            None => Some("not driving a car (on foot)".to_owned()),
            Some(v) if !v.driver => Some(format!("not driving a car (passenger of a {:?})", v.kind)),
            Some(v) if v.kind != VehicleKind::Car => Some(format!("not driving a car ({:?})", v.kind)),
            Some(_) if (s.gear.is_none() || s.identity.0 == 0) && s.waiting => {
                Some("the car's gearbox has not run since you got in: drive a few metres, then stop".to_owned())
            }
            Some(_) if s.gear.is_none() || s.identity.0 == 0 => {
                Some("the car's gearbox is not taken over (electric car, or not found yet)".to_owned())
            }
            Some(_) => match (input, s.speed_kmh) {
                (None, _) => Some("no wheel input (no wheel found, and fake_wheel = 0)".to_owned()),
                (_, None) => Some("no speed reading for this vehicle".to_owned()),
                _ if !s.trusted => Some("the vehicle's matrix speed is not trusted (the gearbox disagrees)".to_owned()),
                (_, Some(v)) if !(v.abs() < START_KMH) => {
                    Some(format!("moving at {v:.1} km/h (stop first: under {START_KMH:.0} km/h)"))
                }
                (Some(i), _) if !(i.steer.abs() < START_CENTRED) => Some(format!(
                    "the wheel is not centred ({:+.3} of the range; centre it within {START_CENTRED})",
                    i.steer
                )),
                _ => touched.map(|t| format!("release every control first ({t})")),
            },
        };
        if let Some(r) = refusal {
            return Out { lines: vec![format!("autotest: refused: {r}")], ..Out::default() };
        }
        let (Some(v), Some(kmh)) = (seat, s.speed_kmh) else {
            return Out::default();
        };
        let (gearbox, link) = s.identity;
        let how = if link != 0 && link == gearbox { "exact link" } else { "throttle finder" };
        self.run = Some(Run {
            vehicle: v.ptr,
            identity: s.identity,
            step: 0,
            track: Track::new(s.now_ms, kmh, s.rpm, s.gear),
            passed: 0,
            failed: Vec::new(),
            skipped: Vec::new(),
            kmh,
            speed_ms: s.now_ms,
            trace_ms: None,
        });
        Out {
            lines: vec![
                format!(
                    "autotest: starting (vehicle {:#x}, gearbox {gearbox:#x} by {how}, {kmh:.1} km/h, gear {}); \
                     steering held centred, any input aborts",
                    v.ptr,
                    gear_name(s.gear)
                ),
                format!("autotest: step a: {}", describe(0)),
            ],
            ..Out::default()
        }
    }

    /// One tick while the test runs: `touched` names a real input in use (aborts).
    pub(crate) fn tick(&mut self, s: &Sample, touched: Option<&str>) -> Out {
        let Some(run) = self.run.as_mut() else {
            return Out::default();
        };
        let mut lines = Vec::new();
        if let Some(kmh) = s.speed_kmh.filter(|v| v.is_finite()) {
            run.kmh = kmh;
            run.speed_ms = s.now_ms;
        }
        let abort = if let Some(t) = touched {
            Some(format!("input touched: {t}"))
        } else if !s.focused {
            Some("the game window lost focus".to_owned())
        } else if s.vehicle != Some(run.vehicle) {
            Some("the player left the driver's seat".to_owned())
        } else if s.gear.is_none() {
            Some("the car's gearbox is no longer taken over".to_owned())
        } else if s.identity != run.identity {
            Some(format!(
                "the gearbox link changed ({:#x}/{:#x} -> {:#x}/{:#x})",
                run.identity.0, run.identity.1, s.identity.0, s.identity.1
            ))
        } else if s.now_ms.saturating_sub(run.speed_ms) > SPEED_LOST_MS {
            Some(format!("no speed reading for {SPEED_LOST_MS} ms"))
        } else if !s.trusted {
            Some("the vehicle's matrix speed is no longer trusted".to_owned())
        } else if !(run.kmh.abs() <= MAX_KMH) {
            Some(format!("{:.1} km/h, over {MAX_KMH:.0} km/h", run.kmh))
        } else {
            None
        };
        if let Some(reason) = abort {
            lines.push(format!(
                "autotest: ABORT during step {}: {reason}; inputs released, normal control restored",
                name(run.step)
            ));
            lines.push(summary(run, Some(run.step)));
            self.run = None;
            return Out { controls: None, lines, ended: true };
        }
        let (now, kmh) = (s.now_ms, run.kmh);
        run.track.see(run.step, now, kmh, s.rpm, s.gear);
        if let Some((pass, measured)) = verdict(run.step, &run.track, now, kmh) {
            lines.push(format!("autotest: step {} {} ({measured})", name(run.step), if pass { "PASS" } else { "FAIL" }));
            if pass {
                run.passed += 1;
            } else {
                run.failed.push(name(run.step));
            }
            run.step += 1;
            if let Some(n) = s.forward_gears.filter(|&n| run.step == 1 && n < 2) {
                // 2nd does not exist in this box (run 7): nothing to test, nothing to fail.
                lines.push(format!("autotest: step b SKIP (only {n} forward gear(s))"));
                run.skipped.push(name(run.step));
                run.step += 1;
            }
            if run.step >= STEPS {
                lines.push("autotest: done; normal control restored".to_owned());
                lines.push(summary(run, None));
                self.run = None;
                return Out { controls: None, lines, ended: true };
            }
            run.track = Track::new(now, kmh, s.rpm, s.gear);
            run.track.see(run.step, now, kmh, s.rpm, s.gear);
            lines.push(format!("autotest: step {}: {}", name(run.step), describe(run.step)));
        } else if now.saturating_sub(run.track.start_ms) >= STEP_TIMEOUT_MS {
            let t = &run.track;
            lines.push(format!(
                "autotest: step {} FAIL (timeout after {:.1} s: {:.1} -> {kmh:.1} km/h, gear {}, rpm peak {:.0})",
                name(run.step),
                secs(STEP_TIMEOUT_MS),
                t.start_kmh,
                gear_name(t.gear),
                t.peak_rpm
            ));
            run.failed.push(name(run.step));
            lines.push(format!(
                "autotest: ABORT during step {}: the step timed out; inputs released, normal control restored",
                name(run.step)
            ));
            let step = run.step;
            run.step += 1;
            lines.push(summary(run, Some(step)));
            self.run = None;
            return Out { controls: None, lines, ended: true };
        }
        let shown = run.track.gear_ok_ms.is_some();
        Out { controls: Some(controls(run.step, shown)), lines, ended: false }
    }
}

/// `autotest: summary n/8 PASS`, with the failed steps and those not run.
fn summary(run: &Run, aborted_at: Option<usize>) -> String {
    let mut parts = Vec::new();
    if !run.failed.is_empty() {
        parts.push(format!("failed: {}", join(&run.failed)));
    }
    if let Some(at) = aborted_at {
        let not_run: Vec<char> =
            (at..STEPS).map(name).filter(|c| !run.failed.contains(c) && !run.skipped.contains(c)).collect();
        if !not_run.is_empty() {
            parts.push(format!("not run: {}", join(&not_run)));
        }
    }
    if !run.skipped.is_empty() {
        parts.push(format!("skipped: {}", join(&run.skipped)));
    }
    let tail = if parts.is_empty() { String::new() } else { format!(" ({})", parts.join("; ")) };
    format!("autotest: summary {}/{} PASS{tail}", run.passed, STEPS - run.skipped.len())
}

fn join(steps: &[char]) -> String {
    steps.iter().map(char::to_string).collect::<Vec<_>>().join(", ")
}

// ---- The real inputs --------------------------------------------------------------------------------------------

/// A stick farther than this from the centre (XInput's own dead zone, rounded) is in use.
pub(crate) const PAD_STICK: i32 = 8000;
/// A trigger past this (XInput's threshold) is in use.
pub(crate) const PAD_TRIGGER: u8 = 30;
/// A pedal past this (after its dead zone) is in use.
pub(crate) const PEDAL_PRESSED: f32 = 0.10;
/// The wheel turned farther than this (share of the physical range: 18 degrees at 900) from where it was at the
/// start is in use.
pub(crate) const STEER_MOVED: f32 = 0.02;
/// Steering changes in the first this many ms are not use (the force feedback settling the wheel).
pub(crate) const STEER_SETTLE_MS: u64 = 300;
/// The pads are read every this many ticks while the test runs (an empty XInput slot is slow to read).
const PAD_EVERY: u32 = 8;

/// What a pad has in use, if anything.
pub(crate) fn pad_touched(slot: u32, p: &PadOut) -> Option<String> {
    let stick = |v: i16| i32::from(v).abs() > PAD_STICK;
    if p.buttons != 0 {
        Some(format!("pad {slot}: buttons {:#06x}", p.buttons))
    } else if p.lt > PAD_TRIGGER || p.rt > PAD_TRIGGER {
        Some(format!("pad {slot}: triggers LT {} RT {}", p.lt, p.rt))
    } else if stick(p.lx) || stick(p.ly) {
        Some(format!("pad {slot}: left stick {} {}", p.lx, p.ly))
    } else if stick(p.rx) || stick(p.ry) {
        Some(format!("pad {slot}: right stick {} {}", p.rx, p.ry))
    } else {
        None
    }
}

/// What the wheel (or the fake wheel) has in use compared with `base`, its state at the start: a pedal pressed,
/// the wheel turned (only when `steer`), a button or the hat changed.
pub(crate) fn wheel_touched(base: &WheelInput, now: &WheelInput, steer: bool) -> Option<String> {
    if now.gas > PEDAL_PRESSED || now.brake > PEDAL_PRESSED || now.clutch > PEDAL_PRESSED {
        Some(format!("pedals throttle {:.2} brake {:.2} clutch {:.2}", now.gas, now.brake, now.clutch))
    } else if steer && (now.steer - base.steer).abs() > STEER_MOVED {
        Some(format!("wheel turned ({:+.3} -> {:+.3} of the range)", base.steer, now.steer))
    } else if now.buttons != base.buttons {
        Some(format!("wheel buttons {:#x}", now.buttons ^ base.buttons))
    } else if now.pov != base.pov {
        Some("wheel hat".to_owned())
    } else {
        None
    }
}

/// The first key (virtual-key code 1..=254: mouse buttons too) held down, the trigger key aside.
pub(crate) fn first_key(trigger: u8, down: &dyn Fn(i32) -> bool) -> Option<i32> {
    (1..=0xFE).find(|&vk| vk != i32::from(trigger) && down(vk))
}

/// A key's presses: true on the tick it goes down.
#[derive(Debug, Default)]
pub(crate) struct Edge {
    down: bool,
}

impl Edge {
    pub(crate) fn update(&mut self, down: bool) -> bool {
        let pressed = down && !self.down;
        self.down = down;
        pressed
    }
}


/// After the test pilot: our neutral is kept, in every gear mode, until the driver's first input (a pedal pressed,
/// the wheel turned, a button or the hat, a gear command of their own: a shift, a paddle). Step h leaves 1st engaged
/// under it; without this, Sequential and Automatic would drive off in it at idle.
#[derive(Debug, Default)]
pub(crate) struct AfterPilot {
    /// Started; the first tick takes the driver's input and command as they are.
    pending: bool,
    /// What the driver's input and command were when the pilot let go.
    base: Option<(WheelInput, GearCommand)>,
}

impl AfterPilot {
    /// The pilot let go.
    pub(crate) fn start(&mut self) {
        *self = AfterPilot { pending: true, base: None };
    }

    /// Another vehicle (or none): nothing kept.
    pub(crate) fn clear(&mut self) {
        *self = AfterPilot::default();
    }

    /// Neutral is still kept.
    pub(crate) fn active(&self) -> bool {
        self.pending || self.base.is_some()
    }

    /// The gear command for this tick: neutral (`Hold(0)`) while kept, else the driver's `command`.
    pub(crate) fn command(&mut self, input: &WheelInput, command: GearCommand) -> GearCommand {
        if std::mem::take(&mut self.pending) {
            self.base = Some((*input, command));
        }
        let Some((base, at_end)) = self.base else {
            return command;
        };
        if command != at_end || wheel_touched(&base, input, true).is_some() {
            self.base = None;
            return command;
        }
        GearCommand::Hold(0)
    }
}
/// The real inputs the watch reads (a trait so it is tested without Windows).
pub(crate) trait Inputs {
    fn key_down(&self, vk: i32) -> bool;
    /// The pad in `slot`, read past our hook (hidden slots too); None when not connected.
    fn pad(&self, slot: u32) -> Option<PadOut>;
    fn virtual_slot(&self) -> Option<u32>;
}

/// The keyboard (`GetAsyncKeyState`) and the pads (the original `XInputGetState`).
pub(crate) struct RealInputs;

impl Inputs for RealInputs {
    fn key_down(&self, vk: i32) -> bool {
        // SAFETY: plain key-state query, no pointers.
        (unsafe { GetAsyncKeyState(vk) } as u16) & 0x8000 != 0
    }

    fn pad(&self, slot: u32) -> Option<PadOut> {
        xinput_hook::real_state(slot)
            .map(|st| PadOut { buttons: st.buttons, lt: st.lt, rt: st.rt, lx: st.lx, ly: st.ly, rx: st.rx, ry: st.ry })
    }

    fn virtual_slot(&self) -> Option<u32> {
        xinput_hook::virtual_slot()
    }
}

/// Reads the real inputs for the pilot: the trigger key, and, while the test runs, every key, every pad (the
/// virtual one aside) and the wheel.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    trigger: Edge,
    base: Option<WheelInput>,
    start_ms: u64,
    fake_wheel: bool,
    ticks: u32,
}

impl Watch {
    /// Whether the trigger key `key` was pressed this tick (read only while `enabled`: the setting on, focused).
    pub(crate) fn pressed(&mut self, io: &dyn Inputs, enabled: bool, key: u8) -> bool {
        self.trigger.update(enabled && io.key_down(i32::from(key)))
    }

    /// The test starts at `now_ms` with the wheel in this state, in this mode.
    pub(crate) fn begin(&mut self, input: Option<WheelInput>, now_ms: u64, fake_wheel: bool) {
        self.base = input;
        self.start_ms = now_ms;
        self.fake_wheel = fake_wheel;
        self.ticks = 0;
    }

    /// A real input in use, if any. `repressed`: the trigger key went down again this tick; `input`: the wheel
    /// (or fake wheel) input this tick; `running`: the test runs (else the check before it starts, pads included).
    pub(crate) fn touched(
        &mut self,
        io: &dyn Inputs,
        repressed: bool,
        key: u8,
        input: Option<&WheelInput>,
        running: bool,
        now_ms: u64,
        fake_wheel: bool,
    ) -> Option<String> {
        if repressed {
            return Some("the trigger key pressed again".to_owned());
        }
        if running && fake_wheel != self.fake_wheel {
            return Some("fake_wheel changed in the ini".to_owned());
        }
        if let Some(vk) = first_key(key, &|vk| io.key_down(vk)) {
            return Some(format!("key {vk:#04x}"));
        }
        if running {
            match (input, self.base) {
                (None, _) => return Some("wheel input lost".to_owned()),
                (Some(i), Some(b)) => {
                    let settled = now_ms.saturating_sub(self.start_ms) >= STEER_SETTLE_MS;
                    if let Some(t) = wheel_touched(&b, i, settled) {
                        return Some(t);
                    }
                }
                (Some(_), None) => {}
            }
        } else if let Some(i) = input {
            if let Some(t) = wheel_touched(i, i, false) {
                return Some(t);
            }
        }
        let scan = !running || self.ticks % PAD_EVERY == 0;
        if running {
            self.ticks = self.ticks.wrapping_add(1);
        }
        if scan {
            let virt = io.virtual_slot();
            for slot in (0..4u32).filter(|&s| Some(s) != virt) {
                if let Some(t) = io.pad(slot).and_then(|p| pad_touched(slot, &p)) {
                    return Some(t);
                }
            }
        }
        None
    }
}

/// The settings the pilot runs with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Config {
    /// `autotest = 1`.
    pub enabled: bool,
    pub key: u8,
    pub fake_wheel: bool,
}

/// The runtime's tick for the pilot: the trigger, the start checks, the running test and its aborts.
pub(crate) fn update(
    pilot: &mut Pilot,
    watch: &mut Watch,
    io: &dyn Inputs,
    cfg: Config,
    s: &Sample,
    seat: Option<PlayerVehicle>,
    input: Option<WheelInput>,
) -> Out {
    let pressed = watch.pressed(io, cfg.enabled && s.focused, cfg.key);
    if pilot.active() {
        let touched = if cfg.enabled {
            watch.touched(io, pressed, cfg.key, input.as_ref(), true, s.now_ms, cfg.fake_wheel)
        } else {
            Some("autotest turned off in the ini".to_owned())
        };
        pilot.tick(s, touched.as_deref())
    } else if pressed {
        let touched = watch.touched(io, false, cfg.key, input.as_ref(), false, s.now_ms, cfg.fake_wheel);
        let out = pilot.start(seat, s, input, touched.as_deref());
        if pilot.active() {
            watch.begin(input, s.now_ms, cfg.fake_wheel);
        }
        out
    } else {
        Out::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::{self, XI_HANDBRAKE};
    use wheel_core::settings::Settings;
    use wheel_core::types::{CarState, GearMode, ShifterOut};

    const VEH: usize = 0x1000;
    const GB: u64 = 0xabc0;

    fn car() -> Option<PlayerVehicle> {
        Some(PlayerVehicle { ptr: VEH, handle: 7, driver: true, kind: VehicleKind::Car })
    }

    fn wheel(steer: f32) -> Option<WheelInput> {
        Some(WheelInput { steer, gas: 0.0, brake: 0.0, clutch: 0.0, buttons: 0, pov: None })
    }

    fn sample(now_ms: u64, kmh: f32, gear: i32, rpm: f32) -> Sample {
        Sample {
            now_ms,
            speed_kmh: Some(kmh),
            trusted: true,
            gear: Some(gear),
            rpm,
            identity: (GB, GB),
            waiting: false,
            forward_gears: Some(6),
            vehicle: Some(VEH),
            focused: true,
        }
    }

    fn started() -> Pilot {
        let mut p = Pilot::default();
        let out = p.start(car(), &sample(0, 0.0, 0, 800.0), wheel(0.0), None);
        assert!(p.active(), "{out:?}");
        p
    }

    /// A toy car behind the user's routing: the pilot's controls go through [`drive::drive_pad`] (pedals routed by
    /// gear, R13 handbrake) and the resulting pad drives a crude GTA: LT brakes a car rolling forward and drives
    /// backward otherwise (in any gear: the game's brake-to-reverse), RT drives in a forward gear and brakes in
    /// reverse, A (the handbrake) stops the car, drag slows it. The engaged gear follows the command after 100 ms
    /// (N and R after `nr_delay_ms`).
    #[derive(Debug)]
    struct Sim {
        t: u64,
        v: f32,
        a: f32,
        /// Engaged (drives) and shown (sampled).
        gear: i32,
        shown: i32,
        rpm: f32,
        target: Option<(i32, u64)>,
        settings: Settings,
        nr_delay_ms: u64,
        /// Faults: on a slope the handbrake does not hold (rolls back); the gear flaps R/1 in reverse; the car
        /// lurches to +2 km/h once braked to a stop in reverse; neutral does not rev; first never engages (stays
        /// N); first is shown and driven as 2; the throttle has no effect.
        rolls_back: bool,
        flap: bool,
        lurch: bool,
        lurched: bool,
        /// R13 last tick.
        hb: pedals::HoldState,
        /// The gear engaged under our neutral (what Sequential and Automatic drive in).
        under: i32,
        dead_revs: bool,
        no_first: bool,
        wrong_first: bool,
        no_drive: bool,
        /// In a forward gear with the drive not cut, the car creeps at idle and the handbrake alone does not hold it
        /// (in-game run: 1.3-1.9 km/h in 2nd with the handbrake on).
        creeps: bool,
        /// What the box allows (the sample's forward gears).
        forward_gears: Option<i32>,
    }

    impl Sim {
        fn new() -> Self {
            Sim {
                t: 0,
                v: 0.0,
                a: 0.0,
                gear: 0,
                shown: 0,
                rpm: 800.0,
                target: None,
                settings: Settings::default(),
                nr_delay_ms: 100,
                rolls_back: false,
                flap: false,
                lurch: false,
                lurched: false,
                hb: pedals::HoldState::default(),
                under: 1,
                dead_revs: false,
                no_first: false,
                wrong_first: false,
                no_drive: false,
                creeps: false,
                forward_gears: Some(6),
            }
        }

        fn sample(&self) -> Sample {
            Sample { forward_gears: self.forward_gears, ..sample(self.t, self.v, self.shown, self.rpm) }
        }

        fn toward_zero(&mut self, rate: f32) {
            let d = rate * 0.004;
            if self.v.abs() <= d {
                self.v = 0.0;
            } else {
                self.v -= d * self.v.signum();
            }
        }

        fn step(&mut self, c: Option<Controls>) {
            let Some(c) = c else {
                self.t += 4;
                self.toward_zero(1.0);
                return;
            };
            // The pilot drives with the H-pattern command.
            self.drive(&c.input(), c.command, GearMode::HPattern);
        }

        /// One 4 ms tick with this input, command and gear mode through the user's routing.
        fn drive(&mut self, input: &WheelInput, command: GearCommand, mode: GearMode) {
            self.t += 4;
            let dt = 0.004;
            let before = self.v;
            match command {
                GearCommand::Hold(g) => {
                    if self.target.map(|(t, _)| t) != Some(g) {
                        self.target = Some((g, self.t));
                    }
                    if let Some((g, since)) = self.target {
                        let delay = if g <= 0 { self.nr_delay_ms } else { 100 };
                        if self.t - since >= delay {
                            self.gear = match g {
                                1 if self.no_first => 0,
                                1 if self.wrong_first => 2,
                                g => g,
                            };
                            if self.gear != 0 {
                                self.under = self.gear;
                            }
                        }
                    }
                }
                // Sequential and Automatic: the game drives in the gear our neutral kept engaged.
                _ => {
                    self.target = None;
                    self.gear = self.under;
                }
            }
            self.shown = if self.flap && self.gear == -1 && (self.t / 60) % 2 == 1 { 1 } else { self.gear };
            // The user's routing.
            let out = ShifterOut { command, clutch_disengaged: false, mode, consumed: 0, mode_changed: false };
            let car = CarState { gear: self.shown, rpm: self.rpm, ..CarState::default() };
            let d = drive::drive_pad(&drive::Driving {
                input,
                s: &self.settings,
                out: &out,
                command,
                in_car: true,
                car: Some(car),
                matrix: Some((self.v, self.a)),
                handbrake_held: self.hb,
                steer: None,
                fake_real: None,
            });
            let lt = f32::from(d.pad.lt) / 255.0;
            let rt = f32::from(d.pad.rt) / 255.0;
            let handbrake = d.pad.buttons & XI_HANDBRAKE != 0;
            self.hb = d.hold;
            // The crude game. R13's drive cut: no torque in a forward gear (the gear kept).
            let driven = self.gear > 0 && !d.cut;
            let push = if self.no_drive { 0.0 } else { 1.0 };
            if driven {
                self.v += rt * push * 12.0 * dt;
            } else if self.gear < 0 && rt > 0.0 {
                self.toward_zero(rt * 30.0);
            }
            if lt > 0.0 {
                if self.v > TRUE_STOP_KMH {
                    self.toward_zero(lt * 30.0);
                } else {
                    self.v -= lt * 6.0 * dt;
                }
            }
            // A car that creeps: the handbrake alone does not hold it while driven (in-game run).
            if handbrake && !self.rolls_back && !(self.creeps && driven) {
                self.toward_zero(20.0);
            }
            if self.rolls_back && self.v.abs() < 2.0 {
                self.v -= 3.0 * dt;
            }
            if self.creeps && driven && lt == 0.0 && self.v.abs() < 3.0 {
                self.v += 2.0 * dt;
            }
            self.toward_zero(1.0);
            if self.lurch && !self.lurched && self.gear < 0 && before != 0.0 && self.v == 0.0 {
                self.lurched = true;
                self.v = 2.0;
            }
            self.a = (self.v - before) / dt;
            self.rpm = if self.gear == 0 {
                let target = if self.dead_revs { 800.0 } else { 800.0 + rt * 4000.0 };
                self.rpm + (target - self.rpm) * 0.05
            } else {
                800.0 + self.v.abs() * 100.0
            };
        }
    }

    /// Runs the pilot on the sim until it lets go (at most 60 s): every line and every command sent.
    fn run(sim: Sim) -> (Vec<String>, Vec<GearCommand>) {
        let (lines, cmds, _) = run_keep(sim);
        (lines, cmds)
    }

    /// [`run`], with the sim as the pilot left it.
    fn run_keep(mut sim: Sim) -> (Vec<String>, Vec<GearCommand>, Sim) {
        let mut p = started();
        let mut lines = Vec::new();
        let mut cmds: Vec<GearCommand> = Vec::new();
        let mut c = None;
        for _ in 0..15000 {
            sim.step(c);
            // Never throttle in a gear other than the step's: the throttle only once its gear is shown.
            if let Some(k) = c.filter(|k| k.throttle > 0.0 && !sim.flap) {
                assert_eq!(GearCommand::Hold(sim.shown), k.command, "throttle before the gear is shown: {lines:#?}");
            }
            let out = p.tick(&sim.sample(), None);
            lines.extend(out.lines);
            c = out.controls;
            if let Some(k) = c {
                if cmds.last() != Some(&k.command) {
                    cmds.push(k.command);
                }
                assert_eq!(k.input().steer, 0.0, "steering held centred");
            }
            if !p.active() {
                assert!(c.is_none() && out.ended, "inputs released when the pilot stops");
                return (lines, cmds, sim);
            }
        }
        panic!("the pilot never stopped: {lines:#?}");
    }

    fn step_line<'a>(lines: &'a [String], step: char) -> &'a str {
        let prefix = format!("autotest: step {step} ");
        lines
            .iter()
            .find(|l| l.starts_with(&prefix) && (l.contains(" PASS (") || l.contains(" FAIL (")))
            .map(String::as_str)
            .unwrap_or_else(|| panic!("no verdict for step {step}: {lines:#?}"))
    }

    fn all_pass(lines: &[String]) {
        for s in NAMES {
            assert!(step_line(lines, s).contains(" PASS ("), "{s}: {lines:#?}");
        }
        assert_eq!(lines.last().map(String::as_str), Some("autotest: summary 8/8 PASS"));
    }

    #[test]
    fn a_good_car_passes_every_step_in_order() {
        let (lines, cmds) = run(Sim::new());
        all_pass(&lines);
        assert_eq!(
            cmds,
            [
                GearCommand::Hold(1),
                GearCommand::Hold(2),
                GearCommand::Hold(0),
                GearCommand::Hold(1),
                GearCommand::Hold(-1),
                GearCommand::Hold(1),
                GearCommand::Hold(0)
            ],
            "1st, 2nd (and braking in it), neutral, 1st, reverse (and braking in it), 1st then neutral (a real N)"
        );
        assert!(lines.iter().any(|l| l == "autotest: done; normal control restored"));
        // Each step is announced before its verdict, in order.
        let order: Vec<char> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("autotest: step "))
            .filter(|l| l.as_bytes().get(1) == Some(&b':'))
            .filter_map(|l| l.chars().next())
            .collect();
        assert_eq!(order, ['b', 'c', 'd', 'e', 'f', 'g', 'h'], "a is announced by start");
        assert!(step_line(&lines, 'a').contains("gear 1, 0.0 -> 20."), "{}", step_line(&lines, 'a'));
        assert!(step_line(&lines, 'e').contains("downshift test skipped"));
        // R13: the handbrake brings both stops to a true stop.
        assert!(step_line(&lines, 'c').contains("end +0.00 km/h"), "{}", step_line(&lines, 'c'));
        assert!(step_line(&lines, 'g').contains("end +0.00 km/h"), "{}", step_line(&lines, 'g'));
    }

    #[test]
    fn neutral_and_reverse_engaging_400_ms_late_still_pass() {
        let (lines, _) = run(Sim { nr_delay_ms: 400, ..Sim::new() });
        all_pass(&lines);
        assert!(step_line(&lines, 'd').contains("N shown after 40"), "{}", step_line(&lines, 'd'));
        assert!(step_line(&lines, 'f').contains("R shown after 40"), "{}", step_line(&lines, 'f'));
    }

    #[test]
    fn each_step_drives_its_controls() {
        assert_eq!(controls(0, true), Controls { command: GearCommand::Hold(1), throttle: 0.5, brake: 0.0 });
        assert_eq!(controls(1, true), Controls { command: GearCommand::Hold(2), throttle: 0.5, brake: 0.0 });
        assert_eq!(controls(2, true), Controls { command: GearCommand::Hold(2), throttle: 0.0, brake: 1.0 });
        assert_eq!(controls(3, true), Controls { command: GearCommand::Hold(0), throttle: 1.0, brake: 0.0 });
        assert_eq!(controls(4, true), Controls { command: GearCommand::Hold(1), throttle: 0.0, brake: 0.0 });
        assert_eq!(controls(5, true), Controls { command: GearCommand::Hold(-1), throttle: 0.4, brake: 0.0 });
        assert_eq!(controls(6, true), Controls { command: GearCommand::Hold(-1), throttle: 0.0, brake: 1.0 });
        // h: 1st until it is shown (so N leaves 1st engaged under it, not R), then neutral; the brake held throughout,
        // never any throttle.
        assert_eq!(controls(7, false), Controls { command: GearCommand::Hold(1), throttle: 0.0, brake: 1.0 });
        assert_eq!(controls(7, true), Controls { command: GearCommand::Hold(0), throttle: 0.0, brake: 1.0 });
        // Until the step's gear is shown: no throttle (the brake and the command stay).
        for step in 0..STEPS - 1 {
            let (shown, waiting) = (controls(step, true), controls(step, false));
            assert_eq!(waiting, Controls { throttle: 0.0, ..shown }, "step {step}");
        }
        let i = controls(5, true).input();
        assert_eq!((i.steer, i.gas, i.brake, i.clutch, i.buttons, i.pov), (0.0, 0.4, 0.0, 0.0, 0, None));
    }

    #[test]
    fn step_a_ends_at_20_kmh_and_needs_gear_1() {
        let mut p = started();
        // Still in N: no throttle yet.
        assert_eq!(p.tick(&sample(4, 0.0, 0, 800.0), None).controls, Some(controls(0, false)));
        let out = p.tick(&sample(104, 5.0, 1, 2000.0), None);
        assert_eq!(out.controls, Some(controls(0, true)));
        assert!(out.lines.is_empty());
        let out = p.tick(&sample(3000, 20.4, 1, 3500.0), None);
        assert_eq!(
            out.lines.first().map(String::as_str),
            Some("autotest: step a PASS (gear 1, 0.0 -> 20.4 km/h in 3.00 s, rpm peak 3500)")
        );
        assert_eq!(
            out.lines.get(1).map(String::as_str),
            Some("autotest: step b: 2nd, throttle 0.5 for 2 s (or until 35 km/h)")
        );
        assert_eq!(out.controls, Some(controls(1, false)), "2nd not shown yet");
        // 1st shown as 2nd: never throttled in the wrong gear, so step a times out.
        let (lines, _) = run(Sim { wrong_first: true, ..Sim::new() });
        let a = step_line(&lines, 'a');
        assert!(a.contains(" FAIL (timeout after 8.0 s: 0.0 -> 0.0 km/h, gear 2,"), "{lines:#?}");
    }

    #[test]
    fn step_b_lasts_2_s_or_until_35_kmh() {
        let mut p = started();
        p.tick(&sample(1000, 20.0, 1, 3000.0), None);
        let out = p.tick(&sample(1100, 21.0, 2, 2500.0), None);
        assert!(out.lines.is_empty(), "{out:?}");
        assert_eq!(out.controls, Some(controls(1, true)));
        let out = p.tick(&sample(2999, 30.0, 2, 3000.0), None);
        assert!(out.lines.is_empty());
        let out = p.tick(&sample(3000, 31.0, 2, 3000.0), None);
        assert!(
            out.lines
                .first()
                .is_some_and(|l| l.starts_with("autotest: step b PASS (gear 2 (2 shown after 100 ms), 20.0 -> 31.0 km/h")),
            "{out:?}"
        );
        assert_eq!(out.controls, Some(controls(2, true)));
        // 35 km/h ends it early.
        let mut p = started();
        p.tick(&sample(1000, 20.0, 1, 3000.0), None);
        let out = p.tick(&sample(1500, 35.5, 2, 3000.0), None);
        assert!(out.lines.first().is_some_and(|l| l.starts_with("autotest: step b PASS")), "{out:?}");
    }

    #[test]
    fn step_b_is_skipped_when_the_box_allows_fewer_than_2_forward_gears() {
        // Run 7: a box allowing 1st only. Step b would wait for a 2nd that never shows (throttle withheld, the car
        // coasting to a stop): skipped, neither pass nor fail; c follows at once.
        let mut p = started();
        let one = |now, kmh, gear, rpm| Sample { forward_gears: Some(1), ..sample(now, kmh, gear, rpm) };
        let out = p.tick(&one(1000, 20.0, 1, 1300.0), None);
        assert_eq!(
            out.lines,
            vec![
                "autotest: step a PASS (gear 1, 0.0 -> 20.0 km/h in 1.00 s, rpm peak 1300)".to_owned(),
                "autotest: step b SKIP (only 1 forward gear(s))".to_owned(),
                "autotest: step c: brake 1.0 to a stop, held 1.5 s (no reverse: never below -1 km/h)".to_owned(),
            ]
        );
        assert_eq!(out.controls, Some(controls(2, false)));
        // Unknown (not read yet): step b runs.
        let mut p = started();
        let out = p.tick(&Sample { forward_gears: None, ..sample(1000, 20.0, 1, 1300.0) }, None);
        assert_eq!(out.lines.get(1).map(String::as_str), Some("autotest: step b: 2nd, throttle 0.5 for 2 s (or until 35 km/h)"));
        // A whole run in such a car: 7 steps run, all pass, b listed as skipped.
        let (lines, _) = run(Sim { forward_gears: Some(1), ..Sim::new() });
        assert!(lines.iter().any(|l| l == "autotest: step b SKIP (only 1 forward gear(s))"), "{lines:#?}");
        assert!(!lines.iter().any(|l| l.starts_with("autotest: step b PASS") || l.starts_with("autotest: step b FAIL")));
        assert_eq!(lines.last().map(String::as_str), Some("autotest: summary 7/7 PASS (skipped: b)"), "{lines:#?}");
    }

    #[test]
    fn step_c_allows_rocking_back_to_minus_1_kmh() {
        // Run 8: the car rocked back to -0.51 km/h on the handbrake stop: a pass now; below -1 km/h still fails.
        let mut p = at_step_c();
        p.tick(&sample(4000, 1.0, 2, 800.0), None);
        p.tick(&sample(4500, -0.51, 2, 800.0), None);
        let out = p.tick(&sample(5500, -0.1, 2, 800.0), None);
        assert!(out.lines.first().is_some_and(|l| l.starts_with("autotest: step c PASS (")), "{out:?}");
        let mut p = at_step_c();
        p.tick(&sample(4000, 1.0, 2, 800.0), None);
        p.tick(&sample(4500, -1.2, 2, 800.0), None);
        let out = p.tick(&sample(5500, -0.1, 2, 800.0), None);
        let line = out.lines.first().cloned().unwrap_or_default();
        assert!(line.starts_with("autotest: step c FAIL (") && line.contains("lowest -1.20 km/h"), "{out:?}");
    }

    /// A pilot at the start of step c (after a at 1.0 s, b at 3.0 s, 30 km/h in 2nd).
    fn at_step_c() -> Pilot {
        let mut p = started();
        p.tick(&sample(1000, 20.0, 1, 3000.0), None);
        p.tick(&sample(3000, 30.0, 2, 3000.0), None);
        p
    }

    #[test]
    fn step_c_holds_1_5_s_from_under_2_kmh_and_needs_a_true_stop() {
        let mut p = at_step_c();
        assert!(p.tick(&sample(3500, 10.0, 2, 1500.0), None).lines.is_empty());
        assert!(p.tick(&sample(4000, 1.5, 2, 800.0), None).lines.is_empty(), "under 2 km/h at 4.0 s");
        assert!(p.tick(&sample(4100, 0.0, 2, 800.0), None).lines.is_empty());
        assert!(p.tick(&sample(5499, 0.0, 2, 800.0), None).lines.is_empty());
        let out = p.tick(&sample(5500, -0.2, 2, 800.0), None);
        assert_eq!(
            out.lines.first().map(String::as_str),
            Some(
                "autotest: step c PASS (under 2 km/h after 1.00 s at +1.50 km/h (brake released), held 1.5 s; end \
                 -0.20 km/h, at most 1.50 km/h in the hold, lowest -0.20 km/h, gear 2)"
            )
        );
        assert_eq!(out.controls, Some(controls(3, false)), "N not shown yet: no throttle");
        // Coasting: still rolling at the end of the window (no true stop): FAIL.
        let mut p = at_step_c();
        p.tick(&sample(4000, 1.9, 2, 800.0), None);
        let out = p.tick(&sample(5500, 0.6, 2, 800.0), None);
        assert!(out.lines.first().is_some_and(|l| l.starts_with("autotest: step c FAIL (")), "{out:?}");
        // Speeding up again within the window (over 2 km/h): FAIL even if stopped at the end.
        let mut p = at_step_c();
        p.tick(&sample(4000, 1.0, 2, 800.0), None);
        p.tick(&sample(4500, 2.5, 2, 800.0), None);
        let out = p.tick(&sample(5500, 0.0, 2, 800.0), None);
        assert!(out.lines.first().is_some_and(|l| l.contains("FAIL") && l.contains("at most 2.50 km/h")), "{out:?}");
        // Faster at the end than when the window opened (growing): FAIL.
        let mut p = at_step_c();
        p.tick(&sample(4000, 0.1, 2, 800.0), None);
        let out = p.tick(&sample(5500, -0.45, 2, 800.0), None);
        assert!(out.lines.first().is_some_and(|l| l.starts_with("autotest: step c FAIL (")), "{out:?}");
    }

    #[test]
    fn step_c_fails_when_the_car_rolls_back() {
        let (lines, _) = run(Sim { rolls_back: true, ..Sim::new() });
        let c = step_line(&lines, 'c');
        assert!(c.contains(" FAIL (") && c.contains("lowest -"), "{lines:#?}");
    }

    #[test]
    fn step_d_needs_the_revs_to_rise_from_when_n_shows() {
        let (lines, _) = run(Sim { dead_revs: true, ..Sim::new() });
        let d = step_line(&lines, 'd');
        assert!(d.contains(" FAIL (N shown after "), "{d}");
        assert!(d.contains("; rpm 800 -> peak 800 (+0, needed +300), |speed| at most 0.00 km/h, gear N)"), "{d}");
        let (lines, _) = run(Sim::new());
        assert!(step_line(&lines, 'd').contains(" PASS (N shown after "), "{lines:#?}");
        // The window and the start revs count from N shown.
        let mut p = at_step_c();
        p.tick(&sample(4000, 0.0, 2, 800.0), None);
        p.tick(&sample(5500, 0.0, 2, 800.0), None); // c done at 5.5 s
        assert_eq!(p.tick(&sample(5700, 0.0, 2, 3000.0), None).controls, Some(controls(3, false)));
        assert_eq!(p.tick(&sample(5900, 0.0, 0, 900.0), None).controls, Some(controls(3, true)));
        assert!(p.tick(&sample(6899, 0.0, 0, 5000.0), None).lines.is_empty());
        let out = p.tick(&sample(6900, 0.0, 0, 5000.0), None);
        assert_eq!(
            out.lines.first().map(String::as_str),
            Some(
                "autotest: step d PASS (N shown after 400 ms; rpm 900 -> peak 5000 (+4100, needed +300), |speed| at \
                 most 0.00 km/h, gear N)"
            )
        );
    }

    #[test]
    fn first_never_engaging_times_out_step_a() {
        let (lines, _) = run(Sim { no_first: true, ..Sim::new() });
        assert!(step_line(&lines, 'a').contains(" FAIL (timeout after 8.0 s"), "{lines:#?}");
        assert!(lines
            .iter()
            .any(|l| l == "autotest: ABORT during step a: the step timed out; inputs released, normal control restored"));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("autotest: summary 0/8 PASS (failed: a; not run: b, c, d, e, f, g, h)")
        );
    }

    #[test]
    fn step_f_fails_on_r_1_flapping() {
        let (lines, _) = run(Sim { flap: true, ..Sim::new() });
        let f = step_line(&lines, 'f');
        assert!(f.contains(" FAIL ("), "{lines:#?}");
        assert!(!f.contains(" 0 gear change(s) after R"), "{f}");
    }

    #[test]
    fn step_g_fails_on_a_forward_lurch() {
        let (lines, _) = run(Sim { lurch: true, ..Sim::new() });
        let g = step_line(&lines, 'g');
        assert!(g.contains(" FAIL (") && g.contains("highest +2.00 km/h"), "{lines:#?}");
        assert!(lines.last().is_some_and(|l| l.starts_with("autotest: summary 7/8 PASS (failed: g)")), "{lines:#?}");
    }

    /// A pilot at step h, every earlier step passed, the car stopped in R (as step g leaves it).
    fn at_step_h() -> Pilot {
        let mut p = started();
        // Straight to h, through the private state: every earlier step done.
        if let Some(r) = p.run.as_mut() {
            r.step = 7;
            r.passed = 7;
            r.track = Track::new(0, 0.0, 800.0, Some(-1));
        }
        p
    }

    #[test]
    fn step_h_ends_in_a_real_neutral_through_first_then_lets_go() {
        let mut p = at_step_h();
        // From R: 1st first, so neutral leaves 1st engaged under it (our neutral keeps the engaged gear), not R.
        let first = Controls { command: GearCommand::Hold(1), throttle: 0.0, brake: 1.0 };
        let out = p.tick(&sample(100, 0.0, -1, 800.0), None);
        assert_eq!(out.controls, Some(first));
        let out = p.tick(&sample(600, 0.0, -1, 800.0), None);
        assert!(out.lines.is_empty(), "no verdict while R is shown: {:?}", out.lines);
        assert_eq!(out.controls, Some(first));
        // 1st shown: neutral.
        let neutral = Controls { command: GearCommand::Hold(0), throttle: 0.0, brake: 1.0 };
        let out = p.tick(&sample(800, 0.0, 1, 800.0), None);
        assert_eq!((out.controls, out.lines.is_empty()), (Some(neutral), true));
        let out = p.tick(&sample(900, 0.0, 0, 800.0), None);
        assert_eq!((out.controls, out.lines.is_empty()), (Some(neutral), true));
        let out = p.tick(&sample(1396, 0.0, 0, 800.0), None);
        assert_eq!((out.controls, out.lines.is_empty()), (Some(neutral), true), "{:?}", out.lines);
        // N shown for 0.5 s: passed, control back to the driver.
        let out = p.tick(&sample(1400, 0.0, 0, 800.0), None);
        assert_eq!(
            out.lines.first().map(String::as_str),
            Some(
                "autotest: step h PASS (gear N, 1st engaged under it: 1 shown after 800 ms, N 100 ms later; |speed| at \
                 most 0.00 km/h, 1 gear change(s) after 1)"
            )
        );
        assert_eq!(out.lines.last().map(String::as_str), Some("autotest: summary 8/8 PASS"));
        assert_eq!((out.controls, out.ended), (None, true));
        assert!(!p.active());
        // Not running: nothing.
        assert_eq!(p.tick(&sample(1500, 0.0, 0, 800.0), None), Out::default());
    }

    #[test]
    fn step_h_never_passes_on_neutral_over_reverse() {
        // N shown while 1st never was (our cut with R still engaged under it): not a real N, the step times out.
        let mut p = at_step_h();
        for t in (4..8000).step_by(4) {
            let out = p.tick(&sample(t, 0.0, 0, 800.0), None);
            assert!(out.lines.is_empty(), "{t} ms: {:?}", out.lines);
        }
        let out = p.tick(&sample(8000, 0.0, 0, 800.0), None);
        let first = out.lines.first().cloned().unwrap_or_default();
        assert!(first.starts_with("autotest: step h FAIL (timeout after 8.0 s"), "{first}");
        assert_eq!(out.lines.last().map(String::as_str), Some("autotest: summary 7/8 PASS (failed: h)"));
        assert_eq!((out.controls, out.ended), (None, true));
    }

    #[test]
    fn step_c_stops_a_car_that_creeps_in_gear() {
        // In-game run: the handbrake on, the car still crept 1.3-1.9 km/h in 2nd (driven at idle): the drive is cut too.
        let (lines, _) = run(Sim { creeps: true, ..Sim::new() });
        all_pass(&lines);
        assert!(step_line(&lines, 'c').contains("end +0.00 km/h"), "{}", step_line(&lines, 'c'));
    }

    #[test]
    fn step_h_fails_on_an_n_1_n_flap_or_a_car_moving() {
        // N, then 1st again, then N: a flapping box, not a steady N.
        let mut p = at_step_h();
        for (t, g) in [(100, -1), (300, 1), (400, 0), (500, 1), (600, 0), (896, 0)] {
            let out = p.tick(&sample(t, 0.0, g, 800.0), None);
            assert!(out.lines.is_empty(), "{t}: {:?}", out.lines);
        }
        let out = p.tick(&sample(900, 0.0, 0, 800.0), None);
        let line = out.lines.first().cloned().unwrap_or_default();
        assert!(line.starts_with("autotest: step h FAIL (gear N, 1st engaged under it") && line.contains(", 3 gear change(s) after 1)"), "{line}");
        // The car moving (2.5 km/h) during h: failed too (the brake holds it throughout).
        let mut p = at_step_h();
        for (t, g, v) in [(100, -1, 0.0), (300, 1, 1.0), (400, 0, 2.5), (896, 0, 1.0)] {
            assert!(p.tick(&sample(t, v, g, 800.0), None).lines.is_empty());
        }
        let out = p.tick(&sample(900, 0.0, 0, 800.0), None);
        let line = out.lines.first().cloned().unwrap_or_default();
        assert!(line.starts_with("autotest: step h FAIL (") && line.contains("|speed| at most 2.50 km/h"), "{line}");
    }

    #[test]
    fn steps_c_and_g_trace_the_hold_every_250_ms() {
        let mut p = started();
        assert_eq!(p.stop_trace(0, true, true, Some(0.5)), None, "step a: nothing");
        if let Some(r) = p.run.as_mut() {
            r.step = 2;
        }
        assert_eq!(
            p.stop_trace(1000, true, true, Some(1.4)).as_deref(),
            Some("autotest: step c: handbrake 1, drive cut 1, +1.40 km/h")
        );
        assert_eq!(p.stop_trace(1200, true, true, Some(1.3)), None, "within 250 ms");
        assert_eq!(
            p.stop_trace(1250, false, false, None).as_deref(),
            Some("autotest: step c: handbrake 0, drive cut 0, ? km/h")
        );
        if let Some(r) = p.run.as_mut() {
            r.step = 6;
        }
        assert!(p.stop_trace(1500, true, false, Some(-0.3)).is_some_and(|l| l.starts_with("autotest: step g: ")));
        if let Some(r) = p.run.as_mut() {
            r.step = 7;
        }
        assert_eq!(p.stop_trace(2000, true, true, Some(0.0)), None, "step h: nothing");
        assert_eq!(Pilot::default().stop_trace(0, true, true, Some(0.0)), None, "not running");
    }

    fn idle() -> WheelInput {
        WheelInput { steer: 0.01, gas: 0.0, brake: 0.0, clutch: 0.0, buttons: 0, pov: None }
    }

    #[test]
    fn after_the_pilot_neutral_is_kept_until_the_drivers_first_input() {
        let seq = GearCommand::Sequential(0);
        let mut a = AfterPilot::default();
        assert_eq!(a.command(&idle(), seq), seq, "not started: the driver's command");
        a.start();
        assert!(a.active());
        for _ in 0..3 {
            assert_eq!(a.command(&idle(), seq), GearCommand::Hold(0), "kept");
        }
        // Small noise is no input.
        let noise = WheelInput { steer: 0.025, gas: 0.05, brake: 0.08, ..idle() };
        assert_eq!(a.command(&noise, seq), GearCommand::Hold(0));
        // Each first input lets go at once (that tick drives with the driver's command), for good.
        let inputs = [
            (WheelInput { gas: 0.3, ..idle() }, seq),
            (WheelInput { brake: 0.3, ..idle() }, seq),
            (WheelInput { clutch: 0.5, ..idle() }, seq),
            (WheelInput { steer: 0.05, ..idle() }, seq),
            (WheelInput { buttons: 1 << 4, ..idle() }, seq),
            (WheelInput { pov: Some(0), ..idle() }, seq),
            (idle(), GearCommand::Sequential(1)),
            (idle(), GearCommand::Hold(1)),
        ];
        for (i, (input, cmd)) in inputs.into_iter().enumerate() {
            let mut a = AfterPilot::default();
            a.start();
            assert_eq!(a.command(&idle(), seq), GearCommand::Hold(0), "{i}");
            assert_eq!(a.command(&input, cmd), cmd, "{i}: {input:?} {cmd:?}");
            assert!(!a.active(), "{i}");
            assert_eq!(a.command(&idle(), seq), seq, "{i}: for good");
        }
        let mut a = AfterPilot::default();
        a.start();
        a.clear();
        assert!(!a.active());
        assert_eq!(a.command(&idle(), GearCommand::Automatic), GearCommand::Automatic);
    }

    #[test]
    fn sequential_and_automatic_do_not_creep_after_the_pilot() {
        for (mode, cmd) in [(GearMode::Sequential, GearCommand::Sequential(0)), (GearMode::Automatic, GearCommand::Automatic)] {
            // Without our neutral: the game drives in 1st (kept under N by step h) and the car creeps.
            let (lines, _, mut free) = run_keep(Sim { creeps: true, ..Sim::new() });
            all_pass(&lines);
            for _ in 0..500 {
                free.drive(&idle(), cmd, mode);
            }
            assert!(free.v > 1.0, "{mode:?}: the sim must creep without it ({:.2} km/h)", free.v);
            // With it: N kept, the car stays put until the driver's first input.
            let (_, _, mut sim) = run_keep(Sim { creeps: true, ..Sim::new() });
            let mut after = AfterPilot::default();
            after.start();
            for _ in 0..500 {
                let c = after.command(&idle(), cmd);
                sim.drive(&idle(), c, mode);
            }
            assert!(sim.v.abs() < 0.1 && sim.shown == 0, "{mode:?}: {:.2} km/h, gear {}", sim.v, sim.shown);
            assert_eq!(after.command(&WheelInput { gas: 0.4, ..idle() }, cmd), cmd, "{mode:?}");
        }
    }

    #[test]
    fn a_step_times_out_after_8_s_and_stops_the_test() {
        let mut p = started();
        assert!(p.tick(&sample(7996, 10.0, 1, 2000.0), None).controls.is_some());
        let out = p.tick(&sample(8000, 10.0, 1, 2000.0), None);
        assert_eq!((out.controls, out.ended), (None, true));
        assert_eq!(
            out.lines.first().map(String::as_str),
            Some("autotest: step a FAIL (timeout after 8.0 s: 0.0 -> 10.0 km/h, gear 1, rpm peak 2000)")
        );
        assert!(!p.active());
        let (lines, _) = run(Sim { no_drive: true, ..Sim::new() });
        assert!(step_line(&lines, 'a').contains("timeout"));
    }

    fn aborted_by(s: Sample, touched: Option<&str>, reason: &str) {
        let mut p = started();
        p.tick(&sample(4, 1.0, 1, 900.0), None);
        let out = p.tick(&s, touched);
        assert_eq!((out.controls, out.ended), (None, true), "{reason}");
        assert!(!p.active(), "{reason}");
        let first = out.lines.first().cloned().unwrap_or_default();
        assert!(first.starts_with("autotest: ABORT during step a: "), "{first}");
        assert!(first.contains(reason), "{first} should say {reason}");
        assert!(first.ends_with("; inputs released, normal control restored"), "{first}");
        assert_eq!(
            out.lines.get(1).map(String::as_str),
            Some("autotest: summary 0/8 PASS (not run: a, b, c, d, e, f, g, h)")
        );
    }

    #[test]
    fn any_danger_aborts_at_once() {
        let ok = sample(8, 2.0, 1, 900.0);
        aborted_by(ok, Some("pad 0: buttons 0x1000"), "input touched: pad 0: buttons 0x1000");
        aborted_by(Sample { focused: false, ..ok }, None, "lost focus");
        aborted_by(Sample { vehicle: None, ..ok }, None, "left the driver's seat");
        aborted_by(Sample { vehicle: Some(VEH + 8), ..ok }, None, "left the driver's seat");
        aborted_by(Sample { gear: None, ..ok }, None, "no longer taken over");
        aborted_by(Sample { identity: (GB, 0), ..ok }, None, "link changed");
        aborted_by(Sample { identity: (GB + 8, GB + 8), ..ok }, None, "link changed");
        aborted_by(Sample { trusted: false, ..ok }, None, "matrix speed is no longer trusted");
        aborted_by(Sample { speed_kmh: Some(40.5), ..ok }, None, "40.5 km/h, over 40 km/h");
        aborted_by(Sample { speed_kmh: Some(-41.0), ..ok }, None, "over 40 km/h");
        aborted_by(Sample { speed_kmh: Some(f32::NAN), now_ms: 1100, ..ok }, None, "no speed reading for 1000 ms");
        aborted_by(Sample { speed_kmh: None, now_ms: 1100, ..ok }, None, "no speed reading");
        // A missing speed for less than a second is tolerated (the last one stands).
        let mut p = started();
        let out = p.tick(&Sample { speed_kmh: None, ..sample(900, 0.0, 1, 800.0) }, None);
        assert!(p.active() && out.controls.is_some(), "{out:?}");
    }

    #[test]
    fn the_summary_lists_failures_and_steps_not_run() {
        let mut p = started();
        p.tick(&sample(3000, 20.0, 2, 3000.0), None); // a FAIL (gear 2)
        let out = p.tick(&Sample { focused: false, ..sample(3004, 20.0, 2, 3000.0) }, None);
        assert_eq!(
            out.lines.last().map(String::as_str),
            Some("autotest: summary 0/8 PASS (failed: a; not run: b, c, d, e, f, g, h)")
        );
    }

    #[test]
    fn it_starts_only_when_everything_is_ready() {
        let s = sample(0, 0.5, 1, 800.0);
        let refused = |seat, s: Sample, input, touched: Option<&str>, why: &str| {
            let mut p = Pilot::default();
            let out = p.start(seat, &s, input, touched);
            assert!(!p.active(), "{why}");
            assert_eq!((out.controls, out.ended), (None, false));
            assert_eq!(out.lines.len(), 1, "{out:?}");
            assert!(out.lines[0].starts_with("autotest: refused: "), "{:?}", out.lines);
            assert!(out.lines[0].contains(why), "{:?} should say {why}", out.lines);
        };
        refused(None, s, wheel(0.0), None, "not driving a car (on foot)");
        let mut v = car();
        if let Some(v) = v.as_mut() {
            v.driver = false;
        }
        refused(v, s, wheel(0.0), None, "not driving a car (passenger of a Car)");
        let quad = Some(PlayerVehicle { ptr: VEH, handle: 7, driver: true, kind: VehicleKind::Quad });
        refused(quad, s, wheel(0.0), None, "not driving a car (Quad)");
        let bike = Some(PlayerVehicle { ptr: VEH, handle: 7, driver: true, kind: VehicleKind::Bike });
        refused(bike, s, wheel(0.0), None, "not driving a car (Bike)");
        // Not in a car: told even with no wheel input and no gearbox (run 6: nothing was logged on a bike).
        refused(bike, Sample { gear: None, identity: (0, 0), speed_kmh: None, ..s }, None, None, "(Bike)");
        refused(None, Sample { gear: None, identity: (0, 0), vehicle: None, ..s }, None, None, "(on foot)");
        refused(car(), Sample { gear: None, ..s }, wheel(0.0), None, "not taken over");
        refused(car(), Sample { identity: (0, 0), ..s }, wheel(0.0), None, "not taken over");
        // Back in a parked car whose gearbox has not run since: drive first (it is taken over as soon as it moves).
        let parked = Sample { gear: None, identity: (0, GB), waiting: true, ..s };
        refused(
            car(),
            parked,
            wheel(0.0),
            None,
            "the car's gearbox has not run since you got in: drive a few metres, then stop",
        );
        refused(car(), s, None, None, "no wheel input");
        refused(car(), Sample { speed_kmh: None, ..s }, wheel(0.0), None, "no speed reading");
        refused(car(), Sample { trusted: false, ..s }, wheel(0.0), None, "matrix speed is not trusted");
        refused(car(), Sample { speed_kmh: Some(2.0), ..s }, wheel(0.0), None, "moving at 2.0 km/h");
        refused(car(), Sample { speed_kmh: Some(-3.5), ..s }, wheel(0.0), None, "moving at -3.5 km/h");
        refused(car(), Sample { speed_kmh: Some(f32::NAN), ..s }, wheel(0.0), None, "moving at NaN km/h");
        refused(car(), s, wheel(0.03), None, "the wheel is not centred (+0.030 of the range");
        refused(car(), s, wheel(-0.2), None, "the wheel is not centred (-0.200");
        refused(car(), s, wheel(f32::NAN), None, "the wheel is not centred");
        refused(car(), s, wheel(0.0), Some("key 0x57"), "release every control first (key 0x57)");
        refused(car(), Sample { focused: false, ..s }, wheel(0.0), None, "not focused");
        // Ready (the wheel within 0.03 of the centre): started, by the exact link or by the finder.
        let mut p = Pilot::default();
        let out = p.start(car(), &s, wheel(-0.029), None);
        assert!(p.active());
        assert_eq!(out.controls, None);
        assert_eq!(
            out.lines,
            [
                "autotest: starting (vehicle 0x1000, gearbox 0xabc0 by exact link, 0.5 km/h, gear 1); steering held \
                 centred, any input aborts",
                "autotest: step a: 1st, throttle 0.5 until 20 km/h"
            ]
        );
        // A second press while it runs starts nothing (the watch reports it as an abort).
        assert_eq!(p.start(car(), &s, wheel(0.0), None), Out::default());
        let mut p = Pilot::default();
        let out = p.start(car(), &Sample { identity: (GB, 0), ..s }, wheel(0.0), None);
        assert!(out.lines[0].contains("by throttle finder"), "{out:?}");
        // The first tick drives step a (1st already shown).
        assert_eq!(
            p.tick(&Sample { identity: (GB, 0), ..sample(4, 0.5, 1, 800.0) }, None).controls,
            Some(controls(0, true))
        );
    }

    #[test]
    fn a_pad_in_use_is_told() {
        assert_eq!(pad_touched(0, &PadOut::default()), None);
        let rest = PadOut { lx: 3000, ly: -2500, rx: 7999, ry: -8000, lt: 30, rt: 12, buttons: 0 };
        assert_eq!(pad_touched(1, &rest), None, "drift and resting triggers are not use");
        assert_eq!(pad_touched(2, &PadOut { buttons: 0x1000, ..rest }).as_deref(), Some("pad 2: buttons 0x1000"));
        assert_eq!(pad_touched(0, &PadOut { lt: 31, ..rest }).as_deref(), Some("pad 0: triggers LT 31 RT 12"));
        assert_eq!(pad_touched(0, &PadOut { ly: -32768, ..rest }).as_deref(), Some("pad 0: left stick 3000 -32768"));
        assert_eq!(pad_touched(3, &PadOut { rx: 8001, ..rest }).as_deref(), Some("pad 3: right stick 8001 -8000"));
    }

    #[test]
    fn the_wheel_in_use_is_told_against_its_start() {
        let base = WheelInput { steer: 0.02, gas: 0.0, brake: 0.0, clutch: 0.0, buttons: 1 << 8, pov: None };
        assert_eq!(wheel_touched(&base, &base, true), None);
        let near = WheelInput { steer: 0.039, gas: 0.1, brake: 0.05, ..base };
        assert_eq!(wheel_touched(&base, &near, true), None, "noise is not use");
        let turned = WheelInput { steer: -0.001, ..base };
        assert!(wheel_touched(&base, &turned, true).is_some_and(|t| t.contains("wheel turned")), "over 0.02");
        assert_eq!(wheel_touched(&base, &turned, false), None, "steering not checked while settling");
        assert!(wheel_touched(&base, &WheelInput { brake: 0.4, ..base }, false).is_some_and(|t| t.contains("brake 0.40")));
        assert!(wheel_touched(&base, &WheelInput { clutch: 1.0, ..base }, true).is_some());
        assert_eq!(
            wheel_touched(&base, &WheelInput { buttons: 1 << 8 | 1, ..base }, true).as_deref(),
            Some("wheel buttons 0x1")
        );
        assert_eq!(wheel_touched(&base, &WheelInput { buttons: 0, ..base }, true).as_deref(), Some("wheel buttons 0x100"));
        assert_eq!(wheel_touched(&base, &WheelInput { pov: Some(9000), ..base }, true).as_deref(), Some("wheel hat"));
        let nan = WheelInput { steer: f32::NAN, gas: f32::NAN, ..base };
        assert_eq!(wheel_touched(&base, &nan, true), None, "never panics on NaN");
        // A pedal held at the start is still use (refused).
        let held = WheelInput { brake: 0.8, ..base };
        assert!(wheel_touched(&held, &held, false).is_some());
    }

    #[test]
    fn any_key_but_the_trigger_is_told() {
        const DELETE: u8 = 0x2E;
        assert_eq!(first_key(DELETE, &|_| false), None);
        assert_eq!(first_key(DELETE, &|vk| vk == 0x2E), None, "the trigger key itself");
        assert_eq!(first_key(DELETE, &|vk| vk == 0x2E || vk == 0x57), Some(0x57));
        assert_eq!(first_key(DELETE, &|vk| vk == 0x01), Some(0x01), "mouse buttons too");
        assert_eq!(first_key(DELETE, &|vk| vk == 0xFE), Some(0xFE));
        assert_eq!(first_key(DELETE, &|vk| vk == 0xFF || vk == 0), None, "only 1..=254");
    }

    #[test]
    fn the_trigger_counts_presses_not_holds() {
        let mut e = Edge::default();
        assert!(!e.update(false));
        assert!(e.update(true));
        assert!(!e.update(true), "held: one press");
        assert!(!e.update(false));
        assert!(e.update(true), "pressed again");
    }

    /// Scripted keys and pads.
    #[derive(Default)]
    struct Io {
        keys: Vec<i32>,
        pads: [Option<PadOut>; 4],
        virt: Option<u32>,
        pad_reads: std::cell::Cell<u32>,
    }

    impl Inputs for Io {
        fn key_down(&self, vk: i32) -> bool {
            self.keys.contains(&vk)
        }
        fn pad(&self, slot: u32) -> Option<PadOut> {
            self.pad_reads.set(self.pad_reads.get() + 1);
            self.pads.get(slot as usize).copied().flatten()
        }
        fn virtual_slot(&self) -> Option<u32> {
            self.virt
        }
    }

    const DEL: u8 = 0x2E;

    #[test]
    fn the_watch_reads_keys_pads_and_the_wheel() {
        let quiet = Io { pads: [Some(PadOut::default()), None, None, None], ..Io::default() };
        let mut w = Watch::default();
        let w0 = wheel(0.0);
        // Before the start: keys, pads (every slot but the virtual one), pedals; the steering is the start's.
        assert_eq!(w.touched(&quiet, false, DEL, w0.as_ref(), false, 0, false), None);
        let key = Io { keys: vec![0x2E, 0x57], ..Io::default() };
        assert_eq!(w.touched(&key, false, DEL, w0.as_ref(), false, 0, false).as_deref(), Some("key 0x57"));
        let busy = PadOut { buttons: 0x1000, ..PadOut::default() };
        let pad = Io { pads: [None, Some(busy), None, None], ..Io::default() };
        assert_eq!(w.touched(&pad, false, DEL, w0.as_ref(), false, 0, false).as_deref(), Some("pad 1: buttons 0x1000"));
        let virt = Io { pads: [None, Some(busy), None, None], virt: Some(1), ..Io::default() };
        assert_eq!(w.touched(&virt, false, DEL, w0.as_ref(), false, 0, false), None, "the virtual pad is ours");
        let braking = Some(WheelInput { brake: 0.5, ..WheelInput { steer: 0.0, gas: 0.0, brake: 0.0, clutch: 0.0, buttons: 0, pov: None } });
        assert!(w.touched(&quiet, false, DEL, braking.as_ref(), false, 0, false).is_some_and(|t| t.contains("brake 0.50")));
        // Running: from the start at 1000 ms.
        w.begin(w0, 1000, false);
        assert_eq!(
            w.touched(&quiet, true, DEL, w0.as_ref(), true, 1004, false).as_deref(),
            Some("the trigger key pressed again")
        );
        assert_eq!(
            w.touched(&quiet, false, DEL, w0.as_ref(), true, 1004, true).as_deref(),
            Some("fake_wheel changed in the ini")
        );
        assert_eq!(w.touched(&quiet, false, DEL, None, true, 1004, false).as_deref(), Some("wheel input lost"));
        // The wheel moved by 0.03: ignored while the force feedback settles it (300 ms), use after.
        let moved = wheel(0.03);
        assert_eq!(w.touched(&quiet, false, DEL, moved.as_ref(), true, 1299, false), None);
        assert!(w.touched(&quiet, false, DEL, moved.as_ref(), true, 1300, false).is_some_and(|t| t.contains("wheel turned")));
        // The pads are read every 8th running tick only.
        let mut w = Watch::default();
        w.begin(w0, 0, false);
        let io = Io { pads: [Some(PadOut::default()); 4], ..Io::default() };
        for t in 0..16 {
            assert_eq!(w.touched(&io, false, DEL, w0.as_ref(), true, t * 4, false), None);
        }
        assert_eq!(io.pad_reads.get(), 2 * 4, "2 scans of 4 slots in 16 ticks");
    }

    #[test]
    fn the_runtime_tick_starts_drives_and_aborts() {
        let cfg = Config { enabled: true, key: DEL, fake_wheel: false };
        let held = Io { keys: vec![0x2E], ..Io::default() };
        let quiet = Io::default();
        let s = |t| sample(t, 0.0, 1, 800.0);
        // Not focused or not enabled: the key is not even read.
        let (mut p, mut w) = (Pilot::default(), Watch::default());
        let out = update(&mut p, &mut w, &held, cfg, &Sample { focused: false, ..s(0) }, car(), wheel(0.0));
        assert_eq!((out, p.active()), (Out::default(), false));
        let off = Config { enabled: false, ..cfg };
        assert_eq!(update(&mut p, &mut w, &held, off, &s(4), car(), wheel(0.0)), Out::default());
        // Pressed: started; held: drives, no second press.
        let (mut p, mut w) = (Pilot::default(), Watch::default());
        let out = update(&mut p, &mut w, &held, cfg, &s(8), car(), wheel(0.0));
        assert!(p.active() && out.lines[0].starts_with("autotest: starting"), "{out:?}");
        let out = update(&mut p, &mut w, &held, cfg, &s(12), car(), wheel(0.0));
        assert_eq!(out.controls, Some(controls(0, true)));
        let out = update(&mut p, &mut w, &quiet, cfg, &s(16), car(), wheel(0.0));
        assert_eq!(out.controls, Some(controls(0, true)), "released: still running");
        // Pressed again: abort, inputs released.
        let out = update(&mut p, &mut w, &held, cfg, &s(20), car(), wheel(0.0));
        assert_eq!((out.controls, out.ended, p.active()), (None, true, false));
        assert!(out.lines[0].contains("input touched: the trigger key pressed again"), "{out:?}");
        // Another key, the ini turned off, fake_wheel changed: each aborts.
        let aborts = |io: &Io, cfg2: Config, why: &str| {
            let (mut p, mut w) = (Pilot::default(), Watch::default());
            update(&mut p, &mut w, &held, cfg, &s(0), car(), wheel(0.0));
            let out = update(&mut p, &mut w, io, cfg2, &s(4), car(), wheel(0.0));
            assert_eq!((out.controls, out.ended, p.active()), (None, true, false), "{why}");
            assert!(out.lines[0].contains(why), "{out:?} should say {why}");
        };
        aborts(&Io { keys: vec![0x2E, 0x41], ..Io::default() }, cfg, "key 0x41");
        aborts(&held, Config { enabled: false, ..cfg }, "autotest turned off in the ini");
        aborts(&held, Config { fake_wheel: true, ..cfg }, "fake_wheel changed in the ini");
        // A refused start logs why and does nothing else.
        let (mut p, mut w) = (Pilot::default(), Watch::default());
        let out = update(&mut p, &mut w, &held, cfg, &sample(0, 12.0, 2, 3000.0), car(), wheel(0.0));
        assert!(!p.active() && out.lines[0].contains("moving at 12.0 km/h"), "{out:?}");
        // On a bike or on foot, the key is told too (run 6: nothing was logged on a bike).
        let bike = Some(PlayerVehicle { ptr: VEH, handle: 7, driver: true, kind: VehicleKind::Bike });
        for (seat, why) in [(bike, "not driving a car (Bike)"), (None, "not driving a car (on foot)")] {
            let (mut p, mut w) = (Pilot::default(), Watch::default());
            let away = Sample { gear: None, identity: (0, 0), vehicle: None, speed_kmh: None, ..s(0) };
            let out = update(&mut p, &mut w, &held, cfg, &away, seat, None);
            assert!(!p.active(), "{why}");
            assert_eq!(out.lines, [format!("autotest: refused: {why}")]);
        }
    }

    #[test]
    fn a_car_asleep_at_a_stop_never_aborts_the_test() {
        // Run 6: the gearbox stops updating ~1 s after the car stops. The link is kept and the car stays the
        // player's (gear shown, same identity), so steps c to h, all standing still at some point, go on.
        let mut p = at_step_c();
        let mut lines = Vec::new();
        for t in (3004..6000u64).step_by(4) {
            let out = p.tick(&sample(t, 0.0, 2, 800.0), None);
            assert!(!out.ended, "{out:?}");
            lines.extend(out.lines);
        }
        assert!(lines.iter().all(|l| !l.contains("ABORT")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("autotest: step c PASS")), "{lines:?}");
    }
}
