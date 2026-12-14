//! Pedals -> the game's triggers, by gear (as ikt's GTA V manual transmission mod does at the input level).
//!
//! GTA drives backward on its brake trigger (LT) at a standstill, whatever gear the gearbox holds, and puts
//! first back in on its throttle trigger (RT) while in reverse. With a manual gearbox (H-pattern or sequential,
//! once the player's gearbox is acquired) the pedals are routed so the game never does either:
//!
//! - in reverse, the throttle pedal drives backward (game LT); the brake pedal is the game's RT only while the
//!   car rolls backward faster than [`STOPPED_KMH`]; rolling forward faster than that (a trusted matrix speed:
//!   the gearbox estimate never reads forward in R), it is the game's LT, which brakes a car moving forward (the
//!   mirror of R11); else nothing;
//! - in a forward gear or neutral, the throttle pedal is RT as before; the brake pedal is the game's LT only while
//!   the car rolls forward faster than [`STOPPED_KMH`], so braking to a stop never engages the game's reverse;
//!   rolling backward faster than that (a slope), the brake is the game's RT, which brakes a car rolling back
//!   (ruling R11);
//! - at a stop (measured trusted speed at or under [`HOLD_ENGAGE_KMH`], where the brake lets go, released over
//!   [`HOLD_RELEASE_KMH`]), the brake pedal holds the car with the game's handbrake (pad RB) while the throttle is
//!   released (ruling R13, [`hold_with_handbrake`]): held, the brake pedal never leaves the car free to creep.
//!
//! The speed given is the one [`predicted_kmh`] expects a moment ahead, so the brake is let go just before the
//! stop, not after it (the game would start reversing in between). [`MatrixTrust`] drops the vehicle's own speed
//! when the gearbox clearly disagrees.
//!
//! Automatic, an H-pattern before its first gear, electric cars and a gearbox not acquired yet: stock (brake LT,
//! throttle RT).

use crate::types::{GearCommand, GearMode};

/// Below this speed (km/h, either way) the car counts as stopped: the brake pedal sends nothing.
pub const STOPPED_KMH: f32 = 2.0;

/// The gear the pedals are routed for: `None` stock routing (automatic, no gearbox acquired), `Some(-1)` reverse,
/// `Some(0)` neutral, `Some(n)` forward. An H-pattern `Hold(n)` is the lever's gear (the driver's intent, steady
/// while the game shifts); sequential is the gear the mod holds (`seq_held`, steady while the game shifts to it),
/// else the gear the car shows. `car_gear`: the acquired gearbox's shown gear, `None` when no gearbox is acquired
/// (electric car, not found yet).
pub fn pedal_gear(cmd: GearCommand, car_gear: Option<i32>, seq_held: Option<i32>) -> Option<i32> {
    let shown = car_gear?;
    match cmd {
        GearCommand::Automatic => None,
        GearCommand::Hold(n) => Some(n),
        GearCommand::Sequential(_) => Some(seq_held.unwrap_or(shown)),
    }
}

/// `(lt, rt)` for the game from the `throttle` and `brake` pedals (0..1), the gear the pedals are routed for
/// ([`pedal_gear`]), the gear mode and the car's longitudinal speed (km/h, + forward, - backward).
pub fn map_pedals(gear: Option<i32>, mode: GearMode, speed_kmh: f32, throttle: f32, brake: f32) -> (f32, f32) {
    let Some(gear) = gear.filter(|_| mode != GearMode::Automatic) else {
        return (brake, throttle);
    };
    // A NaN speed fails both comparisons: stopped.
    if gear < 0 {
        let rolling_back = speed_kmh < -STOPPED_KMH;
        // Rolling forward in R (only a trusted matrix speed reads forward in R: the gearbox estimate takes the
        // gear's sign): the game's LT brakes a car moving forward; with the throttle, the stronger of the two.
        let rolling_forward = speed_kmh > STOPPED_KMH;
        (if rolling_forward { throttle.max(brake) } else { throttle }, if rolling_back { brake } else { 0.0 })
    } else {
        let rolling_forward = speed_kmh > STOPPED_KMH;
        let rolling_back = speed_kmh < -STOPPED_KMH;
        // Rolling back in a forward gear (R11): the game's RT brakes it; with the throttle, the stronger of the two.
        let rt = if rolling_back { throttle.max(brake) } else { throttle };
        (if rolling_forward { brake } else { 0.0 }, rt)
    }
}

/// A signed speed (km/h) from the gearbox's unsigned road-speed estimate, for when the vehicle's own velocity is
/// not available: the direction is the gear's (reverse backward, anything else forward). `speed_fraction` is the
/// estimate (a share of the car's top speed), `idle_fraction` what it reads with the engine at idle in the
/// engaged gear (a stopped car in gear idles: the estimate never reads 0). At or under the idle reading (plus a
/// margin) the car counts as stopped (0); above it, `speed_fraction` times [`NOMINAL_TOP_KMH`].
pub fn fallback_speed_kmh(gear: i32, speed_fraction: f32, idle_fraction: f32) -> f32 {
    let idle = if idle_fraction.is_finite() { idle_fraction.max(0.0) } else { 0.0 };
    // Over the idle reading by a quarter, plus half a percent of the top speed for noise.
    if !(speed_fraction > idle * 1.25 + 0.005) {
        return 0.0;
    }
    let kmh = speed_fraction.min(1.0) * NOMINAL_TOP_KMH;
    if gear < 0 {
        -kmh
    } else {
        kmh
    }
}

/// The top speed assumed by [`fallback_speed_kmh`] (the estimate is a share of an unknown top speed).
pub const NOMINAL_TOP_KMH: f32 = 200.0;

/// How far ahead (s) [`predicted_kmh`] looks.
pub const LOOKAHEAD_S: f32 = 0.1;

/// The speed `LOOKAHEAD_S` ahead at the present acceleration (km/h per s), only when slowing down (a speed and
/// an acceleration of opposite signs): crossing zero gives 0. Otherwise (speeding up, unknown) the speed as is.
pub fn predicted_kmh(speed_kmh: f32, accel_kmh_s: f32) -> f32 {
    if !accel_kmh_s.is_finite() || speed_kmh * accel_kmh_s >= 0.0 {
        return speed_kmh;
    }
    let ahead = speed_kmh + accel_kmh_s * LOOKAHEAD_S;
    if ahead * speed_kmh <= 0.0 { 0.0 } else { ahead }
}

/// Whether the gearbox clearly says the car moves forward: a forward gear shown, its estimate well above what it
/// reads at idle (twice, plus 3% of the top speed). A matrix reading backward then is not believed (a spike, run 4).
pub fn gearbox_moves_forward(gear: i32, speed_fraction: f32, idle_fraction: f32) -> bool {
    gear >= 1 && speed_fraction > idle_fraction.max(0.0) * 2.0 + 0.03
}

/// Whether the vehicle's own (matrix) speed is trusted, per vehicle: dropped for good (until [`MatrixTrust::reset`])
/// when the gearbox clearly says the car moves (in 2nd or higher, well above its idle reading: not a launch or a
/// burnout in first) while the matrix speed (signed) stays under [`STOPPED_KMH`] for more than [`DISTRUST_MS`]:
/// stopped, or backward (a sign-inverted matrix).
#[derive(Debug, Default)]
pub struct MatrixTrust {
    /// Since when (ms) the two disagree.
    since: Option<u64>,
    untrusted: bool,
    /// When it was dropped.
    untrusted_at: Option<u64>,
}

/// How long the gearbox and the matrix must disagree before the matrix is dropped (ms).
pub const DISTRUST_MS: u64 = 1000;
/// A verdict this recent (ms) when a pause begins is revoked: see [`MatrixTrust::pause`].
pub const PAUSE_REVOKES_MS: u64 = 150;

impl MatrixTrust {
    /// Trusted again (another vehicle).
    pub fn reset(&mut self) {
        *self = MatrixTrust::default();
    }

    /// One check at `now_ms`: the matrix speed (None: none), the gear shown and the gearbox estimate
    /// (`speed_fraction`, `idle_fraction`, see [`fallback_speed_kmh`]). Returns `Some(false)` once, when the
    /// matrix is dropped.
    pub fn update(
        &mut self,
        matrix_kmh: Option<f32>,
        gear: i32,
        speed_fraction: f32,
        idle_fraction: f32,
        now_ms: u64,
    ) -> Option<bool> {
        let gearbox_moves = gear >= 2 && gearbox_moves_forward(gear, speed_fraction, idle_fraction);
        // Signed: a matrix reading backward while the gearbox moves forward (an inverted forward row) disagrees too;
        // with R11 it would put the brake on the game's RT, an accelerator.
        let disagree = gearbox_moves && matrix_kmh.is_some_and(|v| v < STOPPED_KMH);
        if self.untrusted || !disagree {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) > DISTRUST_MS {
            self.untrusted = true;
            self.untrusted_at = Some(now_ms);
            return Some(false);
        }
        None
    }

    /// One check at `now_ms` while the game is in slow motion or just left it (the matrix speed is then not the
    /// car's, and a crash camera spins the car): the check is paused (the disagreement starts over), and a verdict
    /// reached at most [`PAUSE_REVOKES_MS`] before (the slow motion is seen a little late) is revoked. Returns true
    /// when it revokes one.
    pub fn pause(&mut self, now_ms: u64) -> bool {
        self.since = None;
        if self.untrusted && self.untrusted_at.is_some_and(|t| t <= now_ms && now_ms - t <= PAUSE_REVOKES_MS) {
            self.untrusted = false;
            self.untrusted_at = None;
            return true;
        }
        false
    }

    pub fn trusted(&self) -> bool {
        !self.untrusted
    }
}

/// A pedal past this counts as pressed for [`hold_with_handbrake`].
pub const HOLD_PEDAL: f32 = 0.05;
/// R13 engages at or under this measured speed (km/h, either way): where the brake pedal stops braking
/// ([`STOPPED_KMH`]), so the brake held never leaves the car free to creep in gear in between...
pub const HOLD_ENGAGE_KMH: f32 = STOPPED_KMH;
/// ...and, once holding, lets go over this one (hysteresis: no alternation around a threshold). Under it, it also
/// engages when the prediction reads a stop two ticks in a row (the brake let go on it: slowing down).
pub const HOLD_RELEASE_KMH: f32 = 3.0;

/// R13's state from one tick to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HoldState {
    /// The handbrake holds the car (pad RB; in a forward gear or neutral the drive is cut too, [`hold_cuts_drive`]).
    pub held: bool,
    /// Not held yet, but the prediction read a stop under [`HOLD_RELEASE_KMH`] measured this tick: held if it
    /// still does next tick.
    pub armed: bool,
}

/// Ruling R13: with a manual gearbox (H-pattern or sequential, the pedals routed by gear), the brake pedal pressed
/// while the car is stopped holds it with the game's handbrake (pad RB) instead of sending nothing, so it stays put
/// on a slope or at a light without the game's brake-to-reverse. Let go as soon as the brake is released or the
/// throttle pressed.
///
/// Stopped is judged on `measured_kmh`, the vehicle's own trusted (matrix) speed as measured (None never holds: no
/// trusted matrix), with `predicted_kmh` the same matrix speed a tenth of a second ahead ([`predicted_kmh`], as
/// [`map_pedals`] uses it; NaN: none). It engages at once at or under [`HOLD_ENGAGE_KMH`] measured (the brake pedal
/// lets go there: no gap where it does nothing), or, under [`HOLD_RELEASE_KMH`] measured, after two ticks in a row
/// with the prediction at or under [`STOPPED_KMH`] (the brake already let go on it; one noisy tick never holds). A
/// prediction alone never holds (braking hard, or an impact, reads 0 at speed). Held (`last`), it stays until over
/// [`HOLD_RELEASE_KMH`]. A NaN speed never holds.
pub fn hold_with_handbrake(
    gear: Option<i32>,
    mode: GearMode,
    measured_kmh: Option<f32>,
    predicted_kmh: f32,
    throttle: f32,
    brake: f32,
    last: HoldState,
) -> HoldState {
    let pressed = gear.is_some() && mode != GearMode::Automatic && brake > HOLD_PEDAL && !(throttle > HOLD_PEDAL);
    let Some(v) = measured_kmh.filter(|_| pressed).map(f32::abs) else {
        return HoldState::default();
    };
    if last.held {
        return HoldState { held: v < HOLD_RELEASE_KMH, armed: false };
    }
    if v <= HOLD_ENGAGE_KMH {
        return HoldState { held: true, armed: false };
    }
    // The predicted stop: held on its second tick in a row.
    let predicted_stop = v < HOLD_RELEASE_KMH && predicted_kmh.abs() <= STOPPED_KMH;
    HoldState { held: predicted_stop && last.armed, armed: predicted_stop && !last.armed }
}

/// Whether R13's hold also cuts the drive of the player's gearbox (its clutch, the engaged gear kept, no gear
/// command): in a forward gear or neutral, where the handbrake alone does not hold a car driven at idle (in-game
/// run: 1.3-1.9 km/h in 2nd with the handbrake on). Never in reverse (R13 there holds with the handbrake only).
pub fn hold_cuts_drive(gear: Option<i32>, hold: HoldState) -> bool {
    hold.held && gear.is_some_and(|g| g >= 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: GearMode = GearMode::HPattern;
    const SEQ: GearMode = GearMode::Sequential;

    fn was(held: bool) -> HoldState {
        HoldState { held, armed: false }
    }

    #[test]
    fn the_brake_at_a_stop_holds_with_the_handbrake() {
        // Steady speeds: the prediction is the measured speed.
        let hold = |gear, mode, v: Option<f32>, throttle, brake, held| {
            hold_with_handbrake(gear, mode, v, v.unwrap_or(0.0), throttle, brake, was(held)).held
        };
        for gear in [-1, 0, 1, 3] {
            assert!(hold(Some(gear), H, Some(0.0), 0.0, 0.8, false), "gear {gear}");
            assert!(hold(Some(gear), SEQ, Some(-1.4), 0.0, 0.3, false), "gear {gear}");
        }
        // Stopped as the brake pedal counts it: the hold takes over where the brake lets go (2 km/h).
        assert!(hold(Some(2), H, Some(1.8), 0.0, 0.8, false), "1.8 km/h: the brake sends nothing, the hold holds");
        assert!(hold(Some(2), SEQ, Some(STOPPED_KMH), 0.0, 1.0, false), "at 2 km/h exactly");
        assert!(hold(Some(-1), H, Some(-2.0), 0.0, 1.0, false), "reverse, at 2 km/h backward");
        assert!(!hold(Some(1), H, Some(2.01), 0.0, 0.8, false), "over 2 km/h the brake brakes (LT)");
        assert!(!hold(Some(1), H, Some(5.0), 0.0, 0.8, false), "rolling: the brake brakes");
        assert!(!hold(Some(-1), H, Some(-2.5), 0.0, 0.8, false));
        assert!(!hold(Some(1), H, None, 0.0, 0.8, false), "no trusted matrix speed: never");
        assert!(!hold(Some(1), H, None, 0.0, 0.8, true));
        assert!(!hold(Some(1), H, Some(0.0), 0.0, 0.0, true), "released");
        assert!(!hold(Some(1), H, Some(0.0), 0.0, 0.05, false), "pedal noise");
        assert!(!hold(Some(1), H, Some(0.0), 0.3, 0.8, true), "throttle pressed: let go");
        assert!(!hold(Some(1), GearMode::Automatic, Some(0.0), 0.0, 0.8, false), "automatic: stock");
        assert!(!hold(None, H, Some(0.0), 0.0, 0.8, false), "no gearbox: stock");
        assert!(!hold(Some(1), H, Some(f32::NAN), 0.0, 0.8, true), "unknown speed");
        // Braking: the prediction reads the stop before the measured speed does. Under 3 km/h measured it holds
        // after two ticks in a row (the brake already let go); braking hard faster than that (or an impact), never.
        let pred = |gear, v: f32, a: f32, last| {
            hold_with_handbrake(Some(gear), H, Some(v), predicted_kmh(v, a), 0.0, 1.0, last)
        };
        for (gear, v, a) in [(2, 2.6, -30.0), (-1, -2.9, 20.0)] {
            let first = pred(gear, v, a, HoldState::default());
            assert_eq!(first, HoldState { held: false, armed: true }, "{v}: one tick arms only");
            assert_eq!(pred(gear, v, a, first), was(true), "{v}: the second tick in a row holds");
            // Not two in a row: a tick without the predicted stop disarms.
            let off = pred(gear, v, 0.0, first);
            assert_eq!(off, HoldState::default(), "{v}: disarmed");
            assert_eq!(pred(gear, v, a, off), first, "{v}: armed again, not held");
        }
        for (v, a) in [(3.6, -100.0), (20.0, -2000.0)] {
            let first = pred(2, v, a, HoldState::default());
            assert_eq!(pred(2, v, a, first), HoldState::default(), "{v} km/h: never");
        }
        let nan = hold_with_handbrake(Some(2), H, Some(2.6), f32::NAN, 0.0, 1.0, HoldState::default());
        assert_eq!(nan, HoldState::default(), "unknown prediction");
        // Released while armed: nothing.
        let armed = HoldState { held: false, armed: true };
        assert_eq!(hold_with_handbrake(Some(2), H, Some(2.6), 0.0, 0.0, 0.0, armed), HoldState::default());
    }

    #[test]
    fn the_hold_cuts_the_drive_in_a_forward_gear_or_neutral_only() {
        for gear in [0, 1, 2, 6] {
            assert!(hold_cuts_drive(Some(gear), was(true)), "gear {gear}");
            assert!(!hold_cuts_drive(Some(gear), was(false)), "gear {gear}: not held");
            assert!(!hold_cuts_drive(Some(gear), HoldState { held: false, armed: true }), "gear {gear}: armed only");
        }
        assert!(!hold_cuts_drive(Some(-1), was(true)), "reverse: the handbrake only");
        assert!(!hold_cuts_drive(None, was(true)), "no gearbox");
    }

    /// One tick with the brake pedal fully pressed: whether it acts (brakes through a trigger or holds with the
    /// handbrake) and R13's new state.
    fn brake_acts(gear: i32, mode: GearMode, v: f32, a: f32, last: HoldState) -> (bool, HoldState) {
        let predicted = predicted_kmh(v, a);
        let (lt, rt) = map_pedals(Some(gear), mode, predicted, 0.0, 1.0);
        let hold = hold_with_handbrake(Some(gear), mode, Some(v), predicted, 0.0, 1.0, last);
        (lt > 0.0 || rt > 0.0 || hold.held, hold)
    }

    #[test]
    fn the_brake_pedal_held_at_a_stop_never_lets_the_car_creep() {
        // Every speed under 3 km/h, steady or braking: the brake pedal held brakes or holds; at most one tick does
        // nothing, and only while armed (in-game run: the brake let go under 2 km/h, the hold engaged only under
        // 1.5, the car crept in 2nd).
        for mode in [H, SEQ] {
            for (gear, sign) in [(1, 1.0f32), (2, 1.0), (0, 1.0), (-1, -1.0)] {
                for a in [0.0f32, 5.0, 15.0, 29.0] {
                    for i in 0..300 {
                        let v = sign * i as f32 * 0.01;
                        // Slowing down: the acceleration against the motion.
                        let (acts, first) = brake_acts(gear, mode, v, -sign * a, HoldState::default());
                        assert!(acts || first.armed, "{mode:?} gear {gear}: {v:+.2} km/h slowing by {a}: nothing");
                        let (acts, _) = brake_acts(gear, mode, v, -sign * a, first);
                        assert!(acts, "{mode:?} gear {gear}: {v:+.2} km/h slowing by {a}: nothing on the second tick");
                    }
                }
            }
        }
    }

    #[test]
    fn the_pilot_step_c_trace_holds_then_lets_go() {
        // Step c of the in-game run: 2.06 down to 1.12 km/h in 2nd, the brake held (then released).
        let trace = [2.06f32, 1.95, 1.52, 1.80, 2.06, 1.70, 1.40, 1.12];
        let mut last = HoldState::default();
        let mut prev = 2.06f32;
        for (i, v) in trace.into_iter().enumerate() {
            let a = (v - prev) / 0.016;
            prev = v;
            let (acts, now) = brake_acts(2, SEQ, v, a, last);
            assert!(acts, "tick {i}: {v} km/h, the brake does nothing");
            if i > 0 {
                assert!(now.held, "tick {i}: {v} km/h, the handbrake holds from the first tick at or under 2 km/h");
                assert!(hold_cuts_drive(Some(2), now), "tick {i}: and the drive is cut");
            }
            last = now;
        }
        // Released: let go at once, drive back.
        let released = hold_with_handbrake(Some(2), SEQ, Some(1.12), 1.12, 0.0, 0.0, last);
        assert!(!released.held && !hold_cuts_drive(Some(2), released));
    }

    #[test]
    fn the_handbrake_has_hysteresis() {
        let hold = |gear, v: f32, held| hold_with_handbrake(Some(gear), H, Some(v), v, 0.0, 0.8, was(held)).held;
        // Held: stays up to 3 km/h (pushed on a slope, noise), lets go over it.
        assert!(hold(1, 2.9, true));
        assert!(hold(-1, -2.5, true));
        assert!(!hold(1, 3.0, true));
        // A speed wandering around 2 km/h: one engagement, no alternation.
        let mut held = false;
        let mut changes = 0;
        for (i, v) in [2.4, 2.1, 1.9, 1.4, 2.1, 1.8, 2.6, 2.2, 1.7, 2.5, 1.0, 0.0].into_iter().enumerate() {
            let now = hold(2, v, held);
            if now != held {
                changes += 1;
                assert!(now && v <= STOPPED_KMH, "tick {i}: only engages, at or under 2 km/h");
            }
            held = now;
        }
        assert_eq!((changes, held), (1, true));
    }

    #[test]
    fn automatic_is_stock() {
        for speed in [-20.0, 0.0, 20.0] {
            assert_eq!(map_pedals(Some(-1), GearMode::Automatic, speed, 0.7, 0.3), (0.3, 0.7));
            assert_eq!(map_pedals(Some(2), GearMode::Automatic, speed, 0.7, 0.3), (0.3, 0.7));
        }
    }

    #[test]
    fn no_gearbox_is_stock() {
        for mode in [H, SEQ] {
            for speed in [-20.0, 0.0, 20.0] {
                assert_eq!(map_pedals(None, mode, speed, 0.7, 0.3), (0.3, 0.7), "{mode:?} {speed}");
            }
        }
    }

    #[test]
    fn reverse_throttle_drives_backward_on_lt() {
        for mode in [H, SEQ] {
            for speed in [-30.0, 0.0, 10.0] {
                let (lt, rt) = map_pedals(Some(-1), mode, speed, 0.6, 0.0);
                assert_eq!((lt, rt), (0.6, 0.0), "{mode:?} {speed}: never RT under the throttle in reverse");
            }
        }
    }

    #[test]
    fn reverse_brake_is_rt_only_while_rolling_backward() {
        for mode in [H, SEQ] {
            assert_eq!(map_pedals(Some(-1), mode, -10.0, 0.0, 0.8), (0.0, 0.8), "rolling back: brakes");
            assert_eq!(map_pedals(Some(-1), mode, -1.0, 0.0, 0.8), (0.0, 0.0), "stopped: nothing");
            assert_eq!(map_pedals(Some(-1), mode, 0.0, 0.0, 0.8), (0.0, 0.0));
            // Rolling forward in R (a trusted matrix speed): the game's LT brakes a car moving forward (mirror of R11).
            assert_eq!(map_pedals(Some(-1), mode, 30.0, 0.0, 0.8), (0.8, 0.0), "rolling forward: LT brakes");
            assert_eq!(map_pedals(Some(-1), mode, 1.5, 0.0, 0.8), (0.0, 0.0), "barely rolling forward: nothing");
        }
        // Both pedals: throttle backward, brake on RT while rolling back.
        assert_eq!(map_pedals(Some(-1), H, -10.0, 0.5, 0.4), (0.5, 0.4));
        // Both pedals rolling forward in R: both on LT, the stronger.
        assert_eq!(map_pedals(Some(-1), H, 10.0, 0.5, 0.8), (0.8, 0.0));
        assert_eq!(map_pedals(Some(-1), H, 10.0, 0.9, 0.3), (0.9, 0.0));
    }

    #[test]
    fn forward_brake_is_lt_only_while_rolling_forward() {
        for mode in [H, SEQ] {
            for gear in [0, 1, 2, 6] {
                assert_eq!(map_pedals(Some(gear), mode, 30.0, 0.0, 0.9), (0.9, 0.0), "{gear}: moving, brakes");
                assert_eq!(map_pedals(Some(gear), mode, 1.5, 0.0, 0.9), (0.0, 0.0), "{gear}: stopped, no reverse");
                assert_eq!(map_pedals(Some(gear), mode, 0.0, 0.0, 0.9), (0.0, 0.0));
                let back = map_pedals(Some(gear), mode, -10.0, 0.0, 0.9);
                assert_eq!(back, (0.0, 0.9), "{gear}: rolling back, RT brakes (R11)");
                let barely = map_pedals(Some(gear), mode, -1.5, 0.0, 0.9);
                assert_eq!(barely, (0.0, 0.0), "{gear}: barely rolling back: nothing");
                let both = map_pedals(Some(gear), mode, -10.0, 0.4, 0.9);
                assert_eq!(both, (0.0, 0.9), "{gear}: both pedals: the stronger on RT");
                assert_eq!(map_pedals(Some(gear), mode, -10.0, 0.95, 0.3), (0.0, 0.95));
            }
        }
    }

    #[test]
    fn forward_throttle_stays_rt() {
        for speed in [-10.0, 0.0, 50.0] {
            assert_eq!(map_pedals(Some(1), H, speed, 0.8, 0.0), (0.0, 0.8));
            assert_eq!(map_pedals(Some(0), SEQ, speed, 0.8, 0.0), (0.0, 0.8));
        }
    }

    #[test]
    fn threshold_is_strictly_above_two_kmh() {
        assert_eq!(map_pedals(Some(1), H, STOPPED_KMH, 0.0, 1.0), (0.0, 0.0));
        assert_eq!(map_pedals(Some(1), H, STOPPED_KMH + 0.1, 0.0, 1.0), (1.0, 0.0));
        assert_eq!(map_pedals(Some(-1), H, -STOPPED_KMH, 0.0, 1.0), (0.0, 0.0));
        assert_eq!(map_pedals(Some(-1), H, -STOPPED_KMH - 0.1, 0.0, 1.0), (0.0, 1.0));
        assert_eq!(map_pedals(Some(-1), H, STOPPED_KMH, 0.0, 1.0), (0.0, 0.0));
        assert_eq!(map_pedals(Some(-1), H, STOPPED_KMH + 0.1, 0.0, 1.0), (1.0, 0.0));
    }

    #[test]
    fn a_nan_speed_counts_as_stopped() {
        assert_eq!(map_pedals(Some(1), H, f32::NAN, 0.4, 1.0), (0.0, 0.4));
        assert_eq!(map_pedals(Some(-1), H, f32::NAN, 0.4, 1.0), (0.4, 0.0));
    }

    #[test]
    fn pedal_gear_by_command() {
        // No gearbox acquired: stock, whatever the command.
        assert_eq!(pedal_gear(GearCommand::Hold(-1), None, None), None);
        assert_eq!(pedal_gear(GearCommand::Sequential(0), None, None), None);
        // Automatic: stock.
        assert_eq!(pedal_gear(GearCommand::Automatic, Some(3), None), None);
        // H-pattern: the lever's gear, not the shown one (steady while the game shifts or flaps).
        assert_eq!(pedal_gear(GearCommand::Hold(-1), Some(1), None), Some(-1));
        assert_eq!(pedal_gear(GearCommand::Hold(0), Some(3), None), Some(0));
        assert_eq!(pedal_gear(GearCommand::Hold(2), Some(1), None), Some(2));
        // Sequential: the shown gear when nothing is held yet.
        assert_eq!(pedal_gear(GearCommand::Sequential(1), Some(-1), None), Some(-1));
        assert_eq!(pedal_gear(GearCommand::Sequential(0), Some(4), None), Some(4));
        // Sequential: the held gear, ahead of the shown one (down to R, the game still shows 1 for a moment).
        assert_eq!(pedal_gear(GearCommand::Sequential(0), Some(1), Some(-1)), Some(-1));
        assert_eq!(pedal_gear(GearCommand::Sequential(-1), Some(-1), Some(1)), Some(1));
        // The held gear means nothing in the other modes, nor without a gearbox.
        assert_eq!(pedal_gear(GearCommand::Hold(2), Some(2), Some(-1)), Some(2));
        assert_eq!(pedal_gear(GearCommand::Automatic, Some(2), Some(-1)), None);
        assert_eq!(pedal_gear(GearCommand::Sequential(0), None, Some(-1)), None);
    }

    #[test]
    fn prediction_only_when_slowing_down() {
        // Braking hard from 4 km/h (-30 km/h per s): 1 km/h expected 0.1 s ahead, already "stopped".
        assert!((predicted_kmh(4.0, -30.0) - 1.0).abs() < 1e-4);
        assert!(map_pedals(Some(1), H, predicted_kmh(4.0, -30.0), 0.0, 1.0).0 == 0.0, "the brake let go early");
        // Rolling back and slowing: towards zero.
        assert!((predicted_kmh(-5.0, 20.0) + 3.0).abs() < 1e-4);
        // Crossing zero: 0.
        assert_eq!(predicted_kmh(2.5, -50.0), 0.0);
        assert_eq!(predicted_kmh(-2.5, 50.0), 0.0);
        // Speeding up, or steady: as is.
        assert_eq!(predicted_kmh(10.0, 30.0), 10.0);
        assert_eq!(predicted_kmh(-10.0, -30.0), -10.0);
        assert_eq!(predicted_kmh(10.0, 0.0), 10.0);
        // Garbage acceleration: as is.
        assert_eq!(predicted_kmh(10.0, f32::NAN), 10.0);
    }

    #[test]
    fn the_gearbox_clearly_moving_forward() {
        // 3rd at 30% of top speed, idle reading 5%: moving. At idle, in N or R, or with no numbers: not.
        assert!(gearbox_moves_forward(3, 0.3, 0.05));
        assert!(gearbox_moves_forward(1, 0.3, 0.05));
        assert!(!gearbox_moves_forward(3, 0.1, 0.05), "under twice the idle reading plus 3%");
        assert!(!gearbox_moves_forward(0, 0.3, 0.05));
        assert!(!gearbox_moves_forward(-1, 0.3, 0.05));
        assert!(!gearbox_moves_forward(3, f32::NAN, 0.05));
        assert!(gearbox_moves_forward(3, 0.3, f32::NAN), "an unknown idle reading counts as 0");
    }

    #[test]
    fn the_trust_check_pauses_in_slow_motion_and_a_late_verdict_is_revoked() {
        // Run 13: after a crash, the crash camera's slow motion; the matrix reads -40 km/h, the gearbox 81% in 5th.
        // Paused the whole time: never dropped.
        let mut t = MatrixTrust::default();
        for i in 0..60u64 {
            assert!(!t.pause(i * 50));
        }
        assert!(t.trusted());
        // Disagreeing 900 ms, paused, then disagreeing again: the count starts over (no verdict 100 ms later).
        let mut t = MatrixTrust::default();
        for i in 0..=18u64 {
            assert_eq!(t.update(Some(-40.0), 5, 0.81, 0.05, i * 50), None);
        }
        t.pause(950);
        for i in 0..20u64 {
            assert_eq!(t.update(Some(-40.0), 5, 0.81, 0.05, 1000 + i * 50), None, "{i}");
        }
        assert!(t.trusted());
        // A verdict reached just before the slow motion is seen: revoked; one long before stays.
        let mut t = MatrixTrust::default();
        let mut at = None;
        for i in 0..30u64 {
            if t.update(Some(-40.0), 5, 0.81, 0.05, i * 50) == Some(false) {
                at = Some(i * 50);
                break;
            }
        }
        let at = at.expect("a verdict");
        assert!(t.pause(at + PAUSE_REVOKES_MS), "revoked");
        assert!(t.trusted());
        let mut t = MatrixTrust::default();
        for i in 0..30u64 {
            t.update(Some(-40.0), 5, 0.81, 0.05, i * 50);
        }
        assert!(!t.trusted());
        assert!(!t.pause(30 * 50 + PAUSE_REVOKES_MS), "stays");
        assert!(!t.trusted());
    }

    #[test]
    fn a_matrix_reading_backward_while_the_gearbox_moves_forward_is_dropped() {
        // A sign-inverted forward row: driving forward in 3rd reads -40 km/h. With R11 the brake would be the
        // game's RT (an accelerator): dropped after 1 s, like a matrix reading 0.
        let mut t = MatrixTrust::default();
        let mut told = None;
        for i in 0..30u64 {
            if let Some(v) = t.update(Some(-40.0), 3, 0.3, 0.05, i * 50) {
                told = Some((i, v));
            }
        }
        assert_eq!(told, Some((21, false)));
        assert!(!t.trusted());
        // Rolling back in 2nd (a slope) while the gearbox reads idle: not a disagreement.
        let mut t = MatrixTrust::default();
        for i in 0..60u64 {
            assert_eq!(t.update(Some(-8.0), 2, 0.05, 0.05, i * 50), None);
        }
        assert!(t.trusted());
    }

    #[test]
    fn the_matrix_is_dropped_when_the_gearbox_clearly_moves() {
        let mut t = MatrixTrust::default();
        assert!(t.trusted());
        // Agreeing (both moving, both stopped): trusted.
        for i in 0..50 {
            assert_eq!(t.update(Some(40.0), 3, 0.3, 0.06, i * 50), None);
            assert_eq!(t.update(Some(0.0), 3, 0.06, 0.06, i * 50 + 25), None);
        }
        assert!(t.trusted());
        // A launch or a burnout in first (high revs, wheels spinning, car still): never dropped.
        for i in 0..100 {
            assert_eq!(t.update(Some(0.0), 1, 0.5, 0.05, 5000 + i * 50), None);
        }
        assert!(t.trusted());
        // In 2nd at 0.3 of the top speed, the matrix reads 0 for 1 s: still trusted; just past: dropped, told once.
        let mut told = Vec::new();
        for i in 0..30u64 {
            if let Some(v) = t.update(Some(0.5), 2, 0.3, 0.05, 20_000 + i * 50) {
                told.push((i, v));
            }
        }
        assert_eq!(told, vec![(21, false)]);
        assert!(!t.trusted());
        // Dropped for good, until reset.
        assert_eq!(t.update(Some(40.0), 3, 0.3, 0.06, 30_000), None);
        assert!(!t.trusted());
        t.reset();
        assert!(t.trusted());
        // A disagreement that ends before 1 s starts over; no matrix speed is no disagreement.
        for i in 0..15u64 {
            assert_eq!(t.update(Some(0.0), 2, 0.3, 0.05, 40_000 + i * 50), None);
        }
        assert_eq!(t.update(Some(40.0), 2, 0.3, 0.05, 40_800), None);
        for i in 0..15u64 {
            assert_eq!(t.update(Some(0.0), 2, 0.3, 0.05, 41_000 + i * 50), None);
            assert_eq!(t.update(None, 2, 0.3, 0.05, 41_000 + i * 50 + 25), None);
        }
        assert!(t.trusted());
    }

    #[test]
    fn fallback_speed_takes_the_gears_direction_and_ignores_idle() {
        // Stopped in gear: the engine idles, the estimate reads the idle share.
        assert_eq!(fallback_speed_kmh(1, 0.04, 0.04), 0.0);
        assert_eq!(fallback_speed_kmh(-1, 0.04, 0.04), 0.0);
        assert_eq!(fallback_speed_kmh(2, 0.0, 0.0), 0.0);
        // Moving: the gear gives the sign.
        let fwd = fallback_speed_kmh(3, 0.3, 0.05);
        assert!((fwd - 0.3 * NOMINAL_TOP_KMH).abs() < 1e-3, "{fwd}");
        let back = fallback_speed_kmh(-1, 0.1, 0.03);
        assert!((back + 0.1 * NOMINAL_TOP_KMH).abs() < 1e-3, "{back}");
        // Neutral counts forward.
        assert!(fallback_speed_kmh(0, 0.2, 0.02) > STOPPED_KMH);
        // Garbage: stopped.
        assert_eq!(fallback_speed_kmh(1, f32::NAN, 0.02), 0.0);
    }
}
