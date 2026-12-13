//! Gearbox for GTA VI (Xbox Series build 1.0.2.1), driven by the wheel's gear commands.
//!
//! Adapted from Manual-6 (https://github.com/jackonick/Manual-6) `src/manual_gearbox/mod.rs`, upstream commit
//! b81bb192aa336523c74605e4d77ef92b6b6534c8, by its authors (derived from VIctory's call hooks).
//! License: GPL-3.0-or-later. This program is free software: you can redistribute it and/or modify it under
//! the terms of the GNU General Public License as published by the Free Software Foundation, either version 3
//! of the License, or (at your option) any later version. It is distributed WITHOUT ANY WARRANTY; see LICENSE.
//!
//! Changes from Manual-6: the pad state machine (shift taps, the B+X switch, the clutch button, env vars, the
//! HUD file, `set_in_vehicle`, `set_reading_sink`, the dumps) is gone; [`set_driver`] gives the triggers (for
//! the player-car finder, as `filter_pad` did), a [`GearCommand`] and the clutch. `Automatic` leaves the gear
//! limits alone; `Sequential` is Manual-6's manual mode (its shifts); `Hold(n)` holds one gear (neutral and
//! over-rev refusals through the clutch's drive state). [`player_car`] reports a [`CarState`]. Logging goes to
//! the mod's log file. The image is found by [`crate::image`] (VODKA relocates it).
//!
//! (RVAs from the preferred base 0x140000000; every address is the mapped base + RVA.)
//!
//! The game's gearbox already has a lowest and a highest allowed gear: its
//! update 0x145199c60 (rcx = the gearbox) ends by clamping the gear it wants
//! (`+0xcc`) into `[+0xdc, +0xd8]`, then shifts there with its own clutch,
//! shift time and torque cut, and its rev limiter (0x14519e150) cuts the
//! throttle at the top of a gear. A held gear sets both limits on it for the
//! length of that update (restored on its return), so the car shifts only
//! when told, with the game's own shift.
//!
//! Gearbox fields: `+0x08` handling, `+0x28` ratios (f32 per gear, index
//! `+0xe4` reverse (negative), `+0xe8` first, up to `+0xd4 - 1` top),
//! `+0xc4` engaged gear, `+0xcc` wanted gear, `+0xd8` / `+0xdc` highest /
//! lowest allowed gear. The update's arguments: xmm1 the throttle (0 to 1,
//! the pad's RT a little smoothed), xmm2 / xmm3 the engine's idle and top
//! speed (rad/s: 78.54 = 750 rpm, 628.3 = 6000 rpm), the fifth (stack) the
//! engine's speed now (rad/s).
//!
//! Which gearbox is the player's: the one whose throttle follows the pad's
//! RT. Only that one is touched; every other vehicle drives as before.
//! Gearless (electric) cars go to another function and never reach this hook.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

use wheel_core::log;
use wheel_core::types::{CarState, GearCommand};

#[cfg(windows)]
mod hook;
#[cfg(windows)]
use hook as callhook;
#[cfg(windows)]
use hook::Regs;

pub(crate) const UPDATE: usize = 0x0519_9c60;
/// `push r15; push r14; push r13; push r12`.
pub(crate) const UPDATE_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];

const HANDLING: u64 = 0x08;
/// In the handling data: flags (logged with `car found`, to tell vehicle classes apart) and gear count (u16).
const HANDLING_FLAGS: u64 = 0xf0;
const HANDLING_GEARS: u64 = 0xc0;
const RATIOS: u64 = 0x28;
const ENGAGED: u64 = 0xc4;
const WANTED: u64 = 0xcc;
const GEARS: u64 = 0xd4;
const HIGHEST: u64 = 0xd8;
const LOWEST: u64 = 0xdc;
const REVERSE: u64 = 0xe4;
const FIRST: u64 = 0xe8;
/// The gearbox's drive state (`0x145199b70`, after the update, gives the wheels the engine's torque by it:
/// 0 all, 1 and 2 all unless the byte at +0x6c is set, 3 none, 4 times the clutch at +0x58, others none).
const DRIVE_STATE: u64 = 0x50;
/// The state the clutch (or neutral) puts it in: no torque to the wheels.
const DRIVE_NONE: i32 = 3;

/// A downshift landing above this share of the gear's top revs is refused
/// (a "money shift"); up to it the car lands at or past the top and the
/// game's own limiter and engine braking take it from there.
const OVER_REV: f32 = 1.15;
/// The player's car counts as gone when its gearbox was not seen for this long (ms).
const LOST_MS: u64 = 300;
/// Sequential shifts kept while no car takes them.
const MAX_PENDING: i32 = 8;
/// rad/s to rpm.
const RPM: f32 = 9.549_297;
/// Waiting for the image: poll period, total wait, and how long a header match with other bytes is waited out.
const POLL: std::time::Duration = std::time::Duration::from_millis(50);
const WAIT: std::time::Duration = std::time::Duration::from_secs(600);
const MISMATCH_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

static AFTER: AtomicUsize = AtomicUsize::new(0);
/// The triggers as last given (f32 bits): left, right.
static TRIGGERS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// The player's gearbox, and when it was last updated (ms since start).
static PLAYER: AtomicU64 = AtomicU64::new(0);
static PLAYER_SEEN: AtomicU64 = AtomicU64::new(0);
/// Whether the runtime was last told the car is there (for the `car found` / `car lost` lines).
static PRESENT: AtomicBool = AtomicBool::new(false);
/// The driver's command and what the hook keeps of it.
static DRIVER: Mutex<Driver> = Mutex::new(Driver::new());
/// The player's car as last seen: rpm, top rpm (f32 bits), gear (-1 R, 0 N, 1..).
static CAR_RPM: AtomicU32 = AtomicU32::new(0);
static CAR_TOP: AtomicU32 = AtomicU32::new(0);
static CAR_GEAR: AtomicI32 = AtomicI32::new(0);
/// The last speed estimate (f32 bits) and when it was made (ms).
static SPEED: AtomicU32 = AtomicU32::new(0);
static SPEED_AT: AtomicU64 = AtomicU64::new(0);
/// A gear change was refused since [`player_car`] last looked.
static REFUSED: AtomicBool = AtomicBool::new(false);
/// The gear last logged (`i32::MIN`: none yet).
static LOGGED_GEAR: AtomicI32 = AtomicI32::new(i32::MIN);
/// The drive states the clutch replaced, put back at the next update's entry.
static DRIVE: Mutex<DriveCut> = Mutex::new(DriveCut { saved: None });

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn ms() -> u64 {
    START.elapsed().as_millis() as u64
}

/// `v` into `lo..=hi`, never panicking (`i32::clamp` asserts `lo <= hi`).
fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

/// Called every runtime tick: the triggers the game gets (0..1, for the player-car finder), the gear command and
/// whether the clutch is disengaged.
pub fn set_driver(lt: f32, rt: f32, cmd: GearCommand, clutch_disengaged: bool) {
    TRIGGERS[0].store(lt.to_bits(), Relaxed);
    TRIGGERS[1].store(rt.to_bits(), Relaxed);
    DRIVER.lock().unwrap_or_else(PoisonError::into_inner).command(cmd, clutch_disengaged);
}

/// The player's car, while its gearbox was seen less than 300 ms ago. `refused` is true once per refusal.
pub fn player_car() -> Option<CarState> {
    let now = ms();
    let present = PLAYER.load(Relaxed) != 0 && now.saturating_sub(PLAYER_SEEN.load(Relaxed)) < LOST_MS;
    if !present {
        if PRESENT.swap(false, Relaxed) {
            log::line("car lost");
        }
        return None;
    }
    let speed = decayed(f32::from_bits(SPEED.load(Relaxed)), now.saturating_sub(SPEED_AT.load(Relaxed)));
    Some(CarState {
        rpm: f32::from_bits(CAR_RPM.load(Relaxed)),
        top_rpm: f32::from_bits(CAR_TOP.load(Relaxed)),
        gear: CAR_GEAR.load(Relaxed),
        speed_fraction: speed,
        refused: REFUSED.swap(false, Relaxed),
    })
}

/// The driver's side, as [`set_driver`] gave it and the hook keeps it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Driver {
    cmd: GearCommand,
    clutch: bool,
    /// Sequential shifts asked for and not yet applied: + up, - down.
    pending: i32,
    /// The gear sequential mode holds (gearbox index), -1 for none yet.
    held: i32,
    /// A `Hold(n)` refused as an over-rev: neutral until the command changes.
    refused_hold: Option<i32>,
}

impl Driver {
    const fn new() -> Self {
        Driver { cmd: GearCommand::Automatic, clutch: false, pending: 0, held: -1, refused_hold: None }
    }

    fn command(&mut self, cmd: GearCommand, clutch: bool) {
        if std::mem::discriminant(&cmd) != std::mem::discriminant(&self.cmd) {
            // Another mode: as Manual-6's switch, nothing held or pending.
            self.held = -1;
            self.pending = 0;
        }
        if cmd != self.cmd {
            self.refused_hold = None;
        }
        if let GearCommand::Sequential(step) = cmd {
            self.pending = clamp(self.pending + step.signum(), -MAX_PENDING, MAX_PENDING);
        }
        self.cmd = cmd;
        self.clutch = clutch;
    }

    /// A new player's car: nothing held or pending (Manual-6 did the same).
    fn found(&mut self) {
        self.held = -1;
        self.pending = 0;
    }
}

/// The player's gearbox: the one whose throttle follows the pad's RT. Each
/// update is evidence: a partly pressed trigger the throttle follows is
/// strong (+3), a full or released one it agrees with weak (+1: parked and
/// stopped cars agree with a released trigger, cars on the gas with a full
/// one), any disagreement costs [`NEEDED`]. The player is kept until its own
/// evidence fails, so a moment where every car looks alike (a red light)
/// changes nothing.
struct Finder {
    candidates: Vec<(u64, u32, u64)>,
    player: u64,
}

const NEEDED: u32 = 20;

static FINDER: Mutex<Finder> = Mutex::new(Finder { candidates: Vec::new(), player: 0 });

impl Finder {
    /// `throttle` the update's, `rt` the pad's right trigger, `cut` whether
    /// the game may be holding the throttle shut itself (a shift under way,
    /// the limiter); whether `gearbox` is the player's.
    fn see(&mut self, gearbox: u64, throttle: f32, rt: f32, cut: bool, now: u64) -> bool {
        self.candidates.retain(|c| now.saturating_sub(c.2) < 2000);
        if !self.candidates.iter().any(|c| c.0 == self.player) {
            self.player = 0;
        }
        let gain = if rt > 0.05 && rt < 0.95 {
            if (throttle - rt).abs() < 0.1 { 3 } else { -1 }
        } else if rt <= 0.05 {
            if throttle < 0.05 { 1 } else if throttle > 0.3 { -1 } else { 0 }
        } else if throttle > 0.9 {
            1
        } else {
            -1
        };
        let at = match self.candidates.iter().position(|c| c.0 == gearbox) {
            Some(at) => at,
            None => {
                self.candidates.push((gearbox, 0, now));
                self.candidates.len() - 1
            }
        };
        // A shut throttle under a pressed trigger is the game's doing while it shifts or limits.
        let gain = if gain < 0 && cut && throttle < 0.05 { 0 } else { gain };
        // The player loses its place slowly (a stray update), a stranger at once.
        let cost = if self.player == gearbox { 4 } else { NEEDED };
        let c = &mut self.candidates[at];
        c.2 = now;
        c.1 = match gain {
            g if g > 0 => (c.1 + g as u32).min(NEEDED * 4),
            g if g < 0 => c.1.saturating_sub(cost),
            _ => c.1,
        };
        let score = c.1;
        if self.player == gearbox && score < NEEDED / 2 {
            self.player = 0;
        }
        if self.player == 0 && score >= NEEDED {
            let best = self.candidates.iter().map(|c| c.1).max().unwrap_or(0);
            if score >= best {
                self.player = gearbox;
            }
        }
        self.player == gearbox
    }
}

/// A gearbox as read at the update's entry.
#[derive(Clone, Copy, Debug)]
struct Box_ {
    engaged: i32,
    wanted: i32,
    gears: i32,
    highest: i32,
    lowest: i32,
    reverse: i32,
    first: i32,
}

impl Box_ {
    /// Whether this looks like a gearbox with a reverse-less forward range to pick in.
    fn sane(&self) -> bool {
        self.gears >= 2
            && self.gears <= 16
            && self.first >= 0
            && self.first < self.gears
            && self.engaged >= 0
            && self.engaged < self.gears
            && self.highest < self.gears
            && self.lowest >= 0
            && self.lowest <= self.highest
    }
    fn top(&self) -> i32 {
        self.gears - 1
    }
    /// The engaged gear as a driver counts it: -1 reverse, 0 neutral, 1.. forward.
    fn shown(&self) -> i32 {
        if self.reverse >= 0 && self.engaged == self.reverse {
            -1
        } else if self.engaged < self.first {
            0
        } else {
            self.engaged - self.first + 1
        }
    }
}

/// The gear to hold after the pending shifts: `revs(g)` is the share of
/// gear `g`'s top revs at the present speed (None when unknown).
fn decide(b: &Box_, held: i32, mut pending: i32, revs: impl Fn(i32) -> Option<f32>) -> (i32, i32) {
    let mut gear = if held >= b.first && held <= b.top() { held } else { b.engaged.max(b.first) };
    let mut refused = 0;
    while pending > 0 {
        if gear < b.top() {
            gear += 1;
        }
        pending -= 1;
    }
    while pending < 0 {
        if gear > b.first {
            if revs(gear - 1).is_some_and(|r| r > OVER_REV) {
                refused += 1;
            } else {
                gear -= 1;
            }
        }
        pending += 1;
    }
    (gear, refused)
}

/// The limits to write: the held gear inside what the game itself allows;
/// in first, reverse stays reachable (stopping and backing up as stock).
fn limits(b: &Box_, gear: i32) -> (i32, i32) {
    let gear = clamp(gear, b.lowest.max(b.first), b.highest.max(b.first));
    let lowest = if gear == b.first && b.reverse >= 0 && b.reverse < b.first { b.lowest.min(b.reverse) } else { gear };
    (gear, lowest)
}

/// The gearbox index `Hold(n)` asks for: `-1` the reverse index, `0` neutral (None), `n` the n-th forward gear
/// (clamped to the box's own forward range).
fn hold_index(b: &Box_, n: i32) -> Option<i32> {
    match n {
        0 => None,
        n if n < 0 => (b.reverse >= 0 && b.reverse < b.gears).then_some(b.reverse),
        n => Some(clamp(b.first.saturating_add(n - 1), b.first, b.top())),
    }
}

/// The limits for a held gear: both on it, inside what the game itself allows (mission caps win). Unlike
/// [`limits`], first does not leave reverse reachable: an H-shifter has its own reverse.
fn hold_limits(b: &Box_, gear: i32) -> (i32, i32) {
    let gear = if b.reverse >= 0 && gear == b.reverse {
        clamp(gear, b.lowest, b.highest)
    } else {
        clamp(gear, b.lowest.max(b.first), b.highest.max(b.first))
    };
    (gear, gear)
}

/// The limits in neutral: the engaged gear kept (inside the game's own), so the box does not shift on its own.
fn neutral_limits(b: &Box_) -> (i32, i32) {
    let gear = clamp(b.engaged, b.lowest, b.highest);
    (gear, gear)
}

/// Whether going down to forward gear `g` from the engaged forward gear would over-rev (Manual-6's 115% check).
fn over_revs(b: &Box_, g: i32, revs: &impl Fn(i32) -> Option<f32>) -> bool {
    g >= b.first && b.engaged >= b.first && g < b.engaged && revs(g).is_some_and(|r| r > OVER_REV)
}

/// The share of gear `g`'s top revs at this road speed (the revs scale with the ratio: the wheels turn as fast in
/// either gear); None for a reverse or unknown gear.
fn revs_share(ratios: &[f32], engaged: i32, revs_now: f32, redline: f32, g: i32) -> Option<f32> {
    let now_ratio = *ratios.get(usize::try_from(engaged).ok()?)?;
    let r = *ratios.get(usize::try_from(g).ok()?)?;
    let share = revs_now * r / now_ratio / redline;
    (share.is_finite() && r > 0.0).then_some(share)
}

/// What one update of the player's gearbox gets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Plan {
    /// (highest, lowest) to write for this update; None leaves the game's own.
    limits: Option<(i32, i32)>,
    /// No torque to the wheels after the update (clutch disengaged, or neutral).
    cut: bool,
    /// Neutral (asked for, or an over-rev refused).
    neutral: bool,
    /// A gear change was refused (over-rev) in this update.
    refused: bool,
}

/// The plan for one update of the player's (sane) gearbox.
fn plan(b: &Box_, d: &mut Driver, revs: impl Fn(i32) -> Option<f32>) -> Plan {
    let mut p = Plan { cut: d.clutch, ..Plan::default() };
    match d.cmd {
        GearCommand::Automatic => {}
        GearCommand::Sequential(_) => {
            let pending = std::mem::take(&mut d.pending);
            let (gear, refused) = decide(b, d.held, pending, revs);
            d.held = gear;
            p.refused = refused > 0;
            p.limits = Some(limits(b, gear));
        }
        GearCommand::Hold(n) => {
            let target = if d.refused_hold == Some(n) { None } else { hold_index(b, n) };
            match target {
                Some(g) if over_revs(b, g, &revs) => {
                    d.refused_hold = Some(n);
                    p.refused = true;
                    p.neutral = true;
                }
                Some(g) => {
                    d.held = g;
                    p.limits = Some(hold_limits(b, g));
                }
                None => p.neutral = true,
            }
        }
    }
    if p.neutral {
        // Neutral is the clutch's mechanism: no torque after the update.
        p.cut = true;
        p.limits = Some(neutral_limits(b));
    }
    p
}

/// The game's own drive state, while the clutch (or neutral) replaced it after an update: put back at that
/// gearbox's next entry, so its own logic never sees ours.
#[derive(Debug)]
struct DriveCut {
    saved: Option<(u64, i32)>,
}

impl DriveCut {
    /// At an update's entry: the state to put back in `gb`, if ours replaced it.
    fn entered(&mut self, gb: u64) -> Option<i32> {
        self.saved.take_if(|s| s.0 == gb).map(|s| s.1)
    }

    /// At an update's return, with `gb`'s own drive state: the state to write instead, if `cut`.
    fn returned(&mut self, gb: u64, own: i32, cut: bool) -> Option<i32> {
        if !cut || !(0..=4).contains(&own) {
            return None;
        }
        self.saved = Some((gb, own));
        Some(DRIVE_NONE)
    }
}

/// `(engine_speed / ratio[engaged]) / (top_speed / ratio[top gear])`, clamped 0..1: the road speed as a share of
/// the car's top speed. None when the numbers do not make sense.
fn speed_fraction(revs_now: f32, redline: f32, ratio_engaged: f32, ratio_top: f32) -> Option<f32> {
    // Reverse has a negative ratio: its speed counts the same.
    let (engaged, top) = (ratio_engaged.abs(), ratio_top.abs());
    if !(revs_now.is_finite() && redline > 0.0 && engaged > 0.0 && top > 0.0) {
        return None;
    }
    let f = (revs_now / engaged) / (redline / top);
    f.is_finite().then(|| f.clamp(0.0, 1.0))
}

/// The last speed estimate, `elapsed_ms` later: 10% less per second.
fn decayed(last: f32, elapsed_ms: u64) -> f32 {
    let f = last * 0.9f32.powf(elapsed_ms as f32 / 1000.0);
    if f.is_finite() { f.clamp(0.0, 1.0) } else { 0.0 }
}

fn gear_name(gear: i32) -> String {
    match gear {
        -1 => "R".to_owned(),
        0 => "N".to_owned(),
        g => g.to_string(),
    }
}

/// An update under way on this thread: the return address, the gearbox, the limits before we wrote them (if we
/// did), and whether the drive goes out when it returns.
#[cfg(windows)]
struct UnderWay {
    ret: u64,
    gb: u64,
    limits: Option<(i32, i32)>,
    cut: bool,
}

#[cfg(windows)]
thread_local! {
    static UNDER_WAY: std::cell::RefCell<Vec<UnderWay>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// # Safety
/// `at + off` is readable for a `T` (a live gearbox, the update's own argument).
#[cfg(windows)]
unsafe fn rd<T: Copy>(at: u64, off: u64) -> T {
    // SAFETY: the caller's promise.
    unsafe { ((at + off) as *const T).read_unaligned() }
}

/// # Safety
/// As [`rd`], during the update.
#[cfg(windows)]
unsafe fn wr<T: Copy>(at: u64, off: u64, v: T) {
    // SAFETY: the caller's promise.
    unsafe { ((at + off) as *mut T).write_unaligned(v) }
}

fn pointer_ok(at: u64) -> bool {
    at >= 0x1_0000 && at >> 47 == 0 && at & 7 == 0
}

/// Reads a `T` at `at` if it is readable.
#[cfg(windows)]
fn checked<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: only read once VirtualQuery says the bytes are committed and readable.
    (pointer_ok(at & !7) && crate::image::readable(at as usize, std::mem::size_of::<T>()))
        .then(|| unsafe { (at as *const T).read_unaligned() })
}

/// The `car found` line: the gearbox, its gears, and the handling flags (to tell vehicle classes apart).
#[cfg(windows)]
fn log_found(gb: u64, b: &Box_) {
    let handling: Option<u64> = checked(gb + HANDLING);
    let flags: Option<u32> = handling.filter(|h| pointer_ok(*h)).and_then(|h| checked(h + HANDLING_FLAGS));
    let count: Option<u16> = handling.filter(|h| pointer_ok(*h)).and_then(|h| checked(h + HANDLING_GEARS));
    log::line(format!(
        "car found: gearbox {gb:#x}, {} gear indices (reverse {}, first {}, allowed {}..={}), handling {} flags {} gear count {}",
        b.gears,
        b.reverse,
        b.first,
        b.lowest,
        b.highest,
        handling.map_or("?".to_owned(), |h| format!("{h:#x}")),
        flags.map_or("?".to_owned(), |f| format!("{f:#010x}")),
        count.map_or("?".to_owned(), |c| c.to_string()),
    ));
}

#[cfg(windows)]
unsafe extern "C" fn update_entered(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers, during this call.
    let regs = unsafe { &mut *regs };
    let gb = regs.rcx;
    if !pointer_ok(gb) {
        return;
    }
    // The drive state the clutch replaced after the last update: the game's own back first.
    let own = DRIVE.lock().unwrap_or_else(PoisonError::into_inner).entered(gb);
    if let Some(state) = own {
        // SAFETY: the gearbox the title is about to update.
        unsafe { wr(gb, DRIVE_STATE, state) };
    }
    // SAFETY: the update's float arguments as the thunk saved them; the fifth
    // argument on the caller's stack, above the return address (`ret` is that slot).
    let (throttle, idle, redline, revs_now) = unsafe {
        (
            callhook::saved_xmm_f32(regs, 1),
            callhook::saved_xmm_f32(regs, 2),
            callhook::saved_xmm_f32(regs, 3),
            ((&raw const regs.ret as u64 + 0x28) as *const f32).read_unaligned(),
        )
    };
    // SAFETY: the gearbox the title is about to update.
    let b = unsafe {
        Box_ {
            engaged: rd(gb, ENGAGED),
            wanted: rd(gb, WANTED),
            gears: rd(gb, GEARS),
            highest: rd(gb, HIGHEST),
            lowest: rd(gb, LOWEST),
            reverse: rd(gb, REVERSE),
            first: rd(gb, FIRST),
        }
    };
    let now = ms();
    let rt = f32::from_bits(TRIGGERS[1].load(Relaxed));
    let shut = b.engaged != b.wanted || (redline > 0.0 && revs_now >= 0.95 * redline);
    if !FINDER.lock().unwrap_or_else(PoisonError::into_inner).see(gb, throttle, rt, shut, now) {
        return;
    }
    let found = PLAYER.swap(gb, Relaxed) != gb || now.saturating_sub(PLAYER_SEEN.load(Relaxed)) >= LOST_MS;
    let fresh = !PRESENT.swap(true, Relaxed);
    PLAYER_SEEN.store(now, Relaxed);
    if found || fresh {
        DRIVER.lock().unwrap_or_else(PoisonError::into_inner).found();
        LOGGED_GEAR.store(i32::MIN, Relaxed);
        SPEED.store(0f32.to_bits(), Relaxed);
        SPEED_AT.store(now, Relaxed);
        log_found(gb, &b);
    }
    if !b.sane() {
        return;
    }
    // SAFETY: the gearbox the title is updating.
    let table: u64 = unsafe { rd(gb, RATIOS) };
    if !pointer_ok(table & !7) {
        return;
    }
    let gears = b.gears as usize;
    let mut ratios = [0f32; 16];
    for (g, r) in ratios.iter_mut().enumerate().take(gears) {
        // SAFETY: the ratio table of a sane gearbox has `gears` (at most 16) entries.
        *r = unsafe { ((table + 4 * g as u64) as *const f32).read_unaligned() };
    }
    let ratios = &ratios[..gears];
    // Only when the numbers look like an engine turning in a forward gear.
    let now_ratio = ratios.get(b.engaged as usize).copied().unwrap_or(0.0);
    let trusted = now_ratio > 0.0 && redline > idle && idle > 0.0 && revs_now >= 0.0 && revs_now <= 1.5 * redline;
    let p = {
        let mut d = DRIVER.lock().unwrap_or_else(PoisonError::into_inner);
        plan(&b, &mut d, |g| if trusted { revs_share(ratios, b.engaged, revs_now, redline, g) } else { None })
    };
    // The car's state for the runtime.
    let gear = if p.neutral { 0 } else { b.shown() };
    CAR_RPM.store((revs_now * RPM).max(0.0).to_bits(), Relaxed);
    CAR_TOP.store((redline * RPM).max(0.0).to_bits(), Relaxed);
    CAR_GEAR.store(gear, Relaxed);
    if LOGGED_GEAR.swap(gear, Relaxed) != gear {
        log::line(format!("gear {}", gear_name(gear)));
    }
    if p.refused {
        REFUSED.store(true, Relaxed);
        log::line("refused: that gear would over-rev");
    }
    // Engaged in a gear (forward or reverse), not shifting, drive in: the revs give the road speed.
    let in_gear = b.engaged >= b.first || (b.reverse >= 0 && b.engaged == b.reverse);
    if in_gear && b.engaged == b.wanted && !p.cut {
        let top = ratios.last().copied().unwrap_or(0.0);
        if let Some(f) = speed_fraction(revs_now, redline, now_ratio, top) {
            SPEED.store(f.to_bits(), Relaxed);
            SPEED_AT.store(now, Relaxed);
        }
    }
    if p.limits.is_none() && !p.cut {
        return;
    }
    UNDER_WAY.with(|u| {
        u.borrow_mut().push(UnderWay { ret: regs.ret, gb, limits: p.limits.map(|_| (b.highest, b.lowest)), cut: p.cut })
    });
    if let Some((highest, lowest)) = p.limits {
        // SAFETY: the player's gearbox during its update; restored on return.
        unsafe {
            wr(gb, HIGHEST, highest);
            wr(gb, LOWEST, lowest);
        }
    }
    regs.ret = AFTER.load(Relaxed) as u64;
}

#[cfg(windows)]
unsafe extern "C" fn update_returned(_rax: u64, slot: *mut u64) {
    let Some(u) = UNDER_WAY.with(|u| u.borrow_mut().pop()) else {
        // Every taken return was pushed: cannot happen (and there is nowhere to return to).
        std::process::abort();
    };
    // SAFETY: the stub's slot; the gearbox the update just finished with.
    unsafe {
        *slot = u.ret;
        if let Some((highest, lowest)) = u.limits {
            wr(u.gb, HIGHEST, highest);
            wr(u.gb, LOWEST, lowest);
        }
        // The clutch disengaged or neutral: no torque to the wheels for the rest of this step (the drivetrain
        // after the update reads the drive state); the game's own state goes back at the next update's entry.
        if u.cut {
            let own: i32 = rd(u.gb, DRIVE_STATE);
            let ours = DRIVE.lock().unwrap_or_else(PoisonError::into_inner).returned(u.gb, own, true);
            if let Some(state) = ours {
                wr(u.gb, DRIVE_STATE, state);
            }
        }
    }
}

/// Waits (polling every 50 ms, up to 10 minutes) for the title image with the gearbox prologue, then hooks the
/// gearbox update. Call from a background thread. On timeout or other bytes: logs, returns `Err`, changes nothing.
///
/// # Safety
/// Patches the title's code: call once, from our own thread.
#[cfg(windows)]
pub unsafe fn install() -> Result<(), String> {
    use crate::image::{find, Found};
    let fail = |msg: String| {
        log::line(&msg);
        Err(msg)
    };
    let started = Instant::now();
    let mut mismatch_since: Option<Instant> = None;
    let base = loop {
        match find() {
            Found::Image(base) => break base,
            Found::Mismatch(base, bytes) => {
                if mismatch_since.get_or_insert_with(Instant::now).elapsed() >= MISMATCH_WAIT {
                    return fail(format!(
                        "gearbox not hooked: image at {base:#x} has {bytes:02x?} at base+{UPDATE:#x}, expected {UPDATE_PROLOGUE:02x?} (another build?)"
                    ));
                }
            }
            Found::Nothing => mismatch_since = None,
        }
        if started.elapsed() >= WAIT {
            return fail("gearbox not hooked: no 1.0.2.1 title image after 10 minutes".to_owned());
        }
        std::thread::sleep(POLL);
    };
    let stub = match callhook::after_stub(update_returned) {
        Ok(stub) => stub,
        Err(e) => return fail(format!("gearbox not hooked: no return stub ({e})")),
    };
    AFTER.store(stub, Relaxed);
    // SAFETY: the image's code, its prologue just checked (`hook_entry` checks it again).
    if let Err(e) = unsafe { callhook::hook_entry(base + UPDATE, &UPDATE_PROLOGUE, update_entered) } {
        return fail(format!("gearbox not hooked: {e}"));
    }
    log::line(format!("gearbox hooked at base+{UPDATE:#x} (base {base:#x})"));
    log::line("electric (gearless) cars never reach the gearbox hook: no car found in them, so no wheel (phase 1 limit)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gearbox() -> Box_ {
        // Reverse at 0, first at 1, six forward gears (0..=6).
        Box_ { engaged: 2, wanted: 2, gears: 7, highest: 6, lowest: 0, reverse: 0, first: 1 }
    }

    #[test]
    fn shifts_stay_in_the_forward_range_and_refuse_over_rev() {
        let b = gearbox();
        let free = |_| Some(0.5);
        assert_eq!(decide(&b, -1, 1, free), (3, 0));
        assert_eq!(decide(&b, 6, 2, free), (6, 0));
        assert_eq!(decide(&b, 1, -3, free), (1, 0));
        // Down from 4 to 3 would land at 1.2 of 3rd's top revs: refused.
        assert_eq!(decide(&b, 4, -1, |g| Some(if g == 3 { 1.2 } else { 0.6 })), (4, 1));
        // Unknown revs: allowed.
        assert_eq!(decide(&b, 4, -1, |_| None), (3, 0));
        // In reverse (engaged 0), held unknown: starts from first.
        let mut r = b;
        r.engaged = 0;
        assert_eq!(decide(&r, -1, 0, free), (1, 0));
    }

    #[test]
    fn limits_keep_reverse_in_first_and_respect_the_games_own() {
        let b = gearbox();
        assert_eq!(limits(&b, 3), (3, 3));
        assert_eq!(limits(&b, 1), (1, 0));
        let mut capped = b;
        capped.highest = 2; // a mission caps the car at second
        assert_eq!(limits(&capped, 5), (2, 2));
        let mut no_reverse = b;
        no_reverse.reverse = -1;
        assert_eq!(limits(&no_reverse, 1), (1, 1));
    }

    fn finder() -> Finder {
        Finder { candidates: Vec::new(), player: 0 }
    }

    #[test]
    fn the_player_is_the_car_following_a_partly_pressed_trigger() {
        let mut f = finder();
        let mut player = false;
        for i in 0..NEEDED {
            let t = 0.3 + i as f32 * 0.01;
            // Smoothed: a little behind the trigger (seen 0.953 for 0.941, 0.773 for 0.796).
            player = f.see(0x1000, t - 0.03, t, false, u64::from(i));
            assert!(!f.see(0x2000, 1.0, t, false, u64::from(i)), "an AI car at full throttle");
        }
        assert!(player);
        // The throttle stops following: no longer.
        for i in 0..20 {
            player = f.see(0x1000, 0.9, 0.4, false, 200 + i);
        }
        assert!(!player);
    }

    #[test]
    fn floored_and_released_find_the_player_and_a_red_light_keeps_it() {
        let mut f = finder();
        let (me, parked, ai) = (0x1000, 0x2000, 0x3000);
        let mut t = 0;
        let mut tick = |f: &mut Finder, rt: f32, mine: f32, theirs: f32| {
            t += 1;
            let r = (f.see(me, mine, rt, false, t), f.see(parked, 0.0, rt, false, t), f.see(ai, theirs, rt, false, t));
            r
        };
        // Floored, AI also on the gas: the parked car drops out; nobody is sure yet.
        for _ in 0..10 {
            tick(&mut f, 1.0, 1.0, 1.0);
        }
        // Released, AI keeps going: it drops out too.
        for _ in 0..30 {
            tick(&mut f, 0.0, 0.0, 1.0);
        }
        assert_eq!(tick(&mut f, 0.0, 0.0, 1.0), (true, false, false));
        // A red light: everyone at rest, for a long time. Still the player.
        for _ in 0..200 {
            tick(&mut f, 0.0, 0.0, 0.0);
        }
        assert_eq!(tick(&mut f, 1.0, 1.0, 0.0), (true, false, false));
    }

    #[test]
    fn a_shift_or_the_limiter_shutting_the_throttle_keeps_the_player() {
        let mut f = finder();
        for i in 0..NEEDED {
            f.see(0x1000, 0.5, 0.5, false, u64::from(i));
        }
        // Floored, but the game holds the throttle shut while it shifts: no loss.
        for i in 0..50 {
            assert!(f.see(0x1000, 0.0, 1.0, true, 100 + i));
        }
        // An AI car at full throttle all along never takes over.
        for i in 0..200 {
            assert!(!f.see(0x2000, 1.0, 1.0, false, 200 + i));
            assert!(f.see(0x1000, 1.0, 1.0, false, 200 + i));
        }
    }

    #[test]
    fn hold_maps_to_gear_index() {
        // Box: reverse 0, first 1, top 6.
        let b = gearbox();
        assert_eq!(hold_index(&b, 3), Some(3));
        assert_eq!(hold_index(&b, -1), Some(0));
        assert_eq!(hold_index(&b, 9), Some(6), "clamped to the top gear");
        assert_eq!(hold_index(&b, 1), Some(1));
        assert_eq!(hold_index(&b, 0), None, "neutral");
        // Held gears are clamped to the game's own limits (mission caps win) and lock both limits.
        let mut d = Driver::new();
        d.command(GearCommand::Hold(3), false);
        assert_eq!(plan(&b, &mut d, |_| Some(0.5)).limits, Some((3, 3)));
        let mut capped = b;
        capped.highest = 2;
        assert_eq!(plan(&capped, &mut d, |_| Some(0.5)).limits, Some((2, 2)));
        d.command(GearCommand::Hold(-1), false);
        assert_eq!(plan(&b, &mut d, |_| None).limits, Some((0, 0)));
        // Automatic: no clamping.
        d.command(GearCommand::Automatic, false);
        assert_eq!(plan(&b, &mut d, |_| None), Plan::default());
    }

    #[test]
    fn over_rev_hold_goes_neutral_and_flags() {
        // Engine at 90% of top in 4th; first's ratio is 3x fourth's.
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        let ratios = [-3.0, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];
        let redline = 628.3;
        let revs = |g| revs_share(&ratios, 4, 0.9 * redline, redline, g);
        let mut d = Driver::new();
        d.command(GearCommand::Hold(1), false);
        let p = plan(&b, &mut d, revs);
        assert!(p.neutral && p.cut && p.refused, "{p:?}");
        assert_eq!(p.limits, Some((4, 4)), "neutral keeps the engaged gear");
        // Same command: still neutral, refused only once.
        d.command(GearCommand::Hold(1), false);
        let p = plan(&b, &mut d, revs);
        assert!(p.neutral && p.cut && !p.refused, "{p:?}");
        // The command changes to a gear that fits: engaged.
        d.command(GearCommand::Hold(4), false);
        let p = plan(&b, &mut d, revs);
        assert!(!p.neutral && !p.cut && !p.refused, "{p:?}");
        assert_eq!(p.limits, Some((4, 4)));
    }

    #[test]
    fn neutral_hold_uses_clutch_drive_state() {
        let b = gearbox();
        let mut d = Driver::new();
        d.command(GearCommand::Hold(0), false);
        let p = plan(&b, &mut d, |_| Some(0.5));
        assert!(p.neutral && p.cut, "{p:?}");
        // The gearbox's drive state, the game's own being 1.
        let (gb, other) = (0x7000_0000u64, 0x7000_1000u64);
        let mut state = 1;
        let mut cut = DriveCut { saved: None };
        // After the update returns: 3, no torque.
        if let Some(s) = cut.returned(gb, state, p.cut) {
            state = s;
        }
        assert_eq!(state, DRIVE_NONE);
        // Another gearbox's entry changes nothing; this one's puts the game's own back.
        assert_eq!(cut.entered(other), None);
        if let Some(s) = cut.entered(gb) {
            state = s;
        }
        assert_eq!(state, 1);
        assert_eq!(cut.entered(gb), None, "restored once");
        // Clutch engaged and a gear held: nothing written.
        d.command(GearCommand::Hold(2), false);
        let p = plan(&b, &mut d, |_| Some(0.5));
        assert!(!p.cut);
        assert_eq!(cut.returned(gb, state, p.cut), None);
        // Clutch disengaged in a gear: the same mechanism.
        d.command(GearCommand::Hold(2), true);
        let p = plan(&b, &mut d, |_| Some(0.5));
        assert!(p.cut && !p.neutral);
        assert_eq!(cut.returned(gb, 0, p.cut), Some(DRIVE_NONE));
        assert_eq!(cut.entered(gb), Some(0));
    }

    #[test]
    fn speed_fraction_estimate() {
        let top = 628.3;
        let full = speed_fraction(top, top, 1.0, 1.0).expect("valid");
        assert!((full - 1.0).abs() < 1e-6, "{full}");
        let third = speed_fraction(top / 2.0, top, 2.0, 1.0).expect("valid");
        assert!((third - 0.25).abs() < 1e-6, "{third}");
        assert_eq!(speed_fraction(top, 0.0, 1.0, 1.0), None);
        assert_eq!(speed_fraction(top, top, 0.0, 1.0), None);
        // Over the top: clamped.
        assert_eq!(speed_fraction(2.0 * top, top, 1.0, 1.0), Some(1.0));
        // Not engaged: decays 10% a second from the last value.
        assert!((decayed(0.5, 1000) - 0.45).abs() < 1e-6);
        assert_eq!(decayed(0.5, 0), 0.5);
    }
}
