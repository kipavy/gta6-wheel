//! The game's time scale: GTA VI's slow motion (weapon wheel, aiming from the car, crash camera) moves the vehicle
//! matrix about 10x less per real second at an unchanged frame rate. Read here (four f32 globals in the title
//! image's data, reads only), it mutes the impacts while the game is slowed (the matrix's slowdown at the start and
//! its speed-up at the end read as front/rear hits) and corrects the matrix-derived speed the pedals use.
//!
//! The core ([`scale_of`], [`SlowGate`], [`scaled_kmh`]) has no Windows calls so it is tested on the host.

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
/// Every place read; the scale is the smallest valid value.
pub(crate) const SCALE_RVAS: [usize; 4] = [SCALE_RVA, SCALE_CRASH_RVA, SCALE_WHEEL_RVA, SCALE_AIM_RVA];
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
/// The scaled speed is clamped to this (km/h, either way).
pub(crate) const MAX_KMH: f32 = 400.0;
/// An entry line at least this long (ms) after the last line told; an exit line only follows an entry line told.
const LINE_GAP_MS: u64 = 1000;

/// The scale from the values read (None: a read failed): the smallest valid one, an out-of-range value counting as
/// 1.0; None if every read failed.
pub(crate) fn scale_of(reads: &[Option<f32>]) -> Option<f32> {
    let mut any = false;
    let mut min = SCALE_MAX;
    for v in reads.iter().flatten() {
        any = true;
        if v.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(v) && *v < min {
            min = *v;
        }
    }
    any.then_some(min)
}

/// What divides the matrix speed: the scale while valid and below [`SLOW_BELOW`], else 1.0 (never divided).
pub(crate) fn speed_factor(scale: Option<f32>) -> f32 {
    match scale {
        Some(s) if s.is_finite() && s >= SCALE_MIN && s < SLOW_BELOW => s,
        _ => 1.0,
    }
}

/// A matrix speed (km/h) in game time: divided by `factor` (from [`speed_factor`]) and clamped to ±[`MAX_KMH`];
/// untouched when the factor is not a slow motion.
pub(crate) fn scaled_kmh(raw: f32, factor: f32) -> f32 {
    if !(factor.is_finite() && factor >= SCALE_MIN && factor < SLOW_BELOW) {
        return raw;
    }
    (raw / factor).clamp(-MAX_KMH, MAX_KMH)
}

/// A slow-motion edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edge {
    /// The scale dropped below [`SLOW_BELOW`]; `cancel`: the last jolt was at most [`CANCEL_MS`] before, retract it.
    Entered { scale: f32, cancel: bool },
    /// The scale is back (or no longer readable) after `after_ms` of slow motion.
    Exited { scale: f32, after_ms: u64 },
}

/// The slow-motion state on the speed thread: which jolts pass, the speed factor, the edges.
#[derive(Debug, Default)]
pub(crate) struct SlowGate {
    slow: bool,
    /// When the slow motion began.
    since: u64,
    /// The scale while slow (1.0 otherwise).
    scale: Option<f32>,
    /// Muted until then after the slow motion.
    hold_until: Option<u64>,
    /// The last jolt let through.
    last_jolt: Option<u64>,
    /// When the last line was told, and whether this slow motion's entry was told.
    line_at: Option<u64>,
    told: bool,
}

impl SlowGate {
    /// The scale read at `now_ms` (None: not readable, as 1.0). Returns the edge crossed, if any.
    pub(crate) fn update(&mut self, scale: Option<f32>, now_ms: u64) -> Option<Edge> {
        let slow_now = speed_factor(scale) < 1.0;
        if slow_now {
            self.scale = scale;
        }
        match (self.slow, slow_now) {
            (false, true) => {
                self.slow = true;
                self.since = now_ms;
                self.hold_until = None;
                let cancel = self.last_jolt.is_some_and(|t| t <= now_ms && now_ms - t <= CANCEL_MS);
                if cancel {
                    self.last_jolt = None;
                }
                Some(Edge::Entered { scale: scale.unwrap_or(1.0), cancel })
            }
            (true, false) => {
                self.slow = false;
                self.scale = None;
                self.hold_until = Some(now_ms.saturating_add(HOLD_MS));
                Some(Edge::Exited { scale: scale.unwrap_or(1.0), after_ms: now_ms.saturating_sub(self.since) })
            }
            _ => None,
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
            Edge::Exited { scale, after_ms } => {
                if !std::mem::take(&mut self.told) {
                    return None;
                }
                self.line_at = Some(now_ms);
                Some(format!("time scale: back to {scale:.2} after {after_ms} ms"))
            }
        }
    }
}

/// The startup line, once: whether the scale can be read.
pub(crate) fn startup_line(scale: Option<f32>) -> String {
    if scale.is_some() {
        format!("time scale: read at base+{SCALE_RVA:#x} (+{} request slots)", SCALE_RVAS.len() - 1)
    } else {
        "time scale: not readable (impacts not muted in slow motion)".to_owned()
    }
}

/// The scale last read (f32 bits; 0: not readable) and when it changed (ms since start).
static SCALE_BITS: AtomicU64 = AtomicU64::new(0);
static SCALE_CHANGED_AT: AtomicU64 = AtomicU64::new(0);
/// The title image's base (0: not known yet).
static BASE: AtomicUsize = AtomicUsize::new(0);

/// From the speed thread at each poll: the scale read at `now_ms`.
pub(crate) fn publish(scale: Option<f32>, now_ms: u64) {
    let bits = scale.map_or(0, |s| u64::from(s.to_bits()));
    if SCALE_BITS.load(Acquire) != bits {
        SCALE_CHANGED_AT.store(now_ms, Release);
        SCALE_BITS.store(bits, Release);
    }
}

/// The game's time scale as last read on the speed thread (1.0 in normal play, about 0.1 in slow motion) and when
/// it last changed (ms since the mod started); None when not readable. Cheap: from any thread.
pub fn game_time_scale() -> Option<(f32, u64)> {
    let bits = SCALE_BITS.load(Acquire);
    let at = SCALE_CHANGED_AT.load(Acquire);
    (bits != 0).then(|| (f32::from_bits(bits as u32), at))
}

/// The image base the scale is read from (from the poller's start).
pub(crate) fn set_base(base: usize) {
    BASE.store(base, Release);
}

/// The time scale now (guarded reads of [`SCALE_RVAS`], see [`scale_of`]): None if the image is not found or
/// every read fails.
#[cfg(windows)]
pub(crate) fn time_scale() -> Option<f32> {
    let base = BASE.load(Acquire);
    if base == 0 {
        return None;
    }
    let mut reads = [None; SCALE_RVAS.len()];
    for (r, rva) in reads.iter_mut().zip(SCALE_RVAS) {
        let mut b = [0u8; 4];
        if crate::image::read_into(base + rva, &mut b) {
            *r = Some(f32::from_le_bytes(b));
        }
    }
    scale_of(&reads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_is_the_smallest_valid_value() {
        assert_eq!(scale_of(&[Some(1.0), Some(1.0), Some(1.0), Some(1.0)]), Some(1.0));
        assert_eq!(scale_of(&[Some(0.1), Some(1.0), Some(0.1), Some(1.0)]), Some(0.1));
        assert_eq!(scale_of(&[Some(1.0), None, Some(0.4), Some(0.155)]), Some(0.155));
        // Out of range or not finite: ignored, as 1.0.
        assert_eq!(scale_of(&[Some(0.0), Some(1.0), Some(1.0), Some(1.0)]), Some(1.0), "a pause's 0 is not a scale");
        assert_eq!(scale_of(&[Some(0.005), Some(-0.5), Some(2.0), Some(f32::NAN)]), Some(1.0));
        assert_eq!(scale_of(&[Some(f32::INFINITY), Some(0.01), None, None]), Some(0.01), "0.01 is in range");
        assert_eq!(scale_of(&[None, None, None, None]), None, "every read failed");
        assert_eq!(scale_of(&[]), None);
    }

    #[test]
    fn the_speed_is_divided_only_in_slow_motion_and_clamped() {
        assert_eq!(speed_factor(None), 1.0);
        assert_eq!(speed_factor(Some(1.0)), 1.0);
        assert_eq!(speed_factor(Some(0.98)), 1.0, "0.98 is not slow");
        assert_eq!(speed_factor(Some(0.1)), 0.1);
        assert_eq!(speed_factor(Some(0.0)), 1.0);
        assert_eq!(speed_factor(Some(f32::NAN)), 1.0);
        assert!((scaled_kmh(13.0, 0.1) - 130.0).abs() < 1e-3, "130 km/h in slow motion still reads 130");
        assert!((scaled_kmh(-1.5, 0.1) + 15.0).abs() < 1e-4, "backward too");
        assert_eq!(scaled_kmh(60.0, 0.1), 400.0, "clamped");
        assert_eq!(scaled_kmh(-60.0, 0.1), -400.0);
        assert_eq!(scaled_kmh(500.0, 1.0), 500.0, "never divided (nor clamped) outside slow motion");
        assert_eq!(scaled_kmh(50.0, 0.98), 50.0);
        assert_eq!(scaled_kmh(50.0, 0.0), 50.0);
        assert_eq!(scaled_kmh(50.0, f32::NAN), 50.0);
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
        assert_eq!(g.update(Some(0.98), 4900), Some(Edge::Exited { scale: 0.98, after_ms: 3900 }));
        assert!(!g.slow());
        assert_eq!(g.factor(), 1.0, "never divided once back");
        assert!(g.muted(4900) && g.muted(5299), "held 400 ms");
        assert!(!g.muted(5300));
        // Unreadable counts as normal play: an exit.
        g.update(Some(0.1), 6000);
        assert!(matches!(g.update(None, 6500), Some(Edge::Exited { scale, after_ms: 500 }) if scale == 1.0));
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
        assert_eq!(g.line(&x, 4900).as_deref(), Some("time scale: back to 1.00 after 3900 ms"));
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
    fn the_startup_line_says_where_or_that_it_cannot() {
        assert_eq!(startup_line(Some(1.0)), "time scale: read at base+0x6df5b80 (+3 request slots)");
        assert_eq!(startup_line(None), "time scale: not readable (impacts not muted in slow motion)");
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
