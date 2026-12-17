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

    // The tyres (phase 2): the aligning torque, the surface, flats and wheelspin; None: nothing (as before).
    // The steady forces as a ramp eased them (`steady`), else as the state gives them.
    // The road feel (`road_feel` > 0, only with the tyres): its grain takes the tyre texture's place (one texture,
    // never two) and its bump torque joins the steady forces; None or `road_feel = 0`: exactly as before.
    let road = car.road.filter(|_| s.road_feel > 0.0 && car.tyres.is_some());
    let tyre = car.tyres.map(|t| {
        let mut out = crate::tyre::effects(&t.state, t.game_ms, s);
        if let Some(st) = t.steady {
            (out.blend, out.sat, out.pull) = (st.blend, st.sat, st.pull);
        }
        if let Some(r) = road {
            out.texture = r.texture;
        }
        (out, t.time_factor)
    });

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
    // With speed the aligning torque takes over the centring: the spring keeps SPRING_KEEP of itself at full blend.
    let spring_pct = match tyre {
        Some((t, _)) if t.blend > 0.0 => spring_pct * (1.0 - (1.0 - crate::tyre::SPRING_KEEP) * t.blend.min(1.0)),
        _ => spring_pct,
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

    let (mut road_magnitude, mut road_period_us) = (0, 0);
    // The tyres' periodic effects (but the road texture on a device with a channel for it) ride the shake channel with the game's rumble: summed, at the loudest one's period.
    // Their frequencies run in game time (slowed in slow motion, as the jolts are).
    if let Some((t, factor)) = tyre {
        let factor = if factor.is_finite() { factor.clamp(TIME_FACTOR_MIN, 1.0) } else { 1.0 };
        let mut loudest = (shake_magnitude, shake_period_us);
        let mut add = |mag: u32, period_us: u32| {
            if mag > 0 && period_us > 0 {
                shake_magnitude = shake_magnitude.saturating_add(mag);
                if mag > loudest.0 {
                    loudest = (mag, period_us);
                }
            }
        };
        let periodic = |share: f32, hz: f32| -> (u32, u32) {
            let mag = (share.clamp(0.0, 1.0) * 10_000.0).round() as u32;
            // In 1 Hz steps (at least 1 Hz): the period does not change on every tick.
            let hz = (hz * factor).round().max(1.0);
            (mag, if hz.is_finite() && hz > 0.0 { (1e6 / hz).round().min(u32::MAX as f32) as u32 } else { 0 })
        };
        let own = road.is_some() && car.road_channel;
        if let Some((share, hz)) = t.texture.filter(|_| own) {
            let (m, p) = periodic(share, hz);
            if m > 0 && p > 0 {
                (road_magnitude, road_period_us) = (m.min(10_000), p);
            }
        }
        for (share, hz) in [t.texture.filter(|_| !own), t.flat_vib].into_iter().flatten() {
            let (m, p) = periodic(share, hz);
            add(m, p);
        }
        if t.spin {
            // Scaled by `rumble` and by `damage_feel` (0 silences it).
            let mag = (crate::tyre::SPIN_SHARE * s.rumble.min(100) as f32 * s.damage_feel.min(100) as f32).round() as u32;
            let period = (crate::tyre::SPIN_PERIOD_US as f32 / factor).round() as u32;
            add(mag, period);
        }
        shake_period_us = loudest.1;
    }

    // Directional impacts (`impacts = 1`): the jolt being played, if any.
    let jolt = match car.jolt {
        Some((j, elapsed)) if s.impacts => jolt_force(&j, elapsed, s),
        _ => 0,
    };
    // The tyres' steady forces (aligning torque, flat pull) in the device's direction, as the jolts.
    let tyre_force = tyre.map_or(0, |(t, _)| match road {
        Some(r) => device_force(t.sat + t.pull + r.torque, s),
        None => device_force(t.sat + t.pull, s),
    });
    // Everything fits in what the spring leaves of the device's 10000 (the spring is never weakened: the end stop
    // stays). While a jolt plays the shakes are silenced (the kick is felt clean).
    let room = (10_000 - spring_coeff).max(0);
    if jolt.clamp(-room, room) != 0 {
        (shake_magnitude, road_magnitude) = (0, 0);
    }
    let sum = jolt.saturating_add(tyre_force);
    let constant = if s.soft_clip { soft_clip(sum, room) } else { sum.clamp(-room, room) };

    Effects {
        spring_coeff,
        spring_sat: 10_000,
        damper_coeff,
        shake_magnitude: shake_magnitude.min(10_000),
        shake_period_us,
        road_magnitude,
        road_period_us,
        constant,
    }
}

/// `force` within ±`room`: unchanged up to 80% of the room, what is over it compressed (tanh) into the last 20%.
pub fn soft_clip(force: i32, room: i32) -> i32 {
    if room <= 0 {
        return 0;
    }
    let x = force.unsigned_abs() as f32 / room as f32;
    if x <= 0.8 {
        return force;
    }
    let y = 0.8 + 0.2 * ((x - 0.8) / 0.2).tanh();
    ((y * room as f32).round() as i32).min(room) * force.signum()
}

/// `min_force` and `ffb_invert`, on the effects about to be sent (after everything else). `servo`: the constant force
/// is the auto-drive's position servo, which gets no minimum (it would hunt around its target). Both settings off:
/// unchanged.
pub fn device_options(e: Effects, servo: bool, s: &Settings) -> Effects {
    invert(min_force(e, servo, s), s)
}

/// `ffb_invert`: the very last step, after the safety pass (which reasons about the intended direction).
pub fn invert(mut e: Effects, s: &Settings) -> Effects {
    if s.ffb_invert {
        e.constant = -e.constant;
    }
    e
}

/// `min_force`: applied before the safety pass, so that the fade-in also covers the lifted force.
pub fn min_force(mut e: Effects, servo: bool, s: &Settings) -> Effects {
    let min = s.min_force.min(40) as f32 / 100.0;
    if min > 0.0 && !servo && e.constant != 0 {
        let x = (e.constant.unsigned_abs() as f32 / 10_000.0).min(1.0);
        // The minimum comes in over the first 3% of force: no jump around zero.
        let t = (x / 0.03).min(1.0);
        let y = x + min * (1.0 - x) * t * t * (3.0 - 2.0 * t);
        e.constant = (y * 100.0).round() as i32 * 100 * e.constant.signum();
    }
    e
}

/// The effects while riding as a passenger (`passenger_impacts = 1`): the damper (as parked, weight 1) so the rim does
/// not swing freely under the jolts, plus the jolt being played, if any (`jolt_force`, the same strength settings).
/// No spring, no end stop, no weight, no rumble: the wheel does not follow the road.
pub fn compute_riding(jolt: Option<(crate::impact::Jolt, u64)>, s: &Settings) -> Effects {
    if !s.ffb {
        return Effects::default();
    }
    let constant = match jolt {
        Some((j, elapsed)) if s.impacts => jolt_force(&j, elapsed, s),
        _ => 0,
    };
    let damper_coeff = compute(Some(&CarState::default()), (0, 0), s).damper_coeff;
    // No spring: the whole device range is free for the jolt.
    Effects { constant, damper_coeff, ..Effects::default() }
}

/// The effects while the wheel follows the game's auto-drive (`autodrive_follow = 1`, real wheel): `follow` (the
/// servo's force, [`Follow::tick`]) in place of the centring spring (a spring toward the centre would fight it), the
/// damper and the game's rumble as when driving, and the jolt being played, if any, on top of the servo's force.
pub fn compute_follow(car: Option<&CarState>, rumble: (u16, u16), follow: i32, s: &Settings) -> Effects {
    // No tyre effects while the game drives: the servo alone turns the wheel.
    let car = car.map(|c| CarState { tyres: None, road: None, ..*c });
    let car = car.as_ref();
    let base = compute(car, rumble, s);
    if !s.ffb {
        return base;
    }
    let jolt = match car.and_then(|c| c.jolt) {
        Some((j, elapsed)) if s.impacts => jolt_force(&j, elapsed, s),
        _ => 0,
    };
    let constant = follow.saturating_add(jolt).clamp(-10_000, 10_000);
    Effects { spring_coeff: 0, constant, ..base }
}

/// The tyres' vibrations slow down with the game's time factor, at most this far (a paused game holds its last state).
pub const TIME_FACTOR_MIN: f32 = 0.05;

/// A steady force given as a share of the full force (+ right) in device units: in the direction the jolts use (a
/// negative `impact_strength` or an inverted steering axis turn it round), in steps of 100, within the device's range.
pub fn device_force(share: f32, s: &Settings) -> i32 {
    if !share.is_finite() {
        return 0;
    }
    let dir = if s.impact_strength < 0.0 { -1.0 } else { 1.0 };
    let push = share.clamp(-1.0, 1.0) * dir;
    let push = if s.axis_steer.invert { -push } else { push };
    ((push * 100.0).round() as i32).saturating_mul(100).clamp(-10_000, 10_000)
}

/// The auto-drive follow: the target is slewed at most this fast (wheel degrees per second).
pub const FOLLOW_SLEW_DEG_S: f32 = 360.0;
/// The servo's full force comes at this error (wheel degrees)...
pub const FOLLOW_FULL_ERR_DEG: f32 = 30.0;
/// ...and its damping takes the full force away at this speed (wheel degrees per second).
pub const FOLLOW_DAMP_DEG_S: f32 = 600.0;
/// The wheel's speed is smoothed (exponential, this share of each new reading).
pub const FOLLOW_VEL_SMOOTH: f32 = 0.3;
/// Further than this from the target (wheel degrees) for [`FOLLOW_STALL_MS`]: the wheel is not following (held by the
/// driver, or a device that turns the other way), the follow stops for the rest of this auto-drive.
pub const FOLLOW_STALL_DEG: f32 = 90.0;
pub const FOLLOW_STALL_MS: u64 = 1000;
/// Runaway: further than this from the target (wheel degrees), moving away from it with the error growing, for
/// [`FOLLOW_RUNAWAY_MS`]: the force pushes the wrong way (a device whose direction is the other way round, not fixed
/// by a negative `impact_strength`): the follow stops for the rest of this auto-drive.
pub const FOLLOW_RUNAWAY_DEG: f32 = 20.0;
pub const FOLLOW_RUNAWAY_MS: u64 = 300;

/// What one tick of [`Follow`] gives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowOut {
    /// The constant force (device units, + pushes the wheel toward the axis's higher values as [`jolt_force`]).
    pub force: i32,
    /// The slewed target (wheel degrees, right positive).
    pub target_deg: f32,
    /// The wheel stalled away from the target this tick (once per auto-drive): the follow stops.
    pub stalled_now: bool,
    /// The wheel ran away from the target this tick (once per auto-drive): the follow stops.
    pub runaway_now: bool,
}

/// The auto-drive follow: a position servo pulling the wheel toward a target angle, force = kp·error − kd·speed,
/// at most `autodrive_follow_strength` of the wheel's full force (the effects' gain is the device's full 10000), in
/// the direction the impacts use (a negative `impact_strength` turns it round, as it does the kicks).
#[derive(Clone, Copy, Debug, Default)]
pub struct Follow {
    /// The slewed target (None: starts from where the wheel is).
    target: Option<f32>,
    /// The wheel's last angle and when (ms).
    last: Option<(f32, u64)>,
    /// The wheel's smoothed speed (degrees per second).
    vel: f32,
    /// Since when (ms) the wheel is far from the target.
    far_since: Option<u64>,
    /// Since when (ms) the wheel moves away from the target past [`FOLLOW_RUNAWAY_DEG`], and the error then.
    away_since: Option<(u64, f32)>,
    /// Stopped (stall or runaway) for the rest of this auto-drive.
    stopped: bool,
}

impl Follow {
    /// Starts over (auto-drive off, or another spell).
    pub fn reset(&mut self) {
        *self = Follow::default();
    }

    /// A tick without the servo (a gap, or the normal effects): the stall and runaway windows start over, so time
    /// spent outside the servo never counts toward them. A stop already decided stays.
    pub fn clear_windows(&mut self) {
        self.far_since = None;
        self.away_since = None;
    }

    /// Whether the follow stopped (a stall or a runaway) for the rest of this auto-drive: the normal effects then.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// One tick at `now_ms`: the wanted angle `want_deg` and the wheel's angle `pos_deg` (wheel degrees from the
    /// centre, right positive, as [`crate::shaping::wheel_deg`]).
    pub fn tick(&mut self, want_deg: f32, pos_deg: f32, now_ms: u64, s: &Settings) -> FollowOut {
        let idle = |t: f32| FollowOut { force: 0, target_deg: t, stalled_now: false, runaway_now: false };
        if !pos_deg.is_finite() {
            return idle(self.target.unwrap_or(0.0));
        }
        let dt_ms = self.last.map_or(0, |(_, t)| now_ms.saturating_sub(t));
        let target = match self.target {
            None => pos_deg,
            Some(t) if want_deg.is_finite() => {
                let step = FOLLOW_SLEW_DEG_S * dt_ms as f32 / 1000.0;
                t + (want_deg - t).clamp(-step, step)
            }
            Some(t) => t,
        };
        self.target = Some(target);
        if let Some((p, _)) = self.last.filter(|_| dt_ms > 0) {
            let raw = (pos_deg - p) * 1000.0 / dt_ms as f32;
            self.vel += FOLLOW_VEL_SMOOTH * (raw - self.vel);
        }
        if self.last.is_none() || dt_ms > 0 {
            self.last = Some((pos_deg, now_ms));
        }
        let err = target - pos_deg;
        let mut out = idle(target);
        if err.abs() > FOLLOW_STALL_DEG {
            let since = *self.far_since.get_or_insert(now_ms);
            if !self.stopped && now_ms.saturating_sub(since) >= FOLLOW_STALL_MS {
                self.stopped = true;
                out.stalled_now = true;
            }
        } else {
            self.far_since = None;
        }
        // Moving away from the target (the speed's sign against the error's) past FOLLOW_RUNAWAY_DEG.
        if err.abs() > FOLLOW_RUNAWAY_DEG && self.vel * err < 0.0 {
            let (since, at_start) = *self.away_since.get_or_insert((now_ms, err.abs()));
            if !self.stopped && now_ms.saturating_sub(since) >= FOLLOW_RUNAWAY_MS && err.abs() > at_start {
                self.stopped = true;
                out.runaway_now = true;
            }
        } else {
            self.away_since = None;
        }
        if self.stopped || !self.vel.is_finite() {
            return out;
        }
        let frac = (err / FOLLOW_FULL_ERR_DEG - self.vel / FOLLOW_DAMP_DEG_S).clamp(-1.0, 1.0);
        let strength = if s.autodrive_follow_strength.is_finite() { s.autodrive_follow_strength.clamp(0.0, 1.0) } else { 0.0 };
        // The impacts' direction knob: a negative impact_strength turns the device's direction round (0: as is).
        let dir = if s.impact_strength < 0.0 { -1.0 } else { 1.0 };
        let push = frac * strength * dir;
        // An inverted steering axis turns the device's axis round (as for the jolts).
        let push = if s.axis_steer.invert { -push } else { push };
        // In steps of 100, within the device's range.
        out.force = ((push * 100.0).round() as i32).saturating_mul(100).clamp(-10_000, 10_000);
        out
    }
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
    /// The defaults with the hard clamp: these tests assert exact sums (soft clipping has its own test).
    fn hard_clip() -> Settings {
        Settings { soft_clip: false, ..Settings::default() }
    }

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
        hard_clip()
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
    fn riding_plays_the_jolt_over_the_damper_alone() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        s.damper = 15;
        s.rumble = 100;
        // No jolt: the damper alone (as parked: damper x 100, weight 1), so the rim does not swing freely; no spring,
        // end stop or shake.
        let idle = Effects { damper_coeff: 1500, ..Effects::default() };
        assert_eq!(compute_riding(None, &s), idle);
        assert_eq!(compute_riding(None, &s).damper_coeff, compute(Some(&car(0.0)), (0, 0), &s).damper_coeff);
        // A side kick: the same force as for the driver, over the damper.
        let side = jolt(1.0, 1.0, 100, false);
        let e = compute_riding(Some((side, 10)), &s);
        assert_eq!(e, Effects { constant: jolt_force(&side, 10, &s), ..idle });
        assert_eq!(e.constant, 7000);
        // The whole device range is free (no spring): never cut, whatever the strength.
        let mut full = s.clone();
        full.impact_strength = 1.0;
        assert_eq!(compute_riding(Some((side, 0)), &full).constant, 10_000);
        // A back-and-forth flips as for the driver.
        let thud = jolt(0.0, 0.5, 80, false);
        assert_eq!(compute_riding(Some((thud, 0)), &s).constant, 2100);
        assert_eq!(compute_riding(Some((thud, 40)), &s).constant, -2100);
        // Over, or impacts = 0: the damper alone; ffb = 0: nothing at all.
        assert_eq!(compute_riding(Some((side, 100)), &s), idle);
        let mut off = s.clone();
        off.impacts = false;
        assert_eq!(compute_riding(Some((side, 10)), &off), idle);
        off.impacts = true;
        off.ffb = false;
        assert_eq!(compute_riding(Some((side, 10)), &off), Effects::default());
        // damper = 0: no damper.
        let mut loose = s.clone();
        loose.damper = 0;
        assert_eq!(compute_riding(None, &loose), Effects::default());
        // An inverted steering axis turns it round, as for the driver.
        let mut inv = s.clone();
        inv.axis_steer.invert = true;
        assert_eq!(compute_riding(Some((side, 10)), &inv).constant, -7000);
    }

    /// The follow tests' settings: the defaults with the follow strength they were written for (0.5).
    fn fd() -> Settings {
        Settings { autodrive_follow_strength: 0.5, ..d() }
    }

    /// A follow that already holds `target` (the wheel at rest there).
    fn settled_at(target: f32, s: &Settings) -> (Follow, u64) {
        let mut f = Follow::default();
        let out = f.tick(target, target, 0, s);
        assert_eq!(out.target_deg, target);
        (f, 0)
    }

    #[test]
    fn the_follow_pushes_toward_the_target_and_is_zero_there() {
        let s = fd();
        // At the target, at rest: no force.
        let (mut f, _) = settled_at(10.0, &s);
        for t in [4, 8, 12, 100] {
            assert_eq!(f.tick(10.0, 10.0, t, &s).force, 0, "at the target, {t} ms");
        }
        // Target right of the wheel: pushes right (+); left of it: pushes left (-).
        let (mut f, _) = settled_at(0.0, &s);
        let mut out = f.tick(0.0, 0.0, 4, &s);
        for t in (8..=1000).step_by(4) {
            out = f.tick(20.0, 0.0, t, &s);
        }
        assert!(out.force > 0, "{out:?}");
        assert_eq!(out.target_deg, 20.0);
        let (mut f, _) = settled_at(0.0, &s);
        for t in (4..=1000).step_by(4) {
            out = f.tick(-20.0, 0.0, t, &s);
        }
        assert!(out.force < 0, "{out:?}");
        // 20 of the 30 degrees of full force, at strength 0.5: 0.5 x 2/3 = 3300 in steps of 100.
        assert_eq!(out.force, -3300);
        // An inverted steering axis turns the device's axis round.
        let mut inv = fd();
        inv.axis_steer.invert = true;
        let (mut f, _) = settled_at(0.0, &inv);
        for t in (4..=1000).step_by(4) {
            out = f.tick(-20.0, 0.0, t, &inv);
        }
        assert_eq!(out.force, 3300);
    }

    #[test]
    fn the_follow_force_is_capped_by_the_strength() {
        let mut s = fd();
        let far = |s: &Settings| {
            let (mut f, _) = settled_at(0.0, s);
            let mut out = f.tick(0.0, 0.0, 4, s);
            for t in (8..=400).step_by(4) {
                out = f.tick(80.0, 0.0, t, s);
            }
            out.force
        };
        assert_eq!(far(&s), 5000, "autodrive_follow_strength 0.5: half the full force");
        s.autodrive_follow_strength = 1.0;
        assert_eq!(far(&s), 10_000);
        s.autodrive_follow_strength = 0.0;
        assert_eq!(far(&s), 0);
        s.autodrive_follow_strength = f32::NAN;
        assert_eq!(far(&s), 0);
        s.autodrive_follow_strength = 7.0;
        assert_eq!(far(&s), 10_000, "never over the device's range");
    }

    #[test]
    fn the_follow_target_is_slewed_at_360_deg_per_second() {
        let s = fd();
        let mut f = Follow::default();
        // The first tick starts from where the wheel is, whatever is wanted.
        assert_eq!(f.tick(200.0, -5.0, 1000, &s).target_deg, -5.0);
        // 100 ms later: 36 degrees closer, no more.
        let t = f.tick(200.0, -5.0, 1100, &s).target_deg;
        assert!((t - 31.0).abs() < 1e-3, "{t}");
        // Every 4 ms: 1.44 degrees.
        let t2 = f.tick(200.0, -5.0, 1104, &s).target_deg;
        assert!((t2 - t - 1.44).abs() < 1e-3, "{t2}");
        // Back the other way, also slewed; a close target is reached at once.
        let t3 = f.tick(t2 - 1.0, -5.0, 1108, &s).target_deg;
        assert!((t3 - (t2 - 1.0)).abs() < 1e-4, "{t3}");
        // Not a number: the target stays.
        assert_eq!(f.tick(f32::NAN, -5.0, 1200, &s).target_deg, t3);
        // Reset: starts from the wheel again.
        f.reset();
        assert_eq!(f.tick(90.0, 12.0, 1300, &s).target_deg, 12.0);
    }

    #[test]
    fn the_follow_damps_the_wheels_speed() {
        let s = fd();
        // On the target (it moves at 250 deg/s, under the slew limit) while the wheel turns right with it: a force to
        // the left, the damping alone (250 / 600 of the full force at strength 0.5, once the speed is smoothed).
        let (mut f, _) = settled_at(0.0, &s);
        let mut out = f.tick(0.0, 0.0, 4, &s);
        for (k, t) in (8..=200).step_by(4).enumerate() {
            let pos = k as f32 + 1.0;
            out = f.tick(pos, pos, t, &s);
            assert_eq!(out.target_deg, pos, "on the target");
        }
        assert_eq!(out.force, -2100, "braked: {out:?}");
    }

    #[test]
    fn a_wheel_held_away_from_the_target_stops_the_follow_once() {
        let s = fd();
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        let mut stalls = 0;
        let mut last = f.tick(0.0, 0.0, 8, &s);
        // The target slews to 300 while the wheel stays at 0 (held, or a device that turns the other way).
        for t in (12..=3000).step_by(4) {
            last = f.tick(300.0, 0.0, t, &s);
            stalls += u32::from(last.stalled_now);
        }
        assert_eq!(stalls, 1, "told once");
        assert_eq!(last.force, 0, "stopped");
        assert!(f.stopped(), "for the rest of the spell");
        // Until reset (the next auto-drive).
        f.reset();
        let _ = f.tick(0.0, 0.0, 4000, &s);
        let out = f.tick(10.0, 0.0, 4100, &s);
        assert!(out.force > 0, "{out:?}");
        // Far only briefly: not stalled.
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        for t in (8..=500).step_by(4) {
            assert!(!f.tick(300.0, 0.0, t, &s).stalled_now);
        }
        for t in (504..=2000).step_by(4) {
            assert!(!f.tick(0.0, 0.0, t, &s).stalled_now, "back near the target");
        }
    }

    /// The force after a second of wanting `want` with the wheel held at 0.
    fn held_force(want: f32, s: &Settings) -> i32 {
        let (mut f, _) = settled_at(0.0, s);
        let mut out = f.tick(0.0, 0.0, 4, s);
        for t in (8..=1000).step_by(4) {
            out = f.tick(want, 0.0, t, s);
        }
        out.force
    }

    #[test]
    fn the_follow_honours_the_impacts_direction_knob() {
        let s = fd();
        assert_eq!(held_force(20.0, &s), 3300, "impact_strength 0.7: as is");
        let mut neg = fd();
        neg.impact_strength = -0.7;
        assert_eq!(held_force(20.0, &neg), -3300, "negative impact_strength: turned round");
        assert_eq!(held_force(-20.0, &neg), 3300);
        neg.impact_strength = -0.1;
        assert_eq!(held_force(20.0, &neg), -3300, "only the sign counts, not the strength");
        let mut zero = fd();
        zero.impact_strength = 0.0;
        assert_eq!(held_force(20.0, &zero), 3300, "0: as is (+1)");
        // With an inverted axis too: both turn it round.
        neg.axis_steer.invert = true;
        assert_eq!(held_force(20.0, &neg), 3300);
    }

    #[test]
    fn a_wheel_running_away_from_the_target_stops_the_follow_once() {
        let s = fd();
        // The target holds 0 while the wheel turns right at 200 deg/s (the force pushing the wrong way).
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        let mut runaways = 0;
        let mut first = None;
        for (k, t) in (8..=1000u64).step_by(4).enumerate() {
            let out = f.tick(0.0, (k as f32 + 1.0) * 0.8, t, &s);
            if out.runaway_now {
                runaways += 1;
                first = Some(t);
            }
            if f.stopped() {
                assert_eq!(out.force, 0, "stopped at {t}");
            }
        }
        assert_eq!(runaways, 1, "told once");
        // Past 20 deg at 100 ms, then 300 ms more.
        let at = first.unwrap_or(0);
        assert!((400..=420).contains(&at), "{at}");
        assert!(f.stopped() && !f.tick(0.0, 0.0, 2000, &s).runaway_now);
        f.reset();
        assert!(!f.stopped(), "the next auto-drive starts over");
        // Moving away for under 300 ms, then back: not a runaway.
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        let mut pos = 0.0f32;
        for t in (8..=1000u64).step_by(4) {
            pos = if t <= 300 { pos + 0.8 } else { (pos - 0.8).max(0.0) };
            assert!(!f.tick(0.0, pos, t, &s).runaway_now, "{t}");
        }
        assert!(!f.stopped());
        // Coming back toward a far target: never a runaway.
        let (mut f, _) = settled_at(100.0, &s);
        let _ = f.tick(0.0, 100.0, 4, &s);
        for (k, t) in (8..=400u64).step_by(4).enumerate() {
            let pos = 100.0 - (k as f32 + 1.0) * 0.8;
            assert!(!f.tick(0.0, pos, t, &s).runaway_now);
        }
        assert!(!f.stopped());
    }

    #[test]
    fn clearing_the_windows_restarts_the_stall_and_runaway_counts_but_keeps_a_stop() {
        let s = fd();
        // Stall: far from the target for 800 ms, a tick outside the servo, then 800 ms more: not a stall.
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        for t in (8..=1000u64).step_by(4) {
            assert!(!f.tick(300.0, 0.0, t, &s).stalled_now, "{t}");
        }
        f.clear_windows();
        for t in (1004..=1900u64).step_by(4) {
            assert!(!f.tick(300.0, 0.0, t, &s).stalled_now, "{t}: the window started over");
        }
        assert!(!f.stopped());
        let stalled = (1904..=3000u64).step_by(4).filter(|&t| f.tick(300.0, 0.0, t, &s).stalled_now).count();
        assert_eq!(stalled, 1, "1 s after the restart");
        // A stop stays through a clear.
        f.clear_windows();
        assert!(f.stopped());
        // Runaway: moving away for 250 ms, cleared, 250 ms more: not a runaway.
        let (mut f, _) = settled_at(0.0, &s);
        let _ = f.tick(0.0, 0.0, 4, &s);
        let mut pos = 0.0f32;
        for t in (8..=360u64).step_by(4) {
            pos += 0.8;
            assert!(!f.tick(0.0, pos, t, &s).runaway_now, "{t}");
        }
        f.clear_windows();
        for t in (364..=600u64).step_by(4) {
            pos += 0.8;
            assert!(!f.tick(0.0, pos, t, &s).runaway_now, "{t}: the window started over");
        }
        assert!(!f.stopped());
    }

    #[test]
    fn following_replaces_the_spring_keeps_the_damper_and_layers_the_jolt() {
        let mut s = d();
        s.ffb = true;
        s.spring = 30;
        s.spring_speed = 40;
        s.damper = 15;
        let plain = compute(Some(&car(0.2)), (0, 0), &s);
        let e = compute_follow(Some(&car(0.2)), (0, 0), 2500, &s);
        assert_eq!(e, Effects { spring_coeff: 0, constant: 2500, ..plain }, "no spring, the damper kept");
        // A jolt on top of the servo's force, within the device's range.
        let hit = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 10)), ..car(0.2) };
        assert_eq!(compute_follow(Some(&hit), (0, 0), 2500, &s).constant, 9500);
        assert_eq!(compute_follow(Some(&hit), (0, 0), 5000, &s).constant, 10_000);
        assert_eq!(compute_follow(Some(&hit), (0, 0), -2500, &s).constant, 4500);
        let mut off = s.clone();
        off.impacts = false;
        assert_eq!(compute_follow(Some(&hit), (0, 0), 2500, &off).constant, 2500, "impacts = 0: the servo alone");
        // No force feedback: nothing.
        off.ffb = false;
        assert_eq!(compute_follow(Some(&car(0.2)), (0, 0), 2500, &off), Effects::default());
    }

    use crate::tyre::{test_state, texture, Steady, TyreFeel, TyreState, ALPHA_DEADBAND_DEG, FLAT_PULL, SAT_PEAK_DEG, SPIN_PERIOD_US};

    /// The peak of the torque after the slip-angle deadband.
    const PEAK: f32 = SAT_PEAK_DEG + ALPHA_DEADBAND_DEG;

    /// The tyre tests' settings: spring 30 + 40 with speed, every tyre setting at 100, rumble 50.
    fn ts() -> Settings {
        Settings { ffb: true, spring: 30, spring_speed: 40, tyre_feel: 100, surface_feel: 100, damage_feel: 100, ..d() }
    }

    fn tyred(speed: f32, t: TyreState) -> CarState {
        CarState { tyres: Some(TyreFeel { state: t, game_ms: 0, time_factor: 1.0, steady: None }), ..car(speed) }
    }

    #[test]
    fn the_tyre_feel_takes_over_the_spring_with_speed_and_self_centres() {
        let s = ts();
        // At speed, at the peak slip angle: the spring keeps 40% (70% -> 28%), the aligning torque 17% of full force.
        let e = compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (2800, 1700), "right slip: pushed right (+), back toward the centre");
        let e = compute(Some(&tyred(1.0, test_state(80.0, -PEAK))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (2800, -1700));
        // The default tyre_feel (60): spring 70% x (1 - 0.6 x 0.6) = 44.8% -> 4500, torque 0.6 x 17% = 10.2% -> 1000.
        let mut sixty = s.clone();
        sixty.tyre_feel = 60;
        let e = compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &sixty);
        assert_eq!((e.spring_coeff, e.constant), (4500, 1000));
        // Under 5 km/h, or tyre_feel = 0: exactly the spring as before.
        assert_eq!(compute(Some(&tyred(0.0, test_state(3.0, PEAK))), (0, 0), &s), compute(Some(&car(0.0)), (0, 0), &s));
        let mut off = s.clone();
        off.tyre_feel = 0;
        assert_eq!(compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &off), compute(Some(&car(1.0)), (0, 0), &off));
        // Understeer: past the peak the wheel goes light.
        let slide = compute(Some(&tyred(1.0, test_state(80.0, 25.0))), (0, 0), &s).constant;
        assert!(slide > 0 && slide < 1500, "{slide}");
        // The device's direction as for the jolts: an inverted steering axis or a negative impact_strength turn it.
        let mut inv = s.clone();
        inv.axis_steer.invert = true;
        assert_eq!(compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &inv).constant, -1700);
        inv.impact_strength = -0.7;
        assert_eq!(compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &inv).constant, 1700);
        // No force feedback: nothing.
        let mut none = s.clone();
        none.ffb = false;
        assert_eq!(compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (0, 0), &none), Effects::default());
    }

    #[test]
    fn tyre_forces_sum_with_the_jolt_and_are_clamped_to_the_device() {
        let s = ts();
        let hit = |dir: f32, t: TyreState| CarState { jolt: Some((jolt(dir, 1.0, 100, false), 10)), ..tyred(1.0, t) };
        // Spring 2800 leaves 7200: 7000 + 1700 is cut there; the other way 1700 - 7000.
        let e = compute(Some(&hit(1.0, test_state(80.0, PEAK))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (2800, 7200));
        assert_eq!(compute(Some(&hit(-1.0, test_state(80.0, PEAK))), (0, 0), &s).constant, -5300);
        // A front-left flat pulls left; with the torque.
        let mut fl = test_state(80.0, 0.0);
        if let Some(w) = fl.wheels[0].as_mut() {
            w.integrity = 0.0;
        }
        assert_eq!(compute(Some(&tyred(1.0, fl)), (0, 0), &s).constant, -(FLAT_PULL * 10_000.0).round() as i32);
        let mut fr = test_state(80.0, PEAK);
        if let Some(w) = fr.wheels[1].as_mut() {
            w.integrity = 0.0;
        }
        assert_eq!(compute(Some(&tyred(1.0, fr)), (0, 0), &s).constant, 1700 + 800);
        // No spring at all: the whole device range, never past it.
        let mut free = s.clone();
        free.spring = 0;
        free.spring_speed = 0;
        free.impact_strength = 1.0;
        let e = compute(Some(&hit(1.0, test_state(80.0, PEAK))), (0, 0), &free);
        assert_eq!((e.spring_coeff, e.constant), (0, 10_000));
        let e = compute(Some(&hit(-1.0, test_state(80.0, -PEAK))), (0, 0), &free);
        assert_eq!(e.constant, -10_000);
        // Steps of 100 everywhere.
        for a in [0.3f32, 1.7, 4.4, 9.9, 33.3] {
            assert_eq!(compute(Some(&tyred(0.77, test_state(61.0, a))), (0, 0), &s).constant % 100, 0, "{a}");
        }
    }

    #[test]
    fn the_surface_and_flat_vibrations_ride_the_shake_channel_in_game_time() {
        let mut s = ts();
        s.rumble = 50;
        let mut off = test_state(80.0, 0.0);
        if let Some(w) = off.wheels[0].as_mut() {
            w.offroad = true;
            w.material = 0x15;
        }
        let (amp, hz) = texture(off.speed_kmh(), 0x15, 0, 100);
        let mag = (amp * 10_000.0).round() as u32;
        let e = compute(Some(&tyred(1.0, off)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (mag, (1e6 / hz.round()).round() as u32), "in 1 Hz steps");
        let played = 1e6 / e.shake_period_us as f32;
        assert!((played - played.round()).abs() < 0.01, "a whole number of Hz: {played}");
        // Slow motion at half speed: half the frequency.
        let slow = CarState { tyres: Some(TyreFeel { state: off, game_ms: 0, time_factor: 0.5, steady: None }), ..car(1.0) };
        assert_eq!(compute(Some(&slow), (0, 0), &s).shake_period_us, (1e6 / (hz * 0.5).round()).round() as u32);
        // With the game's louder rumble: summed, at the loudest's period.
        let e = compute(Some(&tyred(1.0, off)), (65_535, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (5000 + mag, 60_000));
        // A jolt silences every shake while it plays; the aligning torque does not silence the game's rumble.
        let hit = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 10)), ..tyred(1.0, off) };
        assert_eq!(compute(Some(&hit), (65_535, 0), &s).shake_magnitude, 0);
        let e = compute(Some(&tyred(1.0, test_state(80.0, PEAK))), (65_535, 0), &s);
        assert_eq!((e.constant, e.shake_magnitude, e.shake_period_us), (1700, 5000, 60_000));
        // A flat: at the wheel's rotation frequency, 4%.
        let mut rl = test_state(80.0, 0.0);
        if let Some(w) = rl.wheels[2].as_mut() {
            w.integrity = 0.0;
            w.omega = std::f32::consts::TAU * 12.0;
        }
        let e = compute(Some(&tyred(1.0, rl)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.constant), (400, 83_333, 0));
        // On the road, intact: no shake.
        let e = compute(Some(&tyred(1.0, test_state(80.0, 0.0))), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (0, 0));
    }

    #[test]
    fn wheelspin_rumbles_on_the_rumble_channel_scaled_by_rumble_and_damage_feel() {
        let mut s = ts();
        s.rumble = 50;
        let burnout = TyreState { burnout: true, ..test_state(80.0, 0.0) };
        let e = compute(Some(&tyred(1.0, burnout)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (1000, SPIN_PERIOD_US));
        let mut spin = test_state(40.0, 0.0);
        if let Some(w) = spin.wheels[3].as_mut() {
            w.slipk = 4.0;
        }
        assert_eq!(compute(Some(&tyred(0.5, spin)), (0, 0), &s).shake_magnitude, 1000);
        // damage_feel scales it too; 0 silences it.
        s.damage_feel = 50;
        assert_eq!(compute(Some(&tyred(1.0, burnout)), (0, 0), &s).shake_magnitude, 500);
        s.damage_feel = 0;
        let e = compute(Some(&tyred(1.0, burnout)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (0, 0));
        s.damage_feel = 100;
        s.rumble = 0;
        let e = compute(Some(&tyred(1.0, burnout)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (0, 0));
    }

    #[test]
    fn reversing_gives_no_tyre_torque_and_the_plain_spring() {
        let s = ts();
        for kmh in [10.0f32, 30.0] {
            for alpha in [-PEAK, -3.0, 3.0, PEAK, 20.0] {
                let e = compute(Some(&tyred(0.4, test_state(-kmh, alpha))), (0, 0), &s);
                assert_eq!(e, compute(Some(&car(0.4)), (0, 0), &s), "reversing at {kmh} km/h, steered {alpha}");
                assert_eq!(e.constant, 0);
            }
        }
    }

    #[test]
    fn the_ramped_steady_forces_replace_the_states() {
        let s = ts();
        // Half-way through a ramp: half the hand-over (70% x (1 - 0.6 x 0.5) = 49%) and half the torque.
        let half = Steady { blend: 0.5, sat: 0.09, pull: 0.0 };
        let c = CarState {
            tyres: Some(TyreFeel { state: test_state(80.0, PEAK), game_ms: 0, time_factor: 1.0, steady: Some(half) }),
            ..car(1.0)
        };
        let e = compute(Some(&c), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (4900, 900));
        // Eased out on a dropped state (no wheels): the last forces fading, nothing periodic.
        let fading = CarState {
            tyres: Some(TyreFeel { state: TyreState::default(), game_ms: 0, time_factor: 1.0, steady: Some(half) }),
            ..car(1.0)
        };
        let e = compute(Some(&fading), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant, e.shake_magnitude), (4900, 900, 0));
        // Fully out: the plain spring.
        let out = CarState {
            tyres: Some(TyreFeel { state: TyreState::default(), game_ms: 0, time_factor: 1.0, steady: Some(Steady::default()) }),
            ..car(1.0)
        };
        assert_eq!(compute(Some(&out), (0, 0), &s), compute(Some(&car(1.0)), (0, 0), &s));
    }

    #[test]
    fn zero_tyre_settings_change_nothing() {
        let s = Settings { tyre_feel: 0, surface_feel: 0, damage_feel: 0, ..ts() };
        let mut t = test_state(80.0, PEAK);
        if let Some(w) = t.wheels[0].as_mut() {
            w.integrity = 0.0;
            w.offroad = true;
            w.material = 0xb9;
        }
        for (speed, rumble) in [(1.0, (0, 0)), (0.5, (30_000, 0)), (0.0, (0, 65_535))] {
            assert_eq!(compute(Some(&tyred(speed, t)), rumble, &s), compute(Some(&car(speed)), rumble, &s), "{speed}");
        }
    }

    #[test]
    fn the_road_feel_adds_its_torque_and_takes_the_textures_place() {
        use crate::road::RoadOut;
        let s = ts();
        let road = |torque: f32, texture: Option<(f32, f32)>| Some(RoadOut { torque, texture });
        let with = |c: CarState, r: Option<RoadOut>| CarState { road: r, ..c };
        // The bump torque joins the aligning torque (a kick left: 17% - 5%), in the device's direction.
        let base = tyred(1.0, test_state(80.0, PEAK));
        let e = compute(Some(&with(base, road(-0.05, None))), (0, 0), &s);
        assert_eq!((e.spring_coeff, e.constant), (2800, 1200));
        let mut inv = s.clone();
        inv.axis_steer.invert = true;
        assert_eq!(compute(Some(&with(base, road(-0.05, None))), (0, 0), &inv).constant, -1200);
        // Its grain replaces the off-road texture (one texture channel), on the road too; none: no shake.
        let mut off = test_state(80.0, 0.0);
        if let Some(w) = off.wheels[0].as_mut() {
            w.offroad = true;
            w.material = 0x15;
        }
        let e = compute(Some(&with(tyred(1.0, off), road(0.0, Some((0.02, 15.0))))), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.constant), (200, 66_667, 0));
        let e = compute(Some(&with(tyred(1.0, off), road(0.0, None))), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (0, 0));
        let e = compute(Some(&with(tyred(1.0, test_state(80.0, 0.0)), road(0.0, Some((0.003, 14.0))))), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us), (30, 71_429), "asphalt grain");
        // road_feel = 0: the road is ignored, exactly as before; no tyres: nothing from the road either.
        let zero = Settings { road_feel: 0.0, ..s.clone() };
        for c in [with(base, road(-0.05, Some((0.02, 15.0)))), with(tyred(1.0, off), road(0.03, None))] {
            assert_eq!(compute(Some(&c), (0, 0), &zero), compute(Some(&CarState { road: None, ..c }), (0, 0), &zero));
        }
        let plain = with(car(1.0), road(0.05, Some((0.02, 15.0))));
        assert_eq!(compute(Some(&plain), (0, 0), &s), compute(Some(&car(1.0)), (0, 0), &s));
        // The follow drops it with the tyres.
        assert_eq!(
            compute_follow(Some(&with(base, road(0.05, Some((0.02, 15.0))))), (0, 0), 1200, &s),
            compute_follow(Some(&car(1.0)), (0, 0), 1200, &s)
        );
    }

    #[test]
    fn the_road_texture_has_its_own_channel_where_the_device_has_one() {
        use crate::road::RoadOut;
        let s = ts();
        let car_with = |channel: bool, t: TyreState| CarState {
            road: Some(RoadOut { torque: 0.0, texture: Some((0.02, 15.0)) }),
            road_channel: channel,
            ..tyred(1.0, t)
        };
        let plain = test_state(80.0, 0.0);
        // Alone: on its channel, nothing on the shake.
        let e = compute(Some(&car_with(true, plain)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.road_magnitude, e.road_period_us), (0, 0, 200, 66_667));
        // With the game's rumble: no longer masked, each at its own period.
        let e = compute(Some(&car_with(true, plain)), (65_535, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.road_magnitude, e.road_period_us), (5000, 60_000, 200, 66_667));
        // No second effect: merged exactly as before.
        let e = compute(Some(&car_with(false, plain)), (65_535, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.road_magnitude, e.road_period_us), (5200, 60_000, 0, 0));
        // The other tyre vibrations stay on the shake.
        let burnout = TyreState { burnout: true, ..plain };
        let e = compute(Some(&car_with(true, burnout)), (0, 0), &s);
        assert_eq!((e.shake_magnitude, e.shake_period_us, e.road_magnitude), (1000, SPIN_PERIOD_US, 200));
        // Game time, as the shake.
        let mut slow = car_with(true, plain);
        if let Some(t) = slow.tyres.as_mut() {
            t.time_factor = 0.2;
        }
        assert_eq!(compute(Some(&slow), (0, 0), &s).road_period_us, 333_333);
        // A jolt silences it too.
        let hit = CarState { jolt: Some((jolt(1.0, 1.0, 100, false), 10)), ..car_with(true, plain) };
        assert_eq!(compute(Some(&hit), (0, 0), &s).road_magnitude, 0);
        // road_feel = 0: the channel changes nothing, the tyre texture stays on the shake.
        let zero = Settings { road_feel: 0.0, ..s.clone() };
        let mut off = plain;
        if let Some(w) = off.wheels[0].as_mut() {
            w.offroad = true;
            w.material = 0x15;
        }
        let e = compute(Some(&car_with(true, off)), (0, 0), &zero);
        assert_eq!(e, compute(Some(&car_with(false, off)), (0, 0), &zero));
        assert!(e.shake_magnitude > 0 && e.road_magnitude == 0);
        // Force feedback off, the follow, riding: nothing on it.
        let none = Settings { ffb: false, ..s.clone() };
        assert_eq!(compute(Some(&car_with(true, plain)), (0, 0), &none), Effects::default());
        assert_eq!(compute_follow(Some(&car_with(true, plain)), (0, 0), 0, &s).road_magnitude, 0);
        assert_eq!(compute_riding(None, &s).road_magnitude, 0);
    }

    #[test]
    fn the_follow_and_riding_get_no_tyre_effects() {
        let s = ts();
        let t = tyred(1.0, test_state(80.0, PEAK));
        assert_eq!(compute_follow(Some(&t), (0, 0), 1200, &s), compute_follow(Some(&car(1.0)), (0, 0), 1200, &s));
        assert_eq!(compute_follow(Some(&t), (0, 0), 1200, &s).constant, 1200);
    }

    #[test]
    fn soft_clip_compresses_only_the_top_of_the_room() {
        assert_eq!(soft_clip(2400, 3000), 2400);
        assert_eq!(soft_clip(-1000, 3000), -1000);
        let (a, b) = (soft_clip(3000, 3000), soft_clip(4500, 3000));
        assert!(a > 2400 && a < 3000 && b > a && b <= 3000, "{a} {b}");
        assert_eq!(soft_clip(-4500, 3000), -b);
        assert_eq!(soft_clip(500, 0), 0);
        // In the model: the same jolt, clipped flat without the setting, under the room with it.
        let mut s = Settings { ffb: true, spring: 30, spring_speed: 40, ..d() };
        let hit = CarState { jolt: Some((jolt(1.0, 0.45, 100, false), 10)), ..car(1.0) };
        assert_eq!(compute(Some(&hit), (0, 0), &s).constant, 3000);
        s.soft_clip = true;
        let soft = compute(Some(&hit), (0, 0), &s).constant;
        assert!((2500..3000).contains(&soft), "{soft}");
    }

    #[test]
    fn minimum_force_and_invert() {
        let e = |c: i32| Effects { constant: c, spring_coeff: 3000, ..Effects::default() };
        for c in [0, 100, 1000, -7000, 10_000] {
            assert_eq!(device_options(e(c), false, &d()), e(c), "both off");
        }
        let min = Settings { min_force: 20, ..d() };
        assert_eq!(device_options(e(1000), false, &min), e(2800));
        assert_eq!(device_options(e(-1000), false, &min), e(-2800));
        assert_eq!(device_options(e(0), false, &min), e(0));
        assert_eq!(device_options(e(10_000), false, &min), e(10_000));
        let tiny = device_options(e(100), false, &min).constant;
        assert!((100..1000).contains(&tiny), "eased in near zero: {tiny}");
        assert_eq!(device_options(e(1000), true, &min), e(1000), "the servo gets no minimum");
        let inv = Settings { ffb_invert: true, ..d() };
        assert_eq!(device_options(e(4000), false, &inv), e(-4000));
        assert_eq!(device_options(e(4000), true, &inv), e(-4000));
    }

    #[test]
    fn ffb_off_setting() {
        let mut s = d();
        s.ffb = false;
        assert_eq!(compute(Some(&car(0.5)), (65535, 65535), &s), Effects::default());
    }
}
