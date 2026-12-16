//! Phase-2 force feedback from the tyres, the surface and tyre damage (research-run18.md): the per-wheel signals the
//! seat poller reads every 50 ms, their filtering, and the effect maths. Pure: no I/O, no game knowledge beyond the
//! meaning of the signals.
//!
//! Wheel map (run 18): w0 = FL, w1 = FR, w2 = RL, w3 = RR. vlat > 0 = to the right (wheel frame), vlong > 0 =
//! forward; slip angle α = atan2(vlat, |vlong|).

use crate::settings::Settings;

/// The wheels read: FL, FR, RL, RR.
pub const WHEELS: usize = 4;
/// Their names, in index order.
pub const NAMES: [&str; WHEELS] = ["FL", "FR", "RL", "RR"];

/// The loads' (and the slip angles') low-pass time constant (s): the 5-20 Hz samples carry the suspension bounce.
pub const LOAD_TAU_S: f32 = 0.15;
/// The static front-axle load estimate: a slow average of the front load (s).
pub const STATIC_TAU_S: f32 = 5.0;
/// A wheel rolling slower than this (m/s) gives no slip angle and no slip ratio (garbage near a standstill).
pub const MIN_VLONG: f32 = 1.0;
/// A flat tyre: W+0x12d0 under this (1.0 intact, 0.0 burst).
pub const FLAT_BELOW: f32 = 0.5;

/// Self-aligning torque: the curve peaks at this front slip angle (degrees; run 18 has no estimate: 7).
pub const SAT_PEAK_DEG: f32 = 7.0;
/// Past the peak it falls toward this share of the peak (the wheel goes light when the fronts slide).
pub const SAT_FLOOR: f32 = 0.3;
/// The aligning torque at the peak, static load, `tyre_feel = 100`: this share of the wheel's full force (about 10%
/// at the default `tyre_feel = 60`).
pub const SAT_MAX: f32 = 0.17;
/// The front slip angle passes through a soft deadband of this many degrees first (the ±2° noise on straights).
pub const ALPHA_DEADBAND_DEG: f32 = 1.0;
/// The fronts must roll forward faster than this (m/s, mean of the front axle) for the aligning torque and the
/// spring hand-over: reversing, atan2(vlat, |vlong|) would turn them anti-centring.
pub const FORWARD_MIN_VLONG: f32 = 1.5;
/// The steady tyre forces ease in and out over this long (s): reversing, a stale or a dropped state.
pub const RAMP_S: f32 = 0.3;
/// The front load ratio (to static) is capped here (hard braking reads 1.3-1.5).
pub const LOAD_RATIO_MAX: f32 = 1.6;
/// At full blend (`tyre_feel = 100`, full speed) the speed spring keeps this share; the aligning torque does the rest.
pub const SPRING_KEEP: f32 = 0.4;
/// The tyre effects fade in from 0 at this speed (km/h) to full at [`FADE_FULL_KMH`].
pub const FADE_FROM_KMH: f32 = 5.0;
pub const FADE_FULL_KMH: f32 = 30.0;

/// Surface texture (off-road): up to this share of the full force (`surface_feel = 100`), reached at
/// [`TEXTURE_FULL_KMH`]; its frequency from [`TEXTURE_HZ`].0 standing to .1 at [`TEXTURE_HZ_FULL_KMH`].
pub const TEXTURE_MAX: f32 = 0.06;
pub const TEXTURE_FULL_KMH: f32 = 50.0;
pub const TEXTURE_HZ: (f32, f32) = (8.0, 25.0);
pub const TEXTURE_HZ_FULL_KMH: f32 = 100.0;
/// The texture's random jitter changes every this many game ms.
pub const JITTER_MS: u64 = 60;

/// A front flat pulls toward its side at this share of the full force (`damage_feel = 100`, full speed).
pub const FLAT_PULL: f32 = 0.08;
/// Any flat vibrates at the wheel's rotation frequency (clamped to [`FLAT_HZ`]) at this share.
pub const FLAT_VIB: f32 = 0.04;
pub const FLAT_HZ: (f32, f32) = (2.0, 20.0);

/// Wet road: at full wetness (`weather_feel = 100`) the aligning torque loses this share of itself (a lighter wheel).
pub const WET_LIGHTEN: f32 = 0.35;
/// Water over this depth (m) at a wheel counts; its drag is full from [`WATER_FULL_M`].
pub const WATER_MIN_M: f32 = 0.05;
pub const WATER_FULL_M: f32 = 0.30;
/// One front wheel in a puddle or in water pulls toward its side at this share (`weather_feel = 100`, full speed).
pub const SPLASH_PULL: f32 = 0.10;
/// Any wheel in a puddle or in water vibrates at this share and frequency.
pub const SPLASH_VIB: f32 = 0.06;
pub const SPLASH_HZ: f32 = 14.0;
/// A torn-off front wheel pulls toward its side at this share (`damage_feel = 100`, full speed); any torn-off wheel
/// vibrates at this share and frequency.
pub const GONE_PULL: f32 = 0.22;
pub const GONE_VIB: f32 = 0.08;
pub const GONE_HZ: f32 = 6.0;

/// Wheelspin: a wheel's slip ratio from this, or the burnout bits.
pub const SPIN_SLIPK: f32 = 2.0;
/// Its rumble: this share of the full force × `rumble`, at this period.
pub const SPIN_SHARE: f32 = 0.2;
pub const SPIN_PERIOD_US: u32 = 40_000;
/// Oversteer (logged): the rears' slip angle past the fronts' by this much (degrees).
pub const OVERSTEER_DEG: f32 = 4.0;

/// One wheel as read (guarded reads; the wheel is `None` when a core field is unreadable).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelRead {
    /// In contact (Y+0x1428+i).
    pub on: bool,
    /// Load (N, W+0xbbc); filtered in a [`TyreState`].
    pub load: f32,
    /// Contact-patch velocities (m/s, W+0xb90 / W+0xb94), wheel frame: vlat > 0 right, vlong > 0 forward.
    pub vlat: f32,
    pub vlong: f32,
    /// Longitudinal slip ratio (W+0xb64): -1 locked, up to 10 spinning.
    pub slipk: f32,
    /// Tyre integrity (W+0x12d0): 1.0 intact, 0.0 burst.
    pub integrity: f32,
    /// On a soft/off-road surface (W+0x13c = 1) and the material id (W+0x128, u16).
    pub offroad: bool,
    pub material: u16,
    /// Rotation (rad/s, W+0x14) and radius (m, W+0x1290).
    pub omega: f32,
    pub radius: f32,
    /// Depth of the sea, a lake or a river at the wheel (m, W+0x13d8); 0 dry.
    pub water_m: f32,
    /// The wheel stands in a rain puddle (W+0x139c).
    pub puddle: bool,
    /// The wheel is torn off.
    pub gone: bool,
}

impl WheelRead {
    pub fn flat(&self) -> bool {
        self.integrity < FLAT_BELOW
    }

    /// How much water the wheel runs through, 0..1: a puddle is full, open water grows with its depth.
    pub fn splash(&self) -> f32 {
        if self.gone {
            return 0.0;
        }
        if self.water_m.is_finite() && self.water_m > WATER_MIN_M {
            (self.water_m / WATER_FULL_M).min(1.0)
        } else if self.puddle && self.on {
            1.0
        } else {
            0.0
        }
    }
}

/// One poll's raw reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TyreSample {
    pub wheels: [Option<WheelRead>; WHEELS],
    /// W+0x1190 bit 2 or 3 on any wheel (the game's burnout state).
    pub burnout: bool,
}

/// The filtered state published to the runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TyreState {
    /// As read, the loads low-passed.
    pub wheels: [Option<WheelRead>; WHEELS],
    pub burnout: bool,
    /// How wet the road is (0 dry .. 1), from the game's weather.
    pub wetness: f32,
    /// The fronts' and rears' slip angles (degrees, load-weighted, low-passed); None with no wheel rolling.
    pub alpha_f_deg: Option<f32>,
    pub alpha_r_deg: Option<f32>,
    /// The static front-axle load estimate (N); 0 while unknown.
    pub static_front_n: f32,
}

impl TyreState {
    /// The speed (km/h): the mean |vlong| of the wheels read.
    pub fn speed_kmh(&self) -> f32 {
        let (n, sum) = self
            .wheels
            .iter()
            .flatten()
            .filter(|w| w.vlong.is_finite())
            .fold((0u32, 0.0f32), |(n, s), w| (n + 1, s + w.vlong.abs()));
        if n == 0 {
            0.0
        } else {
            sum / n as f32 * 3.6
        }
    }

    /// The front-axle load against its static estimate (0 airborne), capped at [`LOAD_RATIO_MAX`]; 1 while unknown.
    pub fn front_load_ratio(&self) -> f32 {
        if !(self.static_front_n.is_finite() && self.static_front_n > 0.0) {
            return 1.0;
        }
        let front: f32 =
            self.wheels[..2].iter().flatten().filter(|w| w.on && w.load.is_finite()).map(|w| w.load.max(0.0)).sum();
        (front / self.static_front_n).clamp(0.0, LOAD_RATIO_MAX)
    }

    /// The material of the first wheel in contact on an off-road surface; None on road.
    pub fn offroad(&self) -> Option<u16> {
        self.wheels.iter().flatten().find(|w| w.on && w.offroad).map(|w| w.material)
    }

    /// Which tyres are flat.
    pub fn flats(&self) -> [bool; WHEELS] {
        let mut out = [false; WHEELS];
        for (o, w) in out.iter_mut().zip(self.wheels.iter()) {
            *o = w.is_some_and(|w| w.flat());
        }
        out
    }

    /// Wheelspin: a wheel rolling faster than [`MIN_VLONG`] with a slip ratio of [`SPIN_SLIPK`] or more, or the
    /// burnout bits.
    pub fn spinning(&self) -> bool {
        self.burnout || self.wheels.iter().flatten().any(|w| w.vlong.abs() > MIN_VLONG && w.slipk >= SPIN_SLIPK)
    }

    /// The rears slide more than the fronts by [`OVERSTEER_DEG`].
    pub fn oversteer(&self) -> bool {
        match (self.alpha_f_deg, self.alpha_r_deg) {
            (Some(f), Some(r)) => r.abs() - f.abs() > OVERSTEER_DEG,
            _ => false,
        }
    }
}

impl TyreState {
    /// The front axle rolls forward: the mean vlong of the readable fronts is over [`FORWARD_MIN_VLONG`].
    pub fn forward(&self) -> bool {
        let (n, sum) = self.wheels[..2]
            .iter()
            .flatten()
            .filter(|w| w.vlong.is_finite())
            .fold((0u32, 0.0f32), |(n, s), w| (n + 1, s + w.vlong));
        n > 0 && sum / n as f32 > FORWARD_MIN_VLONG
    }

    /// The direction of travel of the front axle: +1 forward ([`forward`](Self::forward)), -1 reversing (the mean vlong
    /// of the readable fronts under -[`FORWARD_MIN_VLONG`]), 0 creeping or no front read.
    pub fn direction(&self) -> f32 {
        let (n, sum) = self.wheels[..2]
            .iter()
            .flatten()
            .filter(|w| w.vlong.is_finite())
            .fold((0u32, 0.0f32), |(n, s), w| (n + 1, s + w.vlong));
        if n == 0 {
            return 0.0;
        }
        let v = sum / n as f32;
        if v > FORWARD_MIN_VLONG {
            1.0
        } else if v < -FORWARD_MIN_VLONG {
            -1.0
        } else {
            0.0
        }
    }
}

/// The steady part of the tyre effects: the spring hand-over, the aligning torque and the flat pull.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steady {
    pub blend: f32,
    pub sat: f32,
    pub pull: f32,
}

/// What the force feedback gets from the tyres: the state, the game's clock (ms, slowed in slow motion), the game's
/// time factor (1 normal, under 1 in slow motion: the vibrations slow down with it), and the steady forces as eased
/// by a [`TyreRamp`] (None: as `state` gives them, at once).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TyreFeel {
    pub state: TyreState,
    pub game_ms: u64,
    pub time_factor: f32,
    pub steady: Option<Steady>,
}

/// Eases the steady tyre forces in and out over [`RAMP_S`]: while the state is live (driving forward) they follow
/// it with the weight ramping up to 1; when it stops (reversing, stale, dropped) the last live values fade to 0.
#[derive(Clone, Copy, Debug, Default)]
pub struct TyreRamp {
    w: f32,
    held: Steady,
}

impl TyreRamp {
    /// One tick, `dt_s` after the last: `live` the steady forces now (None: not live).
    pub fn step(&mut self, live: Option<Steady>, dt_s: f32) -> Steady {
        let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 1.0) } else { 0.0 };
        let up = match live {
            Some(l) => {
                self.held = l;
                true
            }
            None => false,
        };
        let step = dt / RAMP_S;
        self.w = if up { (self.w + step).min(1.0) } else { (self.w - step).max(0.0) };
        Steady { blend: self.held.blend * self.w, sat: self.held.sat * self.w, pull: self.held.pull * self.w }
    }

    /// Still easing out (or live): the forces are not 0 yet.
    pub fn active(&self) -> bool {
        self.w > 0.0
    }

    pub fn reset(&mut self) {
        *self = TyreRamp::default();
    }
}

/// The soft deadband on a slip angle (degrees): 0 at 0, quadratic up to 2 × [`ALPHA_DEADBAND_DEG`], then the angle
/// less the deadband (continuous with its slope: no step).
pub fn deadband(alpha_deg: f32) -> f32 {
    if !alpha_deg.is_finite() {
        return 0.0;
    }
    let m = alpha_deg.abs();
    let knee = 2.0 * ALPHA_DEADBAND_DEG;
    let out = if m < knee { m * m / (2.0 * knee) } else { m - ALPHA_DEADBAND_DEG };
    out.copysign(alpha_deg)
}

/// A car rolling straight at `kmh` on road, static loads (1955 kg, front 45%), fronts at the slip angle `alpha_f`
/// (degrees), intact tyres (for the tests here and in `ffb`).
#[cfg(test)]
pub(crate) fn test_state(kmh: f32, alpha_f: f32) -> TyreState {
    let v = kmh / 3.6;
    let lat = v * alpha_f.to_radians().tan();
    let w = |load: f32, vlat: f32| WheelRead {
        on: true,
        load,
        vlat,
        vlong: v,
        slipk: 0.0,
        integrity: 1.0,
        offroad: false,
        material: 0xad,
        omega: v / 0.3925,
        radius: 0.3925,
        ..WheelRead::default()
    };
    TyreState {
        wheels: [Some(w(4350.0, lat)), Some(w(4350.0, lat)), Some(w(5250.0, 0.0)), Some(w(5250.0, 0.0))],
        burnout: false,
        wetness: 0.0,
        alpha_f_deg: Some(alpha_f),
        alpha_r_deg: Some(0.0),
        static_front_n: 8700.0,
    }
}

/// `x` low-passed toward `target` over `dt_s` with time constant `tau_s` (the first value as is).
pub fn low_pass(prev: Option<f32>, target: f32, dt_s: f32, tau_s: f32) -> f32 {
    let Some(p) = prev.filter(|p| p.is_finite()) else { return target };
    if !target.is_finite() {
        return p;
    }
    if !(tau_s > 0.0) {
        return target;
    }
    // A long gap counts as one second at most; a negative or NaN one as none.
    let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 1.0) } else { 0.0 };
    p + (target - p) * (1.0 - (-dt / tau_s).exp())
}

/// The load-weighted slip angle (degrees) of the wheels in contact rolling faster than [`MIN_VLONG`].
fn axle_alpha(wheels: &[Option<WheelRead>]) -> Option<f32> {
    let (mut num, mut den) = (0.0f32, 0.0f32);
    for w in wheels.iter().flatten() {
        if !w.on || !(w.vlong.abs() > MIN_VLONG) || !w.vlat.is_finite() {
            continue;
        }
        let a = w.vlat.atan2(w.vlong.abs()).to_degrees();
        let weight = w.load.max(0.0);
        if a.is_finite() && weight > 0.0 {
            num += a * weight;
            den += weight;
        }
    }
    (den > 0.0).then(|| num / den)
}

/// The filters across polls (one vehicle).
#[derive(Clone, Copy, Debug, Default)]
pub struct TyreFilter {
    loads: [Option<f32>; WHEELS],
    alpha_f: Option<f32>,
    alpha_r: Option<f32>,
    static_front: Option<f32>,
}

impl TyreFilter {
    /// One poll, `dt_s` after the last.
    pub fn feed(&mut self, raw: &TyreSample, dt_s: f32) -> TyreState {
        let mut wheels = raw.wheels;
        for (w, last) in wheels.iter_mut().zip(self.loads.iter_mut()) {
            match w {
                Some(w) => {
                    let load = if w.load.is_finite() { w.load.max(0.0) } else { 0.0 };
                    let f = low_pass(*last, load, dt_s, LOAD_TAU_S);
                    *last = Some(f);
                    w.load = f;
                }
                None => *last = None,
            }
        }
        let (front, rear) = wheels.split_at(2);
        self.alpha_f = axle_alpha(front).map(|a| low_pass(self.alpha_f, a, dt_s, LOAD_TAU_S));
        self.alpha_r = axle_alpha(rear).map(|a| low_pass(self.alpha_r, a, dt_s, LOAD_TAU_S));
        // The static front load: a slow average of the front sum while both fronts are on the ground.
        if let [Some(l), Some(r), ..] = wheels {
            let sum = l.load + r.load;
            if l.on && r.on && sum > 0.0 {
                self.static_front = Some(low_pass(self.static_front, sum, dt_s, STATIC_TAU_S));
            }
        }
        TyreState {
            wheels,
            burnout: raw.burnout,
            wetness: 0.0,
            alpha_f_deg: self.alpha_f,
            alpha_r_deg: self.alpha_r,
            static_front_n: self.static_front.unwrap_or(0.0),
        }
    }
}

/// The aligning-torque curve for a front slip angle (degrees): odd, sin(2·atan(α/α_peak)) up to the peak (1.0 at
/// [`SAT_PEAK_DEG`]), then falling toward [`SAT_FLOOR`]. + for α > 0 (the patch sliding right): it pushes the wheel
/// right, back toward the centre.
pub fn sat_curve(alpha_deg: f32) -> f32 {
    if !alpha_deg.is_finite() || alpha_deg == 0.0 {
        return 0.0;
    }
    let x = alpha_deg.abs() / SAT_PEAK_DEG;
    let m = if x <= 1.0 {
        // sin(2·atan(x)) = 2x / (1 + x²).
        2.0 * x / (1.0 + x * x)
    } else if x < 1e4 {
        // The same shape on x², from 1 at the peak down toward the floor.
        let y = x * x;
        SAT_FLOOR + (1.0 - SAT_FLOOR) * (2.0 * y / (1.0 + y * y))
    } else {
        SAT_FLOOR
    };
    m.copysign(alpha_deg)
}

/// 0 at [`FADE_FROM_KMH`] and below, 1 at [`FADE_FULL_KMH`] and above, linear between.
pub fn speed_fade(kmh: f32) -> f32 {
    if !kmh.is_finite() {
        return 0.0;
    }
    ((kmh - FADE_FROM_KMH) / (FADE_FULL_KMH - FADE_FROM_KMH)).clamp(0.0, 1.0)
}

/// A 32-bit mix (the material's "random" character).
pub fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// A mixed word as 0..1.
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// A 0..100 setting as 0..1.
fn pct(v: u32) -> f32 {
    v.min(100) as f32 / 100.0
}

/// The off-road texture for `material` at `kmh`, `game_ms` on the game's clock: (share of full force, Hz). Up to
/// [`TEXTURE_MAX`] × `surface_feel` from [`TEXTURE_FULL_KMH`]; each material has its own strength (70-100%) and
/// pitch (±2 Hz), and the strength jitters (85-100%) every [`JITTER_MS`] of game time.
pub fn texture(kmh: f32, material: u16, game_ms: u64, surface_feel: u32) -> (f32, f32) {
    let h = mix(u32::from(material));
    let mat_amp = 0.7 + 0.3 * unit(h);
    let mat_hz = (unit(mix(h ^ 0x9e37_79b9)) - 0.5) * 4.0;
    shaped_texture(kmh, material, mat_amp, mat_hz, game_ms, surface_feel)
}

/// The texture for `material` at `kmh` with its strength `mat_amp` (share of [`TEXTURE_MAX`]) and pitch offset
/// `mat_hz` given: [`texture`] keys them on a hash of the material, the road feel (`crate::road`) on a table. The
/// same speed curve, jitter and frequency range.
pub fn shaped_texture(kmh: f32, material: u16, mat_amp: f32, mat_hz: f32, game_ms: u64, surface_feel: u32) -> (f32, f32) {
    let kmh = if kmh.is_finite() { kmh.max(0.0) } else { 0.0 };
    let h = mix(u32::from(material));
    let step = game_ms / JITTER_MS;
    let jitter = 0.85 + 0.15 * unit(mix(h ^ (step as u32).wrapping_mul(0x85eb_ca6b) ^ (step >> 32) as u32));
    let amp = pct(surface_feel) * TEXTURE_MAX * (kmh / TEXTURE_FULL_KMH).min(1.0) * mat_amp * jitter;
    let hz = TEXTURE_HZ.0 + (TEXTURE_HZ.1 - TEXTURE_HZ.0) * (kmh / TEXTURE_HZ_FULL_KMH).min(1.0) + mat_hz;
    (amp, hz.clamp(TEXTURE_HZ.0, TEXTURE_HZ.1))
}

/// The steady pull of front flats (share of full force, + right): toward the flat side.
pub fn flat_pull(flats: [bool; WHEELS], fade: f32, damage_feel: u32) -> f32 {
    let side = match (flats[0], flats[1]) {
        (true, false) => -1.0,
        (false, true) => 1.0,
        _ => return 0.0,
    };
    let fade = if fade.is_finite() { fade.clamp(0.0, 1.0) } else { 0.0 };
    side * FLAT_PULL * pct(damage_feel) * fade
}

/// The steady pull of water and of a torn-off wheel at the front (share of full force, + right): toward the side
/// that drags more.
pub fn drag_pull(t: &TyreState, fade: f32, s: &Settings) -> f32 {
    let fade = if fade.is_finite() { fade.clamp(0.0, 1.0) } else { 0.0 };
    let of = |f: &dyn Fn(&WheelRead) -> f32| t.wheels[1].as_ref().map_or(0.0, f) - t.wheels[0].as_ref().map_or(0.0, f);
    let water = of(&WheelRead::splash) * SPLASH_PULL * pct(s.weather_feel);
    let gone = of(&|w: &WheelRead| f32::from(u8::from(w.gone))) * GONE_PULL * pct(s.damage_feel);
    (water + gone) * fade
}

/// The rotation frequency (Hz) of a wheel turning at `omega` rad/s, clamped to [`FLAT_HZ`].
pub fn rotation_hz(omega: f32) -> f32 {
    if !omega.is_finite() {
        return FLAT_HZ.0;
    }
    (omega.abs() / std::f32::consts::TAU).clamp(FLAT_HZ.0, FLAT_HZ.1)
}

/// What the tyres add this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TyreOut {
    /// The share of the speed spring handed over to the aligning torque (0..1).
    pub blend: f32,
    /// The aligning torque and the flat pull (share of full force, + right, before the device's direction).
    pub sat: f32,
    pub pull: f32,
    /// Off-road texture and flat vibration: (share of full force, Hz in game time).
    pub texture: Option<(f32, f32)>,
    pub flat_vib: Option<(f32, f32)>,
    /// Wheelspin or burnout (with `damage_feel` > 0).
    pub spin: bool,
}

impl TyreOut {
    pub fn steady(&self) -> Steady {
        Steady { blend: self.blend, sat: self.sat, pull: self.pull }
    }
}

/// The tyre effects for `t` at `game_ms` (the game's clock) with `s`'s `tyre_feel`, `surface_feel` and
/// `damage_feel`.
pub fn effects(t: &TyreState, game_ms: u64, s: &Settings) -> TyreOut {
    let kmh = t.speed_kmh();
    let fade = speed_fade(kmh);
    // The aligning torque fades in with speed, as the spring hands over to it, weighted by tyre_feel; the
    // fronts' sign is kept as it comes (in oversteer it points toward the slide: the counter-steer cue). Only while
    // the fronts roll forward: reversing, the slip angle's sign would make it anti-centring.
    let forward = t.forward();
    let blend = if forward { fade * pct(s.tyre_feel) } else { 0.0 };
    let sat = match t.alpha_f_deg {
        Some(a) if blend > 0.0 => blend * SAT_MAX * sat_curve(deadband(a)) * t.front_load_ratio(),
        _ => 0.0,
    };
    let wet = if t.wetness.is_finite() { t.wetness.clamp(0.0, 1.0) * pct(s.weather_feel) } else { 0.0 };
    let sat = sat * (1.0 - WET_LIGHTEN * wet);
    let texture = t
        .offroad()
        .filter(|_| s.surface_feel > 0)
        .map(|m| texture(kmh, m, game_ms, s.surface_feel))
        .filter(|&(a, _)| a > 0.0);
    let pull = if forward { flat_pull(t.flats(), fade, s.damage_feel) + drag_pull(t, fade, s) } else { 0.0 };
    let vib = FLAT_VIB * pct(s.damage_feel) * fade;
    let flat_vib = t
        .wheels
        .iter()
        .flatten()
        .find(|w| w.flat())
        .filter(|_| vib > 0.0)
        .map(|w| (vib, rotation_hz(w.omega)));
    // One vibration on the channel: the strongest of a flat, a torn-off wheel and the water.
    let splash = t.wheels.iter().flatten().map(WheelRead::splash).fold(0.0f32, f32::max);
    let gone = t.wheels.iter().flatten().any(|w| w.gone);
    let others = [
        (SPLASH_VIB * pct(s.weather_feel) * fade * splash, SPLASH_HZ),
        (if gone { GONE_VIB * pct(s.damage_feel) * fade } else { 0.0 }, GONE_HZ),
    ];
    let flat_vib = others
        .into_iter()
        .filter(|&(a, _)| a > 0.0)
        .chain(flat_vib)
        .max_by(|a, b| a.0.total_cmp(&b.0));
    TyreOut { blend, sat, pull, texture, flat_vib, spin: s.damage_feel > 0 && t.spinning() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weather(f: impl FnOnce(&mut TyreState)) -> TyreOut {
        let mut t = test_state(80.0, 5.0);
        f(&mut t);
        effects(&t, 0, &Settings { weather_feel: 100, damage_feel: 100, ..Settings::default() })
    }

    #[test]
    fn a_wet_road_makes_the_aligning_torque_lighter() {
        let dry = weather(|_| {});
        let wet = weather(|t| t.wetness = 1.0);
        assert!(dry.sat > 0.0);
        assert!((wet.sat / dry.sat - (1.0 - WET_LIGHTEN)).abs() < 1e-4);
        assert_eq!(weather(|t| t.wetness = f32::NAN).sat, dry.sat);
    }

    #[test]
    fn a_puddle_under_one_front_wheel_pulls_to_its_side_and_under_both_does_not() {
        let puddle = |i: &'static [usize]| {
            weather(|t| {
                for &i in i {
                    t.wheels[i].as_mut().unwrap().puddle = true;
                }
            })
        };
        assert!((puddle(&[0]).pull + SPLASH_PULL).abs() < 1e-6);
        assert!((puddle(&[1]).pull - SPLASH_PULL).abs() < 1e-6);
        assert_eq!(puddle(&[0, 1]).pull, 0.0);
        assert_eq!(puddle(&[2]).pull, 0.0);
        assert_eq!(puddle(&[2]).flat_vib, Some((SPLASH_VIB, SPLASH_HZ)));
        assert_eq!(puddle(&[]).flat_vib, None);
    }

    #[test]
    fn water_drags_with_its_depth() {
        let at = |m: f32| weather(|t| t.wheels[1].as_mut().unwrap().water_m = m).pull;
        assert_eq!(at(0.02), 0.0);
        assert!((at(0.15) - SPLASH_PULL / 2.0).abs() < 1e-6);
        assert!((at(2.0) - SPLASH_PULL).abs() < 1e-6);
    }

    #[test]
    fn weather_feel_0_leaves_dry_behaviour() {
        let mut t = test_state(80.0, 5.0);
        let s = Settings { weather_feel: 0, ..Settings::default() };
        let dry = effects(&t, 0, &s);
        t.wetness = 1.0;
        t.wheels[0].as_mut().unwrap().puddle = true;
        t.wheels[1].as_mut().unwrap().water_m = 1.0;
        assert_eq!(effects(&t, 0, &s), dry);
    }

    #[test]
    fn a_torn_off_front_wheel_pulls_hard_to_its_side_and_a_rear_one_only_shakes() {
        let front = weather(|t| t.wheels[0].as_mut().unwrap().gone = true);
        assert!((front.pull + GONE_PULL).abs() < 1e-6);
        assert_eq!(front.flat_vib, Some((GONE_VIB, GONE_HZ)));
        let rear = weather(|t| t.wheels[3].as_mut().unwrap().gone = true);
        assert_eq!(rear.pull, 0.0);
        assert_eq!(rear.flat_vib, Some((GONE_VIB, GONE_HZ)));
    }

    fn wheel(load: f32, vlat: f32, vlong: f32) -> WheelRead {
        WheelRead {
            water_m: 0.0,
            puddle: false,
            gone: false,
            on: true,
            load,
            vlat,
            vlong,
            slipk: 0.0,
            integrity: 1.0,
            offroad: false,
            material: 0xad,
            omega: vlong / 0.3925,
            radius: 0.3925,
        }
    }

    fn state(kmh: f32, alpha_f: f32) -> TyreState {
        test_state(kmh, alpha_f)
    }

    #[test]
    fn the_sat_curve_is_odd_peaks_at_7_degrees_and_falls_to_30_percent() {
        assert_eq!(sat_curve(0.0), 0.0);
        for a in [0.5f32, 3.0, 7.0, 15.0, 40.0, 85.0] {
            assert!(sat_curve(a) > 0.0, "{a}: right slip pushes right (toward the centre)");
            assert_eq!(sat_curve(-a), -sat_curve(a), "{a}: odd");
        }
        // The peak: 1.0 at 7°, the largest value anywhere.
        assert!((sat_curve(SAT_PEAK_DEG) - 1.0).abs() < 1e-6);
        let (mut best, mut at) = (0.0f32, 0.0f32);
        for i in 0..=900 {
            let a = i as f32 * 0.1;
            let v = sat_curve(a);
            assert!(v <= 1.0 + 1e-6, "{a}: {v}");
            if v > best {
                (best, at) = (v, a);
            }
        }
        assert!((at - 7.0).abs() <= 0.2, "peak at {at}");
        // sin(2·atan) on the way up: 0.8 at 3.5°.
        assert!((sat_curve(3.5) - 0.8).abs() < 1e-4, "{}", sat_curve(3.5));
        // Past it: monotone down, light when sliding, never under the floor.
        let mut last = 1.0f32;
        for i in 70..=900 {
            let v = sat_curve(i as f32 * 0.1);
            assert!(v <= last + 1e-6 && v >= SAT_FLOOR - 1e-6, "{}: {v}", i as f32 * 0.1);
            last = v;
        }
        assert!(sat_curve(20.0) < 0.6, "{}", sat_curve(20.0));
        assert!((sat_curve(60.0) - SAT_FLOOR).abs() < 0.05, "{}", sat_curve(60.0));
        assert_eq!(sat_curve(f32::NAN), 0.0);
        assert_eq!(sat_curve(f32::INFINITY), 0.0);
    }

    #[test]
    fn the_effects_fade_in_from_5_to_30_kmh() {
        assert_eq!(speed_fade(0.0), 0.0);
        assert_eq!(speed_fade(5.0), 0.0);
        assert!((speed_fade(17.5) - 0.5).abs() < 1e-6);
        assert_eq!(speed_fade(30.0), 1.0);
        assert_eq!(speed_fade(200.0), 1.0);
        assert_eq!(speed_fade(-40.0), 0.0);
        assert_eq!(speed_fade(f32::NAN), 0.0);
    }

    #[test]
    fn the_texture_grows_to_6_percent_at_50_kmh_at_8_to_25_hz() {
        let (a50, h50) = texture(50.0, 0x15, 0, 100);
        assert!(a50 <= TEXTURE_MAX + 1e-6 && a50 >= TEXTURE_MAX * 0.5, "{a50}");
        assert_eq!(texture(120.0, 0x15, 0, 100).0, a50, "capped from 50 km/h");
        let (a25, _) = texture(25.0, 0x15, 0, 100);
        assert!((a25 - a50 / 2.0).abs() < 1e-6, "linear below 50 km/h: {a25} vs {a50}");
        assert_eq!(texture(0.0, 0x15, 0, 100).0, 0.0);
        // Half the setting, half the force.
        assert!((texture(50.0, 0x15, 0, 50).0 - a50 / 2.0).abs() < 1e-6);
        assert_eq!(texture(50.0, 0x15, 0, 0).0, 0.0, "surface_feel = 0: none");
        // 8 to 25 Hz, rising with speed.
        for kmh in [0.0f32, 10.0, 40.0, 80.0, 150.0] {
            for m in [0x15u16, 0x30, 0xb9, 0xcf] {
                let (_, hz) = texture(kmh, m, 0, 100);
                assert!((TEXTURE_HZ.0..=TEXTURE_HZ.1).contains(&hz), "{kmh} {m:#x}: {hz}");
            }
        }
        assert!(texture(90.0, 0x15, 0, 100).1 > texture(10.0, 0x15, 0, 100).1 + 5.0, "{h50}");
        // Grass and dirt feel different (keyed on the material id), and it jitters over (game) time.
        let grass = texture(50.0, 0x15, 0, 100);
        let dirt = texture(50.0, 0xb9, 0, 100);
        assert_ne!(grass, dirt);
        let amps: Vec<f32> = (0..20).map(|k| texture(50.0, 0x15, k * JITTER_MS, 100).0).collect();
        assert!(amps.iter().any(|&a| a != amps[0]), "jitter: {amps:?}");
        assert!(amps.iter().all(|&a| a > 0.0 && a <= TEXTURE_MAX + 1e-6), "{amps:?}");
        assert_eq!(texture(50.0, 0x15, 5, 100), texture(50.0, 0x15, 6, 100), "steady within a jitter step");
        assert_ne!(mix(0x15), mix(0xb9));
    }

    #[test]
    fn a_front_flat_pulls_toward_its_side() {
        let fl = [true, false, false, false];
        let fr = [false, true, false, false];
        assert!((flat_pull(fl, 1.0, 100) + FLAT_PULL).abs() < 1e-6, "FL: left");
        assert!((flat_pull(fr, 1.0, 100) - FLAT_PULL).abs() < 1e-6, "FR: right");
        assert_eq!(flat_pull([true, true, false, false], 1.0, 100), 0.0, "both: no side");
        assert_eq!(flat_pull([false, false, true, true], 1.0, 100), 0.0, "rears: no pull");
        assert!((flat_pull(fl, 0.5, 60) + FLAT_PULL * 0.3).abs() < 1e-6, "scaled by speed and damage_feel");
        assert_eq!(flat_pull(fl, 1.0, 0), 0.0);
        assert_eq!(flat_pull(fl, 0.0, 100), 0.0, "stopped: none");
    }

    #[test]
    fn a_flat_vibrates_at_the_wheels_rotation_frequency() {
        let tau = std::f32::consts::TAU;
        assert!((rotation_hz(tau * 10.0) - 10.0).abs() < 1e-4);
        assert!((rotation_hz(-tau * 10.0) - 10.0).abs() < 1e-4, "reversing too");
        assert_eq!(rotation_hz(0.0), FLAT_HZ.0);
        assert_eq!(rotation_hz(1000.0), FLAT_HZ.1);
        assert_eq!(rotation_hz(f32::NAN), FLAT_HZ.0);
        let mut t = state(60.0, 0.0);
        if let Some(w) = t.wheels[2].as_mut() {
            w.integrity = 0.0;
            w.omega = tau * 12.0;
        }
        let s = Settings { damage_feel: 100, ..Settings::default() };
        let out = effects(&t, 0, &s);
        let (amp, hz) = out.flat_vib.unwrap_or_default();
        assert!((amp - FLAT_VIB).abs() < 1e-6 && (hz - 12.0).abs() < 1e-3, "{out:?}");
        assert_eq!(out.pull, 0.0, "a rear flat does not pull");
        assert_eq!(t.flats(), [false, false, true, false]);
        assert!(effects(&t, 0, &Settings { damage_feel: 0, ..s.clone() }).flat_vib.is_none());
        assert!(effects(&state(60.0, 0.0), 0, &s).flat_vib.is_none(), "intact: none");
    }

    #[test]
    fn the_filter_low_passes_the_loads_and_gates_the_slip_angle() {
        let mut f = TyreFilter::default();
        let mut raw = TyreSample::default();
        for w in raw.wheels.iter_mut() {
            *w = Some(wheel(4000.0, 0.0, 10.0));
        }
        let st = f.feed(&raw, 0.05);
        assert_eq!(st.wheels[0].map(|w| w.load), Some(4000.0), "the first value as is");
        for w in raw.wheels.iter_mut().flatten() {
            w.load = 6000.0;
        }
        let mut st = st;
        for _ in 0..3 {
            st = f.feed(&raw, 0.05);
        }
        // 0.15 s at tau 0.15 s: 1 - 1/e of the step.
        let l = st.wheels[0].map_or(0.0, |w| w.load);
        assert!((l - (4000.0 + 2000.0 * (1.0 - (-1.0f32).exp()))).abs() < 1.0, "{l}");
        assert!((low_pass(Some(0.0), 1.0, 0.15, 0.15) - (1.0 - (-1.0f32).exp())).abs() < 1e-5);
        assert_eq!(low_pass(None, 3.0, 0.05, 0.15), 3.0);
        assert_eq!(low_pass(Some(1.0), 3.0, 0.0, 0.15), 1.0, "no time: unchanged");
        // The slip angle: atan2(vlat, |vlong|), only from wheels rolling faster than 1 m/s.
        let mut f = TyreFilter::default();
        let mut raw = TyreSample::default();
        raw.wheels = [Some(wheel(4000.0, 1.0, 10.0)), Some(wheel(4000.0, 1.0, -10.0)), Some(wheel(5000.0, 0.0, 10.0)), Some(wheel(5000.0, 0.0, 10.0))];
        let st = f.feed(&raw, 0.05);
        let want = (1.0f32).atan2(10.0).to_degrees();
        assert!((st.alpha_f_deg.unwrap_or(0.0) - want).abs() < 1e-3, "{st:?}");
        assert_eq!(st.alpha_r_deg, Some(0.0));
        let mut f = TyreFilter::default();
        raw.wheels = [Some(wheel(4000.0, 0.5, 0.5)), Some(wheel(4000.0, 0.5, 0.2)), None, None];
        assert_eq!(f.feed(&raw, 0.05).alpha_f_deg, None, "near a standstill: none");
        // Load-weighted: the loaded wheel counts more.
        let mut f = TyreFilter::default();
        raw.wheels = [Some(wheel(6000.0, 10.0f32.to_radians().tan() * 10.0, 10.0)), Some(wheel(2000.0, 0.0, 10.0)), None, None];
        let a = f.feed(&raw, 0.05).alpha_f_deg.unwrap_or(0.0);
        assert!((a - 7.5).abs() < 0.01, "{a}");
        // The static front load: the front sum at first, then a slow average.
        assert!((f.feed(&raw, 0.05).static_front_n - 8000.0).abs() < 1.0);
    }

    #[test]
    fn the_state_reads_speed_load_surface_flats_and_spin() {
        let t = state(72.0, 0.0);
        assert!((t.speed_kmh() - 72.0).abs() < 1e-3);
        assert!((t.front_load_ratio() - 1.0).abs() < 1e-6);
        assert_eq!(TyreState::default().speed_kmh(), 0.0);
        assert_eq!(TyreState::default().front_load_ratio(), 1.0, "unknown static: 1");
        let mut air = t;
        for w in air.wheels.iter_mut().flatten() {
            w.on = false;
            w.load = 0.0;
        }
        assert_eq!(air.front_load_ratio(), 0.0, "airborne");
        let mut braking = t;
        for w in braking.wheels[..2].iter_mut().flatten() {
            w.load = 7000.0;
        }
        assert_eq!(braking.front_load_ratio(), LOAD_RATIO_MAX);
        // Off-road: the first wheel in contact on it.
        let mut off = t;
        if let Some(w) = off.wheels[3].as_mut() {
            w.offroad = true;
            w.material = 0xb9;
        }
        assert_eq!(off.offroad(), Some(0xb9));
        assert_eq!(t.offroad(), None);
        if let Some(w) = off.wheels[3].as_mut() {
            w.on = false;
        }
        assert_eq!(off.offroad(), None, "in the air over grass: nothing");
        // Flats: integrity under 0.5.
        let mut flat = t;
        if let Some(w) = flat.wheels[0].as_mut() {
            w.integrity = 0.0;
        }
        assert_eq!(flat.flats(), [true, false, false, false]);
        assert!(!WheelRead { integrity: 0.5, ..WheelRead::default() }.flat());
        assert!(WheelRead { integrity: 0.49, ..WheelRead::default() }.flat());
        // Spin: slipk >= 2 while rolling, or the burnout bits.
        let mut spin = t;
        if let Some(w) = spin.wheels[2].as_mut() {
            w.slipk = 2.0;
        }
        assert!(spin.spinning());
        if let Some(w) = spin.wheels[2].as_mut() {
            w.vlong = 0.5;
        }
        assert!(!spin.spinning(), "garbage near a standstill");
        assert!(TyreState { burnout: true, ..t }.spinning());
        assert!(!t.spinning());
        // Oversteer: rears past the fronts by 4 degrees.
        assert!(TyreState { alpha_r_deg: Some(-9.0), alpha_f_deg: Some(2.0), ..t }.oversteer());
        assert!(!TyreState { alpha_r_deg: Some(5.0), alpha_f_deg: Some(2.0), ..t }.oversteer());
    }

    #[test]
    fn the_tyre_effects_scale_with_their_settings() {
        let s = Settings { tyre_feel: 100, surface_feel: 100, damage_feel: 100, ..Settings::default() };
        // At speed, at the peak slip angle, static load: SAT_MAX, the spring fully handed over.
        let out = effects(&state(80.0, PEAK), 0, &s);
        assert!((out.sat - SAT_MAX).abs() < 1e-5, "{out:?}");
        assert_eq!(out.blend, 1.0);
        assert!(effects(&state(80.0, -3.0), 0, &s).sat < 0.0, "left slip: pushes left");
        // tyre_feel scales both.
        let half = effects(&state(80.0, PEAK), 0, &Settings { tyre_feel: 50, ..s.clone() });
        assert!((half.sat - SAT_MAX / 2.0).abs() < 1e-5 && (half.blend - 0.5).abs() < 1e-6, "{half:?}");
        // Faded in with speed.
        let slow = effects(&state(17.5, PEAK), 0, &s);
        assert!((slow.blend - 0.5).abs() < 1e-5 && (slow.sat - SAT_MAX / 2.0).abs() < 1e-5, "{slow:?}");
        assert_eq!(effects(&state(4.0, PEAK), 0, &s), TyreOut::default(), "under 5 km/h: nothing");
        // Heavier front axle, heavier torque.
        let mut heavy = state(80.0, PEAK);
        for w in heavy.wheels[..2].iter_mut().flatten() {
            w.load *= 1.2;
        }
        assert!((effects(&heavy, 0, &s).sat - SAT_MAX * 1.2).abs() < 1e-4);
        // Understeer: past the peak, lighter.
        assert!(effects(&state(80.0, 25.0), 0, &s).sat < 0.6 * SAT_MAX);
        // Oversteer: the fronts' sign is kept (the counter-steer cue), not cancelled.
        let over = TyreState { alpha_r_deg: Some(-15.0), ..state(80.0, -5.0) };
        assert!(over.oversteer());
        assert_eq!(effects(&over, 0, &s).sat, effects(&state(80.0, -5.0), 0, &s).sat);
        // Off-road: the texture; on road none.
        let mut off = state(80.0, 0.0);
        if let Some(w) = off.wheels[0].as_mut() {
            w.offroad = true;
            w.material = 0x15;
        }
        assert_eq!(effects(&off, 0, &s).texture, Some(texture(off.speed_kmh(), 0x15, 0, 100)));
        assert_eq!(effects(&state(80.0, 0.0), 0, &s).texture, None);
        // A front flat pulls; spin flagged.
        let mut fl = state(80.0, 0.0);
        if let Some(w) = fl.wheels[0].as_mut() {
            w.integrity = 0.0;
        }
        assert!((effects(&fl, 0, &s).pull + FLAT_PULL).abs() < 1e-6);
        assert!(effects(&TyreState { burnout: true, ..state(80.0, 0.0) }, 0, &s).spin);
        // All three at 0: nothing at all (the spin rumble goes with damage_feel too).
        let zero = Settings { tyre_feel: 0, surface_feel: 0, damage_feel: 0, ..Settings::default() };
        for t in [state(80.0, PEAK), off, fl, TyreState { burnout: true, ..state(80.0, 0.0) }] {
            assert_eq!(effects(&t, 0, &zero), TyreOut::default(), "{t:?}");
        }
        // The default tyre_feel (60) gives about 10% of full force at the peak.
        let d = effects(&state(80.0, PEAK), 0, &Settings::default()).sat;
        assert!((d - 0.10).abs() < 0.005, "{d}");
    }

    /// The peak of the torque after the deadband.
    const PEAK: f32 = SAT_PEAK_DEG + ALPHA_DEADBAND_DEG;

    #[test]
    fn reversing_gives_no_aligning_torque_nor_spring_hand_over() {
        let s = Settings { tyre_feel: 100, surface_feel: 100, damage_feel: 100, ..Settings::default() };
        for kmh in [10.0f32, 30.0] {
            for alpha in [-25.0f32, -8.0, -3.0, 3.0, 8.0, 25.0] {
                let back = state(-kmh, alpha);
                assert!(!back.forward(), "{kmh} {alpha}");
                let out = effects(&back, 0, &s);
                assert_eq!((out.sat, out.blend, out.pull), (0.0, 0.0, 0.0), "reversing at {kmh} km/h, {alpha} deg");
                // A flat front pulls no more either.
                let mut fl = back;
                if let Some(w) = fl.wheels[0].as_mut() {
                    w.integrity = 0.0;
                }
                assert_eq!(effects(&fl, 0, &s).steady(), Steady::default());
            }
        }
        // Forward over 1.5 m/s: on; creeping forward under it: off.
        assert!(state(6.0, 0.0).forward());
        assert!(!state(5.0, 0.0).forward());
        assert!(!TyreState::default().forward(), "no fronts read");
        // The direction of travel, the same threshold both ways.
        assert_eq!(state(6.0, 0.0).direction(), 1.0);
        assert_eq!(state(-6.0, 0.0).direction(), -1.0);
        assert_eq!(state(5.0, 0.0).direction(), 0.0);
        assert_eq!(state(-5.0, 0.0).direction(), 0.0);
        assert_eq!(TyreState::default().direction(), 0.0);
    }

    #[test]
    fn the_slip_angle_has_a_soft_deadband() {
        assert_eq!(deadband(0.0), 0.0);
        assert!((deadband(1.0) - 0.25).abs() < 1e-6, "quadratic inside the knee");
        assert!((deadband(2.0) - 1.0).abs() < 1e-6, "meets the line at the knee");
        assert!((deadband(5.0) - 4.0).abs() < 1e-6);
        assert_eq!(deadband(-5.0), -deadband(5.0));
        assert_eq!(deadband(f32::NAN), 0.0);
        // Continuous, monotone, no step anywhere.
        let mut last = 0.0f32;
        for i in 1..=400 {
            let v = deadband(i as f32 * 0.01);
            assert!(v >= last && v - last < 0.011, "{}", i as f32 * 0.01);
            last = v;
        }
        // Noise on a straight (±1 degree) gives a quarter of what it did: a quiet centre.
        let s = Settings { tyre_feel: 100, ..Settings::default() };
        let quiet = effects(&state(80.0, 1.0), 0, &s).sat;
        assert!(quiet > 0.0 && quiet < 0.3 * SAT_MAX * sat_curve(1.0), "{quiet}");
    }

    #[test]
    fn the_ramp_eases_the_steady_forces_in_and_out_over_300_ms() {
        let live = Steady { blend: 1.0, sat: 0.17, pull: -0.08 };
        let mut r = TyreRamp::default();
        assert!(!r.active());
        // In: 0.1 s = a third.
        let a = r.step(Some(live), 0.1);
        assert!((a.blend - 1.0 / 3.0).abs() < 1e-5 && (a.sat - 0.17 / 3.0).abs() < 1e-5, "{a:?}");
        let b = r.step(Some(live), 0.25);
        assert_eq!(b, live, "full after 0.3 s");
        // Out (reversing, stale, dropped): the last live values fade, never a step.
        let c = r.step(None, 0.15);
        assert!((c.blend - 0.5).abs() < 1e-5 && (c.pull + 0.04).abs() < 1e-5, "{c:?}");
        assert!(r.active());
        assert_eq!(r.step(None, 0.2), Steady::default(), "0 at the end, never below");
        assert!(!r.active());
        assert_eq!(r.step(None, 1.0), Steady::default());
        // Live again: from 0, following the new values.
        let n = Steady { blend: 0.5, sat: -0.1, pull: 0.0 };
        let d = r.step(Some(n), 0.03);
        assert!((d.sat + 0.01).abs() < 1e-5, "{d:?}");
        r.reset();
        assert!(!r.active());
        assert_eq!(r.step(None, f32::NAN), Steady::default());
    }
}
