//! Force feedback in a boat, from its entity matrix alone (docs/research/research-boats.md): waves in the helm, a
//! slam when the hull lands, a light helm in the air, a rumble when the hull scrapes the bottom. Pure.

use std::collections::VecDeque;

use crate::settings::Settings;
use crate::types::Effects;

/// Full speed for the helm's spring (km/h).
pub const FULL_KMH: f32 = 80.0;
/// The roll's slow part (trim, a long turn's lean) is removed over this time constant (s); the rest is the waves.
const ROLL_TAU_S: f32 = 0.6;
const WAVE_GAIN: f32 = 0.6;
const WAVE_MAX: f32 = 0.12;
/// On the bottom: over [`WINDOW_S`] the bow and the height hold still (measured: 0.000-0.015 and under 6 cm against
/// 0.007-0.2 afloat).
const WINDOW_S: f32 = 0.5;
const GROUND_PITCH: f32 = 0.006;
const GROUND_Z_M: f32 = 0.04;
/// ...and keep holding still this long (s): calm water is as flat for a moment at the top of a ripple.
const GROUND_HOLD_S: f32 = 0.7;
const SCRAPE_FROM_KMH: f32 = 2.0;
const SCRAPE_SHARE: (f32, f32) = (0.06, 0.16);
const SCRAPE_HZ: f32 = 28.0;
/// Falling faster than this (m/s, smoothed) is a jump: the helm goes light, and the landing slams.
const FALL_MS: f32 = 3.0;
const AIR_SPRING: f32 = 0.25;
const SLAM_S: f32 = 0.18;
const SLAM_MAX: f32 = 0.35;
const SLAM_HZ: f32 = 12.0;
/// A height step this large between two ticks is a teleport, not motion (m).
const JUMP_M: f32 = 5.0;

/// What the boat adds this tick (shares of the full force).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoatOut {
    pub speed_fraction: f32,
    /// The spring is scaled by this (1 in the water, less in the air).
    pub spring: f32,
    /// Constant force, + right: the waves.
    pub torque: f32,
    /// A vibration (share, Hz): the slam, else the scrape.
    pub vib: Option<(f32, f32)>,
    pub aground: bool,
    pub airborne: bool,
}

#[derive(Debug, Default)]
pub struct BoatFeel {
    t: f32,
    /// (time, height, pitch) over the last window.
    hist: VecDeque<(f32, f32, f32)>,
    roll_slow: Option<f32>,
    vz: f32,
    fall_peak: f32,
    slam: Option<(f32, f32)>,
    /// How long the hull has held still (s).
    still_s: f32,
}

fn range(v: impl Iterator<Item = f32>) -> f32 {
    let (lo, hi) = v.fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
    hi - lo
}

impl BoatFeel {
    pub fn reset(&mut self) {
        *self = BoatFeel::default();
    }

    /// One tick: the boat's right, forward, up and position (None: not read), its speed, the time since the last tick.
    pub fn tick(&mut self, frame: Option<[[f32; 3]; 4]>, kmh: f32, dt_s: f32) -> Option<BoatOut> {
        let Some([right, fwd, _, pos]) = frame else {
            self.reset();
            return None;
        };
        let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 0.1) } else { 0.0 };
        let (z, pitch, roll) = (pos[2], fwd[2], right[2]);
        if self.hist.back().is_some_and(|&(_, last, _)| (z - last).abs() > JUMP_M) {
            self.reset();
        }
        self.t += dt;
        self.hist.push_back((self.t, z, pitch));
        while self.hist.front().is_some_and(|&(t, _, _)| self.t - t > WINDOW_S) {
            self.hist.pop_front();
        }
        let kmh = if kmh.is_finite() { kmh.abs() } else { 0.0 };
        let slow = self.roll_slow.get_or_insert(roll);
        *slow += (roll - *slow) * (dt / ROLL_TAU_S).min(1.0);
        let waves = roll - *slow;

        // Vertical speed over the last ~100 ms (the matrix changes once a game frame), smoothed.
        if let Some(&(t0, z0, _)) = self.hist.iter().rev().find(|&&(t, _, _)| self.t - t >= 0.1) {
            let raw = (z - z0) / (self.t - t0);
            self.vz += (raw - self.vz) * (dt / 0.05).min(1.0);
        }
        let airborne = self.vz < -FALL_MS;
        if airborne {
            self.fall_peak = self.fall_peak.max(-self.vz);
        } else if self.fall_peak > 0.0 && self.vz > -1.0 {
            let share = (SLAM_MAX * (self.fall_peak - FALL_MS + 1.0) / 5.0).min(SLAM_MAX);
            self.slam = Some((share, self.t + SLAM_S));
            self.fall_peak = 0.0;
        }
        if self.slam.is_some_and(|(_, until)| self.t >= until) {
            self.slam = None;
        }

        let full = self.hist.front().is_some_and(|&(t, _, _)| self.t - t >= WINDOW_S * 0.8);
        let still = full
            && range(self.hist.iter().map(|h| h.2)) < GROUND_PITCH + kmh.min(FULL_KMH) * 0.0001
            && range(self.hist.iter().map(|h| h.1)) < GROUND_Z_M + kmh * 0.0008;
        self.still_s = if still { self.still_s + dt } else { 0.0 };
        let aground = self.still_s >= GROUND_HOLD_S;
        let scrape = (aground && kmh > SCRAPE_FROM_KMH)
            .then(|| (SCRAPE_SHARE.0 + (SCRAPE_SHARE.1 - SCRAPE_SHARE.0) * (kmh / 40.0).min(1.0), SCRAPE_HZ));
        let vib = self.slam.map(|(share, _)| (share, SLAM_HZ)).or(scrape);
        let torque = if aground { 0.0 } else { (waves * WAVE_GAIN).clamp(-WAVE_MAX, WAVE_MAX) };
        Some(BoatOut {
            speed_fraction: (kmh / FULL_KMH).min(1.0),
            spring: if airborne { AIR_SPRING } else { 1.0 },
            torque,
            vib,
            aground,
            airborne,
        })
    }
}

/// `base` (the spring, damper, rumble and jolt as in a car) with the boat's effects on top, scaled by `boat_feel`.
pub fn apply(base: Effects, b: &BoatOut, s: &Settings) -> Effects {
    if !s.ffb || s.boat_feel == 0 {
        return base;
    }
    let k = s.boat_feel.min(100) as f32 / 60.0;
    let mut e = base;
    e.spring_coeff = ((e.spring_coeff as f32 * b.spring / 100.0).round() as i32) * 100;
    let room = (10_000 - e.spring_coeff).max(0);
    e.constant = e.constant.saturating_add(crate::ffb::device_force(b.torque * k, s)).clamp(-room, room);
    if let Some((share, hz)) = b.vib {
        let mag = ((share * k).clamp(0.0, 1.0) * 10_000.0).round() as u32;
        if mag > e.shake_magnitude {
            e.shake_period_us = (1e6 / hz).round() as u32;
        }
        e.shake_magnitude = e.shake_magnitude.saturating_add(mag).min(10_000);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(z: f32, pitch: f32, roll: f32) -> Option<[[f32; 3]; 4]> {
        Some([[1.0, 0.0, roll], [0.0, 1.0, pitch], [0.0, 0.0, 1.0], [0.0, 0.0, z]])
    }

    fn run(secs: f32, kmh: f32, f: impl Fn(f32) -> (f32, f32, f32)) -> Vec<BoatOut> {
        let mut b = BoatFeel::default();
        (0..(secs / 0.01) as usize)
            .map(|i| {
                let (z, p, r) = f(i as f32 * 0.01);
                b.tick(frame(z, p, r), kmh, 0.01).unwrap()
            })
            .collect()
    }

    #[test]
    fn on_sand_the_hull_is_aground_and_scrapes_only_when_moving() {
        let moving = *run(2.0, 20.0, |_| (0.5, -0.016, 0.1)).last().unwrap();
        assert!(moving.aground);
        assert_eq!(moving.vib.unwrap().1, SCRAPE_HZ);
        let stopped = *run(2.0, 0.0, |_| (0.5, -0.016, 0.1)).last().unwrap();
        assert!(stopped.aground && stopped.vib.is_none() && stopped.torque == 0.0);
    }

    #[test]
    fn afloat_is_never_aground_even_in_calm_water() {
        let out = run(6.0, 0.0, |t| (0.25 + 0.015 * (t * 3.0).sin(), -0.02 + 0.012 * (t * 4.0).sin(), 0.02));
        assert!(out.iter().all(|o| !o.aground && o.vib.is_none()));
    }

    #[test]
    fn waves_push_the_helm_both_ways_within_the_cap() {
        let out = run(8.0, 40.0, |t| (0.4 * t.sin(), 0.08 * (t * 2.0).sin(), 0.25 * (t * 4.0).sin()));
        assert!(out.iter().any(|o| o.torque > 0.03) && out.iter().any(|o| o.torque < -0.03));
        assert!(out.iter().all(|o| o.torque.abs() <= WAVE_MAX));
    }

    #[test]
    fn a_jump_lightens_the_helm_then_slams() {
        let out = run(3.0, 60.0, |t| {
            let z = if t < 1.0 { 6.0 } else if t < 1.8 { 6.0 - 7.0 * (t - 1.0) } else { 0.4 };
            (z, 0.1 * (t * 9.0).sin(), 0.0)
        });
        assert!(out[150].airborne && out[150].spring == AIR_SPRING);
        assert!(out[180..230].iter().any(|o| matches!(o.vib, Some((s, hz)) if hz == SLAM_HZ && s > 0.2)));
        assert!(out[299].vib.is_none() && out[299].spring == 1.0);
    }

    #[test]
    fn a_teleport_is_not_a_fall() {
        let out = run(2.0, 0.0, |t| (if t < 1.0 { 40.0 } else { 0.3 }, 0.05 * (t * 5.0).sin(), 0.0));
        assert!(out.iter().all(|o| !o.airborne));
    }

    #[test]
    fn no_frame_no_effects_and_boat_feel_0_changes_nothing() {
        assert!(BoatFeel::default().tick(None, 10.0, 0.01).is_none());
        let b = BoatOut { spring: 0.25, torque: 0.1, vib: Some((0.2, 12.0)), ..BoatOut::default() };
        let base = Effects { spring_coeff: 4000, ..Effects::default() };
        let off = Settings { ffb: true, boat_feel: 0, ..Settings::default() };
        assert_eq!(apply(base, &b, &off), base);
        let on = apply(base, &b, &Settings { ffb: true, boat_feel: 60, ..Settings::default() });
        assert_eq!(on.spring_coeff, 1000);
        assert_eq!(on.shake_magnitude, 2000);
        assert_ne!(on.constant, 0);
    }
}
