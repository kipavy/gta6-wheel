//! The game's time scale: GTA VI's slow motion (weapon wheel, aiming from the car, crash camera) moves the vehicle
//! matrix about 10x less per real second at an unchanged frame rate. Read here (four f32 globals in the title
//! image's data, reads only), it mutes the impacts while the game is slowed (the matrix's slowdown at the start and
//! its speed-up at the end read as front/rear hits) and lets the speed track measure in game time.
//!
//! The core ([`ScaleSlots`], [`SlowGate`], [`slots_from`]) has no Windows calls so it is tested on the host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Release};

/// The time scale, RVAs in the title image's .data, each an f32 equal to 1.0 in normal play. Found by the research
/// time-scale scan in run 12 (`timescale:` lines): this one was exactly 0.100 during the weapon-wheel slow motion
/// (3 times, 3.9 to 5.4 s) and ramped down to 0.1 during the crash camera: probably the effective scale.
pub(crate) const SCALE_RVA: usize = 0x06df_5b80;
/// Run 12: a request slot that dipped during the crash camera (min 0.1).
pub(crate) const SCALE_CRASH_RVA: usize = 0x06dd_88f0;
/// Run 12: a request slot at exactly 0.100 during the weapon wheel.
pub(crate) const SCALE_WHEEL_RVA: usize = 0x06dd_88f4;
/// Run 12: a request slot that dipped while aiming a weapon from the car ("concentration", 0.155-0.413 ramps over
/// 2.7-4.1 s; the matrix speed fell by about 0.16-0.18 then). (0x68a94ac, 0.050 while aiming, is not the scale.)
pub(crate) const SCALE_AIM_RVA: usize = 0x06dd_88fc;
/// Every place read, in this order; the scale is the smallest valid value.
pub(crate) const SCALE_RVAS: [usize; 4] = [SCALE_RVA, SCALE_CRASH_RVA, SCALE_WHEEL_RVA, SCALE_AIM_RVA];
/// The three request slots are read as one 16-byte block from here (the f32 at +8 is not used).
pub(crate) const SLOTS_RVA: usize = SCALE_CRASH_RVA;
const SLOTS_LEN: usize = 16;
/// Each request slot's offset in the block.
const SLOT_OFFSETS: [usize; 3] = [SCALE_CRASH_RVA - SLOTS_RVA, SCALE_WHEEL_RVA - SLOTS_RVA, SCALE_AIM_RVA - SLOTS_RVA];
const _: () = assert!(SCALE_AIM_RVA + 4 - SLOTS_RVA <= SLOTS_LEN);
/// A value counts only in this range (finite); any other is ignored, as if it were 1.0.
pub(crate) const SCALE_MIN: f32 = 0.01;
pub(crate) const SCALE_MAX: f32 = 1.0;
/// Below this the game is in slow motion.
pub(crate) const SLOW_BELOW: f32 = 0.98;
/// A slow motion ends at or above this (hysteresis), or after [`MISSED_EXIT`] failed reads in a row.
pub(crate) const SLOW_EXIT: f32 = 0.99;
const MISSED_EXIT: u32 = 2;
/// After a step edge (weapon wheel, aim) the jolts stay muted this long (ms): after its exit, and after its entry.
pub(crate) const HOLD_MS: u64 = 400;
pub(crate) const STEP_MUTE_MS: u64 = 250;
/// A jolt detected in slow motion is stretched by 1 / scale, at most this much (120 ms becomes 300 ms).
pub(crate) const MAX_STRETCH: f32 = 2.5;
/// A jolt this recent (ms) when a weapon wheel or aim drops the scale was the slowdown itself: cancelled (run 12:
/// the dip is seen 2-40 ms after the matrix slowed).
pub(crate) const CANCEL_MS: u64 = 150;
/// In slow motion, a speed reading past this (km/h, either way) is an outlier.
pub(crate) const MAX_KMH: f32 = 400.0;
/// A slow motion this long (ms) is told once (a slot stuck low would keep the jolts slowed).
pub(crate) const LONG_MS: u64 = 20_000;

fn in_range(v: f32) -> bool {
    v.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&v)
}

/// The four values from the main read and the 16-byte block (None: that read failed), in [`SCALE_RVAS`] order.
pub(crate) fn slots_from(main: Option<[u8; 4]>, block: Option<[u8; SLOTS_LEN]>) -> [Option<f32>; 4] {
    let mut out = [None; 4];
    out[0] = main.map(f32::from_le_bytes);
    if let Some(b) = block {
        for (o, off) in out[1..].iter_mut().zip(SLOT_OFFSETS) {
            *o = Some(f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]));
        }
    }
    out
}

/// The slots read so far: each counts toward the scale only once it has been seen at exactly 1.0 (since the image
/// was found), so a slot not initialised yet, or that is not a scale, never mutes the impacts.
#[derive(Debug, Default)]
pub(crate) struct ScaleSlots {
    armed: [bool; 4],
    /// The slot giving the scale on the last read (RVA, value), if below 1.0.
    lowest: Option<(usize, f32)>,
    /// On the last read, a request slot of the player's own (weapon wheel, aim) was below [`SLOW_BELOW`].
    request_low: bool,
    /// Slots armed and not told yet.
    newly_armed: [bool; 4],
}

/// The request slots the player triggers (weapon wheel, aim), as indexes in [`SCALE_RVAS`]: a slow motion from
/// one of them follows no crash, so a jolt just before it was its slowdown. The crash camera's slot and the main
/// scale follow a real crash.
const REQUEST_SLOTS: [usize; 2] = [2, 3];
const _: () = assert!(SCALE_RVAS[2] == SCALE_WHEEL_RVA && SCALE_RVAS[3] == SCALE_AIM_RVA);

impl ScaleSlots {
    /// The scale from the values read (in [`SCALE_RVAS`] order; None: a read failed): the smallest valid value of
    /// an armed slot, an out-of-range value counting as 1.0; None if every read failed.
    pub(crate) fn scale(&mut self, reads: &[Option<f32>; 4]) -> Option<f32> {
        let mut any = false;
        let mut min = SCALE_MAX;
        self.lowest = None;
        self.request_low = false;
        for (i, r) in reads.iter().enumerate() {
            let Some(v) = *r else { continue };
            any = true;
            if v == 1.0 && !self.armed[i] {
                self.armed[i] = true;
                self.newly_armed[i] = true;
            }
            if !(self.armed[i] && in_range(v)) {
                continue;
            }
            if v < min {
                min = v;
                self.lowest = Some((SCALE_RVAS[i], v));
            }
            if v < SLOW_BELOW && REQUEST_SLOTS.contains(&i) {
                self.request_low = true;
            }
        }
        any.then_some(min)
    }

    /// On the last read, the weapon wheel's or the aim's slot was below [`SLOW_BELOW`] (armed, in range).
    pub(crate) fn request_low(&self) -> bool {
        self.request_low
    }

    /// One line per slot the first time it arms.
    pub(crate) fn armed_lines(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (i, n) in self.newly_armed.iter_mut().enumerate() {
            if std::mem::take(n) {
                out.push(format!("time scale: slot base+{:#x} armed (seen at 1.0)", SCALE_RVAS[i]));
            }
        }
        out
    }

    /// The slot giving the scale on the last read (RVA, value); None when the scale is 1.0.
    pub(crate) fn lowest(&self) -> Option<(usize, f32)> {
        self.lowest
    }
}

/// What divides the matrix speed: the scale while valid and below [`SLOW_BELOW`], else 1.0 (never divided).
pub(crate) fn speed_factor(scale: Option<f32>) -> f32 {
    match scale {
        Some(s) if s.is_finite() && s >= SCALE_MIN && s < SLOW_BELOW => s,
        _ => 1.0,
    }
}

/// A speed reading (km/h along each axis) taken while slowed by `factor` that is past ±[`MAX_KMH`]: an outlier.
pub(crate) fn past_clamp(raw: &[f32; 3], factor: f32) -> bool {
    speed_factor(Some(factor)) < 1.0 && raw.iter().any(|v| !(v.abs() <= MAX_KMH))
}

/// A jolt detected at the speed factor `factor` (from [`speed_factor`]): in slow motion its length is multiplied by
/// min(1 / factor, [`MAX_STRETCH`]) (the same strength and envelope, played slowed); unchanged otherwise.
pub(crate) fn stretch(mut j: wheel_core::impact::Jolt, factor: f32) -> wheel_core::impact::Jolt {
    let f = speed_factor(Some(factor));
    if f < 1.0 {
        let k = (1.0 / f).min(MAX_STRETCH);
        j.ms = (j.ms as f32 * k).round().min(u32::MAX as f32) as u32;
    }
    j
}

/// A slow-motion edge. A step slow motion (the weapon wheel's or the aim's slot low at the drop or within
/// [`REQUEST_LATE_MS`]) steps the scale at once, and the scale is read 2-40 ms after the matrix changed: its edges
/// make false jolts, so they are muted and the impact history restarts there. A ramp slow motion (the crash camera:
/// only its slot and the main scale low) changes the scale gradually after a real crash: nothing is muted, reset or
/// retracted, the detection goes on in game time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edge {
    /// The scale dropped below [`SLOW_BELOW`]; `step` as above; `cancel` (a step only): the last jolt was at most
    /// [`CANCEL_MS`] before, retract it.
    Entered { scale: f32, step: bool, cancel: bool },
    /// A request slot went low within [`REQUEST_LATE_MS`] of the drop: a step slow motion after all (mute, restart,
    /// and retract the jolt just before the drop if `cancel`).
    BecameStep { cancel: bool },
    /// The scale is back (or no longer readable) after `after_ms` of slow motion, having gone down to `min`.
    Exited { scale: f32, after_ms: u64, min: f32, step: bool },
}

impl Edge {
    /// A step edge: the impact feed and the speed track restart.
    pub(crate) fn step(&self) -> bool {
        matches!(self, Edge::Entered { step: true, .. } | Edge::BecameStep { .. } | Edge::Exited { step: true, .. })
    }

    /// The jolt just before is retracted.
    pub(crate) fn cancel(&self) -> bool {
        matches!(self, Edge::Entered { cancel: true, .. } | Edge::BecameStep { cancel: true })
    }
}

/// A request slot seen low this long (ms) after the drop still makes it a step slow motion.
pub(crate) const REQUEST_LATE_MS: u64 = 100;
/// Entry lines logged at most this many per second (a flicker); the others are counted on the next line. Exits
/// are always logged.
const ENTRIES_PER_S: usize = 3;

/// The slow-motion state on the speed thread: which jolts pass, the speed factor, the edges.
#[derive(Debug, Default)]
pub(crate) struct SlowGate {
    slow: bool,
    /// When the slow motion began.
    since: u64,
    /// The scale while slow, and the lowest in this slow motion.
    scale: Option<f32>,
    min: f32,
    /// This slow motion is a step one (weapon wheel, aim).
    step: bool,
    /// Jolts muted until then (after a step edge); when the last slow motion ended.
    mute_until: Option<u64>,
    back_at: Option<u64>,
    /// The last jolt let through.
    last_jolt: Option<u64>,
    /// The last entry lines told (for the limiter), and the entries not told since the last line.
    entry_lines: [Option<u64>; ENTRIES_PER_S],
    not_told: u32,
    /// This slow motion's [`LONG_MS`] line was told.
    long_told: bool,
    /// Failed reads in a row.
    missed: u32,
}

impl SlowGate {
    /// The scale read at `now_ms` (None: not readable, as 1.0), and whether a request slot is low (from
    /// [`ScaleSlots::request_low`]). Returns the edge crossed, if any.
    pub(crate) fn update(&mut self, scale: Option<f32>, request_low: bool, now_ms: u64) -> Option<Edge> {
        // A single failed read says nothing (the state is kept); two in a row count as normal play (an exit).
        let s = match scale {
            Some(s) => {
                self.missed = 0;
                s
            }
            None => {
                self.missed = self.missed.saturating_add(1);
                if !(self.slow && self.missed >= MISSED_EXIT) {
                    return None;
                }
                1.0
            }
        };
        // Hysteresis: in below [`SLOW_BELOW`], out at or above [`SLOW_EXIT`] (a value flickering around 0.98 is
        // one slow motion).
        let slow_now = if self.slow { s >= SCALE_MIN && s < SLOW_EXIT } else { speed_factor(Some(s)) < 1.0 };
        if slow_now {
            self.scale = Some(s);
        }
        // The jolt confirmed just before the drop (at most [`CANCEL_MS`] before it, never one let through after it).
        let recent = |g: &SlowGate| g.last_jolt.is_some_and(|t| t <= g.since && t.saturating_add(CANCEL_MS) >= g.since);
        match (self.slow, slow_now) {
            (false, true) => {
                self.slow = true;
                self.since = now_ms;
                self.min = s;
                self.step = request_low;
                self.long_told = false;
                let cancel = request_low && recent(self);
                if request_low {
                    self.mute_for(now_ms.saturating_add(STEP_MUTE_MS));
                }
                if cancel {
                    self.last_jolt = None;
                }
                Some(Edge::Entered { scale: s, step: request_low, cancel })
            }
            (true, false) => {
                self.slow = false;
                self.scale = None;
                self.back_at = Some(now_ms);
                if self.step {
                    self.mute_for(now_ms.saturating_add(HOLD_MS));
                }
                let after_ms = now_ms.saturating_sub(self.since);
                Some(Edge::Exited { scale: s, after_ms, min: self.min, step: self.step })
            }
            (true, true) => {
                self.min = self.min.min(s);
                if request_low && !self.step && now_ms.saturating_sub(self.since) <= REQUEST_LATE_MS {
                    self.step = true;
                    self.mute_for(self.since.saturating_add(STEP_MUTE_MS));
                    let cancel = recent(self);
                    if cancel {
                        self.last_jolt = None;
                    }
                    return Some(Edge::BecameStep { cancel });
                }
                None
            }
            (false, false) => None,
        }
    }

    /// Jolts muted until at least `until`.
    fn mute_for(&mut self, until: u64) {
        self.mute_until = Some(self.mute_until.map_or(until, |t| t.max(until)));
    }

    /// In slow motion now, or since when it last ended (for the matrix trust pause).
    pub(crate) fn state(&self) -> (bool, Option<u64>) {
        (self.slow, self.back_at)
    }

    /// Whether a jolt seen at `now_ms` is dropped: within [`STEP_MUTE_MS`] of a step slow motion's entry or
    /// [`HOLD_MS`] of its exit. A ramp slow motion (crash camera) mutes nothing.
    pub(crate) fn muted(&self, now_ms: u64) -> bool {
        self.mute_until.is_some_and(|t| now_ms < t)
    }

    /// A jolt was let through at `now_ms` (for the retroactive cancel).
    pub(crate) fn note_jolt(&mut self, now_ms: u64) {
        self.last_jolt = Some(now_ms);
    }

    /// What divides the matrix speed now (1.0 unless slowed).
    pub(crate) fn factor(&self) -> f32 {
        if self.slow {
            speed_factor(self.scale)
        } else {
            1.0
        }
    }

    #[cfg(test)]
    pub(crate) fn slow(&self) -> bool {
        self.slow
    }

    /// The log line for `edge` at `now_ms`. Every exit and every step change is told; an entry too, unless
    /// [`ENTRIES_PER_S`] entries were already told in the last second (a flicker): then it is counted on the next
    /// line.
    pub(crate) fn line(&mut self, edge: &Edge, now_ms: u64) -> Option<String> {
        const CANCELLED: &str = " (the jolt just before it cancelled)";
        let mut line = match *edge {
            Edge::Entered { scale, step, cancel } => {
                let busy = self.entry_lines.iter().all(|t| t.is_some_and(|t| now_ms.saturating_sub(t) < 1000));
                if busy {
                    self.not_told = self.not_told.saturating_add(1);
                    return None;
                }
                if let Some(oldest) = self.entry_lines.iter_mut().min_by_key(|t| t.unwrap_or(0)) {
                    *oldest = Some(now_ms);
                }
                let kind = if step { ", weapon wheel or aim: its edges muted" } else { "" };
                let mut line = format!("time scale: {scale:.2} (slow motion{kind}): jolts slowed, speeds scaled");
                if cancel {
                    line.push_str(CANCELLED);
                }
                line
            }
            Edge::BecameStep { cancel } => {
                let mut line = "time scale: weapon wheel or aim slow motion: its edges muted".to_owned();
                if cancel {
                    line.push_str(CANCELLED);
                }
                line
            }
            Edge::Exited { scale, after_ms, min, .. } => {
                // Back means at or above the exit threshold: told as 1.00.
                let back = if scale >= SLOW_EXIT { 1.0 } else { scale };
                format!("time scale: back to {back:.2} after {after_ms} ms (min {min:.2})")
            }
        };
        if self.not_told > 0 {
            let n = std::mem::take(&mut self.not_told);
            line.push_str(&format!(" ({n} slow-motion {} not logged since)", if n == 1 { "entry" } else { "entries" }));
        }
        Some(line)
    }

    /// Once per slow motion lasting [`LONG_MS`]: the line naming the slot that holds it (`lowest`, from
    /// [`ScaleSlots::lowest`]).
    pub(crate) fn long_line(&mut self, now_ms: u64, lowest: Option<(usize, f32)>) -> Option<String> {
        if !self.slow || self.long_told || now_ms.saturating_sub(self.since) < LONG_MS {
            return None;
        }
        self.long_told = true;
        let slot = lowest.map_or_else(|| "unknown slot".to_owned(), |(rva, v)| format!("slot base+{rva:#x}={v:.2}"));
        Some(format!("time scale: slow motion for {} s ({slot}): jolts stay slowed", LONG_MS / 1000))
    }
}

/// The startup line, once, from the first values read (in [`SCALE_RVAS`] order).
pub(crate) fn startup_line(reads: &[Option<f32>; 4]) -> String {
    if reads.iter().all(Option::is_none) {
        "time scale: not readable (impacts not muted in slow motion)".to_owned()
    } else if reads.iter().flatten().all(|&v| !in_range(v)) {
        "time scale: slots not initialised yet (will count once seen at 1.0)".to_owned()
    } else {
        format!("time scale: read at base+{SCALE_RVA:#x} (+{} request slots)", SCALE_RVAS.len() - 1)
    }
}

/// The title image's base (0: not known yet).
static BASE: AtomicUsize = AtomicUsize::new(0);
/// The gate in one word: [`IN_SLOW_MOTION`] while slowed, else when the last slow motion ended (ms since start,
/// plus 1; 0: never).
static GATE_STATE: AtomicU64 = AtomicU64::new(0);
const IN_SLOW_MOTION: u64 = u64::MAX;

/// The word for the gate's state (see [`GATE_STATE`]).
fn gate_word((slow, back_at): (bool, Option<u64>)) -> u64 {
    if slow {
        IN_SLOW_MOTION
    } else {
        back_at.map_or(0, |t| t.saturating_add(1).min(IN_SLOW_MOTION - 1))
    }
}

/// Whether the word says "in slow motion, or ended less than `ms` before `now_ms`".
fn within(word: u64, now_ms: u64, ms: u64) -> bool {
    word == IN_SLOW_MOTION || (word != 0 && now_ms.saturating_sub(word - 1) < ms)
}

/// From the speed thread after each gate update.
pub(crate) fn publish_gate(gate: &SlowGate) {
    GATE_STATE.store(gate_word(gate.state()), Release);
    TIME_FACTOR.store(gate.factor().to_bits(), Release);
}

/// The game's time factor as the speed thread last saw it (f32 bits; 1.0 until then).
static TIME_FACTOR: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// The game's time stands still (a pause: the main scale reads 0), as the speed thread last read it.
static TIME_STOPPED: AtomicBool = AtomicBool::new(false);

/// Whether the values read say time stands still: the main scale (the first, [`SCALE_RVA`]) reads 0 (under
/// [`SCALE_MIN`], finite, not negative). Unreadable: not stopped (the walk's pause flags still apply).
pub(crate) fn stopped(reads: &[Option<f32>; 4]) -> bool {
    reads[0].is_some_and(|v| v.is_finite() && (0.0..SCALE_MIN).contains(&v))
}

/// From the speed thread after each read of the scale.
pub(crate) fn publish_stopped(reads: &[Option<f32>; 4]) {
    TIME_STOPPED.store(stopped(reads), Release);
}

/// Whether the game's time stands still now (its main scale read 0 on the speed thread's last read). Cheap.
pub(crate) fn time_stopped() -> bool {
    TIME_STOPPED.load(Acquire)
}

/// How fast game time runs against real time: 1.0, or the scale while in slow motion (what slows the jolts). The
/// tyre vibrations run in game time with it. Cheap: from any thread.
pub fn time_factor() -> f32 {
    let f = f32::from_bits(TIME_FACTOR.load(Acquire));
    if f.is_finite() && f > 0.0 {
        f.min(1.0)
    } else {
        1.0
    }
}

/// Whether the game is in slow motion now, or left it less than `ms` ago (as last seen by the speed thread). Cheap:
/// from any thread.
pub fn slow_motion_within(ms: u64) -> bool {
    within(GATE_STATE.load(Acquire), crate::player::ms(), ms)
}

/// The image base the scale is read from (from the poller's start).
pub(crate) fn set_base(base: usize) {
    BASE.store(base, Release);
}

/// The four values now, in [`SCALE_RVAS`] order (guarded reads: the main scale, then the request slots as one
/// 16-byte block); all None if the image is not known or the reads fail.
#[cfg(windows)]
pub(crate) fn read_slots() -> [Option<f32>; 4] {
    let base = BASE.load(Acquire);
    if base == 0 {
        return [None; 4];
    }
    let mut main = [0u8; 4];
    let mut block = [0u8; SLOTS_LEN];
    let main = crate::image::read_into(base + SCALE_RVA, &mut main).then_some(main);
    let block = crate::image::read_into(base + SLOTS_RVA, &mut block).then_some(block);
    slots_from(main, block)
}

/// The time scale now: [`read_slots`] through `slots` (see [`ScaleSlots::scale`]), with the values read.
#[cfg(windows)]
pub(crate) fn time_scale(slots: &mut ScaleSlots) -> (Option<f32>, [Option<f32>; 4]) {
    let reads = read_slots();
    (slots.scale(&reads), reads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_main_scale_is_time_standing_still() {
        assert!(stopped(&[Some(0.0), Some(1.0), Some(1.0), Some(1.0)]));
        assert!(stopped(&[Some(0.001), None, None, None]));
        for r in [Some(1.0), Some(0.3), Some(SCALE_MIN), Some(-1.0), Some(f32::NAN), None] {
            assert!(!stopped(&[r, Some(0.0), Some(0.0), Some(0.0)]), "{r:?}");
        }
    }

    /// Slots all seen at 1.0 first.
    fn armed() -> ScaleSlots {
        let mut s = ScaleSlots::default();
        s.scale(&[Some(1.0); 4]);
        s
    }

    #[test]
    fn the_scale_is_the_smallest_valid_value() {
        let mut s = armed();
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(1.0)]), Some(1.0));
        assert_eq!(s.lowest(), None);
        assert_eq!(s.scale(&[Some(0.1), Some(1.0), Some(0.1), Some(1.0)]), Some(0.1));
        assert_eq!(s.lowest(), Some((SCALE_RVA, 0.1)), "the first slot at the minimum");
        assert_eq!(s.scale(&[Some(1.0), None, Some(0.4), Some(0.155)]), Some(0.155));
        assert_eq!(s.lowest(), Some((SCALE_AIM_RVA, 0.155)));
        // Out of range or not finite: ignored, as 1.0.
        assert_eq!(s.scale(&[Some(0.0), Some(1.0), Some(1.0), Some(1.0)]), Some(1.0), "a pause's 0 is not a scale");
        assert_eq!(s.scale(&[Some(0.005), Some(-0.5), Some(2.0), Some(f32::NAN)]), Some(1.0));
        assert_eq!(s.scale(&[Some(f32::INFINITY), Some(0.01), None, None]), Some(0.01), "0.01 is in range");
        assert_eq!(s.scale(&[None, None, None, None]), None, "every read failed");
    }

    #[test]
    fn a_slot_counts_only_once_seen_at_one() {
        let mut s = ScaleSlots::default();
        // Not initialised (0.0) or at a value never seen at 1.0: not counted.
        assert_eq!(s.scale(&[Some(0.0), Some(0.5), Some(0.0), Some(0.3)]), Some(1.0));
        assert_eq!(s.scale(&[Some(1.0), Some(0.5), Some(0.0), Some(0.3)]), Some(1.0), "slot 0 armed now");
        assert_eq!(s.scale(&[Some(0.1), Some(0.5), Some(0.1), Some(0.3)]), Some(0.1), "slot 0 counts");
        assert_eq!(s.scale(&[Some(1.0), Some(0.5), Some(0.1), Some(0.3)]), Some(1.0), "slot 2 not armed");
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(0.3)]), Some(1.0), "slot 3 never seen at 1.0");
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(1.0)]), Some(1.0));
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(0.3)]), Some(0.3), "slot 3 armed now");
        assert_eq!(s.lowest(), Some((SCALE_AIM_RVA, 0.3)));
        // A failed read keeps a slot armed.
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), None]), Some(1.0));
        assert_eq!(s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(0.2)]), Some(0.2));
    }

    #[test]
    fn the_slots_come_from_two_reads() {
        let mut block = [0u8; 16];
        block[0..4].copy_from_slice(&0.1f32.to_le_bytes());
        block[4..8].copy_from_slice(&0.2f32.to_le_bytes());
        block[8..12].copy_from_slice(&0.9f32.to_le_bytes());
        block[12..16].copy_from_slice(&0.3f32.to_le_bytes());
        let main = Some(1.0f32.to_le_bytes());
        assert_eq!(slots_from(main, Some(block)), [Some(1.0), Some(0.1), Some(0.2), Some(0.3)], "+8 skipped");
        assert_eq!(slots_from(None, Some(block))[0], None);
        assert_eq!(slots_from(main, None), [Some(1.0), None, None, None]);
    }

    #[test]
    fn the_speed_is_divided_only_in_slow_motion_and_past_400_is_an_outlier() {
        assert_eq!(speed_factor(None), 1.0);
        assert_eq!(speed_factor(Some(1.0)), 1.0);
        assert_eq!(speed_factor(Some(0.98)), 1.0, "0.98 is not slow");
        assert_eq!(speed_factor(Some(0.1)), 0.1);
        assert_eq!(speed_factor(Some(0.0)), 1.0);
        assert_eq!(speed_factor(Some(f32::NAN)), 1.0);
        assert!(past_clamp(&[0.0, 401.0, 0.0], 0.1));
        assert!(past_clamp(&[-401.0, 0.0, 0.0], 0.1));
        assert!(past_clamp(&[0.0, f32::NAN, 0.0], 0.1));
        assert!(!past_clamp(&[0.0, 400.0, 0.0], 0.1));
        assert!(!past_clamp(&[0.0, 500.0, 0.0], 1.0), "never outside slow motion");
        assert!(!past_clamp(&[0.0, 500.0, 0.0], 0.98));
    }

    #[test]
    fn a_step_mutes_250_ms_after_entry_and_400_after_exit_a_ramp_mutes_nothing() {
        let mut g = SlowGate::default();
        assert_eq!(g.update(Some(1.0), false, 0), None);
        assert!(!g.muted(0));
        assert_eq!(g.factor(), 1.0);
        // A step (weapon wheel).
        assert_eq!(g.update(Some(0.5), true, 1000), Some(Edge::Entered { scale: 0.5, step: true, cancel: false }));
        assert!(g.slow() && g.muted(1000) && g.muted(1249));
        assert!(!g.muted(1250), "past 250 ms: detection in game time");
        assert_eq!(g.factor(), 0.5);
        // A ramp inside: no edge, the factor follows.
        assert_eq!(g.update(Some(0.1), true, 1100), None);
        assert_eq!(g.factor(), 0.1);
        let x = g.update(Some(0.99), false, 4900);
        assert_eq!(x, Some(Edge::Exited { scale: 0.99, after_ms: 3900, min: 0.1, step: true }));
        assert!(x.is_some_and(|e| e.step()));
        assert!(!g.slow());
        assert_eq!(g.factor(), 1.0, "never divided once back");
        assert!(g.muted(4900) && g.muted(5299), "held 400 ms");
        assert!(!g.muted(5300));
        // A ramp (crash camera): never muted, its edges are not steps.
        let e = g.update(Some(0.94), false, 6000);
        assert_eq!(e, Some(Edge::Entered { scale: 0.94, step: false, cancel: false }));
        assert!(e.is_some_and(|e| !e.step() && !e.cancel()));
        for t in (6000..9000).step_by(50) {
            g.update(Some(0.1), false, t);
            assert!(!g.muted(t), "{t}");
        }
        let x = g.update(Some(1.0), false, 9000).expect("exit");
        assert!(!x.step() && !g.muted(9000), "no hold after a ramp");
        // Unreadable twice in a row counts as normal play: an exit (once says nothing).
        g.update(Some(0.1), true, 10_000);
        assert_eq!(g.update(None, false, 10_500), None);
        assert!(g.slow(), "one failed read keeps the state");
        assert!(matches!(g.update(None, false, 10_550), Some(Edge::Exited { scale, after_ms: 550, .. }) if scale == 1.0));
        assert_eq!(g.update(None, false, 10_600), None);
    }

    #[test]
    fn a_jolt_up_to_150_ms_before_a_request_drop_is_cancelled() {
        let entered = |cancel| Some(Edge::Entered { scale: 0.1, step: true, cancel });
        let mut g = SlowGate::default();
        g.update(Some(1.0), false, 0);
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), true, 1150), entered(true));
        // Cancelled once only.
        g.update(Some(1.0), false, 2000);
        assert_eq!(g.update(Some(0.1), true, 2100), entered(false));
        let mut g = SlowGate::default();
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), true, 1151), entered(false), "151 ms: kept");
        let mut g = SlowGate::default();
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), true, 1000), entered(true), "the same poll");
    }

    /// Runs `reads(t)` through armed slots and a gate every 4 ms from 1000 ms, a jolt let through at 980 ms (20 ms
    /// before the drop). Returns whether it was cancelled, whether a step edge came, and whether 1000-1200 was muted.
    fn drop_after_jolt(reads: impl Fn(u64) -> [Option<f32>; 4]) -> (bool, bool, bool) {
        let mut slots = armed();
        let mut g = SlowGate::default();
        g.update(slots.scale(&[Some(1.0); 4]), slots.request_low(), 0);
        g.note_jolt(980);
        let (mut cancelled, mut step, mut muted) = (false, false, false);
        for t in (1000..1600u64).step_by(4) {
            let scale = slots.scale(&reads(t));
            if let Some(e) = g.update(scale, slots.request_low(), t) {
                cancelled |= e.cancel();
                step |= e.step();
            }
            muted |= t < 1200 && g.muted(t);
        }
        (cancelled, step, muted)
    }

    #[test]
    fn a_crash_camera_never_retracts_or_mutes_but_the_weapon_wheel_and_aim_do() {
        // Run 13's crash camera: the main scale ramps 1.0 → 0.94 → … → 0.1 with the crash slot (f0) low too.
        let ramp = |t: u64| {
            let v = (1.0 - 0.06 - (t - 1000) as f32 * 0.003).max(0.1);
            [Some(v), Some(v), Some(1.0), Some(1.0)]
        };
        assert_eq!(drop_after_jolt(ramp), (false, false, false), "the crash really happened");
        // Weapon wheel: the main scale and f4 step to 0.1.
        assert_eq!(drop_after_jolt(|_| [Some(0.1), Some(1.0), Some(0.1), Some(1.0)]), (true, true, true));
        // Aim: fc at 0.807 on the first sample (run 13), alone.
        assert_eq!(drop_after_jolt(|_| [Some(1.0), Some(1.0), Some(1.0), Some(0.807)]), (true, true, true));
        // The main scale first, the aim slot 60 ms later: a step after all (late cancel, muted from then).
        let late = |at: u64| move |t: u64| [Some(0.9), Some(1.0), Some(1.0), Some(if t >= at { 0.5 } else { 1.0 })];
        assert_eq!(drop_after_jolt(late(1060)), (true, true, true));
        // ... but 104 ms later it is too late: a ramp.
        assert_eq!(drop_after_jolt(late(1104)), (false, false, false));
    }

    #[test]
    fn a_jolt_in_slow_motion_is_stretched_up_to_2_5_times() {
        let j = wheel_core::impact::Jolt { dir: 0.5, magnitude: 1.0, ms: 120, ..Default::default() };
        assert_eq!(stretch(j, 1.0), j, "normal play: unchanged");
        assert_eq!(stretch(j, 0.98), j);
        assert_eq!(stretch(j, 0.1).ms, 300, "capped at 2.5");
        assert_eq!(stretch(j, 0.8).ms, 150);
        assert_eq!(stretch(j, 0.94).ms, 128, "a crash camera's first step: slightly");
        assert_eq!(stretch(j, 0.1).magnitude, 1.0, "the same strength");
        let kerb = wheel_core::impact::Jolt { kerb: true, ms: 50, magnitude: 0.2, ..Default::default() };
        assert_eq!(stretch(kerb, 0.2).ms, 125, "kerbs too");
    }

    #[test]
    fn a_late_step_never_retracts_a_jolt_let_through_after_the_drop() {
        let mut g = SlowGate::default();
        g.update(Some(0.9), false, 1000);
        g.note_jolt(1020);
        assert_eq!(g.update(Some(0.5), true, 1060), Some(Edge::BecameStep { cancel: false }));
        let mut g = SlowGate::default();
        g.note_jolt(990);
        g.update(Some(0.9), false, 1000);
        assert_eq!(g.update(Some(0.5), true, 1060), Some(Edge::BecameStep { cancel: true }), "confirmed before");
    }

    #[test]
    fn a_value_flickering_around_the_threshold_or_unreadable_every_other_read_is_one_slow_motion() {
        // (entries, exits, step edges: each one resets the feed and the speed track in the speed thread)
        let run = |reads: &dyn Fn(u64) -> Option<f32>| {
            let mut g = SlowGate::default();
            let (mut entries, mut exits, mut steps, mut lines) = (0, 0, 0, Vec::new());
            for k in 0..400u64 {
                let t = 1000 + k * 4;
                let r = reads(k);
                let request_low = r.is_some_and(|v| v < SLOW_BELOW);
                if let Some(e) = g.update(r, request_low, t) {
                    match e {
                        Edge::Entered { .. } => entries += 1,
                        Edge::Exited { .. } => exits += 1,
                        Edge::BecameStep { .. } => {}
                    }
                    steps += usize::from(e.step());
                    lines.extend(g.line(&e, t));
                }
            }
            (entries, exits, steps, lines)
        };
        // 0.979 / 0.981: in at the first 0.979, never out (0.981 is below the 0.99 exit).
        let (entries, exits, steps, lines) = run(&|k| Some(if k % 2 == 0 { 0.979 } else { 0.981 }));
        assert_eq!((entries, exits, steps), (1, 0, 1), "{lines:?}");
        assert_eq!(lines.len(), 1, "{lines:?}");
        // Alternating None: one failed read at a time says nothing.
        let (entries, exits, steps, lines) = run(&|k| (k % 2 == 0).then_some(0.5));
        assert_eq!((entries, exits, steps), (1, 0, 1), "{lines:?}");
        // Around the exit threshold once out: 0.985 / 0.995 never re-enters (0.985 is not below 0.98).
        let (entries, exits, ..) = run(&|k| Some(if k < 10 { 0.5 } else if k % 2 == 0 { 0.985 } else { 0.995 }));
        assert_eq!((entries, exits), (1, 1));
        // Whatever the reads, the exits logged never outnumber the entries logged or counted.
        let (entries, exits, _, lines) = run(&|k| match k % 5 {
            0 => Some(0.1),
            1 | 2 => None,
            3 => Some(1.0),
            _ => Some(0.97),
        });
        let told = |w: &str| lines.iter().filter(|l| l.contains(w)).count();
        let counted: usize = lines
            .iter()
            .filter_map(|l| l.rsplit(" (").next()?.split_once(" slow-motion entr").map(|(n, _)| n.to_owned()))
            .map(|n| n.parse::<usize>().unwrap())
            .sum();
        assert!(entries > 3 && exits > 3, "{entries} {exits}");
        assert!(told("back to") <= told("time scale: 0.") + counted, "{lines:?}");
    }

    #[test]
    fn every_entry_and_exit_is_told_and_a_flicker_is_counted() {
        let mut g = SlowGate::default();
        let e = g.update(Some(0.1), true, 1000).expect("entry");
        assert_eq!(
            g.line(&e, 1000).as_deref(),
            Some("time scale: 0.10 (slow motion, weapon wheel or aim: its edges muted): jolts slowed, speeds scaled")
        );
        // Back at 0.99 (the exit threshold): told as 1.00, with the minimum.
        let x = g.update(Some(0.99), false, 4900).expect("exit");
        assert_eq!(g.line(&x, 4900).as_deref(), Some("time scale: back to 1.00 after 3900 ms (min 0.10)"));
        // Run 13: the second aim 0.995 s after the previous exit line: told.
        let e = g.update(Some(0.182), true, 5895).expect("entry");
        assert!(g.line(&e, 5895).is_some_and(|l| l.contains("0.18")));
        let x = g.update(Some(0.99), false, 9000).expect("exit");
        assert!(g.line(&x, 9000).is_some_and(|l| l.contains("back to 1.00")));
        // A crash camera.
        let e = g.update(Some(0.94), false, 12_000).expect("entry");
        assert_eq!(g.line(&e, 12_000).as_deref(), Some("time scale: 0.94 (slow motion): jolts slowed, speeds scaled"));
        g.update(Some(1.0), false, 15_000);
        // A flicker: 3 entries a second are told, the 4th and 5th counted on the next line; every exit is told.
        let mut told = 0;
        for k in 0..5u64 {
            let t = 20_000 + k * 100;
            let e = g.update(Some(0.5), false, t).expect("entry");
            told += usize::from(g.line(&e, t).is_some());
            let x = g.update(Some(1.0), false, t + 50).expect("exit");
            let line = g.line(&x, t + 50).expect("every exit is told");
            if k >= 3 {
                assert!(line.contains("(1 slow-motion entry not logged since)"), "{k}: {line}");
            }
        }
        assert_eq!(told, 3);
        let e = g.update(Some(0.5), false, 22_000).expect("entry");
        let line = g.line(&e, 22_000).expect("a second later");
        assert!(!line.contains("not logged"), "counted once: {line}");
        // A cancel and a late step are told.
        let mut g = SlowGate::default();
        g.note_jolt(990);
        let e = g.update(Some(0.1), true, 1000).expect("entry");
        assert!(g.line(&e, 1000).is_some_and(|l| l.contains("cancelled")));
        let line = g.line(&Edge::BecameStep { cancel: true }, 1050).unwrap_or_default();
        assert!(line.contains("weapon wheel or aim") && line.contains("cancelled"), "{line}");
    }

    #[test]
    fn each_slot_is_told_once_when_it_arms() {
        let mut s = ScaleSlots::default();
        s.scale(&[Some(0.0), Some(1.0), Some(0.0), Some(1.0)]);
        assert_eq!(
            s.armed_lines(),
            vec![
                "time scale: slot base+0x6dd88f0 armed (seen at 1.0)".to_owned(),
                "time scale: slot base+0x6dd88fc armed (seen at 1.0)".to_owned()
            ]
        );
        assert!(s.armed_lines().is_empty());
        s.scale(&[Some(1.0), Some(1.0), Some(0.5), Some(1.0)]);
        assert_eq!(s.armed_lines(), vec!["time scale: slot base+0x6df5b80 armed (seen at 1.0)".to_owned()]);
        s.scale(&[Some(1.0); 4]);
        s.scale(&[Some(1.0); 4]);
        assert_eq!(s.armed_lines().len(), 1, "slot f4, once");
    }

    #[test]
    fn the_request_slots_are_the_weapon_wheel_and_aim() {
        let mut s = armed();
        s.scale(&[Some(0.1), Some(0.1), Some(1.0), Some(1.0)]);
        assert!(!s.request_low(), "crash camera and main scale");
        s.scale(&[Some(1.0), Some(1.0), Some(0.1), Some(1.0)]);
        assert!(s.request_low());
        s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(0.97)]);
        assert!(s.request_low());
        s.scale(&[Some(1.0), Some(1.0), Some(1.0), Some(0.98)]);
        assert!(!s.request_low(), "0.98 is not low");
        let mut s = ScaleSlots::default();
        s.scale(&[Some(1.0), Some(1.0), Some(0.1), Some(0.1)]);
        assert!(!s.request_low(), "not armed");
    }

    #[test]
    fn the_gate_word_says_slow_or_since_when_back() {
        let mut g = SlowGate::default();
        assert!(!within(gate_word(g.state()), 5000, 1000), "never slowed");
        g.update(Some(0.1), false, 1000);
        assert!(within(gate_word(g.state()), 1000, 1000));
        g.update(Some(1.0), false, 3000);
        assert!(within(gate_word(g.state()), 3999, 1000), "999 ms after");
        assert!(!within(gate_word(g.state()), 4000, 1000), "1000 ms after");
        assert!(!within(gate_word((false, Some(0))), 1000, 1000) && within(gate_word((false, Some(0))), 999, 1000));
    }

    #[test]
    fn a_slow_motion_of_20_s_is_told_once_with_its_slot() {
        let mut g = SlowGate::default();
        let low = Some((SCALE_WHEEL_RVA, 0.1));
        g.update(Some(0.1), false, 1000);
        assert_eq!(g.long_line(20_999, low), None);
        assert_eq!(
            g.long_line(21_000, low).as_deref(),
            Some("time scale: slow motion for 20 s (slot base+0x6dd88f4=0.10): jolts stay slowed")
        );
        assert_eq!(g.long_line(30_000, low), None, "once");
        g.update(Some(1.0), false, 31_000);
        assert_eq!(g.long_line(60_000, low), None, "not slow");
        g.update(Some(0.2), false, 61_000);
        assert!(g.long_line(81_000, low).is_some(), "again for a new slow motion");
    }

    #[test]
    fn the_startup_line_says_where_or_that_it_cannot() {
        assert_eq!(startup_line(&[Some(1.0); 4]), "time scale: read at base+0x6df5b80 (+3 request slots)");
        assert_eq!(startup_line(&[None; 4]), "time scale: not readable (impacts not muted in slow motion)");
        let not_yet = "time scale: slots not initialised yet (will count once seen at 1.0)";
        assert_eq!(startup_line(&[Some(0.0), Some(0.0), Some(0.0), Some(0.0)]), not_yet);
        assert_eq!(startup_line(&[Some(0.0), Some(5.0), None, Some(f32::NAN)]), not_yet);
        assert!(startup_line(&[Some(0.0), Some(0.5), Some(0.0), Some(0.0)]).contains("read at"));
    }
}
