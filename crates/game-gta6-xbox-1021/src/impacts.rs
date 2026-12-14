//! Directional impacts on the speed thread: while impacts are on and the wheel drives, the vehicle's entity matrix
//! is polled about every [`IMPACT_POLL_MS`] (a frame's time is only known to a poll, so the finer the polls the
//! smaller the timing noise), its physics frames are fed to wheel-core's detector, and the jolts are published for
//! the runtime thread and logged (at most 2 a second). Reads only.
//!
//! The frames are timed by a game clock (real ms times the game's time scale, see [`ImpactFeed`]), so in slow
//! motion the detector works in game time: a hit at a scale of 0.1 reads as in normal play, and a jolt found then is
//! played stretched ([`crate::slowmo::stretch`]). wheel-core's detector is unchanged. Its cadence discriminator
//! (`clock_like`: the step per frame along the travel agrees while the frame interval shifts) still holds in game
//! time: a time-scale change seen in step with the matrix shrinks the game interval and the step per frame alike, so
//! the steps disagree and nothing is taken for the clock, while the velocity per game ms stays continuous (no
//! reading). An emulator stutter (frames rarer in real time, each one game step) is still a shifted interval with
//! the same step, as before. In normal play the game clock is the real ms.

use std::sync::atomic::{fence, AtomicBool, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};

use wheel_core::impact::{Frame, ImpactDetector, Jolt, Thresholds};

use crate::player::Stable;
use crate::slowmo::SlowGate;

/// The matrix poll while impacts are on (the speed itself is still sampled every 16 ms).
pub(crate) const IMPACT_POLL_MS: u64 = 4;
/// A stopped car's repeated position is fed as a still frame at most this often (ms); a moving car's repeated
/// position is a frozen frame (a game hitch) and is not fed.
pub(crate) const STILL_MS: u64 = 40;
/// At most one jolt line this often (ms).
const LOG_MS: u64 = 500;
/// Polls whose factor is kept: about 4 s at 4 ms. The look-back (230 game ms) fits for scales of at least about
/// 0.06 (230 / 4096); below, it is capped to the oldest poll kept.
const FACTORS_KEPT: usize = 1024;
/// A front/rear-only jolt is muted when the scale at its hit is under [`FAST_BELOW`] and changed by more than
/// [`FAST_CHANGE`] within [`FAST_SPAN_MS`] of game time before (see [`ImpactFeed::scale_changing_fast`]).
const FAST_BELOW: f32 = 0.9;
const FAST_CHANGE: f32 = 0.15;
const FAST_SPAN_MS: f64 = 150.0;

/// The frames of the vehicle the wheel drives, as the poller sees them.
#[derive(Debug, Default)]
pub(crate) struct ImpactFeed {
    veh: u64,
    /// The game clock at the last poll that read the matrix (a frame seen now happened since).
    last_poll: Option<f64>,
    /// The last position fed and when (real ms).
    last: Option<([f32; 3], u64)>,
    pub(crate) det: ImpactDetector,
    pub(crate) log: JoltLog,
    /// The game clock (game ms: the time scale integrated over the polls, as the speed track's), the real time it
    /// was last advanced and the factor then. The detector's frames are timed by it, so its velocities are in game
    /// time: continuous across a time-scale change seen in step with the matrix. In normal play it is the real ms
    /// since the first poll.
    clock: f64,
    clock_at: Option<u64>,
    clock_factor: f32,
    /// The factor at each poll by the game clock (the last [`FACTORS_KEPT`] polls).
    factors: std::collections::VecDeque<(f64, f32)>,
    /// A front/rear jolt muted for a fast-changing scale, not logged yet.
    fast_muted: Option<(f32, f32)>,
    /// The lateness given with the last frame (game ms; for the tests and the log).
    #[cfg_attr(not(test), allow(dead_code))]
    last_err: u64,
}

impl ImpactFeed {
    /// Everything forgotten but the log's pace and the game clock (impacts off, not driving, paused, a step edge).
    pub(crate) fn reset(&mut self) {
        let log = std::mem::take(&mut self.log);
        let (clock, clock_at, clock_factor) = (self.clock, self.clock_at, self.clock_factor);
        let factors = std::mem::take(&mut self.factors);
        *self = ImpactFeed { log, clock, clock_at, clock_factor, factors, ..ImpactFeed::default() };
    }

    /// One poll at `now_ms` in normal play (time scale 1.0): see [`ImpactFeed::poll_at`].
    #[cfg(test)]
    pub(crate) fn poll(&mut self, veh: u64, read: Stable, now_ms: u64, thresholds: impl Into<Thresholds>) -> Option<Jolt> {
        self.poll_at(veh, read, now_ms, 1.0, thresholds)
    }

    /// One poll at `now_ms`: the vehicle (0: none), its matrix read and the time scale's speed factor now (from
    /// [`crate::slowmo::speed_factor`]; 1.0 in normal play). Returns a jolt when the detector confirms one.
    pub(crate) fn poll_at(
        &mut self,
        veh: u64,
        read: Stable,
        now_ms: u64,
        factor: f32,
        thresholds: impl Into<Thresholds>,
    ) -> Option<Jolt> {
        // The game clock: the factor at both ends of the interval averaged (a ramp is linear between polls).
        let factor = crate::slowmo::speed_factor(Some(factor));
        if let Some(at) = self.clock_at {
            self.clock += 0.5 * f64::from(self.clock_factor + factor) * now_ms.saturating_sub(at) as f64;
            // Normal play at both ends: back to whole ms (after a slow motion the frames are timed, and their
            // lateness counted, exactly as in real time again).
            if self.clock_factor == 1.0 && factor == 1.0 {
                self.clock = self.clock.round();
            }
        }
        self.clock_at = Some(now_ms);
        self.clock_factor = factor;
        self.factors.push_back((self.clock, factor));
        if self.factors.len() > FACTORS_KEPT {
            self.factors.pop_front();
        }
        if veh != self.veh || veh == 0 {
            self.reset();
            self.veh = veh;
            if veh == 0 {
                return None;
            }
        }
        // The game kept writing the matrix: skip (the next frame's lateness then counts from the last good poll).
        let Stable::Read(m) = read else { return None };
        let game = self.clock;
        let err = self.last_poll.map_or(wheel_core::impact::MAX_ERR_MS, |g| game_err(game - g, g, game));
        self.last_err = err;
        self.last_poll = Some(game);
        let Some(m) = m.filter(|m| m.plausible()) else {
            self.det.reset();
            self.last = None;
            return None;
        };
        let [right, fwd, up, pos] = m.rows;
        if let Some((p, t)) = self.last {
            // No new frame; or the same place while moving: frozen (a hitch), never a stop.
            if crate::player::same_place(&p, &pos) && (now_ms.saturating_sub(t) < STILL_MS || !self.det.stopped()) {
                return None;
            }
        }
        self.last = Some((pos, now_ms));
        self.det.feed(Frame { t_ms: game.floor() as u64, err_ms: err, pos, right, fwd, up }, thresholds)
    }

    /// [`ImpactFeed::poll_at`] behind the slow-motion gate, at its factor: a jolt while it is muted (a step edge)
    /// is dropped; one let through is noted (a weapon wheel or aim starting just after cancels it) and, in slow
    /// motion, stretched ([`crate::slowmo::stretch`]) by the factor at the hit.
    pub(crate) fn poll_gated(
        &mut self,
        veh: u64,
        read: Stable,
        now_ms: u64,
        thresholds: impl Into<Thresholds>,
        gate: &mut SlowGate,
    ) -> Option<Jolt> {
        let factor = gate.factor();
        let j = self.poll_at(veh, read, now_ms, factor, thresholds)?;
        if gate.muted(now_ms) {
            return None;
        }
        // The hit lies between the velocity window and the confirmation window before now (game time).
        let (confirm, window) = (wheel_core::impact::CONFIRM_MS as f64, wheel_core::impact::WINDOW_MS as f64);
        let (hit_from, hit_to) = (self.clock - confirm - window, self.clock - confirm);
        if let Some(fast) = self.scale_changing_fast(&j, hit_from, hit_to) {
            self.fast_muted = Some(fast);
            return None;
        }
        gate.note_jolt(now_ms);
        // Stretched by the scale at the hit (the start of that span): a crash that starts a crash camera's ramp
        // plays nearly unstretched.
        let seen = self.factor_at(hit_from);
        Some(crate::slowmo::stretch(j, seen))
    }

    /// The muted front/rear jolt's scale change (from, to), once (for the log).
    pub(crate) fn take_fast_muted(&mut self) -> Option<(f32, f32)> {
        self.fast_muted.take()
    }

    /// For a front/rear-only jolt (no side kick, no kerb) whose hit lies in game time [`hit_from`, `hit_to`]: the
    /// scale change (from, to) if the scale was under [`FAST_BELOW`] all over that span and changed by more than
    /// [`FAST_CHANGE`] over it and the [`FAST_SPAN_MS`] before. That is a mis-clocked forward speed: the scale is
    /// read a little after the matrix changes, and low in a fast ramp (a hard ramp's floor, an aim's exit rising
    /// from 0.17) that lag makes a front/rear reading. A crash that starts a crash camera comes at the top of its
    /// ramp (at least 0.9): kept.
    fn scale_changing_fast(&self, j: &Jolt, hit_from: f64, hit_to: f64) -> Option<(f32, f32)> {
        if j.kerb || j.dir.abs() >= wheel_core::ffb::THUD_DIR {
            return None;
        }
        let span = |from: f64, to: f64| {
            let inside = self.factors.iter().filter(|&&(at, _)| at >= from && at <= to).map(|&(_, f)| f);
            inside.chain([self.factor_at(from), self.factor_at(to)]).fold((f32::MAX, f32::MIN), |(lo, hi), f| {
                (lo.min(f), hi.max(f))
            })
        };
        let (_, hit_max) = span(hit_from, hit_to);
        // Capped to the polls kept (a scale under about 0.06).
        let oldest = self.factors.front().map_or(f64::MIN, |&(at, _)| at);
        let from = (hit_from - FAST_SPAN_MS).max(oldest);
        let (lo, hi) = span(from, hit_to);
        (hit_max < FAST_BELOW && hi - lo > FAST_CHANGE).then(|| (self.factor_at(from), self.factor_at(hit_to)))
    }

    /// The factor at the game time `g` (the newest poll at or before it; the oldest kept if none; 1.0 if none).
    fn factor_at(&self, g: f64) -> f32 {
        self.factors.iter().rev().find(|&&(at, _)| at <= g).or(self.factors.front()).map_or(1.0, |&(_, f)| f)
    }
}

/// How late a frame seen now can be (game ms): the game time since the poll before (`interval`, between the clock
/// readings `from` and `to`). Whole readings (normal play): the interval itself, as in real time. Fractional ones (a
/// slow motion): rounded up, plus 1 for the frames' times being the clock floored.
fn game_err(interval: f64, from: f64, to: f64) -> u64 {
    if from.fract() == 0.0 && to.fract() == 0.0 {
        interval.max(0.0) as u64
    } else {
        interval.max(0.0).ceil() as u64 + 1
    }
}

/// The jolt lines, at most one every [`LOG_MS`] (with how many were not logged since).
#[derive(Debug, Default)]
pub(crate) struct JoltLog {
    last: Option<u64>,
    skipped: u32,
}

impl JoltLog {
    /// The line for a front/rear jolt muted while the scale went `from` → `to` (paced with the jolt lines).
    pub(crate) fn muted_line(&mut self, from: f32, to: f32, now_ms: u64) -> Option<String> {
        if self.last.is_some_and(|t| now_ms.saturating_sub(t) < LOG_MS) {
            self.skipped = self.skipped.saturating_add(1);
            return None;
        }
        self.last = Some(now_ms);
        let mut line = format!("impact: front/rear jolt muted (time scale changing fast: {from:.2} → {to:.2})");
        if self.skipped > 0 {
            line.push_str(&format!(" ({} not logged since)", std::mem::take(&mut self.skipped)));
        }
        Some(line)
    }

    /// The line for the jolt `j` at `now_ms` (with the thresholds), None while too soon after the last one.
    pub(crate) fn line(&mut self, j: &Jolt, now_ms: u64, thresholds: impl Into<Thresholds>) -> Option<String> {
        let thr = thresholds.into();
        if self.last.is_some_and(|t| now_ms.saturating_sub(t) < LOG_MS) {
            self.skipped = self.skipped.saturating_add(1);
            return None;
        }
        self.last = Some(now_ms);
        let what = if j.kerb {
            "kerb, back-and-forth".to_owned()
        } else if j.dir.abs() < wheel_core::ffb::THUD_DIR {
            "front or rear hit, back-and-forth".to_owned()
        } else {
            format!("kick {} (dir {:+.2})", if j.dir > 0.0 { "right" } else { "left" }, j.dir)
        };
        let [lat, lon, vert] = j.g;
        let mut line = format!(
            "impact: {what} {:.2} for {} ms (lateral {lat:+.1} g, longitudinal {lon:+.1} g, vertical {vert:+.1} g; \
             {:.1} g over the timing noise; thresholds {:.1} g side, {:.1} g front/rear)",
            j.magnitude, j.ms, j.g_net, thr.side_g, thr.long_g
        );
        if self.skipped > 0 {
            line.push_str(&format!(" ({} not logged since)", std::mem::take(&mut self.skipped)));
        }
        Some(line)
    }
}

/// A jolt in two words: direction and magnitude (f32 bits), length (ms) and the kerb flag.
pub(crate) fn pack_jolt(j: &Jolt) -> (u64, u64) {
    let a = (u64::from(j.dir.to_bits()) << 32) | u64::from(j.magnitude.to_bits());
    let b = u64::from(j.ms) | (u64::from(j.kerb) << 32);
    (a, b)
}

/// [`pack_jolt`] back; None if it does not hold a sane jolt.
pub(crate) fn unpack_jolt(a: u64, b: u64) -> Option<Jolt> {
    let dir = f32::from_bits((a >> 32) as u32);
    let magnitude = f32::from_bits(a as u32);
    let ms = b as u32;
    let kerb = (b >> 32) & 1 == 1;
    (ms > 0 && dir.is_finite() && magnitude.is_finite()).then_some(Jolt { dir, magnitude, ms, kerb, ..Jolt::default() })
}

/// Impacts on (set by the runtime each tick: `impacts = 1`, real wheel, force feedback on, driving) and the
/// thresholds (g, f32 bits: side, front/rear).
static ON: AtomicBool = AtomicBool::new(false);
static THRESHOLD: AtomicU64 = AtomicU64::new(0);
static THRESHOLD_LONG: AtomicU64 = AtomicU64::new(0);
/// The last jolt, a seqlock: the sequence is odd while it is written, even when whole (0: none yet, then 2 per
/// jolt); packed words, when (ms) and for which vehicle.
static JOLT_SEQ: AtomicU64 = AtomicU64::new(0);
static JOLT_A: AtomicU64 = AtomicU64::new(0);
static JOLT_B: AtomicU64 = AtomicU64::new(0);
static JOLT_AT: AtomicU64 = AtomicU64::new(0);
static JOLT_VEH: AtomicU64 = AtomicU64::new(0);
/// The number of the last jolt retracted (0: none): it was the slowdown of a slow motion, not a hit.
static RETRACTED: AtomicU64 = AtomicU64::new(0);

/// From the runtime, each tick: whether impacts are wanted now, and their thresholds (g: side, front/rear).
pub fn set_impacts(on: bool, threshold_g: f32, threshold_long_g: f32) {
    THRESHOLD.store(u64::from(threshold_g.to_bits()), Release);
    THRESHOLD_LONG.store(u64::from(threshold_long_g.to_bits()), Release);
    ON.store(on, Release);
}

pub(crate) fn enabled() -> bool {
    ON.load(Acquire)
}

/// The player rides as a passenger with `passenger_impacts = 1` (set by the runtime each tick): the impact poll and
/// the jolts follow the car the player sits in ([`crate::player::impact_vehicle`]). Off: the wheel vehicle only, as
/// before.
static RIDING: AtomicBool = AtomicBool::new(false);

/// From the runtime, each tick: whether the player rides as a passenger whose jolts are felt (or logged).
pub fn set_impacts_riding(riding: bool) {
    RIDING.store(riding, Release);
}

pub(crate) fn riding() -> bool {
    RIDING.load(Acquire)
}

fn thresholds() -> Thresholds {
    Thresholds {
        side_g: f32::from_bits(THRESHOLD.load(Acquire) as u32),
        long_g: f32::from_bits(THRESHOLD_LONG.load(Acquire) as u32),
    }
}

/// The last jolt's words, read whole: (jolt number from 1, word a, word b, when, vehicle); None before any or while
/// it is being written (odd sequence, or changed during the read: the next call has it).
fn read_words() -> Option<(u64, u64, u64, u64, u64)> {
    let s1 = JOLT_SEQ.load(Acquire);
    if s1 == 0 || s1 & 1 == 1 {
        return None;
    }
    let words = (JOLT_A.load(Relaxed), JOLT_B.load(Relaxed), JOLT_AT.load(Relaxed), JOLT_VEH.load(Relaxed));
    // The words are read before the sequence is read again.
    fence(Acquire);
    let s2 = JOLT_SEQ.load(Relaxed);
    (s1 == s2).then_some((s1 / 2, words.0, words.1, words.2, words.3))
}

/// The last jolt of the vehicle the wheel drives (or the one ridden as a passenger, [`crate::player::impact_vehicle`]):
/// (jolt number, jolt, age in ms); None before any, or for another vehicle. Cheap: from any thread. The caller plays
/// a jolt once per new number.
pub fn latest_jolt() -> Option<(u64, Jolt, u64)> {
    let (n, a, b, at, veh) = read_words()?;
    if n == retracted_jolt() {
        return None;
    }
    let cur = crate::player::impact_vehicle();
    if cur == 0 || veh != cur {
        return None;
    }
    Some((n, unpack_jolt(a, b)?, crate::player::ms().saturating_sub(at)))
}

/// The number of the last jolt retracted (0: none). A caller playing that jolt stops it; [`latest_jolt`] no longer
/// gives it. Cheap: from any thread.
pub fn retracted_jolt() -> u64 {
    RETRACTED.load(Acquire)
}

/// From the speed thread (the only writer): the last jolt published is retracted (a slow motion began right after
/// it).
pub(crate) fn retract() {
    if let Some((n, ..)) = read_words() {
        RETRACTED.store(n, Release);
    }
}

/// The only writer (the speed thread): the sequence goes odd, the words are written, then it goes even.
fn publish(veh: u64, j: &Jolt, now_ms: u64) {
    let (a, b) = pack_jolt(j);
    let s = JOLT_SEQ.load(Relaxed);
    // Even before (one writer); odd while writing (never 0 again: 0 means no jolt yet).
    let odd = s.wrapping_add(1) | 1;
    JOLT_SEQ.store(odd, Relaxed);
    // The odd sequence is seen before any word.
    fence(Release);
    JOLT_A.store(a, Relaxed);
    JOLT_B.store(b, Relaxed);
    JOLT_AT.store(now_ms, Relaxed);
    JOLT_VEH.store(veh, Relaxed);
    JOLT_SEQ.store(odd.wrapping_add(1), Release);
}

/// From the speed thread, every [`IMPACT_POLL_MS`] while impacts are on and the wheel drives (or the player rides): one
/// poll, behind the slow-motion gate.
#[cfg(windows)]
pub(crate) fn sample(feed: &mut ImpactFeed, gate: &mut SlowGate) {
    let veh = crate::player::impact_vehicle();
    let read = if veh == 0 {
        Stable::Read(None)
    } else {
        crate::player::read_matrix_stable(&crate::player::read_guarded, veh)
    };
    let now = crate::player::ms();
    let thr = thresholds();
    if let Some(j) = feed.poll_gated(veh, read, now, thr, gate) {
        publish(veh, &j, now);
        if let Some(line) = feed.log.line(&j, now, thr) {
            wheel_core::log::line(line);
        }
    }
    if let Some((from, to)) = feed.take_fast_muted() {
        if let Some(line) = feed.log.muted_line(from, to, now) {
            wheel_core::log::line(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::Matrix;

    const VEH: u64 = 0x4000_0000;
    const THR: f32 = 2.5;

    /// Every test touching the jolt statics (`JOLT_*`, `RETRACTED`) holds this, so they never interleave.
    fn jolt_statics() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A matrix heading north (+y), up +z, at `pos`.
    fn north(pos: [f32; 3]) -> Stable {
        Stable::Read(Some(Matrix { rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], pos] }))
    }

    /// Polls every 4 ms for `total` ms; the game writes a new frame every 17 ms at `pos(frame time)`. Returns the
    /// jolts.
    fn drive(feed: &mut ImpactFeed, total: u64, pos: impl Fn(u64) -> [f32; 3]) -> Vec<(u64, Jolt)> {
        let mut out = Vec::new();
        for now in (0..total).step_by(4) {
            let frame = now / 17 * 17;
            if let Some(j) = feed.poll(VEH, north(pos(frame)), now, THR) {
                out.push((now, j));
            }
        }
        out
    }

    #[test]
    fn matrix_frames_make_a_jolt_for_a_side_hit() {
        // North at 50 km/h; at 1 s shoved 4 m/s east (its right).
        let pos = |t: u64| {
            let s = t as f32 / 1000.0;
            let x = if s > 1.0 { 4.0 * (s - 1.0) } else { 0.0 };
            [100.0 + x, 13.9 * s, 5.0]
        };
        let mut feed = ImpactFeed::default();
        let jolts = drive(&mut feed, 2000, pos);
        assert_eq!(jolts.len(), 1, "{jolts:?}");
        assert!(jolts[0].1.dir > 0.5, "kick right: {jolts:?}");
        assert!((1000..1200).contains(&jolts[0].0));
    }

    #[test]
    fn a_stopped_car_feeds_still_frames_and_a_frozen_one_does_not() {
        let mut feed = ImpactFeed::default();
        assert!(drive(&mut feed, 400, |_| [10.0, 20.0, 5.0]).is_empty());
        // Polled every 4 ms for 400 ms, the same place: a still frame every 40 ms or so (not one per poll).
        assert!((8..=11).contains(&feed.det.frames()), "{}", feed.det.frames());
        // At 50 km/h the game freezes 300 ms (alt-tab, hitch), then goes on: never a jolt, the history starts over.
        let mut feed = ImpactFeed::default();
        let pos = |t: u64| {
            let s = (if t < 1000 { t } else if t < 1300 { 1000 } else { t - 300 }) as f32 / 1000.0;
            [0.0, 13.9 * s, 5.0]
        };
        assert!(drive(&mut feed, 2500, pos).is_empty());
        assert!(feed.det.restarts >= 1);
    }

    #[test]
    fn another_vehicle_an_unreadable_matrix_or_none_starts_over() {
        let mut feed = ImpactFeed::default();
        drive(&mut feed, 200, |t| [0.0, t as f32 * 0.01, 5.0]);
        assert!(feed.det.frames() > 5);
        assert_eq!(feed.poll(VEH + 0x1000, north([0.0, 0.0, 5.0]), 204, THR), None);
        assert_eq!(feed.det.frames(), 1, "another vehicle: its first frame only");
        assert_eq!(feed.poll(VEH + 0x1000, Stable::Read(None), 208, THR), None);
        assert_eq!(feed.det.frames(), 0, "unreadable");
        feed.poll(VEH + 0x1000, north([0.0, 0.0, 5.0]), 212, THR);
        let bad = Stable::Read(Some(Matrix { rows: [[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0; 3]] }));
        assert_eq!(feed.poll(VEH + 0x1000, bad, 216, THR), None);
        assert_eq!(feed.det.frames(), 0, "implausible");
        feed.poll(VEH, north([0.0, 0.0, 5.0]), 220, THR);
        assert_eq!(feed.poll(0, Stable::Read(None), 224, THR), None);
        assert_eq!(feed.det.frames(), 0, "on foot");
        // A torn read is skipped (nothing fed, nothing reset).
        feed.poll(VEH, north([0.0, 0.0, 5.0]), 228, THR);
        assert_eq!(feed.poll(VEH, Stable::Torn, 232, THR), None);
        assert_eq!(feed.det.frames(), 1);
        feed.reset();
        assert_eq!(feed.det.frames(), 0);
    }

    #[test]
    fn jolts_are_logged_at_most_twice_a_second_with_their_g() {
        let mut log = JoltLog::default();
        let side = Jolt { dir: 0.9, magnitude: 0.62, ms: 97, kerb: false, g: [6.1, -2.0, 0.3], g_net: 5.2 };
        let line = log.line(&side, 1000, THR).unwrap_or_default();
        assert!(line.contains("right") && line.contains("+6.1 g") && line.contains("-2.0 g") && line.contains("5.2 g"), "{line}");
        assert_eq!(log.line(&side, 1200, THR), None, "too soon");
        assert_eq!(log.line(&side, 1400, THR), None);
        let left = Jolt { dir: -0.7, ..side };
        let line = log.line(&left, 1500, THR).unwrap_or_default();
        assert!(line.contains("left") && line.contains("2 not logged"), "{line}");
        let kerb = Jolt { dir: 0.0, magnitude: 0.2, ms: 50, kerb: true, g: [0.1, 0.2, 3.4], g_net: 2.9 };
        assert!(log.line(&kerb, 2000, THR).is_some_and(|l| l.contains("kerb") && !l.contains("not logged")));
        let thud = Jolt { dir: 0.1, kerb: false, ..kerb };
        assert!(log.line(&thud, 2500, THR).is_some_and(|l| l.contains("front or rear")));
    }

    #[test]
    fn the_jolt_is_read_only_when_written_whole() {
        let _statics = jolt_statics();
        use std::sync::atomic::Ordering::SeqCst;
        let j = Jolt { dir: 0.5, magnitude: 0.4, ms: 80, ..Jolt::default() };
        publish(VEH, &j, 1234);
        let (n, a, b, at, veh) = read_words().expect("whole");
        assert!(n >= 1);
        let (pa, pb) = pack_jolt(&j);
        assert_eq!((a, b, at, veh), (pa, pb, 1234, VEH));
        // Half written (odd sequence): nothing until it is whole.
        JOLT_SEQ.fetch_add(1, SeqCst);
        assert_eq!(read_words(), None);
        JOLT_SEQ.fetch_add(1, SeqCst);
        assert_eq!(read_words().map(|w| w.0), Some(n + 1));
        publish(VEH, &j, 1300);
        assert_eq!(read_words().map(|w| (w.0, w.3)), Some((n + 2, 1300)), "one number per jolt");
    }

    /// A drive in real time (a poll every 4 ms up to `total`): the true time scale `scale(t)` and whether a step slot
    /// (weapon wheel, aim) is low `request(t)`, both read `lag` ms late; the game clock integrates the true scale
    /// (per ms); a frame every 17 ms (real) at the game position `pos(game seconds)`. Returns the jolts let through
    /// (real ms, jolt), a retracted one removed.
    fn sim(
        total: u64,
        scale: impl Fn(u64) -> f32,
        request: impl Fn(u64) -> bool,
        lag: u64,
        pos: impl Fn(f64) -> [f32; 3],
    ) -> Vec<(u64, Jolt)> {
        let mut game = vec![0.0f64; total as usize + 1];
        for t in 1..=total as usize {
            game[t] = game[t - 1] + f64::from(scale(t as u64 - 1)) / 1000.0;
        }
        let mut feed = ImpactFeed::default();
        let mut gate = SlowGate::default();
        let mut passed: Vec<(u64, Jolt)> = Vec::new();
        for now in (0..total).step_by(4) {
            let seen = now.saturating_sub(lag);
            if let Some(e) = gate.update(Some(scale(seen)), request(seen), now) {
                if e.step() {
                    feed.reset();
                }
                if e.cancel() {
                    passed.pop();
                }
            }
            let frame = now / 17 * 17;
            if let Some(j) = feed.poll_gated(VEH, north(pos(game[frame as usize])), now, THR, &mut gate) {
                passed.push((now, j));
            }
        }
        passed
    }

    /// Northward at `v` m/s (game time); from the game time `hit_g` (s), `side` m/s more to the east.
    fn shoved(v: f32, hit_g: f64, side: f32) -> impl Fn(f64) -> [f32; 3] {
        move |g: f64| {
            let x = if g > hit_g { side * (g - hit_g) as f32 } else { 0.0 };
            [100.0 + x, v * g as f32, 5.0]
        }
    }

    /// The game time (s) at real `t` for `scale`.
    fn game_at(t: u64, scale: impl Fn(u64) -> f32) -> f64 {
        (0..t).map(|u| f64::from(scale(u)) / 1000.0).sum()
    }

    #[test]
    fn a_weapon_wheel_step_makes_no_jolt_at_either_edge_and_a_later_hit_still_counts() {
        // 130 km/h; the weapon wheel slows the game 10x from 1000 to 4000 ms; a side hit at 5000 ms.
        let scale = |t: u64| if (1000..4000).contains(&t) { 0.1 } else { 1.0 };
        let request = |t: u64| (1000..4000).contains(&t);
        let pos = shoved(36.1, game_at(5000, scale), 4.0);
        // Ungated and in real time, the edges read as front/rear hits (runs 11 and 12).
        let mut feed = ImpactFeed::default();
        let ungated = drive(&mut feed, 4900, |t| pos(game_at(t, scale)));
        assert!(!ungated.is_empty(), "the scenario makes the false jolts");
        // The scale is seen `lag` ms after the matrix changed (run 12: 2-40 ms).
        for lag in [0u64, 2, 20, 40] {
            let passed = sim(6000, scale, request, lag, &pos);
            assert_eq!(passed.len(), 1, "lag {lag}: only the real hit: {passed:?}");
            assert!((5000..5200).contains(&passed[0].0) && passed[0].1.dir > 0.5, "lag {lag}: {passed:?}");
            assert_eq!(passed[0].1, stretch_none(passed[0].1), "normal play: not stretched");
        }
    }

    fn stretch_none(j: Jolt) -> Jolt {
        crate::slowmo::stretch(j, 1.0)
    }

    /// Run 13's crash camera: from 1000 ms the scale ramps 1.0 → 0.94 → … → 0.1 (crash slot low, no step slot).
    fn crash_cam(t: u64) -> f32 {
        if t < 1000 {
            1.0
        } else {
            (0.94 - (t - 1000) as f32 * 0.003).max(0.1)
        }
    }

    /// 180 km/h; a -40 g hit at the ramp `scale`'s first step (0.94, 1000 ms): 19 m/s lost at once, game time.
    fn crash_on(scale: fn(u64) -> f32) -> impl Fn(f64) -> [f32; 3] + Copy {
        let hit_g = game_at(1000, scale);
        move |g: f64| {
            let y = if g > hit_g { 50.0 * hit_g + 31.2 * (g - hit_g) } else { 50.0 * g };
            [100.0, y as f32, 5.0]
        }
    }

    /// The crash once, from 1000 ms, unstretched or slightly (at most 1.67x).
    fn the_crash_once(passed: &[(u64, Jolt)], what: &str) {
        assert_eq!(passed.len(), 1, "{what}: the crash, once: {passed:?}");
        let (at, j) = passed[0];
        assert!(at >= 1000 && j.dir.abs() < 0.3 && j.magnitude > 0.9, "{what}: {passed:?}");
        let base = wheel_core::impact::JOLT_MS + (wheel_core::impact::JOLT_MS_SPAN as f32 * j.magnitude).round() as u32;
        assert!((base..=base * 5 / 3).contains(&j.ms), "{what}: unstretched or slightly: {j:?}");
    }

    fn eased(t: u64) -> f32 {
        if t < 1000 {
            1.0
        } else {
            0.1 + 0.84 * (-((t - 1000) as f32) / 100.0).exp()
        }
    }

    #[test]
    fn a_crash_camera_ramp_keeps_the_real_crash_and_makes_no_false_jolt() {
        let straight = |g: f64| [100.0, 50.0 * g as f32, 5.0];
        // A linear ramp with a hard stop at 0.1; read 20 ms late, its floor makes a front/rear reading (a
        // mis-clocked forward speed), muted: the scale is low and changing fast.
        for lag in [0u64, 2, 20] {
            the_crash_once(&sim(3000, crash_cam, |_| false, lag, crash_on(crash_cam)), &format!("lag {lag}"));
            let quiet = sim(3000, crash_cam, |_| false, lag, straight);
            assert!(quiet.is_empty(), "lag {lag}: {quiet:?}");
        }
        // An eased ramp (0.94 down to 0.1, 100 ms time constant), read up to 40 ms late.
        for lag in [0u64, 20, 40] {
            the_crash_once(&sim(3000, eased, |_| false, lag, crash_on(eased)), &format!("eased, lag {lag}"));
            let quiet = sim(3000, eased, |_| false, lag, straight);
            // Read 40 ms late, the ramp's top (scale still at least 0.9) can read as a front/rear hit: kept by design,
            // a crash camera only starts with a real crash (which then gives one jolt, above). Nothing later.
            assert!(quiet.len() <= 1 && quiet.iter().all(|&(at, _)| at < 1300), "eased, lag {lag}: {quiet:?}");
        }
    }

    #[test]
    fn an_aim_exit_ramp_read_late_makes_no_jolt() {
        // Aim at 0.17 from 1000 ms, then back up to 1.0 over 600 ms from 3000 ms (130 km/h, read 20 ms late).
        let scale = |t: u64| match t {
            0..1000 => 1.0,
            1000..3000 => 0.17,
            _ => (0.17 + 0.83 * (t - 3000) as f32 / 600.0).min(1.0),
        };
        for lag in [2u64, 20, 40] {
            let passed = sim(6000, scale, move |t| scale(t) < 0.98, lag, |g: f64| [100.0, 36.1 * g as f32, 5.0]);
            assert!(passed.is_empty(), "lag {lag}: {passed:?}");
        }
    }

    #[test]
    fn a_side_kick_in_a_fast_ramp_still_plays() {
        // The hard crash-camera ramp read 20 ms late; a side hit at 1150 ms (scale about 0.49).
        let passed = sim(3000, crash_cam, |_| false, 20, shoved(36.1, game_at(1150, crash_cam), 8.0));
        assert_eq!(passed.len(), 1, "{passed:?}");
        assert!(passed[0].0 >= 1150 && passed[0].1.dir > 0.5, "{passed:?}");
    }

    #[test]
    fn normal_play_after_a_slow_motion_is_timed_as_before() {
        // A side hit 1000 ms into a drive; once fresh, once after 1 s of a slow motion at 0.13 (fractional clock).
        let pos = |t: u64| {
            let s = t as f32 / 1000.0;
            let x = if s > 1.0 { 4.0 * (s - 1.0) } else { 0.0 };
            [100.0 + x, 13.9 * s, 5.0]
        };
        let run = |feed: &mut ImpactFeed, start: u64| {
            let mut out = Vec::new();
            let mut errs = Vec::new();
            for t in (0..2000u64).step_by(4) {
                if let Some(j) = feed.poll_at(VEH, north(pos(t / 17 * 17)), start + t, 1.0, THR) {
                    out.push(j);
                }
                errs.push(feed.last_err);
            }
            (out, errs)
        };
        let (fresh, fresh_errs) = run(&mut ImpactFeed::default(), 0);
        let mut after = ImpactFeed::default();
        for t in (0..1000u64).step_by(4) {
            after.poll_at(0, Stable::Read(None), t, 0.13, THR);
        }
        assert!(after.clock.fract() != 0.0, "the slow motion left a fractional clock");
        let (later, later_errs) = run(&mut after, 1000);
        assert_eq!(after.clock.fract(), 0.0, "whole ms again");
        assert_eq!(fresh.len(), 1);
        assert_eq!(later, fresh, "the same jolt, the same strength");
        assert!(later_errs[10..].iter().all(|&e| e == 4), "err 4 ms at 4 ms polls: {:?}", &later_errs[..20]);
        assert_eq!(later_errs[10..], fresh_errs[10..]);
    }

    #[test]
    fn a_fast_scale_mute_is_logged_with_the_jolt_lines_pace() {
        let mut log = JoltLog::default();
        assert_eq!(
            log.muted_line(0.35, 0.62, 1000).as_deref(),
            Some("impact: front/rear jolt muted (time scale changing fast: 0.35 → 0.62)")
        );
        let j = Jolt { dir: 0.9, magnitude: 0.5, ms: 90, ..Jolt::default() };
        assert_eq!(log.line(&j, 1200, THR), None, "the same pace");
        assert!(log.muted_line(0.2, 0.5, 1300).is_none());
        assert!(log.line(&j, 1600, THR).is_some_and(|l| l.contains("2 not logged")));
        // The feed hands a mute over once.
        let mut feed = ImpactFeed { fast_muted: Some((0.1, 0.4)), ..ImpactFeed::default() };
        assert_eq!(feed.take_fast_muted(), Some((0.1, 0.4)));
        assert_eq!(feed.take_fast_muted(), None);
    }

    #[test]
    fn a_hit_in_steady_slow_motion_plays_slowed_at_the_same_strength() {
        // Weapon wheel at 0.1 from 1000 to 6000 ms; a hard side hit at 3000 ms (8 m/s in game time).
        let scale = |t: u64| if (1000..6000).contains(&t) { 0.1 } else { 1.0 };
        let request = |t: u64| (1000..6000).contains(&t);
        let passed = sim(6000, scale, request, 20, shoved(36.1, game_at(3000, scale), 8.0));
        assert_eq!(passed.len(), 1, "{passed:?}");
        let j = passed[0].1;
        // The same hit in normal play.
        let normal = sim(4000, |_| 1.0, |_| false, 0, shoved(36.1, 2.0, 8.0));
        assert_eq!(normal.len(), 1, "{normal:?}");
        let n = normal[0].1;
        assert!(j.dir > 0.5 && (j.magnitude - n.magnitude).abs() < 0.05, "{j:?} vs {n:?}");
        assert_eq!((n.ms, j.ms), (120, 300), "x2.5");
    }

    #[test]
    fn a_hit_600_ms_into_an_aim_plays_stretched() {
        // Aim: fc at 0.18 from 1000 ms; a side hit 600 ms in.
        let scale = |t: u64| if t >= 1000 { 0.18 } else { 1.0 };
        let passed = sim(4000, scale, |t| t >= 1000, 2, shoved(20.0, game_at(1600, scale), 8.0));
        assert_eq!(passed.len(), 1, "{passed:?}");
        assert!(passed[0].0 >= 1600 && passed[0].1.dir > 0.5, "{passed:?}");
        assert_eq!(passed[0].1.ms, 300, "1 / 0.18 capped at 2.5: {passed:?}");
    }

    #[test]
    fn a_muted_jolt_is_dropped_and_a_let_through_one_noted() {
        let pos = |t: u64| {
            let s = t as f32 / 1000.0;
            let x = if s > 1.0 { 4.0 * (s - 1.0) } else { 0.0 };
            [100.0 + x, 13.9 * s, 5.0]
        };
        let run = |gate: &mut SlowGate| {
            let mut feed = ImpactFeed::default();
            let mut out = Vec::new();
            for now in (0..2000u64).step_by(4) {
                if feed.poll_gated(VEH, north(pos(now / 17 * 17)), now, THR, gate).is_some() {
                    out.push(now);
                }
            }
            out
        };
        // A step's first 250 ms mute (here from 950 ms; the hit's jolt comes about 1050 ms).
        let mut gate = SlowGate::default();
        gate.update(Some(0.97), true, 950);
        assert!(run(&mut gate).is_empty(), "muted");
        let mut gate = SlowGate::default();
        let at = run(&mut gate);
        assert_eq!(at.len(), 1);
        // Noted: a weapon wheel 100 ms later cancels it.
        assert!(matches!(gate.update(Some(0.1), true, at[0] + 100), Some(crate::slowmo::Edge::Entered { cancel: true, .. })));
    }

    #[test]
    fn a_retracted_jolt_is_no_longer_given_and_the_player_stops_it() {
        let _statics = jolt_statics();
        let j = Jolt { dir: 0.5, magnitude: 0.4, ms: 80, ..Jolt::default() };
        publish(VEH, &j, 1234);
        let n = read_words().expect("whole").0;
        assert_ne!(retracted_jolt(), n);
        retract();
        assert_eq!(retracted_jolt(), n, "the player playing jolt n stops it");
        assert_eq!(read_words().map(|w| w.0), Some(n), "the words stay; latest_jolt skips it");
        publish(VEH, &j, 1300);
        assert_ne!(retracted_jolt(), n + 1, "a new jolt is not retracted");
    }

    #[test]
    fn a_jolt_round_trips_through_its_words() {
        let j = Jolt { dir: -0.75, magnitude: 0.5, ms: 90, kerb: false, g: [1.0, 2.0, 3.0], g_net: 4.0 };
        let (a, b) = pack_jolt(&j);
        let back = unpack_jolt(a, b).expect("sane");
        assert_eq!((back.dir, back.magnitude, back.ms, back.kerb), (-0.75, 0.5, 90, false));
        let k = Jolt { kerb: true, ms: 50, ..j };
        let (a, b) = pack_jolt(&k);
        assert!(unpack_jolt(a, b).is_some_and(|x| x.kerb && x.ms == 50));
        let nan = Jolt { dir: f32::NAN, ..j };
        let (a, b) = pack_jolt(&nan);
        assert_eq!(unpack_jolt(a, b), None);
        assert_eq!(unpack_jolt(0, 0), None, "no length: no jolt");
    }
}
