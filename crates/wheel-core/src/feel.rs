//! Effects from the car itself, on the vibration channel: the ABS pulse under hard braking (`abs_feel`), a kick when
//! a gear engages (`shift_feel`) and the engine with its revs (`engine_feel`). Pure.
//! Wheel Bridge (maruyamajin, GPL-3.0) and WheelFFB have effects of the same kind.

use crate::settings::Settings;
use crate::types::{CarState, Effects};

pub const SHIFT_MS: u64 = 120;
const SHIFT_HZ: f32 = 35.0;
pub const ABS_BRAKE: f32 = 0.85;
pub const ABS_KMH: f32 = 30.0;
const ABS_SHARE: f32 = 0.35;
const ABS_HZ: f32 = 15.0;
const ENGINE_HZ: (f32, f32) = (25.0, 80.0);

/// What one tick knows.
#[derive(Clone, Copy, Debug, Default)]
pub struct FeelIn {
    pub now_ms: u64,
    /// Driving a car in play, the input read, not the game's auto-drive.
    pub active: bool,
    /// The gearbox's state; None with no gearbox (an electric car).
    pub car: Option<CarState>,
    pub gas: f32,
    pub brake: f32,
    /// The car's own speed (either sign), when known.
    pub kmh: Option<f32>,
    pub stalled: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeelOut {
    /// Vibrations to add: (share of the full force, Hz).
    pub vib: Vec<(f32, f32)>,
    /// The effects that began this tick, for the log.
    pub started: Vec<&'static str>,
}

impl FeelOut {
    /// `e` with these effects on top. `jolt`: an impact is playing, which is felt clean (no vibration).
    pub fn apply(&self, mut e: Effects, jolt: bool, s: &Settings) -> Effects {
        if !s.ffb || jolt {
            return e;
        }
        // One periodic channel: everything is summed, the loudest sets the frequency.
        let mut loudest = e.shake_magnitude;
        for &(share, hz) in &self.vib {
            let mag = (share.clamp(0.0, 1.0) * 100.0).round() as u32 * 100;
            if mag == 0 {
                continue;
            }
            if mag > loudest || e.shake_period_us == 0 {
                loudest = mag;
                e.shake_period_us = (1e6 / hz).round() as u32;
            }
            e.shake_magnitude = e.shake_magnitude.saturating_add(mag).min(10_000);
        }
        e
    }
}

#[derive(Debug, Default)]
pub struct Feel {
    gear: Option<i32>,
    /// The gear kick being played: until when, and its share.
    shift: Option<(u64, f32)>,
    abs: bool,
    engine: bool,
}

fn pct(v: u32) -> f32 {
    v.min(100) as f32 / 100.0
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl Feel {
    pub fn tick(&mut self, i: &FeelIn, s: &Settings) -> FeelOut {
        let mut out = FeelOut::default();
        if !i.active || !s.ffb {
            *self = Feel::default();
            return out;
        }
        let gas = unit(i.gas);

        let gear = i.car.map(|c| c.gear);
        if let (Some(a), Some(b)) = (self.gear, gear) {
            if a != b && b != 0 && s.shift_feel > 0 && !i.stalled {
                self.shift = Some((i.now_ms + SHIFT_MS, (0.20 + 0.25 * gas) * pct(s.shift_feel)));
                out.started.push("gear-change kick");
            }
        }
        // Through neutral the last gear is kept: 2 -> N -> 3 kicks once, on 3.
        if gear != Some(0) {
            self.gear = gear;
        }
        self.shift = self.shift.filter(|&(until, _)| i.now_ms < until);
        if let Some((_, share)) = self.shift {
            out.vib.push((share, SHIFT_HZ));
        }

        let abs = s.abs_feel > 0 && unit(i.brake) >= ABS_BRAKE && i.kmh.is_some_and(|v| v.is_finite() && v.abs() >= ABS_KMH);
        if abs {
            if !self.abs {
                out.started.push("ABS pulse");
            }
            out.vib.push((ABS_SHARE * pct(s.abs_feel), ABS_HZ));
        }
        self.abs = abs;

        let revs = i.car.filter(|c| c.rpm.is_finite() && c.top_rpm.is_finite() && c.rpm > 0.0 && c.top_rpm > 0.0);
        let engine = revs.filter(|_| s.engine_feel > 0 && !i.stalled);
        if let Some(c) = engine {
            if !self.engine {
                out.started.push("engine vibration");
            }
            // In twentieths of the rev range: the period does not change on every tick.
            let r = ((c.rpm / c.top_rpm).clamp(0.0, 1.0) * 20.0).round() / 20.0;
            let share = (0.06 + 0.05 * r + 0.04 * gas) * pct(s.engine_feel);
            out.vib.push((share, ENGINE_HZ.0 + (ENGINE_HZ.1 - ENGINE_HZ.0) * r));
        }
        self.engine = engine.is_some();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Settings {
        Settings { ffb: true, abs_feel: 40, shift_feel: 40, engine_feel: 0, ..Settings::default() }
    }
    fn at(now_ms: u64) -> FeelIn {
        FeelIn { now_ms, active: true, ..FeelIn::default() }
    }
    fn gear(now_ms: u64, gear: i32) -> FeelIn {
        FeelIn { car: Some(CarState { gear, ..CarState::default() }), ..at(now_ms) }
    }

    #[test]
    fn abs_pulses_only_when_braking_hard_at_speed() {
        let run = |brake, kmh, s: &Settings| {
            Feel::default().tick(&FeelIn { brake, kmh: Some(kmh), ..at(0) }, s).vib
        };
        assert_eq!(run(1.0, 80.0, &s()).len(), 1);
        assert!(run(0.5, 80.0, &s()).is_empty());
        assert!(run(1.0, 10.0, &s()).is_empty());
        assert!(run(1.0, 80.0, &Settings { abs_feel: 0, ..s() }).is_empty());
        assert!(Feel::default().tick(&FeelIn { brake: 1.0, ..at(0) }, &s()).vib.is_empty(), "speed unknown");
    }

    #[test]
    fn a_gear_change_kicks_once_neutral_does_not() {
        let mut f = Feel::default();
        assert!(f.tick(&gear(0, 1), &s()).vib.is_empty(), "the gear the car was entered in");
        assert!(f.tick(&gear(100, 0), &s()).vib.is_empty());
        assert_eq!(f.tick(&gear(200, 2), &s()).started, ["gear-change kick"]);
        assert_eq!(f.tick(&gear(250, 2), &s()).vib.len(), 1);
        assert!(f.tick(&gear(200 + SHIFT_MS, 2), &s()).vib.is_empty());
        let off = Settings { shift_feel: 0, ..s() };
        assert!(f.tick(&gear(900, 3), &off).vib.is_empty());
    }

    #[test]
    fn the_engine_hums_faster_with_the_revs_and_not_when_stalled() {
        let on = Settings { engine_feel: 100, ..s() };
        let run = |rpm, stalled, s: &Settings| {
            let car = Some(CarState { rpm, top_rpm: 7000.0, gear: 1, ..CarState::default() });
            Feel::default().tick(&FeelIn { car, stalled, ..at(0) }, s).vib
        };
        assert!(run(6500.0, false, &on)[0].1 > run(1000.0, false, &on)[0].1);
        assert!(run(6500.0, true, &on).is_empty());
        assert!(run(6500.0, false, &s()).is_empty());
    }

    #[test]
    fn inactive_is_silent_and_forgets_the_gear() {
        let mut f = Feel::default();
        f.tick(&gear(0, 1), &s());
        f.tick(&FeelIn::default(), &s());
        assert_eq!(f.tick(&gear(500, 4), &s()), FeelOut::default());
    }

    #[test]
    fn applied_on_the_shake_channel_the_loudest_sets_the_pitch() {
        let base = Effects { shake_magnitude: 1000, shake_period_us: 60_000, spring_coeff: 3000, ..Effects::default() };
        let out = FeelOut { vib: vec![(0.05, 40.0), (0.20, 20.0)], ..FeelOut::default() };
        let e = out.apply(base, false, &s());
        assert_eq!(e, Effects { shake_magnitude: 3500, shake_period_us: 50_000, ..base });
        assert_eq!(out.apply(base, true, &s()), base, "a jolt is felt clean");
        assert_eq!(FeelOut::default().apply(base, false, &s()), base);
    }
}
