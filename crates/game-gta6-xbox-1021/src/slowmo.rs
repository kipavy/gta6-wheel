//! The game's time scale: GTA VI's slow motion (weapon wheel, aiming from the car, crash camera) moves the vehicle
//! matrix about 10x less per real second at an unchanged frame rate. Read here (four f32 globals in the title
//! image's data, reads only), it mutes the impacts while the game is slowed (the matrix's slowdown at the start and
//! its speed-up at the end read as front/rear hits) and lets the speed track measure in game time.
//!
//! The core ([`ScaleSlots`], [`SlowGate`], [`slots_from`]) has no Windows calls so it is tested on the host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Release};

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
/// Impacts stay muted this long (ms) after the scale is back.
pub(crate) const HOLD_MS: u64 = 400;
/// A jolt this recent (ms) when the scale drops was the slowdown itself: cancelled (run 12: the dip is seen 2-40
/// ms after the matrix slowed).
pub(crate) const CANCEL_MS: u64 = 150;
/// In slow motion, a speed reading past this (km/h, either way) is an outlier.
pub(crate) const MAX_KMH: f32 = 400.0;
/// An entry line at least this long (ms) after the last line told; an exit line only follows an entry line told.
const LINE_GAP_MS: u64 = 1000;
/// A slow motion this long (ms) is told once (a slot stuck low would keep the impacts muted).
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
}

impl ScaleSlots {
    /// The scale from the values read (in [`SCALE_RVAS`] order; None: a read failed): the smallest valid value of
    /// an armed slot, an out-of-range value counting as 1.0; None if every read failed.
    pub(crate) fn scale(&mut self, reads: &[Option<f32>; 4]) -> Option<f32> {
        let mut any = false;
        let mut min = SCALE_MAX;
        self.lowest = None;
        for (i, r) in reads.iter().enumerate() {
            let Some(v) = *r else { continue };
            any = true;
            if v == 1.0 {
                self.armed[i] = true;
            }
            if self.armed[i] && in_range(v) && v < min {
                min = v;
                self.lowest = Some((SCALE_RVAS[i], v));
            }
        }
        any.then_some(min)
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

/// A slow-motion edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edge {
    /// The scale dropped below [`SLOW_BELOW`]; `cancel`: the last jolt was at most [`CANCEL_MS`] before, retract it.
    Entered { scale: f32, cancel: bool },
    /// The scale is back (or no longer readable) after `after_ms` of slow motion, having gone down to `min`.
    Exited { scale: f32, after_ms: u64, min: f32 },
}

/// The slow-motion state on the speed thread: which jolts pass, the speed factor, the edges.
#[derive(Debug, Default)]
pub(crate) struct SlowGate {
    slow: bool,
    /// When the slow motion began.
    since: u64,
    /// The scale while slow, and the lowest in this slow motion.
    scale: Option<f32>,
    min: f32,
    /// Muted until then after the slow motion.
    hold_until: Option<u64>,
    /// The last jolt let through.
    last_jolt: Option<u64>,
    /// When the last line was told, and whether this slow motion's entry was told.
    line_at: Option<u64>,
    told: bool,
    /// This slow motion's [`LONG_MS`] line was told.
    long_told: bool,
}

impl SlowGate {
    /// The scale read at `now_ms` (None: not readable, as 1.0). Returns the edge crossed, if any.
    pub(crate) fn update(&mut self, scale: Option<f32>, now_ms: u64) -> Option<Edge> {
        let slow_now = speed_factor(scale) < 1.0;
        let s = scale.unwrap_or(1.0);
        if slow_now {
            self.scale = scale;
        }
        match (self.slow, slow_now) {
            (false, true) => {
                self.slow = true;
                self.since = now_ms;
                self.min = s;
                self.long_told = false;
                self.hold_until = None;
                let cancel = self.last_jolt.is_some_and(|t| t <= now_ms && now_ms - t <= CANCEL_MS);
                if cancel {
                    self.last_jolt = None;
                }
                Some(Edge::Entered { scale: s, cancel })
            }
            (true, false) => {
                self.slow = false;
                self.scale = None;
                self.hold_until = Some(now_ms.saturating_add(HOLD_MS));
                Some(Edge::Exited { scale: s, after_ms: now_ms.saturating_sub(self.since), min: self.min })
            }
            (true, true) => {
                self.min = self.min.min(s);
                None
            }
            (false, false) => None,
        }
    }

    /// Whether a jolt seen at `now_ms` is dropped: in slow motion or within [`HOLD_MS`] after it.
    pub(crate) fn muted(&self, now_ms: u64) -> bool {
        self.slow || self.hold_until.is_some_and(|t| now_ms < t)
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

    /// The log line for `edge` at `now_ms`: an entry not within a second of the last line (a flicker), its exit only
    /// if the entry was told.
    pub(crate) fn line(&mut self, edge: &Edge, now_ms: u64) -> Option<String> {
        match *edge {
            Edge::Entered { scale, cancel } => {
                self.told = self.line_at.is_none_or(|t| now_ms.saturating_sub(t) >= LINE_GAP_MS);
                if !self.told {
                    return None;
                }
                self.line_at = Some(now_ms);
                let mut line = format!("time scale: {scale:.2} (slow motion): impacts muted, speeds scaled");
                if cancel {
                    line.push_str(" (the jolt just before it cancelled)");
                }
                Some(line)
            }
            Edge::Exited { scale, after_ms, min } => {
                if !std::mem::take(&mut self.told) {
                    return None;
                }
                self.line_at = Some(now_ms);
                Some(format!("time scale: back to {scale:.2} after {after_ms} ms (min {min:.2})"))
            }
        }
    }

    /// Once per slow motion lasting [`LONG_MS`]: the line naming the slot that holds it (`lowest`, from
    /// [`ScaleSlots::lowest`]).
    pub(crate) fn long_line(&mut self, now_ms: u64, lowest: Option<(usize, f32)>) -> Option<String> {
        if !self.slow || self.long_told || now_ms.saturating_sub(self.since) < LONG_MS {
            return None;
        }
        self.long_told = true;
        let slot = lowest.map_or_else(|| "unknown slot".to_owned(), |(rva, v)| format!("slot base+{rva:#x}={v:.2}"));
        Some(format!("time scale: slow motion for {} s ({slot}): impacts stay muted", LONG_MS / 1000))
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

/// The scale last read and when it changed, in one word: f32 bits (0: not readable) above, the time (ms since
/// start, low 32 bits) below.
static SCALE_STATE: AtomicU64 = AtomicU64::new(0);
/// The title image's base (0: not known yet).
static BASE: AtomicUsize = AtomicUsize::new(0);

/// From the speed thread at each poll: the scale read at `now_ms`.
pub(crate) fn publish(scale: Option<f32>, now_ms: u64) {
    let bits = scale.map_or(0, |s| u64::from(s.to_bits()));
    if SCALE_STATE.load(Acquire) >> 32 != bits {
        SCALE_STATE.store((bits << 32) | (now_ms & 0xffff_ffff), Release);
    }
}

/// The game's time scale as last read on the speed thread (1.0 in normal play, about 0.1 in slow motion) and when
/// it last changed (ms since the mod started, modulo 2^32); None when not readable. Cheap: from any thread.
pub fn game_time_scale() -> Option<(f32, u64)> {
    let w = SCALE_STATE.load(Acquire);
    let bits = (w >> 32) as u32;
    (bits != 0).then(|| (f32::from_bits(bits), w & 0xffff_ffff))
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
    fn jolts_are_muted_in_slow_motion_and_400_ms_after() {
        let mut g = SlowGate::default();
        assert_eq!(g.update(Some(1.0), 0), None);
        assert!(!g.muted(0));
        assert_eq!(g.factor(), 1.0);
        assert_eq!(g.update(Some(0.5), 1000), Some(Edge::Entered { scale: 0.5, cancel: false }));
        assert!(g.muted(1000) && g.slow());
        assert_eq!(g.factor(), 0.5);
        // A ramp inside the slow motion: no edge, the factor follows.
        assert_eq!(g.update(Some(0.1), 1100), None);
        assert_eq!(g.factor(), 0.1);
        assert_eq!(g.update(Some(0.97), 1200), None);
        assert!(g.muted(4000));
        assert_eq!(g.update(Some(0.98), 4900), Some(Edge::Exited { scale: 0.98, after_ms: 3900, min: 0.1 }));
        assert!(!g.slow());
        assert_eq!(g.factor(), 1.0, "never divided once back");
        assert!(g.muted(4900) && g.muted(5299), "held 400 ms");
        assert!(!g.muted(5300));
        // Unreadable counts as normal play: an exit.
        g.update(Some(0.1), 6000);
        assert!(matches!(g.update(None, 6500), Some(Edge::Exited { scale, after_ms: 500, .. }) if scale == 1.0));
        assert_eq!(g.update(None, 6600), None);
        // Back to slow inside the hold: muted, a new entry.
        assert!(matches!(g.update(Some(0.2), 6700), Some(Edge::Entered { .. })));
        assert!(g.muted(6700));
    }

    #[test]
    fn a_jolt_up_to_150_ms_before_the_drop_is_cancelled() {
        let mut g = SlowGate::default();
        g.update(Some(1.0), 0);
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), 1150), Some(Edge::Entered { scale: 0.1, cancel: true }));
        // Cancelled once only.
        g.update(Some(1.0), 2000);
        assert_eq!(g.update(Some(0.1), 2100), Some(Edge::Entered { scale: 0.1, cancel: false }));
        let mut g = SlowGate::default();
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), 1151), Some(Edge::Entered { scale: 0.1, cancel: false }), "151 ms: kept");
        let mut g = SlowGate::default();
        g.note_jolt(1000);
        assert_eq!(g.update(Some(0.1), 1000), Some(Edge::Entered { scale: 0.1, cancel: true }), "the same poll");
    }

    #[test]
    fn the_edges_are_told_once_and_rate_limited() {
        let mut g = SlowGate::default();
        let e = g.update(Some(0.1), 1000).expect("entry");
        assert_eq!(g.line(&e, 1000).as_deref(), Some("time scale: 0.10 (slow motion): impacts muted, speeds scaled"));
        let x = g.update(Some(1.0), 4900).expect("exit");
        assert_eq!(g.line(&x, 4900).as_deref(), Some("time scale: back to 1.00 after 3900 ms (min 0.10)"));
        // A flicker within a second: neither line.
        let e = g.update(Some(0.5), 5100).expect("entry");
        assert_eq!(g.line(&e, 5100), None);
        let x = g.update(Some(1.0), 5150).expect("exit");
        assert_eq!(g.line(&x, 5150), None, "its entry was not told");
        let e = g.update(Some(0.1), 7000).expect("entry");
        assert!(g.line(&e, 7000).is_some());
        let mut g = SlowGate::default();
        g.note_jolt(990);
        let e = g.update(Some(0.1), 1000).expect("entry");
        assert!(g.line(&e, 1000).is_some_and(|l| l.contains("cancelled")));
    }

    #[test]
    fn a_slow_motion_of_20_s_is_told_once_with_its_slot() {
        let mut g = SlowGate::default();
        let low = Some((SCALE_WHEEL_RVA, 0.1));
        g.update(Some(0.1), 1000);
        assert_eq!(g.long_line(20_999, low), None);
        assert_eq!(
            g.long_line(21_000, low).as_deref(),
            Some("time scale: slow motion for 20 s (slot base+0x6dd88f4=0.10): impacts stay muted")
        );
        assert_eq!(g.long_line(30_000, low), None, "once");
        g.update(Some(1.0), 31_000);
        assert_eq!(g.long_line(60_000, low), None, "not slow");
        g.update(Some(0.2), 61_000);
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

    #[test]
    fn the_scale_is_published_with_when_it_changed() {
        publish(Some(1.0), 100);
        assert_eq!(game_time_scale(), Some((1.0, 100)));
        publish(Some(1.0), 200);
        assert_eq!(game_time_scale(), Some((1.0, 100)), "unchanged: same time");
        publish(Some(0.1), 300);
        assert_eq!(game_time_scale(), Some((0.1, 300)));
        publish(None, 400);
        assert_eq!(game_time_scale(), None);
    }
}
