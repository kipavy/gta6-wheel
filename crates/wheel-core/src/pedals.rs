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
//! - at a stop (measured trusted speed under [`HOLD_ENGAGE_KMH`], released over [`HOLD_RELEASE_KMH`]), the brake
//!   pedal holds the car with the game's handbrake (pad RB) while
//!   the throttle is released (ruling R13, [`hold_with_handbrake`]).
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
