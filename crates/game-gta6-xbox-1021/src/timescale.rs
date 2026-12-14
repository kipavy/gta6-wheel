//! Discovery scan for the game's time scale (`research = 1` only): a global f32 in the title image's writable
//! data that is exactly 1.0 in normal play, drops while the game is in slow motion (weapon wheel, aiming while
//! driving, crash cam) and returns to 1.0. The impact detector reads the vehicle matrix, which moves about 10x
//! less per frame in slow motion, so it needs that scale to stay quiet; this scan only finds the address.
//!
//! Method: every 4-aligned f32 that is bit-exactly 1.0 in the image's writable, non-executable sections is a
//! candidate; each poll (100 ms, while the player is in play) re-reads the pages that still hold candidates and
//! drops any whose value leaves [0, 1.5] or is not finite. The ones that dip below 1.0 and come back, in step
//! with the slow motion the tester triggers, are logged with their RVA.
//!
//! Reads only, every one guarded (`image::read_into`), on its own thread; nothing is written to the game. The
//! core ([`TimeScan`], the PE parsing, the log limiter) has no Windows calls so it is tested on the host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::fmt::Write as _;

/// `1.0f32` as bits.
const ONE_BITS: u32 = 0x3f80_0000;
/// Candidates kept at most.
pub(crate) const MAX_CANDIDATES: usize = 400_000;
/// Bytes of sections scanned at most.
pub(crate) const MAX_SCAN_BYTES: u64 = 96 * 1024 * 1024;
const PAGE: u32 = 4096;
/// A value in this range counts as a dip (slow motion), as opposed to 1.0 or a pause (0.0).
const DIP_LOW: f32 = 0.005;
const DIP_HIGH: f32 = 0.95;
/// A value above this is not a time scale.
const SCALE_MAX: f32 = 1.5;
/// Most entries on one `dip:` / `back to 1.0:` line, and on the `summary:` line.
pub(crate) const EVENT_LINE_MAX: usize = 12;
pub(crate) const SUMMARY_MAX: usize = 16;
/// Log lines per second at most, over every `timescale:` line, split so that neither kind starves the other:
/// event lines (`dip:`, `back to 1.0:`) may use [`EVENT_LINES_PER_SECOND`], everything else the rest.
const LINES_PER_SECOND: usize = 6;
const EVENT_LINES_PER_SECOND: usize = 4;
/// Time one poll may spend reading pages; the pages are read round-robin across polls.
pub(crate) const POLL_BUDGET_MS: u64 = 3;
/// A candidate with more dips than this is noise: its `dip:` / `back to 1.0:` lines stop (it stays in the summary).
const MUTE_AFTER_DIPS: u32 = 4;
/// `back to 1.0:` is logged only for dips at least this long.
const MIN_BACK_MS: u64 = 1000;
/// A "slow-mo-like" dip lasts this long (ms) and reaches at most [`SLOW_MIN`].
const SLOW_MS: std::ops::RangeInclusive<u64> = 1500..=10_000;
const SLOW_MIN: f32 = 0.6;
/// A full sweep of every range slower than this (ms) is logged once.
pub(crate) const SLOW_SWEEP_MS: u64 = 1000;


const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SCN_MEM_WRITE: u32 = 0x8000_0000;

/// A writable, non-executable section of the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Section {
    pub name: String,
    pub rva: u32,
    pub size: u32,
}

/// The writable, non-executable sections named by a PE32+ header (DOS `e_lfanew`, NT headers, section table),
/// with their `VirtualSize`. Empty when the header is not a PE or is cut short.
pub(crate) fn writable_sections(header: &[u8]) -> Vec<Section> {
    let u16_at = |at: usize| header.get(at..at.checked_add(2)?).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| header.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let parse = || -> Option<Vec<Section>> {
        if header.get(0..2)? != b"MZ" {
            return None;
        }
        let pe = usize::try_from(u32_at(0x3c)?).ok()?;
        if header.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let count = usize::from(u16_at(pe + 6)?);
        let optional_size = usize::from(u16_at(pe + 20)?);
        let table = pe.checked_add(24)?.checked_add(optional_size)?;
        let mut out = Vec::new();
        for i in 0..count {
            let at = table.checked_add(i.checked_mul(40)?)?;
            let name = header.get(at..at + 8)?;
            let end = name.iter().position(|&b| b == 0).unwrap_or(8);
            let flags = u32_at(at + 36)?;
            if flags & SCN_MEM_WRITE != 0 && flags & SCN_MEM_EXECUTE == 0 {
                out.push(Section {
                    name: String::from_utf8_lossy(&name[..end]).into_owned(),
                    rva: u32_at(at + 12)?,
                    size: u32_at(at + 8)?,
                });
            }
        }
        Some(out)
    };
    parse().unwrap_or_default()
}

/// The sections cut so that their sizes add up to at most `cap` bytes (the last one shortened); whether any
/// byte was cut.
pub(crate) fn cap_sections(sections: Vec<Section>, cap: u64) -> (Vec<Section>, bool) {
    let mut left = cap;
    let mut capped = false;
    let mut out = Vec::new();
    for mut s in sections {
        if left == 0 {
            capped = true;
            break;
        }
        if u64::from(s.size) > left {
            s.size = left as u32;
            capped = true;
        }
        left -= u64::from(s.size);
        out.push(s);
    }
    (out, capped)
}

/// What one observation did to a candidate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Change {
    /// Entered a dip (value now in [0.005, 0.95)); `prior` dips came before.
    Entered { value: f32, prior: u32 },
    /// Left a dip after `ms` milliseconds; this was dip number `dip`, whose lowest value was `min`.
    Returned { ms: u64, dip: u32, min: f32 },
}

/// A candidate time-scale address and what it has done.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub rva: u32,
    alive: bool,
    dipped: bool,
    paused: bool,
    pub dips: u32,
    /// Dips that lasted [`SLOW_MS`] and reached [`SLOW_MIN`] or lower.
    pub slow_dips: u32,
    pub pauses: u32,
    pub min: f32,
    dip_min: f32,
    pub dipped_ms: u64,
    dip_start: u64,
}

impl Candidate {
    fn new(rva: u32) -> Self {
        Candidate {
            rva,
            alive: true,
            dipped: false,
            paused: false,
            dips: 0,
            slow_dips: 0,
            pauses: 0,
            min: f32::INFINITY,
            dip_min: f32::INFINITY,
            dipped_ms: 0,
            dip_start: 0,
        }
    }
}

/// The next cursor over `count` ranges after reading the one at `cursor`, and whether that wrapped (a full sweep
/// is done). `count` 0 gives `(0, false)`.
pub(crate) fn advance(cursor: usize, count: usize) -> (usize, bool) {
    if count == 0 {
        return (0, false);
    }
    let next = cursor.saturating_add(1);
    if next >= count {
        (0, true)
    } else {
        (next, false)
    }
}

/// What one [`TimeScan::poll`] found.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct PollOut {
    /// `(rva, change)` for the candidates of the ranges read.
    pub changes: Vec<(u32, Change)>,
    /// A sweep of every range finished: `(ms since it began, ranges)`.
    pub sweep: Option<(u64, usize)>,
}

/// The set of candidates, sorted by RVA once [`TimeScan::finish_seed`] ran.
#[derive(Debug, Default)]
pub(crate) struct TimeScan {
    cands: Vec<Candidate>,
    /// `(first candidate's RVA, bytes to its last candidate's end)` per 4 KiB page that holds a live candidate:
    /// a read never goes outside what holds candidates, so never past the end of a section.
    ranges: Vec<(u32, usize)>,
    cursor: usize,
    sweep_started: Option<u64>,
    capped: bool,
    /// Live candidates, kept up to date where they are added and killed.
    alive_count: usize,
}

impl TimeScan {
    /// Adds every 4-aligned f32 in `bytes` that is bit-exactly 1.0; `rva_start` is the RVA of `bytes[0]` (taken
    /// as 4-aligned: a misaligned start skips to the next aligned address).
    pub fn seed(&mut self, rva_start: u32, bytes: &[u8]) {
        let skip = (4 - rva_start % 4) % 4;
        let mut rva = rva_start.saturating_add(skip);
        let mut at = skip as usize;
        while let Some(b) = bytes.get(at..at + 4) {
            if u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == ONE_BITS {
                if self.cands.len() >= MAX_CANDIDATES {
                    self.capped = true;
                    return;
                }
                self.cands.push(Candidate::new(rva));
                self.alive_count += 1;
            }
            at += 4;
            rva = rva.saturating_add(4);
        }
    }

    /// Sorts and de-duplicates after seeding (sections may have been read out of order).
    pub fn finish_seed(&mut self) {
        self.cands.sort_by_key(|c| c.rva);
        self.cands.dedup_by_key(|c| c.rva);
        self.alive_count = self.cands.iter().filter(|c| c.alive).count();
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.ranges.clear();
        let mut current: Option<(u32, u32, u32)> = None; // page, first rva, end
        for c in self.cands.iter().filter(|c| c.alive) {
            let page = c.rva & !(PAGE - 1);
            match &mut current {
                Some((p, _, end)) if *p == page => *end = c.rva + 4,
                _ => {
                    if let Some((_, first, end)) = current {
                        self.ranges.push((first, (end - first) as usize));
                    }
                    current = Some((page, c.rva, c.rva + 4));
                }
            }
        }
        if let Some((_, first, end)) = current {
            self.ranges.push((first, (end - first) as usize));
        }
        if self.cursor >= self.ranges.len() {
            self.cursor = 0;
        }
    }

    pub fn capped(&self) -> bool {
        self.capped
    }

    pub fn alive(&self) -> usize {
        self.alive_count
    }

    #[cfg(test)]
    pub fn any_dipped_ever(&self) -> bool {
        self.cands.iter().any(|c| c.alive && c.dips > 0)
    }

    /// The unique 4 KiB pages (RVA of the page start, ascending) that still hold a candidate.
    pub fn pages(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for &(first, _) in &self.ranges {
            let page = first & !(PAGE - 1);
            if out.last() != Some(&page) {
                out.push(page);
            }
        }
        out
    }

    fn index(&self, rva: u32) -> Option<usize> {
        self.cands.binary_search_by_key(&rva, |c| c.rva).ok()
    }

    /// Feeds one value of the candidate at `rva`. Drops it for good when not finite, below 0 or above 1.5.
    /// Once dipped it stays dipped (0.0 and (0, 0.005) included) until the value is back to 0.95 or more.
    /// Returns what is worth a log line: not a candidate that dipped more than [`MUTE_AFTER_DIPS`] times, and
    /// no return from a dip shorter than [`MIN_BACK_MS`] (both still counted).
    pub fn observe(&mut self, now_ms: u64, rva: u32, value: f32) -> Option<Change> {
        let i = self.index(rva)?;
        let c = &mut self.cands[i];
        if !c.alive {
            return None;
        }
        if !value.is_finite() || value < 0.0 || value > SCALE_MAX {
            c.alive = false;
            self.alive_count -= 1;
            return None;
        }
        if value == 0.0 {
            if !c.paused {
                c.pauses += 1;
            }
            c.paused = true;
        } else {
            c.paused = false;
        }
        if (DIP_LOW..DIP_HIGH).contains(&value) {
            c.min = c.min.min(value);
            c.dip_min = c.dip_min.min(value);
            if !c.dipped {
                c.dipped = true;
                c.dips += 1;
                c.dip_start = now_ms;
                c.dip_min = value;
                return (c.dips <= MUTE_AFTER_DIPS).then_some(Change::Entered { value, prior: c.dips - 1 });
            }
        } else if c.dipped && value >= DIP_HIGH {
            c.dipped = false;
            let ms = now_ms.saturating_sub(c.dip_start);
            c.dipped_ms += ms;
            if SLOW_MS.contains(&ms) && c.dip_min <= SLOW_MIN {
                c.slow_dips += 1;
            }
            return (c.dips <= MUTE_AFTER_DIPS && ms >= MIN_BACK_MS).then_some(Change::Returned {
                ms,
                dip: c.dips,
                min: c.dip_min,
            });
        }
        None
    }

    /// Drops the candidates in `[start, start + len)` (its read failed).
    fn drop_range(&mut self, start: u32, len: usize) {
        let end = start.saturating_add(len as u32);
        let from = self.cands.partition_point(|c| c.rva < start);
        for c in self.cands[from..].iter_mut().take_while(|c| c.rva < end) {
            if c.alive {
                self.alive_count -= 1;
            }
            c.alive = false;
        }
    }

    /// Removes the dropped candidates.
    pub fn compact(&mut self) {
        self.cands.retain(|c| c.alive);
        self.rebuild();
    }

    /// One poll: reads ranges round-robin from the persistent cursor through `read` (RVA, buffer; `false` when
    /// unreadable, which drops the range's candidates), observing each with `now_ms`, until a full sweep is done
    /// or `out_of_time()` says so (checked after each range: at least one is read).
    pub fn poll(
        &mut self,
        now_ms: u64,
        mut read: impl FnMut(u32, &mut [u8]) -> bool,
        mut out_of_time: impl FnMut() -> bool,
    ) -> PollOut {
        let mut out = PollOut::default();
        let n = self.ranges.len();
        if n == 0 {
            return out;
        }
        if self.cursor >= n {
            self.cursor = 0;
        }
        if self.cursor == 0 && self.sweep_started.is_none() {
            self.sweep_started = Some(now_ms);
        }
        let mut buf = vec![0u8; PAGE as usize];
        let mut dead = false;
        for _ in 0..n {
            let (start, len) = self.ranges[self.cursor];
            let len = len.min(buf.len());
            if read(start, &mut buf[..len]) {
                let from = self.cands.partition_point(|c| c.rva < start);
                let end = start + len as u32;
                for i in from..self.cands.len() {
                    let rva = self.cands[i].rva;
                    if rva >= end {
                        break;
                    }
                    let off = (rva - start) as usize;
                    let Some(b) = buf.get(off..off + 4) else { continue };
                    let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    let seen = self.observe(now_ms, rva, v);
                    // Killed by this value (not finite, negative, above 1.5): compact once the poll is done.
                    dead |= !self.cands[i].alive;
                    if let Some(ch) = seen {
                        out.changes.push((rva, ch));
                    }
                }
            } else {
                self.drop_range(start, len);
                dead = true;
            }
            let (next, wrapped) = advance(self.cursor, n);
            self.cursor = next;
            if wrapped {
                out.sweep = self.sweep_started.take().map(|s| (now_ms.saturating_sub(s), n));
                // The next sweep begins here, even in the middle of a poll.
                self.sweep_started = Some(now_ms);
            }
            if out_of_time() {
                break;
            }
        }
        if dead {
            self.compact();
        }
        out
    }

    /// The survivors that ever dipped: most slow-mo-like dips first, then fewest dips, then RVA; at most `max`.
    pub fn top(&self, max: usize) -> Vec<&Candidate> {
        let mut v: Vec<&Candidate> = self.cands.iter().filter(|c| c.alive && c.dips > 0).collect();
        v.sort_by(|a, b| b.slow_dips.cmp(&a.slow_dips).then(a.dips.cmp(&b.dips)).then(a.rva.cmp(&b.rva)));
        v.truncate(max);
        v
    }

    /// `summary: base+0x…: 2 slow-mo-like of 3 dips, min 0.100, 9800 ms below 1.0; …` (without the `timescale: `
    /// prefix), if any candidate dipped; `dropped` is the number of lines the limiter refused since the last one.
    /// `now_ms` adds the running time of a dip still open.
    pub fn summary(&self, now_ms: u64, dropped: u64) -> Option<String> {
        let top = self.top(SUMMARY_MAX);
        if top.is_empty() {
            return None;
        }
        let mut s = String::from("summary: ");
        for (i, c) in top.iter().enumerate() {
            if i > 0 {
                s.push_str("; ");
            }
            let open = if c.dipped { now_ms.saturating_sub(c.dip_start) } else { 0 };
            let _ = write!(
                s,
                "base+{:#x}: {} slow-mo-like of {} dips, min {:.3}, {} ms below 1.0",
                c.rva,
                c.slow_dips,
                c.dips,
                c.min,
                c.dipped_ms + open
            );
            if c.pauses > 0 {
                let _ = write!(s, ", {} pauses", c.pauses);
            }
        }
        if dropped > 0 {
            let _ = write!(s, " [{dropped} line(s) dropped by the rate limit since the last summary]");
        }
        Some(s)
    }
}

/// `dip: N candidate(s) below 1.0: base+0x…=0.100, …` and `back to 1.0: …` lines (without prefix) from a poll's
/// changes, most plausible first (fewest earlier dips, then lowest value), at most [`EVENT_LINE_MAX`] entries each.
pub(crate) fn event_lines(changes: &[(u32, Change)]) -> Vec<String> {
    let mut entered: Vec<(u32, u32, f32)> = changes
        .iter()
        .filter_map(|(r, c)| match c {
            Change::Entered { value, prior } => Some((*r, *prior, *value)),
            _ => None,
        })
        .collect();
    entered.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0)));
    let mut back: Vec<(u32, u64, u32, f32)> = changes
        .iter()
        .filter_map(|(r, c)| match c {
            Change::Returned { ms, dip, min } => Some((*r, *ms, *dip, *min)),
            _ => None,
        })
        .collect();
    back.sort_by(|a, b| (a.2).cmp(&b.2).then(a.3.total_cmp(&b.3)).then(a.0.cmp(&b.0)));
    let mut lines = Vec::new();
    if !entered.is_empty() {
        let mut s = format!("dip: {} candidate(s) below 1.0: ", entered.len());
        for (i, (rva, _, v)) in entered.iter().take(EVENT_LINE_MAX).enumerate() {
            let _ = write!(s, "{}base+{:#x}={:.3}", if i > 0 { ", " } else { "" }, rva, v);
        }
        lines.push(s);
    }
    if !back.is_empty() {
        let mut s = String::from("back to 1.0: ");
        for (i, (rva, ms, dip, _)) in back.iter().take(EVENT_LINE_MAX).enumerate() {
            let _ = write!(s, "{}base+{:#x} after {} ms (dip #{})", if i > 0 { ", " } else { "" }, rva, ms, dip);
        }
        lines.push(s);
    }
    lines
}

/// Which budget a log line draws on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `dip:` and `back to 1.0:`.
    Event,
    /// Seed, summary, sweep, reseed lines.
    Other,
}

/// Allows at most [`LINES_PER_SECOND`] lines in any one-second window, of which at most
/// [`EVENT_LINES_PER_SECOND`] events: the other kinds always keep their share. Counts what it refuses.
#[derive(Debug, Default)]
pub(crate) struct LineLimit {
    stamps: Vec<(u64, Kind)>,
    dropped: u64,
}

impl LineLimit {
    pub fn allow(&mut self, now_ms: u64, kind: Kind) -> bool {
        self.stamps.retain(|&(t, _)| now_ms.saturating_sub(t) < 1000);
        let events = self.stamps.iter().filter(|s| s.1 == Kind::Event).count();
        let others = self.stamps.len() - events;
        let ok = match kind {
            Kind::Event => events < EVENT_LINES_PER_SECOND,
            Kind::Other => others < LINES_PER_SECOND - EVENT_LINES_PER_SECOND,
        };
        if ok {
            self.stamps.push((now_ms, kind));
        } else {
            self.dropped += 1;
        }
        ok
    }

    /// Lines refused since the last call.
    pub fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }
}

/// Starts the scan thread (it idles while research is off).
#[cfg(windows)]
pub(crate) fn start(base: usize) {
    let t = std::thread::Builder::new().name("gta6_wheel timescale".into()).spawn(move || run(base));
    if let Err(e) = t {
        wheel_core::log::line(format!("timescale: thread not started: {e}"));
    }
}

/// Seeds again after this long when the first seed found nothing (the image's data may not be mapped yet).
#[cfg(windows)]
const RESEED_AFTER_MS: u64 = 10_000;
#[cfg(windows)]
const MAX_SEEDS: u32 = 3;

#[cfg(windows)]
fn run(base: usize) {
    use std::time::{Duration, Instant};
    let mut scan: Option<TimeScan> = None;
    let mut seeds = 0u32;
    let mut seeded_some = false;
    let mut seeded_at = 0u64;
    let mut limit = LineLimit::default();
    let mut was_on = false;
    let mut sweep_told = false;
    let mut last_summary = crate::player::ms();
    fn log(limit: &mut LineLimit, kind: Kind, msg: String) {
        if limit.allow(crate::player::ms(), kind) {
            wheel_core::log::line(format!("timescale: {msg}"));
        }
    }
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let now = crate::player::ms();
        if !crate::research::on() {
            if was_on {
                was_on = false;
                let dropped = limit.take_dropped();
                if let Some(s) = scan.as_ref().and_then(|s| s.summary(now, dropped)) {
                    log(&mut limit, Kind::Other, s);
                }
            }
            continue;
        }
        was_on = true;
        if !crate::player::game_in_play() {
            continue;
        }
        let reseed = scan.as_ref().is_some_and(|s| s.alive() == 0)
            && seeds < MAX_SEEDS
            && now.saturating_sub(seeded_at) >= RESEED_AFTER_MS;
        if scan.is_none() || reseed {
            if reseed {
                log(&mut limit, Kind::Other, format!("{}, seeding again (attempt {})", if seeded_some { "no candidates left (all dropped)" } else { "seed found no candidates" }, seeds + 1));
            }
            scan = Some(seed_image(base, &mut limit));
            seeds += 1;
            seeded_some = scan.as_ref().is_some_and(|s| s.alive() > 0);
            seeded_at = crate::player::ms();
            // The seed is slow by nature; the poll budget is measured from here.
            continue;
        }
        let Some(s) = scan.as_mut() else { continue };
        let started = Instant::now();
        let budget = Duration::from_millis(POLL_BUDGET_MS);
        let out = s.poll(now, |rva, buf| crate::image::read_into(base + rva as usize, buf), || started.elapsed() >= budget);
        let motion = crate::player::vehicle_motion();
        for mut line in event_lines(&out.changes) {
            if line.starts_with("dip:") {
                if let Some((kmh, _)) = motion {
                    let _ = write!(line, " (vehicle {kmh:.0} km/h)");
                }
            }
            log(&mut limit, Kind::Event, line);
        }
        if let Some((ms, ranges)) = out.sweep {
            if ms > SLOW_SWEEP_MS && !sweep_told {
                sweep_told = true;
                log(&mut limit, Kind::Other, format!("a full sweep took {ms} ms over {ranges} ranges (3 ms budget per poll)"));
            }
        }
        if now.saturating_sub(last_summary) >= 30_000 {
            last_summary = now;
            let dropped = limit.take_dropped();
            if let Some(m) = s.summary(now, dropped) {
                log(&mut limit, Kind::Other, m);
            }
        }
    }
}

/// Parses the image's sections, reads them and seeds a [`TimeScan`]; logs what it found.
#[cfg(windows)]
fn seed_image(base: usize, limit: &mut LineLimit) -> TimeScan {
    let t0 = std::time::Instant::now();
    let mut scan = TimeScan::default();
    let mut header = vec![0u8; 0x1000];
    let sections = if crate::image::read_into(base, &mut header) { writable_sections(&header) } else { Vec::new() };
    let (sections, capped) = cap_sections(sections, MAX_SCAN_BYTES);
    let mut msg = String::from("sections:");
    for s in &sections {
        let _ = write!(msg, " {} rva={:#x} size={:#x};", s.name, s.rva, s.size);
    }
    if capped {
        msg.push_str(" (capped at 96 MiB)");
    }
    if limit.allow(crate::player::ms(), Kind::Other) {
        wheel_core::log::line(format!("timescale: {msg}"));
    }
    const CHUNK: usize = 1 << 20;
    let mut buf = vec![0u8; CHUNK];
    for s in &sections {
        let mut off = 0usize;
        while off < s.size as usize {
            // Every read is clamped to the section's end.
            let n = CHUNK.min(s.size as usize - off);
            let rva = s.rva as usize + off;
            if crate::image::read_into(base + rva, &mut buf[..n]) {
                scan.seed(rva as u32, &buf[..n]);
            } else {
                // A hole in the chunk: take it page by page and skip the unreadable ones.
                let mut p = 0usize;
                while p < n {
                    let m = (PAGE as usize).min(n - p);
                    if crate::image::read_into(base + rva + p, &mut buf[..m]) {
                        scan.seed((rva + p) as u32, &buf[..m]);
                    }
                    p += m;
                }
            }
            off += n;
        }
    }
    scan.finish_seed();
    let mut line = format!(
        "seeded {} candidates over {} pages in {} sections ({} ms)",
        scan.alive(),
        scan.pages().len(),
        sections.len(),
        t0.elapsed().as_millis()
    );
    if scan.capped() {
        line.push_str(" (capped at 400000 candidates)");
    }
    if limit.allow(crate::player::ms(), Kind::Other) {
        wheel_core::log::line(format!("timescale: {line}"));
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of(vals: &[f32]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn scan_with(rvas: &[u32]) -> TimeScan {
        let mut s = TimeScan::default();
        for &r in rvas {
            s.seed(r, &1.0f32.to_le_bytes());
        }
        s.finish_seed();
        s
    }

    #[test]
    fn seed_finds_only_aligned_exact_ones() {
        let mut s = TimeScan::default();
        // 0x1000: 1.0, 0.99999994, 1.0000001, 1.0 -> candidates at 0x1000 and 0x100c.
        s.seed(0x1000, &bytes_of(&[1.0, f32::from_bits(0x3f7f_ffff), f32::from_bits(0x3f80_0001), 1.0]));
        // A 1.0 at an odd byte offset is not aligned.
        let mut odd = vec![0u8];
        odd.extend_from_slice(&1.0f32.to_le_bytes());
        odd.extend_from_slice(&[0, 0, 0]);
        s.seed(0x2000, &odd);
        s.finish_seed();
        let rvas: Vec<u32> = s.cands.iter().map(|c| c.rva).collect();
        assert_eq!(rvas, vec![0x1000, 0x100c]);
    }

    #[test]
    fn seed_caps_candidates() {
        let mut s = TimeScan::default();
        let ones = bytes_of(&vec![1.0f32; MAX_CANDIDATES + 10]);
        s.seed(0, &ones);
        assert_eq!(s.cands.len(), MAX_CANDIDATES);
        assert!(s.capped());
    }

    #[test]
    fn observe_drops_bad_values_for_good() {
        let mut s = scan_with(&[0x10, 0x20, 0x30, 0x40]);
        s.observe(0, 0x10, f32::NAN);
        s.observe(0, 0x20, -0.5);
        s.observe(0, 0x30, 1.6);
        s.observe(0, 0x40, 1.5);
        assert_eq!(s.alive(), 1);
        // A dropped candidate stays dropped.
        assert_eq!(s.observe(5, 0x10, 0.5), None);
        s.compact();
        assert_eq!(s.cands.len(), 1);
        assert_eq!(s.cands[0].rva, 0x40);
    }

    #[test]
    fn dip_entry_return_and_ms_accounting() {
        let mut s = scan_with(&[0x10]);
        assert_eq!(s.observe(100, 0x10, 1.0), None);
        assert_eq!(s.observe(200, 0x10, 0.3), Some(Change::Entered { value: 0.3, prior: 0 }));
        assert_eq!(s.observe(300, 0x10, 0.1), None);
        assert_eq!(s.observe(3600, 0x10, 1.0), Some(Change::Returned { ms: 3400, dip: 1, min: 0.1 }));
        assert_eq!(s.observe(4000, 0x10, 0.5), Some(Change::Entered { value: 0.5, prior: 1 }));
        // 500 ms: counted, not logged.
        assert_eq!(s.observe(4500, 0x10, 1.0), None);
        let c = &s.cands[0];
        assert_eq!((c.dips, c.dipped_ms), (2, 3900));
        assert!((c.min - 0.1).abs() < 1e-6);
    }

    #[test]
    fn short_dips_are_not_logged_back_but_1000_ms_is() {
        let mut s = scan_with(&[0x10]);
        s.observe(0, 0x10, 0.5);
        assert_eq!(s.observe(999, 0x10, 1.0), None);
        s.observe(2000, 0x10, 0.5);
        assert_eq!(s.observe(3000, 0x10, 1.0), Some(Change::Returned { ms: 1000, dip: 2, min: 0.5 }));
    }

    #[test]
    fn a_candidate_with_more_than_four_dips_is_muted_but_counted() {
        let mut s = scan_with(&[0x10]);
        let mut logged = 0;
        for k in 0..6u64 {
            logged += s.observe(k * 10_000, 0x10, 0.2).is_some() as u32;
            logged += s.observe(k * 10_000 + 2000, 0x10, 1.0).is_some() as u32;
        }
        assert_eq!(logged, 8); // dips 1..=4, each entry and return
        assert_eq!(s.cands[0].dips, 6);
        assert!(s.summary(0, 0).unwrap().contains("6 dips"));
    }

    #[test]
    fn a_dip_is_left_only_at_0_95_or_more() {
        let mut s = scan_with(&[0x10]);
        s.observe(0, 0x10, 0.5);
        assert_eq!(s.observe(2000, 0x10, 0.0), None);
        assert_eq!(s.observe(2100, 0x10, 0.001), None);
        assert!(s.cands[0].dipped);
        assert_eq!(s.observe(3000, 0x10, 1.0), Some(Change::Returned { ms: 3000, dip: 1, min: 0.5 }));
        assert_eq!(s.cands[0].pauses, 1);
    }

    #[test]
    fn zero_is_a_pause_not_a_dip() {
        let mut s = scan_with(&[0x10]);
        assert_eq!(s.observe(0, 0x10, 0.0), None);
        assert_eq!(s.observe(10, 0x10, 0.0), None);
        assert_eq!(s.observe(20, 0x10, 1.0), None);
        assert_eq!(s.observe(30, 0x10, 0.0), None);
        let c = &s.cands[0];
        assert!(c.alive);
        assert_eq!((c.dips, c.pauses), (0, 2));
        assert!(!s.any_dipped_ever());
        assert_eq!(s.summary(0, 0), None);
    }

    #[test]
    fn summary_ranks_slow_mo_like_first_then_fewer_dips_and_caps() {
        let rvas: Vec<u32> = (0..20).map(|i| 0x100 + i * 4).collect();
        let mut s = scan_with(&rvas);
        // 0x100: 1 slow dip of 1; 0x104: 2 slow of 3; 0x108: 3 flickers (100 ms) and no slow;
        // 0x10c: 1 slow dip, min 0.8 (too shallow) -> not slow-mo-like; the rest: one 100 ms dip each.
        let dip = |s: &mut TimeScan, r: u32, t: u64, len: u64, v: f32| {
            s.observe(t, r, v);
            s.observe(t + len, r, 1.0);
        };
        dip(&mut s, 0x100, 0, 3000, 0.2);
        dip(&mut s, 0x104, 0, 3000, 0.2);
        dip(&mut s, 0x104, 10_000, 3000, 0.3);
        dip(&mut s, 0x104, 20_000, 100, 0.3);
        for k in 0..3 {
            dip(&mut s, 0x108, k * 1000, 100, 0.5);
        }
        dip(&mut s, 0x10c, 0, 3000, 0.8);
        for r in &rvas[4..] {
            dip(&mut s, *r, 0, 100, 0.5);
        }
        let top: Vec<(u32, u32, u32)> = s.top(SUMMARY_MAX).iter().map(|c| (c.rva, c.slow_dips, c.dips)).collect();
        assert_eq!(top.len(), SUMMARY_MAX);
        assert_eq!(top[0], (0x104, 2, 3)); // most slow-mo-like dips first
        assert_eq!(top[1], (0x100, 1, 1));
        assert_eq!(top[2], (0x10c, 0, 1)); // none slow: fewer dips, then RVA
        assert!(top.iter().all(|t| t.0 != 0x108)); // 3 flickers rank last and fall off the cap
    }

    #[test]
    fn pages_are_unique_and_ascending() {
        let s = scan_with(&[0x1000, 0x1004, 0x1ffc, 0x2000, 0x5010]);
        assert_eq!(s.pages(), vec![0x1000, 0x2000, 0x5000]);
        // A range covers first candidate to last candidate end, never beyond.
        assert_eq!(s.ranges, vec![(0x1000, 0x1000), (0x2000, 4), (0x5010, 4)]);
    }

    #[test]
    fn advance_wraps_and_handles_empty() {
        assert_eq!(advance(0, 3), (1, false));
        assert_eq!(advance(2, 3), (0, true));
        assert_eq!(advance(0, 1), (0, true));
        assert_eq!(advance(5, 0), (0, false));
    }

    fn page_fake(page_values: &[(u32, f32)]) -> impl FnMut(u32, &mut [u8]) -> bool + '_ {
        move |rva, buf| {
            buf.fill(0);
            for &(at, v) in page_values {
                if at >= rva && ((at - rva) as usize) + 4 <= buf.len() {
                    let o = (at - rva) as usize;
                    buf[o..o + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            true
        }
    }

    #[test]
    fn poll_reads_round_robin_within_budget_and_reports_sweeps() {
        let mut s = scan_with(&[0x1000, 0x2000, 0x3000]);
        let values = [(0x1000, 0.2f32), (0x2000, 1.0), (0x3000, 1.0)];
        let mut reads = Vec::new();
        // One range per poll (out of time right after the first read).
        let mut r = |rva: u32, buf: &mut [u8]| {
            reads.push(rva);
            page_fake(&values)(rva, buf)
        };
        let a = s.poll(10, &mut r, || true);
        assert_eq!(a.changes, vec![(0x1000, Change::Entered { value: 0.2, prior: 0 })]);
        assert_eq!(a.sweep, None);
        s.poll(20, &mut r, || true);
        let c = s.poll(30, &mut r, || true);
        assert_eq!(c.sweep, Some((20, 3)));
        s.poll(40, &mut r, || true);
        assert_eq!(reads, vec![0x1000, 0x2000, 0x3000, 0x1000]);
    }

    #[test]
    fn poll_without_time_pressure_does_one_sweep_and_drops_unreadable_ranges() {
        let mut s = scan_with(&[0x1000, 0x1004, 0x2008]);
        let mut reads = Vec::new();
        let out = s.poll(
            50,
            |rva, buf| {
                reads.push((rva, buf.len()));
                if rva == 0x2008 {
                    return false;
                }
                buf.fill(0);
                buf[0..4].copy_from_slice(&0.2f32.to_le_bytes());
                buf[4..8].copy_from_slice(&1.0f32.to_le_bytes());
                true
            },
            || false,
        );
        assert_eq!(reads, vec![(0x1000, 8), (0x2008, 4)]);
        assert_eq!(out.changes, vec![(0x1000, Change::Entered { value: 0.2, prior: 0 })]);
        assert_eq!(s.alive(), 2);
        assert_eq!(s.pages(), vec![0x1000]);
    }

    #[test]
    fn event_lines_sort_by_plausibility_and_cap() {
        let mut changes: Vec<(u32, Change)> =
            (0..15).map(|i| (0x100 + i * 4, Change::Entered { value: 0.5, prior: 3 })).collect();
        changes.push((0x900, Change::Entered { value: 0.3, prior: 1 }));
        changes.push((0x800, Change::Entered { value: 0.1, prior: 1 }));
        let lines = event_lines(&changes);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("dip: 17 candidate(s) below 1.0: base+0x800=0.100, base+0x900=0.300, base+0x100=0.500"));
        assert_eq!(lines[0].matches("base+").count(), EVENT_LINE_MAX);
        let back = event_lines(&[
            (0x40, Change::Returned { ms: 2000, dip: 3, min: 0.1 }),
            (0x20, Change::Returned { ms: 3400, dip: 2, min: 0.4 }),
        ]);
        assert_eq!(back, vec!["back to 1.0: base+0x20 after 3400 ms (dip #2), base+0x40 after 2000 ms (dip #3)".to_string()]);
    }

    #[test]
    fn line_limit_splits_the_budget_and_counts_drops() {
        let mut l = LineLimit::default();
        assert!((0..4).all(|i| l.allow(i * 10, Kind::Event)));
        assert!(!l.allow(50, Kind::Event));
        // Events never starve the other lines.
        assert!(l.allow(60, Kind::Other));
        assert!(l.allow(70, Kind::Other));
        assert!(!l.allow(80, Kind::Other));
        assert_eq!(l.take_dropped(), 2);
        assert_eq!(l.take_dropped(), 0);
        assert!(l.allow(1100, Kind::Event));
        // And the other way round.
        let mut m = LineLimit::default();
        assert!(m.allow(0, Kind::Other) && m.allow(1, Kind::Other) && !m.allow(2, Kind::Other));
        assert!((3..7).all(|t| m.allow(t, Kind::Event)));
    }

    #[test]
    fn summary_reports_dropped_lines() {
        let mut s = scan_with(&[0x10]);
        s.observe(0, 0x10, 0.2);
        s.observe(2000, 0x10, 1.0);
        let text = s.summary(0, 7).unwrap();
        assert!(text.contains("1 slow-mo-like of 1 dips"));
        assert!(text.ends_with("[7 line(s) dropped by the rate limit since the last summary]"));
    }

    #[test]
    fn candidates_killed_by_observe_leave_the_ranges_after_a_poll() {
        let mut s = scan_with(&[0x1000, 0x2000]);
        assert_eq!((s.alive(), s.ranges.len()), (2, 2));
        let out = s.poll(5, |rva, buf| {
            buf.fill(0);
            let v = if rva == 0x1000 { f32::NAN } else { 1.0 };
            buf[0..4].copy_from_slice(&v.to_le_bytes());
            true
        }, || false);
        assert!(out.changes.is_empty());
        assert_eq!((s.alive(), s.cands.len()), (1, 1));
        assert_eq!(s.ranges, vec![(0x2000, 4)]);
        // The count tracks drops of unreadable ranges too.
        s.poll(6, |_, _| false, || false);
        assert_eq!((s.alive(), s.ranges.len()), (0, 0));
    }

    #[test]
    fn a_sweep_that_wraps_mid_poll_starts_the_next_one() {
        let mut s = scan_with(&[0x1000, 0x2000, 0x3000]);
        let ok = |_: u32, buf: &mut [u8]| {
            buf.fill(0);
            buf[0..4].copy_from_slice(&1.0f32.to_le_bytes());
            true
        };
        // Two ranges at t=10: cursor 2, sweep began at 10.
        let mut n = 0;
        s.poll(10, ok, || { n += 1; n == 2 });
        // t=50: reads 0x3000 (wraps: sweep 40 ms), then 0x1000 and 0x2000 in the same poll.
        let mut n = 0;
        let a = s.poll(50, ok, || { n += 1; n == 3 });
        assert_eq!(a.sweep, Some((40, 3)));
        // The sweep that began at the wrap (t=50) ends at the next one (t=90): it has a duration too.
        let b = s.poll(90, ok, || true);
        assert_eq!(b.sweep, Some((40, 3)));
        assert_eq!(s.poll(100, ok, || true).sweep, None);
        assert_eq!(s.poll(130, ok, || true).sweep, None);
        assert_eq!(s.poll(140, ok, || true).sweep, Some((50, 3)));
    }

    fn header(sections: &[(&str, u32, u32, u32)]) -> Vec<u8> {
        let mut h = vec![0u8; 0x400];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x86..0x88].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        h[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
        let mut at = 0x80 + 24 + 0xf0;
        for (name, rva, size, flags) in sections {
            h[at..at + name.len()].copy_from_slice(name.as_bytes());
            h[at + 8..at + 12].copy_from_slice(&size.to_le_bytes());
            h[at + 12..at + 16].copy_from_slice(&rva.to_le_bytes());
            h[at + 36..at + 40].copy_from_slice(&flags.to_le_bytes());
            at += 40;
        }
        h
    }

    #[test]
    fn sections_keep_writable_non_executable_only() {
        let h = header(&[
            (".text", 0x1000, 0x5000, 0x6000_0020),
            (".data", 0x6000, 0x2345, 0xc000_0040),
            (".rwx", 0x9000, 0x1000, 0xe000_0000),
            (".bss", 0xb000, 0x800, 0x8000_0080),
        ]);
        let s = writable_sections(&h);
        assert_eq!(
            s,
            vec![
                Section { name: ".data".into(), rva: 0x6000, size: 0x2345 },
                Section { name: ".bss".into(), rva: 0xb000, size: 0x800 },
            ]
        );
        assert!(writable_sections(&[0u8; 16]).is_empty());
        assert!(writable_sections(&h[..0x100]).is_empty());
    }

    #[test]
    fn section_cap_shortens_and_reports() {
        let secs = vec![
            Section { name: "a".into(), rva: 0, size: 60 },
            Section { name: "b".into(), rva: 100, size: 60 },
            Section { name: "c".into(), rva: 200, size: 60 },
        ];
        let (out, capped) = cap_sections(secs.clone(), 100);
        assert!(capped);
        assert_eq!(out.iter().map(|s| s.size).collect::<Vec<_>>(), vec![60, 40]);
        let (all, capped) = cap_sections(secs, 1000);
        assert!(!capped);
        assert_eq!(all.len(), 3);
    }
}
