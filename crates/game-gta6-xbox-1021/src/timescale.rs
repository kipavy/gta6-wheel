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
/// Log lines per second at most, over every `timescale:` line.
const LINES_PER_SECOND: usize = 6;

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
    /// Entered a dip (value now in [0.005, 0.95]).
    Entered(f32),
    /// Left a dip after `ms` milliseconds; this was dip number `dip`.
    Returned { ms: u64, dip: u32 },
}

/// A candidate time-scale address and what it has done.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub rva: u32,
    alive: bool,
    dipped: bool,
    paused: bool,
    pub dips: u32,
    pub pauses: u32,
    pub min: f32,
    pub dipped_ms: u64,
    dip_start: u64,
}

impl Candidate {
    fn new(rva: u32) -> Self {
        Candidate { rva, alive: true, dipped: false, paused: false, dips: 0, pauses: 0, min: f32::INFINITY, dipped_ms: 0, dip_start: 0 }
    }
}

/// The set of candidates, sorted by RVA once [`TimeScan::finish_seed`] ran.
#[derive(Debug, Default)]
pub(crate) struct TimeScan {
    cands: Vec<Candidate>,
    capped: bool,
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
            }
            at += 4;
            rva = rva.saturating_add(4);
        }
    }

    /// Sorts and de-duplicates after seeding (sections may have been read out of order).
    pub fn finish_seed(&mut self) {
        self.cands.sort_by_key(|c| c.rva);
        self.cands.dedup_by_key(|c| c.rva);
    }

    pub fn capped(&self) -> bool {
        self.capped
    }

    pub fn alive(&self) -> usize {
        self.cands.iter().filter(|c| c.alive).count()
    }

    pub fn any_dipped_ever(&self) -> bool {
        self.cands.iter().any(|c| c.alive && c.dips > 0)
    }

    /// The unique 4 KiB pages (RVA of the page start, ascending) that still hold a candidate.
    pub fn pages(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for c in self.cands.iter().filter(|c| c.alive) {
            let page = c.rva & !(PAGE - 1);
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
    pub fn observe(&mut self, now_ms: u64, rva: u32, value: f32) -> Option<Change> {
        let i = self.index(rva)?;
        let c = &mut self.cands[i];
        if !c.alive {
            return None;
        }
        if !value.is_finite() || value < 0.0 || value > SCALE_MAX {
            c.alive = false;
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
        if (DIP_LOW..=DIP_HIGH).contains(&value) {
            c.min = c.min.min(value);
            if !c.dipped {
                c.dipped = true;
                c.dips += 1;
                c.dip_start = now_ms;
                return Some(Change::Entered(value));
            }
        } else if c.dipped {
            c.dipped = false;
            let ms = now_ms.saturating_sub(c.dip_start);
            c.dipped_ms += ms;
            return Some(Change::Returned { ms, dip: c.dips });
        }
        None
    }

    /// Drops the candidates in the page starting at `page_rva` (its read failed).
    pub fn drop_page(&mut self, page_rva: u32) {
        let start = self.cands.partition_point(|c| c.rva < page_rva);
        for c in self.cands[start..].iter_mut().take_while(|c| c.rva < page_rva.saturating_add(PAGE)) {
            c.alive = false;
        }
    }

    /// Removes the dropped candidates.
    pub fn compact(&mut self) {
        self.cands.retain(|c| c.alive);
    }

    /// One poll: reads each page that holds a candidate through `read` (RVA of the page, buffer; `false` when
    /// unreadable) and observes every candidate in it. Returns `(rva, change)` in RVA order.
    pub fn poll(&mut self, now_ms: u64, mut read: impl FnMut(u32, &mut [u8]) -> bool) -> Vec<(u32, Change)> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; PAGE as usize];
        for page in self.pages() {
            if !read(page, &mut buf) {
                self.drop_page(page);
                continue;
            }
            let start = self.cands.partition_point(|c| c.rva < page);
            let end = self.cands.partition_point(|c| c.rva < page.saturating_add(PAGE));
            for i in start..end {
                let rva = self.cands[i].rva;
                let off = (rva - page) as usize;
                let Some(b) = buf.get(off..off + 4) else { continue };
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if let Some(ch) = self.observe(now_ms, rva, v) {
                    out.push((rva, ch));
                }
            }
        }
        if self.cands.iter().any(|c| !c.alive) {
            self.compact();
        }
        out
    }

    /// The survivors that ever dipped, by dip count then time dipped (both descending), then RVA; at most `max`.
    pub fn top(&self, max: usize) -> Vec<&Candidate> {
        let mut v: Vec<&Candidate> = self.cands.iter().filter(|c| c.alive && c.dips > 0).collect();
        v.sort_by(|a, b| b.dips.cmp(&a.dips).then(b.dipped_ms.cmp(&a.dipped_ms)).then(a.rva.cmp(&b.rva)));
        v.truncate(max);
        v
    }

    /// `summary: base+0x…: 3 dips, min 0.100, 9800 ms below 1.0; …` (without the `timescale: ` prefix), if any.
    /// `now_ms` adds the running time of a dip still open.
    pub fn summary(&self, now_ms: u64) -> Option<String> {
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
            let _ = write!(s, "base+{:#x}: {} dips, min {:.3}, {} ms below 1.0", c.rva, c.dips, c.min, c.dipped_ms + open);
            if c.pauses > 0 {
                let _ = write!(s, ", {} pauses", c.pauses);
            }
        }
        Some(s)
    }
}

/// `dip: N candidate(s) below 1.0: base+0x…=0.100, …` and `back to 1.0: …` lines (without prefix) from a poll's
/// changes, sorted by RVA (they come so), at most [`EVENT_LINE_MAX`] entries each.
pub(crate) fn event_lines(changes: &[(u32, Change)]) -> Vec<String> {
    let entered: Vec<_> = changes.iter().filter_map(|(r, c)| matches!(c, Change::Entered(_)).then_some((*r, *c))).collect();
    let back: Vec<_> = changes.iter().filter(|(_, c)| matches!(c, Change::Returned { .. })).collect();
    let mut lines = Vec::new();
    if !entered.is_empty() {
        let mut s = format!("dip: {} candidate(s) below 1.0: ", entered.len());
        for (i, (rva, c)) in entered.iter().take(EVENT_LINE_MAX).enumerate() {
            if let Change::Entered(v) = c {
                let _ = write!(s, "{}base+{:#x}={:.3}", if i > 0 { ", " } else { "" }, rva, v);
            }
        }
        lines.push(s);
    }
    if !back.is_empty() {
        let mut s = String::from("back to 1.0: ");
        for (i, (rva, c)) in back.iter().take(EVENT_LINE_MAX).enumerate() {
            if let Change::Returned { ms, dip } = c {
                let _ = write!(s, "{}base+{:#x} after {} ms (dip #{})", if i > 0 { ", " } else { "" }, rva, ms, dip);
            }
        }
        lines.push(s);
    }
    lines
}

/// Allows at most [`LINES_PER_SECOND`] lines in any one-second window.
#[derive(Debug, Default)]
pub(crate) struct LineLimit {
    stamps: Vec<u64>,
}

impl LineLimit {
    pub fn allow(&mut self, now_ms: u64) -> bool {
        self.stamps.retain(|&t| now_ms.saturating_sub(t) < 1000);
        if self.stamps.len() >= LINES_PER_SECOND {
            return false;
        }
        self.stamps.push(now_ms);
        true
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

#[cfg(windows)]
fn run(base: usize) {
    use std::time::{Duration, Instant};
    let mut scan: Option<TimeScan> = None;
    let mut limit = LineLimit::default();
    let mut was_on = false;
    let mut backed_off = false;
    let mut pause = 100u64;
    let mut last_summary = crate::player::ms();
    let log = |limit: &mut LineLimit, msg: String| {
        if limit.allow(crate::player::ms()) {
            wheel_core::log::line(format!("timescale: {msg}"));
        }
    };
    loop {
        std::thread::sleep(Duration::from_millis(pause));
        let now = crate::player::ms();
        if !crate::research::on() {
            if was_on {
                was_on = false;
                if let Some(s) = scan.as_ref().and_then(|s| s.summary(now)) {
                    log(&mut limit, s);
                }
            }
            continue;
        }
        was_on = true;
        if !crate::player::game_in_play() {
            continue;
        }
        let started = Instant::now();
        let s = scan.get_or_insert_with(|| seed_image(base, &mut limit));
        let changes = s.poll(now, |rva, buf| crate::image::read_into(base + rva as usize, buf));
        let motion = crate::player::vehicle_motion();
        for mut line in event_lines(&changes) {
            if line.starts_with("dip:") {
                if let Some((kmh, _)) = motion {
                    let _ = write!(line, " (vehicle {kmh:.0} km/h)");
                }
            }
            log(&mut limit, line);
        }
        if now.saturating_sub(last_summary) >= 30_000 {
            last_summary = now;
            if let Some(m) = s.summary(now) {
                log(&mut limit, m);
            }
        }
        if !backed_off && started.elapsed() > Duration::from_millis(8) {
            backed_off = true;
            pause = 250;
            log(&mut limit, format!("a poll took {} ms (> 8 ms): polling every 250 ms from now on", started.elapsed().as_millis()));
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
    let mut msg = String::from("timescale: sections:");
    for s in &sections {
        let _ = write!(msg, " {} rva={:#x} size={:#x};", s.name, s.rva, s.size);
    }
    if capped {
        msg.push_str(" (capped at 96 MiB)");
    }
    if limit.allow(crate::player::ms()) {
        wheel_core::log::line(msg);
    }
    const CHUNK: usize = 1 << 20;
    let mut buf = vec![0u8; CHUNK];
    for s in &sections {
        let mut off = 0usize;
        while off < s.size as usize {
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
    let pages = scan.pages().len();
    let mut line = format!(
        "timescale: seeded {} candidates over {} pages in {} sections ({} ms)",
        scan.alive(),
        pages,
        sections.len(),
        t0.elapsed().as_millis()
    );
    if scan.capped() {
        line.push_str(" (capped at 400000 candidates)");
    }
    if limit.allow(crate::player::ms()) {
        wheel_core::log::line(line);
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
        assert_eq!(s.observe(200, 0x10, 0.3), Some(Change::Entered(0.3)));
        assert_eq!(s.observe(300, 0x10, 0.1), None);
        assert_eq!(s.observe(3600, 0x10, 1.0), Some(Change::Returned { ms: 3400, dip: 1 }));
        assert_eq!(s.observe(4000, 0x10, 0.5), Some(Change::Entered(0.5)));
        assert_eq!(s.observe(4500, 0x10, 1.0), Some(Change::Returned { ms: 500, dip: 2 }));
        let c = &s.cands[0];
        assert_eq!((c.dips, c.dipped_ms), (2, 3900));
        assert!((c.min - 0.1).abs() < 1e-6);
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
        assert_eq!(s.summary(0), None);
    }

    #[test]
    fn summary_orders_and_caps() {
        let rvas: Vec<u32> = (0..20).map(|i| 0x100 + i * 4).collect();
        let mut s = scan_with(&rvas);
        // Candidate i dips (i % 3 + 1) times, each for 100 * (20 - i) ms.
        for (i, &r) in rvas.iter().enumerate() {
            for k in 0..(i as u64 % 3 + 1) {
                let t = k * 100_000;
                s.observe(t, r, 0.25);
                s.observe(t + 100 * (20 - i as u64), r, 1.0);
            }
        }
        let top = s.top(SUMMARY_MAX);
        assert_eq!(top.len(), SUMMARY_MAX);
        assert!(top.windows(2).all(|w| (w[0].dips, w[0].dipped_ms) >= (w[1].dips, w[1].dipped_ms)
            || w[0].dips > w[1].dips));
        assert_eq!(top[0].dips, 3);
        let text = s.summary(0).unwrap();
        assert!(text.starts_with("summary: base+0x"));
        assert_eq!(text.matches("; ").count(), SUMMARY_MAX - 1);
        assert!(text.contains("3 dips, min 0.250"));
    }

    #[test]
    fn pages_are_unique_and_ascending() {
        let s = scan_with(&[0x1000, 0x1004, 0x1ffc, 0x2000, 0x5010]);
        assert_eq!(s.pages(), vec![0x1000, 0x2000, 0x5000]);
    }

    #[test]
    fn poll_reads_each_page_once_and_drops_unreadable_pages() {
        let mut s = scan_with(&[0x1000, 0x1004, 0x2008]);
        let mut reads = Vec::new();
        let changes = s.poll(50, |page, buf| {
            reads.push(page);
            if page == 0x2000 {
                return false;
            }
            buf.fill(0);
            buf[0..4].copy_from_slice(&0.2f32.to_le_bytes());
            buf[4..8].copy_from_slice(&1.0f32.to_le_bytes());
            true
        });
        assert_eq!(reads, vec![0x1000, 0x2000]);
        assert_eq!(changes, vec![(0x1000, Change::Entered(0.2))]);
        assert_eq!(s.alive(), 2);
        assert_eq!(s.pages(), vec![0x1000]);
    }

    #[test]
    fn event_lines_cap_and_format() {
        let changes: Vec<(u32, Change)> = (0..15).map(|i| (0x100 + i * 4, Change::Entered(0.1))).collect();
        let lines = event_lines(&changes);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("dip: 15 candidate(s) below 1.0: base+0x100=0.100"));
        assert_eq!(lines[0].matches("base+").count(), EVENT_LINE_MAX);
        let back = event_lines(&[(0x20, Change::Returned { ms: 3400, dip: 2 })]);
        assert_eq!(back, vec!["back to 1.0: base+0x20 after 3400 ms (dip #2)".to_string()]);
    }

    #[test]
    fn line_limit_is_six_per_second() {
        let mut l = LineLimit::default();
        assert!((0..6).all(|i| l.allow(i * 10)));
        assert!(!l.allow(500));
        assert!(l.allow(1000));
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
