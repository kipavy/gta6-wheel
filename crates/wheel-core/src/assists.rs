//! Driving assists, all off by default: cruise control, speed limiter, launch control, auto-blip on a downshift,
//! ignition cut on an upshift and drift counter-steer. Pure: from the pedals, the gear and the car's state, the
//! throttle to send, whether the drive is cut, and a steering offset.

use crate::settings::Settings;
use crate::tyre::TyreState;
use crate::types::WheelInput;

/// The brake pedal that cancels cruise control, the limiter and launch control.
pub const BRAKE_CANCEL: f32 = 0.10;

/// Cruise control engages from this speed (km/h) and gives up under [`CRUISE_DROP_KMH`].
pub const CRUISE_MIN_KMH: f32 = 20.0;
pub const CRUISE_DROP_KMH: f32 = 15.0;
/// Throttle per km/h under the set speed, and per km/h-second (the integral that holds a slope).
pub const CRUISE_KP: f32 = 0.06;
pub const CRUISE_KI: f32 = 0.03;
/// A deceleration (km/h per s) no coasting car has: a hit. Cruise control gives up.
pub const CRUISE_CRASH_KMH_S: f32 = -60.0;

/// The lowest speed the limiter is set to (km/h): pressed slower, it limits to this.
pub const LIMITER_MIN_KMH: f32 = 30.0;
/// The limiter starts closing the throttle this far (km/h) under the limit.
pub const LIMITER_BAND_KMH: f32 = 6.0;
/// The throttle still allowed at the limit itself (holds the speed on the flat), and the integral's gain.
pub const LIMITER_HOLD: f32 = 0.25;
pub const LIMITER_KI: f32 = 0.04;
/// A limiter switched off hands the throttle back over this long (s), not at once.
pub const LIMITER_RELEASE_S: f32 = 0.6;

/// Launch control arms under this speed (km/h) and gives up over [`LAUNCH_DROP_KMH`] while held.
pub const LAUNCH_ARM_KMH: f32 = 3.0;
pub const LAUNCH_DROP_KMH: f32 = 8.0;
/// The revs held (a share of the engine's top revs), and the throttle cap while they are not readable.
pub const LAUNCH_REVS: f32 = 0.60;
pub const LAUNCH_BLIND_GAS: f32 = 0.5;
/// After the button is let go the throttle goes from [`LAUNCH_START_GAS`] to the pedal over [`LAUNCH_RAMP_S`].
pub const LAUNCH_START_GAS: f32 = 0.6;
pub const LAUNCH_RAMP_S: f32 = 0.8;
/// The pedal that must be down when the button is let go for a launch.
pub const LAUNCH_MIN_GAS: f32 = 0.3;

/// Auto-blip: the drive is cut and this throttle sent for this long, from this speed (km/h).
pub const BLIP_S: f32 = 0.18;
pub const BLIP_GAS: f32 = 0.55;
pub const BLIP_MIN_KMH: f32 = 15.0;
/// Ignition cut: no throttle for this long on an upshift made with at least this much pedal.
pub const IGNITION_CUT_S: f32 = 0.12;
pub const IGNITION_MIN_GAS: f32 = 0.5;
pub const IGNITION_MIN_KMH: f32 = 10.0;
/// An H-pattern change passes through neutral: the gear left counts for this long (s).
pub const SHIFT_MEMORY_S: f32 = 1.5;

/// Drift assist: from this rear slip angle (degrees) and speed (km/h).
pub const DRIFT_FROM_DEG: f32 = 6.0;
pub const DRIFT_MIN_KMH: f32 = 25.0;
/// Road-wheel degrees added per degree of rear slip past [`DRIFT_FROM_DEG`] at `drift_assist = 100`, and the most
/// that is ever added (a share of the car's full lock).
pub const DRIFT_GAIN: f32 = 0.7;
pub const DRIFT_MAX: f32 = 0.45;
/// The offset's low-pass time constant (s): the tyre state comes at 20 Hz.
pub const DRIFT_TAU_S: f32 = 0.10;

/// What one tick knows.
#[derive(Clone, Copy, Debug)]
pub struct AssistIn<'a> {
    pub input: &'a WheelInput,
    /// The player drives a car, the game is focused and in play, and neither its auto-drive nor the test pilot
    /// drives. False: every assist lets go at once.
    pub safe: bool,
    /// The gear asked for as a driver counts it (-1 R, 0 N, 1..); None: the game's automatic with no gearbox read.
    pub gear: Option<i32>,
    /// H-pattern or sequential: blips and ignition cuts follow the driver's shifts only, not the automatic's.
    pub manual: bool,
    /// The clutch pedal frees the engine (manual modes).
    pub clutch_in: bool,
    /// The player's gearbox is acquired (the drive can be cut).
    pub gearbox: bool,
    /// Engine revs as a share of the top revs; None: not read.
    pub revs: Option<f32>,
    /// The car's own speed and acceleration (km/h signed, km/h per s), when trusted.
    pub motion: Option<(f32, f32)>,
    /// The game's lock (degrees of the front wheels), for the drift assist; None: not read.
    pub lock_deg: Option<f32>,
    pub tyres: Option<TyreState>,
    pub dt_s: f32,
}

/// What the assists do this tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssistOut {
    /// The throttle to send in place of the pedal.
    pub gas: f32,
    /// No torque to the wheels (as the clutch).
    pub cut: bool,
    /// Added to the game's steering (-1..1 of its full lock, right positive).
    pub steer: f32,
    /// Lines for the log.
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct Cruise {
    target: f32,
    integral: f32,
}

#[derive(Clone, Copy, Debug)]
struct Limiter {
    limit: f32,
    integral: f32,
}

#[derive(Clone, Copy, Debug, Default)]
enum Launch {
    #[default]
    Off,
    /// The button is held at a standstill.
    Holding,
    /// Let go: seconds since.
    Going(f32),
    /// Cancelled with the button still down: nothing until it is let go.
    Spent,
}

/// The assists' state.
#[derive(Debug, Default)]
pub struct Assists {
    prev_buttons: u128,
    cruise: Option<Cruise>,
    limiter: Option<Limiter>,
    /// Seconds since a limiter was switched off (its throttle cap eases out), with the cap it had.
    limiter_release: Option<(f32, f32)>,
    launch: Launch,
    /// The last forward gear asked for, and the seconds since it was left (for neutral).
    last_gear: Option<(i32, f32)>,
    blip_s: f32,
    ignition_s: f32,
    drift: f32,
    drifting: bool,
}

fn mask(n: u8) -> u128 {
    n.checked_sub(1).and_then(|b| 1u128.checked_shl(u32::from(b))).unwrap_or(0)
}

/// The wheel buttons the enabled assists use: not passed on to the game.
pub fn consumed(s: &Settings) -> u128 {
    let on = |enabled: bool, n: u8| if enabled { mask(n) } else { 0 };
    on(s.cruise_control, s.cruise_button) | on(s.speed_limiter, s.limiter_button) | on(s.launch_control, s.launch_button)
}

/// Whether any assist is on in the settings.
pub fn any_enabled(s: &Settings) -> bool {
    s.cruise_control || s.speed_limiter || s.launch_control || s.auto_blip || s.ignition_cut || s.drift_assist > 0
}

impl Assists {
    /// Everything off and forgotten (no wheel input, another vehicle). Returns the lines to log.
    pub fn reset(&mut self, why: &str) -> Vec<String> {
        let mut lines = Vec::new();
        if self.cruise.is_some() {
            lines.push(format!("assists: cruise control off ({why})"));
        }
        if self.limiter.is_some() {
            lines.push(format!("assists: speed limiter off ({why})"));
        }
        if matches!(self.launch, Launch::Holding | Launch::Going(_)) {
            lines.push(format!("assists: launch control off ({why})"));
        }
        *self = Assists { prev_buttons: self.prev_buttons, ..Assists::default() };
        lines
    }

    pub fn tick(&mut self, i: &AssistIn, s: &Settings) -> AssistOut {
        let pedal = i.input.gas;
        let buttons = i.input.buttons;
        let prev = std::mem::replace(&mut self.prev_buttons, buttons);
        let rose = |n: u8| buttons & mask(n) != 0 && prev & mask(n) == 0;
        let held = |n: u8| buttons & mask(n) != 0;
        if !i.safe || !any_enabled(s) {
            return AssistOut { gas: pedal, lines: self.reset("not driving, paused, unfocused or auto-drive"), ..AssistOut::default() };
        }
        let dt = if i.dt_s.is_finite() { i.dt_s.clamp(0.0, 0.05) } else { 0.0 };
        let mut out = AssistOut { gas: pedal, ..AssistOut::default() };
        let speed = i.motion.map(|m| m.0).filter(|v| v.is_finite());
        let forward = i.gear.is_none_or(|g| g > 0);
        let braking = i.input.brake > BRAKE_CANCEL;

        // Cruise control.
        let cancel = if !s.cruise_control {
            Some("turned off")
        } else if braking {
            Some("brake")
        } else if i.clutch_in {
            Some("clutch")
        } else if !forward {
            Some("neutral or reverse")
        } else {
            match i.motion {
                None => Some("speed not read"),
                Some((v, _)) if v < CRUISE_DROP_KMH => Some("too slow"),
                Some((_, a)) if a < CRUISE_CRASH_KMH_S => Some("hit"),
                _ => None,
            }
        };
        if s.cruise_control && rose(s.cruise_button) {
            if self.cruise.take().is_some() {
                out.lines.push("assists: cruise control off (button)".to_owned());
            } else {
                match (cancel, speed) {
                    (None, Some(v)) if v >= CRUISE_MIN_KMH => {
                        self.cruise = Some(Cruise { target: v, integral: pedal.clamp(0.0, 1.0) });
                        if self.limiter.take().is_some() {
                            out.lines.push("assists: speed limiter off (cruise control)".to_owned());
                        }
                        out.lines.push(format!("assists: cruise control on at {v:.0} km/h"));
                    }
                    _ => out.lines.push(format!(
                        "assists: cruise control refused ({}; speed {})",
                        cancel.unwrap_or("under 20 km/h"),
                        speed.map_or("?".to_owned(), |v| format!("{v:.0} km/h"))
                    )),
                }
            }
        }
        if let Some(why) = cancel {
            if self.cruise.take().is_some() {
                out.lines.push(format!("assists: cruise control off ({why})"));
            }
        }
        if let (Some(c), Some(v)) = (self.cruise.as_mut(), speed) {
            let err = c.target - v;
            // The integral waits while the driver's own foot is doing more than it would.
            if pedal <= c.integral {
                c.integral = (c.integral + CRUISE_KI * err * dt).clamp(0.0, 1.0);
            }
            out.gas = pedal.max((c.integral + CRUISE_KP * err).clamp(0.0, 1.0));
        }

        // Speed limiter.
        let cancel = if !s.speed_limiter {
            Some("turned off")
        } else if braking {
            Some("brake")
        } else {
            None
        };
        let mut limiter_off = None;
        if s.speed_limiter && rose(s.limiter_button) {
            if self.limiter.is_some() {
                limiter_off = Some("button");
            } else {
                match (cancel, speed) {
                    (None, Some(v)) if forward => {
                        let limit = v.max(LIMITER_MIN_KMH);
                        self.limiter = Some(Limiter { limit, integral: 0.0 });
                        self.limiter_release = None;
                        if self.cruise.take().is_some() {
                            out.lines.push("assists: cruise control off (speed limiter)".to_owned());
                            out.gas = pedal;
                        }
                        out.lines.push(format!("assists: speed limiter on at {limit:.0} km/h"));
                    }
                    _ => out.lines.push(format!(
                        "assists: speed limiter refused ({})",
                        cancel.unwrap_or("speed not read, or not in a forward gear")
                    )),
                }
            }
        }
        if limiter_off.is_none() && self.limiter.is_some() {
            limiter_off = cancel;
        }
        if let Some(l) = self.limiter.as_mut() {
            let cap = match speed {
                Some(v) if forward => {
                    let room = (l.limit - v) / LIMITER_BAND_KMH;
                    if room < 1.0 {
                        l.integral = (l.integral + LIMITER_KI * (l.limit - v) * dt).clamp(-LIMITER_HOLD, 0.75);
                    }
                    (LIMITER_HOLD + l.integral + room * (1.0 - LIMITER_HOLD)).clamp(0.0, 1.0)
                }
                // Reverse, neutral or no speed this tick: nothing to limit.
                _ => 1.0,
            };
            out.gas = out.gas.min(cap);
            if let Some(why) = limiter_off {
                self.limiter = None;
                self.limiter_release = Some((0.0, cap));
                out.lines.push(format!("assists: speed limiter off ({why})"));
            }
        } else if let Some((t, from)) = self.limiter_release {
            let t = t + dt;
            if t >= LIMITER_RELEASE_S {
                self.limiter_release = None;
            } else {
                self.limiter_release = Some((t, from));
                out.gas = out.gas.min(from + (1.0 - from) * t / LIMITER_RELEASE_S);
            }
        }

        // Launch control.
        if !s.launch_control || !held(s.launch_button) {
            match self.launch {
                Launch::Holding if s.launch_control && forward && !braking && pedal >= LAUNCH_MIN_GAS => {
                    self.launch = Launch::Going(0.0);
                    out.lines.push(format!("assists: launch control: go (throttle {pedal:.2})"));
                }
                Launch::Holding => {
                    self.launch = Launch::Off;
                    out.lines.push("assists: launch control off (let go without throttle)".to_owned());
                }
                Launch::Spent => self.launch = Launch::Off,
                _ => {}
            }
        } else {
            let stopped = speed.is_some_and(|v| v.abs() < LAUNCH_ARM_KMH);
            match self.launch {
                Launch::Off | Launch::Going(_) if rose(s.launch_button) => {
                    if stopped && forward && !braking && i.gearbox {
                        self.launch = Launch::Holding;
                        out.lines.push("assists: launch control armed (drive cut until the button is let go)".to_owned());
                    } else {
                        out.lines.push(format!(
                            "assists: launch control refused (stopped {stopped}, forward gear {forward}, brake {braking}, gearbox {})",
                            i.gearbox
                        ));
                    }
                }
                Launch::Holding => {
                    let why = if braking {
                        Some("brake")
                    } else if !forward {
                        Some("neutral or reverse")
                    } else if !i.gearbox {
                        Some("gearbox lost")
                    } else if speed.is_none_or(|v| v.abs() > LAUNCH_DROP_KMH) {
                        Some("rolling")
                    } else {
                        None
                    };
                    if let Some(why) = why {
                        self.launch = Launch::Spent;
                        out.lines.push(format!("assists: launch control off ({why})"));
                    }
                }
                _ => {}
            }
        }
        match self.launch {
            Launch::Holding => {
                out.cut = true;
                let cap = match i.revs.filter(|r| r.is_finite()) {
                    Some(r) => ((LAUNCH_REVS - r) * 6.0 + 0.25).clamp(0.0, 1.0),
                    None => LAUNCH_BLIND_GAS,
                };
                out.gas = out.gas.min(cap);
            }
            Launch::Going(t) => {
                let t = t + dt;
                if t >= LAUNCH_RAMP_S || braking || !forward || pedal < 0.05 {
                    self.launch = Launch::Off;
                } else {
                    self.launch = Launch::Going(t);
                    out.gas = out.gas.min(LAUNCH_START_GAS + (1.0 - LAUNCH_START_GAS) * t / LAUNCH_RAMP_S);
                }
            }
            _ => {}
        }

        // Auto-blip and ignition cut: on a change between two forward gears.
        self.blip_s = (self.blip_s - dt).max(0.0);
        self.ignition_s = (self.ignition_s - dt).max(0.0);
        match i.gear {
            Some(g) if g > 0 => {
                if let Some((from, _)) = self.last_gear.filter(|&(from, _)| from != g) {
                    let v = speed.unwrap_or(0.0);
                    if !i.manual {
                        // The game's own shift.
                    } else if g < from && s.auto_blip && i.gearbox && v >= BLIP_MIN_KMH && self.cruise.is_none() {
                        self.blip_s = BLIP_S;
                        self.ignition_s = 0.0;
                        out.lines.push(format!("assists: auto-blip {from} -> {g} at {v:.0} km/h"));
                    } else if g > from && s.ignition_cut && v >= IGNITION_MIN_KMH && pedal >= IGNITION_MIN_GAS {
                        self.ignition_s = IGNITION_CUT_S;
                        self.blip_s = 0.0;
                        out.lines.push(format!("assists: ignition cut {from} -> {g} at {v:.0} km/h"));
                    }
                }
                self.last_gear = Some((g, 0.0));
            }
            Some(0) => {
                self.last_gear = self.last_gear.map(|(g, t)| (g, t + dt)).filter(|&(_, t)| t < SHIFT_MEMORY_S);
            }
            _ => self.last_gear = None,
        }
        if !s.auto_blip || !forward {
            self.blip_s = 0.0;
        }
        if !s.ignition_cut {
            self.ignition_s = 0.0;
        }
        if self.blip_s > 0.0 {
            out.cut = true;
            out.gas = out.gas.max(BLIP_GAS);
        } else if self.ignition_s > 0.0 {
            out.gas = 0.0;
        }

        // Drift counter-steer: toward the way the rear slides (rear slip angle > 0: the rear runs right).
        let mut want = 0.0;
        if s.drift_assist > 0 && !braking {
            if let (Some(t), Some(lock)) = (i.tyres, i.lock_deg.filter(|l| l.is_finite() && *l > 1.0)) {
                if let Some(rear) = t.alpha_r_deg.filter(|a| a.is_finite()) {
                    let over = rear.abs() - DRIFT_FROM_DEG;
                    if t.forward() && t.speed_kmh() >= DRIFT_MIN_KMH && t.oversteer() && over > 0.0 {
                        let strength = s.drift_assist as f32 / 100.0;
                        want = (DRIFT_GAIN * strength * over / lock).min(DRIFT_MAX).copysign(rear);
                    }
                }
            }
        }
        if s.drift_assist == 0 {
            self.drift = 0.0;
        } else {
            self.drift += (want - self.drift) * (dt / (DRIFT_TAU_S + dt));
            if !self.drift.is_finite() || (want == 0.0 && self.drift.abs() < 0.002) {
                self.drift = 0.0;
            }
        }
        let drifting = want != 0.0;
        if drifting && !self.drifting {
            out.lines.push(format!("assists: drift counter-steer ({})", if want > 0.0 { "right" } else { "left" }));
        }
        self.drifting = drifting;
        out.steer = self.drift;
        out
    }
}

#[cfg(test)]
mod unbound {
    use super::*;

    #[test]
    fn the_default_assists_do_nothing_without_a_bound_button() {
        let s = Settings::default();
        let mut a = Assists::default();
        for n in 0..400 {
            let input = WheelInput {
                steer: 0.2,
                gas: 0.7,
                brake: 0.0,
                clutch: 0.0,
                buttons: if n % 40 < 20 { u128::MAX } else { 0 },
                pov: None,
            };
            let out = a.tick(
                &AssistIn {
                    input: &input,
                    safe: true,
                    gear: Some(if n < 200 { 3 } else { 2 }),
                    manual: true,
                    clutch_in: false,
                    gearbox: true,
                    revs: Some(0.8),
                    motion: Some((if n < 100 { 0.0 } else { 80.0 }, 0.0)),
                    lock_deg: Some(35.0),
                    tyres: None,
                    dt_s: 0.02,
                },
                &s,
            );
            assert_eq!(out, AssistOut { gas: 0.7, ..AssistOut::default() }, "tick {n}");
        }
        assert_eq!(consumed(&s), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRUISE: u8 = 5;
    const LIMIT: u8 = 6;
    const LAUNCH: u8 = 7;

    fn on() -> Settings {
        Settings {
            cruise_control: true,
            cruise_button: CRUISE,
            speed_limiter: true,
            limiter_button: LIMIT,
            launch_control: true,
            launch_button: LAUNCH,
            auto_blip: true,
            ignition_cut: true,
            drift_assist: 100,
            ..Settings::default()
        }
    }

    fn input(gas: f32, brake: f32, button: u8) -> WheelInput {
        WheelInput { steer: 0.0, gas, brake, clutch: 0.0, buttons: mask(button), pov: None }
    }

    fn at<'a>(i: &'a WheelInput, gear: i32, kmh: f32) -> AssistIn<'a> {
        AssistIn {
            input: i,
            safe: true,
            gear: Some(gear),
            manual: true,
            clutch_in: false,
            gearbox: true,
            revs: Some(0.3),
            motion: Some((kmh, 0.0)),
            lock_deg: Some(40.0),
            tyres: None,
            dt_s: 0.01,
        }
    }

    fn step(a: &mut Assists, s: &Settings, gas: f32, brake: f32, button: u8, gear: i32, kmh: f32) -> AssistOut {
        let i = input(gas, brake, button);
        a.tick(&at(&i, gear, kmh), s)
    }

    #[test]
    fn everything_off_changes_nothing() {
        let s = Settings { cruise_control: false, speed_limiter: false, launch_control: false, ..Settings::default() };
        assert!(!any_enabled(&s));
        assert_eq!(consumed(&s), 0);
        let mut a = Assists::default();
        for (gas, brake, gear, kmh) in [(0.0, 0.0, 1, 0.0), (1.0, 0.0, 3, 90.0), (0.7, 0.9, 2, 40.0), (0.9, 0.0, -1, -5.0)] {
            for b in [0, CRUISE, LIMIT, LAUNCH] {
                assert_eq!(step(&mut a, &s, gas, brake, b, gear, kmh), AssistOut { gas, ..AssistOut::default() });
            }
        }
    }

    #[test]
    fn enabled_but_idle_changes_nothing() {
        let s = Settings { auto_blip: false, ignition_cut: false, drift_assist: 0, ..on() };
        let mut a = Assists::default();
        let o = step(&mut a, &s, 0.4, 0.0, 0, 3, 70.0);
        assert_eq!(o, AssistOut { gas: 0.4, ..AssistOut::default() });
    }

    #[test]
    fn the_assist_buttons_are_kept_from_the_game_only_while_enabled() {
        assert_eq!(consumed(&on()), mask(CRUISE) | mask(LIMIT) | mask(LAUNCH));
        assert_eq!(consumed(&Settings { cruise_control: false, ..on() }), mask(LIMIT) | mask(LAUNCH));
    }

    #[test]
    fn cruise_holds_the_speed_it_was_set_at() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.4, 0.0, CRUISE, 4, 90.0);
        let level = step(&mut a, &s, 0.0, 0.0, 0, 4, 90.0).gas;
        assert!((level - 0.4).abs() < 0.02, "{level}");
        assert!(step(&mut a, &s, 0.0, 0.0, 0, 4, 85.0).gas > level + 0.2, "slower: more throttle");
        assert!(step(&mut a, &s, 0.0, 0.0, 0, 4, 97.0).gas < 0.1, "faster: it lets off");
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 4, 90.0).gas, 1.0, "the driver can accelerate over it");
    }

    #[test]
    fn cruise_is_cancelled_by_the_button_the_brake_the_clutch_and_neutral() {
        let s = on();
        for case in 0..5 {
            let mut a = Assists::default();
            step(&mut a, &s, 0.4, 0.0, CRUISE, 4, 90.0);
            step(&mut a, &s, 0.0, 0.0, 0, 4, 90.0);
            let o = match case {
                0 => step(&mut a, &s, 0.0, 0.0, CRUISE, 4, 90.0),
                1 => step(&mut a, &s, 0.0, 0.3, 0, 4, 90.0),
                2 => {
                    let i = input(0.0, 0.0, 0);
                    a.tick(&AssistIn { clutch_in: true, ..at(&i, 4, 90.0) }, &s)
                }
                3 => step(&mut a, &s, 0.0, 0.0, 0, 0, 90.0),
                _ => {
                    let i = input(0.0, 0.0, 0);
                    a.tick(&AssistIn { motion: Some((60.0, -300.0)), ..at(&i, 4, 60.0) }, &s)
                }
            };
            assert_eq!(o.gas, 0.0, "case {case}");
            assert!(o.lines.iter().any(|l| l.contains("cruise control off")), "case {case}: {:?}", o.lines);
            assert_eq!(step(&mut a, &s, 0.0, 0.0, 0, 4, 90.0).gas, 0.0, "case {case}: it stays off");
        }
    }

    #[test]
    fn cruise_refuses_at_low_speed() {
        let s = on();
        let mut a = Assists::default();
        let o = step(&mut a, &s, 0.4, 0.0, CRUISE, 2, 12.0);
        assert!(o.lines.iter().any(|l| l.contains("refused")));
        assert_eq!(step(&mut a, &s, 0.0, 0.0, 0, 2, 12.0).gas, 0.0);
    }

    #[test]
    fn leaving_the_seat_focus_loss_pause_or_auto_drive_cancel_everything() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.4, 0.0, CRUISE, 4, 90.0);
        let i = input(0.0, 0.0, 0);
        let o = a.tick(&AssistIn { safe: false, ..at(&i, 4, 90.0) }, &s);
        assert_eq!(o.gas, 0.0);
        assert!(o.lines.iter().any(|l| l.contains("cruise control off")));
        assert_eq!(step(&mut a, &s, 0.0, 0.0, 0, 4, 90.0).gas, 0.0, "it does not come back");
        // A launch being held: no cut left behind.
        step(&mut a, &s, 1.0, 0.0, LAUNCH, 1, 0.0);
        let held = input(1.0, 0.0, LAUNCH);
        let o = a.tick(&AssistIn { safe: false, ..at(&held, 1, 0.0) }, &s);
        assert!(!o.cut && o.steer == 0.0);
    }

    #[test]
    fn the_limiter_closes_the_throttle_at_the_limit() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.5, 0.0, LIMIT, 4, 80.0);
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 4, 50.0).gas, 1.0, "well under: free");
        let at_limit = step(&mut a, &s, 1.0, 0.0, 0, 4, 80.0).gas;
        assert!(at_limit < 0.35, "{at_limit}");
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 4, 95.0).gas, 0.0, "over: shut");
        assert_eq!(step(&mut a, &s, 0.1, 0.0, 0, 4, 70.0).gas, 0.1, "it never adds throttle");
    }

    #[test]
    fn the_limiter_set_when_slow_limits_to_30() {
        let s = on();
        let mut a = Assists::default();
        let o = step(&mut a, &s, 0.5, 0.0, LIMIT, 1, 5.0);
        assert!(o.lines.iter().any(|l| l.contains("on at 30")), "{:?}", o.lines);
    }

    #[test]
    fn a_cancelled_limiter_hands_the_throttle_back_gradually() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.5, 0.0, LIMIT, 4, 80.0);
        let o = step(&mut a, &s, 1.0, 0.3, 0, 4, 95.0);
        assert!(o.lines.iter().any(|l| l.contains("speed limiter off (brake)")));
        assert!(step(&mut a, &s, 1.0, 0.0, 0, 4, 95.0).gas < 0.1, "no surge on the next tick");
        for _ in 0..100 {
            step(&mut a, &s, 1.0, 0.0, 0, 4, 95.0);
        }
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 4, 95.0).gas, 1.0);
    }

    #[test]
    fn cruise_and_the_limiter_replace_each_other() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.4, 0.0, CRUISE, 4, 90.0);
        let o = step(&mut a, &s, 0.0, 0.0, LIMIT, 4, 90.0);
        assert!(o.lines.iter().any(|l| l.contains("cruise control off (speed limiter)")));
        step(&mut a, &s, 0.0, 0.0, 0, 4, 90.0);
        let o = step(&mut a, &s, 0.0, 0.0, CRUISE, 4, 90.0);
        assert!(o.lines.iter().any(|l| l.contains("speed limiter off (cruise control)")));
    }

    #[test]
    fn launch_holds_the_revs_with_the_drive_cut_then_ramps() {
        let s = on();
        let mut a = Assists::default();
        let o = step(&mut a, &s, 1.0, 0.0, LAUNCH, 1, 0.0);
        assert!(o.cut);
        let held = input(1.0, 0.0, LAUNCH);
        let high = a.tick(&AssistIn { revs: Some(0.75), ..at(&held, 1, 0.0) }, &s);
        assert!(high.cut && high.gas == 0.0, "over the launch revs: throttle shut");
        let low = a.tick(&AssistIn { revs: Some(0.2), ..at(&held, 1, 0.0) }, &s);
        assert_eq!(low.gas, 1.0);
        let go = step(&mut a, &s, 1.0, 0.0, 0, 1, 0.0);
        assert!(!go.cut, "let go: the drive is back");
        assert!(go.gas >= LAUNCH_START_GAS && go.gas < 0.65, "{}", go.gas);
        for _ in 0..100 {
            step(&mut a, &s, 1.0, 0.0, 0, 1, 20.0);
        }
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 1, 40.0).gas, 1.0);
    }

    #[test]
    fn launch_is_refused_rolling_and_cancelled_by_the_brake() {
        let s = on();
        let mut a = Assists::default();
        assert!(!step(&mut a, &s, 1.0, 0.0, LAUNCH, 2, 40.0).cut);
        step(&mut a, &s, 1.0, 0.0, 0, 2, 40.0);
        step(&mut a, &s, 1.0, 0.0, LAUNCH, 1, 0.0);
        let o = step(&mut a, &s, 1.0, 0.5, LAUNCH, 1, 0.0);
        assert!(!o.cut);
        assert!(!step(&mut a, &s, 1.0, 0.0, LAUNCH, 1, 0.0).cut, "not again until the button is let go");
        step(&mut a, &s, 0.0, 0.0, 0, 1, 0.0);
        assert!(step(&mut a, &s, 1.0, 0.0, LAUNCH, 1, 0.0).cut);
    }

    #[test]
    fn launch_needs_the_gearbox() {
        let s = on();
        let mut a = Assists::default();
        let i = input(1.0, 0.0, LAUNCH);
        assert!(!a.tick(&AssistIn { gearbox: false, ..at(&i, 1, 0.0) }, &s).cut);
    }

    #[test]
    fn a_downshift_blips_with_the_drive_cut() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.0, 0.0, 0, 4, 80.0);
        // An H-pattern change: through neutral.
        step(&mut a, &s, 0.0, 0.0, 0, 0, 78.0);
        let o = step(&mut a, &s, 0.0, 0.0, 0, 3, 76.0);
        assert!(o.cut && o.gas == BLIP_GAS, "{o:?}");
        for _ in 0..30 {
            step(&mut a, &s, 0.0, 0.0, 0, 3, 70.0);
        }
        assert_eq!(step(&mut a, &s, 0.0, 0.0, 0, 3, 70.0), AssistOut::default(), "over after 0.18 s");
    }

    #[test]
    fn no_blip_when_slow_into_reverse_or_off() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.0, 0.0, 0, 2, 9.0);
        assert!(!step(&mut a, &s, 0.0, 0.0, 0, 1, 9.0).cut);
        step(&mut a, &s, 0.0, 0.0, 0, 3, 60.0);
        assert!(!step(&mut a, &s, 0.0, 0.0, 0, -1, 60.0).cut);
        let off = Settings { auto_blip: false, ..on() };
        let mut a = Assists::default();
        step(&mut a, &off, 0.0, 0.0, 0, 4, 80.0);
        assert!(!step(&mut a, &off, 0.0, 0.0, 0, 3, 80.0).cut);
    }

    #[test]
    fn an_upshift_under_power_cuts_the_throttle_briefly() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 1.0, 0.0, 0, 2, 60.0);
        let o = step(&mut a, &s, 1.0, 0.0, 0, 3, 61.0);
        assert_eq!((o.gas, o.cut), (0.0, false));
        for _ in 0..20 {
            step(&mut a, &s, 1.0, 0.0, 0, 3, 61.0);
        }
        assert_eq!(step(&mut a, &s, 1.0, 0.0, 0, 3, 61.0).gas, 1.0);
        // Part throttle: no cut.
        assert_eq!(step(&mut a, &s, 0.3, 0.0, 0, 4, 90.0).gas, 0.3);
    }

    #[test]
    fn neutral_for_long_forgets_the_gear_left() {
        let s = on();
        let mut a = Assists::default();
        step(&mut a, &s, 0.0, 0.0, 0, 4, 80.0);
        for _ in 0..200 {
            step(&mut a, &s, 0.0, 0.0, 0, 0, 60.0);
        }
        assert!(!step(&mut a, &s, 0.0, 0.0, 0, 3, 60.0).cut);
    }

    fn sliding(rear_deg: f32, kmh: f32) -> TyreState {
        let mut t = crate::tyre::test_state(kmh, 0.5);
        t.alpha_f_deg = Some(0.5);
        t.alpha_r_deg = Some(rear_deg);
        t
    }

    fn settle(a: &mut Assists, s: &Settings, t: Option<TyreState>, brake: f32) -> f32 {
        let i = input(0.5, brake, 0);
        let mut out = 0.0;
        for _ in 0..200 {
            out = a.tick(&AssistIn { tyres: t, ..at(&i, 3, 80.0) }, s).steer;
        }
        out
    }

    #[test]
    fn drift_steers_toward_the_way_the_rear_slides() {
        let s = on();
        let mut a = Assists::default();
        let right = settle(&mut a, &s, Some(sliding(20.0, 80.0)), 0.0);
        assert!((right - DRIFT_GAIN * 14.0 / 40.0).abs() < 0.01, "{right}");
        let left = settle(&mut a, &s, Some(sliding(-20.0, 80.0)), 0.0);
        assert!((left + right).abs() < 0.01, "{left}");
        assert!(settle(&mut a, &s, Some(sliding(80.0, 80.0)), 0.0) <= DRIFT_MAX + 1e-3, "capped");
    }

    #[test]
    fn drift_does_nothing_gripping_slow_braking_or_without_tyres() {
        let s = on();
        let mut a = Assists::default();
        for (t, brake) in [
            (Some(sliding(3.0, 80.0)), 0.0),
            (Some(sliding(20.0, 15.0)), 0.0),
            (Some(sliding(20.0, 80.0)), 0.5),
            (None, 0.0),
        ] {
            assert_eq!(settle(&mut a, &s, t, brake), 0.0);
        }
        let off = Settings { drift_assist: 0, ..on() };
        assert_eq!(settle(&mut a, &off, Some(sliding(20.0, 80.0)), 0.0), 0.0);
    }
}
