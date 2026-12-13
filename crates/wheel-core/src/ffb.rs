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
    // In steps of 1% (100 units): the speed changes every tick, the spring needs no finer steps.
    // End stop past the game's full lock (real wheel, lock known): stiffer the further past, capped.
    let past = if car.past_lock_deg > 0.0 { (car.past_lock_deg / END_STOP_DEG).min(1.0) } else { 0.0 };
    let end_stop = (past * END_STOP_COEFF as f32 / 100.0).round() as i32 * 100;
    let spring_coeff = (spring_pct.round() as i32 * 100).saturating_add(end_stop).clamp(0, 10_000);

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
    fn ffb_off_setting() {
        let mut s = d();
        s.ffb = false;
        assert_eq!(compute(Some(&car(0.5)), (65535, 65535), &s), Effects::default());
    }
}
