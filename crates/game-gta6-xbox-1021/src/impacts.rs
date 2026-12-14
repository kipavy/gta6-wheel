//! Directional impacts on the speed thread: while impacts are on and the wheel drives, the vehicle's entity matrix
//! is polled about every [`IMPACT_POLL_MS`] (a frame's time is only known to a poll, so the finer the polls the
//! smaller the timing noise), its physics frames are fed to wheel-core's detector, and the jolts are published for
//! the runtime thread and logged (at most 2 a second). Reads only.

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

/// The frames of the vehicle the wheel drives, as the poller sees them.
#[derive(Debug, Default)]
pub(crate) struct ImpactFeed {
    veh: u64,
    /// The last poll that read the matrix (a frame seen now happened since).
    last_poll: Option<u64>,
    /// The last position fed and when.
    last: Option<([f32; 3], u64)>,
    pub(crate) det: ImpactDetector,
    pub(crate) log: JoltLog,
}

impl ImpactFeed {
    /// Everything forgotten but the log's pace (impacts off, not driving, paused).
    pub(crate) fn reset(&mut self) {
        let log = std::mem::take(&mut self.log);
        *self = ImpactFeed { log, ..ImpactFeed::default() };
    }

    /// One poll at `now_ms`: the vehicle (0: none) and its matrix read. Returns a jolt when the detector confirms
    /// one.
    pub(crate) fn poll(&mut self, veh: u64, read: Stable, now_ms: u64, thresholds: impl Into<Thresholds>) -> Option<Jolt> {
        if veh != self.veh || veh == 0 {
            self.reset();
            self.veh = veh;
            if veh == 0 {
                return None;
            }
        }
        // The game kept writing the matrix: skip (the next frame's lateness then counts from the last good poll).
        let Stable::Read(m) = read else { return None };
        let err = self.last_poll.map_or(wheel_core::impact::MAX_ERR_MS, |t| now_ms.saturating_sub(t));
        self.last_poll = Some(now_ms);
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
        self.det.feed(Frame { t_ms: now_ms, err_ms: err, pos, right, fwd, up }, thresholds)
    }

    /// [`ImpactFeed::poll`] behind the slow-motion gate: a jolt while it is muted is dropped; one let through is
    /// noted (a slow motion starting just after cancels it).
    pub(crate) fn poll_gated(
        &mut self,
        veh: u64,
        read: Stable,
        now_ms: u64,
        thresholds: impl Into<Thresholds>,
        gate: &mut SlowGate,
    ) -> Option<Jolt> {
        let j = self.poll(veh, read, now_ms, thresholds)?;
        if gate.muted(now_ms) {
            return None;
        }
        gate.note_jolt(now_ms);
        Some(j)
    }
}

/// The jolt lines, at most one every [`LOG_MS`] (with how many were not logged since).
#[derive(Debug, Default)]
pub(crate) struct JoltLog {
    last: Option<u64>,
    skipped: u32,
}

impl JoltLog {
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

/// The last jolt of the vehicle the wheel drives: (jolt number, jolt, age in ms); None before any, or for another
/// vehicle. Cheap: from any thread. The caller plays a jolt once per new number.
pub fn latest_jolt() -> Option<(u64, Jolt, u64)> {
    let (n, a, b, at, veh) = read_words()?;
    if n == retracted_jolt() {
        return None;
    }
    let cur = crate::player::wheel_vehicle();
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

/// From the speed thread, every [`IMPACT_POLL_MS`] while impacts are on and the wheel drives: one poll, behind the
/// slow-motion gate.
#[cfg(windows)]
pub(crate) fn sample(feed: &mut ImpactFeed, gate: &mut SlowGate) {
    let veh = crate::player::wheel_vehicle();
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

    /// North at 130 km/h; the game slows 10x from 1000 to 4000 ms (matrix time); then at 5000 a real side hit.
    fn slow_motion_drive(t: u64) -> [f32; 3] {
        let s = t as f32 / 1000.0;
        let game = if s < 1.0 {
            s
        } else if s < 4.0 {
            1.0 + (s - 1.0) * 0.1
        } else {
            1.3 + (s - 4.0)
        };
        let x = if s > 5.0 { 4.0 * (s - 5.0) } else { 0.0 };
        [100.0 + x, 36.1 * game, 5.0]
    }

    #[test]
    fn slow_motion_makes_no_jolt_at_either_edge_and_a_later_hit_still_counts() {
        use crate::slowmo::Edge;
        // Ungated, the edges read as front/rear hits (runs 11 and 12).
        let mut feed = ImpactFeed::default();
        let ungated = drive(&mut feed, 4900, slow_motion_drive);
        assert!(!ungated.is_empty(), "the scenario makes the false jolts");
        // The scale is seen `lag` ms after the matrix slowed (run 12: 2-40 ms).
        for lag in [0u64, 2, 20, 40] {
            let mut feed = ImpactFeed::default();
            let mut gate = SlowGate::default();
            let mut passed: Vec<(u64, Jolt)> = Vec::new();
            for now in (0..6000u64).step_by(4) {
                let scale = if (1000 + lag..4000 + lag).contains(&now) { 0.1 } else { 1.0 };
                if let Some(e) = gate.update(Some(scale), scale < 1.0, now) {
                    feed.reset();
                    if let Edge::Entered { cancel: true, .. } = e {
                        passed.pop();
                    }
                }
                let frame = now / 17 * 17;
                if let Some(j) = feed.poll_gated(VEH, north(slow_motion_drive(frame)), now, THR, &mut gate) {
                    passed.push((now, j));
                }
            }
            assert_eq!(passed.len(), 1, "lag {lag}: only the real hit: {passed:?}");
            assert!((5000..5200).contains(&passed[0].0) && passed[0].1.dir > 0.5, "lag {lag}: {passed:?}");
        }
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
        let mut gate = SlowGate::default();
        gate.update(Some(0.1), false, 0);
        assert!(run(&mut gate).is_empty(), "slow motion the whole time");
        let mut gate = SlowGate::default();
        let at = run(&mut gate);
        assert_eq!(at.len(), 1);
        // Noted: a slow motion 100 ms later cancels it.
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
