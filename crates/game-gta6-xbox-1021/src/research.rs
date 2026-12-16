//! Discovery build (`research = 1` in the ini): logs, for the car the player drives, what static analysis could
//! not settle (`.superpowers/sdd/2026-12-13-wheel-mod-phase1/research-phase15.md`): the steering lock D+0x08, the
//! steering pipeline (Y+0x1b8 steering, Y+0x1bc desired, the front wheels' angle W+0x12bc, the steering processor's
//! speed factor P+0xe4), the physics velocity against the matrix speed, and a mass scan (every f32 in a plausible
//! mass range in D, H and the physics objects) for the controller to diff across vehicles.
//!
//! Reads only, every one guarded, on the seat poller's thread (never the game's); nothing is written to the game.
//! Off by default. Names as in the research: V the `CVehicle`, O its component 0x32, S the drivetrain sim, Y =
//! S+0x2e30, G the gearbox, H = `*(G+0x08)`, D = `*(S+0x48)`, W a wheel, P the steering processor.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::player::{drivetrain_of, ptr_ok, veh_comp, Drivetrain, Mem, GB_GEARS};

static ON: AtomicBool = AtomicBool::new(false);

/// Turns the discovery logging on or off (the ini's `research`, live).
pub fn set_research(on: bool) {
    ON.store(on, Relaxed);
}

pub(crate) fn on() -> bool {
    ON.load(Relaxed)
}

/// What the mod last sent the game (packed by [`pack_cmd`]; 0: nothing sent).
static CMD: AtomicU64 = AtomicU64::new(0);

/// The runtime, every tick: the virtual pad's LX and triggers as sent to the game (`None`: no input sent). One
/// relaxed store, for the research line.
pub fn set_commanded(sent: Option<(i16, u8, u8)>) {
    CMD.store(pack_cmd(sent), Relaxed);
}

/// `(lx, lt, rt)` in one word: bit 63 sent, LX in bits 16..32, LT in 8..16, RT in 0..8.
pub(crate) fn pack_cmd(sent: Option<(i16, u8, u8)>) -> u64 {
    match sent {
        None => 0,
        Some((lx, lt, rt)) => 1 << 63 | u64::from(lx as u16) << 16 | u64::from(lt) << 8 | u64::from(rt),
    }
}

/// `cmd_steer=+0.500 cmd_gas=1.00 cmd_brake=0.00` from a packed word: LX normalised to -1..1, the game's
/// throttle (RT) and brake (LT) to 0..1; `?` when nothing was sent.
pub(crate) fn cmd_text(word: u64) -> String {
    if word >> 63 == 0 {
        return "cmd_steer=? cmd_gas=? cmd_brake=?".to_owned();
    }
    let lx = (word >> 16) as u16 as i16;
    let steer = (f32::from(lx) / 32767.0).clamp(-1.0, 1.0);
    let (lt, rt) = ((word >> 8) as u8, word as u8);
    format!(
        "cmd_steer={steer:+.3} cmd_gas={:.2} cmd_brake={:.2}",
        f32::from(rt) / 255.0,
        f32::from(lt) / 255.0
    )
}

/// The CSV row `#cmd,t_ms,steer,gas,brake,desired,steer_game` (`t_ms` on the log's clock): the commanded inputs
/// of a packed word (empty when nothing was sent) and the game's desired steering Y+0x1bc and steering Y+0x1b8
/// (empty when unread).
pub(crate) fn cmd_row(t_ms: u64, word: u64, desired: Option<f32>, steer: Option<f32>) -> String {
    let f = |v: Option<f32>, prec: usize| v.map_or(String::new(), |v| format!("{v:.prec$}"));
    let sent = word >> 63 != 0;
    let steer_cmd = sent.then(|| (f32::from((word >> 16) as u16 as i16) / 32767.0).clamp(-1.0, 1.0));
    let gas = sent.then(|| f32::from(word as u8) / 255.0);
    let brake = sent.then(|| f32::from((word >> 8) as u8) / 255.0);
    format!("#cmd,{t_ms},{},{},{},{},{}", f(steer_cmd, 4), f(gas, 3), f(brake, 3), f(desired, 4), f(steer, 4))
}

/// In S: D (the per-model steering/handling block), the wheel count (i32) and list, steering and desired steering.
pub(crate) const SIM_D: u64 = 0x48;
const SIM_WHEEL_COUNT: u64 = 0x74;
const SIM_WHEELS: u64 = 0x2f8;
pub(crate) const SIM_STEER: u64 = 0x2e30 + 0x1b8;
const SIM_DESIRED: u64 = 0x2e30 + 0x1bc;
/// In D: the steering lock (f32, radians expected), smoothing rates and a per-wheel steer parameter, flags (u32).
pub(crate) const D_LOCK: u64 = 0x08;
const D_EXTRA: [u64; 3] = [0x14, 0x1c, 0x2c];
const D_FLAGS: u64 = 0x208;
/// In O: the wheel count (u32). In H: the gear count (u16).
const O_WHEEL_COUNT: u64 = 0x94;
const H_GEARS: u64 = 0xc0;
/// In a wheel: flags (8 = steered: `5135f0e test al,8`, research-phase2 §A2; phase 1.5 had 4), the applied steer angle
/// (f32 radians).
const W_FLAGS: u64 = 0x1198;
const W_STEERED: u8 = 8;
const W_ANGLE: u64 = 0x12bc;
/// The physics instance `*(V+0x38)`: flags (0x20 = packed, no velocity there) and its body `*(+0x28)` with the
/// linear (+0x80) and angular (+0x90) velocities, world frame.
pub(crate) const VEH_PHYS: u64 = 0x38;
const PHYS_FLAGS: u64 = 0x1a;
const PHYS_PACKED: u8 = 0x20;
const PHYS_BODY: u64 = 0x28;
const BODY_LINEAR: u64 = 0x80;
const BODY_ANGULAR: u64 = 0x90;
/// Vehicle component 0x0c (the controls value store) and its processor list `*(C0C+0xe0)`: count (u32) at +0x0c,
/// entries (pointers) from +0x10.
pub(crate) const VEH_COMP_CONTROLS: u64 = 0x0c;
pub(crate) const CONTROLS_PROCESSORS: u64 = 0xe0;
pub(crate) const LIST_COUNT: u64 = 0x0c;
pub(crate) const LIST_ENTRIES: u64 = 0x10;
/// More entries than this: not the list.
pub(crate) const LIST_MAX: u32 = 64;
/// The steering processor's vtable (RVA), its speed factor and its speed-curve tuning.
const STEER_PROC_VTABLE_RVA: u64 = 0x0651_1ec0;
const PROC_FACTOR: u64 = 0xe4;
const PROC_TUNING: [u64; 5] = [0x48, 0x4c, 0x50, 0x54, 0x58];

/// The mass scan: f32 in this range (kg), over this many bytes of each region read in chunks, at most this many
/// values per line.
pub(crate) const MASS_MIN: f32 = 500.0;
pub(crate) const MASS_MAX: f32 = 40_000.0;
pub(crate) const MASS_CAP: usize = 64;
const SCAN_LEN: u64 = 0x400;
const SCAN_CHUNK: u64 = 0x100;
/// The periodic line's period while driving a linked car.
const LINE_MS: u64 = 250;
/// More wheels than this: not a wheel count. At most this many wheel angles per line.
const MAX_WHEELS: i32 = 16;
const LOGGED_WHEELS: usize = 4;
/// A linear velocity above this (m/s) is flagged implausible.
const MAX_SPEED_MS: f32 = 200.0;

/// Every 4-aligned f32 of `bytes` that is finite and within [`MASS_MIN`, `MASS_MAX`], with its offset (`first` is
/// the offset of `bytes[0]` in its region).
pub(crate) fn mass_candidates(bytes: &[u8], first: u64) -> Vec<(u64, f32)> {
    bytes
        .chunks_exact(4)
        .enumerate()
        .filter_map(|(i, c)| {
            let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            (v.is_finite() && (MASS_MIN..=MASS_MAX).contains(&v)).then_some((first + i as u64 * 4, v))
        })
        .collect()
}

/// Radians to degrees.
pub(crate) fn deg(rad: f32) -> f32 {
    rad.to_degrees()
}

/// What a steering lock reading looks like: radians in the expected range (0.17..=1.4, 10..80 deg), degrees, or
/// neither.
pub(crate) fn lock_unit(v: f32) -> &'static str {
    if (0.17..=1.4).contains(&v) {
        "radians, plausible"
    } else if (10.0..=90.0).contains(&v) {
        "looks like degrees"
    } else {
        "out of range"
    }
}

/// One mass-scan line: the region, its base, its candidates (at most [`MASS_CAP`]) and the chunks that could not
/// be read.
pub(crate) fn mass_line(region: &str, base: u64, found: &[(u64, f32)], unreadable: &[u64]) -> String {
    let mut line = format!("research: mass scan {region} {base:#x}:");
    for (off, v) in found.iter().take(MASS_CAP) {
        line.push_str(&format!(" +{off:#x}={v:.2}"));
    }
    if found.is_empty() {
        line.push_str(&format!(" (none in {MASS_MIN}..{MASS_MAX})"));
    }
    if found.len() > MASS_CAP {
        line.push_str(&format!(" (+{} more, capped at {MASS_CAP})", found.len() - MASS_CAP));
    }
    if !unreadable.is_empty() {
        line.push_str(" [unreadable:");
        for off in unreadable {
            line.push_str(&format!(" +{off:#x}"));
        }
        line.push(']');
    }
    line
}

/// [`SCAN_LEN`] bytes from `base`, read in [`SCAN_CHUNK`] chunks (a chunk that cannot be read is skipped): the
/// mass candidates and the offsets of the unreadable chunks.
fn scan_region(m: &Mem, base: u64) -> (Vec<(u64, f32)>, Vec<u64>) {
    let (mut found, mut unreadable) = (Vec::new(), Vec::new());
    let mut off = 0;
    while off < SCAN_LEN {
        match base.checked_add(off).and_then(|at| (m.0)(at, SCAN_CHUNK as usize)) {
            Some(bytes) => found.extend(mass_candidates(&bytes, off)),
            None => unreadable.push(off),
        }
        off += SCAN_CHUNK;
    }
    (found, unreadable)
}

/// What a walk of a processor list found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProcSearch {
    /// The entry with the vtable: its address, index and the list's count.
    Found { proc_: u64, index: u32, count: u32 },
    /// No entry has it: the count and each entry's vtable (0: a bad or unreadable entry).
    NotFound { count: u32, vtables: Vec<u64> },
    /// A count over [`LIST_MAX`]: not a list.
    BadCount(u32),
    /// A read failed here.
    Unreadable(u64),
}

impl ProcSearch {
    fn describe(&self, base: u64) -> String {
        match self {
            ProcSearch::Found { proc_, index, count } => format!("entry {index} of {count}: {proc_:#x}"),
            ProcSearch::NotFound { count, vtables } => {
                let vts: Vec<String> = vtables
                    .iter()
                    .map(|&v| match v.checked_sub(base) {
                        Some(rva) if rva < 0x1000_0000 => format!("base+{rva:#x}"),
                        _ => format!("{v:#x}"),
                    })
                    .collect();
                format!("{count} entries, none with vtable base+{STEER_PROC_VTABLE_RVA:#x} (vtables: {})", vts.join(" "))
            }
            ProcSearch::BadCount(n) => format!("count {n} (over {LIST_MAX}: not a list)"),
            ProcSearch::Unreadable(at) => format!("unreadable at {at:#x}"),
        }
    }
}

/// Walks the processor list at `list` (count at +0x0c, entries from +0x10) for the entry whose vtable is `vtable`.
pub(crate) fn find_processor(m: &Mem, list: u64, vtable: u64) -> ProcSearch {
    let Some(count) = m.u32(list + LIST_COUNT) else { return ProcSearch::Unreadable(list + LIST_COUNT) };
    if count > LIST_MAX {
        return ProcSearch::BadCount(count);
    }
    if count == 0 {
        return ProcSearch::NotFound { count, vtables: Vec::new() };
    }
    let Some(raw) = (m.0)(list + LIST_ENTRIES, count as usize * 8) else {
        return ProcSearch::Unreadable(list + LIST_ENTRIES);
    };
    let mut vtables = Vec::new();
    for (k, e) in raw.chunks_exact(8).enumerate() {
        let p = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
        let vt = if ptr_ok(p) { m.u64(p).unwrap_or(0) } else { 0 };
        if vt == vtable && vt != 0 {
            return ProcSearch::Found { proc_: p, index: k as u32, count };
        }
        vtables.push(vt);
    }
    ProcSearch::NotFound { count, vtables }
}

fn opt(v: Option<f32>, prec: usize) -> String {
    v.map_or("?".to_owned(), |v| format!("{v:+.prec$}"))
}

/// The discovery state for the vehicle the wheel drives: the entry dump done, the fields told missing, the
/// steering processor found.
#[derive(Debug, Default)]
pub(crate) struct Research {
    veh: u64,
    handle: u32,
    dumped: bool,
    /// Fields already told skipped for this vehicle.
    told: Vec<&'static str>,
    /// The steering processor (0: not found yet) and the one last told.
    proc_: u64,
    told_proc: u64,
    next_line: u64,
}

impl Research {
    /// One poll: `veh`/`handle` the vehicle the wheel drives (0: none), `linked` whether its gearbox link holds,
    /// `now` in ms, `matrix_kmh` the matrix forward speed. Returns the lines to log.
    pub(crate) fn tick(
        &mut self,
        m: &Mem,
        base: u64,
        veh: u64,
        handle: u32,
        linked: bool,
        now: u64,
        matrix_kmh: Option<f32>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        if (veh, handle) != (self.veh, self.handle) {
            *self = Research { veh, handle, ..Research::default() };
        }
        if veh == 0 || !linked {
            return out;
        }
        let d = match drivetrain_of(m, base, veh, handle) {
            Ok(d) => d,
            Err(miss) => {
                self.miss(&mut out, "drivetrain", miss.reason());
                return out;
            }
        };
        if !self.dumped {
            self.dumped = true;
            self.entry(m, base, &d, &mut out);
            self.next_line = now;
        }
        if now >= self.next_line {
            self.next_line = now + LINE_MS;
            self.periodic(m, base, &d, matrix_kmh, &mut out);
        }
        out
    }

    /// Tells once per vehicle that `field` is skipped, and why.
    fn miss(&mut self, out: &mut Vec<String>, field: &'static str, why: String) {
        if !self.told.contains(&field) {
            self.told.push(field);
            out.push(format!("research: {field} skipped for this vehicle ({why})"));
        }
    }

    /// A pointer at `at` (checked), or `None` with a line once.
    fn ptr_at(&mut self, m: &Mem, out: &mut Vec<String>, field: &'static str, at: u64) -> Option<u64> {
        match m.u64(at) {
            Some(p) if ptr_ok(p) => Some(p),
            Some(p) => {
                self.miss(out, field, format!("pointer {p:#x} at {at:#x}"));
                None
            }
            None => {
                self.miss(out, field, format!("unreadable at {at:#x}"));
                None
            }
        }
    }

    /// An f32 at `at`, or `None` with a line once.
    fn f32_at(&mut self, m: &Mem, out: &mut Vec<String>, field: &'static str, at: u64) -> Option<f32> {
        let v = m.f32(at);
        if v.is_none() {
            self.miss(out, field, format!("unreadable at {at:#x}"));
        }
        v
    }

    /// The body `*(phys+0x28)` when the physics instance is not packed.
    fn body(&mut self, m: &Mem, out: &mut Vec<String>) -> Option<(u64, u64)> {
        let phys = self.ptr_at(m, out, "physics instance V+0x38", self.veh + VEH_PHYS)?;
        let flags = m.u8(phys + PHYS_FLAGS);
        if flags.map_or(true, |f| f & PHYS_PACKED != 0) {
            let why = flags.map_or(format!("unreadable at {:#x}", phys + PHYS_FLAGS), |f| format!("packed, flags {f:#x}"));
            self.miss(out, "physics body phys+0x28", why);
            return None;
        }
        let body = self.ptr_at(m, out, "physics body phys+0x28", phys + PHYS_BODY)?;
        Some((phys, body))
    }

    /// Once per vehicle: D, the lock, H, the counts, the physics pointers, the steering processor, the mass scan.
    fn entry(&mut self, m: &Mem, base: u64, d: &Drivetrain, out: &mut Vec<String>) {
        let (veh, s) = (self.veh, d.sim);
        let mut line = format!(
            "research: vehicle {veh:#x} handle {:#x}: S={s:#x} O={:#x} G={:#x}{}",
            self.handle,
            d.comp,
            d.gearbox,
            if d.electric { " (electric)" } else { "" }
        );
        let dd = self.ptr_at(m, out, "D (S+0x48)", s + SIM_D);
        if let Some(dd) = dd {
            let lock = self.f32_at(m, out, "steering lock D+0x08", dd + D_LOCK);
            line.push_str(&format!(" D={dd:#x}"));
            if let Some(l) = lock {
                line.push_str(&format!(" lock D+0x08={l:.4} ({:.1} deg, {})", deg(l), lock_unit(l)));
            }
            for off in D_EXTRA {
                line.push_str(&format!(" D+{off:#x}={}", opt(m.f32(dd + off), 4)));
            }
            line.push_str(&format!(
                " flags D+0x208={}",
                m.u32(dd + D_FLAGS).map_or("?".to_owned(), |f| format!("{f:#x}"))
            ));
        }
        let h = d.handling;
        line.push_str(&format!(" H={h:#x} (same as D: {})", if dd == Some(h) { "yes" } else { "no" }));
        let gears = |v: Option<String>| v.unwrap_or_else(|| "?".to_owned());
        line.push_str(&format!(
            " gears G+0xd4={} H+0xc0={}",
            gears(m.u32(d.gearbox + GB_GEARS).map(|n| n.to_string())),
            gears(m.u16(h + H_GEARS).map(|n| n.to_string()))
        ));
        line.push_str(&format!(
            " wheels O+0x94={} S+0x74={}",
            gears(m.u32(d.comp + O_WHEEL_COUNT).map(|n| n.to_string())),
            gears(m.u32(s + SIM_WHEEL_COUNT).map(|n| (n as i32).to_string()))
        ));
        let phys = self.ptr_at(m, out, "physics instance V+0x38", veh + VEH_PHYS);
        let mut body = None;
        if let Some(phys) = phys {
            let flags = m.u8(phys + PHYS_FLAGS);
            body = m.u64(phys + PHYS_BODY).filter(|&b| ptr_ok(b));
            line.push_str(&format!(
                " phys={phys:#x} flags+0x1a={} body+0x28={}",
                flags.map_or("?".to_owned(), |f| format!("{f:#x}")),
                body.map_or("none".to_owned(), |b| format!("{b:#x}"))
            ));
        }
        out.push(line);
        self.steering_processor(m, base, out);
        for (region, at) in [("D", dd), ("H", Some(h)), ("phys", phys), ("phys+0x28", body)] {
            if let Some(at) = at {
                let (found, unreadable) = scan_region(m, at);
                out.push(mass_line(region, at, &found, &unreadable));
            }
        }
    }

    /// The steering processor, kept while its vtable still reads the same, else looked for in comp 0x0c's list.
    fn steering_processor(&mut self, m: &Mem, base: u64, out: &mut Vec<String>) -> Option<u64> {
        let vtable = base + STEER_PROC_VTABLE_RVA;
        if self.proc_ != 0 && m.u64(self.proc_) == Some(vtable) {
            return Some(self.proc_);
        }
        self.proc_ = 0;
        let Some((c0c, size)) = veh_comp(m, base, self.handle, VEH_COMP_CONTROLS) else {
            self.miss(out, "steering processor", "no vehicle component 0x0c".to_owned());
            return None;
        };
        let mut tried = Vec::new();
        // As the research reads it: the list is `*(C0C+0xe0)`; failing that, a list stored inline at C0C+0xe0.
        let mut layouts = Vec::new();
        match m.u64(c0c + CONTROLS_PROCESSORS) {
            Some(l) if ptr_ok(l) => layouts.push((l, "*(C0C+0xe0)")),
            v => tried.push(format!("*(C0C+0xe0) = {}", v.map_or("unreadable".to_owned(), |v| format!("{v:#x}")))),
        }
        if size >= CONTROLS_PROCESSORS + LIST_ENTRIES {
            layouts.push((c0c + CONTROLS_PROCESSORS, "inline at C0C+0xe0"));
        }
        for (list, how) in layouts {
            match find_processor(m, list, vtable) {
                ProcSearch::Found { proc_, index, count } => {
                    self.proc_ = proc_;
                    if self.told_proc != proc_ {
                        self.told_proc = proc_;
                        let tuning: Vec<String> =
                            PROC_TUNING.iter().map(|&o| format!("P+{o:#x}={}", opt(m.f32(proc_ + o), 3))).collect();
                        out.push(format!(
                            "research: steering processor P={proc_:#x} (entry {index} of {count}, list {list:#x} \
                             {how}, comp 0x0c at {c0c:#x}): P+0xe4={} {}",
                            opt(m.f32(proc_ + PROC_FACTOR), 3),
                            tuning.join(" ")
                        ));
                    }
                    return Some(proc_);
                }
                other => tried.push(format!("{how} {list:#x}: {}", other.describe(base))),
            }
        }
        self.miss(out, "steering processor", tried.join("; "));
        None
    }

    /// Every 250 ms: steering, desired, lock × steering, the steered wheels' angles, P+0xe4, the velocities.
    fn periodic(&mut self, m: &Mem, base: u64, d: &Drivetrain, matrix_kmh: Option<f32>, out: &mut Vec<String>) {
        let s = d.sim;
        let steer = self.f32_at(m, out, "steering Y+0x1b8", s + SIM_STEER);
        let desired = self.f32_at(m, out, "desired steering Y+0x1bc", s + SIM_DESIRED);
        let lock = m.u64(s + SIM_D).filter(|&p| ptr_ok(p)).and_then(|dd| m.f32(dd + D_LOCK));
        let expected = lock.zip(steer).map(|(l, st)| deg(l * st));
        // The wheels: the steered ones (W+0x1198 & 8), at most 4.
        let mut wheels = Vec::new();
        match m.u32(s + SIM_WHEEL_COUNT).map(|n| n as i32) {
            Some(n) if (1..=MAX_WHEELS).contains(&n) => {
                for i in 0..n as u64 {
                    let Some(w) = self.ptr_at(m, out, "wheel pointer S+0x2f8", s + SIM_WHEELS + 8 * i) else {
                        continue;
                    };
                    if m.u8(w + W_FLAGS).is_some_and(|f| f & W_STEERED != 0) && wheels.len() < LOGGED_WHEELS {
                        wheels.push(format!("{i}:{}", opt(m.f32(w + W_ANGLE).map(deg), 1)));
                    }
                }
            }
            n => self.miss(out, "wheels", format!("count S+0x74 = {}", n.map_or("unreadable".to_owned(), |n| n.to_string()))),
        }
        let factor = self.steering_processor(m, base, out).and_then(|p| m.f32(p + PROC_FACTOR));
        let mut vel = "v=?".to_owned();
        if let Some((_, body)) = self.body(m, out) {
            let v: Option<Vec<f32>> = (0..3).map(|k| m.f32(body + BODY_LINEAR + 4 * k)).collect();
            let w = m.f32(body + BODY_ANGULAR + 8);
            if let Some(&[x, y, z]) = v.as_deref() {
                let len = (x * x + y * y + z * z).sqrt();
                vel = format!(
                    "|v|={len:.2} m/s ({:.1} km/h{})",
                    len * 3.6,
                    if len.is_finite() && len <= MAX_SPEED_MS { "" } else { ", implausible" }
                );
            }
            vel.push_str(&format!(" wz={} rad/s", opt(w, 3)));
        }
        // The same moment for the offline CSV (next to the log, on the log's clock).
        let row = cmd_row(wheel_core::log::ms(), CMD.load(Relaxed), desired, steer);
        crate::autodrive_scan::csv_rows(std::slice::from_ref(&row));
        out.push(format!(
            "research: steer={} desired={} {} lock*steer={} deg {} {} wheels(deg)=[{}] P+0xe4={} {vel} matrix={} km/h {} {}",
            opt(steer, 3),
            opt(desired, 3),
            cmd_text(CMD.load(Relaxed)),
            opt(expected, 1),
            crate::steering::research_text(lock),
            crate::autodrive::research_text(),
            if wheels.is_empty() { "none steered".to_owned() } else { wheels.join(" ") },
            factor.map_or("?".to_owned(), |f| format!("{f:.3}")),
            opt(matrix_kmh, 1),
            crate::tyres::research_feel_text(),
            crate::wheel_anim::research_text()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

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

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    #[test]
    fn the_mass_scan_keeps_finite_floats_in_range_with_their_offsets() {
        let bytes = floats(&[1.0, 500.0, 1450.5, f32::NAN, f32::INFINITY, 40_000.0, 40_001.0, 499.9, -1500.0, 9000.0]);
        assert_eq!(
            mass_candidates(&bytes, 0x100),
            vec![(0x104, 500.0), (0x108, 1450.5), (0x114, 40_000.0), (0x124, 9000.0)]
        );
        assert!(mass_candidates(&[0, 0, 0x96], 0).is_empty(), "a partial float is not read");
    }

    #[test]
    fn a_mass_line_lists_offsets_caps_at_64_and_names_unreadable_chunks() {
        let line = mass_line("D", 0x1000, &[(0x10, 1500.0), (0x3c, 8000.25)], &[]);
        assert_eq!(line, "research: mass scan D 0x1000: +0x10=1500.00 +0x3c=8000.25");
        assert_eq!(
            mass_line("H", 0x2000, &[], &[0x200, 0x300]),
            "research: mass scan H 0x2000: (none in 500..40000) [unreadable: +0x200 +0x300]"
        );
        let many: Vec<(u64, f32)> = (0..70).map(|i| (i * 4, 1000.0)).collect();
        let line = mass_line("phys", 0x3000, &many, &[]);
        assert_eq!(line.matches('=').count(), 64);
        assert!(line.ends_with("(+6 more, capped at 64)"), "{line}");
    }

    #[test]
    fn the_scan_reads_each_chunk_and_skips_the_unreadable_ones() {
        let mut f = Fake::default();
        let base = 0x10_0000;
        f.put(base, &[0; 0x400]);
        f.put(base + 0x8, &1600.0f32.to_le_bytes());
        f.put(base + 0x3fc, &12_000.0f32.to_le_bytes());
        // Chunk +0x100 unreadable (one byte missing).
        f.0.remove(&(base + 0x180));
        let read = |at, len| f.read(at, len);
        let (found, unreadable) = scan_region(&Mem(&read), base);
        assert_eq!(found, vec![(0x8, 1600.0), (0x3fc, 12_000.0)]);
        assert_eq!(unreadable, vec![0x100]);
    }

    #[test]
    fn the_commanded_inputs_round_trip_normalised() {
        assert_eq!(cmd_text(pack_cmd(None)), "cmd_steer=? cmd_gas=? cmd_brake=?");
        assert_eq!(cmd_text(pack_cmd(Some((16384, 0, 255)))), "cmd_steer=+0.500 cmd_gas=1.00 cmd_brake=0.00");
        assert_eq!(cmd_text(pack_cmd(Some((-32768, 128, 0)))), "cmd_steer=-1.000 cmd_gas=0.00 cmd_brake=0.50");
        assert_eq!(cmd_text(pack_cmd(Some((0, 0, 0)))), "cmd_steer=+0.000 cmd_gas=0.00 cmd_brake=0.00");
        assert_eq!(cmd_text(pack_cmd(Some((32767, 255, 255)))), "cmd_steer=+1.000 cmd_gas=1.00 cmd_brake=1.00");
        set_commanded(Some((-16384, 0, 0)));
        assert_eq!(cmd_text(CMD.load(Relaxed)), "cmd_steer=-0.500 cmd_gas=0.00 cmd_brake=0.00");
        set_commanded(None);
    }

    #[test]
    fn the_cmd_csv_row_has_every_field_and_leaves_missing_ones_empty() {
        assert_eq!(
            cmd_row(1234, pack_cmd(Some((16384, 0, 255))), Some(0.25), Some(-0.125)),
            "#cmd,1234,0.5000,1.000,0.000,0.2500,-0.1250"
        );
        assert_eq!(cmd_row(5, pack_cmd(None), None, Some(1.0)), "#cmd,5,,,,,1.0000");
        assert_eq!(cmd_row(7, pack_cmd(Some((-32768, 128, 0))), None, None), "#cmd,7,-1.0000,0.000,0.502,,");
    }

    #[test]
    fn degrees_and_the_lock_unit() {
        assert!((deg(std::f32::consts::PI) - 180.0).abs() < 1e-4);
        assert!((deg(0.7) - 40.107).abs() < 1e-2);
        assert_eq!(lock_unit(0.7), "radians, plausible");
        assert_eq!(lock_unit(40.0), "looks like degrees");
        assert_eq!(lock_unit(0.0), "out of range");
        assert_eq!(lock_unit(f32::NAN), "out of range");
    }

    const VT: u64 = 0x1_4651_1ec0;

    #[test]
    fn the_processor_walk_finds_the_entry_by_its_vtable() {
        let mut f = Fake::default();
        let list = 0x20_0000;
        f.u32(list + 0x0c, 3);
        for (k, (p, vt)) in [(0x30_0000u64, 0x1_4600_0000u64), (0x30_1000, VT), (0x30_2000, VT)].iter().enumerate() {
            f.u64(list + 0x10 + 8 * k as u64, *p);
            f.u64(*p, *vt);
        }
        let read = |at, len| f.read(at, len);
        assert_eq!(find_processor(&Mem(&read), list, VT), ProcSearch::Found { proc_: 0x30_1000, index: 1, count: 3 });
    }

    #[test]
    fn the_processor_walk_reports_misses_without_reading_past_the_list() {
        let mut f = Fake::default();
        let list = 0x20_0000;
        f.u32(list + 0x0c, 2);
        f.u64(list + 0x10, 0); // a null entry
        f.u64(list + 0x18, 0x30_0000);
        f.u64(0x30_0000, 0x1_4600_0000);
        let read = |at, len| f.read(at, len);
        let m = Mem(&read);
        assert_eq!(find_processor(&m, list, VT), ProcSearch::NotFound { count: 2, vtables: vec![0, 0x1_4600_0000] });
        assert_eq!(find_processor(&m, 0x50_0000, VT), ProcSearch::Unreadable(0x50_000c));
        f.u32(list + 0x0c, 1000);
        let read = |at, len| f.read(at, len);
        assert_eq!(find_processor(&Mem(&read), list, VT), ProcSearch::BadCount(1000));
        f.u32(list + 0x0c, 5);
        let read = |at, len| f.read(at, len);
        assert_eq!(find_processor(&Mem(&read), list, VT), ProcSearch::Unreadable(list + 0x10));
    }

    #[test]
    fn with_unreadable_memory_a_tick_says_why_once_and_nothing_else() {
        let f = Fake::default();
        let read = |at, len| f.read(at, len);
        let m = Mem(&read);
        let mut r = Research::default();
        let lines = r.tick(&m, 0x1_4000_0000, 0x4000_0000, 0x0004_0007, true, 0, None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("research: drivetrain skipped for this vehicle"), "{lines:?}");
        assert!(r.tick(&m, 0x1_4000_0000, 0x4000_0000, 0x0004_0007, true, 300, None).is_empty(), "told once");
        assert!(r.tick(&m, 0x1_4000_0000, 0, 0, false, 600, None).is_empty(), "on foot: nothing");
        let again = r.tick(&m, 0x1_4000_0000, 0x4000_0000, 0x0004_0007, true, 900, None);
        assert_eq!(again.len(), 1, "a new entry tells again");
        assert!(r.tick(&m, 0x1_4000_0000, 0x5000_0000, 0x0004_0008, false, 900, None).is_empty(), "not linked");
    }
}
