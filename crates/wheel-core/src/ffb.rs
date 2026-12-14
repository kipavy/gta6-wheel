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

    // Heavier wheel by vehicle mass (1.0 while the mass is not read: as before), on the whole speed curve.
    let weight = weight_factor(car.mass_kg, s);
    let raw_pct = s.spring as f32 + s.spring_speed as f32 * speed;
    let weighted = (raw_pct * weight).clamp(0.0, 100.0);
    // A heavier vehicle's spring stops at 80% (or the unweighted one, if higher), leaving room for the end stop and
    // the impacts.
    let spring_pct = if weight > 1.0 {
        weighted.min(raw_pct.clamp(0.0, 100.0).max(SPRING_WEIGHT_CAP_PCT))
    } else {
        weighted
    };
    // In steps of 1% (100 units): the speed changes every tick, the spring needs no finer steps.
    // End stop past the game's full lock (real wheel, lock known): stiffer the further past, capped.
    let past = if car.past_lock_deg > 0.0 { (car.past_lock_deg / END_STOP_DEG).min(1.0) } else { 0.0 };
    let end_stop = (past * END_STOP_COEFF as f32 / 100.0).round() as i32 * 100;
    let spring_coeff = (spring_pct.round() as i32 * 100).saturating_add(end_stop).clamp(0, 10_000);

    let damper = s.damper.min(100) as i32;
    let damper_base = if speed <= 0.5 { damper * 100 } else { damper * 50 };
    // In its old steps of 50 (x1 gives the old value exactly), within the device's range.
    let damper_coeff = ((damper_base as f32 * weight / 50.0).round() as i32 * 50).clamp(0, 10_000);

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

    // Directional impacts (`impacts = 1`): the jolt being played, if any.
    let constant = match car.jolt {
        Some((j, elapsed)) if s.impacts => jolt_force(&j, elapsed, s),
        _ => 0,
    };
    // While a jolt plays: the game's shake is silenced (the kick is felt clean), and the kick fits in what the
    // spring leaves of the device's 10000 (the spring is never weakened: the end stop stays).
    let room = (10_000 - spring_coeff).max(0);
    let constant = constant.clamp(-room, room);
    if constant != 0 {
        shake_magnitude = 0;
    }

    Effects {
        spring_coeff,
        spring_sat: 10_000,
        damper_coeff,
        shake_magnitude: shake_magnitude.min(10_000),
        shake_period_us,
        constant,
    }
}

/// The effects while riding as a passenger (`passenger_impacts = 1`): the wheel has its forces on foot (none) plus
/// the jolt being played, if any (`jolt_force`, the same strength settings). No spring, no damper, no end stop, no
/// weight, no rumble: the wheel does not follow the road.
pub fn compute_riding(jolt: Option<(crate::impact::Jolt, u64)>, s: &Settings) -> Effects {
    let constant = match jolt {
        Some((j, elapsed)) if s.ffb && s.impacts => jolt_force(&j, elapsed, s),
        _ => 0,
    };
    // The idle forces on foot (none), the jolt alone over them: the whole device range is free.
    Effects { constant, ..compute(None, (0, 0), s) }
}

/// The mass weight never takes the spring (before the end stop) over this share (%): the end stop and the impacts
/// stay felt on heavy vehicles. A spring set over it by the user (weight 1) stays as set.
pub const SPRING_WEIGHT_CAP_PCT: f32 = 80.0;

/// A jolt within this share of centre (|dir|), or a kerb, is a back-and-forth (first half right, second half left)
/// at [`THUD_SHARE`] of its force: a front or rear hit has no side to kick toward.
pub const THUD_DIR: f32 = 0.35;
pub const THUD_SHARE: f32 = 0.6;

/// The constant force (+ pushes the wheel right) for the jolt `j`, `elapsed_ms` after it started: `impact_strength`
/// × magnitude × 10000, toward `dir` (the way the car was shoved), the sign flipped for an inverted steering axis;
/// 0 once it is over.
pub fn jolt_force(j: &crate::impact::Jolt, elapsed_ms: u64, s: &Settings) -> i32 {
    let ms = u64::from(j.ms);
    if elapsed_ms >= ms || !j.magnitude.is_finite() || !j.dir.is_finite() || !s.impact_strength.is_finite() {
        return 0;
    }
    let force = s.impact_strength.clamp(-1.0, 1.0) * j.magnitude.clamp(0.0, 1.0);
    let push = if j.kerb || j.dir.abs() < THUD_DIR {
        // First half right, second half left (each half at least 25 ms: the 20 ms pacing keeps both).
        let side = if elapsed_ms < ms / 2 { 1.0 } else { -1.0 };
        force * THUD_SHARE * side
    } else {
        force * j.dir.clamp(-1.0, 1.0)
    };
    // An inverted steering axis turns the device's axis round.
    let push = if s.axis_steer.invert { -push } else { push };
    // In steps of 100, within the device's range.
    ((push * 100.0).round() as i32).saturating_mul(100).clamp(-10_000, 10_000)
}

/// A vehicle mass (kg) outside this range is not believed (the FFB weight stays 1.0, the steering ratio
/// `steer_ratio`).
pub const MASS_MIN_KG: f32 = 300.0;
pub const MASS_MAX_KG: f32 = 60_000.0;
/// The mass whose weight factor is 1.0, and the factor's floor.
pub const WEIGHT_REF_KG: f32 = 1400.0;
pub const WEIGHT_MIN: f32 = 0.6;

/// Whether `kg` is a believable vehicle mass (NaN is not).
pub fn mass_in_range(kg: f32) -> bool {
    (MASS_MIN_KG..=MASS_MAX_KG).contains(&kg)
}

/// The FFB weight for a vehicle of `mass_kg`: (mass / 1400)^0.5, at least [`WEIGHT_MIN`], at most `weight_max`;
/// 1.0 (as before) with no mass, an unbelievable one, or `weight_by_mass = 0`.
pub fn weight_factor(mass_kg: Option<f32>, s: &Settings) -> f32 {
    let Some(kg) = mass_kg.filter(|&kg| s.weight_by_mass && mass_in_range(kg)) else {
        return 1.0;
    };
    // max/min, not clamp: a weight_max under the floor (or NaN) must not panic; NaN ends at the floor.
    let hi = s.weight_max.max(WEIGHT_MIN);
    (kg / WEIGHT_REF_KG).sqrt().min(hi).max(WEIGHT_MIN)
}

/// End stop: past the game's full lock the spring gains up to [`END_STOP_COEFF`], reached [`END_STOP_DEG`] wheel
/// degrees past it.
pub const END_STOP_DEG: f32 = 30.0;
pub const END_STOP_COEFF: i32 = 6000;

/// The shortest time (ms) between two updates of one effect (about 50 Hz): a value that keeps changing (the spring
/// following the speed) must not send SetParameters at the gearbox's update rate.
pub const MIN_UPDATE_MS: u64 = 20;

/// The sine period (µs) sent before any rumble.
pub const DEFAULT_SHAKE_PERIOD_US: u32 = 60_000;

/// One effect's sending record: the value the device last accepted and when it was last sent.
#[derive(Clone, Copy, Debug)]
pub struct Paced<T> {
    applied: Option<T>,
    sent_ms: Option<u64>,
}

impl<T> Default for Paced<T> {
    fn default() -> Self {
        Paced { applied: None, sent_ms: None }
    }
}

impl<T: PartialEq + Copy> Paced<T> {
    /// Whether `v` is to be sent at `now_ms`: it differs from the value applied, and the last send is at least
    /// [`MIN_UPDATE_MS`] old.
    pub fn due(&self, v: T, now_ms: u64) -> bool {
        self.applied != Some(v) && self.sent_ms.is_none_or(|t| now_ms.saturating_sub(t) >= MIN_UPDATE_MS)
    }

    /// `v` was sent at `now_ms`; `ok`: the device accepted it (a refusal is sent again, at the same pace).
    pub fn record(&mut self, v: T, ok: bool, now_ms: u64) {
        self.applied = ok.then_some(v);
        self.sent_ms = Some(now_ms);
    }

    /// Everything to be sent again (effects restarted).
    pub fn reset(&mut self) {
        *self = Paced::default();
    }
}

/// The sine period to send: with a zero magnitude (or no period) the last one sent (`last`, at first
/// [`DEFAULT_SHAKE_PERIOD_US`]), so silence is never a period change nor a 1 µs period.
pub fn shake_period(magnitude: u32, period_us: u32, last: &mut u32) -> u32 {
    if magnitude == 0 || period_us == 0 {
        if *last == 0 {
            *last = DEFAULT_SHAKE_PERIOD_US;
        }
        return *last;
    }
    *last = period_us;
    period_us
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spring_moves_in_steps_of_100() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        // 34.92% -> 3492 -> 3500; 34.8% -> 3500; 34.4% -> 3400.
        assert_eq!(compute(Some(&car(0.123)), (0, 0), &s).spring_coeff, 3500);
        assert_eq!(compute(Some(&car(0.12)), (0, 0), &s).spring_coeff, 3500);
        assert_eq!(compute(Some(&car(0.11)), (0, 0), &s).spring_coeff, 3400);
        // A slowly changing speed: a handful of distinct values, not one per tick.
        let mut values: Vec<i32> = (0..=1000).map(|i| compute(Some(&car(i as f32 / 1000.0)), (0, 0), &s).spring_coeff).collect();
        values.dedup();
        assert_eq!(values.len(), 41, "30% to 70%, steps of 1%");
        assert!(values.iter().all(|v| v % 100 == 0));
    }

    #[test]
    fn an_effect_is_sent_when_changed_at_most_every_20_ms() {
        let mut p: Paced<i32> = Paced::default();
        assert!(p.due(3000, 0), "never sent");
        p.record(3000, true, 0);
        assert!(!p.due(3000, 100), "unchanged: not again");
        assert!(!p.due(3100, 10), "changed 10 ms later: waits");
        assert!(!p.due(3100, 19));
        assert!(p.due(3100, 20));
        // Refused: sent again, but at the same pace.
        p.record(3100, false, 20);
        assert!(!p.due(3100, 30));
        assert!(p.due(3100, 40));
        p.record(3100, true, 40);
        assert!(!p.due(3100, 1000));
        p.reset();
        assert!(p.due(3100, 1000), "restarted: everything again");
    }

    #[test]
    fn a_refused_effect_does_not_resend_the_others() {
        let (mut spring, mut damper) = (Paced::<i32>::default(), Paced::<i32>::default());
        spring.record(3000, false, 0);
        damper.record(1500, true, 0);
        for t in [20, 40, 60] {
            assert!(spring.due(3000, t), "{t}: the refused one is retried");
            spring.record(3000, false, t);
            assert!(!damper.due(1500, t), "{t}: the accepted one is not resent");
        }
    }

    #[test]
    fn silence_keeps_the_last_shake_period() {
        let mut last = DEFAULT_SHAKE_PERIOD_US;
        assert_eq!(shake_period(0, 0, &mut last), 60_000, "never a 0 (sent as 1 µs) period");
        assert_eq!(shake_period(5000, 25_000, &mut last), 25_000);
        assert_eq!(last, 25_000);
        assert_eq!(shake_period(0, 0, &mut last), 25_000, "silence: unchanged, no SetParameters for the period");
        assert_eq!(shake_period(0, 60_000, &mut last), 25_000);
        assert_eq!(shake_period(3000, 60_000, &mut last), 60_000);
        assert_eq!(shake_period(3000, 0, &mut last), 60_000);
    }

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
    fn the_spring_stiffens_past_the_lock() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        let past = |deg: f32| CarState { past_lock_deg: deg, ..car(0.0) };
        assert_eq!(compute(Some(&past(0.0)), (0, 0), &s).spring_coeff, 3000, "inside the lock: unchanged");
        // Proportional to how far past, up to END_STOP_DEG.
        let half = compute(Some(&past(END_STOP_DEG / 2.0)), (0, 0), &s).spring_coeff;
        assert_eq!(half, 3000 + END_STOP_COEFF / 2);
        assert_eq!(compute(Some(&past(END_STOP_DEG)), (0, 0), &s).spring_coeff, (3000 + END_STOP_COEFF).min(10_000));
        assert_eq!(
            compute(Some(&past(END_STOP_DEG * 5.0)), (0, 0), &s).spring_coeff,
            compute(Some(&past(END_STOP_DEG)), (0, 0), &s).spring_coeff,
            "capped"
        );
        assert_eq!(compute(Some(&past(f32::NAN)), (0, 0), &s).spring_coeff, 3000);
        assert_eq!(compute(Some(&past(-5.0)), (0, 0), &s).spring_coeff, 3000);
        s.spring = 100;
        assert_eq!(compute(Some(&past(END_STOP_DEG)), (0, 0), &s).spring_coeff, 10_000, "never over the device maximum");
        // In steps of 100, like the rest of the spring.
        s.spring = 30;
        assert_eq!(compute(Some(&past(1.234)), (0, 0), &s).spring_coeff % 100, 0);
    }

    #[test]
    fn the_weight_follows_the_square_root_of_the_mass() {
        let s = d();
        let w = |kg: f32| weight_factor(Some(kg), &s);
        assert!((w(1580.0) - 1.0623).abs() < 1e-3, "city car: {}", w(1580.0));
        assert!((w(2205.0) - 1.2550).abs() < 1e-3, "sports sedan: {}", w(2205.0));
        assert_eq!(w(1400.0), 1.0);
        assert_eq!(w(10_000.0), 2.0, "bus: capped at weight_max");
        assert_eq!(w(60_000.0), 2.0);
        assert_eq!(w(400.0), WEIGHT_MIN, "light: floored");
        assert_eq!(w(300.0), WEIGHT_MIN);
        let mut big = d();
        big.weight_max = 3.0;
        assert!((weight_factor(Some(10_000.0), &big) - 2.6726).abs() < 1e-3);
    }

    #[test]
    fn no_believable_mass_weighs_1() {
        let s = d();
        for kg in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1500.0, 299.0, 60_001.0, 1e30] {
            assert_eq!(weight_factor(Some(kg), &s), 1.0, "{kg}");
        }
        assert_eq!(weight_factor(None, &s), 1.0, "not read");
        let mut off = d();
        off.weight_by_mass = false;
        assert_eq!(weight_factor(Some(10_000.0), &off), 1.0, "weight_by_mass = 0");
        // A weight_max under the floor (not reachable from the ini) never panics.
        let mut odd = d();
        odd.weight_max = 0.1;
        assert!(weight_factor(Some(10_000.0), &odd).is_finite());
        odd.weight_max = f32::NAN;
        assert!(weight_factor(Some(10_000.0), &odd).is_finite());
        assert!(mass_in_range(1580.0) && mass_in_range(10_000.0));
        assert!(!mass_in_range(f32::NAN) && !mass_in_range(0.0) && !mass_in_range(100_000.0));
    }

    #[test]
    fn mass_scales_spring_and_damper_within_the_caps() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        s.damper = 15;
        fn at(s: &Settings, speed: f32, kg: Option<f32>) -> Effects {
            compute(Some(&CarState { mass_kg: kg, ..car(speed) }), (0, 0), s)
        }
        // Mass unknown: exactly as before.
        assert_eq!(at(&s, 0.0, None), compute(Some(&car(0.0)), (0, 0), &s));
        assert_eq!(at(&s, 0.8, None), compute(Some(&car(0.8)), (0, 0), &s));
        assert_eq!(at(&s, 0.0, Some(1400.0)), compute(Some(&car(0.0)), (0, 0), &s), "reference mass: x1");
        // City car 1580 kg (x1.062): parked 30% -> 31.9% -> 3200; damper 1500 -> 1593 -> 1600.
        let e = at(&s, 0.0, Some(1580.0));
        assert_eq!((e.spring_coeff, e.damper_coeff), (3200, 1600));
        // Bus (x2): parked 6000 / 3000; at speed 70% -> 100% capped; damper at speed 750 -> 1500.
        let e = at(&s, 0.0, Some(10_000.0));
        assert_eq!((e.spring_coeff, e.damper_coeff), (6000, 3000));
        let e = at(&s, 1.0, Some(10_000.0));
        assert_eq!((e.spring_coeff, e.damper_coeff), (8000, 1500), "the weighted spring stops at 80%");
        // Light (x0.6): parked 1800 / 900.
        let e = at(&s, 0.0, Some(400.0));
        assert_eq!((e.spring_coeff, e.damper_coeff), (1800, 900));
        // Spring in steps of 100, damper in its old steps of 50 (750 at speed), inside the device's 0..10000.
        s.spring = 100;
        s.damper = 100;
        s.weight_max = 4.0;
        for kg in [300.0, 1580.0, 2205.0, 10_000.0, 60_000.0] {
            for i in 0..=20 {
                let e = at(&s, i as f32 / 20.0, Some(kg));
                assert!(e.spring_coeff % 100 == 0 && (0..=10_000).contains(&e.spring_coeff), "{kg} {i}: {e:?}");
                assert!(e.damper_coeff % 50 == 0 && (0..=10_000).contains(&e.damper_coeff), "{kg} {i}: {e:?}");
            }
        }
        // The end stop still adds on top, capped.
        let past = CarState { past_lock_deg: END_STOP_DEG, mass_kg: Some(10_000.0), ..car(0.0) };
        assert_eq!(compute(Some(&past), (0, 0), &s).spring_coeff, 10_000);
        // weight_by_mass = 0: as before.
        s.weight_by_mass = false;
        assert_eq!(at(&s, 0.3, Some(10_000.0)), compute(Some(&car(0.3)), (0, 0), &s));
    }

    #[test]
    fn the_weighted_spring_leaves_room_for_the_end_stop_and_impacts() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        let bus = |speed: f32, past: f32| CarState { mass_kg: Some(10_000.0), past_lock_deg: past, ..car(speed) };
        // x2 at speed: 70% -> 140% -> stops at 80%.
        assert_eq!(compute(Some(&bus(1.0, 0.0)), (0, 0), &s).spring_coeff, 8000);
        assert_eq!(compute(Some(&bus(0.6, 0.0)), (0, 0), &s).spring_coeff, 8000, "54% x2");
        assert_eq!(compute(Some(&bus(0.0, 0.0)), (0, 0), &s).spring_coeff, 6000, "under the cap: as before");
        // The end stop still adds on top.
        assert_eq!(compute(Some(&bus(1.0, END_STOP_DEG / 2.0)), (0, 0), &s).spring_coeff, 10_000);
        assert_eq!(compute(Some(&bus(1.0, END_STOP_DEG / 6.0)), (0, 0), &s).spring_coeff, 9000);
        // A spring the user sets over 80% with no weight (or weight 1) stays as set.
        s.spring = 90;
        assert_eq!(compute(Some(&car(0.5)), (0, 0), &s).spring_coeff, 10_000);
        assert_eq!(compute(Some(&CarState { mass_kg: Some(1400.0), ..car(0.0) }), (0, 0), &s).spring_coeff, 9000);
        // Heavier never makes it weaker than with no weight.
        assert_eq!(compute(Some(&bus(0.0, 0.0)), (0, 0), &s).spring_coeff, 9000);
        // A light vehicle (x0.6): unchanged.
        s.spring = 30;
        assert_eq!(compute(Some(&CarState { mass_kg: Some(400.0), ..car(0.0) }), (0, 0), &s).spring_coeff, 1800);
    }

    use crate::impact::Jolt;

    fn jolt(dir: f32, magnitude: f32, ms: u32, kerb: bool) -> Jolt {
        Jolt { dir, magnitude, ms, kerb, ..Jolt::default() }
    }

    #[test]
    fn a_side_jolt_pushes_toward_the_shove_for_its_length() {
        let s = d();
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 0, &s), 7000, "0.7 x 1 x 10000, right");
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 99, &s), 7000);
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 100, &s), 0, "over");
        assert_eq!(jolt_force(&jolt(-0.8, 0.5, 90, false), 10, &s), -2800, "left, oblique, half");
        let mut inv = d();
        inv.axis_steer.invert = true;
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 0, &inv), -7000, "inverted steering axis");
        let mut neg = d();
        neg.impact_strength = -1.0;
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 0, &neg), -10_000, "negative strength: the other way");
        neg.impact_strength = 0.0;
        assert_eq!(jolt_force(&jolt(1.0, 1.0, 100, false), 0, &neg), 0);
        // Never over the device's range, never NaN.
        let mut big = d();
        big.impact_strength = 1.0;
        assert_eq!(jolt_force(&jolt(3.0, 5.0, 100, false), 0, &big), 10_000);
        assert_eq!(jolt_force(&jolt(f32::NAN, f32::NAN, 100, false), 0, &big), 0);
        assert_eq!(jolt_force(&jolt(1.0, f32::INFINITY, 100, false), 0, &big), 0);
    }

    #[test]
    fn a_front_or_rear_jolt_and_a_kerb_are_a_back_and_forth() {
        let s = d();
        // 0.7 x 0.5 x 0.6 = 2100: right for the first half, left for the second.
        let j = jolt(0.1, 0.5, 80, false);
        assert_eq!(jolt_force(&j, 0, &s), 2100);
        assert_eq!(jolt_force(&j, 39, &s), 2100);
        assert_eq!(jolt_force(&j, 40, &s), -2100);
        assert_eq!(jolt_force(&j, 79, &s), -2100);
        assert_eq!(jolt_force(&j, 80, &s), 0);
        let k = jolt(0.0, 0.3, 50, true);
        assert_eq!(jolt_force(&k, 0, &s), 1300, "0.7 x 0.3 x 0.6 = 1260, in steps of 100");
        assert_eq!(jolt_force(&k, 30, &s), -1300);
        assert_eq!(jolt_force(&k, 50, &s), 0);
        // A kerb is a back-and-forth even with a side.
        assert_eq!(jolt_force(&jolt(1.0, 0.3, 50, true), 0, &s), 1300);
    }

    #[test]
    fn impacts_play_only_when_on_and_change_nothing_else() {
        let mut s = d();
        s.ffb = true;
        let hit = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 10)), ..car(0.0) };
        let plain = compute(Some(&car(0.0)), (1000, 0), &s);
        let e = compute(Some(&hit), (1000, 0), &s);
        assert_eq!(e.constant, 7000);
        assert_eq!(Effects { constant: 0, shake_magnitude: plain.shake_magnitude, ..e }, plain, "the spring and damper untouched");
        assert_eq!(plain.constant, 0, "no jolt: no force");
        s.impacts = false;
        assert_eq!(compute(Some(&hit), (1000, 0), &s), plain, "impacts = 0: exactly as before");
        s.impacts = true;
        s.ffb = false;
        assert_eq!(compute(Some(&hit), (0, 0), &s), Effects::default());
        s.ffb = true;
        let over = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 100)), ..car(0.0) };
        assert_eq!(compute(Some(&over), (1000, 0), &s), plain);
    }

    #[test]
    fn a_jolt_silences_the_shake_and_fits_with_the_spring() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        s.rumble = 100;
        let with = |speed: f32, past: f32, j: Jolt| CarState { jolt: Some((j, 0)), past_lock_deg: past, ..car(speed) };
        // Parked: spring 3000, the jolt's 7000 fits; the game's rumble is silenced while it plays.
        let e = compute(Some(&with(0.0, 0.0, jolt(1.0, 1.0, 100, false))), (65535, 65535), &s);
        assert_eq!((e.spring_coeff, e.constant, e.shake_magnitude), (3000, 7000, 0));
        // At speed: spring 7000, the jolt is cut to 3000 (the sum stays within the device's 10000), either way.
        let e = compute(Some(&with(1.0, 0.0, jolt(-1.0, 1.0, 100, false))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (7000, -3000));
        // At the end stop (spring 10000): no room, no jolt force.
        let e = compute(Some(&with(1.0, END_STOP_DEG, jolt(1.0, 1.0, 100, false))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (10_000, 0));
        // A back-and-forth is cut the same way.
        let e = compute(Some(&with(1.0, 0.0, jolt(0.0, 1.0, 100, false))), (0, 0), &s);
        assert_eq!(e.constant, 3000);
        // Over: the shake is back.
        let over = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 100)), ..car(0.0) };
        assert_eq!(compute(Some(&over), (65535, 0), &s).shake_magnitude, 10_000);
    }

    #[test]
    fn a_jolt_paced_at_20_ms_starts_flips_and_ends() {
        // The device loop runs every 4 ms; each change is sent at most every 20 ms and the force always ends at 0.
        let s = d();
        for j in [jolt(1.0, 1.0, 120, false), jolt(0.0, 0.4, 70, false), jolt(0.0, 0.2, KERB_MS_FOR_TEST, true)] {
            let mut p: Paced<i32> = Paced::default();
            p.record(0, true, 0);
            let mut sends = Vec::new();
            for t in (100..400).step_by(4) {
                let elapsed = t - 100;
                let v = if elapsed < 200 { jolt_force(&j, elapsed, &s) } else { 0 };
                if p.due(v, t) {
                    p.record(v, true, t);
                    sends.push((t, v));
                }
            }
            assert!(sends.windows(2).all(|w| w[1].0 - w[0].0 >= MIN_UPDATE_MS), "{j:?}: {sends:?}");
            assert_eq!(sends.first().map(|x| x.0), Some(100), "starts at once: {sends:?}");
            assert_eq!(sends.last().map(|x| x.1), Some(0), "ends at 0: {sends:?}");
            assert!(sends.iter().any(|x| x.1 != 0));
            if j.kerb || j.dir.abs() < THUD_DIR {
                assert!(sends.iter().any(|x| x.1 > 0) && sends.iter().any(|x| x.1 < 0), "back and forth: {sends:?}");
            }
        }
    }

    const KERB_MS_FOR_TEST: u32 = crate::impact::KERB_MS;

    #[test]
    fn riding_plays_the_jolt_alone_over_the_idle_forces() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        s.damper = 15;
        s.rumble = 100;
        // No jolt: exactly the forces on foot (none).
        assert_eq!(compute_riding(None, &s), compute(None, (65535, 65535), &s));
        assert_eq!(compute_riding(None, &s), Effects::default());
        // A side kick: the same force as for the driver, nothing else (no spring, damper, end stop or shake).
        let side = jolt(1.0, 1.0, 100, false);
        let e = compute_riding(Some((side, 10)), &s);
        assert_eq!(e, Effects { constant: jolt_force(&side, 10, &s), ..Effects::default() });
        assert_eq!(e.constant, 7000);
        // The whole device range is free (no spring): never cut, whatever the strength.
        let mut full = s.clone();
        full.impact_strength = 1.0;
        assert_eq!(compute_riding(Some((side, 0)), &full).constant, 10_000);
        // A back-and-forth flips as for the driver.
        let thud = jolt(0.0, 0.5, 80, false);
        assert_eq!(compute_riding(Some((thud, 0)), &s).constant, 2100);
        assert_eq!(compute_riding(Some((thud, 40)), &s).constant, -2100);
        // Over, impacts = 0 or ffb = 0: nothing.
        assert_eq!(compute_riding(Some((side, 100)), &s), Effects::default());
        let mut off = s.clone();
        off.impacts = false;
        assert_eq!(compute_riding(Some((side, 10)), &off), Effects::default());
        off.impacts = true;
        off.ffb = false;
        assert_eq!(compute_riding(Some((side, 10)), &off), Effects::default());
        // An inverted steering axis turns it round, as for the driver.
        let mut inv = s.clone();
        inv.axis_steer.invert = true;
        assert_eq!(compute_riding(Some((side, 10)), &inv).constant, -7000);
    }

    #[test]
    fn ffb_off_setting() {
        let mut s = d();
        s.ffb = false;
        assert_eq!(compute(Some(&car(0.5)), (65535, 65535), &s), Effects::default());
    }
}
