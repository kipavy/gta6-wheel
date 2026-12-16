//! Road feel (issue #1, `road_feel`): the terrain through the steering, from the game's own suspension data. Pure: no
//! I/O, no game knowledge beyond the meaning of the signals.
//!
//! The signals (research, December 2026, about 35-45 sim updates a second), per wheel W: W+0x84 the suspension
//! compression (m, about 0.14 in contact; 0 when the wheel lost contact or the read was torn), W+0x128 the surface
//! material (u16; 0 on a torn read), W+0x13c the off-road flag (1 on grass, dirt, forest; 0 on asphalt and on a
//! baseball field's dirt). High-passed compression RMS at about 8 m/s: asphalt 3-5 mm (material 175: 7 mm), compacted
//! dirt (421) 4 mm, grass (23) 6.5-11 mm, dirt and brush (32, 42, 10, 24) 7-10 mm, undergrowth (21) 15 mm; a kerb
//! under one front wheel about +4 cm on that wheel.
//!
//! Two parts, both scaled by `road_feel` (0 = nothing here: the force feedback exactly as before):
//! - **bumps**: each wheel's compression is high-passed ([`HP_HZ`]: the body's heave and roll, which dominate under
//!   2-3 Hz, are dropped; the aligning torque already carries the weight transfer), then a soft deadband
//!   ([`DEADBAND_M`]). The fronts' difference is a short steering torque toward the bumped side ([`bump_torque`]);
//!   what they share (and a little of the rears) is a short thud on the vibration channel ([`thud`]). Both are
//!   soft-limited (tanh) so a kerb is clear but not violent, and fade in with speed ([`bump_fade`]).
//! - **grain**: the sim's rate is too low for a real texture, so the grain stays synthetic (the tyre texture's shaper,
//!   [`crate::tyre::shaped_texture`]) with a per-surface strength and pitch ([`surface`]) in place of the material
//!   hash, now on asphalt too (light). It replaces the off-road texture (one texture channel, never two).
//!
//! Torque sign: + pushes the rim right, as the tyre forces. A bump under the left front wheel pushes its contact patch
//! back; the patch sits outboard of the steering axis (positive scrub radius), so the wheel's front swings out, to the
//! left: the rim is yanked to the left (−). Under the right front: to the right (+). Reversing, the bump pushes the
//! patch the other way (against the travel, now forward): the torque turns round (`dir` in [`RoadFeel::tick`]).
//!
//! Calibrated on recorded drives (`road_fixture.csv`, replayed in the tests; runs 20-22, December 2026), at
//! `road_feel = 1`, over 15 km/h: city asphalt (173/174/175/147) 0.45% of full force RMS, 99th percentile 1.7% (the
//! only peaks over 2% are real single-wheel bumps); the two kerbs of run 20 (+5.5 cm under one front wheel) 5.5% and
//! 7.0%; a field (grass, brush, dirt) 3.2% RMS; a baseball field's mown grass and infield 1.0% RMS.
//!
//! Sim gaps: the game updates the wheels about 40 times a second. No update for [`GAP_S`] (a hitch, a pause, a load)
//! and the filters start over at the next one: a bump during the gap is lost, never turned into a spike. Not measured
//! in the game's slow motion: if it keeps updating at about the same rate with smaller steps, nothing resets (the
//! filters run on real time, so a slowed bump is a slower, softer kick); if it updated less often than every 0.15 s,
//! every update would restart the filters and the bumps would simply be off until it ends.

use crate::settings::Settings;
use crate::tyre::{shaped_texture, WHEELS};

/// The high-pass's corner (Hz): keeps the road (above about 2-3 Hz), drops the body's heave and roll.
pub const HP_HZ: f32 = 2.5;
/// The soft deadband on each wheel's high-passed compression (m). Recorded asphalt reads 2-5 mm RMS after the
/// high-pass on each wheel, independently left and right: a 1.5 mm deadband let it through as a 0.9% RMS buzz with
/// 3% peaks (35 Hz, flipping sign); 5 mm keeps it at 0.45% RMS while a kerb (40-55 mm) loses little.
pub const DEADBAND_M: f32 = 0.005;
/// The soft limit's scale (m): a bump this large (after the deadband) gives tanh(1) = 76% of the maximum.
pub const BUMP_SAT_M: f32 = 0.03;
/// The bump torque's ceiling (share of the full force, `road_feel = 1`): a recorded +5.5 cm kerb under one front wheel
/// gives 5.5-7% (the aligning torque is about 10% at the defaults, an impact 70%).
pub const BUMP_MAX: f32 = 0.09;
/// The thud's ceiling on the vibration channel (share of the full force, `road_feel = 1`).
pub const THUD_MAX: f32 = 0.06;
/// The rears' weight in the thud (they do not steer: no torque from them).
pub const REAR_THUD: f32 = 0.3;
/// The rears' weight when the grain picks the roughest surface under the car.
pub const REAR_GRAIN: f32 = 0.6;
/// The bumps fade in from 0 at this speed (km/h) to full at the second (nothing when stopped).
pub const FADE_KMH: (f32, f32) = (3.0, 20.0);
/// The thud's pitch (Hz) when no grain sets one.
pub const THUD_HZ: f32 = 12.0;
/// No new sim update for this long (s): the filters start over at the next one and nothing is held meanwhile (a stall,
/// a hitch, a pause; see the module notes).
pub const GAP_S: f32 = 0.15;
/// After an impact kerb jolt the bump torque stays muted this long (s): a recorded kerb's kick is over by then.
pub const KERB_MUTE_AFTER_S: f32 = 0.25;
/// The time between two sim updates is taken as at least this (s).
pub const MIN_DT_S: f32 = 0.004;
/// A compression jump larger than this (m) between two updates is no road: that wheel's filter starts over.
pub const MAX_JUMP_M: f32 = 0.2;
/// A compression at or over this (m) is not a reading.
pub const COMPRESSION_MAX_M: f32 = 1.0;

/// One wheel as read for the road feel (guarded reads).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadWheel {
    /// Suspension compression (m, W+0x84): 0 when the wheel lost contact (or a torn read).
    pub compression: f32,
    /// The surface material (W+0x128, u16): 0 on a torn read.
    pub material: u16,
    /// On an off-road surface (W+0x13c = 1).
    pub offroad: bool,
}

impl RoadWheel {
    /// In contact and read whole: a finite compression in (0, [`COMPRESSION_MAX_M`]) and a material.
    pub fn valid(&self) -> bool {
        self.compression.is_finite()
            && self.compression > 0.0
            && self.compression < COMPRESSION_MAX_M
            && self.material != 0
    }
}

/// The four wheels (FL, FR, RL, RR) as read; `None`: no wheel or unreadable.
pub type RoadRead = [Option<RoadWheel>; WHEELS];

/// `road_feel` as a factor: 0..2 (0 when not a number).
pub fn strength(s: &Settings) -> f32 {
    if s.road_feel.is_finite() {
        s.road_feel.clamp(crate::settings::ROAD_FEEL.0, crate::settings::ROAD_FEEL.1)
    } else {
        0.0
    }
}

/// The first-order high-pass's coefficient for a step of `dt_s`: RC / (RC + dt).
pub fn hp_alpha(dt_s: f32) -> f32 {
    let rc = 1.0 / (std::f32::consts::TAU * HP_HZ);
    let dt = if dt_s.is_finite() { dt_s.max(0.0) } else { 0.0 };
    rc / (rc + dt)
}

/// A first-order high-pass over one wheel's compression (one step per sim update).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HighPass {
    last: Option<f32>,
    y: f32,
}

impl HighPass {
    /// One sim update `dt_s` after the last: `x` the compression (`None`: lost contact or a torn read, the last one
    /// held, so the output only decays). The first reading, or one after a jump over [`MAX_JUMP_M`], starts over at 0.
    pub fn step(&mut self, x: Option<f32>, dt_s: f32) -> f32 {
        let a = hp_alpha(dt_s);
        match (x.filter(|v| v.is_finite()), self.last) {
            (None, None) => self.y = 0.0,
            (None, Some(_)) => self.y *= a,
            (Some(x), Some(p)) if (x - p).abs() <= MAX_JUMP_M => {
                self.y = a * (self.y + x - p);
                self.last = Some(x);
            }
            (Some(x), _) => {
                self.last = Some(x);
                self.y = 0.0;
            }
        }
        self.y
    }

    pub fn output(&self) -> f32 {
        self.y
    }
}

/// A soft deadband of `db`: 0 at 0, quadratic up to 2 × `db`, then `x` less `db` (continuous with its slope).
pub fn soft_deadband(x: f32, db: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let m = x.abs();
    let knee = 2.0 * db;
    let out = if knee <= 0.0 {
        m
    } else if m < knee {
        m * m / (2.0 * knee)
    } else {
        m - db
    };
    out.copysign(x)
}

/// `max` × tanh(`x` / `sat`): linear for small `x`, never past `max`.
pub fn soft_limit(x: f32, max: f32, sat: f32) -> f32 {
    if !x.is_finite() || !(sat > 0.0) {
        return 0.0;
    }
    max * (x / sat).tanh()
}

/// The steering torque of the fronts' high-passed compressions `fl`, `fr` (m), at `road_feel = 1` and full speed
/// (share of the full force, + right): toward the more compressed side, soft-limited at [`BUMP_MAX`].
pub fn bump_torque(fl: f32, fr: f32) -> f32 {
    let lateral = soft_deadband(fr, DEADBAND_M) - soft_deadband(fl, DEADBAND_M);
    soft_limit(lateral, BUMP_MAX, BUMP_SAT_M)
}

/// The thud of the four high-passed compressions (FL, FR, RL, RR; m), at `road_feel = 1` and full speed (share of the
/// full force, 0..[`THUD_MAX`]): what the fronts share, plus [`REAR_THUD`] of the rears'.
pub fn thud(y: [f32; WHEELS]) -> f32 {
    let d = |v: f32| soft_deadband(v, DEADBAND_M);
    let common = (d(y[0]) + d(y[1])) / 2.0 + REAR_THUD * (d(y[2]) + d(y[3])) / 2.0;
    soft_limit(common.abs(), THUD_MAX, BUMP_SAT_M)
}

/// The bumps' speed fade: 0 at [`FADE_KMH`].0 and below, 1 at [`FADE_KMH`].1 and above, linear between.
pub fn bump_fade(kmh: f32) -> f32 {
    if !kmh.is_finite() {
        return 0.0;
    }
    ((kmh - FADE_KMH.0) / (FADE_KMH.1 - FADE_KMH.0)).clamp(0.0, 1.0)
}

/// The grain of a surface: (strength as a share of the tyre texture's maximum, pitch offset in Hz). Tuned from the
/// measured high-passed compression (see the module notes): asphalt light and fine, compacted dirt a little more,
/// grass soft, dirt and brush rougher, undergrowth strongest and lowest. An unknown material goes by the off-road
/// flag: off the road a dirt-like grain, on it an asphalt one.
pub fn surface(material: u16, offroad: bool) -> (f32, f32) {
    match material {
        // Asphalt (smooth, then rougher).
        147 | 173 | 174 => (0.10, 3.0),
        175 => (0.20, 2.0),
        // Compacted dirt (a baseball infield; off-road flag 0).
        421 => (0.30, 0.0),
        // Grass (mown or wild).
        23 => (0.60, -1.0),
        // Dirt and brush.
        10 | 24 | 32 | 42 => (0.80, 0.0),
        // Undergrowth.
        21 => (1.00, -3.0),
        _ if offroad => (0.75, 0.0),
        _ => (0.10, 3.0),
    }
}

/// What the road adds this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadOut {
    /// The bump torque (share of the full force, + right, before the device's direction).
    pub torque: f32,
    /// The grain and the thud, in place of the tyre texture: (share of the full force, Hz in game time).
    pub texture: Option<(f32, f32)>,
}

/// The road feel's state across ticks (one vehicle): the filters, the last sim update, each wheel's surface.
#[derive(Clone, Copy, Debug, Default)]
pub struct RoadFeel {
    hp: [HighPass; WHEELS],
    /// The compressions' bits at the last sim update (a change is a new update).
    raw: [Option<u32>; WHEELS],
    seen: bool,
    /// Since the last sim update (s).
    since_s: f32,
    /// Each wheel's last surface read whole, and whether it is in contact.
    surface: [Option<(u16, bool)>; WHEELS],
    contact: [bool; WHEELS],
    /// The bump torque and the thud of the last update (held until the next one).
    torque: f32,
    thud: f32,
    /// The bump torque stays muted this long yet (s): an impact kerb jolt played this kerb ([`Self::mute_bumps`]).
    mute_s: f32,
}

impl RoadFeel {
    pub fn reset(&mut self) {
        *self = RoadFeel::default();
    }

    /// An impact kerb jolt started (the impacts already kick the wheel for this kerb): no bump torque for `secs` (the
    /// jolt's length and [`KERB_MUTE_AFTER_S`] after it), so the kerb is felt once. The thud and the grain stay
    /// (the shakes are silenced only while the jolt plays, as before). Not a number or negative: nothing.
    pub fn mute_bumps(&mut self, secs: f32) {
        if secs.is_finite() {
            self.mute_s = self.mute_s.max(secs.min(1.0));
        }
    }

    /// The bump torque is muted ([`mute_bumps`](Self::mute_bumps)).
    pub fn muted(&self) -> bool {
        self.mute_s > 0.0
    }

    /// One runtime tick, `dt_s` (real time) after the last: `read` the wheels now (`None`: unreadable, no vehicle),
    /// `kmh` the car's speed, `game_ms` the game's clock. None (and the state cleared) with `road_feel = 0` or nothing
    /// read: the caller keeps the tyre texture as before.
    ///
    /// `dir` the direction of travel: +1 forward, -1 reversing, 0 neither (creeping, unknown: no bump torque, the thud
    /// and the grain stay). Reversing turns the bump torque round: the bump then pushes the contact patch forward
    /// (against the travel), so the bumped wheel's front swings in, not out.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        read: Option<&RoadRead>,
        dt_s: f32,
        kmh: f32,
        dir: f32,
        game_ms: u64,
        s: &Settings,
    ) -> Option<RoadOut> {
        let k = strength(s);
        let Some(read) = read.filter(|_| k > 0.0) else {
            self.reset();
            return None;
        };
        let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 1.0) } else { 0.0 };
        self.mute_s = (self.mute_s - dt).max(0.0);
        self.since_s = (self.since_s + dt).min(10.0);
        let mut raw = [None; WHEELS];
        for (r, w) in raw.iter_mut().zip(read.iter()) {
            *r = w.map(|w| w.compression.to_bits());
        }
        if !self.seen || raw != self.raw {
            // A new sim update (the game rewrites the compressions each one): the filters step by the time since.
            if !self.seen || self.since_s > GAP_S {
                self.hp = [HighPass::default(); WHEELS];
            }
            let dt_u = self.since_s.max(MIN_DT_S);
            self.seen = true;
            self.raw = raw;
            self.since_s = 0.0;
            let mut y = [0.0f32; WHEELS];
            for (i, w) in read.iter().enumerate() {
                let good = w.filter(RoadWheel::valid);
                y[i] = self.hp[i].step(good.map(|g| g.compression), dt_u);
                match good {
                    Some(g) => {
                        self.surface[i] = Some((g.material, g.offroad));
                        self.contact[i] = true;
                    }
                    // Lost contact (0) or no wheel: no grain from it. A torn read keeps what it had.
                    None if w.is_none_or(|w| w.compression == 0.0) => self.contact[i] = false,
                    None => {}
                }
            }
            let scale = k * bump_fade(kmh);
            let dir = if dir.is_finite() { dir.clamp(-1.0, 1.0) } else { 0.0 };
            self.torque = dir * scale * bump_torque(y[0], y[1]);
            self.thud = scale * thud(y);
        } else if self.since_s > GAP_S {
            // No update for a while: nothing held.
            self.hp = [HighPass::default(); WHEELS];
            self.torque = 0.0;
            self.thud = 0.0;
        }
        let texture = match (self.grain(kmh, game_ms, k, s.surface_feel), self.thud > 0.0) {
            (Some((a, hz)), _) => Some((a + self.thud, hz)),
            (None, true) => Some((self.thud, THUD_HZ)),
            (None, false) => None,
        };
        let torque = if self.muted() { 0.0 } else { self.torque };
        Some(RoadOut { torque, texture })
    }

    /// The grain of the roughest surface under the wheels in contact (fronts full, rears [`REAR_GRAIN`]); asphalt and
    /// the other on-road surfaces are scaled by `road_feel` (`k`, they are new), the off-road ones keep the strength
    /// `surface_feel` gives them (as the texture they replace).
    fn grain(&self, kmh: f32, game_ms: u64, k: f32, surface_feel: u32) -> Option<(f32, f32)> {
        let mut best: Option<(f32, u16, f32)> = None;
        for (i, (surf, &on)) in self.surface.iter().zip(self.contact.iter()).enumerate() {
            let Some((material, offroad)) = *surf else { continue };
            if !on {
                continue;
            }
            let (amp, hz) = surface(material, offroad);
            let setting = if offroad { 1.0 } else { k };
            let axle = if i < 2 { 1.0 } else { REAR_GRAIN };
            let amp = amp * setting * axle;
            if best.is_none_or(|b| amp > b.0) {
                best = Some((amp, material, hz));
            }
        }
        let (amp, material, hz) = best?;
        let (a, hz) = shaped_texture(kmh, material, amp, hz, game_ms, surface_feel);
        (a > 0.0).then_some((a, hz))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tyre::{TEXTURE_HZ, TEXTURE_MAX};

    const ASPHALT: u16 = 173;

    fn w(compression: f32, material: u16, offroad: bool) -> Option<RoadWheel> {
        Some(RoadWheel { compression, material, offroad })
    }

    /// Four wheels on asphalt at their rest compression.
    fn rest() -> RoadRead {
        [w(0.14, ASPHALT, false), w(0.14, ASPHALT, false), w(0.12, ASPHALT, false), w(0.12, ASPHALT, false)]
    }

    fn s() -> Settings {
        Settings::default()
    }

    /// Every wheel in contact moved by 0.01 mm on odd updates (the sim's own jitter: each update rewrites the
    /// compressions, never exactly the same bits), the same on all four (no torque from it).
    fn jitter(mut r: RoadRead, update: u32) -> RoadRead {
        for wh in r.iter_mut().flatten() {
            if wh.compression > 0.0 {
                wh.compression += (update % 2) as f32 * 1e-5;
            }
        }
        r
    }

    /// Drives a [`RoadFeel`] at the runtime's 4 ms tick with a sim update every 25 ms (40 Hz): `at(t_s)` gives the
    /// wheels read at that sim update. The outputs of every tick.
    fn drive(f: &mut RoadFeel, secs: f32, kmh: f32, s: &Settings, at: impl Fn(f32) -> RoadRead) -> Vec<RoadOut> {
        let mut out = Vec::new();
        let ticks = (secs / 0.004).round() as u32;
        let mut read = at(0.0);
        let mut update = 0u32;
        for n in 0..ticks {
            let t = n as f32 * 0.004;
            // A new sim update every 25 ms (on the tick that crosses it).
            if (n * 4) % 25 < 4 {
                update += 1;
                read = jitter(at(t), update);
            }
            out.push(f.tick(Some(&read), 0.004, kmh, 1.0, (t * 1000.0) as u64, s).unwrap_or_default());
        }
        out
    }

    #[test]
    fn the_high_pass_drops_a_steady_offset_and_slow_motion_and_keeps_a_step() {
        let mut h = HighPass::default();
        assert_eq!(h.step(Some(0.14), 0.025), 0.0, "the first reading starts at 0");
        for _ in 0..50 {
            h.step(Some(0.14), 0.025);
        }
        assert_eq!(h.output(), 0.0, "a steady compression: nothing");
        // A 4 cm step: a * 4 cm at once, then decaying (about 64 ms time constant).
        let a = hp_alpha(0.025);
        assert!((a - 0.718).abs() < 0.002, "{a}");
        let y0 = h.step(Some(0.18), 0.025);
        assert!((y0 - a * 0.04).abs() < 1e-6, "{y0}");
        let y1 = h.step(Some(0.18), 0.025);
        assert!((y1 - a * y0).abs() < 1e-6 && y1 < y0);
        for _ in 0..20 {
            h.step(Some(0.18), 0.025);
        }
        assert!(h.output().abs() < 1e-4, "gone after half a second: {}", h.output());
        // Body motion (1 Hz, ±3 cm) is cut down; road (10 Hz, ±3 cm) mostly passes.
        let peak = |hz: f32| {
            let mut h = HighPass::default();
            let mut m = 0.0f32;
            for n in 0..400 {
                let t = n as f32 * 0.025;
                let y = h.step(Some(0.14 + 0.03 * (std::f32::consts::TAU * hz * t).sin()), 0.025);
                if n > 200 {
                    m = m.max(y.abs());
                }
            }
            m
        };
        assert!(peak(1.0) < 0.45 * 0.03, "1 Hz: {}", peak(1.0));
        assert!(peak(10.0) > 0.7 * 0.03, "10 Hz: {}", peak(10.0));
    }

    #[test]
    fn a_lost_or_torn_reading_holds_the_last_one_and_a_wild_jump_starts_over() {
        let mut h = HighPass::default();
        h.step(Some(0.14), 0.025);
        let y = h.step(Some(0.17), 0.025);
        // Unreadable: held (the output only decays, no step back to 0 compression).
        let held = h.step(None, 0.025);
        assert!(held > 0.0 && held < y, "{held} vs {y}");
        let back = h.step(Some(0.17), 0.025);
        assert!(back > 0.0 && back < held, "the same compression again: still decaying, {back}");
        // Over 20 cm in one update: no road, the filter starts over at 0.
        assert_eq!(h.step(Some(0.5), 0.025), 0.0);
        assert_eq!(h.step(Some(f32::NAN), 0.025), 0.0, "not a number: held");
        // The reading's own test: in contact with a material.
        assert!(RoadWheel { compression: 0.14, material: 173, offroad: false }.valid());
        assert!(!RoadWheel { compression: 0.0, material: 173, offroad: false }.valid(), "lost contact");
        assert!(!RoadWheel { compression: 0.14, material: 0, offroad: false }.valid(), "torn read");
        assert!(!RoadWheel { compression: 3.0, material: 173, offroad: false }.valid());
        assert!(!RoadWheel { compression: f32::NAN, material: 173, offroad: false }.valid());
    }

    #[test]
    fn the_deadband_is_soft_and_the_limit_saturates() {
        assert_eq!(soft_deadband(0.0, DEADBAND_M), 0.0);
        assert!(soft_deadband(0.002, DEADBAND_M) < 0.0003, "asphalt jitter under the deadband: almost nothing");
        assert!((soft_deadband(2.0 * DEADBAND_M, DEADBAND_M) - DEADBAND_M).abs() < 1e-7, "meets the line at the knee");
        assert!((soft_deadband(0.04, DEADBAND_M) - (0.04 - DEADBAND_M)).abs() < 1e-7);
        assert_eq!(soft_deadband(-0.02, DEADBAND_M), -soft_deadband(0.02, DEADBAND_M));
        assert_eq!(soft_deadband(f32::NAN, DEADBAND_M), 0.0);
        let mut last = 0.0f32;
        for i in 1..=500 {
            let v = soft_deadband(i as f32 * 0.0001, DEADBAND_M);
            assert!(v >= last && v - last <= 0.0001 + 1e-7, "continuous, monotone at {i}");
            last = v;
        }
        assert_eq!(soft_limit(0.0, BUMP_MAX, BUMP_SAT_M), 0.0);
        assert!(soft_limit(1.0, BUMP_MAX, BUMP_SAT_M) <= BUMP_MAX);
        assert!(soft_limit(1.0, BUMP_MAX, BUMP_SAT_M) > 0.99 * BUMP_MAX);
        assert!((soft_limit(-0.01, BUMP_MAX, BUMP_SAT_M) + soft_limit(0.01, BUMP_MAX, BUMP_SAT_M)).abs() < 1e-7);
        assert_eq!(soft_limit(f32::INFINITY, BUMP_MAX, BUMP_SAT_M), 0.0);
    }

    #[test]
    fn a_bump_on_one_side_kicks_toward_it_and_on_both_is_a_thud() {
        let left = bump_torque(0.02, 0.0);
        let right = bump_torque(0.0, 0.02);
        assert!(left < 0.0, "left front: the rim is yanked left: {left}");
        assert!(right > 0.0, "right front: right: {right}");
        assert!((left + right).abs() < 1e-7, "{left} {right}");
        assert_eq!(bump_torque(0.02, 0.02), 0.0, "both sides equal: no torque");
        assert!(thud([0.02, 0.02, 0.0, 0.0]) > thud([0.02, 0.0, 0.0, 0.0]), "both: a bigger thud");
        assert!(thud([0.02, 0.0, 0.0, 0.0]) > 0.0);
        assert!(thud([0.0, 0.0, 0.02, 0.02]) > 0.0 && thud([0.0, 0.0, 0.02, 0.02]) < thud([0.02, 0.02, 0.0, 0.0]), "rears count less");
        assert!(thud([1.0; WHEELS]) <= THUD_MAX);
        assert_eq!(thud([0.0; WHEELS]), 0.0);
        assert!(bump_torque(0.0005, -0.0005).abs() < 0.001, "inside the deadband: about nothing");
    }

    #[test]
    fn the_bumps_fade_in_from_3_to_20_kmh() {
        assert_eq!(bump_fade(0.0), 0.0);
        assert_eq!(bump_fade(3.0), 0.0);
        assert!((bump_fade(11.5) - 0.5).abs() < 1e-6);
        assert_eq!(bump_fade(20.0), 1.0);
        assert_eq!(bump_fade(150.0), 1.0);
        assert_eq!(bump_fade(f32::NAN), 0.0);
    }

    #[test]
    fn the_surface_table_orders_asphalt_grass_dirt_undergrowth() {
        let amp = |m: u16, off: bool| surface(m, off).0;
        assert!(amp(173, false) < amp(175, false));
        assert_eq!(amp(147, false), amp(173, false));
        assert_eq!(amp(174, false), amp(173, false));
        assert!(amp(175, false) < amp(421, false));
        assert!(amp(421, false) < amp(23, true));
        assert!(amp(23, true) < amp(32, true));
        for m in [10u16, 24, 42] {
            assert_eq!(amp(m, true), amp(32, true), "{m}");
        }
        assert!(amp(32, true) < amp(21, true));
        assert_eq!(amp(21, true), 1.0, "undergrowth: the strongest");
        // Unknown: by the off-road flag.
        assert_eq!(surface(999, true), (0.75, 0.0));
        assert_eq!(surface(999, false), surface(173, false));
        // Pitches stay small offsets.
        for m in [10u16, 21, 23, 147, 173, 175, 421, 999] {
            assert!(surface(m, true).1.abs() <= 3.0);
        }
    }

    #[test]
    fn a_kerb_under_the_left_front_is_a_clear_short_kick_to_the_left() {
        let mut f = RoadFeel::default();
        let s = s();
        // 1 s rolling at 60 km/h, then the left front rides up a 4 cm kerb for 150 ms, then back down.
        let out = drive(&mut f, 2.0, 60.0, &s, |t| {
            let mut r = rest();
            if (1.0..1.15).contains(&t) {
                r[0] = w(0.18, ASPHALT, false);
            }
            r
        });
        let before = &out[..240];
        assert!(before.iter().all(|o| o.torque == 0.0), "smooth road: no torque");
        let min = out.iter().map(|o| o.torque).fold(0.0f32, f32::min);
        let max = out.iter().map(|o| o.torque).fold(0.0f32, f32::max);
        assert!(min < -0.05 && min > -0.09, "up the kerb: a clear kick left, {min}");
        assert!(max > 0.04, "back down: the other way, {max}");
        assert!(max <= BUMP_MAX && -min <= BUMP_MAX);
        // Short: gone 0.3 s after the kerb.
        assert!(out[(1.5 / 0.004) as usize..].iter().all(|o| o.torque.abs() < 0.005), "short");
        // The kick comes with a thud on the vibration channel.
        let thud = out[250..260].iter().filter_map(|o| o.texture).map(|t| t.0).fold(0.0f32, f32::max);
        let grain = out[200].texture.map_or(0.0, |t| t.0);
        assert!(thud > grain + 0.005, "{thud} vs {grain}");
        // Twice the setting, twice the kick (before the soft limit); stopped: nothing.
        let mut g = RoadFeel::default();
        let two = Settings { road_feel: 2.0, ..s.clone() };
        let out2 = drive(&mut g, 2.0, 60.0, &two, |t| {
            let mut r = rest();
            if (1.0..1.15).contains(&t) {
                r[0] = w(0.18, ASPHALT, false);
            }
            r
        });
        let min2 = out2.iter().map(|o| o.torque).fold(0.0f32, f32::min);
        assert!((min2 - 2.0 * min).abs() < 1e-5, "{min2} vs {min}");
        let mut h = RoadFeel::default();
        let stopped = drive(&mut h, 2.0, 0.0, &s, |t| {
            let mut r = rest();
            if (1.0..1.15).contains(&t) {
                r[0] = w(0.18, ASPHALT, false);
            }
            r
        });
        assert!(stopped.iter().all(|o| o.torque == 0.0 && o.texture.is_none()), "stopped: nothing");
    }

    #[test]
    fn a_right_front_bump_kicks_right_and_a_speed_bump_under_both_is_mostly_a_thud() {
        let bump = |side: &'static [usize]| {
            let mut f = RoadFeel::default();
            drive(&mut f, 1.5, 40.0, &s(), move |t| {
                let mut r = rest();
                if (1.0..1.1).contains(&t) {
                    for &i in side {
                        r[i] = w(0.17, ASPHALT, false);
                    }
                }
                r
            })
        };
        let right = bump(&[1]);
        assert!(right.iter().map(|o| o.torque).fold(0.0f32, f32::max) > 0.03);
        let first = right.iter().map(|o| o.torque).find(|t| t.abs() > 1e-3).unwrap_or(0.0);
        assert!(first > 0.0, "right first: {first}");
        let both = bump(&[0, 1]);
        assert!(both.iter().all(|o| o.torque == 0.0), "no steering torque");
        let peak = both.iter().filter_map(|o| o.texture).map(|t| t.0).fold(0.0f32, f32::max);
        assert!(peak > 0.02, "a thud: {peak}");
    }

    #[test]
    fn asphalt_like_noise_stays_quiet() {
        // ±5 mm of independent noise on every wheel at every update (white, rougher than the recorded asphalt's spectrum
        // at the same RMS): under 0.5% of full force RMS, no peak at 2%.
        let mut f = RoadFeel::default();
        let mut x = 12345u32;
        let mut rnd = move || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as f32 / (1u32 << 24) as f32 * 0.01 - 0.005
        };
        let mut sum = 0.0f32;
        let mut peak = 0.0f32;
        let n = 2000;
        for k in 0..n {
            let mut r = rest();
            for wh in r.iter_mut().flatten() {
                wh.compression += rnd();
            }
            let o = f.tick(Some(&r), 0.025, 80.0, 1.0, k * 25, &s()).unwrap_or_default();
            sum += o.torque * o.torque;
            peak = peak.max(o.torque.abs());
        }
        let rms = (sum / n as f32).sqrt();
        assert!(rms < 0.005, "{rms}");
        assert!(peak < 0.02, "{peak}");
    }

    /// The recorded drives (`road_fixture.csv`): (segment, rows of (t ms, km/h, wheels)).
    fn fixture() -> Vec<(String, Vec<(u64, f32, RoadRead)>)> {
        let mut segs: Vec<(String, Vec<(u64, f32, RoadRead)>)> = Vec::new();
        for line in include_str!("road_fixture.csv").lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let c: Vec<&str> = line.split(',').collect();
            assert_eq!(c.len(), 12, "{line}");
            let n = |i: usize| c[i].parse::<f32>().unwrap();
            let off = c[11].parse::<u32>().unwrap();
            let mut r: RoadRead = [None; WHEELS];
            for (i, wh) in r.iter_mut().enumerate() {
                let material = c[7 + i].parse::<u16>().unwrap();
                *wh = Some(RoadWheel { compression: n(3 + i) * 1e-5, material, offroad: off >> i & 1 == 1 });
            }
            let row = (c[1].parse::<u64>().unwrap(), n(2), r);
            match segs.last_mut() {
                Some((name, rows)) if name == c[0] => rows.push(row),
                _ => segs.push((c[0].to_string(), vec![row])),
            }
        }
        segs
    }

    /// Replays a recorded segment at the runtime's 4 ms tick (each tick reads the latest recorded row): the torque of
    /// every tick over 15 km/h.
    fn replay(rows: &[(u64, f32, RoadRead)], dir: f32) -> Vec<f32> {
        let mut f = RoadFeel::default();
        let s = s();
        let (t0, t1) = (rows[0].0, rows[rows.len() - 1].0);
        let mut i = 0;
        let mut out = Vec::new();
        let mut t = t0;
        while t <= t1 {
            while i + 1 < rows.len() && rows[i + 1].0 <= t {
                i += 1;
            }
            let (_, kmh, r) = &rows[i];
            let o = f.tick(Some(r), 0.004, *kmh, dir, t, &s).unwrap_or_default();
            if *kmh > 15.0 {
                out.push(o.torque);
            }
            t += 4;
        }
        out
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    #[test]
    fn recorded_asphalt_is_quiet_kerbs_are_clear_and_a_field_is_busy() {
        let segs = fixture();
        let mut asphalt = Vec::new();
        let (mut kerbs, mut field, mut grass) = (Vec::new(), Vec::new(), Vec::new());
        for (name, rows) in &segs {
            let out = replay(rows, 1.0);
            assert!(out.len() > 100, "{name}: {}", out.len());
            let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            if name.starts_with("asphalt") {
                // City asphalt (173/174/175/147), 25-57 km/h: a faint life, no buzz.
                assert!(rms(&out) < 0.005, "{name}: rms {}", rms(&out));
                assert!(peak < 0.02, "{name}: peak {peak}");
                asphalt.extend(out);
            } else if name.starts_with("kerbs") {
                kerbs = out;
            } else if name.starts_with("field") {
                field.extend(out);
            } else {
                grass.extend(out);
            }
        }
        assert!(asphalt.len() > 1000 && !kerbs.is_empty() && !field.is_empty() && !grass.is_empty());
        // Run 20: the left front rides up a kerb at 1.35 s (+5.5 cm), the right front at 1.92 s: each a clear kick
        // toward its side, well over anything on asphalt.
        let min = kerbs.iter().copied().fold(0.0f32, f32::min);
        let max = kerbs.iter().copied().fold(0.0f32, f32::max);
        assert!(min < -0.045, "left front kerb: {min}");
        assert!(max > 0.05, "right front kerb: {max}");
        assert!(-min <= BUMP_MAX && max <= BUMP_MAX);
        // A field (grass, brush, dirt; 15-45 km/h): busy, several times the asphalt; mown grass in between.
        let (a, f, g) = (rms(&asphalt), rms(&field), rms(&grass));
        assert!(f > 0.02 && f > 4.0 * a, "field {f} vs asphalt {a}");
        assert!(g > a && g < f, "grass {g}: between asphalt {a} and field {f}");
    }

    #[test]
    fn an_impact_kerb_jolt_mutes_the_bump_torque_not_the_thud() {
        let s = s();
        let run = |mute: bool| {
            let mut f = RoadFeel::default();
            let mut out = Vec::new();
            for k in 0..80u32 {
                let mut r = jitter(rest(), k);
                if (40..46).contains(&k) {
                    r[0] = w(0.18, ASPHALT, false);
                }
                if mute && k == 40 {
                    f.mute_bumps(0.06 + KERB_MUTE_AFTER_S);
                }
                out.push(f.tick(Some(&r), 0.025, 60.0, 1.0, u64::from(k) * 25, &s).unwrap_or_default());
            }
            out
        };
        let (plain, muted) = (run(false), run(true));
        assert!(plain[40].torque < -0.03, "{:?}", plain[40]);
        // Muted from the jolt for its 60 ms and 0.25 s after (12 updates of 25 ms), then as before.
        assert!(muted[40..52].iter().all(|o| o.torque == 0.0));
        assert!(muted[53..].iter().zip(&plain[53..]).all(|(m, p)| m.torque == p.torque));
        // The thud and the grain are untouched.
        assert!(muted.iter().zip(&plain).all(|(m, p)| m.texture == p.texture));
        assert!(plain[40].texture.map_or(0.0, |t| t.0) > plain[39].texture.map_or(0.0, |t| t.0));
        // Not a number: nothing; a reset clears it.
        let mut f = RoadFeel::default();
        f.mute_bumps(f32::NAN);
        f.mute_bumps(-1.0);
        assert!(!f.muted());
        f.mute_bumps(0.3);
        assert!(f.muted());
        f.reset();
        assert!(!f.muted());
    }

    #[test]
    fn reversing_turns_the_kick_round_and_creeping_gives_none() {
        let segs = fixture();
        let kerbs = &segs.iter().find(|(n, _)| n.starts_with("kerbs")).expect("kerbs").1;
        let fwd = replay(kerbs, 1.0);
        let back = replay(kerbs, -1.0);
        assert_eq!(fwd.len(), back.len());
        assert!(fwd.iter().zip(&back).all(|(a, b)| (a + b).abs() < 1e-6), "the same kicks, the other way");
        assert!(back.iter().copied().fold(0.0f32, f32::max) > 0.045, "left front kerb backwards: to the right");
        assert!(replay(kerbs, 0.0).iter().all(|t| *t == 0.0), "no direction: no kick");
        // The thud stays whatever the direction.
        let thud = |dir: f32| {
            let mut f = RoadFeel::default();
            let mut m = 0.0f32;
            for (k, (t, kmh, r)) in kerbs.iter().enumerate() {
                let o = f.tick(Some(r), 0.025, *kmh, dir, *t + k as u64, &s()).unwrap_or_default();
                m = m.max(o.texture.map_or(0.0, |x| x.0));
            }
            m
        };
        assert!(thud(0.0) > 0.0 && (thud(0.0) - thud(1.0)).abs() < 1e-6 && (thud(-1.0) - thud(1.0)).abs() < 1e-6);
    }

    #[test]
    fn torn_and_lost_readings_make_no_kick() {
        let mut f = RoadFeel::default();
        // Rolling, then the left front reads 0 compression (lost contact) or material 0 (torn) for a few updates.
        let out = drive(&mut f, 2.0, 60.0, &s(), |t| {
            let mut r = rest();
            if (1.0..1.1).contains(&t) {
                r[0] = w(0.0, ASPHALT, false);
            }
            if (1.4..1.5).contains(&t) {
                r[1] = w(0.9, 0, false);
            }
            r
        });
        assert!(out.iter().all(|o| o.torque.abs() < 1e-3), "held: no spike");
        // A wheel pointer missing (None) is held the same way; no wheels at all: still no panic, no torque.
        let mut g = RoadFeel::default();
        let none: RoadRead = [None; WHEELS];
        for k in 0..100u64 {
            let o = g.tick(Some(&none), 0.004, 60.0, 1.0, k * 4, &s());
            assert_eq!(o.map(|o| o.torque), Some(0.0));
            assert_eq!(o.and_then(|o| o.texture), None, "no wheel in contact: no grain");
        }
    }

    #[test]
    fn road_feel_0_or_nothing_read_gives_nothing() {
        let mut f = RoadFeel::default();
        let off = Settings { road_feel: 0.0, ..s() };
        for k in 0..100u64 {
            let mut r = rest();
            r[0] = w(0.14 + (k % 2) as f32 * 0.04, ASPHALT, false);
            assert_eq!(f.tick(Some(&r), 0.025, 60.0, 1.0, k * 25, &off), None);
        }
        assert_eq!(f.tick(None, 0.025, 60.0, 1.0, 0, &s()), None, "nothing read");
        assert_eq!(strength(&Settings { road_feel: f32::NAN, ..s() }), 0.0);
        assert_eq!(strength(&Settings { road_feel: 5.0, ..s() }), 2.0);
    }

    #[test]
    fn a_stall_holds_nothing() {
        let mut f = RoadFeel::default();
        let s = s();
        for k in 0..40u32 {
            f.tick(Some(&jitter(rest(), k)), 0.025, 60.0, 1.0, u64::from(k) * 25, &s);
        }
        let mut r = rest();
        // A kick, then the sim stops updating (the same bits for 0.2 s): the torque goes to 0.
        r[0] = w(0.18, ASPHALT, false);
        let kick = f.tick(Some(&r), 0.025, 60.0, 1.0, 1000, &s).unwrap_or_default();
        assert!(kick.torque < -0.03, "{kick:?}");
        let mut last = kick;
        for k in 0..50u64 {
            last = f.tick(Some(&r), 0.004, 60.0, 1.0, 1000 + k * 4, &s).unwrap_or_default();
        }
        assert_eq!(last.torque, 0.0);
        // It resumes without a spike from the old compression.
        r[0] = w(0.14, ASPHALT, false);
        assert_eq!(f.tick(Some(&r), 0.025, 60.0, 1.0, 1300, &s).map(|o| o.torque), Some(0.0));
    }

    #[test]
    fn the_grain_is_light_on_asphalt_stronger_off_road_and_follows_its_settings() {
        let grain = |r: RoadRead, s: &Settings, kmh: f32| {
            let mut f = RoadFeel::default();
            let mut o = RoadOut::default();
            for _ in 0..20 {
                o = f.tick(Some(&r), 0.025, kmh, 1.0, 0, s).unwrap_or_default();
            }
            o.texture.map_or(0.0, |t| t.0)
        };
        let full = Settings { surface_feel: 100, ..s() };
        let on = |m: u16, off: bool| {
            let mut r = rest();
            for wh in r.iter_mut().flatten() {
                (wh.material, wh.offroad) = (m, off);
            }
            r
        };
        let asphalt = grain(on(173, false), &full, 60.0);
        let grass = grain(on(23, true), &full, 60.0);
        let dirt = grain(on(32, true), &full, 60.0);
        let under = grain(on(21, true), &full, 60.0);
        assert!(asphalt > 0.0 && asphalt < 0.15 * TEXTURE_MAX, "light: {asphalt}");
        assert!(asphalt < grass && grass < dirt && dirt < under, "{asphalt} {grass} {dirt} {under}");
        assert!(under <= TEXTURE_MAX + 1e-6);
        // road_feel scales the asphalt grain (new), not the off-road one (surface_feel's).
        let double = Settings { road_feel: 2.0, ..full.clone() };
        assert!((grain(on(173, false), &double, 60.0) - 2.0 * asphalt).abs() < 1e-6);
        assert_eq!(grain(on(23, true), &double, 60.0), grass);
        // surface_feel scales them all; 0: none (the thud only).
        let half = Settings { surface_feel: 50, ..full.clone() };
        assert!((grain(on(32, true), &half, 60.0) - dirt / 2.0).abs() < 1e-6);
        assert_eq!(grain(on(32, true), &Settings { surface_feel: 0, ..full.clone() }, 60.0), 0.0);
        // Speed: none when stopped, more with speed up to 50 km/h.
        assert_eq!(grain(on(32, true), &full, 0.0), 0.0);
        assert!(grain(on(32, true), &full, 20.0) < dirt);
        // One front wheel on grass is enough: the roughest surface wins; a rear counts less.
        let mut mixed = rest();
        mixed[1] = w(0.14, 23, true);
        assert_eq!(grain(mixed, &full, 60.0), grass);
        let mut rear = rest();
        rear[3] = w(0.12, 21, true);
        let r = grain(rear, &full, 60.0);
        assert!((r - under * REAR_GRAIN).abs() < 1e-6, "{r} vs {under}");
        // A wheel in the air gives none.
        let mut air = on(21, true);
        for wh in air.iter_mut().flatten() {
            wh.compression = 0.0;
        }
        assert_eq!(grain(air, &full, 60.0), 0.0);
        // The pitch stays in the texture's range and rises with speed.
        let mut f = RoadFeel::default();
        let hz = |f: &mut RoadFeel, kmh| f.tick(Some(&on(173, false)), 0.025, kmh, 1.0, 0, &full).and_then(|o| o.texture).map_or(0.0, |t| t.1);
        let (slow, fast) = (hz(&mut f, 20.0), hz(&mut f, 120.0));
        assert!(slow >= TEXTURE_HZ.0 && fast <= TEXTURE_HZ.1 && fast > slow, "{slow} {fast}");
    }
}
