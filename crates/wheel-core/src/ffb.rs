//! Force-feedback model: effects from car state and game rumble.

use crate::settings::Settings;
use crate::types::{CarState, Effects};

/// Compute the effects for this tick.
pub fn compute(car: Option<&CarState>, rumble: (u16, u16), s: &Settings) -> Effects {
    let car = match car {
        Some(c) if s.ffb => c,
        _ => return Effects::default(),
    };
    let speed = if car.speed_fraction.is_nan() { 0.0 } else { car.speed_fraction.clamp(0.0, 1.0) };

    let spring_pct = (s.spring as f32 + s.spring_speed as f32 * speed).clamp(0.0, 100.0);
    let spring_coeff = ((spring_pct * 100.0).round() as i32).clamp(0, 10_000);

    let damper = s.damper.min(100) as i32;
    let damper_coeff = if speed <= 0.5 { damper * 100 } else { damper * 50 };

    let (low, high) = rumble;
    let loud = low.max(high) as u64;
    let rumble_pct = s.rumble.min(100) as u64;
    let mut shake_magnitude = ((loud * rumble_pct * 100 + 32_767) / 65_535) as u32;
    let mut shake_period_us = if loud == 0 {
        0
    } else if high >= low {
        25_000
    } else {
        60_000
    };
    if car.refused {
        shake_magnitude = 6000;
        if shake_period_us == 0 {
            shake_period_us = 25_000;
        }
    }

    Effects {
        spring_coeff,
        spring_sat: 10_000,
        damper_coeff,
        shake_magnitude: shake_magnitude.min(10_000),
        shake_period_us,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> Settings {
        Settings::default()
    }
    fn car(speed: f32) -> CarState {
        CarState { speed_fraction: speed, ..CarState::default() }
    }

    #[test]
    fn no_car_no_force() {
        assert_eq!(compute(None, (65535, 65535), &d()), Effects::default());
    }

    #[test]
    fn spring_grows_with_speed() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        assert_eq!(compute(Some(&car(0.0)), (0, 0), &s).spring_coeff, 3000);
        let e = compute(Some(&car(1.0)), (0, 0), &s);
        assert_eq!(e.spring_coeff, 7000);
        assert_eq!(e.spring_sat, 10000);
        s.spring = 80;
        assert_eq!(compute(Some(&car(1.0)), (0, 0), &s).spring_coeff, 10000);
    }

    #[test]
    fn damper_lighter_at_speed() {
        let mut s = d();
        s.ffb = true;
        s.damper = 15;
        assert_eq!(compute(Some(&car(0.2)), (0, 0), &s).damper_coeff, 1500);
        assert_eq!(compute(Some(&car(0.8)), (0, 0), &s).damper_coeff, 750);
    }

    #[test]
    fn rumble_scaled() {
        let mut s = d();
        s.ffb = true;
        s.rumble = 50;
        let e = compute(Some(&car(0.0)), (65535, 0), &s);
        assert_eq!(e.shake_magnitude, 5000);
        assert_eq!(e.shake_period_us, 60000);
        let e = compute(Some(&car(0.0)), (0, 65535), &s);
        assert_eq!(e.shake_period_us, 25000);
        let e = compute(Some(&car(0.0)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (0, 0));
    }

    #[test]
    fn refused_shakes() {
        let mut s = d();
        s.ffb = true;
        let c = CarState { refused: true, ..CarState::default() };
        let e = compute(Some(&c), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (6000, 25000));
    }

    #[test]
    fn ffb_off_setting() {
        let mut s = d();
        s.ffb = false;
        assert_eq!(compute(Some(&car(0.5)), (65535, 65535), &s), Effects::default());
    }
}
