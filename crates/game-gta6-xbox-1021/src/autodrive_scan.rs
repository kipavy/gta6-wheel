//! Discovery scan for the game's auto-drive state (`research = 1` only). In this build the player starts
//! auto-drive from the driver seat (cinematic camera on, then a long press of X / A); the mod will later turn the
//! physical wheel with the AI's steering, so it must know when auto-drive is on. Desired steering alone cannot tell
//! (about 0 on a straight, like a centred wheel), so this scan looks for a state word that flips exactly when
//! auto-drive starts and stops.
//!
//! Method: while the player is the seated driver of a car, every 100 ms, read in one guarded read each: the vehicle
//! V [0, 0x4000), the player ped P [0, 0x4000), the controls store C0C (vehicle component 0x0c) [0, 0x400) and the
//! first 8 entries L<i> of its processor list `*(C0C+0xe0)` [0, 0x200). Every 4-aligned u32 is a candidate; one is
//! dropped for good when it takes a 5th distinct value or changes more than 16 times, which leaves the flag- and
//! enum-like words. Their changes are logged as they happen, and summarised every 30 s and when the driver leaves.
//!
//! Reads only, every one guarded, on its own thread; nothing is written to the game. The core ([`Word`],
//! [`AutoScan`], [`LineLimit`], [`read_regions`]) has no Windows calls so it is tested on the host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::VecDeque;
use std::fmt;

use crate::player::{ptr_ok, veh_comp, Mem};
use crate::research::{CONTROLS_PROCESSORS, LIST_COUNT, LIST_ENTRIES, LIST_MAX, VEH_COMP_CONTROLS};

/// Bytes read from each region.
pub(crate) const V_LEN: usize = 0x4000;
pub(crate) const P_LEN: usize = 0x4000;
pub(crate) const C0C_LEN: usize = 0x400;
pub(crate) const ENTRY_LEN: usize = 0x200;
/// Processor-list entries read at most.
pub(crate) const MAX_ENTRIES: u32 = 8;
/// The poll period.
pub(crate) const POLL_MS: u64 = 100;
/// A word is dropped at its 5th distinct value, or past this many changes; its history keeps this many.
pub(crate) const MAX_DISTINCT: usize = 4;
pub(crate) const MAX_CHANGES: u32 = 16;
pub(crate) const HISTORY: usize = 16;
/// Entries on one change line.
pub(crate) const CHANGE_LINE_MAX: usize = 12;
/// The summary: its period, the words shown (2..=16 changes, fewest first), the lines it may take.
pub(crate) const SUMMARY_EVERY_MS: u64 = 30_000;
pub(crate) const SUMMARY_MAX: usize = 24;
pub(crate) const SUMMARY_LINES: usize = 6;
/// Lines per second at most from this module.
pub(crate) const LINES_PER_SECOND: usize = 6;

/// A scanned region: the vehicle, the player ped, the controls store, an entry of its processor list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Region {
    V,
    P,
    C0C,
    L(u8),
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Region::V => f.write_str("V"),
            Region::P => f.write_str("P"),
            Region::C0C => f.write_str("C0C"),
            Region::L(i) => write!(f, "L{i}"),
        }
    }
}

/// One region as read this poll: its base, and its bytes (`None`: the read failed, the region is skipped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snap {
    pub region: Region,
    pub base: u64,
    pub bytes: Option<Vec<u8>>,
}

/// One candidate u32.
#[derive(Clone, Debug)]
pub(crate) struct Word {
    last: u32,
    distinct: [u32; MAX_DISTINCT],
    n: u8,
    changes: u32,
    dropped: bool,
    /// `(ms, old, new)` per change.
    history: Vec<(u64, u32, u32)>,
}

impl Word {
    pub fn new(v: u32) -> Self {
        Word { last: v, distinct: [v, 0, 0, 0], n: 1, changes: 0, dropped: false, history: Vec::new() }
    }

    /// One reading at `now`: whether it is a change of a word still kept. A 5th distinct value or a 17th change
    /// drops the word for good (its history freed).
    pub fn observe(&mut self, now: u64, v: u32) -> bool {
        if self.dropped || v == self.last {
            return false;
        }
        let n = usize::from(self.n);
        if !self.distinct[..n].contains(&v) {
            if n >= MAX_DISTINCT {
                self.drop_it();
                return false;
            }
            self.distinct[n] = v;
            self.n += 1;
        }
        self.changes += 1;
        if self.changes > MAX_CHANGES {
            self.drop_it();
            return false;
        }
        if self.history.len() < HISTORY {
            self.history.push((now, self.last, v));
        }
        self.last = v;
        true
    }

    fn drop_it(&mut self) {
        self.dropped = true;
        self.history = Vec::new();
    }

    pub fn alive(&self) -> bool {
        !self.dropped
    }

    pub fn changes(&self) -> u32 {
        self.changes
    }

    pub fn history(&self) -> &[(u64, u32, u32)] {
        &self.history
    }
}

/// A change seen this poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Changed {
    pub region: Region,
    pub off: u32,
    pub old: u32,
    pub new: u32,
    /// The word's changes so far, this one included.
    pub total: u32,
}

/// A value as logged: decimal below 0x10000, else hex.
pub(crate) fn val(v: u32) -> String {
    if v < 0x1_0000 {
        v.to_string()
    } else {
        format!("{v:#x}")
    }
}

/// Milliseconds as `12.4s`.
pub(crate) fn secs(ms: u64) -> String {
    format!("{}.{}s", ms / 1000, ms % 1000 / 100)
}

/// `autodrive-scan: t=12.4s: V+0x1a4 0→1, …`: fewest changes so far first, at most [`CHANGE_LINE_MAX`], with
/// `(+N more)`. `None` when nothing changed. `t_ms` is the time since the scan was armed.
pub(crate) fn change_line(t_ms: u64, changes: &[Changed]) -> Option<String> {
    if changes.is_empty() {
        return None;
    }
    let mut v = changes.to_vec();
    v.sort_by_key(|c| (c.total, c.region, c.off));
    let shown: Vec<String> = v
        .iter()
        .take(CHANGE_LINE_MAX)
        .map(|c| format!("{}+{:#x} {}→{}", c.region, c.off, val(c.old), val(c.new)))
        .collect();
    let mut line = format!("autodrive-scan: t={}: {}", secs(t_ms), shown.join(", "));
    if v.len() > CHANGE_LINE_MAX {
        line.push_str(&format!(" (+{} more)", v.len() - CHANGE_LINE_MAX));
    }
    Some(line)
}

/// At most [`LINES_PER_SECOND`] lines in any one-second window; counts what it refuses.
#[derive(Debug, Default)]
pub(crate) struct LineLimit {
    stamps: VecDeque<u64>,
    dropped: u64,
}

impl LineLimit {
    pub fn allow(&mut self, now: u64) -> bool {
        while self.stamps.front().is_some_and(|&t| now.saturating_sub(t) >= 1000) {
            self.stamps.pop_front();
        }
        if self.stamps.len() < LINES_PER_SECOND {
            self.stamps.push_back(now);
            true
        } else {
            self.dropped += 1;
            false
        }
    }

    /// Lines refused since the last call.
    pub fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }
}

/// The words of one region at one base.
#[derive(Debug)]
struct Track {
    region: Region,
    base: u64,
    /// One per 4 bytes, from the first successful read (empty before).
    words: Vec<Word>,
}

/// The scan for the vehicle the player drives.
#[derive(Debug, Default)]
pub(crate) struct AutoScan {
    veh: u64,
    handle: u32,
    armed_at: u64,
    last_summary: u64,
    tracks: Vec<Track>,
    /// The regions last told, and whether any was.
    told: Vec<(Region, u64)>,
    told_any: bool,
    /// Regions whose failed read was told.
    unreadable: Vec<Region>,
}

impl AutoScan {
    /// One poll at `now` (ms): `veh`/`handle` the car the player drives (0: none), `snaps` its regions as read.
    /// Returns the lines to log, already through `limit`.
    pub fn poll(&mut self, now: u64, veh: u64, handle: u32, snaps: &[Snap], limit: &mut LineLimit) -> Vec<String> {
        let mut lines = Vec::new();
        if (veh, handle) != (self.veh, self.handle) {
            // The driver left this car (or took another): its summary, then a fresh scan.
            if self.veh != 0 {
                lines.extend(self.summary(now, limit.take_dropped()));
            }
            *self = AutoScan { veh, handle, armed_at: now, last_summary: now, ..AutoScan::default() };
        }
        if veh != 0 {
            self.observe(now, snaps, &mut lines);
            if now.saturating_sub(self.last_summary) >= SUMMARY_EVERY_MS {
                self.last_summary = now;
                lines.extend(self.summary(now, limit.take_dropped()));
            }
        }
        lines.into_iter().filter(|_| limit.allow(now)).collect()
    }

    /// One poll's regions: the regions line when their bases changed, a failed read told once per region, then
    /// the change line.
    fn observe(&mut self, now: u64, snaps: &[Snap], lines: &mut Vec<String>) {
        let bases: Vec<(Region, u64)> = snaps.iter().map(|s| (s.region, s.base)).collect();
        if !self.told_any || bases != self.told {
            let list: Vec<String> = bases.iter().map(|(r, b)| format!("{r}={b:#x}")).collect();
            lines.push(if self.told_any {
                format!("autodrive-scan: regions now (vehicle {:#x}): {}", self.veh, list.join(" "))
            } else {
                format!("autodrive-scan: armed for vehicle {:#x} handle {:#x}: {}", self.veh, self.handle, list.join(" "))
            });
            self.told_any = true;
            self.told = bases;
        }
        let mut changed = Vec::new();
        for s in snaps {
            let i = match self.tracks.iter().position(|t| t.region == s.region) {
                Some(i) => {
                    // Another object in this region's place: its words start over.
                    if self.tracks[i].base != s.base {
                        self.tracks[i] = Track { region: s.region, base: s.base, words: Vec::new() };
                    }
                    i
                }
                None => {
                    self.tracks.push(Track { region: s.region, base: s.base, words: Vec::new() });
                    self.tracks.len() - 1
                }
            };
            let Some(bytes) = &s.bytes else {
                if !self.unreadable.contains(&s.region) {
                    self.unreadable.push(s.region);
                    lines.push(format!(
                        "autodrive-scan: {} at {:#x} unreadable (skipped on each poll its read fails; told once per \
                         vehicle)",
                        s.region, s.base
                    ));
                }
                continue;
            };
            let track = &mut self.tracks[i];
            let words = bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            if track.words.is_empty() {
                track.words = words.map(Word::new).collect();
                continue;
            }
            for (k, v) in words.enumerate() {
                let Some(w) = track.words.get_mut(k) else { break };
                let old = w.last;
                if w.observe(now, v) {
                    changed.push(Changed { region: s.region, off: k as u32 * 4, old, new: v, total: w.changes() });
                }
            }
        }
        lines.extend(change_line(now.saturating_sub(self.armed_at), &changed));
    }

    /// The summary of the words with 2..=16 changes, fewest first, at most [`SUMMARY_MAX`] over at most
    /// [`SUMMARY_LINES`] lines; `dropped` lines refused by the rate limit since the last one.
    pub fn summary(&self, now: u64, dropped: u64) -> Vec<String> {
        let mut picks: Vec<(u32, Region, u32, &Word)> = self
            .tracks
            .iter()
            .flat_map(|t| t.words.iter().enumerate().map(move |(k, w)| (w.changes(), t.region, k as u32 * 4, w)))
            .filter(|(n, _, _, w)| w.alive() && (2..=MAX_CHANGES).contains(n))
            .collect();
        picks.sort_by_key(|&(n, r, off, _)| (n, r, off));
        picks.truncate(SUMMARY_MAX);
        let (alive, all) = self.counts();
        let head = format!(
            "autodrive-scan: summary (vehicle {:#x}, after {}, {alive} of {all} words kept)",
            self.veh,
            secs(now.saturating_sub(self.armed_at))
        );
        let tail = if dropped > 0 { format!(" [{dropped} line(s) dropped by the rate limit]") } else { String::new() };
        if picks.is_empty() {
            return vec![format!("{head}: no word changed 2..{MAX_CHANGES} times{tail}")];
        }
        let entries: Vec<String> = picks
            .iter()
            .map(|(n, r, off, w)| {
                let hist: Vec<String> = w
                    .history()
                    .iter()
                    .map(|&(t, o, v)| format!("{} {}→{}", secs(t.saturating_sub(self.armed_at)), val(o), val(v)))
                    .collect();
                format!("{r}+{off:#x}: {n} changes [{}]", hist.join(", "))
            })
            .collect();
        let per_line = entries.len().div_ceil(SUMMARY_LINES).max(1);
        let chunks: Vec<&[String]> = entries.chunks(per_line).collect();
        let count = chunks.len();
        let mut out: Vec<String> = chunks
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let part = if count > 1 { format!(" [{}/{count}]", k + 1) } else { String::new() };
                format!("{head}{part}: {}", c.join("; "))
            })
            .collect();
        if let Some(last) = out.last_mut() {
            last.push_str(&tail);
        }
        out
    }

    /// Words still kept, of all.
    pub fn counts(&self) -> (usize, usize) {
        let all = self.tracks.iter().map(|t| t.words.len()).sum();
        let alive = self.tracks.iter().flat_map(|t| &t.words).filter(|w| w.alive()).count();
        (alive, all)
    }
}

/// The regions of the car `veh` (ECS `handle`) and of the player ped `player`, each read in one guarded read: V,
/// P, C0C, and the first [`MAX_ENTRIES`] entries of C0C's processor list. A region whose pointer cannot be found
/// is left out; one whose read fails has no bytes.
pub(crate) fn read_regions(m: &Mem, base: u64, veh: u64, handle: u32, player: Option<u64>) -> Vec<Snap> {
    let read = |region, at: u64, len: usize| Snap { region, base: at, bytes: (m.0)(at, len).filter(|b| b.len() == len) };
    let mut out = vec![read(Region::V, veh, V_LEN)];
    if let Some(p) = player.filter(|&p| ptr_ok(p)) {
        out.push(read(Region::P, p, P_LEN));
    }
    let Some((c0c, _)) = veh_comp(m, base, handle, VEH_COMP_CONTROLS) else { return out };
    out.push(read(Region::C0C, c0c, C0C_LEN));
    let Some(list) = m.u64(c0c + CONTROLS_PROCESSORS).filter(|&l| ptr_ok(l)) else { return out };
    let Some(count) = m.u32(list + LIST_COUNT).filter(|&n| n <= LIST_MAX) else { return out };
    let n = count.min(MAX_ENTRIES) as usize;
    let Some(raw) = (m.0)(list + LIST_ENTRIES, n * 8).filter(|r| r.len() == n * 8) else { return out };
    for (i, e) in raw.chunks_exact(8).enumerate() {
        let p = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
        if ptr_ok(p) {
            out.push(read(Region::L(i as u8), p, ENTRY_LEN));
        }
    }
    out
}

/// Starts the scan thread (it idles while research is off).
#[cfg(windows)]
pub(crate) fn start(base: usize) {
    let t = std::thread::Builder::new().name("gta6_wheel autodrive scan".into()).spawn(move || run(base as u64));
    if let Err(e) = t {
        wheel_core::log::line(format!("autodrive-scan: thread not started: {e}"));
    }
}

#[cfg(windows)]
fn run(base: u64) {
    use crate::player::{game_in_play, local_player, ms, read_guarded, wheel_vehicle_and_handle};
    use std::time::{Duration, Instant};
    let mut scan = AutoScan::default();
    let mut limit = LineLimit::default();
    let mut next = Instant::now();
    loop {
        next += Duration::from_millis(POLL_MS);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
        if !crate::research::on() {
            scan = AutoScan::default();
            continue;
        }
        // Paused or in the frontend: the scan waits (its state kept).
        if !game_in_play() {
            continue;
        }
        let (veh, handle) = wheel_vehicle_and_handle();
        let snaps = if veh != 0 {
            let m = Mem(&read_guarded);
            read_regions(&m, base, veh, handle, local_player(&m, base))
        } else {
            Vec::new()
        };
        for line in scan.poll(ms(), veh, handle, &snaps, &mut limit) {
            wheel_core::log::line(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_word_keeps_up_to_four_values_and_drops_at_the_fifth() {
        let mut w = Word::new(0);
        assert!(!w.observe(0, 0), "the same value is no change");
        assert!(w.observe(100, 1));
        assert!(w.observe(200, 2));
        assert!(w.observe(300, 0), "a value seen before is a change, not a new value");
        assert!(w.observe(400, 3));
        assert_eq!(w.changes(), 4);
        assert!(w.alive());
        assert!(!w.observe(500, 4), "a 5th distinct value drops the word");
        assert!(!w.alive());
        assert!(!w.observe(600, 0), "dropped for good");
        assert!(w.history().is_empty(), "a dropped word frees its history");
    }

    #[test]
    fn a_word_is_dropped_past_16_changes_and_its_history_holds_16() {
        let mut w = Word::new(0);
        for k in 1..=16u64 {
            assert!(w.observe(k * 100, (k % 2) as u32), "change {k}");
        }
        assert!(w.alive());
        assert_eq!(w.changes(), 16);
        assert_eq!(w.history().len(), HISTORY);
        assert_eq!(w.history()[0], (100, 0, 1));
        assert_eq!(w.history()[15], (1600, 1, 0));
        assert!(!w.observe(1700, 1), "the 17th change drops it");
        assert!(!w.alive());
    }

    fn ch(region: Region, off: u32, old: u32, new: u32, total: u32) -> Changed {
        Changed { region, off, old, new, total }
    }

    #[test]
    fn a_change_line_puts_the_fewest_changes_first_and_caps_at_12() {
        assert_eq!(change_line(0, &[]), None);
        let line = change_line(
            12_400,
            &[ch(Region::P, 0x3c0, 2, 5, 3), ch(Region::V, 0x1a4, 0, 1, 1), ch(Region::L(2), 0x10, 0x1_0000, 7, 1)],
        )
        .unwrap();
        assert_eq!(line, "autodrive-scan: t=12.4s: V+0x1a4 0→1, L2+0x10 0x10000→7, P+0x3c0 2→5");
        let many: Vec<Changed> = (0..15).map(|i| ch(Region::C0C, i * 4, 0, 1, 15 - i)).collect();
        let line = change_line(1000, &many).unwrap();
        assert_eq!(line.matches('→').count(), CHANGE_LINE_MAX);
        assert!(line.starts_with("autodrive-scan: t=1.0s: C0C+0x38 0→1, C0C+0x34 0→1"), "{line}");
        assert!(line.ends_with(" (+3 more)"), "{line}");
    }

    #[test]
    fn the_line_limit_allows_6_a_second_and_counts_drops() {
        let mut l = LineLimit::default();
        assert!((0..6).all(|t| l.allow(t * 10)));
        assert!(!l.allow(100));
        assert!(!l.allow(999));
        assert_eq!(l.take_dropped(), 2);
        assert_eq!(l.take_dropped(), 0);
        assert!(l.allow(1000), "the first line left the window");
        assert!(!l.allow(1001));
    }

    fn le(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn snap(region: Region, base: u64, words: &[u32]) -> Snap {
        Snap { region, base, bytes: Some(le(words)) }
    }

    fn quiet() -> LineLimit {
        LineLimit::default()
    }

    /// Polls with a fresh limiter each time (no line refused).
    fn poll(s: &mut AutoScan, now: u64, veh: u64, snaps: &[Snap]) -> Vec<String> {
        s.poll(now, veh, 0x0004_0001, snaps, &mut quiet())
    }

    #[test]
    fn a_poll_logs_the_regions_once_then_the_changes_of_kept_words() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        let first = poll(&mut s, 1000, v, &[snap(Region::V, v, &[0, 0, 7]), snap(Region::P, 0x5000_0000, &[1])]);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].starts_with("autodrive-scan: armed for vehicle 0x40000000"), "{first:?}");
        assert!(first[0].contains("V=0x40000000") && first[0].contains("P=0x50000000"), "{first:?}");
        let lines = poll(&mut s, 1100, v, &[snap(Region::V, v, &[0, 1, 7]), snap(Region::P, 0x5000_0000, &[1])]);
        assert_eq!(lines, vec!["autodrive-scan: t=0.1s: V+0x4 0→1".to_string()]);
        assert!(poll(&mut s, 1200, v, &[snap(Region::V, v, &[0, 1, 7]), snap(Region::P, 0x5000_0000, &[1])]).is_empty());
        assert_eq!(s.counts(), (4, 4));
    }

    #[test]
    fn a_failed_read_skips_the_region_for_that_poll_only() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 0, v, &[snap(Region::V, v, &[0])]);
        let lines = poll(&mut s, 100, v, &[Snap { region: Region::V, base: v, bytes: None }]);
        assert!(lines.iter().all(|l| !l.contains('→')), "{lines:?}");
        assert_eq!(poll(&mut s, 200, v, &[snap(Region::V, v, &[2])]), vec!["autodrive-scan: t=0.2s: V+0x0 0→2".to_string()]);
    }

    #[test]
    fn a_new_vehicle_rearms_and_leaving_tells_the_summary() {
        let mut s = AutoScan::default();
        let (a, b) = (0x4000_0000, 0x4100_0000);
        poll(&mut s, 0, a, &[snap(Region::V, a, &[0, 0])]);
        poll(&mut s, 100, a, &[snap(Region::V, a, &[1, 0])]);
        poll(&mut s, 200, a, &[snap(Region::V, a, &[0, 0])]);
        // Another car: the old one's summary, then a fresh scan (its old words are gone).
        let lines = poll(&mut s, 300, b, &[snap(Region::V, b, &[5, 5])]);
        assert!(lines[0].starts_with("autodrive-scan: summary (vehicle 0x40000000"), "{lines:?}");
        assert!(lines[0].contains("V+0x0: 2 changes [0.1s 0→1, 0.2s 1→0]"), "{lines:?}");
        assert!(lines[1].starts_with("autodrive-scan: armed for vehicle 0x41000000"), "{lines:?}");
        assert_eq!(s.counts(), (2, 2));
        let lines = poll(&mut s, 400, b, &[snap(Region::V, b, &[5, 6])]);
        assert_eq!(lines, vec!["autodrive-scan: t=0.1s: V+0x4 5→6".to_string()], "times count from the new arm");
        // Out of the car: its summary (nothing changed twice), then nothing more.
        let lines = poll(&mut s, 500, 0, &[]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("autodrive-scan: summary (vehicle 0x41000000"), "{lines:?}");
        assert!(lines[0].contains("no word changed 2..16 times"), "{lines:?}");
        assert!(poll(&mut s, 600, 0, &[]).is_empty());
        assert_eq!(s.counts(), (0, 0));
    }

    #[test]
    fn a_region_at_a_new_base_starts_over() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 0, v, &[snap(Region::V, v, &[0]), snap(Region::L(0), 0x6000_0000, &[1])]);
        let lines = poll(&mut s, 100, v, &[snap(Region::V, v, &[0]), snap(Region::L(0), 0x6100_0000, &[2])]);
        assert!(lines.iter().all(|l| !l.contains('→')), "a new object is not a change: {lines:?}");
        assert!(lines.iter().any(|l| l.contains("L0=0x61000000")), "the new base is told: {lines:?}");
        assert_eq!(poll(&mut s, 200, v, &[snap(Region::V, v, &[0]), snap(Region::L(0), 0x6100_0000, &[3])]), vec![
            "autodrive-scan: t=0.2s: L0+0x0 2→3".to_string()
        ]);
    }

    #[test]
    fn the_summary_shows_2_to_16_changes_fewest_first_over_at_most_6_lines() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        // Word k changes min(k, 17) times (k = 0..40): word 0 never, word 1 once, words 17 and up 17 times.
        let n = 40usize;
        let mut words = vec![0u32; n];
        poll(&mut s, 0, v, &[snap(Region::V, v, &words)]);
        for step in 1..=17u32 {
            for (k, w) in words.iter_mut().enumerate() {
                if (k as u32) >= step {
                    *w = step % 2;
                }
            }
            poll(&mut s, u64::from(step) * 100, v, &[snap(Region::V, v, &words)]);
        }
        let lines = s.summary(20_000, 3);
        assert!(!lines.is_empty() && lines.len() <= SUMMARY_LINES, "{lines:?}");
        let all = lines.join("\n");
        assert_eq!(all.matches(" changes [").count(), 15, "words 2..=16 only: {all}");
        assert!(lines[0].starts_with("autodrive-scan: summary (vehicle 0x40000000"), "{all}");
        assert!(lines[0].contains("V+0x8: 2 changes [0.1s 0→1, 0.2s 1→0]"), "fewest first: {all}");
        assert!(!all.contains("V+0x4:"), "one change is not shown: {all}");
        assert!(all.contains("V+0x40: 16 changes"), "{all}");
        assert!(!all.contains("V+0x44:"), "17 changes: dropped: {all}");
        assert!(all.ends_with("[3 line(s) dropped by the rate limit]"), "{all}");
        let at = |needle: &str| all.find(needle).unwrap();
        assert!(at("V+0x8:") < at("V+0xc:") && at("V+0xc:") < at("V+0x40:"));
    }

    #[test]
    fn the_summary_caps_at_24_words() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 0, v, &[snap(Region::V, v, &[0; 30])]);
        poll(&mut s, 100, v, &[snap(Region::V, v, &[1; 30])]);
        poll(&mut s, 200, v, &[snap(Region::V, v, &[0; 30])]);
        let lines = s.summary(300, 0);
        assert!(lines.len() <= SUMMARY_LINES);
        assert_eq!(lines.join("\n").matches(" changes [").count(), SUMMARY_MAX);
        assert!(lines.iter().all(|l| l.starts_with("autodrive-scan: summary")), "{lines:?}");
    }

    #[test]
    fn the_summary_comes_every_30_s() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 1000, v, &[snap(Region::V, v, &[0])]);
        assert!(poll(&mut s, 30_900, v, &[snap(Region::V, v, &[0])]).is_empty());
        let lines = poll(&mut s, 31_000, v, &[snap(Region::V, v, &[0])]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("autodrive-scan: summary"), "{lines:?}");
        assert!(poll(&mut s, 31_100, v, &[snap(Region::V, v, &[0])]).is_empty());
    }

    #[test]
    fn the_limit_holds_lines_to_6_a_second() {
        let mut s = AutoScan::default();
        let mut l = LineLimit::default();
        let v = 0x4000_0000;
        let mut logged = 0;
        for k in 0..10u64 {
            logged += s.poll(k * 100, v, 1, &[snap(Region::V, v, &[(k % 2) as u32])], &mut l).len();
        }
        assert_eq!(logged, LINES_PER_SECOND);
        assert_eq!(l.take_dropped(), 4);
    }

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct Fake(BTreeMap<u64, u8>);

    impl Fake {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn u32(&mut self, at: u64, v: u32) {
            self.put(at, &v.to_le_bytes());
        }
        fn u64(&mut self, at: u64, v: u64) {
            self.put(at, &v.to_le_bytes());
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    #[test]
    fn regions_are_read_whole_and_unreadable_ones_have_no_bytes() {
        // No component tables: V and P only.
        let mut f = Fake::default();
        let (v, p) = (0x4000_0000u64, 0x5000_0000u64);
        f.put(v, &vec![0xaa; V_LEN]);
        f.put(p, &vec![0xbb; P_LEN - 1]); // one byte short: unreadable
        let read = |at, len| f.read(at, len);
        let snaps = read_regions(&Mem(&read), 0x1_4000_0000, v, 0x0004_0001, Some(p));
        assert_eq!(snaps.len(), 2, "{:?}", snaps.iter().map(|s| s.region).collect::<Vec<_>>());
        assert_eq!((snaps[0].region, snaps[0].base, snaps[0].bytes.as_ref().map(Vec::len)), (Region::V, v, Some(V_LEN)));
        assert_eq!((snaps[1].region, snaps[1].base, snaps[1].bytes.is_none()), (Region::P, p, true));
        // A bad player pointer: no P.
        let snaps = read_regions(&Mem(&read), 0x1_4000_0000, v, 0x0004_0001, Some(3));
        assert_eq!(snaps.iter().map(|s| s.region).collect::<Vec<_>>(), vec![Region::V]);
    }

    #[test]
    fn the_controls_store_and_its_list_entries_are_read_up_to_8() {
        const BASE: u64 = 0x1_4000_0000;
        // The vehicle component tables (player.rs: VEH_COMP_STRIDE/MAP/POOLS).
        let mut f = Fake::default();
        let (v, map, pools, pool0c) = (0x4000_0000u64, 0x7000_0000u64, 0x7100_0000u64, 0x7200_0000u64);
        let handle = 0x0004_0003u32; // entity index 3
        let stride = 0x40u64;
        f.u32(BASE + 0x0abb_dfe4, stride as u32);
        f.u64(BASE + 0x0abb_dff0, map);
        f.u64(BASE + 0x0abb_e000, pools);
        f.put(map + (3 * stride + 0x0c) * 2, &2u16.to_le_bytes()); // slot 2
        f.u64(pools + 0x0c * 16, pool0c);
        f.u64(pools + 0x0c * 16 + 8, 0x400); // element size
        let c0c = pool0c + 2 * 0x400;
        f.put(c0c, &vec![0; C0C_LEN]);
        let list = 0x7300_0000u64;
        f.u64(c0c + 0xe0, list);
        f.u32(list + 0x0c, 10);
        for i in 0..10u64 {
            let e = 0x7400_0000 + i * 0x1000;
            f.u64(list + 0x10 + 8 * i, e);
            if i != 1 {
                f.put(e, &vec![i as u8; ENTRY_LEN]);
            }
        }
        f.u64(list + 0x10 + 8 * 2, 0); // a null entry: left out
        f.put(v, &vec![0; V_LEN]);
        let read = |at, len| f.read(at, len);
        let snaps = read_regions(&Mem(&read), BASE, v, handle, None);
        let got: Vec<(Region, u64, bool)> = snaps.iter().map(|s| (s.region, s.base, s.bytes.is_some())).collect();
        let mut want = vec![(Region::V, v, true), (Region::C0C, c0c, true)];
        for i in 0..8u64 {
            if i != 2 {
                want.push((Region::L(i as u8), 0x7400_0000 + i * 0x1000, i != 1));
            }
        }
        assert_eq!(got, want);
        assert_eq!(snaps[1].bytes.as_ref().map(Vec::len), Some(C0C_LEN));
        assert_eq!(snaps[2].bytes.as_ref().map(Vec::len), Some(ENTRY_LEN));
    }
}
