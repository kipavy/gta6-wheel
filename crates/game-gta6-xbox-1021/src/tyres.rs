//! Phase-2 research (`research = 1`): what the game computes for each road wheel, for tyre feel, surface feel and
//! damage. Logging spec: `.superpowers/sdd/2026-12-14-wheel-mod-phase15/research-phase2.md` §D (offsets in §B and
//! §C).
//!
//! For the vehicle the wheel drives, once its drivetrain is walked: the `wheels:` block once per car; while moving
//! (|v| > 1 m/s) the compact `w{i}:` lines every 200 ms and the raw blocks every second; at once, a dump (change
//! line, compact lines, raw blocks) when W+0x1190 changes on any wheel, at any speed. All of it goes to
//! `gta6_wheel-tyres.log` next to the log (each line prefixed with the process ms and the vehicle, capped at
//! 50 MiB); the main log gets a `tyres:` summary every second, the W+0x1190 changes and the step markers.
//!
//! Reads only, every one guarded, on the seat poller's thread (never a game hook); nothing is written to the game.
//! With `research = 0` nothing runs and the file is never created. Names as in the research: O the vehicle's
//! component 0x32, S the drivetrain sim, Y = S+0x2e30, D = `*(S+0x48)`, W_i = `*(S+0x2f8+8i)` a wheel.

#![cfg_attr(not(windows), allow(dead_code))]

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

use wheel_core::tyre::{TyreFilter, TyreSample, TyreState, WheelRead, NAMES, WHEELS};

use crate::player::{drivetrain_of, ptr_ok, Mem};

/// In O: the wheel count (i32), the wheel list, the wheel-id → index map (22 u8 from +0xc8), a flag byte.
const O_WHEEL_COUNT: u64 = 0x94;
const O_WHEEL_LIST: u64 = 0x98;
const O_IDMAP: u64 = 0xc8;
const IDMAP_LEN: usize = 22;
const O_182: u64 = 0x182;
/// In S: D, the wheel pointers, Y. In Y: the steering mode (u32), the in-contact bytes (one per wheel).
const SIM_D: u64 = 0x48;
const SIM_WHEELS: u64 = 0x2f8;
const SIM_Y: u64 = 0x2e30;
const Y_MODE: u64 = 0x1cc;
const Y_ON: u64 = 0x1428;
/// In D: the Ackermann term (f32) and the flags (u32).
const D_2C: u64 = 0x2c;
const D_208: u64 = 0x208;
/// In W (§B2, §C).
const W_OMEGA: u64 = 0x14;
const W_DEPTH: u64 = 0x84;
const W_MAT: u64 = 0x90;
const MAT_LEN: usize = 0x0e;
const W_HIT: u64 = 0xa0;
const W_GROUND: u64 = 0x118;
const W_C134: u64 = 0x134;
const W_TYRE_PARAMS: u64 = 0xae0;
const W_SLIPK: u64 = 0xb64;
const W_VLAT: u64 = 0xb90;
const W_VLONG: u64 = 0xb94;
const W_LOAD: u64 = 0xbbc;
const W_PEAK: u64 = 0xbc8;
const W_GRIP: u64 = 0xbcc;
const W_CAMBER: u64 = 0xbd0;
const W_T: u64 = 0x1188;
const W_F1190: u64 = 0x1190;
const W_F1198: u64 = 0x1198;
const W_STEER: u64 = 0x12bc;
const W_RADIUS: u64 = 0x1290;
const W_RATIO: u64 = 0x1300;

/// More wheels than this: not a wheel count.
pub(crate) const MAX_WHEELS: u32 = 16;
/// The compact lines' period while moving, the raw blocks' and the summary's.
pub(crate) const LINE_MS: u64 = 200;
pub(crate) const RAW_MS: u64 = 1000;
pub(crate) const SUMMARY_MS: u64 = 1000;
/// A W+0x1190 change dump (compact lines and raw blocks) at most this often; its main-log lines at most this many
/// a second.
pub(crate) const DUMP_MS: u64 = 1000;
pub(crate) const LOG_PER_SECOND: u32 = 2;
/// Moving: faster than this (m/s, either way).
pub(crate) const MOVING: f32 = 1.0;
/// The data file: its name (next to the log) and its cap.
pub(crate) const FILE_NAME: &str = "gta6_wheel-tyres.log";
pub(crate) const FILE_CAP: u64 = 50 * 1024 * 1024;

/// The raw blocks of a wheel W logged every second: name, start, end (W-relative, end excluded).
pub(crate) const BLOCKS: [(&str, u64, u64); 4] =
    [("T", 0x0000, 0x0080), ("R2", 0x0080, 0x0140), ("R1", 0x0ae0, 0x0bf0), ("cfg", 0x1160, 0x1320)];

/// One wheel's compact reading (§D, every 200 ms). `None`: unreadable.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WheelSample {
    pub on: Option<u8>,
    pub omega: Option<f32>,
    pub load: Option<f32>,
    pub peak: Option<f32>,
    pub vlat: Option<f32>,
    pub vlong: Option<f32>,
    pub grip: Option<f32>,
    pub camber: Option<f32>,
    pub slipk: Option<f32>,
    pub depth: Option<f32>,
    pub hit: Option<u32>,
    pub ground: Option<u32>,
    pub mat: Option<Vec<u8>>,
    pub c134: Option<f32>,
    pub steer: Option<f32>,
    pub f1190: Option<u64>,
}

/// A line of the tyre log: process ms (the log's clock) and the vehicle, then the text.
pub(crate) fn file_line(ms: u64, veh: u64, text: &str) -> String {
    format!("{ms} veh={veh:#x} {text}")
}

/// Bytes as contiguous lowercase hex, in memory order.
pub(crate) fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One raw block: `raw w0 R1 W+0x0ae0..0x0bf0: 3f800000 …` (little-endian u32 words), or `: unreadable`.
pub(crate) fn raw_line(i: usize, name: &str, start: u64, end: u64, bytes: Option<&[u8]>) -> String {
    let mut line = format!("raw w{i} {name} W+{start:#06x}..{end:#06x}:");
    let Some(bytes) = bytes else {
        line.push_str(" unreadable");
        return line;
    };
    let words = bytes.chunks_exact(4);
    let tail = words.remainder();
    for w in words {
        line.push_str(&format!(" {:08x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]])));
    }
    if !tail.is_empty() {
        line.push(' ');
        line.push_str(&hex_bytes(tail));
    }
    line
}

fn f(v: Option<f32>, prec: usize) -> String {
    v.map_or("?".to_owned(), |v| format!("{v:.prec$}"))
}

fn hex(v: Option<u64>) -> String {
    v.map_or("?".to_owned(), |v| format!("{v:#x}"))
}

fn num<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or("?".to_owned(), |v| v.to_string())
}

fn mat(v: &Option<Vec<u8>>) -> String {
    v.as_deref().map_or("?".to_owned(), hex_bytes)
}

/// The compact per-wheel line (§D).
pub(crate) fn compact_line(i: usize, s: &WheelSample) -> String {
    format!(
        "w{i}: on={} omega={} load={} peak={} vlat={} vlong={} grip={} camber={} slipk={} depth={} hit={} ground={} \
         mat?={} c134={} steer={} f1190={}",
        num(s.on),
        f(s.omega, 3),
        f(s.load, 1),
        f(s.peak, 1),
        f(s.vlat, 3),
        f(s.vlong, 3),
        f(s.grip, 3),
        f(s.camber, 4),
        f(s.slipk, 4),
        f(s.depth, 4),
        num(s.hit),
        hex(s.ground.map(u64::from)),
        mat(&s.mat),
        f(s.c134, 3),
        f(s.steer, 4),
        hex(s.f1190)
    )
}

/// The slip angle (degrees) from the contact-patch velocities: atan2(vlat, |vlong|).
pub(crate) fn slip_deg(vlat: Option<f32>, vlong: Option<f32>) -> Option<f32> {
    let (lat, long) = (vlat?, vlong?);
    let d = lat.atan2(long.abs()).to_degrees();
    d.is_finite().then_some(d)
}

/// The main log's line every second.
pub(crate) fn summary_line(s: &[WheelSample]) -> String {
    let list = |g: &dyn Fn(&WheelSample) -> String| s.iter().map(g).collect::<Vec<_>>().join(",");
    format!(
        "tyres: on=[{}] load(N)=[{}] slip=[{}] grip=[{}] mat?=[{}] f1190=[{}]",
        list(&|w| num(w.on)),
        list(&|w| f(w.load, 0)),
        list(&|w| slip_deg(w.vlat, w.vlong).map_or("?".to_owned(), |d| format!("{d:+.1}"))),
        list(&|w| f(w.grip, 2)),
        list(&|w| mat(&w.mat)),
        list(&|w| hex(w.f1190))
    )
}

/// W+0x1190 per wheel, edge-triggered: a change against the last reading.
#[derive(Debug, Default)]
pub(crate) struct Edges {
    last: Vec<Option<u64>>,
}

impl Edges {
    /// Wheel `i` reads `v` (`None`: unreadable, the last reading kept): `(old, new)` when it changed.
    pub(crate) fn feed(&mut self, i: usize, v: Option<u64>) -> Option<(u64, u64)> {
        if self.last.len() <= i {
            self.last.resize(i + 1, None);
        }
        let v = v?;
        let old = self.last[i].replace(v)?;
        (old != v).then_some((old, v))
    }
}

/// The change line: old and new values, the bits set and cleared.
pub(crate) fn edge_line(i: usize, old: u64, new: u64) -> String {
    format!("f1190 w{i}: {old:#x} -> {new:#x} (set {:#x}, cleared {:#x})", new & !old, old & !new)
}

/// The next step marker's number: 1, 2, 3…
pub(crate) fn next_mark(counter: &AtomicU32) -> u32 {
    counter.fetch_add(1, Relaxed).wrapping_add(1)
}

/// `mark: <n>`.
pub(crate) fn mark_line(n: u32) -> String {
    format!("mark: {n}")
}

/// One wheel's compact reading: W the wheel, `y` Y, `i` its index. Guarded reads only.
pub(crate) fn read_sample(m: &Mem, w: u64, y: u64, i: u64) -> WheelSample {
    WheelSample {
        on: m.u8(y + Y_ON + i),
        omega: m.f32(w + W_OMEGA),
        load: m.f32(w + W_LOAD),
        peak: m.f32(w + W_PEAK),
        vlat: m.f32(w + W_VLAT),
        vlong: m.f32(w + W_VLONG),
        grip: m.f32(w + W_GRIP),
        camber: m.f32(w + W_CAMBER),
        slipk: m.f32(w + W_SLIPK),
        depth: m.f32(w + W_DEPTH),
        hit: m.u32(w + W_HIT),
        ground: m.u32(w + W_GROUND),
        mat: (m.0)(w + W_MAT, MAT_LEN).filter(|b| b.len() == MAT_LEN),
        c134: m.f32(w + W_C134),
        steer: m.f32(w + W_STEER),
        f1190: m.u64(w + W_F1190),
    }
}

/// The raw blocks of wheel `i` at `w` (0: no wheel pointer, every block unreadable).
fn raw_lines(m: &Mem, i: usize, w: u64, out: &mut Vec<String>) {
    for (name, start, end) in BLOCKS {
        let len = (end - start) as usize;
        let bytes = if w != 0 { (m.0)(w + start, len).filter(|b| b.len() == len) } else { None };
        out.push(raw_line(i, name, start, end, bytes.as_deref()));
    }
}

/// What one poll produced: lines for the tyre log, lines for the main log.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Out {
    pub file: Vec<String>,
    pub log: Vec<String>,
}

/// The tyre research for the vehicle the wheel drives.
#[derive(Debug, Default)]
pub(crate) struct Tyres {
    veh: u64,
    handle: u32,
    /// The `wheels:` block written for this car.
    found: bool,
    /// The wheel pointers last read (0: unreadable or not a pointer).
    wheels: Vec<u64>,
    edges: Edges,
    next_line: u64,
    next_raw: u64,
    next_summary: u64,
    /// A W+0x1190 change not dumped yet, and when the next dump may come.
    dump_pending: bool,
    next_dump: u64,
    /// The main log's W+0x1190 lines.
    log_limit: LogLimit,
    /// Problems already told for this car.
    told: Vec<&'static str>,
}

/// At most [`LOG_PER_SECOND`] lines a second to the main log; the rest counted and told as `+N more` once the
/// second is over.
#[derive(Debug, Default)]
pub(crate) struct LogLimit {
    start: u64,
    n: u32,
    more: u32,
}

impl LogLimit {
    /// The second is over: tells what was held back, starts a new one.
    pub(crate) fn roll(&mut self, now: u64, out: &mut Vec<String>) {
        if now.saturating_sub(self.start) >= 1000 {
            if self.more > 0 {
                out.push(format!(
                    "tyres: f1190 +{} more changes in the last second (main log: {LOG_PER_SECOND} a second; all in \
                     {FILE_NAME})",
                    self.more
                ));
            }
            *self = LogLimit { start: now, n: 0, more: 0 };
        }
    }

    /// `line` if this second still has room, else counted.
    pub(crate) fn admit(&mut self, now: u64, line: String, out: &mut Vec<String>) {
        self.roll(now, out);
        if self.n < LOG_PER_SECOND {
            self.n += 1;
            out.push(line);
        } else {
            self.more += 1;
        }
    }
}

impl Tyres {
    /// One poll: `veh`/`handle` the vehicle the wheel drives (0: none), `linked` whether its gearbox link holds,
    /// `now` in ms, `speed` its speed in m/s (`None`: unknown, not moving).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick(
        &mut self,
        m: &Mem,
        base: u64,
        veh: u64,
        handle: u32,
        linked: bool,
        now: u64,
        speed: Option<f32>,
    ) -> Out {
        if (veh, handle) != (self.veh, self.handle) {
            *self = Tyres { veh, handle, ..Tyres::default() };
        }
        if veh == 0 {
            crate::road::publish(0, &[]);
            return Out::default();
        }
        if !linked {
            // No tyre log without the link, but the road sampler still gets the car's wheels (a spawned car driven
            // by the keyboard or an AI is never linked).
            let wheels: Vec<u64> = match drivetrain_of(m, base, veh, handle) {
                Ok(d) => (0..4u64)
                    .map(|i| m.u64(d.sim + SIM_WHEELS + 8 * i).filter(|&p| ptr_ok(p)).unwrap_or(0))
                    .collect(),
                Err(_) => Vec::new(),
            };
            let target = if wheels.iter().any(|&w| w != 0) { veh } else { 0 };
            crate::road::publish(target, &wheels);
            return Out::default();
        }
        match drivetrain_of(m, base, veh, handle) {
            Ok(d) => {
                let out = self.poll(m, d.comp, d.sim, now, speed, file_open());
                // The road sampler's target: this vehicle and the wheel pointers just read (research only).
                crate::road::publish(veh, &self.wheels);
                out
            }
            Err(miss) => {
                crate::road::publish(0, &[]);
                let mut out = Out::default();
                self.tell(&mut out, "drivetrain", format!("no drivetrain ({})", miss.reason()));
                out
            }
        }
    }

    /// Tells a problem once per car, in both logs.
    fn tell(&mut self, out: &mut Out, what: &'static str, line: String) {
        if !self.told.contains(&what) {
            self.told.push(what);
            let line = format!("tyres: {line}");
            out.file.push(line.clone());
            out.log.push(line);
        }
    }

    /// One poll with the drivetrain walked: `o` O, `s` S. `file`: the tyre log still takes lines (not capped or
    /// failed); without it only the main log's lines are made (no file-only formatting, no block reads).
    pub(crate) fn poll(&mut self, m: &Mem, o: u64, s: u64, now: u64, speed: Option<f32>, file: bool) -> Out {
        let mut out = Out::default();
        let y = s + SIM_Y;
        let n = match m.u32(o + O_WHEEL_COUNT) {
            Some(n) if (1..=MAX_WHEELS).contains(&n) => n,
            v => {
                let v = v.map_or("unreadable".to_owned(), |v| (v as i32).to_string());
                self.tell(&mut out, "count", format!("wheel count O+0x94 = {v}: no wheel data for this car"));
                return out;
            }
        };
        let wheels: Vec<u64> =
            (0..u64::from(n)).map(|i| m.u64(s + SIM_WHEELS + 8 * i).filter(|&p| ptr_ok(p)).unwrap_or(0)).collect();
        if !self.found {
            self.found = true;
            if file {
                out.file.extend(wheels_block(m, o, s, &wheels));
            }
            out.log.push(format!(
                "tyres: {n} wheels (O={o:#x} S={s:#x}); per-wheel data in {FILE_NAME} (every 200 ms while moving, raw \
                 blocks every second, a dump when W+0x1190 changes)"
            ));
        } else if wheels != self.wheels {
            for (i, (&new, old)) in wheels.iter().zip(self.wheels.iter().copied().chain(std::iter::repeat(0))).enumerate() {
                if new != old {
                    let line = format!("tyres: wheel w{i} pointer {old:#x} -> {new:#x}");
                    if file {
                        out.file.push(line.clone());
                    }
                    out.log.push(line);
                }
            }
        }
        self.wheels = wheels;
        // W+0x1190 on every poll, at any speed (a tyre shot at a standstill).
        let mut changes = Vec::new();
        for (i, &w) in self.wheels.iter().enumerate() {
            let v = if w != 0 { m.u64(w + W_F1190) } else { None };
            if let Some((old, new)) = self.edges.feed(i, v) {
                changes.push(edge_line(i, old, new));
            }
        }
        // Each change line goes to the tyre log; to the main log at most 2 a second (then a "+N more" line).
        self.log_limit.roll(now, &mut out.log);
        for c in &changes {
            self.log_limit.admit(now, format!("tyres: {c}"), &mut out.log);
        }
        // The dump (compact lines and raw blocks) at most once a second: a flag toggling every frame must not fill
        // the file before the tyre-shot and detach steps. A change in between is dumped once the second is up.
        if !changes.is_empty() {
            self.dump_pending = true;
        }
        let dump = file && self.dump_pending && now >= self.next_dump;
        let moving = speed.is_some_and(|v| v.abs() > MOVING);
        let lines = file && (dump || (moving && now >= self.next_line));
        let raw = file && (dump || (moving && now >= self.next_raw));
        let summary = now >= self.next_summary;
        if file {
            out.file.extend(changes.iter().cloned());
            if !changes.is_empty() && !dump {
                out.file.push(format!("f1190 dump deferred (at most one a second; next at {} ms)", self.next_dump));
            }
        }
        if dump {
            self.dump_pending = false;
            self.next_dump = now + DUMP_MS;
        }
        if !(lines || raw || summary) {
            return out;
        }
        let samples: Vec<WheelSample> = self
            .wheels
            .iter()
            .enumerate()
            .map(|(i, &w)| if w != 0 { read_sample(m, w, y, i as u64) } else { WheelSample::default() })
            .collect();
        if lines {
            self.next_line = now + LINE_MS;
            out.file.extend(samples.iter().enumerate().map(|(i, s)| compact_line(i, s)));
        }
        if raw {
            self.next_raw = now + RAW_MS;
            for (i, &w) in self.wheels.iter().enumerate() {
                raw_lines(m, i, w, &mut out.file);
            }
        }
        if summary {
            self.next_summary = now + SUMMARY_MS;
            out.log.push(summary_line(&samples));
        }
        out
    }
}

/// The `wheels:` block, once per car (§D): the car's line, then one line per wheel.
fn wheels_block(m: &Mem, o: u64, s: u64, wheels: &[u64]) -> Vec<String> {
    let y = s + SIM_Y;
    let d = m.u64(s + SIM_D).filter(|&p| ptr_ok(p));
    let list = m.u64(o + O_WHEEL_LIST).filter(|&p| ptr_ok(p));
    let idmap = (m.0)(o + O_IDMAP, IDMAP_LEN).filter(|b| b.len() == IDMAP_LEN);
    let mut out = vec![format!(
        "wheels: n={} S+0x74={} idmap={} mode={} O+0x182={} D={} D+0x2c={} D+0x208={} O={o:#x} S={s:#x} list={}",
        num(m.u32(o + O_WHEEL_COUNT).map(|n| n as i32)),
        num(m.u32(s + 0x74).map(|n| n as i32)),
        idmap.as_deref().map_or("?".to_owned(), hex_bytes),
        num(m.u32(y + Y_MODE)),
        hex(m.u8(o + O_182).map(u64::from)),
        hex(d),
        f(d.and_then(|d| m.f32(d + D_2C)), 4),
        hex(d.and_then(|d| m.u32(d + D_208)).map(u64::from)),
        hex(list)
    )];
    for (i, &w) in wheels.iter().enumerate() {
        if w == 0 {
            out.push(format!("wheels: w{i}: no wheel pointer at S+{:#x}", SIM_WHEELS + 8 * i as u64));
            continue;
        }
        let via_o = list.and_then(|l| m.u64(l + 8 * i as u64));
        let t = m.u64(w + W_T);
        out.push(format!(
            "wheels: w{i}: W={w:#x} viaO={} flags1198={} flags1190={} radius={} T={} ratio={} tyreParams={}",
            match via_o {
                Some(p) if p == w => "same".to_owned(),
                p => hex(p),
            },
            hex(m.u32(w + W_F1198).map(u64::from)),
            hex(m.u64(w + W_F1190)),
            f(m.f32(w + W_RADIUS), 4),
            match t {
                Some(t) if t == w => format!("{t:#x} (== W)"),
                t => format!("{} (!= W)", hex(t)),
            },
            f(m.f32(w + W_RATIO), 4),
            hex(m.u64(w + W_TYRE_PARAMS))
        ));
    }
    out
}

// ---- Phase 2 force feedback: the tyre signals, every poll while driving (research or not) -------------------------

/// In W (research-run18.md): tyre integrity (f32, 1.0 intact, 0.0 burst), the off-road flag (u32 0/1), the material
/// id (u16).
const W_INTEGRITY: u64 = 0x12d0;
const W_OFFROAD: u64 = 0x13c;
const W_MATERIAL: u64 = 0x128;
/// In W: f32, 0 on an intact tyre, set once at a burst and then frozen (run 18: 1.13-1.70 on the four wheels).
const W_BURST_MARK: u64 = 0x12cc;
/// The plausible band of [`W_BURST_MARK`] on a burst tyre.
pub(crate) const BURST_MARK_BAND: (f32, f32) = (0.5, 3.0);
/// A wheel is flat after this many consecutive polls with the integrity under 0.5 and the burst mark in its band.
pub(crate) const FLAT_POLLS: u8 = 3;
/// In W (research-weather-water-detach.md): depth of open water at the wheel (f32, m) and the surface type's hash
/// (u32; a rain puddle's below).
const W_WATER: u64 = 0x13d8;
const W_SURFACE: u64 = 0x139c;
const SURFACE_PUDDLE: u32 = 0x600d_74fe;
/// In W: the wheel's breakable part (i16, -1: none). W+0x1190 bit 9 is set once that part is gone, bit 31 once the
/// wheel is missing.
const W_PART: u64 = 0x11ae;
const PART_GONE_BIT: u64 = 1 << 9;
const MISSING_BIT: u64 = 1 << 31;

/// A wheel reads torn off.
pub(crate) fn reads_gone(flags: u64, part: Option<u16>) -> bool {
    flags & MISSING_BIT != 0 || (flags & PART_GONE_BIT != 0 && part.is_some_and(|p| p != 0xffff))
}

/// W+0x1190 bits 2 (rears) and 3 (fronts): the game's burnout state.
pub(crate) const BURNOUT_BITS: u64 = 0xc;
/// In S: the wheel count (i32), when O is not known (an electric car's link).
const SIM_WHEEL_COUNT: u64 = 0x74;
/// A gap longer than this (ms) between two readings restarts the filters.
pub(crate) const FEEL_GAP_MS: u64 = 500;
/// The runtime uses a state at most this old (ms).
pub(crate) const FEEL_STALE_MS: u64 = 200;

/// One wheel for the force feedback (guarded reads): `None` when its contact, load or velocities are unreadable or
/// not numbers; the other fields default (intact, on road) when unreadable.
pub(crate) fn read_wheel(m: &Mem, w: u64, y: u64, i: u64) -> Option<WheelRead> {
    let finite = |v: Option<f32>| v.filter(|v| v.is_finite());
    Some(WheelRead {
        on: m.u8(y + Y_ON + i)? != 0,
        load: finite(m.f32(w + W_LOAD))?,
        vlat: finite(m.f32(w + W_VLAT))?,
        vlong: finite(m.f32(w + W_VLONG))?,
        slipk: finite(m.f32(w + W_SLIPK)).unwrap_or(0.0),
        integrity: finite(m.f32(w + W_INTEGRITY)).unwrap_or(1.0),
        offroad: m.u32(w + W_OFFROAD) == Some(1),
        material: m.u16(w + W_MATERIAL).unwrap_or(0),
        omega: finite(m.f32(w + W_OMEGA)).unwrap_or(0.0),
        radius: finite(m.f32(w + W_RADIUS)).unwrap_or(0.0),
        water_m: finite(m.f32(w + W_WATER)).filter(|d| (0.0..100.0).contains(d)).unwrap_or(0.0),
        puddle: m.u32(w + W_SURFACE) == Some(SURFACE_PUDDLE),
        gone: m.u64(w + W_F1190).is_some_and(|f| reads_gone(f, m.u16(w + W_PART))),
    })
}

/// The tyre signals of the vehicle the wheel drives, filtered across polls; the bursts told once per wheel per
/// vehicle.
#[derive(Debug, Default)]
pub(crate) struct Feel {
    veh: u64,
    handle: u32,
    filter: TyreFilter,
    last_ms: Option<u64>,
    /// Per wheel: consecutive polls that read it flat (integrity and burst mark), up to [`FLAT_POLLS`].
    flat_polls: [u8; WHEELS],
    /// Per wheel: read not flat at least once on this vehicle (a flat after it is a burst; before it, "already").
    seen_intact: [bool; WHEELS],
    burst: [bool; WHEELS],
    /// Per wheel: consecutive polls that read it torn off, read whole at least once, and told.
    gone_polls: [u8; WHEELS],
    seen_whole: [bool; WHEELS],
    torn: [bool; WHEELS],
    /// The wheel pointers this poll read (FL, FR, RL, RR; 0: none), for the road feel's fast reads.
    ptrs: [u64; WHEELS],
    /// The wheel count this poll read (0: none).
    count: u32,
}

/// A wheel reads flat: integrity under 0.5 and the burst mark set, finite and in its plausible band (a 0 integrity
/// alone, mark 0, is not a flat: a false burst).
pub(crate) fn reads_flat(integrity: f32, mark: Option<f32>) -> bool {
    integrity < wheel_core::tyre::FLAT_BELOW
        && mark.is_some_and(|v| v.is_finite() && (BURST_MARK_BAND.0..=BURST_MARK_BAND.1).contains(&v))
}

impl Feel {
    /// One poll: `veh`/`handle` the vehicle the wheel drives (0: none), `o` its component 0x32 (0: unknown), `s` its
    /// drivetrain sim (0: not walked this poll), at `now` ms. The state (None: nothing readable) and lines to log.
    pub(crate) fn poll(&mut self, m: &Mem, veh: u64, handle: u32, o: u64, s: u64, now: u64) -> (Option<TyreState>, Vec<String>) {
        if (veh, handle) != (self.veh, self.handle) {
            *self = Feel { veh, handle, ..Feel::default() };
        }
        let mut lines = Vec::new();
        self.ptrs = [0; WHEELS];
        self.count = 0;
        if veh == 0 || !ptr_ok(s) {
            self.last_ms = None;
            return (None, lines);
        }
        let count = if ptr_ok(o) { m.u32(o + O_WHEEL_COUNT) } else { m.u32(s + SIM_WHEEL_COUNT) };
        let Some(n) = count.filter(|n| (1..=MAX_WHEELS).contains(n)) else {
            self.last_ms = None;
            return (None, lines);
        };
        self.count = n;
        let y = s + SIM_Y;
        let mut raw = TyreSample::default();
        for (i, slot) in raw.wheels.iter_mut().enumerate().take(n as usize) {
            let Some(w) = m.u64(s + SIM_WHEELS + 8 * i as u64).filter(|&p| ptr_ok(p)) else { continue };
            self.ptrs[i] = w;
            *slot = read_wheel(m, w, y, i as u64);
            if slot.is_some() && m.u64(w + W_F1190).is_some_and(|f| f & BURNOUT_BITS != 0) {
                raw.burnout = true;
            }
            // Flat only after FLAT_POLLS consecutive polls reading integrity < 0.5 with the burst mark in its band;
            // until then the wheel counts as intact.
            if let Some(r) = slot.as_mut() {
                if reads_flat(r.integrity, m.f32(w + W_BURST_MARK)) {
                    self.flat_polls[i] = self.flat_polls[i].saturating_add(1).min(FLAT_POLLS);
                } else {
                    self.flat_polls[i] = 0;
                    self.seen_intact[i] = true;
                }
                if self.flat_polls[i] < FLAT_POLLS {
                    r.integrity = r.integrity.max(1.0);
                }
                // Torn off only as a change: whole once on this vehicle, then gone for FLAT_POLLS polls.
                if r.gone && self.seen_whole[i] {
                    self.gone_polls[i] = self.gone_polls[i].saturating_add(1).min(FLAT_POLLS);
                } else {
                    self.gone_polls[i] = 0;
                    self.seen_whole[i] |= !r.gone;
                }
                r.gone = self.gone_polls[i] >= FLAT_POLLS;
                if r.gone && !self.torn[i] {
                    self.torn[i] = true;
                    lines.push(format!("tyre: {} torn off", NAMES[i]));
                }
            }
        }
        if raw.wheels.iter().all(Option::is_none) {
            self.last_ms = None;
            return (None, lines);
        }
        // A first reading, or one after a gap: the filters start over.
        let dt_s = match self.last_ms {
            Some(t) if now.saturating_sub(t) <= FEEL_GAP_MS => now.saturating_sub(t) as f32 / 1000.0,
            _ => {
                self.filter = TyreFilter::default();
                0.0
            }
        };
        self.last_ms = Some(now);
        let st = self.filter.feed(&raw, dt_s);
        for (i, (flat, name)) in st.flats().into_iter().zip(NAMES).enumerate() {
            if flat && !self.burst[i] {
                self.burst[i] = true;
                let what = if self.seen_intact[i] { "burst" } else { "already flat" };
                lines.push(format!("tyre: {name} {what}"));
            }
        }
        (Some(st), lines)
    }

    /// The four wheel pointers of the last poll for the road feel: only for a vehicle with four wheels or more (the
    /// FL/FR/RL/RR map; a bike's two wheels are no left and right) and at least one pointer.
    pub(crate) fn road_wheels(&self) -> Option<[u64; WHEELS]> {
        (self.count >= WHEELS as u32 && self.ptrs.iter().any(|&p| p != 0)).then_some(self.ptrs)
    }
}

// ---- The road feel's fast reads (issue #1): from the runtime thread, every tick while driving -------------------

/// In W: the suspension compression (f32, m) starts the block read at once; the material (u16) and the off-road flag
/// (u32) sit in it.
const ROAD_FROM: u64 = W_DEPTH;
const ROAD_LEN: usize = (W_OFFROAD + 4 - W_DEPTH) as usize;

/// The wheel pointers the poller last published: the vehicle, when (ms), the pointers.
type RoadPtrs = (u64, u32, u64, [u64; WHEELS]);
static ROAD_PTRS: Mutex<Option<RoadPtrs>> = Mutex::new(None);

/// From the poller after each feel poll: the wheel pointers for the road feel (None: none for this vehicle now).
pub(crate) fn publish_road(veh: u64, handle: u32, now: u64, ptrs: Option<[u64; WHEELS]>) {
    let mut g = ROAD_PTRS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *g = ptrs.map(|p| (veh, handle, now, p));
}

/// The published pointers if they are for `veh`/`handle` and at most [`FEEL_STALE_MS`] old at `now`.
pub(crate) fn fresh_ptrs(p: Option<RoadPtrs>, veh: u64, handle: u32, now: u64) -> Option<[u64; WHEELS]> {
    let (v, h, at, ptrs) = p?;
    (veh != 0 && (v, h) == (veh, handle) && now.saturating_sub(at) <= FEEL_STALE_MS).then_some(ptrs)
}

/// The four wheels for the road feel, one guarded read each (W+0x84..0x140 into a stack buffer: no allocation): the
/// compression, the material, the off-road flag. A wheel with no pointer or an unreadable block is None.
pub(crate) fn read_road(rd: crate::road::ReadInto, ptrs: &[u64; WHEELS]) -> wheel_core::road::RoadRead {
    let mut out: wheel_core::road::RoadRead = [None; WHEELS];
    for (slot, &w) in out.iter_mut().zip(ptrs) {
        if !ptr_ok(w) {
            continue;
        }
        let mut b = [0u8; ROAD_LEN];
        if !rd(w + ROAD_FROM, &mut b) {
            continue;
        }
        let at = |off: u64| (off - ROAD_FROM) as usize;
        let f = |o: usize| [b[o], b[o + 1], b[o + 2], b[o + 3]];
        *slot = Some(wheel_core::road::RoadWheel {
            compression: f32::from_le_bytes(f(at(W_DEPTH))),
            material: u16::from_le_bytes([b[at(W_MATERIAL)], b[at(W_MATERIAL) + 1]]),
            offroad: u32::from_le_bytes(f(at(W_OFFROAD))) == 1,
        });
    }
    out
}

/// The road feel's wheels of the vehicle the wheel drives, read now (about 4 guarded reads): None on foot, as a
/// passenger, in a car the feel poll has no four wheels for, while paused or in the frontend, or while the time scale
/// reads 0. From the runtime thread, every tick while `road_feel` > 0.
pub fn road_read() -> Option<wheel_core::road::RoadRead> {
    if !crate::player::game_in_play() || crate::slowmo::time_stopped() {
        return None;
    }
    let (veh, handle) = crate::player::wheel_vehicle_and_handle();
    let p = *ROAD_PTRS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let ptrs = fresh_ptrs(p, veh, handle, crate::player::ms())?;
    #[cfg(windows)]
    {
        let rd = |at: u64, out: &mut [u8]| usize::try_from(at).is_ok_and(|at| crate::image::read_into(at, out));
        Some(read_road(&rd, &ptrs))
    }
    #[cfg(not(windows))]
    {
        let _ = ptrs;
        None
    }
}

/// The last state published: the vehicle, when (ms), the state.
type Published = (u64, u32, u64, TyreState);
static FEEL: Mutex<Option<Published>> = Mutex::new(None);
/// The aligning torque the runtime last computed (share of full force, f32 bits; NaN: none), for the research line.
static SAT: AtomicU32 = AtomicU32::new(0x7fc0_0000);

/// From the poller after each poll (None: nothing for this vehicle now).
pub(crate) fn publish_feel(veh: u64, handle: u32, now: u64, st: Option<TyreState>) {
    let mut g = FEEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *g = st.map(|st| (veh, handle, now, st));
}

/// The published state if it is for `veh`/`handle` and at most [`FEEL_STALE_MS`] old at `now`.
pub(crate) fn fresh(p: Option<Published>, veh: u64, handle: u32, now: u64) -> Option<TyreState> {
    let (v, h, at, st) = p?;
    (veh != 0 && (v, h) == (veh, handle) && now.saturating_sub(at) <= FEEL_STALE_MS).then_some(st)
}

/// The tyre state the runtime gets: none while the game is paused or in its frontend (`in_play` false) or while its
/// time stands still (the main time scale reads 0).
pub(crate) fn gated(in_play: bool, stopped: bool, st: Option<TyreState>) -> Option<TyreState> {
    st.filter(|_| in_play && !stopped)
}

/// The tyre state of the vehicle the wheel drives (filtered, at most 200 ms old); None on foot, as a passenger, in a
/// car whose drivetrain is not walked, while paused or in the frontend, or while the time scale reads 0. Cheap: from
/// any thread.
pub fn tyre_state() -> Option<TyreState> {
    let (veh, handle) = crate::player::wheel_vehicle_and_handle();
    let p = *FEEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    gated(crate::player::game_in_play(), crate::slowmo::time_stopped(), fresh(p, veh, handle, crate::player::ms()))
}

/// The runtime, every tick: the aligning torque it computed (share of full force; None: none), for the research
/// line. One relaxed store.
pub fn set_tyre_sat(sat: Option<f32>) {
    SAT.store(sat.filter(|v| v.is_finite()).unwrap_or(f32::NAN).to_bits(), Relaxed);
}

/// `sat=+0.123 alpha_f=+1.2 alpha_r=-0.4 offroad=0 flats=-` for the research line (`?` while unknown; `offroad=1(0x15)`
/// with the first off-road wheel's material, `flats=FL,RR`).
pub(crate) fn feel_text(st: Option<&TyreState>, sat: Option<f32>) -> String {
    let deg = |v: Option<f32>| v.map_or("?".to_owned(), |v| format!("{v:+.1}"));
    let offroad = match st.map(TyreState::offroad) {
        None => "?".to_owned(),
        Some(None) => "0".to_owned(),
        Some(Some(m)) => format!("1({m:#x})"),
    };
    let flats = match st.map(TyreState::flats) {
        None => "?".to_owned(),
        Some(f) if !f.contains(&true) => "-".to_owned(),
        Some(f) => f.iter().zip(NAMES).filter(|(on, _)| **on).map(|(_, n)| n).collect::<Vec<_>>().join(","),
    };
    format!(
        "sat={} alpha_f={} alpha_r={} offroad={offroad} flats={flats}",
        sat.map_or("?".to_owned(), |v| format!("{v:+.3}")),
        deg(st.and_then(|s| s.alpha_f_deg)),
        deg(st.and_then(|s| s.alpha_r_deg))
    )
}

/// [`feel_text`] for the vehicle the wheel drives now.
pub(crate) fn research_feel_text() -> String {
    let sat = Some(f32::from_bits(SAT.load(Relaxed))).filter(|v| v.is_finite());
    feel_text(tyre_state().as_ref(), sat)
}

// ---- The tyre log and the step markers ---------------------------------------------------------------------------

/// The tyre log's writer: lines up to `cap` bytes, then nothing more (told once).
#[derive(Debug)]
pub(crate) struct CapFile<W: Write> {
    w: W,
    written: u64,
    cap: u64,
    full: bool,
}

impl<W: Write> CapFile<W> {
    pub(crate) fn new(w: W, cap: u64) -> Self {
        CapFile { w, written: 0, cap, full: false }
    }

    /// Appends `line` and a newline. The line that would pass the cap is not written: the file is closed and the
    /// line to log is returned, once. A write error closes it too.
    pub(crate) fn line(&mut self, line: &str) -> Option<String> {
        if self.full {
            return None;
        }
        let n = line.len() as u64 + 1;
        if self.written + n > self.cap {
            self.full = true;
            let _ = self.w.flush();
            return Some(format!("tyres: {FILE_NAME} reached its {} MiB cap: no more lines this session", self.cap >> 20));
        }
        if let Err(e) = writeln!(self.w, "{line}") {
            self.full = true;
            return Some(format!("tyres: writing {FILE_NAME} failed ({e}): no more lines this session"));
        }
        self.written += n;
        None
    }

    /// Capped or failed: takes no more lines.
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

static FILE: Mutex<Option<CapFile<std::io::BufWriter<std::fs::File>>>> = Mutex::new(None);
/// The file was tried (created, or its creation failed and was told): never tried again this session.
static FILE_TRIED: AtomicBool = AtomicBool::new(false);
/// The file takes no more lines (capped, a write error, or not created): the poller skips the file-only work.
static FILE_CLOSED: AtomicBool = AtomicBool::new(false);
/// The step markers issued (the runtime thread) and written to the tyre log (the poller).
static MARKS: AtomicU32 = AtomicU32::new(0);
static MARKS_WRITTEN: AtomicU32 = AtomicU32::new(0);

/// Whether the tyre log still takes lines (true before it is created).
pub(crate) fn file_open() -> bool {
    !FILE_CLOSED.load(Relaxed)
}

/// Appends `lines` to the tyre log (prefixed with `ms` and `veh`), created (truncated) next to the log on the first
/// line of this session, then flushes. Nothing before the log exists, after the cap, or if the file cannot be
/// created (told once). Called only with `research = 1`, from the seat poller.
pub(crate) fn write_file(ms: u64, veh: u64, lines: &[String]) {
    if lines.is_empty() || !file_open() {
        return;
    }
    let mut g = FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.is_none() {
        let Some(dir) = wheel_core::log::dir() else { return };
        if FILE_TRIED.swap(true, Relaxed) {
            return;
        }
        let path = dir.join(FILE_NAME);
        match std::fs::File::create(&path) {
            Ok(f) => {
                *g = Some(CapFile::new(std::io::BufWriter::with_capacity(64 * 1024, f), FILE_CAP));
                wheel_core::log::line(format!(
                    "tyres: per-wheel data written to {} (lines: process ms, vehicle, text; capped at {} MiB)",
                    path.display(),
                    FILE_CAP >> 20
                ));
            }
            Err(e) => {
                FILE_CLOSED.store(true, Relaxed);
                wheel_core::log::line(format!("tyres: {} not created ({e}): no tyre log", path.display()));
                return;
            }
        }
    }
    let Some(c) = g.as_mut() else { return };
    for l in lines {
        if let Some(told) = c.line(&file_line(ms, veh, l)) {
            wheel_core::log::line(told);
        }
    }
    c.flush();
    if c.is_full() {
        FILE_CLOSED.store(true, Relaxed);
    }
}

/// What a poll produced, written: the step markers queued since the last poll and the tyre log's lines, then the
/// main log's. On the seat poller (`research = 1`).
pub(crate) fn emit(veh: u64, out: Out) {
    let mut file = marks_due(&MARKS, &MARKS_WRITTEN).map(mark_line).collect::<Vec<_>>();
    file.extend(out.file);
    write_file(wheel_core::log::ms(), veh, &file);
    for l in out.log {
        wheel_core::log::line(l);
    }
}

/// The markers issued and not yet written (their numbers, in order); they count as written from now.
pub(crate) fn marks_due(issued: &AtomicU32, written: &AtomicU32) -> std::ops::RangeInclusive<u32> {
    let last = issued.load(Relaxed);
    let from = written.swap(last, Relaxed);
    from.wrapping_add(1)..=last
}

/// Research turned off: markers issued and not written are dropped (no file work while off).
pub(crate) fn drop_marks() {
    MARKS_WRITTEN.store(MARKS.load(Relaxed), Relaxed);
}

/// A step marker (`mark_key`, or View + Up held on a pad): `mark: <n>` in the main log at once, and in the tyre log
/// at the seat poller's next poll (no file work here), n = 1, 2, 3… Only with `research = 1`; from the runtime
/// thread. The road sampler writes it too (`# mark <n>`, one atomic here).
pub fn research_mark() {
    if !crate::research::on() {
        return;
    }
    let n = next_mark(&MARKS);
    crate::road::mark(n);
    wheel_core::log::line(mark_line(n));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WheelSample {
        WheelSample {
            on: Some(1),
            omega: Some(25.5),
            load: Some(3870.0),
            peak: Some(4100.0),
            vlat: Some(-0.5),
            vlong: Some(11.0),
            grip: Some(1.0),
            camber: Some(0.0123),
            slipk: Some(0.03),
            depth: Some(0.08),
            hit: Some(1),
            ground: Some(0x00ab_cdef),
            mat: Some(vec![0x12, 0, 0, 0, 0, 0xff, 0, 0, 0, 0, 0, 0, 0, 0x20]),
            c134: Some(-1.0),
            steer: Some(0.25),
            f1190: Some(0x8000_0004),
        }
    }

    #[test]
    fn a_tyre_log_line_starts_with_the_process_ms_and_the_vehicle() {
        assert_eq!(file_line(12_345, 0x7ff6_1234_5670, "mark: 3"), "12345 veh=0x7ff612345670 mark: 3");
        assert_eq!(file_line(0, 0, "x"), "0 veh=0x0 x");
    }

    #[test]
    fn the_compact_line_has_every_field_of_the_spec_in_order() {
        assert_eq!(
            compact_line(2, &sample()),
            "w2: on=1 omega=25.500 load=3870.0 peak=4100.0 vlat=-0.500 vlong=11.000 grip=1.000 camber=0.0123 \
             slipk=0.0300 depth=0.0800 hit=1 ground=0xabcdef mat?=1200000000ff0000000000000020 c134=-1.000 \
             steer=0.2500 f1190=0x80000004"
        );
        let none = WheelSample::default();
        assert_eq!(
            compact_line(0, &none),
            "w0: on=? omega=? load=? peak=? vlat=? vlong=? grip=? camber=? slipk=? depth=? hit=? ground=? mat?=? \
             c134=? steer=? f1190=?"
        );
    }

    #[test]
    fn the_hex_block_is_little_endian_words_or_unreadable() {
        assert_eq!(hex_bytes(&[0x00, 0x0a, 0xff]), "000aff");
        assert_eq!(hex_bytes(&[]), "");
        let bytes = [0x00, 0x00, 0x80, 0x3f, 0x04, 0x00, 0x00, 0x80];
        assert_eq!(raw_line(1, "R1", 0xae0, 0xae8, Some(&bytes)), "raw w1 R1 W+0x0ae0..0x0ae8: 3f800000 80000004");
        assert_eq!(raw_line(3, "cfg", 0x1160, 0x1320, None), "raw w3 cfg W+0x1160..0x1320: unreadable");
        // A tail shorter than a word: its bytes as they are.
        assert_eq!(raw_line(0, "T", 0, 6, Some(&[1, 0, 0, 0, 0xab, 0xcd])), "raw w0 T W+0x0000..0x0006: 00000001 abcd");
        // The blocks of §D: 0x80 + 0xc0 + 0x110 + 0x1c0 bytes, words only.
        let sizes: Vec<u64> = BLOCKS.iter().map(|&(_, a, b)| b - a).collect();
        assert_eq!(sizes, [0x80, 0xc0, 0x110, 0x1c0]);
        let total: u64 = sizes.iter().sum();
        assert_eq!(total, 0x410);
        assert!(BLOCKS.iter().all(|&(_, a, b)| a < b && (b - a) % 4 == 0));
    }

    #[test]
    fn the_summary_line_lists_each_wheel() {
        let mut b = sample();
        b.on = Some(0);
        b.load = Some(0.0);
        b.vlat = Some(1.0);
        b.vlong = Some(-1.0);
        b.f1190 = Some(0);
        assert_eq!(
            summary_line(&[sample(), b, WheelSample::default()]),
            "tyres: on=[1,0,?] load(N)=[3870,0,?] slip=[-2.6,+45.0,?] grip=[1.00,1.00,?] \
             mat?=[1200000000ff0000000000000020,1200000000ff0000000000000020,?] f1190=[0x80000004,0x0,?]"
        );
        assert_eq!(summary_line(&[]), "tyres: on=[] load(N)=[] slip=[] grip=[] mat?=[] f1190=[]");
    }

    #[test]
    fn the_slip_angle_is_in_degrees_against_the_rolling_direction() {
        assert_eq!(slip_deg(Some(0.0), Some(10.0)), Some(0.0));
        assert!((slip_deg(Some(1.0), Some(1.0)).unwrap() - 45.0).abs() < 1e-4);
        assert!((slip_deg(Some(1.0), Some(-1.0)).unwrap() - 45.0).abs() < 1e-4, "reversing: same sign");
        assert!((slip_deg(Some(-1.0), Some(0.0)).unwrap() + 90.0).abs() < 1e-4);
        assert_eq!(slip_deg(None, Some(1.0)), None);
        assert_eq!(slip_deg(Some(f32::NAN), Some(1.0)), None);
    }

    #[test]
    fn the_f1190_edge_detector_fires_on_a_change_only() {
        let mut e = Edges::default();
        assert_eq!(e.feed(0, Some(0x20)), None, "the first reading is not a change");
        assert_eq!(e.feed(3, Some(0x0)), None, "another wheel, first reading");
        assert_eq!(e.feed(0, Some(0x20)), None);
        assert_eq!(e.feed(0, None), None, "unreadable: nothing, the last kept");
        assert_eq!(e.feed(0, Some(0x8000_0024)), Some((0x20, 0x8000_0024)));
        assert_eq!(e.feed(0, Some(0x8000_0024)), None, "once");
        assert_eq!(e.feed(3, Some(0x4)), Some((0, 0x4)));
        assert_eq!(e.feed(0, Some(0x20)), Some((0x8000_0024, 0x20)), "back again");
        assert_eq!(
            edge_line(1, 0x20, 0x8000_0004),
            "f1190 w1: 0x20 -> 0x80000004 (set 0x80000004, cleared 0x20)"
        );
    }

    /// Sparse fake memory: any byte not written is unreadable.
    #[derive(Default)]
    struct Fake(std::collections::BTreeMap<u64, u8>);

    impl Fake {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, *b);
            }
        }
        fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
            (0..len as u64).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    const O: u64 = 0x10_0000;
    const S: u64 = 0x20_0000;
    const W: [u64; 2] = [0x30_0000, 0x40_0000];

    /// A car with two wheels, every field zero except the count, the pointers, W0's load and the in-contact bytes.
    fn car() -> Fake {
        let mut f = Fake::default();
        f.put(O, &[0; 0x200]);
        f.put(O + O_WHEEL_COUNT, &2u32.to_le_bytes());
        f.put(S, &[0; 0x400]);
        f.put(S + SIM_Y, &[0; 0x1500]);
        f.put(S + SIM_Y + Y_ON, &[1, 0]);
        for (i, w) in W.iter().enumerate() {
            f.put(S + SIM_WHEELS + 8 * i as u64, &w.to_le_bytes());
            f.put(*w, &[0; 0x1320]);
            f.put(w + W_T, &w.to_le_bytes());
        }
        f.put(W[0] + W_LOAD, &3870.0f32.to_le_bytes());
        f
    }

    #[test]
    fn a_car_gets_its_block_once_the_lines_while_moving_and_a_dump_when_f1190_changes() {
        let mut f = car();
        let mut t = Tyres::default();
        let poll = |f: &Fake, t: &mut Tyres, now, speed| {
            let read = |at, len| f.read(at, len);
            t.poll(&Mem(&read), O, S, now, speed, true)
        };
        // Found: the block (the car, then each wheel) and the summary.
        let out = poll(&f, &mut t, 0, None);
        assert_eq!(out.file.len(), 3, "{:?}", out.file);
        assert!(out.file[0].starts_with("wheels: n=2 S+0x74=0 idmap=00000000000000000000000000000000000000000000 mode=0"), "{}", out.file[0]);
        assert!(out.file[1].starts_with("wheels: w0: W=0x300000 viaO=? flags1198=0x0 flags1190=0x0 radius=0.0000 T=0x300000 (== W)"), "{}", out.file[1]);
        assert_eq!(out.log.len(), 2, "{:?}", out.log);
        assert!(out.log[0].starts_with("tyres: 2 wheels"), "{}", out.log[0]);
        assert_eq!(out.log[1], "tyres: on=[1,0] load(N)=[3870,0] slip=[+0.0,+0.0] grip=[0.00,0.00] \
             mat?=[0000000000000000000000000000,0000000000000000000000000000] f1190=[0x0,0x0]");
        // Stopped: nothing until the next summary.
        assert_eq!(poll(&f, &mut t, 100, None), Out::default());
        assert_eq!(poll(&f, &mut t, 150, Some(0.9)), Out::default(), "under 1 m/s");
        // Moving: the compact lines and the raw blocks at once, then the lines every 200 ms.
        let out = poll(&f, &mut t, 200, Some(5.0));
        assert_eq!(out.file.len(), 2 + 2 * BLOCKS.len());
        assert!(out.file[0].starts_with("w0: on=1 omega=0.000 load=3870.0"), "{}", out.file[0]);
        assert!(out.file[2].starts_with("raw w0 T W+0x0000..0x0080: 00000000"), "{}", out.file[2]);
        assert!(out.log.is_empty());
        assert_eq!(poll(&f, &mut t, 300, Some(5.0)), Out::default());
        let out = poll(&f, &mut t, 400, Some(-5.0));
        assert_eq!(out.file.len(), 2, "reversing counts as moving: lines only");
        // A tyre shot at a standstill: the change, the lines and the raw blocks at once, and a main-log line.
        f.put(W[1] + W_F1190, &0x8000_0004u64.to_le_bytes());
        let out = poll(&f, &mut t, 500, Some(0.0));
        assert_eq!(out.file.len(), 1 + 2 + 2 * BLOCKS.len(), "{:?}", out.file);
        assert_eq!(out.file[0], "f1190 w1: 0x0 -> 0x80000004 (set 0x80000004, cleared 0x0)");
        assert!(out.file[2].ends_with("f1190=0x80000004"), "{}", out.file[2]);
        assert_eq!(out.log, ["tyres: f1190 w1: 0x0 -> 0x80000004 (set 0x80000004, cleared 0x0)"]);
        assert_eq!(poll(&f, &mut t, 600, None), Out::default(), "once");
        // The summary every second.
        let out = poll(&f, &mut t, 1000, None);
        assert!(out.file.is_empty());
        assert_eq!(out.log.len(), 1);
        assert!(out.log[0].ends_with("f1190=[0x0,0x80000004]"), "{}", out.log[0]);
        // A wheel pointer lost (a detached wheel?): told, and its data read as unreadable.
        f.put(S + SIM_WHEELS + 8, &0u64.to_le_bytes());
        let out = poll(&f, &mut t, 1500, Some(5.0));
        assert_eq!(out.log, ["tyres: wheel w1 pointer 0x400000 -> 0x0"]);
        assert!(out.file.iter().any(|l| l.starts_with("w1: on=? omega=? load=?")), "{:?}", out.file);
        assert!(out.file.iter().any(|l| l == "raw w1 R1 W+0x0ae0..0x0bf0: unreadable"), "{:?}", out.file);
    }

    #[test]
    fn a_flag_toggling_every_poll_dumps_once_a_second_and_the_main_log_gets_2_lines_a_second() {
        let mut f = car();
        let mut t = Tyres::default();
        let poll = |f: &Fake, t: &mut Tyres, now| {
            let read = |at, len| f.read(at, len);
            t.poll(&Mem(&read), O, S, now, None, true)
        };
        poll(&f, &mut t, 0);
        let set = |f: &mut Fake, v: u64| f.put(W[0] + W_F1190, &v.to_le_bytes());
        // The first change: dumped at once.
        set(&mut f, 1);
        let out = poll(&f, &mut t, 50);
        assert_eq!(out.file.len(), 1 + 2 + 2 * BLOCKS.len(), "{:?}", out.file);
        assert_eq!(out.log, ["tyres: f1190 w0: 0x0 -> 0x1 (set 0x1, cleared 0x0)"]);
        // Within the second: each change line in the file, the dump deferred; 2 lines a second in the main log.
        set(&mut f, 0);
        let out = poll(&f, &mut t, 100);
        assert_eq!(
            out.file,
            ["f1190 w0: 0x1 -> 0x0 (set 0x0, cleared 0x1)", "f1190 dump deferred (at most one a second; next at 1050 ms)"]
        );
        assert_eq!(out.log, ["tyres: f1190 w0: 0x1 -> 0x0 (set 0x0, cleared 0x1)"]);
        for (now, v) in [(150, 1), (200, 0), (250, 1)] {
            set(&mut f, v);
            let out = poll(&f, &mut t, now);
            assert_eq!(out.file.len(), 2, "change + deferred at {now}");
            assert!(out.log.is_empty(), "over 2 a second at {now}: counted");
        }
        // The second is up: the count told, the summary, and the deferred dump once (the flag now reads 1).
        let out = poll(&f, &mut t, 1050);
        assert_eq!(out.file.len(), 2 + 2 * BLOCKS.len(), "{:?}", out.file);
        assert!(out.file[0].starts_with("w0: ") && out.file[0].ends_with("f1190=0x1"), "{}", out.file[0]);
        assert_eq!(out.log.len(), 2, "{:?}", out.log);
        assert!(out.log[0].starts_with("tyres: f1190 +3 more changes in the last second"), "{}", out.log[0]);
        assert!(out.log[1].starts_with("tyres: on="), "{}", out.log[1]);
        assert_eq!(poll(&f, &mut t, 1100), Out::default(), "nothing pending");
        // A whole minute of toggling every 50 ms: at most 60 dumps, and 2 main-log lines a second plus the counts.
        let (mut dumps, mut logged) = (0, 0);
        for k in 0..1200u64 {
            set(&mut f, k & 1);
            let out = poll(&f, &mut t, 2000 + 50 * k);
            dumps += usize::from(out.file.iter().any(|l| l.starts_with("raw w0 T")));
            logged += out.log.iter().filter(|l| l.starts_with("tyres: f1190 w0")).count();
        }
        assert!(dumps <= 61, "{dumps}");
        assert!(logged <= 2 * 61, "{logged}");
    }

    #[test]
    fn a_closed_tyre_log_skips_the_file_work_but_keeps_the_main_log() {
        let mut f = car();
        let lens = std::cell::RefCell::new(Vec::new());
        let mut t = Tyres::default();
        let mut poll = |f: &Fake, now, speed| {
            let read = |at, len| {
                lens.borrow_mut().push(len);
                f.read(at, len)
            };
            t.poll(&Mem(&read), O, S, now, speed, false)
        };
        let out = poll(&f, 0, Some(5.0));
        assert!(out.file.is_empty(), "{:?}", out.file);
        assert_eq!(out.log.len(), 2, "the found line and the summary: {:?}", out.log);
        f.put(W[1] + W_F1190, &4u64.to_le_bytes());
        let out = poll(&f, 200, Some(5.0));
        assert!(out.file.is_empty());
        assert_eq!(out.log, ["tyres: f1190 w1: 0x0 -> 0x4 (set 0x4, cleared 0x0)"]);
        let out = poll(&f, 1000, Some(5.0));
        assert!(out.file.is_empty());
        assert_eq!(out.log.len(), 1, "the summary stays");
        assert!(lens.borrow().iter().all(|&l| l < IDMAP_LEN), "no block read: {:?}", lens.borrow());
    }

    #[test]
    fn queued_markers_are_written_once_in_order() {
        let (issued, written) = (AtomicU32::new(0), AtomicU32::new(0));
        assert!(marks_due(&issued, &written).next().is_none());
        for _ in 0..3 {
            next_mark(&issued);
        }
        assert_eq!(marks_due(&issued, &written).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(marks_due(&issued, &written).next().is_none(), "once");
        next_mark(&issued);
        assert_eq!(marks_due(&issued, &written).map(mark_line).collect::<Vec<_>>(), ["mark: 4"]);
    }

    #[test]
    fn a_bad_wheel_count_is_told_once_and_nothing_else_runs() {
        let mut f = car();
        f.put(O + O_WHEEL_COUNT, &40u32.to_le_bytes());
        let read = |at, len| f.read(at, len);
        let m = Mem(&read);
        let mut t = Tyres::default();
        let out = t.poll(&m, O, S, 0, Some(5.0), true);
        assert_eq!(out.log, ["tyres: wheel count O+0x94 = 40: no wheel data for this car"]);
        assert_eq!(out.file, out.log);
        assert_eq!(t.poll(&m, O, S, 1000, Some(5.0), true), Out::default());
        // Off the car, not linked, or unreadable: nothing, or the reason once.
        assert_eq!(t.tick(&m, 0x1_4000_0000, 0, 0, true, 0, None), Out::default());
        assert_eq!(t.tick(&m, 0x1_4000_0000, 0x5000_0000, 0x0004_0007, false, 0, None), Out::default());
        let out = t.tick(&m, 0x1_4000_0000, 0x5000_0000, 0x0004_0007, true, 0, None);
        assert_eq!(out.log.len(), 1);
        assert!(out.log[0].starts_with("tyres: no drivetrain"), "{:?}", out.log);
        assert_eq!(t.tick(&m, 0x1_4000_0000, 0x5000_0000, 0x0004_0007, true, 50, None), Out::default());
    }

    #[test]
    fn the_tyre_log_stops_at_its_cap_and_says_so_once() {
        let mut c = CapFile::new(Vec::new(), 10);
        assert_eq!(c.line("12345"), None);
        assert_eq!(c.line("abc"), None, "6 + 4 bytes: exactly the cap");
        let told = c.line("x");
        assert!(told.is_some_and(|t| t.contains("gta6_wheel-tyres.log reached its 0 MiB cap")));
        assert_eq!(c.line("y"), None, "told once");
        assert_eq!(c.get_ref().as_slice(), b"12345\nabc\n");
        assert_eq!(FILE_CAP, 50 << 20);
    }

    #[test]
    fn the_feel_reads_each_wheel_filters_and_tells_a_burst_after_3_polls_once_per_wheel() {
        let mut f = car();
        for w in W {
            f.put(w + W_INTEGRITY, &1.0f32.to_le_bytes());
            f.put(w + W_VLONG, &20.0f32.to_le_bytes());
            f.put(w + W_LOAD, &4000.0f32.to_le_bytes());
            f.put(w + W_MATERIAL, &0xadu16.to_le_bytes());
        }
        f.put(W[0] + W_VLAT, &2.0f32.to_le_bytes());
        f.put(S + SIM_Y + Y_ON, &[1, 1]);
        let mut feel = Feel::default();
        let poll = |f: &Fake, feel: &mut Feel, now| {
            let read = |at, len| f.read(at, len);
            feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, now)
        };
        let (st, lines) = poll(&f, &mut feel, 0);
        let st = st.unwrap_or_default();
        assert!(lines.is_empty(), "{lines:?}");
        // Two wheels: FL and FR; the others none.
        assert!(st.wheels[0].is_some() && st.wheels[1].is_some() && st.wheels[2].is_none() && st.wheels[3].is_none());
        assert_eq!(st.wheels[0].map(|w| (w.on, w.load, w.vlat, w.vlong, w.material)), Some((true, 4000.0, 2.0, 20.0, 0xad)));
        // Load-weighted slip angle of the fronts: (atan2(2, 20) + 0) / 2.
        let want = 2.0f32.atan2(20.0).to_degrees() / 2.0;
        assert!((st.alpha_f_deg.unwrap_or(0.0) - want).abs() < 1e-3, "{st:?}");
        assert!(!st.burnout && st.offroad().is_none() && st.flats() == [false; 4]);
        // Off-road, the burnout bits, then a burst (integrity 0, the burst mark set): flat after 3 polls, told once.
        f.put(W[1] + W_OFFROAD, &1u32.to_le_bytes());
        f.put(W[1] + W_MATERIAL, &0x15u16.to_le_bytes());
        f.put(W[0] + W_F1190, &0x8u64.to_le_bytes());
        f.put(W[1] + W_INTEGRITY, &0.0f32.to_le_bytes());
        f.put(W[1] + W_BURST_MARK, &1.1647f32.to_le_bytes());
        let (st, lines) = poll(&f, &mut feel, 50);
        let st = st.unwrap_or_default();
        assert_eq!(st.offroad(), Some(0x15));
        assert!(st.burnout);
        assert_eq!((st.flats(), lines.len()), ([false; 4], 0), "1 poll: not yet");
        assert_eq!(poll(&f, &mut feel, 100).0.unwrap_or_default().flats(), [false; 4], "2 polls: not yet");
        let (st, lines) = poll(&f, &mut feel, 150);
        assert_eq!(st.unwrap_or_default().flats(), [false, true, false, false]);
        assert_eq!(lines, ["tyre: FR burst"]);
        assert!(poll(&f, &mut feel, 200).1.is_empty(), "once per wheel");
        // The load low-passed (tau 0.15 s) once the filter runs.
        f.put(W[0] + W_LOAD, &6000.0f32.to_le_bytes());
        let l = poll(&f, &mut feel, 250).0.and_then(|s| s.wheels[0]).map_or(0.0, |w| w.load);
        assert!(l > 4000.0 && l < 5000.0, "{l}");
        // Another vehicle, flat when got in: "already flat" after 3 polls; none, or no drivetrain: nothing.
        let read = |at, len| f.read(at, len);
        let other = |feel: &mut Feel, now| feel.poll(&Mem(&read), 0x6000_0000, 0x0004_0009, O, S, now);
        assert!(other(&mut feel, 300).1.is_empty());
        assert!(other(&mut feel, 350).1.is_empty());
        let (st, lines) = other(&mut feel, 400);
        assert_eq!(st.unwrap_or_default().flats(), [false, true, false, false]);
        assert_eq!(lines, ["tyre: FR already flat"]);
        assert_eq!(feel.poll(&Mem(&read), 0, 0, O, S, 450), (None, vec![]));
        assert_eq!(feel.poll(&Mem(&read), 0x6000_0000, 0x0004_0009, O, 0, 500), (None, vec![]));
        // An unreadable velocity: that wheel is none.
        let mut g = car();
        g.0.retain(|&a, _| !(W[0] + W_VLAT..W[0] + W_VLAT + 4).contains(&a));
        let read = |at, len| g.read(at, len);
        let (st, _) = Feel::default().poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, 0);
        assert!(st.is_some_and(|s| s.wheels[0].is_none() && s.wheels[1].is_some()));
    }

    /// A car rolling at 20 m/s on two readable wheels (FL, FR), FR's integrity and burst mark as given.
    fn fr_reading(integrity: f32, mark: f32) -> Fake {
        let mut f = car();
        for w in W {
            f.put(w + W_INTEGRITY, &1.0f32.to_le_bytes());
            f.put(w + W_VLONG, &20.0f32.to_le_bytes());
            f.put(w + W_LOAD, &4000.0f32.to_le_bytes());
        }
        f.put(W[1] + W_INTEGRITY, &integrity.to_le_bytes());
        f.put(W[1] + W_BURST_MARK, &mark.to_le_bytes());
        f.put(S + SIM_Y + Y_ON, &[1, 1]);
        f
    }

    #[test]
    fn a_wheel_reads_torn_off_from_the_missing_bit_or_a_gone_part() {
        assert!(!reads_gone(0x401, Some(27)));
        assert!(reads_gone(0x601, Some(27)));
        assert!(!reads_gone(0x601, Some(0xffff)), "no breakable part: bit 9 says nothing");
        assert!(!reads_gone(0x601, None));
        assert!(reads_gone(1 << 31, None));
    }

    #[test]
    fn a_car_already_flat_at_entry_is_flat_after_3_polls() {
        let f = fr_reading(0.0, 1.6955);
        let read = |at, len| f.read(at, len);
        let mut feel = Feel::default();
        let mut poll = |now| feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, now);
        assert_eq!(poll(0).0.unwrap_or_default().flats(), [false; 4]);
        assert_eq!(poll(50).0.unwrap_or_default().flats(), [false; 4]);
        let (st, lines) = poll(100);
        assert_eq!(st.unwrap_or_default().flats(), [false, true, false, false]);
        assert_eq!(lines, ["tyre: FR already flat"]);
        assert!(poll(150).1.is_empty(), "once");
        assert_eq!(poll(200).0.unwrap_or_default().flats(), [false, true, false, false], "stays flat");
    }

    #[test]
    fn a_zero_integrity_without_the_burst_mark_is_not_flat() {
        for mark in [0.0f32, 0.2, 3.5, f32::NAN, f32::INFINITY] {
            let f = fr_reading(0.0, mark);
            let read = |at, len| f.read(at, len);
            let mut feel = Feel::default();
            for now in (0..500).step_by(50) {
                let (st, lines) = feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, now);
                assert_eq!((st.unwrap_or_default().flats(), lines.len()), ([false; 4], 0), "mark {mark}");
            }
        }
        // The mark in its band but the tyre intact: not flat either.
        assert!(!reads_flat(1.0, Some(1.2)));
        assert!(!reads_flat(0.0, None), "the mark unreadable");
        assert!(reads_flat(0.0, Some(0.5)) && reads_flat(0.49, Some(3.0)));
    }

    #[test]
    fn a_flat_reading_that_breaks_off_starts_its_count_over() {
        let mut f = fr_reading(0.0, 1.2);
        let mut feel = Feel::default();
        let at = |f: &Fake, feel: &mut Feel, now| {
            let read = |a, l| f.read(a, l);
            feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, now)
        };
        at(&f, &mut feel, 0);
        at(&f, &mut feel, 50);
        // One glitch back to intact: the count starts over, and it was seen intact (a later flat is a burst).
        f.put(W[1] + W_INTEGRITY, &1.0f32.to_le_bytes());
        assert_eq!(at(&f, &mut feel, 100).0.unwrap_or_default().flats(), [false; 4]);
        f.put(W[1] + W_INTEGRITY, &0.0f32.to_le_bytes());
        assert!(at(&f, &mut feel, 150).1.is_empty());
        assert!(at(&f, &mut feel, 200).1.is_empty());
        assert_eq!(at(&f, &mut feel, 250).1, ["tyre: FR burst"]);
    }

    #[test]
    fn no_tyre_state_while_paused_or_with_time_standing_still() {
        let st = Some(TyreState { burnout: true, ..TyreState::default() });
        assert_eq!(gated(true, false, st), st);
        assert_eq!(gated(false, false, st), None, "paused or in the frontend");
        assert_eq!(gated(true, true, st), None, "the time scale reads 0");
        assert_eq!(gated(true, false, None), None);
    }

    #[test]
    fn the_published_feel_is_used_for_its_vehicle_while_fresh() {
        let st = TyreState { burnout: true, ..TyreState::default() };
        let p = Some((0x5000_0000, 0x0004_0007, 1000, st));
        assert_eq!(fresh(p, 0x5000_0000, 0x0004_0007, 1000), Some(st));
        assert_eq!(fresh(p, 0x5000_0000, 0x0004_0007, 1000 + FEEL_STALE_MS), Some(st));
        assert_eq!(fresh(p, 0x5000_0000, 0x0004_0007, 1001 + FEEL_STALE_MS), None, "stale");
        assert_eq!(fresh(p, 0x5000_0000, 0x0004_0008, 1000), None, "another handle");
        assert_eq!(fresh(p, 0, 0x0004_0007, 1000), None, "on foot");
        assert_eq!(fresh(None, 0x5000_0000, 0x0004_0007, 1000), None);
    }

    #[test]
    fn the_research_line_gets_the_tyre_feel() {
        assert_eq!(feel_text(None, None), "sat=? alpha_f=? alpha_r=? offroad=? flats=?");
        let mut st = TyreState { alpha_f_deg: Some(1.24), alpha_r_deg: Some(-0.36), ..TyreState::default() };
        assert_eq!(feel_text(Some(&st), Some(0.1234)), "sat=+0.123 alpha_f=+1.2 alpha_r=-0.4 offroad=0 flats=-");
        st.wheels[0] = Some(WheelRead { on: true, integrity: 0.0, ..WheelRead::default() });
        st.wheels[3] = Some(WheelRead { on: true, integrity: 0.0, offroad: true, material: 0x15, ..WheelRead::default() });
        st.alpha_r_deg = None;
        assert_eq!(feel_text(Some(&st), Some(-0.05)), "sat=-0.050 alpha_f=+1.2 alpha_r=? offroad=1(0x15) flats=FL,RR");
    }

    #[test]
    fn the_road_reads_each_wheels_compression_material_and_flag_in_one_block() {
        let mut f = car();
        f.put(W[0] + W_DEPTH, &0.14f32.to_le_bytes());
        f.put(W[0] + W_MATERIAL, &173u16.to_le_bytes());
        f.put(W[1] + W_DEPTH, &0.12f32.to_le_bytes());
        f.put(W[1] + W_MATERIAL, &23u16.to_le_bytes());
        f.put(W[1] + W_OFFROAD, &1u32.to_le_bytes());
        let lens = std::cell::RefCell::new(Vec::new());
        let rd = |at: u64, out: &mut [u8]| {
            lens.borrow_mut().push(out.len());
            match f.read(at, out.len()) {
                Some(b) => {
                    out.copy_from_slice(&b);
                    true
                }
                None => false,
            }
        };
        // FL, FR read; a null RL; RR's block unreadable (no bytes there).
        let r = read_road(&rd, &[W[0], W[1], 0, 0x50_0000]);
        assert_eq!(r[0], Some(wheel_core::road::RoadWheel { compression: 0.14, material: 173, offroad: false }));
        assert_eq!(r[1], Some(wheel_core::road::RoadWheel { compression: 0.12, material: 23, offroad: true }));
        assert_eq!((r[2], r[3]), (None, None));
        assert_eq!(*lens.borrow(), [0xbc, 0xbc, 0xbc], "one read per wheel with a pointer, W+0x84..0x140");
        assert_eq!(ROAD_LEN, 0xbc);
        // A misaligned or kernel pointer is not read at all.
        lens.borrow_mut().clear();
        assert_eq!(read_road(&rd, &[0x30_0002, 1 << 50, 0, 0]), [None; WHEELS]);
        assert!(lens.borrow().is_empty());
    }

    #[test]
    fn the_road_pointers_come_from_a_four_wheel_poll_and_are_used_while_fresh() {
        let mut f = car();
        for w in W {
            f.put(w + W_VLONG, &10.0f32.to_le_bytes());
            f.put(w + W_LOAD, &4000.0f32.to_le_bytes());
        }
        f.put(S + SIM_Y + Y_ON, &[1, 1]);
        let read = |at, len| f.read(at, len);
        let mut feel = Feel::default();
        // Two wheels (a bike's map): no road pointers.
        let (st, _) = feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, 0);
        assert!(st.is_some());
        assert_eq!(feel.road_wheels(), None);
        // Four wheels: the pointers, a missing one as 0.
        let mut g = car();
        g.put(O + O_WHEEL_COUNT, &4u32.to_le_bytes());
        for w in W {
            g.put(w + W_VLONG, &10.0f32.to_le_bytes());
        }
        g.put(S + SIM_Y + Y_ON, &[1, 1, 1, 1]);
        let read = |at, len| g.read(at, len);
        feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, S, 50);
        assert_eq!(feel.road_wheels(), Some([W[0], W[1], 0, 0]));
        // None at all (no drivetrain): none.
        feel.poll(&Mem(&read), 0x5000_0000, 0x0004_0007, O, 0, 100);
        assert_eq!(feel.road_wheels(), None);
        // Fresh: this vehicle, at most 200 ms old.
        let p = Some((0x5000_0000, 0x0004_0007, 1000, [1, 2, 3, 4]));
        assert_eq!(fresh_ptrs(p, 0x5000_0000, 0x0004_0007, 1000 + FEEL_STALE_MS), Some([1, 2, 3, 4]));
        assert_eq!(fresh_ptrs(p, 0x5000_0000, 0x0004_0007, 1001 + FEEL_STALE_MS), None, "stale");
        assert_eq!(fresh_ptrs(p, 0x5000_0000, 0x0004_0008, 1000), None, "another handle");
        assert_eq!(fresh_ptrs(p, 0, 0x0004_0007, 1000), None, "on foot");
        assert_eq!(fresh_ptrs(None, 0x5000_0000, 0x0004_0007, 1000), None);
    }

    #[test]
    fn markers_count_from_one() {
        let c = AtomicU32::new(0);
        assert_eq!([next_mark(&c), next_mark(&c), next_mark(&c)], [1, 2, 3]);
        assert_eq!(mark_line(1), "mark: 1");
        assert_eq!(mark_line(12), "mark: 12");
    }
}
