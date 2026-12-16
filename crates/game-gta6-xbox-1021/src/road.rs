//! Road research (`research = 1`), issue #1 steps 1-2: does W+0x84 (and/or W+0xbbc) carry the suspension bounce, and
//! at what rate does the game update it?
//!
//! The tyre research's poll (every 50 ms, the seat poller) publishes the vehicle the wheel drives and its first four
//! wheel pointers W_i = `*(S+0x2f8+8i)`. A sampler thread of its own (started the first time something is published)
//! reads them about every millisecond and writes a sample each time the wheels' R2 blocks (W+0x80..0x140) change, so
//! one sample per game sim update: a row in `gta6_wheel-road.csv` (the chosen fields) and the raw blocks in
//! `gta6_wheel-road-raw.log`, next to the log, each capped at 200 MiB. The main log gets `road: sampling veh` once per
//! vehicle and, every 10 s while sampling, the rows per second and the loop period.
//!
//! Reads only, every one guarded, on its own thread (never a game hook); nothing is written to the game. With
//! `research = 0` nothing is published, the thread is never started (once started, it only sleeps while research is
//! off) and no file is created. Each millisecond reuses fixed buffers: no allocation.

#![cfg_attr(not(windows), allow(dead_code))]

use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

/// Wheels sampled: the drivetrain's first four.
pub(crate) const WHEELS: usize = 4;
/// The R2 block of a wheel: W+0x80..0x140.
pub(crate) const R2_START: u64 = 0x80;
pub(crate) const R2_LEN: usize = 0xc0;
/// In W, inside R2: the depth (f32), the hit flag (u32), the material (u16), the off-road flag (u8).
const W_DEPTH: u64 = 0x84;
const W_HIT: u64 = 0xa0;
const W_MATERIAL: u64 = 0x128;
const W_OFFROAD: u64 = 0x13c;
/// In W, outside R2: the load, the longitudinal and lateral contact velocities (f32).
const W_LOAD: u64 = 0xbbc;
const W_VLONG: u64 = 0xb94;
const W_VLAT: u64 = 0xb90;
/// The change key: per wheel, a readable byte then its R2 bytes.
const KEY_LEN: usize = WHEELS * (1 + R2_LEN);

/// The data files (next to the log) and their cap, each.
pub(crate) const CSV_NAME: &str = "gta6_wheel-road.csv";
pub(crate) const RAW_NAME: &str = "gta6_wheel-road-raw.log";
pub(crate) const FILE_CAP: u64 = 200 * 1024 * 1024;
/// The sampler's sleep with nothing to sample, and between two looks while sampling (ms).
pub(crate) const IDLE_MS: u64 = 50;
pub(crate) const STEP_MS: u64 = 1;
/// A publication older than this (ms; the tyre poll publishes every 50 ms) is not sampled: paused, or research off.
pub(crate) const STALE_MS: u64 = 250;
/// The files are flushed at least this often (µs).
pub(crate) const FLUSH_US: u64 = 1_000_000;
/// The rate line's period (µs).
pub(crate) const RATE_US: u64 = 10_000_000;
/// Loop periods kept per rate window (10 s at 1 ms is about 10 000).
pub(crate) const PERIODS_CAP: usize = 32 * 1024;

/// A guarded reader into a buffer: whether all of `out` was read at the address.
pub(crate) type ReadInto<'a> = &'a dyn Fn(u64, &mut [u8]) -> bool;

/// A little-endian f32 at `at` (`None`: unreadable).
fn f32_at(rd: ReadInto, at: u64) -> Option<f32> {
    let mut b = [0u8; 4];
    rd(at, &mut b).then(|| f32::from_le_bytes(b))
}

/// One wheel's reading: its pointer (0: none), its R2 block and the fields outside it (`None`: unreadable).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WheelRead {
    pub ptr: u64,
    pub r2: Option<[u8; R2_LEN]>,
    pub load: Option<f32>,
    pub vlong: Option<f32>,
    pub vlat: Option<f32>,
}

impl WheelRead {
    /// No wheel.
    pub(crate) const NONE: WheelRead = WheelRead { ptr: 0, r2: None, load: None, vlong: None, vlat: None };

    /// Reads the wheel at `w` (0: no wheel, everything unreadable). Guarded reads into fixed buffers only.
    pub(crate) fn read(&mut self, rd: ReadInto, w: u64) {
        if w == 0 {
            *self = WheelRead::NONE;
            return;
        }
        let mut buf = [0u8; R2_LEN];
        *self = WheelRead {
            ptr: w,
            r2: rd(w + R2_START, &mut buf).then_some(buf),
            load: f32_at(rd, w + W_LOAD),
            vlong: f32_at(rd, w + W_VLONG),
            vlat: f32_at(rd, w + W_VLAT),
        };
    }

    /// `N` bytes at W+`at` (inside R2) from the block read.
    fn in_r2<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        let r2 = self.r2.as_ref()?;
        let o = usize::try_from(at.checked_sub(R2_START)?).ok()?;
        r2.get(o..o + N)?.try_into().ok()
    }

    /// W+0x84 (f32).
    pub(crate) fn depth(&self) -> Option<f32> {
        self.in_r2(W_DEPTH).map(f32::from_le_bytes)
    }

    /// W+0xa0 (u32).
    pub(crate) fn hit(&self) -> Option<u32> {
        self.in_r2(W_HIT).map(u32::from_le_bytes)
    }

    /// W+0x128 (u16).
    pub(crate) fn material(&self) -> Option<u16> {
        self.in_r2(W_MATERIAL).map(u16::from_le_bytes)
    }

    /// W+0x13c (u8).
    pub(crate) fn offroad(&self) -> Option<u8> {
        self.in_r2::<1>(W_OFFROAD).map(|b| b[0])
    }
}

/// The CSV header: `t_us,veh,` then `d{i},ld{i},vl{i},vt{i},m{i},off{i},hit{i}` for each wheel, and a newline.
pub(crate) fn csv_header() -> String {
    let mut s = "t_us,veh".to_owned();
    for i in 0..WHEELS {
        let _ = write!(s, ",d{i},ld{i},vl{i},vt{i},m{i},off{i},hit{i}");
    }
    s.push('\n');
    s
}

/// `,` then the value (nothing when unreadable).
fn field<T: std::fmt::Display>(s: &mut String, v: Option<T>) {
    s.push(',');
    if let Some(v) = v {
        let _ = write!(s, "{v}");
    }
}

/// `,` then the f32 with 5 decimals (nothing when unreadable).
fn field_f(s: &mut String, v: Option<f32>) {
    s.push(',');
    if let Some(v) = v {
        let _ = write!(s, "{v:.5}");
    }
}

/// Appends one CSV row (and its newline) to `s`: `t_us`, the vehicle in hex, then per wheel d (W+0x84), ld
/// (W+0xbbc), vl (W+0xb94), vt (W+0xb90), m (W+0x128, decimal), off (W+0x13c), hit (W+0xa0); empty when unreadable.
pub(crate) fn csv_row(s: &mut String, t_us: u64, veh: u64, wheels: &[WheelRead; WHEELS]) {
    let _ = write!(s, "{t_us},{veh:#x}");
    for w in wheels {
        field_f(s, w.depth());
        field_f(s, w.load);
        field_f(s, w.vlong);
        field_f(s, w.vlat);
        field(s, w.material());
        field(s, w.offroad());
        field(s, w.hit());
    }
    s.push('\n');
}

/// Appends the raw lines of one sample to `s`: `t_us i <R2 bytes in hex, memory order>` (or `unreadable`) for each
/// wheel that has a pointer.
pub(crate) fn raw_lines(s: &mut String, t_us: u64, wheels: &[WheelRead; WHEELS]) {
    for (i, w) in wheels.iter().enumerate() {
        if w.ptr == 0 {
            continue;
        }
        let _ = write!(s, "{t_us} {i} ");
        match &w.r2 {
            Some(b) => {
                for x in b {
                    let _ = write!(s, "{x:02x}");
                }
            }
            None => s.push_str("unreadable"),
        }
        s.push('\n');
    }
}

/// The change key of a reading: per wheel, 1 and its R2 bytes when readable, zeros when not.
pub(crate) fn fill_key(wheels: &[WheelRead; WHEELS], key: &mut [u8; KEY_LEN]) {
    for (w, k) in wheels.iter().zip(key.chunks_exact_mut(1 + R2_LEN)) {
        match &w.r2 {
            Some(b) => {
                k[0] = 1;
                k[1..].copy_from_slice(b);
            }
            None => k.fill(0),
        }
    }
}

/// The nearest-rank percentile `p` (0..1) of `sorted` (`None`: empty).
pub(crate) fn percentile(sorted: &[u32], p: f64) -> Option<u32> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let rank = (p * n as f64).ceil() as usize;
    sorted.get(rank.clamp(1, n) - 1).copied()
}

/// `road: 60.0 samples/s (sim), loop 1012/2034 us`: the rows over `span_us`, the loop period's p50 and p99 (`?`
/// when none).
pub(crate) fn rate_line(rows: u32, span_us: u64, p50: Option<u32>, p99: Option<u32>) -> String {
    let rate = f64::from(rows) * 1e6 / span_us.max(1) as f64;
    let num = |v: Option<u32>| v.map_or("?".to_owned(), |v| v.to_string());
    format!("road: {rate:.1} samples/s (sim), loop {}/{} us", num(p50), num(p99))
}

/// The sim rate and the loop period over a 10 s window while sampling.
#[derive(Debug)]
pub(crate) struct Stats {
    /// The window's start (µs; `None`: not sampling).
    since: Option<u64>,
    rows: u32,
    last_loop: Option<u64>,
    /// The loop periods (µs) of this window, up to [`PERIODS_CAP`] (capacity reserved once).
    periods: Vec<u32>,
}

impl Stats {
    pub(crate) fn new() -> Self {
        Stats { since: None, rows: 0, last_loop: None, periods: Vec::with_capacity(PERIODS_CAP) }
    }

    /// A sampling look at `now_us`: the period since the last one.
    pub(crate) fn loop_at(&mut self, now_us: u64) {
        if let Some(last) = self.last_loop.replace(now_us) {
            if self.periods.len() < PERIODS_CAP {
                self.periods.push(now_us.saturating_sub(last).min(u64::from(u32::MAX)) as u32);
            }
        }
        self.since.get_or_insert(now_us);
    }

    /// A row written.
    pub(crate) fn row(&mut self) {
        self.rows = self.rows.saturating_add(1);
    }

    /// Not sampling: the window starts over at the next look.
    pub(crate) fn idle(&mut self) {
        self.since = None;
        self.rows = 0;
        self.last_loop = None;
        self.periods.clear();
    }

    /// The rate line once the window is [`RATE_US`] long; a new window starts.
    pub(crate) fn due(&mut self, now_us: u64) -> Option<String> {
        let span = now_us.saturating_sub(self.since?);
        if span < RATE_US {
            return None;
        }
        self.periods.sort_unstable();
        let line = rate_line(self.rows, span, percentile(&self.periods, 0.50), percentile(&self.periods, 0.99));
        self.since = Some(now_us);
        self.rows = 0;
        self.periods.clear();
        Some(line)
    }
}

/// The sampler: the last reading, its change key, and the text to append to each file (reused buffers).
pub(crate) struct Sampler {
    wheels: [WheelRead; WHEELS],
    key: [u8; KEY_LEN],
    next_key: [u8; KEY_LEN],
    /// `key` holds a reading of `veh`.
    has_key: bool,
    /// The vehicle last sampled (0: none yet).
    veh: u64,
    /// The first sample's time (µs): the files' clock starts there.
    t0: Option<u64>,
    /// Text for `gta6_wheel-road.csv` and `gta6_wheel-road-raw.log`, taken by the writer.
    pub csv: String,
    pub raw: String,
    pub stats: Stats,
}

impl Sampler {
    pub(crate) fn new() -> Self {
        Sampler {
            wheels: [WheelRead::NONE; WHEELS],
            key: [0; KEY_LEN],
            next_key: [0; KEY_LEN],
            has_key: false,
            veh: 0,
            t0: None,
            csv: String::with_capacity(64 * 1024),
            raw: String::with_capacity(64 * 1024),
            stats: Stats::new(),
        }
    }

    /// One look at `veh` and its wheels `ptrs` (0: none) at `now_us`: a `# veh` line in both files when the vehicle
    /// changed; a sample (a CSV row, the raw lines) when the R2 blocks differ from the last sample (always the first
    /// of a vehicle). Whether the vehicle changed.
    pub(crate) fn step(&mut self, rd: ReadInto, veh: u64, ptrs: &[u64; WHEELS], now_us: u64) -> bool {
        let new_veh = veh != self.veh;
        if new_veh {
            self.veh = veh;
            self.has_key = false;
            let _ = writeln!(self.csv, "# veh {veh:#x}");
            let _ = writeln!(self.raw, "# veh {veh:#x}");
        }
        for (w, &p) in self.wheels.iter_mut().zip(ptrs) {
            w.read(rd, p);
        }
        fill_key(&self.wheels, &mut self.next_key);
        if self.has_key && self.next_key == self.key {
            return new_veh;
        }
        std::mem::swap(&mut self.key, &mut self.next_key);
        self.has_key = true;
        let t = now_us.saturating_sub(*self.t0.get_or_insert(now_us));
        csv_row(&mut self.csv, t, veh, &self.wheels);
        raw_lines(&mut self.raw, t, &self.wheels);
        self.stats.row();
        new_veh
    }

    /// A step marker: `# mark <n>` in both files.
    pub(crate) fn mark(&mut self, n: u32) {
        let _ = writeln!(self.csv, "# mark {n}");
        let _ = writeln!(self.raw, "# mark {n}");
    }
}

/// A data file: text up to `cap` bytes, then nothing more (told once).
#[derive(Debug)]
pub(crate) struct RoadFile<W: Write> {
    w: W,
    name: &'static str,
    written: u64,
    cap: u64,
    full: bool,
}

impl<W: Write> RoadFile<W> {
    pub(crate) fn new(w: W, name: &'static str, cap: u64) -> Self {
        RoadFile { w, name, written: 0, cap, full: false }
    }

    /// Appends `text` whole. Text that would pass the cap is not written: the file is closed and the line to log is
    /// returned, once. A write error closes it too.
    pub(crate) fn put(&mut self, text: &str) -> Option<String> {
        if self.full || text.is_empty() {
            return None;
        }
        let n = text.len() as u64;
        if self.written + n > self.cap {
            self.full = true;
            let _ = self.w.flush();
            return Some(format!("road: {} reached its {} MiB cap: no more lines this session", self.name, self.cap >> 20));
        }
        if let Err(e) = self.w.write_all(text.as_bytes()) {
            self.full = true;
            return Some(format!("road: writing {} failed ({e}): no more lines this session", self.name));
        }
        self.written += n;
        None
    }

    /// Capped or failed: takes no more text.
    pub(crate) fn is_full(&self) -> bool {
        self.full
    }

    pub(crate) fn flush(&mut self) {
        let _ = self.w.flush();
    }

    #[cfg(test)]
    fn get_ref(&self) -> &W {
        &self.w
    }
}

/// What the sampler samples: the vehicle, its wheel pointers (0: none), when it was published (ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Target {
    pub veh: u64,
    pub wheels: [u64; WHEELS],
    pub at_ms: u64,
}

/// The target for `veh` and its `wheels` (the first four), at `at_ms`; `None` with no vehicle or no wheel pointer.
pub(crate) fn target(veh: u64, wheels: &[u64], at_ms: u64) -> Option<Target> {
    if veh == 0 {
        return None;
    }
    let mut w = [0u64; WHEELS];
    for (slot, &p) in w.iter_mut().zip(wheels) {
        *slot = p;
    }
    w.iter().any(|&p| p != 0).then_some(Target { veh, wheels: w, at_ms })
}

/// The target if at most [`STALE_MS`] old at `now_ms`.
pub(crate) fn fresh(t: Option<Target>, now_ms: u64) -> Option<Target> {
    t.filter(|t| now_ms.saturating_sub(t.at_ms) <= STALE_MS)
}

static TARGET: Mutex<Option<Target>> = Mutex::new(None);
/// The step markers issued (the runtime thread, the highest number) and written by the sampler.
static MARKS: AtomicU32 = AtomicU32::new(0);
static MARKS_WRITTEN: AtomicU32 = AtomicU32::new(0);

/// From the tyre research's poll (`research = 1`, the seat poller): the vehicle the wheel drives and its wheel
/// pointers (`veh` 0: none). Starts the sampler the first time. Nothing with research off.
pub(crate) fn publish(veh: u64, wheels: &[u64]) {
    if !crate::research::on() {
        return;
    }
    #[cfg(windows)]
    start();
    *TARGET.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = target(veh, wheels, crate::player::ms());
}

/// Step marker `n` (from `research_mark`, the runtime thread): written by the sampler as `# mark <n>`. One atomic.
pub(crate) fn mark(n: u32) {
    MARKS.fetch_max(n, Relaxed);
}

/// Starts the sampler thread, once for the process.
#[cfg(windows)]
fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("gta6_wheel road".into()).spawn(run) {
            wheel_core::log::line(format!("road: sampler not started: {e}"));
        }
    });
}

/// `QueryPerformanceCounter` in µs.
#[cfg(windows)]
fn qpc_us(freq: i64) -> u64 {
    use windows_sys::Win32::System::Performance::QueryPerformanceCounter;
    let mut c: i64 = 0;
    // SAFETY: writes one i64 into our local.
    unsafe { QueryPerformanceCounter(&mut c) };
    (i128::from(c) * 1_000_000 / i128::from(freq.max(1))).max(0) as u64
}

/// Both data files, created together on the first text.
#[cfg(windows)]
struct Files {
    csv: RoadFile<std::io::BufWriter<std::fs::File>>,
    raw: RoadFile<std::io::BufWriter<std::fs::File>>,
}

/// The data files: not created yet, open, or closed for the session (not created, or both full).
#[cfg(windows)]
enum FileState {
    NotYet,
    Open(Files),
    Closed,
}

#[cfg(windows)]
impl FileState {
    /// Creates (truncates) both files next to the log, the CSV header first. Nothing before the log exists.
    fn open(&mut self) {
        if !matches!(self, FileState::NotYet) {
            return;
        }
        let Some(dir) = wheel_core::log::dir() else { return };
        let create = |name: &'static str| {
            let path = dir.join(name);
            std::fs::File::create(&path)
                .map(|f| RoadFile::new(std::io::BufWriter::with_capacity(256 * 1024, f), name, FILE_CAP))
                .map_err(|e| format!("road: {} not created ({e}): no road data", path.display()))
        };
        match (create(CSV_NAME), create(RAW_NAME)) {
            (Ok(mut csv), Ok(raw)) => {
                let _ = csv.put(&csv_header());
                wheel_core::log::line(format!(
                    "road: samples written to {} and {} (one per R2 change; capped at {} MiB each)",
                    dir.join(CSV_NAME).display(),
                    dir.join(RAW_NAME).display(),
                    FILE_CAP >> 20
                ));
                *self = FileState::Open(Files { csv, raw });
            }
            (a, b) => {
                for e in [a.err(), b.err()].into_iter().flatten() {
                    wheel_core::log::line(e);
                }
                *self = FileState::Closed;
            }
        }
    }

    /// Appends the sampler's text (taken: the buffers are cleared, their capacity kept).
    fn write(&mut self, s: &mut Sampler) {
        if s.csv.is_empty() && s.raw.is_empty() {
            return;
        }
        self.open();
        if let FileState::Open(f) = self {
            for told in [f.csv.put(&s.csv), f.raw.put(&s.raw)].into_iter().flatten() {
                wheel_core::log::line(told);
            }
            if f.csv.is_full() && f.raw.is_full() {
                *self = FileState::Closed;
            }
        }
        s.csv.clear();
        s.raw.clear();
    }

    fn flush(&mut self) {
        if let FileState::Open(f) = self {
            f.csv.flush();
            f.raw.flush();
        }
    }
}

/// The sampler thread: idle (50 ms) with research off or nothing fresh published; else a look every ~1 ms.
#[cfg(windows)]
fn run() {
    use windows_sys::Win32::Media::timeBeginPeriod;
    use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;
    use std::time::Duration;

    // SAFETY: plain calls; the 1 ms timer resolution lasts for the process (research builds only).
    unsafe { timeBeginPeriod(1) };
    let mut freq: i64 = 0;
    // SAFETY: writes one i64 into our local.
    unsafe { QueryPerformanceFrequency(&mut freq) };
    // Markers issued before the sampler existed are not written.
    MARKS_WRITTEN.store(MARKS.load(Relaxed), Relaxed);
    let read = |at: u64, out: &mut [u8]| usize::try_from(at).is_ok_and(|at| crate::image::read_into(at, out));
    let mut s = Sampler::new();
    let mut files = FileState::NotYet;
    let mut last_flush = 0u64;
    loop {
        let now = qpc_us(freq);
        let sampling = if crate::research::on() {
            for n in crate::tyres::marks_due(&MARKS, &MARKS_WRITTEN) {
                s.mark(n);
            }
            let t = fresh(*TARGET.lock().unwrap_or_else(std::sync::PoisonError::into_inner), crate::player::ms());
            match t {
                Some(t) => {
                    s.stats.loop_at(now);
                    if s.step(&read, t.veh, &t.wheels, now) {
                        wheel_core::log::line(format!("road: sampling veh {:#x}", t.veh));
                    }
                    true
                }
                None => false,
            }
        } else {
            MARKS_WRITTEN.store(MARKS.load(Relaxed), Relaxed);
            false
        };
        if !sampling {
            s.stats.idle();
        }
        files.write(&mut s);
        if let Some(line) = s.stats.due(now) {
            wheel_core::log::line(line);
        }
        if now.saturating_sub(last_flush) >= FLUSH_US {
            files.flush();
            last_flush = now;
        }
        std::thread::sleep(Duration::from_millis(if sampling { STEP_MS } else { IDLE_MS }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct Fake(std::collections::BTreeMap<u64, u8>);

    impl Fake {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn read_into(&self, at: u64, out: &mut [u8]) -> bool {
            for (i, b) in out.iter_mut().enumerate() {
                match self.0.get(&(at + i as u64)) {
                    Some(&v) => *b = v,
                    None => return false,
                }
            }
            true
        }
    }

    const W: [u64; 2] = [0x30_0000, 0x40_0000];

    /// Two wheels, all zero, with W0's depth 0.08, load 3870, vlong 11, vlat -0.5, material 0x15, off-road, hit.
    fn car() -> Fake {
        let mut f = Fake::default();
        for w in W {
            f.put(w, &[0; 0xc00]);
        }
        f.put(W[0] + W_DEPTH, &0.08f32.to_le_bytes());
        f.put(W[0] + W_LOAD, &3870.0f32.to_le_bytes());
        f.put(W[0] + W_VLONG, &11.0f32.to_le_bytes());
        f.put(W[0] + W_VLAT, &(-0.5f32).to_le_bytes());
        f.put(W[0] + W_MATERIAL, &0x15u16.to_le_bytes());
        f.put(W[0] + W_OFFROAD, &[1]);
        f.put(W[0] + W_HIT, &1u32.to_le_bytes());
        f
    }

    fn read(f: &Fake, ptrs: [u64; WHEELS]) -> [WheelRead; WHEELS] {
        let rd = |at: u64, out: &mut [u8]| f.read_into(at, out);
        let mut w = [WheelRead::NONE; WHEELS];
        for (w, p) in w.iter_mut().zip(ptrs) {
            w.read(&rd, p);
        }
        w
    }

    #[test]
    fn the_header_has_t_veh_then_7_fields_per_wheel() {
        let h = csv_header();
        assert!(h.starts_with("t_us,veh,d0,ld0,vl0,vt0,m0,off0,hit0,d1,"), "{h}");
        assert!(h.ends_with(",d3,ld3,vl3,vt3,m3,off3,hit3\n"), "{h}");
        assert_eq!(h.trim_end().split(',').count(), 2 + 7 * WHEELS);
    }

    #[test]
    fn a_row_has_every_field_in_order_empty_when_unreadable() {
        let f = car();
        let w = read(&f, [W[0], W[1], 0, 0]);
        let mut s = String::new();
        csv_row(&mut s, 1234, 0x7ff6_1234_5670, &w);
        assert_eq!(
            s,
            "1234,0x7ff612345670,0.08000,3870.00000,11.00000,-0.50000,21,1,1,\
             0.00000,0.00000,0.00000,0.00000,0,0,0,,,,,,,,,,,,,,\n"
        );
        assert_eq!(s.trim_end().split(',').count(), 2 + 7 * WHEELS);
        // W1's R2 unreadable: its d, m, off, hit empty; the fields outside R2 still there.
        let mut g = car();
        g.0.remove(&(W[1] + 0x100));
        let w = read(&g, [W[0], W[1], 0, 0]);
        let mut s = String::new();
        csv_row(&mut s, 0, 0x10, &w);
        assert!(s.starts_with("0,0x10,0.08000,"), "{s}");
        assert!(s.contains(",21,1,1,,0.00000,0.00000,0.00000,,,,"), "{s}");
    }

    #[test]
    fn the_raw_lines_are_the_r2_bytes_in_hex_for_each_wheel_with_a_pointer() {
        let mut f = car();
        f.0.remove(&(W[1] + 0x80));
        let w = read(&f, [W[0], 0, W[1], 0]);
        let mut s = String::new();
        raw_lines(&mut s, 77, &w);
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(lines.len(), 2, "{s}");
        // W0: bytes from W+0x80, the depth at +4 (0.08 = 0x3da3d70a, little-endian).
        assert!(lines[0].starts_with("77 0 000000000ad7a33d00000000"), "{}", lines[0]);
        assert_eq!(lines[0].len(), "77 0 ".len() + 2 * R2_LEN);
        assert_eq!(lines[1], "77 2 unreadable");
    }

    #[test]
    fn the_fields_inside_r2_come_from_the_block() {
        let f = car();
        let w = read(&f, [W[0], 0, 0, 0]);
        assert_eq!(w[0].depth(), Some(0.08));
        assert_eq!(w[0].hit(), Some(1));
        assert_eq!(w[0].material(), Some(0x15));
        assert_eq!(w[0].offroad(), Some(1));
        assert_eq!((w[0].load, w[0].vlong, w[0].vlat), (Some(3870.0), Some(11.0), Some(-0.5)));
        assert_eq!(w[1], WheelRead::NONE);
        assert_eq!((w[1].depth(), w[1].hit(), w[1].material(), w[1].offroad()), (None, None, None, None));
        // The offsets are inside R2.
        for at in [W_DEPTH, W_HIT, W_MATERIAL, W_OFFROAD] {
            assert!(at >= R2_START && at < R2_START + R2_LEN as u64);
        }
    }

    #[test]
    fn a_sample_is_written_only_when_an_r2_block_changes() {
        let mut f = car();
        let mut s = Sampler::new();
        let ptrs = [W[0], W[1], 0, 0];
        let step = |f: &Fake, s: &mut Sampler, now| {
            let rd = |at: u64, out: &mut [u8]| f.read_into(at, out);
            s.step(&rd, 0x5000_0000, &ptrs, now)
        };
        // The first look: the vehicle line, then a sample at t 0.
        assert!(step(&f, &mut s, 1_000_000));
        assert!(s.csv.starts_with("# veh 0x50000000\n0,0x50000000,0.08000,"), "{}", s.csv);
        assert!(s.raw.starts_with("# veh 0x50000000\n0 0 "), "{}", s.raw);
        assert_eq!(s.raw.lines().count(), 3);
        s.csv.clear();
        s.raw.clear();
        // Unchanged: nothing.
        assert!(!step(&f, &mut s, 1_001_000));
        assert!(s.csv.is_empty() && s.raw.is_empty());
        // A change outside R2 only (the load): nothing either.
        f.put(W[0] + W_LOAD, &4000.0f32.to_le_bytes());
        step(&f, &mut s, 1_002_000);
        assert!(s.csv.is_empty());
        // A change in R2 (W1's depth): a sample, timed from the first.
        f.put(W[1] + W_DEPTH, &0.1f32.to_le_bytes());
        step(&f, &mut s, 1_003_500);
        assert!(s.csv.starts_with("3500,0x50000000,0.08000,4000.00000,"), "{}", s.csv);
        assert_eq!(s.csv.lines().count(), 1);
        assert_eq!(s.raw.lines().count(), 2);
        s.csv.clear();
        s.raw.clear();
        // A wheel turning unreadable is a change too.
        f.0.remove(&(W[1] + 0x13f));
        step(&f, &mut s, 1_004_000);
        assert_eq!(s.csv.lines().count(), 1);
        assert!(s.raw.ends_with("4000 1 unreadable\n"), "{}", s.raw);
        s.csv.clear();
        s.raw.clear();
        // A marker in both files; another vehicle: its line and a sample at once, the clock kept.
        s.mark(3);
        let rd = |at: u64, out: &mut [u8]| f.read_into(at, out);
        assert!(s.step(&rd, 0x6000_0000, &ptrs, 1_005_000));
        assert!(s.csv.starts_with("# mark 3\n# veh 0x60000000\n5000,0x60000000,"), "{}", s.csv);
        assert!(s.raw.starts_with("# mark 3\n# veh 0x60000000\n5000 0 "), "{}", s.raw);
        assert_eq!(s.stats.rows, 4);
    }

    #[test]
    fn the_change_key_covers_each_wheel_and_its_readability() {
        let f = car();
        let (mut a, mut b) = ([9u8; KEY_LEN], [7u8; KEY_LEN]);
        fill_key(&read(&f, [W[0], W[1], 0, 0]), &mut a);
        fill_key(&read(&f, [W[0], W[1], 0, 0]), &mut b);
        assert!(a == b);
        assert_eq!((a[0], a[1 + R2_LEN], a[2 * (1 + R2_LEN)]), (1, 1, 0));
        assert!(a[2 * (1 + R2_LEN)..].iter().all(|&x| x == 0), "no wheel: zeros");
        fill_key(&read(&f, [W[1], W[0], 0, 0]), &mut b);
        assert!(a != b, "swapped wheels differ");
    }

    #[test]
    fn the_rate_line_has_the_rows_per_second_and_the_loop_percentiles() {
        assert_eq!(percentile(&[], 0.5), None);
        assert_eq!(percentile(&[5], 0.99), Some(5));
        let v: Vec<u32> = (1..=100).collect();
        assert_eq!((percentile(&v, 0.50), percentile(&v, 0.99), percentile(&v, 1.0)), (Some(50), Some(99), Some(100)));
        assert_eq!(rate_line(600, 10_000_000, Some(1012), Some(2034)), "road: 60.0 samples/s (sim), loop 1012/2034 us");
        assert_eq!(rate_line(0, 0, None, None), "road: 0.0 samples/s (sim), loop ?/? us");
        let mut st = Stats::new();
        assert_eq!(st.due(50_000_000), None, "not sampling");
        // Looks every 1000 µs (one every 10th at 3000 µs), a row every 3rd look.
        let mut now = 0u64;
        for k in 0..10_000u64 {
            now += if k % 10 == 9 { 3000 } else { 1000 };
            st.loop_at(now);
            if k % 3 == 0 {
                st.row();
            }
            if now < 10_000_000 + 1000 {
                assert_eq!(st.due(now), None, "at {now}");
            } else {
                break;
            }
        }
        let line = st.due(now + 2_000_000).expect("due");
        assert!(line.ends_with("samples/s (sim), loop 1000/3000 us"), "{line}");
        assert_eq!((st.rows, st.periods.len()), (0, 0), "a new window");
        assert_eq!(st.due(now + 2_000_001), None);
        // Idle: the window starts over at the next look, and the idle gap is no period.
        st.idle();
        st.loop_at(now + 9_000_000);
        st.loop_at(now + 9_001_000);
        assert_eq!(st.periods, [1000]);
        assert!(st.periods.capacity() >= PERIODS_CAP, "reserved once");
    }

    #[test]
    fn a_data_file_stops_at_its_cap_and_says_so_once() {
        let mut c = RoadFile::new(Vec::new(), CSV_NAME, 10);
        assert_eq!(c.put("12345\n"), None);
        assert_eq!(c.put(""), None);
        assert_eq!(c.put("abc\n"), None, "exactly the cap");
        let told = c.put("x\n");
        assert!(told.is_some_and(|t| t == "road: gta6_wheel-road.csv reached its 0 MiB cap: no more lines this session"));
        assert!(c.is_full());
        assert_eq!(c.put("y\n"), None, "told once");
        assert_eq!(c.get_ref().as_slice(), b"12345\nabc\n");
        assert_eq!(FILE_CAP, 200 << 20);
    }

    #[test]
    fn the_target_is_the_first_four_wheels_while_fresh() {
        assert_eq!(target(0, &[W[0]], 0), None, "no vehicle");
        assert_eq!(target(0x50, &[0, 0], 0), None, "no wheel pointer");
        let t = target(0x50, &[1, 2, 3, 4, 5, 6], 1000);
        assert_eq!(t, Some(Target { veh: 0x50, wheels: [1, 2, 3, 4], at_ms: 1000 }));
        assert_eq!(target(0x50, &[0, 7], 0).map(|t| t.wheels), Some([0, 7, 0, 0]));
        assert_eq!(fresh(t, 1000 + STALE_MS), t);
        assert_eq!(fresh(t, 1001 + STALE_MS), None, "stale: paused or research off");
        assert_eq!(fresh(None, 0), None);
    }

    #[test]
    fn markers_go_through_the_counter_once_in_order() {
        let (issued, written) = (AtomicU32::new(0), AtomicU32::new(0));
        for n in [1, 2, 3] {
            issued.fetch_max(n, Relaxed);
        }
        let mut s = Sampler::new();
        for n in crate::tyres::marks_due(&issued, &written) {
            s.mark(n);
        }
        assert_eq!(s.csv, "# mark 1\n# mark 2\n# mark 3\n");
        assert_eq!(s.raw, s.csv);
        assert!(crate::tyres::marks_due(&issued, &written).next().is_none());
    }
}
