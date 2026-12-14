//! Directional impacts ("bumper car"): a short force in the wheel when the car is shoved, from its velocity change
//! in its own frame (the game's velocity body was null on every vehicle tried, and no collision event was found).
//!
//! Input: the vehicle's physics frames (position and axes from its entity matrix), each timed when first seen by a
//! poller, `err_ms` the time since the poll before (the frame happened in between). The velocity is the position
//! change over windows of at least [`WINDOW_MS`]; the acceleration the change between two windows in a row, in the
//! car's frame at the newest frame: lateral (right +), longitudinal (forward +), vertical (up +).
//!
//! A frame's time is only known within `err_ms`, so a window's speed only within a share of itself: that share of
//! each window's speed along an axis is taken off the acceleration on that axis before it is compared with the
//! threshold (a fast car's longitudinal reading is the noisiest; its lateral one nearly exact). Hard braking (about
//! 1 g), hard acceleration and cornering (at most about 1.2 g) stay under the threshold (2.5 g by default).
//!
//! A reading over the threshold is a candidate, kept only if the next window (at least [`CONFIRM_MS`]) keeps at
//! least [`CONFIRM_SHARE`] of the change: an impact is a step in velocity; a teleport, a respawn or a game hitch a
//! spike that comes back (dropped, and the history starts over). Then a [`Jolt`], and none for [`REFRACTORY_MS`].
//! A frame more than [`GAP_MS`] after the last, a poll late by more than [`MAX_ERR_MS`], a frame faster than
//! [`TELEPORT_MPS`] or a turn over 45° between frames starts the history over (none of them ever jolts).
//!
//! Front and rear hits are held to a higher threshold ([`Thresholds::long_g`]). In a reading whose frame cadence
//! changed while the step per frame along the travel did not ([`CADENCE_STEP_SHARE`], [`CADENCE_SHIFT`]) the
//! longitudinal part is no impact:
//! that is the game's clock against the wall clock (an emulator stutter with a clamped game step: frames come less
//! often, each moving the car as far as before, so the velocity per ms steps along the travel). A crash keeps the
//! cadence and changes the distance per frame. Side hits are unchanged.

/// A vector (x, y, z).
pub type V3 = [f32; 3];

/// The shortest velocity window (ms).
pub const WINDOW_MS: u64 = 48;
/// The shortest window after a candidate that must keep its change (ms).
pub const CONFIRM_MS: u64 = 32;
/// The share of a candidate's velocity change the next window must keep.
pub const CONFIRM_SHARE: f32 = 0.5;
/// No new jolt this long (ms) after one.
pub const REFRACTORY_MS: u64 = 150;
/// A frame closer than this (ms) to the last one is skipped.
pub const MIN_DT_MS: u64 = 2;
/// A frame later than this (ms) after the last one starts the history over (a pause, a hitch, a freeze).
pub const GAP_MS: u64 = 100;
/// A frame whose poll came later than this (ms) after the one before starts the history over (the poller hitched).
pub const MAX_ERR_MS: u64 = 60;
/// A frame step faster than this (m/s, 450 km/h) is a teleport.
pub const TELEPORT_MPS: f32 = 125.0;
/// A turn of the car's axes between two frames over 45° (cosine under this) is a respawn or a reset.
pub const TURN_COS: f32 = 0.707;
/// Under this frame-to-frame speed (m/s) the car counts as stopped (a repeated position is then a still frame).
pub const STOPPED_MPS: f32 = 0.3;
/// The position noise allowed per window (m/s).
pub const NOISE_FLOOR_MPS: f32 = 0.1;
/// Standard gravity (m/s²).
pub const G: f32 = 9.81;
/// The magnitude reaches 1 at this many times the threshold.
pub const FULL_SCALE: f32 = 4.0;
/// The smallest side or front/rear jolt magnitude.
pub const MIN_MAGNITUDE: f32 = 0.2;
/// The kerb jolt's magnitude range.
pub const KERB_MIN: f32 = 0.1;
pub const KERB_MAX: f32 = 0.3;
/// A jolt lasts `JOLT_MS + JOLT_MS_SPAN × magnitude` ms; a kerb jolt `KERB_MS`.
pub const JOLT_MS: u32 = 60;
pub const JOLT_MS_SPAN: u32 = 60;
pub const KERB_MS: u32 = 50;
/// Frames kept (128 frames: the two 48 ms windows at up to 1300 frames a second; in game time, a time scale of 0.1
/// at 60 frames a second puts a frame every 1.7 game ms, about 57 frames per 96 ms).
const HISTORY: usize = 128;

/// One physics frame of the vehicle: when it was first seen (ms), how late that can be (`err_ms`: the time since
/// the poll before), its position and axes (right, forward, up) from its entity matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub t_ms: u64,
    pub err_ms: u64,
    pub pos: V3,
    pub right: V3,
    pub fwd: V3,
    pub up: V3,
}

/// A jolt to give the wheel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Jolt {
    /// The way the car was shoved: +1 to its right (hit on its left side) .. -1 to its left; about 0 for a front or
    /// rear hit (and a kerb). The wheel kicks the way the car is shoved.
    pub dir: f32,
    /// 0..1 (1 at [`FULL_SCALE`] times the threshold).
    pub magnitude: f32,
    /// How long the force lasts.
    pub ms: u32,
    /// A vertical (kerb) jolt: small, a back-and-forth.
    pub kerb: bool,
    /// The acceleration measured (g, signed): lateral (right +), longitudinal (forward +), vertical (up +).
    pub g: V3,
    /// What was compared with the threshold (g, after the timing noise).
    pub g_net: f32,
}

/// The longitudinal threshold's default share of the side one (`impact_threshold_long_g` = 1.6 x 2.5 g).
pub const LONG_SHARE: f32 = 1.6;

/// The impact thresholds (g, over the timing noise): side, and front/rear (higher: a change of the game's speed
/// against the wall clock reads as a front/rear change).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    pub side_g: f32,
    pub long_g: f32,
}

impl From<f32> for Thresholds {
    fn from(side_g: f32) -> Self {
        Thresholds { side_g, long_g: side_g * LONG_SHARE }
    }
}

/// The impact detector: frames in, jolts out.
#[derive(Debug)]
pub struct ImpactDetector {
    ring: [Frame; HISTORY],
    len: usize,
    next: usize,
    pending: Option<Pending>,
    last_jolt: Option<u64>,
    /// Times the history started over (for the log and tests).
    pub restarts: u32,
}

impl Default for ImpactDetector {
    fn default() -> Self {
        ImpactDetector { ring: [Frame::default(); HISTORY], len: 0, next: 0, pending: None, last_jolt: None, restarts: 0 }
    }
}

/// A candidate waiting for its confirmation window.
#[derive(Clone, Copy, Debug)]
struct Pending {
    /// The frame it was read at, the velocity before it and that window's noise share, its velocity change over the
    /// noise.
    c: Frame,
    vb: V3,
    frac_b: f32,
    dv: V3,
    /// The strongest reading while it waits.
    best: Jolt,
}

impl ImpactDetector {
    /// Forget everything (another vehicle, an unreadable matrix, impacts off).
    pub fn reset(&mut self) {
        *self = ImpactDetector { restarts: self.restarts, ..ImpactDetector::default() };
    }

    /// Frames in the history.
    pub fn frames(&self) -> usize {
        self.len
    }

    /// Whether the car is stopped (its last frame step under [`STOPPED_MPS`]; true with fewer than two frames): a
    /// repeated position is then a still frame, not a frozen one.
    pub fn stopped(&self) -> bool {
        match (self.back(0), self.back(1)) {
            (Some(a), Some(b)) => {
                let dt = a.t_ms.saturating_sub(b.t_ms).max(1) as f32 / 1000.0;
                norm(sub(a.pos, b.pos)) / dt < STOPPED_MPS
            }
            _ => true,
        }
    }

    /// One new frame; `thresholds` the impact thresholds (a bare `f32` is the side one, the longitudinal one then
    /// [`LONG_SHARE`] times it). Returns a jolt once a candidate is confirmed.
    pub fn feed(&mut self, f: Frame, thresholds: impl Into<Thresholds>) -> Option<Jolt> {
        if !frame_ok(&f) {
            self.reset();
            return None;
        }
        // A threshold that is not a number never jolts.
        let sane = |g: f32| if g.is_finite() && g > 0.0 { g.max(0.5) } else { f32::INFINITY };
        let given = thresholds.into();
        let thr = Thresholds { side_g: sane(given.side_g), long_g: sane(given.long_g) };
        if let Some(last) = self.back(0).copied() {
            let Some(dt) = f.t_ms.checked_sub(last.t_ms) else { return self.restart(f) };
            if dt < MIN_DT_MS {
                return None;
            }
            if dt > GAP_MS || f.err_ms > MAX_ERR_MS {
                return self.restart(f);
            }
            // The step over the longest the time between the two frames can have been.
            let span = (dt + last.err_ms) as f32 / 1000.0;
            let teleport = norm(sub(f.pos, last.pos)) > TELEPORT_MPS * span;
            if teleport || dot(f.fwd, last.fwd) < TURN_COS || dot(f.up, last.up) < TURN_COS {
                return self.restart(f);
            }
        }
        self.push(f);
        let reading = self.reading();
        if let Some(mut p) = self.pending {
            if f.t_ms.saturating_sub(p.c.t_ms) >= CONFIRM_MS {
                self.pending = None;
                if confirmed(&p, &f) {
                    self.last_jolt = Some(f.t_ms);
                    return Some(p.best);
                }
                // It came back: a spike (a teleport, a hitch), not an impact. Nothing before it is used again.
                return self.restart(f);
            }
            // Waiting: the strongest reading meanwhile sets the jolt (a side or front/rear one before a kerb).
            if let Some(j) = reading.and_then(|(r, _)| jolt_of(&r, thr)) {
                if (!j.kerb && p.best.kerb) || (j.kerb == p.best.kerb && j.g_net > p.best.g_net) {
                    p.best = j;
                }
            }
            self.pending = Some(p);
            return None;
        }
        if self.last_jolt.is_some_and(|t| f.t_ms.saturating_sub(t) < REFRACTORY_MS) {
            return None;
        }
        if let Some((r, wb)) = reading {
            if let Some(best) = jolt_of(&r, thr) {
                self.pending = Some(Pending { c: f, vb: wb.v, frac_b: wb.frac, dv: r.dv, best });
            }
        }
        None
    }

    /// Starts the history over from `f` (the refractory time is kept).
    fn restart(&mut self, f: Frame) -> Option<Jolt> {
        let (restarts, last_jolt) = (self.restarts.saturating_add(1), self.last_jolt);
        *self = ImpactDetector { restarts, last_jolt, ..ImpactDetector::default() };
        self.push(f);
        None
    }

    fn push(&mut self, f: Frame) {
        if let Some(slot) = self.ring.get_mut(self.next) {
            *slot = f;
        }
        self.next = (self.next + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }

    /// The `k`-th newest frame (0: the newest).
    fn back(&self, k: usize) -> Option<&Frame> {
        if k >= self.len {
            return None;
        }
        self.ring.get((self.next + HISTORY - 1 - k) % HISTORY)
    }

    /// The newest frame at least `age` ms before `t`, and how far back it is (0: the newest).
    fn at_least(&self, t: u64, age: u64) -> Option<(usize, Frame)> {
        (0..self.len).find_map(|k| self.back(k).filter(|f| t.saturating_sub(f.t_ms) >= age).map(|f| (k, *f)))
    }

    /// The reading at the newest frame C: windows [A, B] and [B, C] of at least [`WINDOW_MS`] each.
    fn reading(&self) -> Option<(Reading, Window)> {
        let c = *self.back(0)?;
        let (kb, b) = self.at_least(c.t_ms, WINDOW_MS)?;
        let (ka, a) = self.at_least(b.t_ms, WINDOW_MS)?;
        let (wb, wa) = (window(&a, &b)?, window(&b, &c)?);
        // Between the windows' middles.
        let mid = c.t_ms.saturating_sub(a.t_ms) as f32 / 2000.0;
        if mid <= 0.0 {
            return None;
        }
        let dv = sub(wa.v, wb.v);
        let axis = |ax: V3| {
            let g = dot(dv, ax) / mid / G;
            let noise = (dot(wa.v, ax).abs() * wa.frac + dot(wb.v, ax).abs() * wb.frac + 2.0 * NOISE_FLOOR_MPS) / mid / G;
            (g, (g.abs() - noise).max(0.0))
        };
        let ((gl, nl), (gf, nf), (gu, nu)) = (axis(c.right), axis(c.fwd), axis(c.up));
        // The game's clock against the wall clock (see [`CADENCE_SHIFT`]): its longitudinal part is no impact (the
        // side and vertical parts still count). Frames per window from the ring: each is one position change.
        let nf = if clock_like(&a, &b, &c, ka.saturating_sub(kb), kb) { 0.0 } else { nf };
        // The part of the change over the noise (world, m/s): the confirmation follows it, not the noise (a fast
        // car's forward timing noise would tilt the raw change away from a side hit).
        let part = |ax: V3, g: f32, n: f32| scale(ax, n.copysign(g) * mid * G);
        let dv = plus(plus(part(c.right, gl, nl), part(c.fwd, gf, nf)), part(c.up, gu, nu));
        let r = Reading { g: [gl, gf, gu], net: [nl, nf, nu], dv };
        r.g.iter().chain(r.net.iter()).all(|v| v.is_finite()).then_some((r, wb))
    }
}

/// One acceleration reading: measured (g, signed) and over the timing noise (g, unsigned), lateral, longitudinal,
/// vertical; the velocity change over the noise (world, m/s).
#[derive(Clone, Copy, Debug)]
struct Reading {
    g: V3,
    net: V3,
    dv: V3,
}

/// A window's velocity (world, m/s) and how far off it can be, as a share of itself (its ends' times are each only
/// known within their `err_ms`).
#[derive(Clone, Copy, Debug)]
struct Window {
    v: V3,
    frac: f32,
}

fn window(a: &Frame, b: &Frame) -> Option<Window> {
    let dt = b.t_ms.checked_sub(a.t_ms).filter(|&dt| dt > 0)?;
    let v = scale(sub(b.pos, a.pos), 1000.0 / dt as f32);
    // The true time is in [dt - err_b, dt + err_a]: the speed is off by at most max(err) / (dt - err_b) of itself.
    let frac = a.err_ms.max(b.err_ms) as f32 / (dt as f32 - b.err_ms as f32).max(1.0);
    Some(Window { v, frac })
}

/// The game's clock against the wall clock: an emulator stutter with a clamped game step (or a frame rate that
/// changes with the game's speed) makes frames come at another cadence, each still moving the car one game step,
/// so the velocity per ms steps along the travel. A reading is that when the step per frame along the travel of its
/// two windows agrees within [`CADENCE_STEP_SHARE`] while their mean frame interval differs by more than
/// [`CADENCE_SHIFT`]: its longitudinal part is then no impact (side and vertical parts still count; nothing is
/// restarted). A crash keeps the cadence and changes the step per frame (even its first, blended reading).
pub const CADENCE_STEP_SHARE: f32 = 0.15;
pub const CADENCE_SHIFT: f32 = 0.2;
/// Under this step per frame (m) the car is (nearly) stopped: no cadence can be told.
const CADENCE_MIN_STEP_M: f32 = 0.02;

/// Whether windows [A, B] (`nb` frames) and [B, C] (`na` frames) read as a cadence change (see
/// [`CADENCE_STEP_SHARE`]).
fn clock_like(a: &Frame, b: &Frame, c: &Frame, nb: usize, na: usize) -> bool {
    if nb == 0 || na == 0 {
        return false;
    }
    let step_b = scale(sub(b.pos, a.pos), 1.0 / nb as f32);
    let step_a = scale(sub(c.pos, b.pos), 1.0 / na as f32);
    let along_b = norm(step_b);
    if !(along_b >= CADENCE_MIN_STEP_M) {
        return false;
    }
    // Window a's step along window b's travel.
    let along_a = dot(step_a, step_b) / along_b;
    let every_b = b.t_ms.saturating_sub(a.t_ms) as f32 / nb as f32;
    let every_a = c.t_ms.saturating_sub(b.t_ms) as f32 / na as f32;
    every_b > 0.0
        && (along_a / along_b - 1.0).abs() <= CADENCE_STEP_SHARE
        && (every_a / every_b - 1.0).abs() > CADENCE_SHIFT
}

/// The jolt for a reading over the thresholds (side or front/rear first, else a kerb), None under them. The
/// horizontal test is an ellipse: lateral against the side threshold, longitudinal against the front/rear one.
fn jolt_of(r: &Reading, thr: Thresholds) -> Option<Jolt> {
    let ([gl, _, _], [nl, nf, nu]) = (r.g, r.net);
    let h = (nl * nl + nf * nf).sqrt();
    // In side thresholds (a pure side hit as before).
    let e = ((nl / thr.side_g).powi(2) + (nf / thr.long_g).powi(2)).sqrt();
    if e >= 1.0 {
        let dir = if h > 0.0 { (nl / h).copysign(gl).clamp(-1.0, 1.0) } else { 0.0 };
        let magnitude = (e / FULL_SCALE).clamp(MIN_MAGNITUDE, 1.0);
        let ms = JOLT_MS + (JOLT_MS_SPAN as f32 * magnitude).round() as u32;
        return Some(Jolt { dir, magnitude, ms, kerb: false, g: r.g, g_net: h });
    }
    if nu >= thr.side_g {
        let magnitude = (nu / (FULL_SCALE * thr.side_g)).clamp(KERB_MIN, KERB_MAX);
        return Some(Jolt { dir: 0.0, magnitude, ms: KERB_MS, kerb: true, g: r.g, g_net: nu });
    }
    None
}

/// Whether the window after a candidate keeps at least [`CONFIRM_SHARE`] of its change (over the timing noise).
fn confirmed(p: &Pending, f: &Frame) -> bool {
    let Some(wc) = window(&p.c, f) else { return false };
    let size = norm(p.dv);
    if !(size > 0.0) {
        return false;
    }
    let n = scale(p.dv, 1.0 / size);
    let kept = dot(sub(wc.v, p.vb), n);
    let noise = dot(wc.v, n).abs() * wc.frac + dot(p.vb, n).abs() * p.frac_b + 2.0 * NOISE_FLOOR_MPS;
    kept - noise >= CONFIRM_SHARE * size
}

/// A frame of finite numbers whose axes are of unit length.
fn frame_ok(f: &Frame) -> bool {
    let finite = [f.pos, f.right, f.fwd, f.up].iter().flatten().all(|v| v.is_finite());
    finite && [f.right, f.fwd, f.up].iter().all(|a| (dot(*a, *a) - 1.0).abs() < 0.1)
}

fn plus(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: V3) -> f32 {
    dot(a, a).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const THR: f32 = 2.5;

    fn add(a: V3, b: V3) -> V3 {
        [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
    }
    fn mul(a: V3, k: f32) -> V3 {
        [a[0] * k, a[1] * k, a[2] * k]
    }
    /// Forward and right for a heading (rad, 0 = north +y, pi/2 = east +x), up +z.
    fn axes(h: f32) -> (V3, V3) {
        ([h.sin(), h.cos(), 0.0], [h.cos(), -h.sin(), 0.0])
    }

    /// A car's path, integrated every 1 ms: `vel(t_ms, heading)` the world velocity, `heading(t_ms)`, `jump(t_ms)` a
    /// position offset (teleports).
    struct Path {
        pos: Vec<V3>,
        heading: Vec<f32>,
    }

    fn path(total_ms: u64, heading: impl Fn(u64) -> f32, vel: impl Fn(u64, f32) -> V3, jump: impl Fn(u64) -> V3) -> Path {
        let mut p = [100.0, 200.0, 30.0];
        let mut out = Path { pos: Vec::new(), heading: Vec::new() };
        for t in 0..=total_ms {
            let h = heading(t);
            out.pos.push(add(p, jump(t)));
            out.heading.push(h);
            p = add(p, mul(vel(t, h), 0.001));
        }
        out
    }

    /// Frame times: every `step` ms, or jittered in `lo..=hi` ms (a fixed LCG).
    fn regular(total: u64, step: u64) -> Vec<u64> {
        (1..).map(|k| k * step).take_while(|&t| t <= total).collect()
    }
    fn jittered(total: u64, lo: u64, hi: u64, seed: u64) -> Vec<u64> {
        let mut x = seed;
        let mut t = 0;
        let mut out = Vec::new();
        loop {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            t += lo + (x >> 33) % (hi - lo + 1);
            if t > total {
                return out;
            }
            out.push(t);
        }
    }

    /// Feeds the path's frames as a poller every `poll` ms sees them (a frame is seen at the first poll at or after
    /// it, only the newest of several between two polls). Returns the jolts and when.
    fn run(d: &mut ImpactDetector, p: &Path, frames: &[u64], poll: u64, thr: impl Into<Thresholds> + Copy) -> Vec<(u64, Jolt)> {
        run_clock(d, p, frames, poll, thr, |t| t)
    }

    /// As [`run`], the path read on the game's clock: `sim(t)` the game time (ms) of the frame at wall time t.
    fn run_clock(
        d: &mut ImpactDetector,
        p: &Path,
        frames: &[u64],
        poll: u64,
        thr: impl Into<Thresholds> + Copy,
        sim: impl Fn(u64) -> u64,
    ) -> Vec<(u64, Jolt)> {
        let mut seen: Vec<(u64, u64)> = Vec::new();
        for &tf in frames {
            let at = tf.div_ceil(poll) * poll;
            match seen.last_mut() {
                Some(last) if last.0 == at => last.1 = tf,
                _ => seen.push((at, tf)),
            }
        }
        let mut out = Vec::new();
        for (at, tf) in seen {
            let Some(&pos) = p.pos.get(sim(tf) as usize) else { break };
            let h = p.heading.get(sim(tf) as usize).copied().unwrap_or(0.0);
            let (fwd, right) = axes(h);
            let f = Frame { t_ms: at, err_ms: poll, pos, right, fwd, up: [0.0, 0.0, 1.0] };
            if let Some(j) = d.feed(f, thr) {
                out.push((at, j));
            }
        }
        out
    }

    fn none(_: u64) -> V3 {
        [0.0; 3]
    }

    /// Driving at `v` m/s with heading `h`; from `at` ms on, a shove adds `lat` m/s to the right and `lon` forward.
    fn shoved(h: f32, v: f32, at: u64, lat: f32, lon: f32) -> Path {
        path(2000, |_| h, move |t, h| {
            let (fwd, right) = axes(h);
            if t < at {
                mul(fwd, v)
            } else {
                add(mul(fwd, v + lon), mul(right, lat))
            }
        }, none)
    }

    #[test]
    fn a_wall_on_the_left_kicks_the_wheel_right() {
        // 50 km/h north; hit on its left side at 1 s: shoved 4 m/s to its right, slowed by 3 m/s.
        let p = shoved(0.0, 13.9, 1000, 4.0, -3.0);
        let mut d = ImpactDetector::default();
        let jolts = run(&mut d, &p, &regular(2000, 17), 4, THR);
        assert_eq!(jolts.len(), 1, "{jolts:?}");
        let (at, j) = jolts[0];
        assert!((1000..1200).contains(&at), "soon after the hit: {at}");
        assert!(j.dir > 0.5 && !j.kerb, "{j:?}");
        assert!(j.magnitude >= MIN_MAGNITUDE && j.magnitude <= 1.0 && j.ms >= JOLT_MS, "{j:?}");
        assert!(j.g[0] > THR, "lateral g measured: {j:?}");
    }

    #[test]
    fn a_wall_on_the_right_kicks_the_wheel_left_at_any_heading_and_30_fps() {
        let p = shoved(0.7, 13.9, 1000, -4.0, -3.0);
        let mut d = ImpactDetector::default();
        let jolts = run(&mut d, &p, &regular(2000, 33), 4, THR);
        assert_eq!(jolts.len(), 1, "{jolts:?}");
        assert!(jolts[0].1.dir < -0.5 && !jolts[0].1.kerb, "{jolts:?}");
    }

    #[test]
    fn a_rear_end_on_a_stopped_car_is_a_centred_jolt() {
        // Stopped, then shoved forward 5 m/s by the car behind.
        let p = shoved(0.3, 0.0, 1000, 0.0, 5.0);
        let mut d = ImpactDetector::default();
        let jolts = run(&mut d, &p, &regular(2000, 17), 4, THR);
        assert_eq!(jolts.len(), 1, "{jolts:?}");
        let j = jolts[0].1;
        assert!(j.dir.abs() < 0.35 && !j.kerb, "{j:?}");
        assert!(j.g[1] > THR, "{j:?}");
    }

    #[test]
    fn a_kerb_is_a_small_vertical_jolt() {
        // 50 km/h; a kerb at 1 s lifts the car at 3 m/s for 120 ms, then it drops back.
        let p = path(2000, |_| 0.0, |t, h| {
            let (fwd, _) = axes(h);
            let vz = match t {
                1000..1120 => 3.0,
                1120..1240 => -3.0,
                _ => 0.0,
            };
            add(mul(fwd, 13.9), [0.0, 0.0, vz])
        }, none);
        let mut d = ImpactDetector::default();
        let jolts = run(&mut d, &p, &regular(2000, 17), 4, THR);
        assert!(!jolts.is_empty(), "felt");
        for (at, j) in &jolts {
            assert!(j.kerb && j.dir == 0.0, "{at}: {j:?}");
            assert!((KERB_MIN..=KERB_MAX).contains(&j.magnitude) && j.ms == KERB_MS, "{at}: {j:?}");
        }
    }

    #[test]
    fn hard_braking_and_hard_acceleration_never_jolt() {
        // 100 km/h to a stop at 1 g, stopped 1 s, then 0.6 g back up; jittered frames, polls every 4 or 16 ms.
        let p = path(8000, |_| 0.4, |t, h| {
            let (fwd, _) = axes(h);
            let s = t as f32 / 1000.0;
            let v = if s < 2.83 { (27.8 - 9.81 * s).max(0.0) } else if s < 3.83 { 0.0 } else { ((s - 3.83) * 5.9).min(27.8) };
            mul(fwd, v)
        }, none);
        for poll in [4, 16] {
            for seed in [1, 2, 3] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &p, &jittered(8000, 12, 50, seed), poll, THR);
                assert!(jolts.is_empty(), "poll {poll} seed {seed}: {jolts:?}");
            }
        }
    }

    #[test]
    fn sustained_cornering_never_jolts() {
        // 80 km/h round a 42 m circle (1.2 g), 5 s, either way.
        for turn in [0.53f32, -0.53] {
            let p = path(6000, move |t| turn * t as f32 / 1000.0, |_, h| mul(axes(h).0, 22.2), none);
            for poll in [4, 16] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &p, &jittered(6000, 12, 40, 7), poll, THR);
                assert!(jolts.is_empty(), "turn {turn} poll {poll}: {jolts:?}");
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &p, &regular(6000, 17), poll, THR);
                assert!(jolts.is_empty(), "turn {turn} poll {poll} regular: {jolts:?}");
            }
        }
    }

    #[test]
    fn teleports_and_respawns_never_jolt() {
        // 50 km/h, then at 1 s the car is moved 1 m, 3 m or 200 m sideways (and goes on as before).
        for metres in [1.0f32, 3.0, 200.0] {
            let p = path(2500, |_| 0.0, |_, h| mul(axes(h).0, 13.9), move |t| if t >= 1000 { [metres, 0.0, 0.0] } else { [0.0; 3] });
            for frames in [regular(2500, 17), regular(2500, 33)] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &p, &frames, 4, THR);
                assert!(jolts.is_empty(), "{metres} m: {jolts:?}");
            }
        }
        // Respawned 50 m away, turned round, stopped.
        let p = path(2500, |t| if t >= 1000 { 3.0 } else { 0.0 }, |t, h| if t >= 1000 { [0.0; 3] } else { mul(axes(h).0, 20.0) },
            |t| if t >= 1000 { [30.0, -40.0, 2.0] } else { [0.0; 3] });
        let mut d = ImpactDetector::default();
        assert!(run(&mut d, &p, &regular(2500, 17), 4, THR).is_empty());
        assert!(d.restarts >= 1, "started over");
    }

    #[test]
    fn frame_time_jitter_and_poll_hitches_never_jolt() {
        let p = path(10_000, |_| 0.3, |_, h| mul(axes(h).0, 27.8), none);
        for poll in [4, 16] {
            for seed in [11, 12, 13, 14] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &p, &jittered(10_000, 8, 60, seed), poll, THR);
                assert!(jolts.is_empty(), "poll {poll} seed {seed}: {jolts:?}");
            }
        }
        // A poll 100 ms late (the poller hitched): the history starts over, no jolt.
        let mut d = ImpactDetector::default();
        let (fwd, right) = axes(0.3);
        let mut out = Vec::new();
        for k in 0..100u64 {
            let t = k * 16 + if k >= 50 { 100 } else { 0 };
            let err = if k == 50 { 116 } else { 16 };
            let pos = p.pos[t as usize];
            out.extend(d.feed(Frame { t_ms: t, err_ms: err, pos, right, fwd, up: [0.0, 0.0, 1.0] }, THR));
        }
        assert!(out.is_empty(), "{out:?}");
        assert!(d.restarts >= 1);
        // Garbage frames (NaN, frames going back in time) never jolt or panic.
        let mut d = ImpactDetector::default();
        for k in 0..50u64 {
            let mut pos = p.pos[(k * 16) as usize];
            if k % 7 == 3 {
                pos[0] = f32::NAN;
            }
            let t = if k % 11 == 5 { k * 16 - 40 } else { k * 16 };
            assert_eq!(d.feed(Frame { t_ms: t, err_ms: 16, pos, right, fwd, up: [0.0, 0.0, 1.0] }, THR), None);
        }
        assert_eq!(d.feed(Frame::default(), f32::NAN), None);
    }

    #[test]
    fn a_second_hit_within_150_ms_is_the_same_jolt() {
        let twice = |gap: u64| {
            path(2500, |_| 0.0, move |t, h| {
                let (fwd, right) = axes(h);
                let lat = if t >= 1000 + gap { 8.0 } else if t >= 1000 { 4.0 } else { 0.0 };
                add(mul(fwd, 13.9), mul(right, lat))
            }, none)
        };
        let mut d = ImpactDetector::default();
        assert_eq!(run(&mut d, &twice(60), &regular(2500, 17), 4, THR).len(), 1);
        let mut d = ImpactDetector::default();
        assert_eq!(run(&mut d, &twice(400), &regular(2500, 17), 4, THR).len(), 2);
    }

    #[test]
    fn a_lasting_change_of_game_speed_with_its_frame_rate_is_no_impact() {
        // The game's clock against the wall clock: from about 1 s each frame still moves the car one game step (`step`
        // ms of game time) but frames come every step / k ms of wall time, so the velocity per ms steps to k x v
        // along the travel (straight at 100 and 50 km/h, and in a turn).
        for (v, turn) in [(27.8f32, 0.0f32), (13.9, 0.0), (22.2, 0.3)] {
            let p = path(4000, move |t| turn * t as f32 / 1000.0, move |_, h| mul(axes(h).0, v), none);
            for k in [0.5f32, 0.7, 1.3, 1.6] {
                for step in [17u64, 33] {
                    // The new cadence starts at the last frame before 1 s (`f0`).
                    let mut frames: Vec<u64> = regular(1000, step);
                    let f0 = frames.last().copied().unwrap_or(0);
                    let wall = |n: u64| f0 + (n as f32 * step as f32 / k).round() as u64;
                    frames.extend((1..).map(wall).take_while(|&t| t <= 2400));
                    let sim = move |t: u64| if t <= f0 { t } else { f0 + ((t - f0) as f32 * k).round() as u64 };
                    let mut d = ImpactDetector::default();
                    let jolts = run_clock(&mut d, &p, &frames, 4, THR, sim);
                    assert!(jolts.is_empty(), "{v} m/s turn {turn} k {k} step {step}: {jolts:?}");
                }
            }
        }
    }

    #[test]
    fn a_hitch_with_a_clamped_game_step_is_no_impact() {
        // No frame for 60..90 ms after 1 s; the game then steps one clamped frame (exactly one game step, or a
        // partial catch-up) and goes on behind the clock.
        for hitch in [60u64, 75, 90] {
            for (step, v) in [(17u64, 27.8f32), (33, 27.8), (17, 13.9)] {
                let p = path(4000, |_| 0.2, move |_, h| mul(axes(h).0, v), none);
                let frames: Vec<u64> =
                    regular(2500, step).into_iter().filter(|t| !(1000..1000 + hitch).contains(t)).collect();
                let f0 = frames.iter().copied().filter(|&t| t < 1000).max().unwrap_or(0);
                let f1 = frames.iter().copied().find(|&t| t >= 1000 + hitch).unwrap_or(0);
                for lag in [hitch.saturating_sub(step), (f1 - f0).saturating_sub(step)] {
                    let sim = move |t: u64| if t < 1000 { t } else { t.saturating_sub(lag).max(1000) };
                    let mut d = ImpactDetector::default();
                    let jolts = run_clock(&mut d, &p, &frames, 4, THR, sim);
                    assert!(jolts.is_empty(), "hitch {hitch} step {step} lag {lag} {v} m/s: {jolts:?}");
                }
            }
        }
    }

    /// From `v0` m/s at 1 s to `v1` over `ramp` ms (0: at once), gaining `lat` m/s to the right meanwhile.
    fn crash(v0: f32, v1: f32, ramp: u64, lat: f32) -> Path {
        path(2500, |_| 0.0, move |t, h| {
            let (fwd, right) = axes(h);
            let share = if t < 1000 { 0.0 } else if ramp == 0 { 1.0 } else { ((t - 1000) as f32 / ramp as f32).min(1.0) };
            add(mul(fwd, v0 + (v1 - v0) * share), mul(right, lat * share))
        }, none)
    }

    #[test]
    fn head_on_and_frontal_crashes_at_speed_jolt() {
        // 50 and 100 km/h to a stop (at once and over 30..40 ms), 50 to 20 km/h, a slightly oblique stop.
        let cases = [
            (13.9f32, 0.0f32, 0u64, 0.0f32),
            (13.9, 0.0, 30, 0.0),
            (27.8, 0.0, 0, 0.0),
            (27.8, 0.0, 40, 0.0),
            (13.9, 5.6, 0, 0.0),
            (13.9, 5.6, 30, 0.0),
            (13.9, 0.0, 0, 2.0),
        ];
        for (v0, v1, ramp, lat) in cases {
            for step in [17u64, 33] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &crash(v0, v1, ramp, lat), &regular(2500, step), 4, THR);
                assert_eq!(jolts.len(), 1, "{v0} -> {v1} m/s over {ramp} ms, lateral {lat}, frames {step}: {jolts:?}");
                let (at, j) = jolts[0];
                assert!((1000..1250).contains(&at) && !j.kerb, "{v0} -> {v1} {ramp} {lat} {step}: {jolts:?}");
                if lat == 0.0 {
                    assert!(j.dir.abs() < THUD_DIR_FOR_TEST, "centred: {j:?}");
                }
            }
        }
    }

    #[test]
    fn crashes_jolt_with_jittered_frames_too() {
        for seed in 1..=8 {
            for (v0, v1, lat) in [(13.9f32, 0.0f32, 0.0f32), (27.8, 0.0, 0.0), (13.9, 5.6, 0.0), (13.9, 0.0, 2.0)] {
                let mut d = ImpactDetector::default();
                let jolts = run(&mut d, &crash(v0, v1, 0, lat), &jittered(2500, 12, 40, seed), 4, THR);
                assert_eq!(jolts.len(), 1, "seed {seed}: {v0} -> {v1}, lateral {lat}: {jolts:?}");
            }
        }
    }

    const THUD_DIR_FOR_TEST: f32 = 0.35;

    #[test]
    fn a_front_or_rear_hit_needs_the_higher_longitudinal_threshold() {
        // Stopped, shoved 2 m/s (about 3.3 g): forward it is under 1.6 x 2.5 g, to the side over 2.5 g.
        let ahead = shoved(0.0, 0.0, 1000, 0.0, 2.0);
        let side = shoved(0.0, 0.0, 1000, 2.0, 0.0);
        assert!(run(&mut ImpactDetector::default(), &ahead, &regular(2000, 17), 4, THR).is_empty());
        assert_eq!(run(&mut ImpactDetector::default(), &side, &regular(2000, 17), 4, THR).len(), 1, "side hits unchanged");
        let same = Thresholds { side_g: THR, long_g: THR };
        assert_eq!(run(&mut ImpactDetector::default(), &ahead, &regular(2000, 17), 4, same).len(), 1);
        let t: Thresholds = THR.into();
        assert_eq!((t.side_g, t.long_g), (THR, THR * LONG_SHARE));
    }

    #[test]
    fn a_stopped_car_says_so() {
        let mut d = ImpactDetector::default();
        assert!(d.stopped(), "no frames");
        let (fwd, right) = axes(0.0);
        let up = [0.0, 0.0, 1.0];
        d.feed(Frame { t_ms: 0, err_ms: 4, pos: [0.0; 3], right, fwd, up }, THR);
        d.feed(Frame { t_ms: 20, err_ms: 4, pos: [0.0, 0.002, 0.0], right, fwd, up }, THR);
        assert!(d.stopped(), "0.1 m/s");
        d.feed(Frame { t_ms: 40, err_ms: 4, pos: [0.0, 0.3, 0.0], right, fwd, up }, THR);
        assert!(!d.stopped(), "15 m/s");
        assert_eq!(d.frames(), 3);
        d.reset();
        assert_eq!(d.frames(), 0);
    }
}
