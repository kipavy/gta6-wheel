//! The driving HUD without its drawing (`hud = 1`): what it shows, from the car's state, the pedals and the effects
//! sent to the wheel. Pure.

use crate::types::Effects;

/// How often the HUD takes a new frame (ms).
pub const EVERY_MS: u64 = 33;
/// The shift light comes on from this share of the top revs.
pub const SHIFT_AT: f32 = 0.92;
/// The G-meter's rim (g).
pub const G_FULL: f32 = 1.5;
/// Clipping stays shown this long (ms), so a short one is seen.
pub const CLIP_HOLD_MS: u64 = 300;
/// The yaw rate is measured over at least this long (the game's frames are slower than the HUD's)...
const YAW_MIN_MS: u64 = 90;
/// ...and not across a longer gap than this.
const YAW_MAX_MS: u64 = 400;
const G_SMOOTH: f32 = 0.35;
const G_MS2: f32 = 9.81;

/// One reading.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudIn {
    pub now_ms: u64,
    /// -1 R, 0 N, 1..; None without a gearbox.
    pub gear: Option<i32>,
    /// Signed forward speed; None while not read.
    pub speed_kmh: Option<f32>,
    pub accel_kmh_s: f32,
    /// The car's forward axis in the world (z up); None while not read.
    pub forward: Option<[f32; 3]>,
    pub rpm: f32,
    pub top_rpm: f32,
    pub gas: f32,
    pub brake: f32,
    pub clutch: f32,
    /// The wheel's position on the device's axis, -1..1.
    pub wheel_pos: f32,
    /// What was sent to the wheel; None without force feedback (fake wheel).
    pub effects: Option<Effects>,
}

/// What is drawn, in display steps (two equal frames look the same: no repaint).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HudFrame {
    pub gear: String,
    pub speed: String,
    pub unit: &'static str,
    /// Percent of the top revs.
    pub revs: u8,
    pub shift: bool,
    /// Percent: clutch, brake, throttle.
    pub pedals: [u8; 3],
    /// Percent of the wheel's full force, and whether it clips. None: no force feedback.
    pub ffb: Option<(u8, bool)>,
    /// The G-meter's dot, percent of [`G_FULL`]: + right, + forward (accelerating).
    pub g: (i8, i8),
}

fn pct(x: f32) -> u8 {
    if x.is_finite() {
        (x.clamp(0.0, 1.0) * 100.0).round() as u8
    } else {
        0
    }
}

pub fn gear_text(gear: Option<i32>) -> String {
    match gear {
        None => "-".to_owned(),
        Some(0) => "N".to_owned(),
        Some(g) if g < 0 => "R".to_owned(),
        Some(g) => g.to_string(),
    }
}

pub fn speed_text(kmh: Option<f32>, mph: bool) -> String {
    match kmh {
        Some(v) if v.is_finite() => format!("{:.0}", v.abs() * if mph { 0.621_371 } else { 1.0 }),
        _ => "--".to_owned(),
    }
}

/// The force on the wheel as a share of its full force (the spring at this position, the constant force and the
/// shake's peak; the damper depends on the wheel's speed and is left out), and whether it is at the device's limit.
pub fn ffb_output(e: &Effects, wheel_pos: f32) -> (f32, bool) {
    let pos = if wheel_pos.is_finite() { wheel_pos.clamp(-1.0, 1.0) } else { 0.0 };
    let sat = e.spring_sat as f32;
    let spring = (e.spring_coeff as f32 * pos).clamp(-sat, sat);
    let total = (e.constant as f32 - spring).abs() + (e.shake_magnitude + e.road_magnitude) as f32;
    // The model already cuts the constant force to what the spring leaves: reaching that is clipping too.
    let room = 10_000 - e.spring_coeff;
    let cut = e.constant != 0 && e.constant.abs() >= room;
    ((total / 10_000.0).min(1.0), total >= 10_000.0 || cut)
}

fn wrap(mut a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    while a > PI {
        a -= TAU;
    }
    while a < -PI {
        a += TAU;
    }
    a
}

/// Keeps what needs history: the yaw rate for the lateral g, and the clip hold.
#[derive(Debug, Default)]
pub struct Hud {
    /// The heading (rad) the yaw rate is measured from, and when.
    heading: Option<(f32, u64)>,
    lat_g: f32,
    long_g: f32,
    clip_until: Option<u64>,
}

impl Hud {
    pub fn reset(&mut self) {
        *self = Hud::default();
    }

    pub fn update(&mut self, i: &HudIn, mph: bool) -> HudFrame {
        match i.forward.filter(|f| f.iter().all(|v| v.is_finite())) {
            Some(f) => {
                let h = f[1].atan2(f[0]);
                match self.heading {
                    Some((from, at)) if i.now_ms.saturating_sub(at) <= YAW_MAX_MS => {
                        let dt = i.now_ms.saturating_sub(at);
                        if dt >= YAW_MIN_MS {
                            // Counterclockwise from above is a left turn: the acceleration is to the left.
                            let rate = wrap(h - from) / (dt as f32 / 1000.0);
                            let v = i.speed_kmh.filter(|v| v.is_finite()).unwrap_or(0.0) / 3.6;
                            let g = (-v * rate / G_MS2).clamp(-G_FULL, G_FULL);
                            self.lat_g += (g - self.lat_g) * G_SMOOTH;
                            self.heading = Some((h, i.now_ms));
                        }
                    }
                    _ => self.heading = Some((h, i.now_ms)),
                }
            }
            None => {
                self.heading = None;
                self.lat_g = 0.0;
            }
        }
        let long = if i.accel_kmh_s.is_finite() { i.accel_kmh_s / 3.6 / G_MS2 } else { 0.0 };
        self.long_g += (long.clamp(-G_FULL, G_FULL) - self.long_g) * G_SMOOTH;
        let dot = |g: f32| (g / G_FULL * 20.0).round().clamp(-20.0, 20.0) as i8 * 5;
        let ffb = i.effects.map(|e| {
            let (share, clip) = ffb_output(&e, i.wheel_pos);
            if clip {
                self.clip_until = Some(i.now_ms + CLIP_HOLD_MS);
            }
            (pct(share), self.clip_until.is_some_and(|t| i.now_ms < t))
        });
        let revs = if i.top_rpm > 1.0 { i.rpm / i.top_rpm } else { 0.0 };
        HudFrame {
            gear: gear_text(i.gear),
            speed: speed_text(i.speed_kmh, mph),
            unit: if mph { "mph" } else { "km/h" },
            revs: pct(revs),
            shift: revs >= SHIFT_AT,
            pedals: [pct(i.clutch), pct(i.brake), pct(i.gas)],
            ffb,
            g: (dot(self.lat_g), dot(self.long_g)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gears_and_speeds_read_as_text() {
        let gears: Vec<String> = [None, Some(-1), Some(0), Some(3)].into_iter().map(gear_text).collect();
        assert_eq!(gears, ["-", "R", "N", "3"]);
        assert_eq!(speed_text(Some(100.0), false), "100");
        assert_eq!(speed_text(Some(100.0), true), "62");
        assert_eq!(speed_text(Some(-12.4), false), "12", "reversing");
        assert_eq!(speed_text(None, false), "--");
        assert_eq!(speed_text(Some(f32::NAN), true), "--");
    }

    #[test]
    fn revs_and_the_shift_light() {
        let mut h = Hud::default();
        let at = |h: &mut Hud, rpm, top_rpm| h.update(&HudIn { rpm, top_rpm, ..HudIn::default() }, false);
        assert_eq!(at(&mut h, 3000.0, 6000.0).revs, 50);
        assert!(!at(&mut h, 3000.0, 6000.0).shift);
        assert!(at(&mut h, 5600.0, 6000.0).shift);
        assert_eq!(at(&mut h, 9000.0, 6000.0).revs, 100);
        assert_eq!(at(&mut h, 3000.0, 0.0).revs, 0, "no gearbox");
        assert!(!at(&mut h, 3000.0, 0.0).shift);
    }

    #[test]
    fn pedals_in_percent() {
        let mut h = Hud::default();
        let f = h.update(&HudIn { clutch: 1.0, brake: 0.25, gas: f32::NAN, ..HudIn::default() }, false);
        assert_eq!(f.pedals, [100, 25, 0]);
    }

    #[test]
    fn ffb_output_adds_the_spring_the_constant_and_the_shake() {
        let e = Effects { spring_coeff: 4000, spring_sat: 10_000, ..Effects::default() };
        assert_eq!(ffb_output(&e, 0.0), (0.0, false));
        assert_eq!(ffb_output(&e, 0.5), (0.2, false));
        assert_eq!(ffb_output(&e, -0.5), (0.2, false));
        let e = Effects { constant: 3000, shake_magnitude: 1000, ..e };
        assert_eq!(ffb_output(&e, 0.0), (0.4, false));
        let e = Effects { constant: 6000, ..e };
        assert!(ffb_output(&e, 0.0).1, "the constant force uses all the spring leaves");
        let road = Effects { shake_magnitude: 600, road_magnitude: 400, ..e };
        assert_eq!(ffb_output(&road, 0.3), ffb_output(&e, 0.3), "the road channel counts as the shake does");
        let e = Effects { constant: 0, shake_magnitude: 10_000, ..e };
        assert_eq!(ffb_output(&e, 0.0), (1.0, true));
    }

    #[test]
    fn clipping_is_held_a_moment_and_no_ffb_has_no_bar() {
        let mut h = Hud::default();
        let full = Effects { constant: 10_000, ..Effects::default() };
        let at = |h: &mut Hud, now_ms, e| h.update(&HudIn { now_ms, effects: e, ..HudIn::default() }, false).ffb;
        assert_eq!(at(&mut h, 1000, Some(full)), Some((100, true)));
        assert_eq!(at(&mut h, 1200, Some(Effects::default())), Some((0, true)));
        assert_eq!(at(&mut h, 1400, Some(Effects::default())), Some((0, false)));
        assert_eq!(at(&mut h, 1500, None), None);
    }

    #[test]
    fn the_g_dot_goes_left_in_a_left_turn_and_forward_under_power() {
        let mut h = Hud::default();
        let mut f = HudFrame::default();
        for n in 0..40u64 {
            // 0.5 rad/s counterclockwise at 72 km/h: about 1 g to the left.
            let a = 0.5 * (n as f32 * 0.1);
            let i = HudIn {
                now_ms: n * 100,
                speed_kmh: Some(72.0),
                accel_kmh_s: 0.75 * 3.6 * 9.81,
                forward: Some([a.cos(), a.sin(), 0.0]),
                ..HudIn::default()
            };
            f = h.update(&i, false);
        }
        assert!((-75..=-60).contains(&f.g.0), "{:?}", f.g);
        assert_eq!(f.g.1, 50, "0.75 g of 1.5");
        let f = h.update(&HudIn { now_ms: 4000, ..HudIn::default() }, false);
        assert_eq!(f.g.0, 0, "no matrix: no lateral reading");
    }

    #[test]
    fn a_heading_across_pi_is_a_small_turn() {
        assert!((wrap(3.1 - -3.1) + 0.083).abs() < 0.01);
    }
}
