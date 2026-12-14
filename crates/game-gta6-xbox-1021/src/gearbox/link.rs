//! The exact vehicle → gearbox link's side of the gearbox hook (the link itself is walked by the poller, see
//! [`crate::player`]): update counts for the `link stats` lines, their window, and the shadow finder's news.
//!
//! Everything the hook does here is atomics only (no lock, no allocation, no formatting); the poller thread
//! drains the counts and logs.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// The `link stats` lines: every [`STATS_EVERY_MS`] while driving, for the first [`STATS_MS`] of each link.
pub(super) const STATS_MS: u64 = 60_000;
pub(super) const STATS_EVERY_MS: u64 = 5_000;
/// The finder runs in shadow (read-only, never commanding) for the first [`SHADOW_MS`] of each link.
pub(super) const SHADOW_MS: u64 = 30_000;
/// Two updates of the linked gearbox this close (ms) are counted: possibly the same physics step twice (a
/// prediction sim updating the real gearbox), possibly the game catching up after a hitch.
pub(super) const CLOSE_MS: u64 = 4;
/// The return address (RVA) of the drivetrain update's call into the gearbox update (through the wrapper's tail
/// jump): every live update should come from there.
pub(super) const RET_RVA: u64 = 0x0519_8b85;

/// Other gearboxes counted, at most.
const SLOTS: usize = 64;
/// Slots tried per gearbox (open addressing).
const PROBES: usize = 8;
/// Another gearbox updated over less than this (ms) in a take's window is left out of the median (a car that
/// spawned, despawned or came into range meanwhile would pull it down).
pub(super) const BRIEF_MS: u64 = 1000;

struct Slot {
    gearbox: AtomicU64,
    n: AtomicU32,
    /// Its first and last update since the last take (ms, at least 1; 0: none).
    first: AtomicU64,
    last: AtomicU64,
}

/// Update counts since the last [`Counts::take`]: the linked gearbox's, and every other gearbox's.
pub(super) struct Counts {
    slots: [Slot; SLOTS],
    matched: AtomicU32,
    close: AtomicU32,
    odd_ret: AtomicU32,
    last_match: AtomicU64,
    full: AtomicU32,
}

/// What [`Counts::take`] gives.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Snapshot {
    /// Updates of the linked gearbox; of those, within [`CLOSE_MS`] of the previous one; from another return
    /// address than [`RET_RVA`].
    pub matched: u32,
    pub close: u32,
    pub odd_ret: u32,
    /// Updates of each other gearbox updated over at least [`BRIEF_MS`] since the last take.
    pub others: Vec<u32>,
    /// Other gearboxes updated over less than that (left out).
    pub brief: u32,
    /// Updates of other gearboxes not counted (the table was full).
    pub full: u32,
}

impl Counts {
    pub(super) const fn new() -> Self {
        #[allow(clippy::declare_interior_mutable_const)]
        const EMPTY: Slot =
            Slot { gearbox: AtomicU64::new(0), n: AtomicU32::new(0), first: AtomicU64::new(0), last: AtomicU64::new(0) };
        Counts {
            slots: [EMPTY; SLOTS],
            matched: AtomicU32::new(0),
            close: AtomicU32::new(0),
            odd_ret: AtomicU32::new(0),
            last_match: AtomicU64::new(0),
            full: AtomicU32::new(0),
        }
    }

    /// An update of the linked gearbox at `now` (ms), from the expected return address or not.
    pub(super) fn matched(&self, now: u64, ret_ok: bool) {
        self.matched.fetch_add(1, Relaxed);
        let prev = self.last_match.swap(now, Relaxed);
        if prev != 0 && now.saturating_sub(prev) < CLOSE_MS {
            self.close.fetch_add(1, Relaxed);
        }
        if !ret_ok {
            self.odd_ret.fetch_add(1, Relaxed);
        }
    }

    /// An update of another gearbox at `now` (ms).
    pub(super) fn other(&self, gearbox: u64, now: u64) {
        if gearbox == 0 {
            return;
        }
        let start = (gearbox >> 4) as usize;
        for k in 0..PROBES {
            let slot = &self.slots[(start + k) % SLOTS];
            let key = slot.gearbox.load(Relaxed);
            let mine = key == gearbox
                || (key == 0
                    && match slot.gearbox.compare_exchange(0, gearbox, Relaxed, Relaxed) {
                        Ok(_) => true,
                        Err(now) => now == gearbox,
                    });
            if mine {
                slot.n.fetch_add(1, Relaxed);
                let t = now.max(1);
                let _ = slot.first.compare_exchange(0, t, Relaxed, Relaxed);
                slot.last.store(t, Relaxed);
                return;
            }
        }
        self.full.fetch_add(1, Relaxed);
    }

    /// The counts since the last take (counting starts over).
    pub(super) fn take(&self) -> Snapshot {
        let mut snap = Snapshot {
            matched: self.matched.swap(0, Relaxed),
            close: self.close.swap(0, Relaxed),
            odd_ret: self.odd_ret.swap(0, Relaxed),
            full: self.full.swap(0, Relaxed),
            ..Snapshot::default()
        };
        for s in &self.slots {
            let n = s.n.swap(0, Relaxed);
            let (first, last) = (s.first.swap(0, Relaxed), s.last.swap(0, Relaxed));
            if n == 0 {
                continue;
            }
            if last.saturating_sub(first) >= BRIEF_MS {
                snap.others.push(n);
            } else {
                snap.brief += 1;
            }
        }
        snap
    }

    /// Forgets everything (a new link). An update counted meanwhile on a game thread may land either side.
    pub(super) fn clear(&self) {
        for s in &self.slots {
            s.gearbox.store(0, Relaxed);
            s.n.store(0, Relaxed);
        }
        self.last_match.store(0, Relaxed);
        let _ = self.take();
    }
}

/// The median of `v` (None when empty).
pub(super) fn median(v: &mut [u32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 { v[mid] as f32 } else { (v[mid - 1] as f32 + v[mid] as f32) / 2.0 })
}

/// The linked gearbox updating this many times faster than the others' median: probably updated twice per step.
const TWICE: f32 = 1.6;

/// The `link stats` line for the linked `gearbox` over `secs` seconds.
pub(super) fn stats_line(gearbox: u64, s: &Snapshot, secs: f32) -> String {
    let secs = secs.max(0.001);
    let rate = s.matched as f32 / secs;
    let mut others = s.others.clone();
    let vs = match median(&mut others) {
        None => "no other gearbox updated".to_owned(),
        Some(m) => {
            let m = m / secs;
            let twice = if m > 0.0 && rate >= TWICE * m {
                " (about twice the others: a prediction sim may update it too)"
            } else {
                ""
            };
            format!("{} other gearbox(es), median {m:.0}/s{twice}", others.len())
        }
    };
    let vs = if s.brief > 0 { format!("{vs} ({} briefly updated left out)", s.brief) } else { vs };
    format!(
        "link stats: gearbox {gearbox:#x} {} updates in {secs:.1} s ({rate:.0}/s); {vs}; {} within {CLOSE_MS} ms of the \
         previous one, {} from another return address{}",
        s.matched,
        s.close,
        s.odd_ret,
        if s.full > 0 { format!(", {} other update(s) not counted", s.full) } else { String::new() }
    )
}

/// When the poller says what about the link.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    link: u64,
    since: u64,
    next: u64,
    last: u64,
    /// Since when the link has been 0 (its clock is paused meanwhile).
    off: Option<u64>,
}

/// What [`Window::tick`] says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tick {
    Idle,
    /// A new link: counting and the shadow finder start over.
    Start,
    /// Time for a `link stats` line over `secs` seconds (`last`: the window ends with it).
    Report { secs: f32, last: bool },
    /// As `Report`, but the game is not in play: drain the counts silently.
    Drain { last: bool },
}

impl Window {
    pub(super) const fn new() -> Self {
        Window { link: 0, since: 0, next: 0, last: 0, off: None }
    }

    /// One poll at `now` (ms) with the published link (0: none; a link that drops to 0 and comes back to the same
    /// gearbox does not start over, and the time it was 0 does not count).
    pub(super) fn tick(&mut self, link: u64, now: u64, in_play: bool) -> Tick {
        if link == 0 {
            if self.link != 0 && self.off.is_none() {
                self.off = Some(now);
            }
            return Tick::Idle;
        }
        if link != self.link {
            *self = Window { link, since: now, next: now + STATS_EVERY_MS, last: now, off: None };
            return Tick::Start;
        }
        if let Some(off) = self.off.take() {
            let gap = now.saturating_sub(off);
            self.since += gap;
            self.next += gap;
            self.last += gap;
        }
        if now < self.next || self.next.saturating_sub(self.since) > STATS_MS {
            return Tick::Idle;
        }
        let secs = now.saturating_sub(self.last) as f32 / 1000.0;
        self.last = now;
        self.next += STATS_EVERY_MS;
        let last = self.next.saturating_sub(self.since) > STATS_MS;
        if in_play { Tick::Report { secs, last } } else { Tick::Drain { last } }
    }
}

/// From a shadow finder's verdict on `gearbox` while the link says `link`: `Some(true)` when the finder settles on
/// the link's gearbox, `Some(false)` on another one, None when it settles on nothing in this update.
pub(super) fn shadow_news(player: bool, commanded: bool, settled: bool, gearbox: u64, link: u64) -> Option<bool> {
    (player && commanded && settled).then_some(gearbox == link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_tell_the_linked_gearbox_from_the_others() {
        let c = Counts::new();
        // The linked gearbox at 60 per second, one pair 2 ms apart, one from another return address.
        for k in 0..60u64 {
            c.matched(1000 + k * 16, k != 10);
        }
        c.matched(1000 + 59 * 16 + 2, true);
        for k in 0..60u64 {
            for gb in [0x1000u64, 0x2000, 0x3000] {
                if k % (gb / 0x1000) == 0 {
                    c.other(gb, 1000 + k * 20);
                }
            }
        }
        // A car that came into range for 0.3 s: left out of the median.
        for k in 0..20u64 {
            c.other(0x4000, 2000 + k * 16);
        }
        let mut s = c.take();
        s.others.sort_unstable();
        assert_eq!(s, Snapshot { matched: 61, close: 1, odd_ret: 1, others: vec![20, 30, 60], brief: 1, full: 0 });
        assert_eq!(c.take(), Snapshot::default(), "counting starts over");
        // A gearbox not updated since the last take is not counted; one updated over 1 s is.
        c.other(0x2000, 5000);
        c.other(0x2000, 6000);
        assert_eq!(c.take().others, vec![2]);
        c.clear();
        assert_eq!(c.take(), Snapshot::default());
    }

    #[test]
    fn counts_never_lose_an_update_silently_when_full() {
        let c = Counts::new();
        for gb in 1..=200u64 {
            c.other(gb * 0x10, 1000);
        }
        let s = c.take();
        assert_eq!(s.brief + s.full, 200, "one update each: all brief, or not counted");
        assert!(s.brief as usize <= SLOTS);
    }

    #[test]
    fn the_stats_line_compares_with_the_median_of_the_others() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [5]), Some(5.0));
        assert_eq!(median(&mut [9, 1, 5]), Some(5.0));
        assert_eq!(median(&mut [1, 3, 5, 9]), Some(4.0));
        let s = Snapshot { matched: 300, close: 2, odd_ret: 0, others: vec![290, 310, 150], brief: 0, full: 0 };
        let line = stats_line(0xabc0, &s, 5.0);
        assert!(line.starts_with("link stats: gearbox 0xabc0 300 updates in 5.0 s (60/s); 3 other gearbox(es), median 58/s"), "{line}");
        assert!(line.contains("2 within 4 ms of the previous one") && line.contains("0 from another return address"), "{line}");
        assert!(!line.contains("twice"), "{line}");
        // About twice the others: a prediction sim may update the real gearbox too.
        let s = Snapshot { matched: 600, close: 280, odd_ret: 0, others: vec![300, 300], brief: 2, full: 0 };
        let line = stats_line(0xabc0, &s, 5.0);
        assert!(line.contains("about twice the others") && line.contains("2 briefly updated left out"), "{line}");
        // No other gearbox: no median.
        let s = Snapshot { matched: 300, ..Snapshot::default() };
        assert!(stats_line(0xabc0, &s, 5.0).contains("no other gearbox"));
    }

    #[test]
    fn the_window_reports_every_5_s_for_60_s_of_each_link() {
        let mut w = Window::default();
        assert_eq!(w.tick(0, 0, true), Tick::Idle);
        assert_eq!(w.tick(0xa0, 1000, true), Tick::Start);
        let mut reports = Vec::new();
        for t in (1050..=70_000).step_by(50) {
            match w.tick(0xa0, t, t < 30_000 || t > 40_000) {
                Tick::Idle => {}
                r => reports.push((t, r)),
            }
        }
        assert_eq!(reports.len(), 12, "{reports:?}");
        assert_eq!(reports[0], (6000, Tick::Report { secs: 5.0, last: false }));
        assert_eq!(reports[5], (31_000, Tick::Drain { last: false }), "not in play: drained silently");
        assert_eq!(reports[11], (61_000, Tick::Report { secs: 5.0, last: true }));
        // The link drops for a moment and comes back: no new start.
        assert_eq!(w.tick(0, 70_050, true), Tick::Idle);
        assert_eq!(w.tick(0xa0, 70_100, true), Tick::Idle);
        // Off for 20 s in the middle of a window (on foot): its clock pauses, the next report is 5 s of link later.
        let mut p = Window::default();
        assert_eq!(p.tick(0xc0, 0, true), Tick::Start);
        assert_eq!(p.tick(0xc0, 3000, true), Tick::Idle);
        assert_eq!(p.tick(0, 3050, true), Tick::Idle);
        assert_eq!(p.tick(0, 23_000, true), Tick::Idle);
        assert_eq!(p.tick(0xc0, 23_050, true), Tick::Idle, "2 s of link so far");
        assert_eq!(p.tick(0xc0, 24_950, true), Tick::Idle);
        assert_eq!(p.tick(0xc0, 25_000, true), Tick::Report { secs: 5.0, last: false });
        // Another vehicle's link: a new start.
        assert_eq!(w.tick(0xb0, 70_150, true), Tick::Start);
        assert_eq!(w.tick(0xb0, 75_150, true), Tick::Report { secs: 5.0, last: false });
    }

    #[test]
    fn the_shadow_finder_settling_is_news_once_it_commands() {
        assert_eq!(shadow_news(true, true, true, 0xa0, 0xa0), Some(true));
        assert_eq!(shadow_news(true, true, true, 0xb0, 0xa0), Some(false));
        assert_eq!(shadow_news(true, false, true, 0xb0, 0xa0), None, "an unconfirmed latch has not settled");
        assert_eq!(shadow_news(true, true, false, 0xb0, 0xa0), None, "already settled: told before");
        assert_eq!(shadow_news(false, false, false, 0xb0, 0xa0), None);
    }
}
