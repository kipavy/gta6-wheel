//! Discovery scan for the game's auto-drive state (`research = 1` only). In this build the player starts
//! auto-drive from the driver seat by holding Square (PS) / X (Xbox) after the cinematic camera, and stops it the
//! same way; the mod turns the physical wheel with the AI's steering, so it must know when auto-drive is on. Desired
//! steering alone cannot tell (about 0 on a straight, like a centred wheel), so this scan looks for a state word that flips exactly when
//! auto-drive starts and stops.
//!
//! Method: while the player is the seated driver of a car, every 100 ms, read in one guarded read each (page by
//! page when that fails): the vehicle V [0, 0x4000), the player ped P [0, 0x4000), the controls store C0C (vehicle
//! component 0x0c) [0, 0x400) and the first 8 entries L<i> of its processor list `*(C0C+0xe0)` [0, 0x200). Every
//! 4-aligned u32 is a candidate; one is dropped for good when it takes a 17th distinct value or changes more than
//! 64 times, which leaves the flag- and enum-like words.
//!
//! Every change of a kept word goes to `gta6_wheel-autodrive.csv` next to the log (on the log's clock, with the
//! mod's commanded inputs every 250 ms from the research line), for offline correlation; the log gets a
//! rate-limited human view: the changes as they happen, and a summary every 30 s and when the driver leaves.
//!
//! Reads only, every one guarded, on its own thread; nothing is written to the game. The core ([`Word`],
//! [`AutoScan`], [`LineLimit`], [`Csv`], [`read_paged`], [`read_regions`]) has no Windows calls so it is tested on
//! the host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;

use crate::player::{ptr_ok, veh_comp, Mem, Read};
use crate::research::{CONTROLS_PROCESSORS, LIST_COUNT, LIST_ENTRIES, LIST_MAX, VEH_COMP_CONTROLS};

/// Bytes read from each region.
pub(crate) const V_LEN: usize = 0x4000;
pub(crate) const P_LEN: usize = 0x4000;
pub(crate) const C0C_LEN: usize = 0x400;
pub(crate) const ENTRY_LEN: usize = 0x200;
/// A region whose whole read fails is read again in pieces that never cross a page of this size.
pub(crate) const PAGE: u64 = 0x1000;
/// Processor-list entries read at most.
pub(crate) const MAX_ENTRIES: u32 = 8;
/// The poll period, and the loop's period while research is off.
pub(crate) const POLL_MS: u64 = 100;
pub(crate) const IDLE_MS: u64 = 1000;
/// A word is dropped past this many distinct values, or past this many changes; its history keeps this many.
pub(crate) const MAX_DISTINCT: usize = 16;
pub(crate) const MAX_CHANGES: u32 = 64;
pub(crate) const HISTORY: usize = 64;
/// Entries on one change line.
pub(crate) const CHANGE_LINE_MAX: usize = 12;
/// The summary: its period, the words shown (2..=64 changes, fewest first), the lines it may take, the changes
/// shown per word.
pub(crate) const SUMMARY_EVERY_MS: u64 = 30_000;
pub(crate) const SUMMARY_MAX: usize = 24;
pub(crate) const SUMMARY_LINES: usize = 6;
pub(crate) const SUMMARY_HISTORY: usize = 16;
/// Lines per second at most from this module.
pub(crate) const LINES_PER_SECOND: usize = 6;
/// A new set of region bases is told once it held this many polls in a row (a pointer missing for a poll or two
/// is not news).
pub(crate) const STABLE_POLLS: u32 = 3;
/// The data file: its name (next to the log), its cap, how often it is flushed.
pub(crate) const CSV_NAME: &str = "gta6_wheel-autodrive.csv";
pub(crate) const CSV_CAP: u64 = 20 * 1024 * 1024;
pub(crate) const FLUSH_MS: u64 = 1000;
pub(crate) const CSV_HEADER: &str = "#columns,t_ms_process,region,offset_hex,old_hex,new_hex,vehicle_hex";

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

/// One region as read this poll: its base, its bytes (`None`: nothing could be read, the region is skipped) and
/// the byte ranges `[start, end)` that could not be read (zeros in `bytes`; their words are skipped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snap {
    pub region: Region,
    pub base: u64,
    pub bytes: Option<Vec<u8>>,
    pub holes: Vec<(usize, usize)>,
}

impl Snap {
    fn in_hole(&self, off: usize) -> bool {
        self.holes.iter().any(|&(a, b)| (a..b).contains(&off))
    }
}

/// One candidate u32.
#[derive(Clone, Debug)]
pub(crate) struct Word {
    /// Read at least once (a word on an unreadable page at the first read is not yet).
    seen: bool,
    last: u32,
    distinct: [u32; MAX_DISTINCT],
    n: u8,
    changes: u32,
    dropped: bool,
    /// `(ms, old, new)` per change.
    history: Vec<(u64, u32, u32)>,
}

impl Word {
    #[cfg(test)]
    pub fn new(v: u32) -> Self {
        let mut w = Word::unseen();
        w.observe(0, v);
        w
    }

    /// A word not read yet: its first reading is its start value.
    pub fn unseen() -> Self {
        Word {
            seen: false,
            last: 0,
            distinct: [0; MAX_DISTINCT],
            n: 0,
            changes: 0,
            dropped: false,
            history: Vec::new(),
        }
    }

    /// One reading at `now`: whether it is a change of a word still kept. A 17th distinct value or a 65th change
    /// drops the word for good (its history freed).
    pub fn observe(&mut self, now: u64, v: u32) -> bool {
        if !self.seen {
            self.seen = true;
            self.last = v;
            self.distinct[0] = v;
            self.n = 1;
            return false;
        }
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

/// The CSV row of one change: `t_ms,region,offset_hex,old_hex,new_hex,vehicle_hex`.
pub(crate) fn change_row(t_ms: u64, c: &Changed, veh: u64) -> String {
    format!("{t_ms},{},{:#x},{:#x},{:#x},{veh:#x}", c.region, c.off, c.old, c.new)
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

/// The data file's writer: rows up to `cap` bytes, then nothing more (told once); flushed when due.
#[derive(Debug)]
pub(crate) struct Csv<W: Write> {
    w: W,
    written: u64,
    cap: u64,
    full: bool,
    last_flush: u64,
}

impl<W: Write> Csv<W> {
    pub fn new(w: W, cap: u64) -> Self {
        Csv { w, written: 0, cap, full: false, last_flush: 0 }
    }

    /// Appends `row` and a newline. The row that would pass the cap is not written: the file is closed for rows
    /// and the line to log is returned, once. A write error closes it too.
    pub fn row(&mut self, row: &str) -> Option<String> {
        if self.full {
            return None;
        }
        let n = row.len() as u64 + 1;
        if self.written + n > self.cap {
            self.full = true;
            let _ = self.w.flush();
            return Some(format!(
                "autodrive-scan: {CSV_NAME} reached its {} MiB cap: no more rows this session",
                self.cap >> 20
            ));
        }
        if let Err(e) = writeln!(self.w, "{row}") {
            self.full = true;
            return Some(format!("autodrive-scan: writing {CSV_NAME} failed ({e}): no more rows this session"));
        }
        self.written += n;
        None
    }

    /// Flushes when [`FLUSH_MS`] passed since the last flush.
    pub fn flush_due(&mut self, now: u64) {
        if now.saturating_sub(self.last_flush) >= FLUSH_MS {
            self.flush(now);
        }
    }

    pub fn flush(&mut self, now: u64) {
        self.last_flush = now;
        let _ = self.w.flush();
    }

    #[cfg(test)]
    pub fn full(&self) -> bool {
        self.full
    }

    #[cfg(test)]
    fn get_ref(&self) -> &W {
        &self.w
    }
}

/// The words of one region at one base.
#[derive(Debug)]
struct Track {
    region: Region,
    base: u64,
    /// One per 4 bytes, from the first read (empty before).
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
    /// The regions last told, and whether any was; a new set waiting to hold [`STABLE_POLLS`] polls.
    told: Vec<(Region, u64)>,
    told_any: bool,
    pending: Option<(Vec<(Region, u64)>, u32)>,
    /// Regions whose failed read was told.
    unreadable: Vec<Region>,
    /// CSV rows not taken yet.
    rows: Vec<String>,
}

impl AutoScan {
    /// One poll at `now` (ms, the log's clock): `veh`/`handle` the car the player drives (0: none), `snaps` its
    /// regions as read. Returns the lines to log, already through `limit`; the CSV rows wait in [`Self::take_rows`].
    pub fn poll(&mut self, now: u64, veh: u64, handle: u32, snaps: &[Snap], limit: &mut LineLimit) -> Vec<String> {
        let mut lines = Vec::new();
        if (veh, handle) != (self.veh, self.handle) {
            // The driver left this car (or took another): its summary, then a fresh scan.
            if self.veh != 0 {
                lines.extend(self.summary(now, limit.take_dropped()));
                self.rows.push(format!("#disarm,{now},{:#x}", self.veh));
            }
            let rows = std::mem::take(&mut self.rows);
            *self = AutoScan { veh, handle, armed_at: now, last_summary: now, rows, ..AutoScan::default() };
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

    /// The CSV rows since the last call.
    pub fn take_rows(&mut self) -> Vec<String> {
        std::mem::take(&mut self.rows)
    }

    /// Whether a car is being scanned.
    pub fn armed(&self) -> bool {
        self.veh != 0
    }

    /// The regions line: at once when armed, then only for a new set of bases held [`STABLE_POLLS`] polls.
    fn regions(&mut self, now: u64, snaps: &[Snap], lines: &mut Vec<String>) {
        let bases: Vec<(Region, u64)> = snaps.iter().map(|s| (s.region, s.base)).collect();
        let first = !self.told_any;
        if !first {
            if bases == self.told {
                self.pending = None;
                return;
            }
            let held = match &mut self.pending {
                Some((p, n)) if *p == bases => {
                    *n += 1;
                    *n
                }
                _ => {
                    self.pending = Some((bases.clone(), 1));
                    1
                }
            };
            if held < STABLE_POLLS {
                return;
            }
            self.pending = None;
        }
        let list: Vec<String> = bases.iter().map(|(r, b)| format!("{r}={b:#x}")).collect();
        lines.push(if first {
            format!("autodrive-scan: armed for vehicle {:#x} handle {:#x}: {}", self.veh, self.handle, list.join(" "))
        } else {
            format!("autodrive-scan: regions now (vehicle {:#x}): {}", self.veh, list.join(" "))
        });
        self.rows.push(format!("#{},{now},{:#x},{}", if first { "arm" } else { "regions" }, self.veh, list.join(",")));
        self.told_any = true;
        self.told = bases;
    }

    /// One poll's regions: the regions line, a failed read told once per region, then the change line.
    fn observe(&mut self, now: u64, snaps: &[Snap], lines: &mut Vec<String>) {
        self.regions(now, snaps, lines);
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
            if !s.holes.is_empty() && !self.unreadable.contains(&s.region) {
                self.unreadable.push(s.region);
                let bytes_out: usize = s.holes.iter().map(|(a, b)| b - a).sum();
                lines.push(format!(
                    "autodrive-scan: {} at {:#x}: {bytes_out:#x} of {:#x} bytes unreadable, read page by page (their \
                     words skipped while unreadable; told once per vehicle)",
                    s.region,
                    s.base,
                    bytes.len()
                ));
            }
            let track = &mut self.tracks[i];
            if track.words.is_empty() {
                track.words = vec![Word::unseen(); bytes.len() / 4];
            }
            for (k, c) in bytes.chunks_exact(4).enumerate() {
                let Some(w) = track.words.get_mut(k) else { break };
                if s.in_hole(k * 4) {
                    continue;
                }
                let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                let old = w.last;
                if w.observe(now, v) {
                    let c = Changed { region: s.region, off: k as u32 * 4, old, new: v, total: w.changes() };
                    self.rows.push(change_row(now, &c, self.veh));
                    changed.push(c);
                }
            }
        }
        lines.extend(change_line(now.saturating_sub(self.armed_at), &changed));
    }

    /// The summary of the words with 2..=64 changes, fewest first, at most [`SUMMARY_MAX`] over at most
    /// [`SUMMARY_LINES`] lines, each with its first [`SUMMARY_HISTORY`] changes; `dropped` lines refused by the
    /// rate limit since the last one.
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
                let mut hist: Vec<String> = w
                    .history()
                    .iter()
                    .take(SUMMARY_HISTORY)
                    .map(|&(t, o, v)| format!("{} {}→{}", secs(t.saturating_sub(self.armed_at)), val(o), val(v)))
                    .collect();
                if w.history().len() > SUMMARY_HISTORY {
                    hist.push(format!("(+{} more)", w.history().len() - SUMMARY_HISTORY));
                }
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

/// `len` bytes at `at` in one read; if that fails, again in pieces that never cross a [`PAGE`] boundary, the
/// unreadable ones left as zeros and listed as `[start, end)` holes (adjacent ones merged). `None` when nothing
/// could be read.
pub(crate) fn read_paged(read: Read, at: u64, len: usize) -> (Option<Vec<u8>>, Vec<(usize, usize)>) {
    if let Some(b) = read(at, len).filter(|b| b.len() == len) {
        return (Some(b), Vec::new());
    }
    let mut buf = vec![0u8; len];
    let mut holes: Vec<(usize, usize)> = Vec::new();
    let mut any = false;
    let mut off = 0usize;
    while off < len {
        let Some(addr) = at.checked_add(off as u64) else { break };
        let end = len.min(off + (PAGE - addr % PAGE) as usize);
        match read(addr, end - off).filter(|b| b.len() == end - off) {
            Some(b) => {
                buf[off..end].copy_from_slice(&b);
                any = true;
            }
            None => match holes.last_mut() {
                Some(h) if h.1 == off => h.1 = end,
                _ => holes.push((off, end)),
            },
        }
        off = end;
    }
    if off < len {
        holes.push((off, len));
    }
    if any {
        (Some(buf), holes)
    } else {
        (None, Vec::new())
    }
}

/// The regions of the car `veh` (ECS `handle`) and of the player ped `player`, each read by [`read_paged`]: V, P,
/// C0C, and the first [`MAX_ENTRIES`] entries of C0C's processor list. A region whose pointer cannot be found is
/// left out.
pub(crate) fn read_regions(m: &Mem, base: u64, veh: u64, handle: u32, player: Option<u64>) -> Vec<Snap> {
    let read = |region, at: u64, len: usize| {
        let (bytes, holes) = read_paged(m.0, at, len);
        Snap { region, base: at, bytes, holes }
    };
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

// ---- The data file (shared with the research line's `#cmd` rows) -------------------------------------------------

type CsvFile = Csv<std::io::BufWriter<std::fs::File>>;

static CSV: std::sync::Mutex<Option<CsvFile>> = std::sync::Mutex::new(None);
/// The file was tried (created, or its creation failed and was told): never tried again this session.
static CSV_TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Appends rows to the data file, created (truncated) next to the log on the first row of this session. Nothing
/// before the log exists, after the cap, or if the file cannot be created (told once).
pub(crate) fn csv_rows(rows: &[String]) {
    use std::sync::atomic::Ordering::Relaxed;
    if rows.is_empty() {
        return;
    }
    let mut g = CSV.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.is_none() {
        let Some(dir) = wheel_core::log::dir() else { return };
        if CSV_TRIED.swap(true, Relaxed) {
            return;
        }
        let path = dir.join(CSV_NAME);
        match std::fs::File::create(&path) {
            Ok(f) => {
                let mut c = Csv::new(std::io::BufWriter::with_capacity(64 * 1024, f), CSV_CAP);
                let _ = c.row(CSV_HEADER);
                *g = Some(c);
                wheel_core::log::line(format!(
                    "autodrive-scan: every change of a kept word written to {} (times on the log's clock, ms; \
                     flushed every second; capped at {} MiB)",
                    path.display(),
                    CSV_CAP >> 20
                ));
            }
            Err(e) => {
                wheel_core::log::line(format!("autodrive-scan: {} not created ({e}): no data file", path.display()));
                return;
            }
        }
    }
    let Some(c) = g.as_mut() else { return };
    for r in rows {
        if let Some(line) = c.row(r) {
            wheel_core::log::line(line);
        }
    }
}

/// Flushes the data file: when due, or now (`force`).
pub(crate) fn csv_flush(now: u64, force: bool) {
    let mut g = CSV.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(c) = g.as_mut() {
        if force {
            c.flush(now);
        } else {
            c.flush_due(now);
        }
    }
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
    use crate::player::{game_in_play, local_player, read_guarded, wheel_vehicle_and_handle};
    use std::time::{Duration, Instant};
    let mut scan = AutoScan::default();
    let mut limit = LineLimit::default();
    let mut next = Instant::now();
    loop {
        let on = crate::research::on();
        next += Duration::from_millis(if on { POLL_MS } else { IDLE_MS });
        let wake = Instant::now();
        if next > wake {
            std::thread::sleep(next - wake);
        } else {
            next = wake;
        }
        let now = wheel_core::log::ms();
        if !crate::research::on() {
            if scan.armed() {
                csv_flush(now, true);
            }
            scan = AutoScan::default();
            continue;
        }
        // Paused or in the frontend: the scan waits (its state kept); rows already taken are flushed when due.
        if !game_in_play() {
            csv_flush(now, false);
            continue;
        }
        let (veh, handle) = wheel_vehicle_and_handle();
        let snaps = if veh != 0 {
            let m = Mem(&read_guarded);
            read_regions(&m, base, veh, handle, local_player(&m, base))
        } else {
            Vec::new()
        };
        let was_armed = scan.armed();
        for line in scan.poll(now, veh, handle, &snaps, &mut limit) {
            wheel_core::log::line(line);
        }
        csv_rows(&scan.take_rows());
        // Disarmed (out of the car): everything on disk now; else once a second.
        csv_flush(now, was_armed && !scan.armed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_word_keeps_up_to_16_values_and_drops_at_the_17th() {
        let mut w = Word::new(0);
        assert!(!w.observe(0, 0), "the same value is no change");
        for v in 1..MAX_DISTINCT as u32 {
            assert!(w.observe(u64::from(v) * 100, v), "value {v}");
        }
        assert!(w.observe(2000, 0), "a value seen before is a change, not a new value");
        assert_eq!(w.changes(), MAX_DISTINCT as u32);
        assert!(w.alive());
        assert!(!w.observe(2100, MAX_DISTINCT as u32), "a 17th distinct value drops the word");
        assert!(!w.alive());
        assert!(!w.observe(2200, 0), "dropped for good");
        assert!(w.history().is_empty(), "a dropped word frees its history");
    }

    #[test]
    fn a_word_is_dropped_past_64_changes_and_its_history_holds_64() {
        let mut w = Word::new(0);
        for k in 1..=64u64 {
            assert!(w.observe(k * 100, (k % 2) as u32), "change {k}");
        }
        assert!(w.alive());
        assert_eq!(w.changes(), MAX_CHANGES);
        assert_eq!(w.history().len(), HISTORY);
        assert_eq!(w.history()[0], (100, 0, 1));
        assert_eq!(w.history()[63], (6400, 1, 0));
        assert!(!w.observe(6500, 1), "the 65th change drops it");
        assert!(!w.alive());
    }

    #[test]
    fn an_unseen_word_takes_its_first_reading_without_a_change() {
        let mut w = Word::unseen();
        assert!(!w.observe(100, 7));
        assert!(w.observe(200, 8));
        assert_eq!(w.history(), &[(200, 7, 8)]);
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
        Snap { region, base, bytes: Some(le(words)), holes: Vec::new() }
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
    fn the_csv_gets_the_arm_every_change_and_the_disarm() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 1000, v, &[snap(Region::V, v, &[0, 0]), snap(Region::L(3), 0x6000_0000, &[0x1_0000])]);
        assert_eq!(s.take_rows(), vec!["#arm,1000,0x40000000,V=0x40000000,L3=0x60000000".to_string()]);
        // No change: no row; then 3 changes: one log line, a row each.
        poll(&mut s, 1100, v, &[snap(Region::V, v, &[0, 0]), snap(Region::L(3), 0x6000_0000, &[0x1_0000])]);
        assert!(s.take_rows().is_empty());
        let lines = poll(&mut s, 1200, v, &[
            snap(Region::V, v, &[1, 2]),
            snap(Region::L(3), 0x6000_0000, &[0xdead_beef]),
        ]);
        assert_eq!(lines.len(), 1);
        assert_eq!(s.take_rows(), vec![
            "1200,V,0x0,0x0,0x1,0x40000000".to_string(),
            "1200,V,0x4,0x0,0x2,0x40000000".to_string(),
            "1200,L3,0x0,0x10000,0xdeadbeef,0x40000000".to_string(),
        ]);
        poll(&mut s, 1300, 0, &[]);
        assert_eq!(s.take_rows(), vec!["#disarm,1300,0x40000000".to_string()]);
        assert!(s.take_rows().is_empty());
    }

    #[test]
    fn the_csv_has_changes_the_rate_limit_hides_from_the_log() {
        let mut s = AutoScan::default();
        let mut l = LineLimit::default();
        let v = 0x4000_0000;
        let mut rows = 0;
        for k in 0..10u64 {
            s.poll(k * 100, v, 1, &[snap(Region::V, v, &[(k % 2) as u32])], &mut l);
            rows += s.take_rows().len();
        }
        assert_eq!(rows, 1 + 9, "the arm row and all 9 changes");
        assert_eq!(l.take_dropped(), 4);
    }

    #[test]
    fn a_failed_read_skips_the_region_for_that_poll_only() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        poll(&mut s, 0, v, &[snap(Region::V, v, &[0])]);
        let lines = poll(&mut s, 100, v, &[Snap { region: Region::V, base: v, bytes: None, holes: Vec::new() }]);
        assert!(lines.iter().all(|l| !l.contains('→')), "{lines:?}");
        assert_eq!(poll(&mut s, 200, v, &[snap(Region::V, v, &[2])]), vec!["autodrive-scan: t=0.2s: V+0x0 0→2".to_string()]);
    }

    #[test]
    fn words_on_an_unreadable_page_are_skipped_until_it_reads() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        // Words 0..4; bytes [8, 16) unreadable at the first read: words 2 and 3 not seen yet.
        let holed = |words: &[u32]| Snap { region: Region::V, base: v, bytes: Some(le(words)), holes: vec![(8, 16)] };
        let lines = poll(&mut s, 0, v, &[holed(&[1, 1, 0, 0])]);
        assert!(lines.iter().any(|l| l.contains("0x8 of 0x10 bytes unreadable")), "{lines:?}");
        // Still a hole: the zeros there are not values.
        assert_eq!(poll(&mut s, 100, v, &[holed(&[1, 2, 0, 0])]), vec!["autodrive-scan: t=0.1s: V+0x4 1→2".to_string()]);
        // Readable now: words 2 and 3 take their first values without a change.
        assert!(poll(&mut s, 200, v, &[snap(Region::V, v, &[1, 2, 5, 6])]).is_empty());
        assert_eq!(poll(&mut s, 300, v, &[holed(&[1, 2, 0, 0])]), Vec::<String>::new(), "a hole again: skipped");
        assert_eq!(poll(&mut s, 400, v, &[snap(Region::V, v, &[1, 2, 5, 7])]), vec![
            "autodrive-scan: t=0.4s: V+0xc 6→7".to_string()
        ]);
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
        let rows = s.take_rows();
        assert!(rows.contains(&"#disarm,300,0x40000000".to_string()), "{rows:?}");
        assert_eq!(rows.last().map(String::as_str), Some("#arm,300,0x41000000,V=0x41000000"), "{rows:?}");
        let lines = poll(&mut s, 400, b, &[snap(Region::V, b, &[5, 6])]);
        assert_eq!(lines, vec!["autodrive-scan: t=0.1s: V+0x4 5→6".to_string()], "times count from the new arm");
        // Out of the car: its summary (nothing changed twice), then nothing more.
        let lines = poll(&mut s, 500, 0, &[]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("autodrive-scan: summary (vehicle 0x41000000"), "{lines:?}");
        assert!(lines[0].contains("no word changed 2..64 times"), "{lines:?}");
        assert!(poll(&mut s, 600, 0, &[]).is_empty());
        assert_eq!(s.counts(), (0, 0));
    }

    #[test]
    fn a_region_at_a_new_base_starts_over_and_is_told_once_it_holds_3_polls() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        let at = |base: u64, w: u32| [snap(Region::V, v, &[0]), snap(Region::L(0), base, &[w])];
        poll(&mut s, 0, v, &at(0x6000_0000, 1));
        s.take_rows();
        let lines = poll(&mut s, 100, v, &at(0x6100_0000, 2));
        assert!(lines.is_empty(), "a new object is not a change, and not told yet: {lines:?}");
        assert_eq!(poll(&mut s, 200, v, &at(0x6100_0000, 3)), vec!["autodrive-scan: t=0.2s: L0+0x0 2→3".to_string()]);
        let lines = poll(&mut s, 300, v, &at(0x6100_0000, 3));
        assert_eq!(lines, vec!["autodrive-scan: regions now (vehicle 0x40000000): V=0x40000000 L0=0x61000000".to_string()]);
        assert_eq!(s.take_rows().last().map(String::as_str), Some("#regions,300,0x40000000,V=0x40000000,L0=0x61000000"));
        assert!(poll(&mut s, 400, v, &at(0x6100_0000, 3)).is_empty());
    }

    #[test]
    fn a_ped_missing_for_two_polls_is_not_told() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        let both = [snap(Region::V, v, &[0]), snap(Region::P, 0x5000_0000, &[0])];
        let no_p = [snap(Region::V, v, &[0])];
        poll(&mut s, 0, v, &both);
        assert!(poll(&mut s, 100, v, &no_p).is_empty());
        assert!(poll(&mut s, 200, v, &no_p).is_empty());
        assert!(poll(&mut s, 300, v, &both).is_empty());
        assert!(poll(&mut s, 400, v, &no_p).is_empty(), "the count starts over");
        assert!(poll(&mut s, 500, v, &no_p).is_empty());
        assert_eq!(poll(&mut s, 600, v, &no_p).len(), 1, "3 polls in a row: told");
    }

    #[test]
    fn the_summary_shows_2_to_64_changes_fewest_first_over_at_most_6_lines() {
        let mut s = AutoScan::default();
        let v = 0x4000_0000;
        // Word k changes target[k] times.
        let target = [0u32, 1, 2, 3, 20, MAX_CHANGES, MAX_CHANGES + 1];
        let mut words = vec![0u32; target.len()];
        poll(&mut s, 0, v, &[snap(Region::V, v, &words)]);
        for step in 1..=MAX_CHANGES + 1 {
            for (k, w) in words.iter_mut().enumerate() {
                if target[k] >= step {
                    *w = step % 2;
                }
            }
            poll(&mut s, u64::from(step) * 100, v, &[snap(Region::V, v, &words)]);
        }
        let lines = s.summary(20_000, 3);
        assert!(!lines.is_empty() && lines.len() <= SUMMARY_LINES, "{lines:?}");
        let all = lines.join("\n");
        assert_eq!(all.matches(" changes [").count(), 4, "words with 2..=64 changes only: {all}");
        assert!(lines[0].starts_with("autodrive-scan: summary (vehicle 0x40000000"), "{all}");
        assert!(all.contains("V+0x8: 2 changes [0.1s 0→1, 0.2s 1→0]"), "{all}");
        assert!(!all.contains("V+0x4:"), "one change is not shown: {all}");
        assert!(all.contains("V+0x14: 64 changes"), "{all}");
        assert!(all.contains("(+48 more)]"), "16 changes shown per word: {all}");
        assert!(!all.contains("V+0x18:"), "65 changes: dropped: {all}");
        assert!(all.ends_with("[3 line(s) dropped by the rate limit]"), "{all}");
        let at = |needle: &str| all.find(needle).unwrap();
        assert!(at("V+0x8:") < at("V+0xc:") && at("V+0xc:") < at("V+0x10:") && at("V+0x10:") < at("V+0x14:"));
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

    #[test]
    fn the_csv_stops_at_its_cap_and_says_so_once() {
        let mut c = Csv::new(Vec::new(), 30);
        assert_eq!(c.row("0123456789"), None);
        assert_eq!(c.row("0123456789"), None);
        let told = c.row("0123456789").expect("the cap is told");
        assert!(told.contains("gta6_wheel-autodrive.csv reached its 0 MiB cap"), "{told}");
        assert!(c.full());
        assert_eq!(c.row("x"), None, "told once, nothing more written");
        assert_eq!(c.get_ref().as_slice(), b"0123456789\n0123456789\n");
    }

    /// A writer that counts its flushes.
    #[derive(Default)]
    struct Flushes(Vec<u8>, u32);

    impl Write for Flushes {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.1 += 1;
            Ok(())
        }
    }

    #[test]
    fn the_csv_is_flushed_once_a_second_or_when_forced() {
        let mut c = Csv::new(Flushes::default(), CSV_CAP);
        c.row("a");
        c.flush_due(999);
        assert_eq!(c.get_ref().1, 0);
        c.flush_due(1000);
        c.flush_due(1500);
        assert_eq!(c.get_ref().1, 1);
        c.flush(1600);
        c.flush_due(2500);
        assert_eq!(c.get_ref().1, 2, "a forced flush restarts the second");
        c.flush_due(2600);
        assert_eq!(c.get_ref().1, 3);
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
    fn a_failed_whole_read_is_retried_page_by_page() {
        let mut f = Fake::default();
        // Not page-aligned: pieces [0, 0x800) [0x800, 0x1800) [0x1800, 0x2800) [0x2800, 0x3800) [0x3800, 0x4000).
        let at = 0x4000_0800u64;
        f.put(at, &vec![0xaa; V_LEN]);
        for i in 0..0x1000u64 {
            f.0.remove(&(0x4000_2000 + i)); // the page 0x40002000: piece [0x1800, 0x2800)
        }
        let reader = |a: u64, len: usize| f.read(a, len);
        let (bytes, holes) = read_paged(&reader, at, V_LEN);
        let bytes = bytes.expect("most pages read");
        assert_eq!(holes, vec![(0x1800, 0x2800)]);
        assert!(bytes[..0x1800].iter().all(|&b| b == 0xaa) && bytes[0x2800..].iter().all(|&b| b == 0xaa));
        assert!(bytes[0x1800..0x2800].iter().all(|&b| b == 0));
        // Two bad pages in a row merge; nothing readable: no bytes.
        for i in 0..0x1000u64 {
            f.0.remove(&(0x4000_3000 + i));
        }
        let reader = |a: u64, len: usize| f.read(a, len);
        assert_eq!(read_paged(&reader, at, V_LEN).1, vec![(0x1800, 0x3800)]);
        let empty = Fake::default();
        let reader = |a: u64, len: usize| empty.read(a, len);
        assert_eq!(read_paged(&reader, at, V_LEN), (None, Vec::new()));
        // A whole read that works is one read, no holes.
        let ok = Fake(BTreeMap::from_iter((0..0x10u64).map(|i| (0x5000_0000 + i, 1u8))));
        let reader = |a: u64, len: usize| ok.read(a, len);
        assert_eq!(read_paged(&reader, 0x5000_0000, 0x10), (Some(vec![1; 0x10]), Vec::new()));
    }

    #[test]
    fn regions_are_read_and_a_short_one_keeps_its_readable_pages() {
        // No component tables: V and P only.
        let mut f = Fake::default();
        let (v, p) = (0x4000_0000u64, 0x5000_0000u64);
        f.put(v, &vec![0xaa; V_LEN]);
        f.put(p, &vec![0xbb; P_LEN - 1]); // its last page one byte short
        let read = |at, len| f.read(at, len);
        let snaps = read_regions(&Mem(&read), 0x1_4000_0000, v, 0x0004_0001, Some(p));
        assert_eq!(snaps.len(), 2, "{:?}", snaps.iter().map(|s| s.region).collect::<Vec<_>>());
        assert_eq!((snaps[0].region, snaps[0].base, snaps[0].bytes.as_ref().map(Vec::len)), (Region::V, v, Some(V_LEN)));
        assert!(snaps[0].holes.is_empty());
        assert_eq!((snaps[1].region, snaps[1].base, snaps[1].bytes.as_ref().map(Vec::len)), (Region::P, p, Some(P_LEN)));
        assert_eq!(snaps[1].holes, vec![(0x3000, 0x4000)]);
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
