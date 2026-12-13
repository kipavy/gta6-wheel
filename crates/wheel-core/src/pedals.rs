//! Pedals -> the game's triggers, by gear (as ikt's GTA V manual transmission mod does at the input level).
//!
//! GTA drives backward on its brake trigger (LT) at a standstill, whatever gear the gearbox holds, and puts
//! first back in on its throttle trigger (RT) while in reverse. With a manual gearbox (H-pattern or sequential,
//! once the player's gearbox is acquired) the pedals are routed so the game never does either:
//!
//! - in reverse, the throttle pedal drives backward (game LT); the brake pedal is the game's RT only while the
//!   car rolls backward faster than [`STOPPED_KMH`] (else nothing);
//! - in a forward gear or neutral, the throttle pedal is RT as before; the brake pedal is the game's LT only while
//!   the car rolls forward faster than [`STOPPED_KMH`], so braking to a stop never engages the game's reverse.
//!
//! Automatic, an H-pattern before its first gear, electric cars and a gearbox not acquired yet: stock (brake LT,
//! throttle RT).

use crate::types::{GearCommand, GearMode};

/// Below this speed (km/h, either way) the car counts as stopped: the brake pedal sends nothing.
pub const STOPPED_KMH: f32 = 2.0;

/// The gear the pedals are routed for: `None` stock routing (automatic, no gearbox acquired), `Some(-1)` reverse,
/// `Some(0)` neutral, `Some(n)` forward. An H-pattern `Hold(n)` is the lever's gear (the driver's intent, steady
/// while the game shifts); sequential is the gear the car shows. `car_gear`: the acquired gearbox's shown gear,
/// `None` when no gearbox is acquired (electric car, not found yet).
pub fn pedal_gear(cmd: GearCommand, car_gear: Option<i32>) -> Option<i32> {
    let shown = car_gear?;
    match cmd {
        GearCommand::Automatic => None,
        GearCommand::Hold(n) => Some(n),
        GearCommand::Sequential(_) => Some(shown),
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
        (throttle, if rolling_back { brake } else { 0.0 })
    } else {
        let rolling_forward = speed_kmh > STOPPED_KMH;
        (if rolling_forward { brake } else { 0.0 }, throttle)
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

#[cfg(test)]
mod tests {
    use super::*;

    const H: GearMode = GearMode::HPattern;
    const SEQ: GearMode = GearMode::Sequential;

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
            assert_eq!(map_pedals(Some(-1), mode, 10.0, 0.0, 0.8), (0.0, 0.0), "rolling forward: nothing");
        }
        // Both pedals: throttle backward, brake on RT while rolling back.
        assert_eq!(map_pedals(Some(-1), H, -10.0, 0.5, 0.4), (0.5, 0.4));
    }

    #[test]
    fn forward_brake_is_lt_only_while_rolling_forward() {
        for mode in [H, SEQ] {
            for gear in [0, 1, 2, 6] {
                assert_eq!(map_pedals(Some(gear), mode, 30.0, 0.0, 0.9), (0.9, 0.0), "{gear}: moving, brakes");
                assert_eq!(map_pedals(Some(gear), mode, 1.5, 0.0, 0.9), (0.0, 0.0), "{gear}: stopped, no reverse");
                assert_eq!(map_pedals(Some(gear), mode, 0.0, 0.0, 0.9), (0.0, 0.0));
                assert_eq!(map_pedals(Some(gear), mode, -10.0, 0.0, 0.9), (0.0, 0.0), "{gear}: rolling back");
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
    }

    #[test]
    fn a_nan_speed_counts_as_stopped() {
        assert_eq!(map_pedals(Some(1), H, f32::NAN, 0.4, 1.0), (0.0, 0.4));
        assert_eq!(map_pedals(Some(-1), H, f32::NAN, 0.4, 1.0), (0.4, 0.0));
    }

    #[test]
    fn pedal_gear_by_command() {
        // No gearbox acquired: stock, whatever the command.
        assert_eq!(pedal_gear(GearCommand::Hold(-1), None), None);
        assert_eq!(pedal_gear(GearCommand::Sequential(0), None), None);
        // Automatic: stock.
        assert_eq!(pedal_gear(GearCommand::Automatic, Some(3)), None);
        // H-pattern: the lever's gear, not the shown one (steady while the game shifts or flaps).
        assert_eq!(pedal_gear(GearCommand::Hold(-1), Some(1)), Some(-1));
        assert_eq!(pedal_gear(GearCommand::Hold(0), Some(3)), Some(0));
        assert_eq!(pedal_gear(GearCommand::Hold(2), Some(1)), Some(2));
        // Sequential: the shown gear.
        assert_eq!(pedal_gear(GearCommand::Sequential(1), Some(-1)), Some(-1));
        assert_eq!(pedal_gear(GearCommand::Sequential(0), Some(4)), Some(4));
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
