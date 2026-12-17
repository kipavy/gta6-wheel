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
//! Which gearbox is the player's: only while the player is the seated driver
//! of a car or a quad ([`crate::player`], memory reads after VODKA), exactly
//! the one the vehicle links to (its ECS component 0x32 → drivetrain → gearbox,
//! walked and checked by the poller: [`crate::player::player_gearbox`]); it is
//! commanded from its first update, and no other gearbox ever is. Without a
//! link (another build, a chain that does not check out) the one whose throttle
//! follows the pad's RT (see [`Finder`]). Only that one is touched; every
//! other vehicle drives as before. Gearless (electric) cars go to another
//! function and never reach this hook.
//!
//! The link's first minute is measured (`link stats`, see [`link`]): the
//! title also runs the drivetrain on stack copies (prediction sims, 0x145190540
//! and 0x1424fa420); if one ever updated the real gearbox, it would update about
//! twice as often as the others. Each update's own work is safe to repeat: the
//! drive state and the gear limits always go back to the game's (a second
//! update of the same gearbox, even one starting before the first returns, never
//! takes ours for the game's: [`DriveCut`], [`LimitGuard`]); a sequential
//! shift is consumed once; the speed estimate is the latest update's.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

use wheel_core::log;
use wheel_core::types::{CarState, GearCommand};

#[cfg(windows)]
pub(crate) mod hook;
mod link;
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
/// The state in which the wheels get the torque times the clutch (f32) at [`DRIVE_CLUTCH`].
const DRIVE_SLIP: i32 = 4;
const DRIVE_CLUTCH: u64 = 0x58;
/// In states 1 and 2 this byte set means no torque.
const DRIVE_HELD: u64 = 0x6c;

/// A downshift landing above this share of the gear's top revs is refused
/// (a "money shift"); up to it the car lands at or past the top and the
/// game's own limiter and engine braking take it from there.
const OVER_REV: f32 = 1.15;
/// Without the exact link, the player's car counts as gone when its gearbox was not updated for this long (ms) (with
/// the link it is parked, asleep: see [`presence`]): only that, or the player
/// leaving its driver's seat, loses it (run 4: a shorter or throttle-based loss dropped it while driving).
const LOST_MS: u64 = 1000;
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
/// The player's vehicle when its gearbox was acquired.
static PLAYER_VEHICLE: AtomicU64 = AtomicU64::new(0);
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
/// What the speed estimate reads at idle in the engaged gear (f32 bits), as of the last estimate.
static IDLE_SPEED: AtomicU32 = AtomicU32::new(0);
/// Sequential: the gear held after the last update, as a driver counts it (`i32::MIN`: none).
static SEQ_HELD: AtomicI32 = AtomicI32::new(i32::MIN);
/// A gear change was refused since [`player_car`] last looked.
static REFUSED: AtomicBool = AtomicBool::new(false);
/// The gear last logged (`i32::MIN`: none yet).
static LOGGED_GEAR: AtomicI32 = AtomicI32::new(i32::MIN);
/// The player's gearbox at its last update ([`shape_of`]; 0: not since the car was found).
static SHAPE: AtomicU64 = AtomicU64::new(0);
/// The shape last told or seen at the found line (0: none yet for this car), and when it was told (ms).
static SHAPE_TOLD: AtomicU64 = AtomicU64::new(0);
static SHAPE_TOLD_AT: AtomicU64 = AtomicU64::new(0);
/// The shapes seen for this car (the found one and those told), for [`shape_news`]'s de-dup; cleared when a car is
/// found. Locked only when the shape changes.
static SHAPES_SEEN: Mutex<ShapesSeen> = Mutex::new(ShapesSeen::new());
/// At most one `gear count now` line this often (ms); the latest shape is told once the time has passed.
const SHAPE_TELL_MS: u64 = 2000;
/// The shapes [`ShapesSeen`] keeps per car.
const SHAPES_KEPT: usize = 8;

/// The shapes seen for one car (at most [`SHAPES_KEPT`], the oldest dropped).
#[derive(Debug)]
struct ShapesSeen {
    shapes: [u64; SHAPES_KEPT],
    len: usize,
}

impl ShapesSeen {
    const fn new() -> Self {
        ShapesSeen { shapes: [0; SHAPES_KEPT], len: 0 }
    }
    fn as_slice(&self) -> &[u64] {
        self.shapes.get(..self.len).unwrap_or(&[])
    }
    fn clear(&mut self) {
        self.len = 0;
    }
    fn add(&mut self, shape: u64) {
        if shape == 0 || self.as_slice().contains(&shape) {
            return;
        }
        if self.len < SHAPES_KEPT {
            if let Some(s) = self.shapes.get_mut(self.len) {
                *s = shape;
                self.len += 1;
            }
        } else {
            self.shapes.rotate_left(1);
            if let Some(s) = self.shapes.last_mut() {
                *s = shape;
            }
        }
    }
}
/// The drive states the clutch replaced, put back at the next update's entry.
static DRIVE: Mutex<DriveCut> = Mutex::new(DriveCut::new());
/// The player's held gear, watched for the game moving off it (game thread).
static HOLD_WATCH: Mutex<HoldWatch> = Mutex::new(HoldWatch::new());

/// Whether any gearbox waits for its drive state in [`DRIVE`] (the hook skips the lock otherwise).
static DRIVE_ANY: AtomicBool = AtomicBool::new(false);
/// The game's gear limits of the player's gearboxes while ours are in them.
static LIMITS: Mutex<LimitGuard> = Mutex::new(LimitGuard::new());
/// The title image's base (for the return-address check of the link stats).
static IMAGE_BASE: AtomicU64 = AtomicU64::new(0);
/// The link's update counts, counted while [`STATS_ON`] (the first minute of each link).
static COUNTS: link::Counts = link::Counts::new();
static STATS_ON: AtomicBool = AtomicBool::new(false);
/// The link stats window (poller thread).
static LINK_WINDOW: Mutex<link::Window> = Mutex::new(link::Window::new());
/// Until when (ms) the finder runs in shadow beside the link, and its own state (never the fallback finder's: what
/// it remembers must not leak into the fallback).
static SHADOW_UNTIL: AtomicU64 = AtomicU64::new(0);
/// The shadow window is open (set and cleared by the poller, so the hook needs no clock for other cars).
static SHADOW_ON: AtomicBool = AtomicBool::new(false);
static SHADOW: Mutex<Finder> = Mutex::new(Finder::new());
/// The link gearbox the shadow finder's agreement / disagreement was told for.
static SHADOW_AGREED: AtomicU64 = AtomicU64::new(0);
static SHADOW_DISAGREED: AtomicU64 = AtomicU64::new(0);
/// The link gearbox the "not updated in 3 s" diagnostic was told for.
static LINK_DIAG_TOLD: AtomicU64 = AtomicU64::new(0);

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn ms() -> u64 {
    START.elapsed().as_millis() as u64
}

/// `v` into `lo..=hi`, never panicking (`i32::clamp` asserts `lo <= hi`).
fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

/// Called every runtime tick: the triggers (0..1, for the player-car finder: LT as the game gets it, RT the
/// throttle pedal, NaN for none), the gear command, whether the clutch is disengaged, and the vehicle's own speed
/// (km/h, signed) when trusted.
pub fn set_driver(lt: f32, rt: f32, cmd: GearCommand, clutch_disengaged: bool, speed_kmh: Option<f32>) {
    TRIGGERS[0].store(lt.to_bits(), Relaxed);
    TRIGGERS[1].store(rt.to_bits(), Relaxed);
    let mut d = DRIVER.lock().unwrap_or_else(PoisonError::into_inner);
    d.command(cmd, clutch_disengaged);
    d.speed = speed_kmh;
}

/// Called every runtime tick beside [`set_driver`]: the share of the torque a slipping clutch lets through (0..1);
/// None: not slipping (the drive is the game's own, or cut by [`set_driver`]'s clutch).
pub fn set_clutch_slip(engagement: Option<f32>) {
    let mut d = DRIVER.lock().unwrap_or_else(PoisonError::into_inner);
    d.slip = engagement.filter(|e| e.is_finite()).map(|e| e.clamp(0.0, 1.0));
}

/// Why the player's car is not there (the `car lost: <reason>` line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lost {
    /// The player is not the seated driver of a car or a quad any more.
    NotDriving,
    /// The player drives another vehicle than the one the gearbox was acquired in.
    OtherVehicle,
    /// The gearbox was not updated for this long (ms).
    Stale(u64),
}

impl Lost {
    fn reason(self) -> String {
        match self {
            Lost::NotDriving => "the player is no longer the seated driver of a car".to_owned(),
            Lost::OtherVehicle => "the player now drives another vehicle".to_owned(),
            Lost::Stale(ms) => format!("its gearbox has not been updated for {ms} ms"),
        }
    }
}

/// Whether the acquired gearbox (`gearbox`, acquired in `car_vehicle`, last updated at `seen`) is the player's car
/// at `now` while the player drives `vehicle` (0: not driving a car or quad); `linked`: it is the vehicle's exact
/// link, claimed in this seating ([`may_sleep`]; kept by the poller for this vehicle and handle, its handling
/// checked). Ok(true): asleep — a linked
/// gearbox not updated for [`LOST_MS`] (run 6: a stopped car's gearbox stops updating until it moves again) stays
/// the player's car. Only without the link (the throttle finder) does the 1 s rule lose it.
fn presence(vehicle: u64, car_vehicle: u64, gearbox: u64, seen: u64, now: u64, linked: bool) -> Result<bool, Lost> {
    if vehicle == 0 {
        return Err(Lost::NotDriving);
    }
    if gearbox == 0 || car_vehicle != vehicle {
        return Err(Lost::OtherVehicle);
    }
    let age = now.saturating_sub(seen);
    if age >= LOST_MS {
        return if linked { Ok(true) } else { Err(Lost::Stale(age)) };
    }
    Ok(false)
}

/// The `car parked` / `car awake` lines for a linked car whose gearbox stops and resumes updating: a parked line
/// at most every [`NAP_TELL_MS`], and an awake line only after a told parked one.
#[derive(Debug, Default)]
struct Nap {
    asleep: bool,
    /// This nap's parked line was told.
    told: bool,
    last_told: Option<u64>,
}

/// At most one `car parked` line this often (ms): stop-and-go traffic stays quiet.
const NAP_TELL_MS: u64 = 10_000;

impl Nap {
    const fn new() -> Self {
        Nap { asleep: false, told: false, last_told: None }
    }

    /// The car is seen asleep at `now`.
    fn sleep(&mut self, now: u64) -> Option<String> {
        if std::mem::replace(&mut self.asleep, true) {
            return None;
        }
        self.told = self.last_told.is_none_or(|t| now.saturating_sub(t) >= NAP_TELL_MS);
        if !self.told {
            return None;
        }
        self.last_told = Some(now);
        Some("car parked (gearbox asleep)".to_owned())
    }

    /// Its gearbox updated again.
    fn wake(&mut self, _now: u64) -> Option<String> {
        if !std::mem::replace(&mut self.asleep, false) {
            return None;
        }
        std::mem::take(&mut self.told).then(|| "car awake".to_owned())
    }

    /// The car is gone (lost): nothing pending.
    fn reset(&mut self) {
        self.asleep = false;
        self.told = false;
    }
}

/// The parked state of the player's car (runtime thread and hook; locked only on a change, see [`ASLEEP`]).
static NAP: Mutex<Nap> = Mutex::new(Nap::new());
/// The player's (linked) car is asleep: the hook's cheap check before it locks [`NAP`].
static ASLEEP: AtomicBool = AtomicBool::new(false);
/// The seating ([`crate::player::seating`]) in which the player's gearbox was last claimed (`u64::MAX`: never).
static CLAIM_SEATING: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether the acquired `gearbox` may be asleep (a parked car, see [`presence`]) while the player drives `vehicle`
/// with the exact link `link`: it is that link, and it was claimed (updated and controlled) in this seating
/// (`claimed` == `seating`). Getting back into a parked car is a new seating: its old state is not reported until
/// its gearbox runs again.
fn may_sleep(vehicle: u64, link: u64, gearbox: u64, claimed: u64, seating: u64) -> bool {
    vehicle != 0 && gearbox != 0 && link == gearbox && claimed == seating
}

/// The player drives a car whose exact link (with a gearbox) is known but whose gearbox has not run (been
/// claimed) since getting in: a parked car, taken over as soon as it moves. For the test pilot's refusal.
pub fn gearbox_waiting() -> bool {
    let vehicle = crate::player::wheel_vehicle();
    let link = if vehicle != 0 { crate::player::player_gearbox() } else { 0 };
    link != 0
        && !crate::player::link_electric()
        && !may_sleep(vehicle, link, PLAYER.load(Relaxed), CLAIM_SEATING.load(Relaxed), crate::player::seating())
}

/// Whether a claimed update makes `gearbox` newly the player's car (`car found`, the driver's state reset):
/// acquired, confirmed, another gearbox, or (the finder's path only) back after [`LOST_MS`]. The exact link's
/// gearbox resuming is the same car waking up: nothing is reset.
fn is_found(verdict: &Verdict, previous: u64, gearbox: u64, resumed: bool) -> bool {
    verdict.acquired || verdict.confirmed || previous != gearbox || (resumed && verdict.how != How::Link)
}

/// What [`claim`] tells the hook about the player's car.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Claim {
    /// Newly the player's car (acquired, confirmed, another gearbox, or back after [`LOST_MS`]).
    found: bool,
    /// Its updates resumed after [`LOST_MS`].
    resumed: bool,
    /// The gearbox the player had before.
    previous: u64,
    /// The runtime was told the car was gone.
    fresh: bool,
}

/// From the hook, for `gearbox` updated at `now` while the player drives `vehicle`: makes it the player's car
/// (what [`player_car`] reports and the hook controls) only when the finder says it is the player's and confirmed.
/// None otherwise, with nothing changed: an edges latch not confirmed yet is never controlled.
fn claim(verdict: &Verdict, gearbox: u64, vehicle: u64, now: u64) -> Option<Claim> {
    if !(verdict.player && verdict.commanded) {
        return None;
    }
    let previous = PLAYER.swap(gearbox, Relaxed);
    let resumed = now.saturating_sub(PLAYER_SEEN.load(Relaxed)) >= LOST_MS;
    let found = is_found(verdict, previous, gearbox, resumed);
    PLAYER_VEHICLE.store(vehicle, Relaxed);
    let fresh = !PRESENT.swap(true, Relaxed);
    PLAYER_SEEN.store(now, Relaxed);
    CLAIM_SEATING.store(crate::player::seating(), Relaxed);
    Some(Claim { found, resumed, previous, fresh })
}

/// With the exact link published (`link` != 0, its gearbox's handling pointer `link_handling`): the verdict on
/// `gearbox` (whose handling pointer is `handling`), the player's (commanded at once, no evidence) exactly when it
/// is the linked one with the same handling (a gearbox freed and reallocated at that address before the next poll
/// is not), nobody's otherwise. None without a link: the finder decides.
fn link_verdict(gearbox: u64, handling: u64, link: u64, link_handling: u64) -> Option<Verdict> {
    if link == 0 {
        return None;
    }
    Some(if gearbox == link && handling == link_handling {
        Verdict { player: true, commanded: true, how: How::Link, ..Verdict::default() }
    } else {
        Verdict::default()
    })
}

/// The player's acquired gearbox and the exact link's gearbox (0: none), to tell when either changes (the test
/// pilot stops then). Two atomic loads; read-only.
pub fn gearbox_identity() -> (u64, u64) {
    (PLAYER.load(Relaxed), crate::player::player_gearbox())
}

/// The player's car: its acquired gearbox, while the player is the seated driver of that vehicle and the gearbox
/// was updated less than [`LOST_MS`] ago, or, when it is the vehicle's exact link, asleep (a parked car: the last
/// state, at speed 0; commands resume at its next update). `refused` is true once per refusal.
pub fn player_car() -> Option<CarState> {
    let now = ms();
    // The vehicle first, then the link (the poller clears the link before it publishes another vehicle).
    let vehicle = crate::player::wheel_vehicle();
    let gearbox = PLAYER.load(Relaxed);
    let link = crate::player::player_gearbox();
    let linked = may_sleep(vehicle, link, gearbox, CLAIM_SEATING.load(Relaxed), crate::player::seating());
    let present = presence(vehicle, PLAYER_VEHICLE.load(Relaxed), gearbox, PLAYER_SEEN.load(Relaxed), now, linked);
    let asleep = match present {
        Err(lost) => {
            if PRESENT.swap(false, Relaxed) {
                log::line(format!("car lost: {}", lost.reason()));
            }
            if ASLEEP.swap(false, SeqCst) {
                NAP.lock().unwrap_or_else(PoisonError::into_inner).reset();
            }
            return None;
        }
        Ok(asleep) => asleep,
    };
    if asleep && !ASLEEP.swap(true, SeqCst) {
        if let Some(line) = NAP.lock().unwrap_or_else(PoisonError::into_inner).sleep(now) {
            log::line(line);
        }
    }
    let speed = if asleep {
        0.0
    } else {
        decayed(f32::from_bits(SPEED.load(Relaxed)), now.saturating_sub(SPEED_AT.load(Relaxed)))
    };
    Some(CarState {
        rpm: f32::from_bits(CAR_RPM.load(Relaxed)),
        top_rpm: f32::from_bits(CAR_TOP.load(Relaxed)),
        gear: CAR_GEAR.load(Relaxed),
        speed_fraction: speed,
        idle_fraction: f32::from_bits(IDLE_SPEED.load(Relaxed)),
        seq_held: Some(SEQ_HELD.load(Relaxed)).filter(|&g| g != i32::MIN),
        refused: REFUSED.swap(false, Relaxed),
        past_lock_deg: 0.0,
        mass_kg: None,
        jolt: None,
        tyres: None,
        road: None,
        road_channel: false,
    })
}

/// The driver's side, as [`set_driver`] gave it and the hook keeps it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Driver {
    cmd: GearCommand,
    clutch: bool,
    /// The clutch slips: this share of the torque reaches the wheels.
    slip: Option<f32>,
    /// Sequential shifts asked for and not yet applied: + up, - down.
    pending: i32,
    /// The gear sequential mode holds (gearbox index), -1 for none yet.
    held: i32,
    /// The held gear (gearbox index) that passed the over-rev check: not checked again while it stays (a shift
    /// under way, the clutch blipped), only when the target changes.
    checked: Option<i32>,
    /// A `Hold(n)` refused as an over-rev: neutral until the command changes.
    refused_hold: Option<i32>,
    /// Whether the road-speed estimate is known (not just after the car was found): a downshift waits for it.
    speed_known: bool,
    /// The vehicle's own speed (km/h, signed) when trusted, for a shift down to reverse.
    speed: Option<f32>,
    /// The gear last told as above the box's highest allowed forward gear (as a driver counts it): told once per
    /// request ([`cap`]).
    cap_told: Option<i32>,
}

impl Driver {
    const fn new() -> Self {
        Driver {
            cmd: GearCommand::Automatic,
            clutch: false,
            slip: None,
            pending: 0,
            held: -1,
            checked: None,
            refused_hold: None,
            speed_known: true,
            speed: None,
            cap_told: None,
        }
    }

    fn command(&mut self, cmd: GearCommand, clutch: bool) {
        if std::mem::discriminant(&cmd) != std::mem::discriminant(&self.cmd) {
            // Another mode: as Manual-6's switch, nothing held or pending.
            self.held = -1;
            self.pending = 0;
            self.checked = None;
            self.cap_told = None;
        }
        if cmd != self.cmd {
            self.refused_hold = None;
            // Another lever position: another request (a sequential press is one through its pending shift).
            if matches!(cmd, GearCommand::Hold(_)) {
                self.cap_told = None;
            }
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
        self.checked = None;
        self.cap_told = None;
    }
}

/// The player's gearbox, among the gearboxes updated while the player drives a car ([`crate::player`]). Nothing
/// is considered while the player is not the seated driver of a car or a quad; the candidates are forgotten when
/// that vehicle changes.
///
/// Acquired (one of, in this order):
/// - **remembered**: the gearbox this same vehicle (pointer, handle, and the gearbox's handling) had when last
///   acquired and confirmed, as soon as it updates: getting back in, or its updates resuming after a pause;
/// - **tracking**: a partly pressed trigger (0.05..0.95) the throttle follows within 0.1, at least
///   [`STRONG_UPDATES`] updates in a row spread over [`STRONG_SPAN_MS`] (a disagreement starts over), and no other
///   gearbox updated in the last [`RIVAL_MS`] on a strong streak too (an AI car at the same part throttle);
/// - **edges**: the throttle going from shut to full and back with the trigger, within [`EDGE_MS`] of it and with
///   lags within [`EDGE_SPREAD_MS`] of each other (the game's smoothing is steady; a car changing its throttle by
///   chance is not), for [`EDGES_NEEDED`] edges in a row, and no other gearbox updated lately with a matching edge
///   (a pad's trigger is mostly fully pressed or released, run 4). Not remembered until confirmed: a later strong
///   streak, or [`EDGES_NEEDED`] more matching edges.
///
/// Weak evidence (a released trigger and a shut throttle, a full trigger and a full throttle: parked and AI cars
/// agree with those) never acquires. Once acquired, the gearbox stays the player's while the player drives that
/// vehicle and the gearbox keeps updating (dropped after [`LOST_MS`] without an update): throttle evidence never
/// drops it. Run 4: the routed pedals (R11 putting the brake on RT during a speed spike, the game's smoothing of
/// a slammed trigger) made the throttle disagree with RT and the score-based keep dropped the player's car while
/// it drove.
#[derive(Clone)]
struct Finder {
    /// The vehicle the candidates belong to (0: none) and its handle.
    vehicle: u64,
    handle: u32,
    candidates: Vec<Candidate>,
    player: u64,
    /// The player's gearbox is confirmed (remembered); an edges acquisition is not until more evidence.
    confirmed: bool,
    /// The pad's RT as a level (full or released) and since when; None in reverse (no trigger) or not yet known.
    rt: Option<Level>,
    /// The last vehicles' confirmed gearboxes, `Link::default()` for none.
    links: [Link; LINKS],
    next_link: usize,
}

/// A vehicle's gearbox, as confirmed: the vehicle's pointer and handle, the gearbox and its handling pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Link {
    vehicle: u64,
    handle: u32,
    gearbox: u64,
    handling: u64,
}

/// A trigger or a throttle fully pressed (`high`) or released, since `since` (ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Level {
    high: bool,
    since: u64,
}

/// A gearbox seen while looking for the player's.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    gearbox: u64,
    /// Strong updates in a row, and when the first of them was.
    strong: u32,
    since: u64,
    /// When it was last updated (ms).
    seen: u64,
    /// Its throttle's last level (full or shut), its edges matching the trigger's in a row, and their lags (ms
    /// after the trigger's edge; the last [`EDGES_NEEDED`], by edge count).
    level: Option<bool>,
    edges: u32,
    lags: [u16; EDGES_NEEDED as usize],
    /// When its last matching edge was (ms).
    edge_at: u64,
}

impl Candidate {
    fn new(gearbox: u64, now: u64) -> Self {
        Candidate {
            gearbox,
            strong: 0,
            since: now,
            seen: now,
            level: None,
            edges: 0,
            lags: [0; EDGES_NEEDED as usize],
            edge_at: 0,
        }
    }

    /// The last [`EDGES_NEEDED`] edges' lags agree within [`EDGE_SPREAD_MS`].
    fn steady_lags(&self) -> bool {
        let (lo, hi) = self.lags.iter().fold((u16::MAX, 0), |(lo, hi), &l| (lo.min(l), hi.max(l)));
        u64::from(hi.saturating_sub(lo)) <= EDGE_SPREAD_MS
    }
}

/// What one update says about a gearbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Evidence {
    Strong,
    Weak,
    Against,
    Nothing,
}

/// How a gearbox became the player's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum How {
    #[default]
    Not,
    Remembered,
    Tracking,
    Edges,
    /// The exact vehicle → gearbox link (no finder).
    Link,
}

/// What [`Finder::see`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Verdict {
    /// The gearbox is the player's.
    player: bool,
    /// It became the player's in this update, and how (for edges, the edges' lags, ms).
    acquired: bool,
    how: How,
    lags: [u16; EDGES_NEEDED as usize],
    /// The player's and confirmed: only then is it controlled (an edges acquisition is not until confirmed).
    commanded: bool,
    /// An edges acquisition was confirmed (and remembered) in this update.
    confirmed: bool,
}

const STRONG_UPDATES: u32 = 5;
const STRONG_SPAN_MS: u64 = 200;
/// Edges (shut to full or back) of a throttle matching the trigger's, needed in a row; how long after the
/// trigger's edge the throttle's may come (the game smooths the throttle); how far apart their lags may be.
const EDGES_NEEDED: u32 = 3;
const EDGE_MS: u64 = 400;
const EDGE_SPREAD_MS: u64 = 150;
/// Candidates not updated for this long are forgotten (ms).
const CANDIDATE_MS: u64 = 2000;
/// Another gearbox with a strong streak (or a matching edge), updated within this long (ms), makes the
/// acquisition ambiguous.
const RIVAL_MS: u64 = 100;
/// A rival's matching edge counts for this long (ms).
const EDGE_RIVAL_MS: u64 = 2000;
/// Vehicles whose gearbox is remembered.
const LINKS: usize = 4;
/// Driving this long (ms, focused and in play) with no gearbox updated: an electric car (or the game was paused
/// all along), the finder's hint is not shown.
const ELECTRIC_MS: u64 = 3000;

static FINDER: Mutex<Finder> = Mutex::new(Finder::new());

/// `throttle` the update's, `rt` the pad's right trigger, `cut` whether the game may be holding the throttle shut
/// itself (a shift under way, the limiter). `rt` NaN: no trigger to compare (in reverse the throttle pedal is the
/// game's LT, see `wheel_core::pedals`), no evidence either way.
fn evidence(throttle: f32, rt: f32, cut: bool) -> Evidence {
    if rt.is_nan() {
        return Evidence::Nothing;
    }
    let e = if rt > 0.05 && rt < 0.95 {
        // A shut throttle never counts as tracking (a parked car under a lightly pressed trigger).
        if (throttle - rt).abs() < 0.1 && throttle >= 0.05 { Evidence::Strong } else { Evidence::Against }
    } else if rt <= 0.05 {
        if throttle < 0.05 {
            Evidence::Weak
        } else if throttle > 0.3 {
            Evidence::Against
        } else {
            Evidence::Nothing
        }
    } else if throttle > 0.9 {
        Evidence::Weak
    } else {
        Evidence::Against
    };
    // A shut throttle under a pressed trigger is the game's doing while it shifts or limits.
    if e == Evidence::Against && cut && throttle < 0.05 { Evidence::Nothing } else { e }
}

/// Full (> 0.9) or released / shut (< 0.05); None in between.
fn level_of(v: f32) -> Option<bool> {
    if v > 0.9 {
        Some(true)
    } else if v < 0.05 {
        Some(false)
    } else {
        None
    }
}

/// One update of a candidate's throttle against the trigger's level: an edge of the throttle (shut to full or
/// back) counts when the trigger made the same edge at most [`EDGE_MS`] before (its lag kept); any other edge
/// starts over. No trigger level (reverse): nothing. A throttle shut while the game cuts it (a shift, the limiter)
/// is not an edge.
fn see_edge(c: &mut Candidate, throttle: f32, rt: Option<Level>, cut: bool, now: u64) {
    let (Some(rt), Some(level)) = (rt, level_of(throttle)) else { return };
    if !level && cut {
        return;
    }
    if c.level.is_some_and(|old| old != level) {
        let lag = now.saturating_sub(rt.since);
        if rt.high == level && lag <= EDGE_MS {
            c.lags[c.edges as usize % c.lags.len()] = lag as u16;
            c.edges = c.edges.saturating_add(1);
            c.edge_at = now;
        } else {
            c.edges = 0;
        }
    }
    c.level = Some(level);
}

impl Finder {
    const fn new() -> Self {
        const NO_LINK: Link = Link { vehicle: 0, handle: 0, gearbox: 0, handling: 0 };
        Finder {
            vehicle: 0,
            handle: 0,
            candidates: Vec::new(),
            player: 0,
            confirmed: false,
            rt: None,
            links: [NO_LINK; LINKS],
            next_link: 0,
        }
    }

    /// Another vehicle: the candidates and the player go (the links stay).
    fn forget(&mut self, vehicle: u64, handle: u32) {
        self.vehicle = vehicle;
        self.handle = handle;
        self.candidates.clear();
        self.player = 0;
        self.confirmed = false;
    }

    /// The trigger's level and since when (NaN: none, in reverse).
    fn see_rt(&mut self, rt: f32, now: u64) {
        if rt.is_nan() {
            self.rt = None;
            return;
        }
        if let Some(high) = level_of(rt) {
            if self.rt.map(|l| l.high) != Some(high) {
                self.rt = Some(Level { high, since: now });
            }
        }
    }

    fn remembered(&self, link: Link) -> bool {
        link.gearbox != 0 && self.links.contains(&link)
    }

    fn remember(&mut self, link: Link) {
        if let Some(l) = self.links.iter_mut().find(|l| l.vehicle == link.vehicle && l.handle == link.handle) {
            *l = link;
            return;
        }
        self.links[self.next_link % LINKS] = link;
        self.next_link = (self.next_link + 1) % LINKS;
    }

    /// One update of `gearbox` (whose handling pointer is `handling`) while the player drives `vehicle` (0: not
    /// the driver of a car or quad) with this `handle`.
    #[allow(clippy::too_many_arguments)]
    fn see(
        &mut self,
        vehicle: u64,
        handle: u32,
        gearbox: u64,
        handling: u64,
        throttle: f32,
        rt: f32,
        cut: bool,
        now: u64,
    ) -> Verdict {
        if vehicle != self.vehicle || handle != self.handle {
            self.forget(vehicle, handle);
        }
        if vehicle == 0 {
            return Verdict::default();
        }
        self.candidates.retain(|c| now.saturating_sub(c.seen) < CANDIDATE_MS);
        // The player's gearbox not updated for [`LOST_MS`]: not the player's any more (remembered if it resumes).
        let player = self.player;
        if player != 0 && !self.candidates.iter().any(|c| c.gearbox == player && now.saturating_sub(c.seen) < LOST_MS)
        {
            self.player = 0;
            self.confirmed = false;
        }
        self.see_rt(rt, now);
        let e = evidence(throttle, rt, cut);
        let at = match self.candidates.iter().position(|c| c.gearbox == gearbox) {
            Some(at) => at,
            None => {
                self.candidates.push(Candidate::new(gearbox, now));
                self.candidates.len() - 1
            }
        };
        let rt_level = self.rt;
        let c = &mut self.candidates[at];
        c.seen = now;
        match e {
            Evidence::Strong => {
                if c.strong == 0 {
                    c.since = now;
                }
                c.strong = c.strong.saturating_add(1);
            }
            Evidence::Against => c.strong = 0,
            Evidence::Weak | Evidence::Nothing => {}
        }
        see_edge(c, throttle, rt_level, cut, now);
        let cand = *c;
        let tracking = cand.strong >= STRONG_UPDATES && now.saturating_sub(cand.since) >= STRONG_SPAN_MS;
        let link = Link { vehicle, handle, gearbox, handling };
        if self.player == gearbox {
            // An edges acquisition is controlled and remembered once confirmed, as strictly as acquired: a strong
            // streak with no rival, or as many steady edges again with no rival.
            let strong_ok = tracking && !rival_blocks(&self.candidates, gearbox, now);
            let edges_ok =
                cand.edges >= EDGES_NEEDED && cand.steady_lags() && !edge_rival(&self.candidates, gearbox, now);
            let confirming = !self.confirmed && (strong_ok || edges_ok);
            if confirming {
                self.confirmed = true;
                self.remember(link);
            }
            return Verdict { player: true, commanded: self.confirmed, confirmed: confirming, ..Verdict::default() };
        }
        if self.player != 0 {
            return Verdict::default();
        }
        let edges = cand.edges >= EDGES_NEEDED && cand.steady_lags();
        let how = if self.remembered(link) {
            How::Remembered
        } else if tracking && !rival_blocks(&self.candidates, gearbox, now) {
            How::Tracking
        } else if edges && !edge_rival(&self.candidates, gearbox, now) {
            How::Edges
        } else {
            return Verdict::default();
        };
        self.player = gearbox;
        self.confirmed = how != How::Edges;
        if self.confirmed {
            self.remember(link);
        } else {
            // Confirmation counts edges afresh.
            self.candidates[at].edges = 0;
        }
        let lags = if how == How::Edges { cand.lags } else { [0; EDGES_NEEDED as usize] };
        Verdict { player: true, acquired: true, how, lags, confirmed: false, commanded: self.confirmed }
    }
}

/// Whether another gearbox than `gearbox`, updated in the last [`RIVAL_MS`], is on a strong streak too.
fn rival_blocks(candidates: &[Candidate], gearbox: u64, now: u64) -> bool {
    candidates.iter().any(|o| o.gearbox != gearbox && o.strong > 0 && now.saturating_sub(o.seen) < RIVAL_MS)
}

/// Whether another gearbox than `gearbox`, updated in the last [`RIVAL_MS`], has a matching edge too, its last in
/// the last [`EDGE_RIVAL_MS`] (an old one ages out).
fn edge_rival(candidates: &[Candidate], gearbox: u64, now: u64) -> bool {
    candidates.iter().any(|o| {
        o.gearbox != gearbox
            && o.edges >= 1
            && now.saturating_sub(o.edge_at) < EDGE_RIVAL_MS
            && now.saturating_sub(o.seen) < RIVAL_MS
    })
}

/// Why no gearbox is acquired while the player drives `vehicle` (0: not driving, None), for `seated_ms` of play:
/// a one-line summary of a snapshot of the finder. None once a gearbox is acquired in that vehicle.
fn diagnostic(f: &Finder, vehicle: u64, now: u64, rt: f32, seated_ms: u64) -> Option<String> {
    if vehicle == 0 || (f.vehicle == vehicle && f.player != 0) {
        return None;
    }
    let hint = if rt > 0.05 && rt < 0.95 {
        ""
    } else {
        " (hold RT part-way, 0.05..0.95, or press RT fully and let go 3 times, to be found)"
    };
    // Candidates of another vehicle (no gearbox update since getting in) do not count.
    let live: Vec<&Candidate> = if f.vehicle == vehicle {
        f.candidates.iter().filter(|c| now.saturating_sub(c.seen) < CANDIDATE_MS).collect()
    } else {
        Vec::new()
    };
    let Some(best) = live.iter().max_by_key(|c| (c.strong, c.edges, now.saturating_sub(c.since))) else {
        if seated_ms >= ELECTRIC_MS {
            return Some(format!(
                "finder: driving, no gearbox seen in 3 s of play (electric car, or the game was paused): no gears, \
                 RT {rt:.2}"
            ));
        }
        return Some(format!(
            "finder: driving, no gearbox yet: no gearbox updated since getting in (electric car?), RT {rt:.2}{hint}"
        ));
    };
    let span = if best.strong > 0 { now.saturating_sub(best.since) } else { 0 };
    let blocked = (best.strong > 0 && rival_blocks(&f.candidates, best.gearbox, now))
        || (best.edges > 0 && edge_rival(&f.candidates, best.gearbox, now));
    Some(format!(
        "finder: driving, no gearbox yet: {} gearbox(es) updated in the last 2 s, best {:#x} strong {} over {} ms (needs {} over {} ms), edges {} lags {:?} ms (needs {}), rival blocking: {}, RT {rt:.2}{hint}",
        live.len(),
        best.gearbox,
        best.strong,
        span,
        STRONG_UPDATES,
        STRONG_SPAN_MS,
        best.edges,
        &best.lags[..(best.edges as usize).min(best.lags.len())],
        EDGES_NEEDED,
        if blocked { "yes" } else { "no" },
    ))
}

/// With the exact link (`link`, gearless or not): after 3 s of play with no update of it, say so once per gearbox
/// (`told`); never a hint to press RT (nothing to do: it is taken over at its first update). A gearless one was
/// said by the link's own line.
fn link_diagnostic(link: u64, electric: bool, play_ms: u64, told: &AtomicU64) -> Option<String> {
    if electric || play_ms < ELECTRIC_MS || told.swap(link, Relaxed) == link {
        return None;
    }
    Some(format!(
        "link: gearbox {link:#x} of this vehicle not updated in 3 s of play (engine off?); nothing to do, it is taken \
         over at its first update"
    ))
}

/// For the runtime thread, every few seconds while the player drives with no gearbox acquired: why (see
/// [`diagnostic`]); `play_ms` is how long the player has driven this vehicle with the game focused and in play.
/// Takes a snapshot under the finder's lock with `try_lock` (None when busy): the game thread
/// never waits on it longer than a copy.
pub fn finder_diagnostic(play_ms: u64) -> Option<String> {
    let (vehicle, _) = crate::player::wheel_vehicle_and_handle();
    let link = if vehicle != 0 { crate::player::player_gearbox() } else { 0 };
    if link != 0 {
        return link_diagnostic(link, crate::player::link_electric(), play_ms, &LINK_DIAG_TOLD);
    }
    let rt = f32::from_bits(TRIGGERS[1].load(Relaxed));
    let snapshot = FINDER.try_lock().ok()?.clone();
    diagnostic(&snapshot, vehicle, ms(), rt, play_ms)
}

/// From the poller, every poll, with the link it just published (0: none) and whether the game is in play: starts
/// the link stats and the shadow finder for a new link, and logs `link stats` every 5 s for its first minute.
pub(crate) fn link_tick(link: u64, in_play: bool) {
    let now = ms();
    let tick = LINK_WINDOW.lock().unwrap_or_else(PoisonError::into_inner).tick(link, now, in_play);
    if SHADOW_ON.load(Relaxed) && now >= SHADOW_UNTIL.load(Relaxed) {
        SHADOW_ON.store(false, Relaxed);
    }
    match tick {
        link::Tick::Idle => {}
        link::Tick::Start => {
            STATS_ON.store(false, Relaxed);
            COUNTS.clear();
            STATS_ON.store(true, Relaxed);
            SHADOW_UNTIL.store(now + link::SHADOW_MS, Relaxed);
            SHADOW_ON.store(true, Relaxed);
        }
        link::Tick::Report { secs, last } => {
            log::line(link::stats_line(link, &COUNTS.take(), secs));
            if last {
                STATS_ON.store(false, Relaxed);
            }
        }
        link::Tick::Drain { last } => {
            let _ = COUNTS.take();
            if last {
                STATS_ON.store(false, Relaxed);
            }
        }
    }
}

/// The shadow finder (the link's first 30 s): fed like the fallback finder, never commanding; tells once per link
/// whether it settles on the link's gearbox.
#[allow(clippy::too_many_arguments)]
fn shadow_see(
    vehicle: u64,
    handle: u32,
    gb: u64,
    handling: u64,
    throttle: f32,
    rt: f32,
    cut: bool,
    now: u64,
    link: u64,
) {
    let v = {
        let mut shadow = SHADOW.lock().unwrap_or_else(PoisonError::into_inner);
        shadow.see(vehicle, handle, gb, handling, throttle, rt, cut, now)
    };
    match link::shadow_news(v.player, v.commanded, v.acquired || v.confirmed, gb, link) {
        Some(true) if SHADOW_AGREED.swap(link, Relaxed) != link => queue_log(format!("link: finder agrees ({gb:#x})")),
        Some(false) if SHADOW_DISAGREED.swap(link, Relaxed) != link => queue_log(format!(
            "link: finder disagrees ({gb:#x}); the link's gearbox {link:#x} stays the player's, {gb:#x} is never \
             commanded"
        )),
        _ => {}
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
    /// Gear index `i` as a driver counts it: -1 reverse, 0 below first (neutral), 1.. forward.
    fn gear_of(&self, i: i32) -> i32 {
        if self.reverse >= 0 && i == self.reverse {
            -1
        } else if i < self.first {
            0
        } else {
            i - self.first + 1
        }
    }
    /// The engaged gear as a driver counts it.
    fn shown(&self) -> i32 {
        self.gear_of(self.engaged)
    }
}

/// A sane gearbox's gear count, allowed range and first forward index in one word (16 bits each; never 0).
fn shape_of(b: &Box_) -> u64 {
    let f = |v: i32| u64::from(v as u16);
    f(b.gears) | f(b.lowest) << 16 | f(b.highest) << 32 | f(b.first) << 48
}

/// The forward gears a shape allows (first up to the highest allowed, inside the box); None for no shape.
fn forward_count(shape: u64) -> Option<i32> {
    let f = |at: u32| i32::from((shape >> at) as u16);
    let (gears, highest, first) = (f(0), f(32), f(48));
    if shape == 0 || gears < 1 {
        return None;
    }
    let top = gears - 1;
    Some((highest.max(first).min(top) - first + 1).max(0))
}

/// What a shape seen at an update says, against the one `told` at `told_at`: None, nothing to do; Some(None), the
/// first one for this car (remembered, the found line told it) or one already `seen` for this car (told or found:
/// a cap flapping on and off logs each shape once per car); Some(Some(line)), a change to tell (at most every
/// [`SHAPE_TELL_MS`]).
fn shape_news(told: u64, shape: u64, told_at: u64, now: u64, seen: &[u64]) -> Option<Option<String>> {
    if shape == told || shape == 0 {
        return None;
    }
    if told == 0 || seen.contains(&shape) {
        return Some(None);
    }
    if now.saturating_sub(told_at) < SHAPE_TELL_MS {
        return None;
    }
    let f = |at: u32| i32::from((shape >> at) as u16);
    Some(Some(format!(
        "gearbox: gear count now {} ({} forward gear(s) allowed: indices {}..={}, first {})",
        f(0),
        forward_count(shape).unwrap_or(0),
        f(16),
        f(32),
        f(48)
    )))
}

/// The forward gears the player's gearbox allows at its last update (first up to the game's highest allowed);
/// None until it updated since the car was found. For the test pilot (run 7: a box allowing 1st only).
pub fn forward_gears() -> Option<i32> {
    forward_count(SHAPE.load(Relaxed))
}

/// The gear to hold after the pending shifts: `revs(g)` is the share of
/// gear `g`'s top revs at the present speed (None when unknown).
///
/// Down from first is neutral ([`SEQ_NEUTRAL`], at any speed); down from neutral is reverse (the box has one, the
/// car nearly stopped: first under [`REVERSE_FROM_FIRST`] of its top revs, unknown allowed; else refused). Up from
/// reverse is neutral, up from neutral the lowest forward gear the road speed allows. With the pedals routed by gear
/// (`wheel_core::pedals`) the brake no longer backs the car up, so sequential needs its own way into reverse.
#[cfg(test)]
fn decide(b: &Box_, held: i32, pending: i32, revs: impl Fn(i32) -> Option<f32>) -> (i32, i32) {
    decide_with(b, held, pending, revs, None)
}

/// [`decide`], with the vehicle's own speed when trusted: `stopped` = under [`REVERSE_MAX_KMH`] either way, which
/// then decides a shift down from first to reverse instead of the revs. Nothing held yet (a switch to sequential)
/// starts from the engaged gear, reverse included.
#[cfg(test)]
fn decide_with(
    b: &Box_,
    held: i32,
    pending: i32,
    revs: impl Fn(i32) -> Option<f32>,
    stopped: Option<bool>,
) -> (i32, i32) {
    let (gear, refused, _) = decide_full(b, held, pending, revs, stopped);
    (gear, refused)
}

/// [`decide_with`], with the shifts up that found no gear left (already in the top gear).
fn decide_full(
    b: &Box_,
    held: i32,
    mut pending: i32,
    revs: impl Fn(i32) -> Option<f32>,
    stopped: Option<bool>,
) -> (i32, i32, i32) {
    let has_reverse = b.reverse >= 0 && b.reverse < b.first;
    let mut gear = if held == SEQ_NEUTRAL
        || (held >= b.first && held <= b.top())
        || (has_reverse && held == b.reverse)
    {
        held
    } else if has_reverse && b.engaged == b.reverse {
        b.reverse
    } else {
        b.engaged.max(b.first)
    };
    let (mut refused, mut blocked) = (0, 0);
    while pending > 0 {
        if gear == SEQ_NEUTRAL {
            // Up from neutral: the lowest forward gear the road speed allows (first at a stop).
            gear = (b.first..=b.top()).find(|&g| !revs(g).is_some_and(|r| r > OVER_REV)).unwrap_or(b.top());
        } else if has_reverse && gear == b.reverse {
            gear = SEQ_NEUTRAL;
        } else if gear < b.top() {
            gear += 1;
        } else {
            blocked += 1;
        }
        pending -= 1;
    }
    while pending < 0 {
        if gear == SEQ_NEUTRAL {
            // Down from neutral: reverse, the car nearly stopped (no reverse: neutral stays).
            if has_reverse {
                let rolling = match stopped {
                    Some(stopped) => !stopped,
                    None => revs(b.first).is_some_and(|r| r > REVERSE_FROM_FIRST),
                };
                if rolling {
                    refused += 1;
                } else {
                    gear = b.reverse;
                }
            }
        } else if gear > b.first {
            if revs(gear - 1).is_some_and(|r| r > OVER_REV) {
                refused += 1;
            } else {
                gear -= 1;
            }
        } else if gear == b.first {
            // Down from first: neutral, at any speed (nothing to over-rev).
            gear = SEQ_NEUTRAL;
        }
        pending += 1;
    }
    (gear, refused, blocked)
}

/// Sequential neutral, between first and reverse (1 ↔ N ↔ R): not a gearbox index.
const SEQ_NEUTRAL: i32 = -2;

/// Sequential down to reverse only under this speed (km/h, either way) when the vehicle's own speed is trusted.
const REVERSE_MAX_KMH: f32 = 3.0;

/// Sequential down from first to reverse only under this share of first's top revs at the road speed (a car
/// stopped in first idles at ~12%).
const REVERSE_FROM_FIRST: f32 = 0.25;

/// The limits to write (sequential): both on the held gear, inside what the game itself allows. First holds first:
/// reverse is a shift down from first ([`decide_with`]), never the game's brake-to-reverse.
fn limits(b: &Box_, gear: i32) -> (i32, i32) {
    let gear = if b.reverse >= 0 && b.reverse < b.first && gear == b.reverse {
        clamp(gear, b.lowest, b.highest)
    } else {
        clamp(gear, b.lowest.max(b.first), b.highest.max(b.first))
    };
    (gear, gear)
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

/// The share of gear `g`'s top revs at this road speed, from the road-speed estimate (`speed`, a share of the
/// top speed, see [`speed_fraction`]): `speed * ratio[g] / ratio[top]`. Not from the engine's revs now: with the
/// clutch out or in neutral the engine revs free and says nothing of the road speed. None for a reverse or
/// unknown gear.
fn revs_at_speed(ratios: &[f32], speed: f32, g: i32) -> Option<f32> {
    let r = *ratios.get(usize::try_from(g).ok()?)?;
    let top = *ratios.last()?;
    let share = speed * r / top;
    (share.is_finite() && r > 0.0 && top > 0.0).then_some(share)
}

/// What one update of the player's gearbox gets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Plan {
    /// (highest, lowest) to write for this update; None leaves the game's own.
    limits: Option<(i32, i32)>,
    /// No torque to the wheels after the update (clutch disengaged, or neutral).
    cut: bool,
    /// The clutch slips (never with `cut`): this share of the torque after the update.
    slip: Option<f32>,
    /// Neutral (asked for, or an over-rev refused).
    neutral: bool,
    /// A gear change was refused (over-rev) in this update.
    refused: bool,
    /// Sequential: the gear held after this update, as a driver counts it (-1 R, 1..), for the pedals.
    held: Option<i32>,
    /// A forward gear asked above the highest allowed, to tell (once per request): (asked, held), as a driver
    /// counts them.
    capped: Option<(i32, i32)>,
}

/// A forward gear `asked` (as a driver counts it) while the limits hold `held`: `Some((asked, held))` to tell when
/// it is above and not told yet for this request (`new_request`: a sequential shift up that found no gear left).
fn cap(d: &mut Driver, asked: i32, held: i32, new_request: bool) -> Option<(i32, i32)> {
    if held < 1 || asked <= held {
        d.cap_told = None;
        return None;
    }
    if !new_request && d.cap_told == Some(asked) {
        return None;
    }
    d.cap_told = Some(asked);
    Some((asked, held))
}

/// The line for [`Plan::capped`].
fn cap_line(asked: i32, held: i32) -> String {
    format!("gear {asked} asked: above the highest gear this car allows, held in {held} (never neutral)")
}

/// The plan for one update of the player's (sane) gearbox.
fn plan(b: &Box_, d: &mut Driver, revs: impl Fn(i32) -> Option<f32>) -> Plan {
    let mut p = Plan { cut: d.clutch, ..Plan::default() };
    match d.cmd {
        GearCommand::Automatic => {}
        GearCommand::Sequential(_) => {
            // Shifts down wait while the road speed is unknown (the over-rev check would pass blind).
            let pending = if !d.speed_known && d.pending < 0 { 0 } else { std::mem::take(&mut d.pending) };
            let stopped = d.speed.map(|v| v.abs() < REVERSE_MAX_KMH);
            let (gear, refused, blocked) = decide_full(b, d.held, pending, revs, stopped);
            d.held = gear;
            p.refused = refused > 0;
            if gear == SEQ_NEUTRAL {
                // Neutral, as the H-pattern's (the limits and the cut below).
                p.neutral = true;
                p.held = Some(0);
            } else {
                let lim = limits(b, gear);
                p.limits = Some(lim);
                // The gear the limits hold (a mission forbidding reverse holds first), as a driver counts it.
                let held = b.gear_of(lim.0);
                p.held = Some(held);
                // Up past the top, or held above the game's highest allowed: the highest allowed forward gear.
                p.capped = cap(d, b.gear_of(gear).saturating_add(blocked), held, blocked > 0);
            }
        }
        GearCommand::Hold(n) => {
            let target = if d.refused_hold == Some(n) { None } else { hold_index(b, n) };
            match target {
                // A downshift with no road-speed estimate yet (just found, the clutch in): waits, the game keeps
                // its own gear for this update.
                Some(g) if d.checked != Some(g) && !d.speed_known && g >= b.first && g < b.engaged => {}
                // Checked once, when the target changes (as Manual-6 checked at the moment of the shift).
                Some(g) if d.checked != Some(g) && over_revs(b, g, &revs) => {
                    d.refused_hold = Some(n);
                    d.checked = None;
                    p.refused = true;
                    p.neutral = true;
                }
                Some(g) => {
                    d.checked = Some(g);
                    d.held = g;
                    let lim = hold_limits(b, g);
                    p.limits = Some(lim);
                    // Above the box's top or the game's highest allowed: its highest allowed forward gear (run 7:
                    // 2nd in a box allowing 1st only), never neutral.
                    p.capped = if n > 0 { cap(d, n, b.gear_of(lim.0), false) } else { None };
                }
                None => {
                    d.checked = None;
                    p.neutral = true;
                }
            }
        }
    }
    if p.neutral {
        // Neutral is the clutch's mechanism: no torque after the update.
        p.cut = true;
        p.limits = Some(neutral_limits(b));
    }
    p.slip = if p.cut { None } else { d.slip };
    p
}

/// The road-speed estimate kept between updates of the player's gearbox: a share of the top speed (NaN: unknown),
/// when it was made (ms), and what it reads at idle in the engaged gear.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpeedMemo {
    speed: f32,
    at: u64,
    idle: f32,
}

/// What one update of the player's gearbox decides.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct UpdateOut {
    plan: Plan,
    /// The held gear index (H-pattern, not neutral), for the hold watch.
    hold_target: Option<i32>,
    /// Flips of the held gear worth a line.
    flips: Option<u32>,
    /// The gear to show (-1 R, 0 N, 1..).
    gear: i32,
}

/// The per-update work on the player's (sane) gearbox at `now`: the speed estimate, the plan, the hold watch.
///
/// Run 6: the game updates the player's gearbox several times per frame (~126/s, ~4 within 4 ms, from the same
/// caller), so nothing here counts updates. The estimate is time-stamped and decayed by time; a sequential shift is
/// consumed once (`plan` takes the pending count); an over-rev refusal is decided once per target (then neutral
/// until the command changes); the hold watch counts the game's moves off a held gear (an engaged-gear change, not
/// an update) in a time window. Repeating an update with the same inputs decides the same.
#[allow(clippy::too_many_arguments)]
fn per_update(
    b: &Box_,
    ratios: &[f32],
    idle: f32,
    redline: f32,
    revs_now: f32,
    now: u64,
    d: &mut Driver,
    memo: &mut SpeedMemo,
    watch: &mut HoldWatch,
) -> UpdateOut {
    // The over-rev check uses the road-speed estimate (as of the last updates, decayed while not engaged), not
    // the engine's revs now (free with the clutch out or in neutral). Unknown (NaN) since the car was found until
    // an update can give one: seeded now unless the clutch is in.
    let est = estimate(b, ratios, idle, redline, revs_now);
    if memo.speed.is_nan() && !d.clutch && d.slip.is_none() {
        if let Some((f, at_idle)) = est {
            *memo = SpeedMemo { speed: f, at: now, idle: at_idle };
        }
    }
    let speed = (!memo.speed.is_nan()).then(|| decayed(memo.speed, now.saturating_sub(memo.at)));
    d.speed_known = speed.is_some();
    let p = plan(b, d, |g| speed.and_then(|s| revs_at_speed(ratios, s, g)));
    let hold_target = match d.cmd {
        GearCommand::Hold(_) if !p.neutral => Some(d.held),
        _ => None,
    };
    let flips = watch.see(hold_target, b.engaged, now);
    // Engaged in a gear, not shifting, drive in: the revs give the road speed.
    if !p.cut && p.slip.is_none() {
        if let Some((f, at_idle)) = est {
            *memo = SpeedMemo { speed: f, at: now, idle: at_idle };
        }
    }
    UpdateOut { plan: p, hold_target, flips, gear: if p.neutral { 0 } else { b.shown() } }
}

/// Watches a held gear (H-pattern `Hold`) for the game moving off it on its own between our updates (run 3:
/// reverse held under the throttle, the game put first back in every ~60 ms). A flip: the same gear held, the
/// last update's entry found it engaged, this one finds another. A normal shift (a new target, engaged a moment
/// later) is no flip.
#[derive(Debug, Default)]
struct HoldWatch {
    /// The last entry's target and engaged gear.
    last: Option<(Option<i32>, i32)>,
    /// Flips counted since `window` (ms).
    window: u64,
    flips: u32,
    /// When last told (ms), if ever.
    told: Option<u64>,
}

/// The [`HoldWatch`] window and its minimum flips to tell (once per window at most).
const FLIP_WINDOW_MS: u64 = 3000;
const FLIP_MIN: u32 = 3;

impl HoldWatch {
    const fn new() -> Self {
        HoldWatch { last: None, window: 0, flips: 0, told: None }
    }

    /// One update's entry: the held gear index (`None`: nothing held) and the engaged one. `Some(flips)` (in the
    /// last 3 s) when worth a log line: at least 3 flips, at most once per 3 s.
    fn see(&mut self, target: Option<i32>, engaged: i32, now: u64) -> Option<u32> {
        let flipped = matches!(
            (self.last, target),
            (Some((Some(t0), e0)), Some(t)) if t0 == t && e0 == t && engaged != t
        );
        self.last = Some((target, engaged));
        if !flipped {
            return None;
        }
        if self.flips == 0 || now.saturating_sub(self.window) >= FLIP_WINDOW_MS {
            self.window = now;
            self.flips = 0;
        }
        self.flips += 1;
        let quiet = self.told.is_none_or(|t| now.saturating_sub(t) >= FLIP_WINDOW_MS);
        if self.flips >= FLIP_MIN && quiet {
            self.told = Some(now);
            return Some(self.flips);
        }
        None
    }
}

/// The game's own drive state, while the clutch (or neutral) replaced it after an update: put back at that
/// gearbox's next entry, so its own logic never sees ours.
/// Several gearboxes can be waiting (the player's car changed while the drive was cut): one slot each, oldest
/// first.
#[derive(Debug)]
struct DriveCut {
    saved: [Option<(u64, i32)>; DRIVE_SLOTS],
    /// The game's own clutch value of the gearboxes whose clutch a slip replaced.
    clutches: [Option<(u64, f32)>; DRIVE_SLOTS],
    /// An entry was dropped to make room (that gearbox keeps our state until the game's next shift).
    evicted: bool,
}

const DRIVE_SLOTS: usize = 4;

impl DriveCut {
    const fn new() -> Self {
        DriveCut { saved: [None; DRIVE_SLOTS], clutches: [None; DRIVE_SLOTS], evicted: false }
    }

    /// Whether any gearbox waits for its state (the hook skips the lock otherwise).
    fn any(&self) -> bool {
        self.saved.iter().any(Option::is_some)
    }

    /// At an update's entry: the state to put back in `gb`, if ours replaced it.
    fn entered(&mut self, gb: u64) -> Option<i32> {
        let i = self.saved.iter().position(|s| matches!(s, Some((g, _)) if *g == gb))?;
        let state = self.saved[i].map(|s| s.1);
        // Keep the others in order, oldest first.
        self.saved[i..].rotate_left(1);
        self.saved[DRIVE_SLOTS - 1] = None;
        state
    }

    /// At an update's entry: the clutch value to put back in `gb`, if a slip replaced it.
    fn entered_clutch(&mut self, gb: u64) -> Option<f32> {
        let slot = self.clutches.iter_mut().find(|s| matches!(s, Some((g, _)) if *g == gb))?;
        slot.take().map(|s| s.1)
    }

    /// At an update's return with `gb`'s own drive state, held byte and clutch value, for a clutch slipping at
    /// `share`: the clutch value to write (with [`DRIVE_SLIP`] as the state). None: leave the gearbox alone, the game
    /// gives no torque already or its numbers are not a clutch's.
    fn slipped(&mut self, gb: u64, own: i32, held: bool, own_clutch: f32, share: f32) -> Option<f32> {
        if !own_clutch.is_finite() || !(-0.01..=1.5).contains(&own_clutch) {
            return None;
        }
        let gives = match own {
            0 | DRIVE_SLIP => true,
            1 | 2 => !held,
            _ => false,
        };
        if !gives {
            return None;
        }
        self.returned(gb, own, true)?;
        if !self.clutches.iter().any(|s| matches!(s, Some((g, _)) if *g == gb)) {
            match self.clutches.iter_mut().find(|s| s.is_none()) {
                Some(slot) => *slot = Some((gb, own_clutch)),
                None => {
                    self.clutches.rotate_left(1);
                    self.clutches[DRIVE_SLOTS - 1] = Some((gb, own_clutch));
                }
            }
        }
        // The game's own slip (a shift of its own) still applies under ours.
        Some(if own == DRIVE_SLIP { share * own_clutch.clamp(0.0, 1.0) } else { share })
    }

    /// At an update's return, with `gb`'s own drive state: the state to write instead, if `cut`.
    fn returned(&mut self, gb: u64, own: i32, cut: bool) -> Option<i32> {
        if !cut || !(0..=4).contains(&own) {
            return None;
        }
        if self.saved.iter().any(|s| matches!(s, Some((g, _)) if *g == gb)) {
            // Not restored since our last cut: no entry of it came in between, so `own` is ours (another update
            // of it was under way at the same time, a prediction sim). The game's saved state stays.
        } else if let Some(slot) = self.saved.iter_mut().find(|s| s.is_none()) {
            *slot = Some((gb, own));
        } else {
            self.saved.rotate_left(1);
            self.saved[DRIVE_SLOTS - 1] = Some((gb, own));
            self.evicted = true;
        }
        Some(DRIVE_NONE)
    }
}

/// The game's own gear limits of the player's gearboxes while one of our updates holds ours in them: a second update
/// of the same gearbox starting before the first returns (a prediction sim on another thread) reads ours at its
/// entry, and must neither take them for the game's nor leave them there. The hook reads the limits, holds and
/// writes ours in one critical section of [`LIMITS`], and releases and writes back in another: only the last
/// update of a gearbox to return puts the game's back (an earlier one would pull ours out under the other).
#[derive(Debug, Default)]
struct LimitGuard {
    /// (gearbox, the game's highest and lowest, updates under way).
    saved: [Option<(u64, i32, i32, u32)>; DRIVE_SLOTS],
}

impl LimitGuard {
    const fn new() -> Self {
        LimitGuard { saved: [None; DRIVE_SLOTS] }
    }

    /// At an update's entry with `(highest, lowest)` read there: the game's own (the saved ones while another
    /// update of `gb` holds ours in them).
    fn game_limits(&self, gb: u64, at_entry: (i32, i32)) -> (i32, i32) {
        self.saved.iter().flatten().find(|s| s.0 == gb).map_or(at_entry, |s| (s.1, s.2))
    }

    /// Ours are about to be written for an update of `gb`, whose limits read now (in the same critical section)
    /// are `now`: the game's own, kept until the last such update returns.
    fn hold(&mut self, gb: u64, now: (i32, i32)) -> (i32, i32) {
        let game = self.game_limits(gb, now);
        if let Some(s) = self.saved.iter_mut().flatten().find(|s| s.0 == gb) {
            s.3 += 1;
        } else if let Some(slot) = self.saved.iter_mut().find(|s| s.is_none()) {
            *slot = Some((gb, game.0, game.1, 1));
        }
        // Full (more than 4 gearboxes under way at once): as before the guard, the update restores what it read.
        game
    }

    /// An update of `gb` returned (`fallback`: the game's limits as its hold gave them): the limits to write back
    /// now, None while another update of `gb` still holds ours.
    fn release(&mut self, gb: u64, fallback: (i32, i32)) -> Option<(i32, i32)> {
        let Some(slot) = self.saved.iter_mut().find(|s| matches!(s, Some(s) if s.0 == gb)) else {
            return Some(fallback);
        };
        let (_, hi, lo, n) = (*slot)?;
        if n > 1 {
            *slot = Some((gb, hi, lo, n - 1));
            return None;
        }
        *slot = None;
        Some((hi, lo))
    }
}

/// Log lines from the game's threads, written by the runtime's thread ([`drain_log`]): no file work there.
static LOG_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());
const LOG_QUEUE_MAX: usize = 64;

/// From a game thread: queues a log line, never blocking (dropped if the queue is busy or full).
fn queue_log(line: String) {
    let mut q = match LOG_QUEUE.try_lock() {
        Ok(q) => q,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if q.len() < LOG_QUEUE_MAX {
        q.push(line);
    }
}

/// The gearbox's queued log lines (car found, gear changes, refusals), oldest first. Call from the runtime's
/// thread each tick and write them to the log.
pub fn drain_log(mut f: impl FnMut(&str)) {
    let lines: Vec<String> = LOG_QUEUE.lock().unwrap_or_else(PoisonError::into_inner).drain(..).collect();
    for line in &lines {
        f(line);
    }
}

/// `a - b` as `+0x..` or `-0x..`.
fn signed_hex(a: u64, b: u64) -> String {
    if a >= b {
        format!("+{:#x}", a - b)
    } else {
        format!("-{:#x}", b - a)
    }
}

/// Calibration of the vehicle → gearbox link (for phase 1.5, not relied on yet): on acquisition the hook asks
/// for a scan of the vehicle; the poller thread runs it ([`calibrate_pending`]), never a game thread.
static CALIBRATION: Mutex<Option<(u64, u64)>> = Mutex::new(None);
/// How far into the `CVehicle` the scan looks, how far below the gearbox a pointer may point (a structure
/// holding the gearbox), and how many hits are logged.
const SCAN_LEN: u64 = 0x4000;
const SCAN_WITHIN: u64 = 0x400;
const SCAN_MAX_HITS: usize = 32;

/// From the game thread: asks for a scan (dropped if the request is busy).
fn request_calibration(vehicle: u64, gearbox: u64) {
    match CALIBRATION.try_lock() {
        Ok(mut c) => *c = Some((vehicle, gearbox)),
        Err(std::sync::TryLockError::Poisoned(p)) => *p.into_inner() = Some((vehicle, gearbox)),
        Err(std::sync::TryLockError::WouldBlock) => {}
    }
}

/// A qword read in the vehicle that points at the gearbox (`Some(0)`) or at most [`SCAN_WITHIN`] below it
/// (`Some(gearbox - value)`).
fn scan_hit(value: u64, gearbox: u64) -> Option<u64> {
    (value != 0 && value <= gearbox && gearbox - value < SCAN_WITHIN).then(|| gearbox - value)
}

/// The scan's hits: `(offset in the vehicle, gearbox - pointer)` for each qword `read(offset)` gives.
fn scan(gearbox: u64, read: impl Fn(u64) -> Option<u64>) -> Vec<(u64, u64)> {
    (0..SCAN_LEN)
        .step_by(8)
        .filter_map(|off| read(off).and_then(|v| scan_hit(v, gearbox)).map(|d| (off, d)))
        .collect()
}

/// From the poller thread: runs the pending calibration scan, if any, and logs its hits.
#[cfg(windows)]
pub(crate) fn calibrate_pending() {
    let Some((vehicle, gearbox)) = CALIBRATION.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    let hits = scan(gearbox, |off| checked::<u64>(vehicle + off));
    for (off, delta) in hits.iter().take(SCAN_MAX_HITS) {
        if *delta == 0 {
            log::line(format!("calibration: vehicle+{off:#x} points at the gearbox"));
        } else {
            log::line(format!("calibration: vehicle+{off:#x} points {delta:#x} below the gearbox"));
        }
    }
    log::line(format!(
        "calibration: vehicle {vehicle:#x} scanned 0..{SCAN_LEN:#x}, {} hit(s){}",
        hits.len(),
        if hits.len() > SCAN_MAX_HITS { " (first 32 logged)" } else { "" }
    ));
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

/// The road-speed estimate from one update: `(speed, idle reading)` as shares of the top speed (see
/// [`speed_fraction`]), when the box is engaged in a gear (forward or reverse), not shifting, and the engine's
/// numbers look like an engine. None otherwise (the revs then say nothing of the road speed).
fn estimate(b: &Box_, ratios: &[f32], idle: f32, redline: f32, revs_now: f32) -> Option<(f32, f32)> {
    let engine_ok = redline > idle && idle > 0.0 && revs_now >= 0.0 && revs_now <= 1.5 * redline;
    let in_gear = b.engaged >= b.first || (b.reverse >= 0 && b.engaged == b.reverse);
    if !(engine_ok && in_gear && b.engaged == b.wanted) {
        return None;
    }
    let now_ratio = *ratios.get(usize::try_from(b.engaged).ok()?)?;
    let top = *ratios.last()?;
    let f = speed_fraction(revs_now, redline, now_ratio, top)?;
    Some((f, speed_fraction(idle, redline, now_ratio, top).unwrap_or(0.0)))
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
    slip: Option<f32>,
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
    let size = std::mem::size_of::<T>();
    let mut buf = [0u8; 8];
    if size > buf.len() || !pointer_ok(at & !7) || !crate::image::read_into(at as usize, &mut buf[..size]) {
        return None;
    }
    // SAFETY: `size` bytes of `T` (u16/u32/u64: any bit pattern is valid) copied into our buffer.
    Some(unsafe { (buf.as_ptr() as *const T).read_unaligned() })
}

/// The `car found` line: the gearbox, its gears, and the handling flags (to tell vehicle classes apart).
#[cfg(windows)]
fn log_found(gb: u64, b: &Box_, why: &str) {
    let handling: Option<u64> = checked(gb + HANDLING);
    let flags: Option<u32> = handling.filter(|h| pointer_ok(*h)).and_then(|h| checked(h + HANDLING_FLAGS));
    let count: Option<u16> = handling.filter(|h| pointer_ok(*h)).and_then(|h| checked(h + HANDLING_GEARS));
    queue_log(format!(
        "car found ({why}): gearbox {gb:#x}, {} gear indices (reverse {}, first {}, allowed {}..={}), handling {} flags {} gear count {}",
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
    // The drive state the clutch replaced after the last update: the game's own back first (no lock when no
    // gearbox waits for one).
    if DRIVE_ANY.load(SeqCst) {
        let (own, clutch) = {
            let mut cut = DRIVE.lock().unwrap_or_else(PoisonError::into_inner);
            let own = (cut.entered(gb), cut.entered_clutch(gb));
            DRIVE_ANY.store(cut.any(), SeqCst);
            own
        };
        if let Some(value) = clutch {
            // SAFETY: as below.
            unsafe { wr(gb, DRIVE_CLUTCH, value) };
        }
        if let Some(state) = own {
            // SAFETY: the gearbox the title is about to update.
            unsafe { wr(gb, DRIVE_STATE, state) };
        }
    }
    // The player's vehicle and its handle as the poller published them (0 unless driving a car or a quad), then the
    // exact link and its gearbox's handling pointer: in this order (the poller clears the link before it publishes
    // another vehicle, and stores the handling before the link).
    let (vehicle, handle) = crate::player::wheel_vehicle_and_handle();
    let link = if vehicle != 0 { crate::player::player_gearbox() } else { 0 };
    let link_handling = if link != 0 { crate::player::player_handling() } else { 0 };
    let shadow = link != 0 && SHADOW_ON.load(Relaxed);
    if link != 0 && gb != link {
        // With the link every other gearbox is nobody's: never commanded. Counted during the link's first minute,
        // watched by the shadow finder during its first 30 s; otherwise nothing more (not even the clock).
        if !STATS_ON.load(Relaxed) && !shadow {
            return;
        }
        let now = ms();
        if STATS_ON.load(Relaxed) {
            COUNTS.other(gb, now);
        }
        if !shadow {
            return;
        }
    }
    let now = ms();
    if link != 0 && gb == link && STATS_ON.load(Relaxed) {
        COUNTS.matched(now, regs.ret == IMAGE_BASE.load(Relaxed).wrapping_add(link::RET_RVA));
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
    let rt = f32::from_bits(TRIGGERS[1].load(Relaxed));
    let shut = b.engaged != b.wanted || (redline > 0.0 && revs_now >= 0.95 * redline);
    // SAFETY: the gearbox the title is about to update (its handling pointer, compared in the finder's links).
    let handling: u64 = unsafe { rd(gb, HANDLING) };
    let verdict = match link_verdict(gb, handling, link, link_handling) {
        // The exact link: the linked gearbox is the player's, every other one nobody's (the finder only shadows).
        Some(v) => {
            if shadow {
                shadow_see(vehicle, handle, gb, handling, throttle, rt, shut, now, link);
            }
            v
        }
        // No link (another build, or a vehicle whose chain does not check out): the throttle finder.
        None => {
            let mut finder = FINDER.lock().unwrap_or_else(PoisonError::into_inner);
            finder.see(vehicle, handle, gb, handling, throttle, rt, shut, now)
        }
    };
    if verdict.acquired && !verdict.commanded {
        // Latched by edges, not confirmed yet: told, never controlled (no limits, no cut, not the player's car).
        queue_log(format!(
            "car found (its throttle followed RT pressed fully and let go 3 times, {:?} ms behind it; not controlled \
             until confirmed): gearbox {gb:#x}",
            verdict.lags
        ));
    }
    let Some(Claim { found, resumed, previous, fresh }) = claim(&verdict, gb, vehicle, now) else {
        return;
    };
    // A parked (linked) car moving again: the same car, nothing reset (one atomic load unless it was asleep).
    if ASLEEP.load(SeqCst) && ASLEEP.swap(false, SeqCst) {
        if let Some(line) = NAP.lock().unwrap_or_else(PoisonError::into_inner).wake(now) {
            queue_log(line);
        }
    }
    if found || fresh {
        {
            // Under the driver's lock, as the per-update work loads and stores the estimate: an overlapping update
            // of this gearbox never mixes this reset with its own memo.
            let mut d = DRIVER.lock().unwrap_or_else(PoisonError::into_inner);
            d.found();
            // No road-speed estimate for this car yet (seeded below from this update when it can be): a downshift
            // waits for one rather than passing the over-rev check on a stale or zero estimate.
            SPEED.store(f32::NAN.to_bits(), Relaxed);
            IDLE_SPEED.store(0f32.to_bits(), Relaxed);
            SPEED_AT.store(now, Relaxed);
            SEQ_HELD.store(i32::MIN, Relaxed);
            SHAPE.store(0, Relaxed);
            SHAPE_TOLD.store(0, Relaxed);
            SHAPES_SEEN.lock().unwrap_or_else(PoisonError::into_inner).clear();
        }
        LOGGED_GEAR.store(i32::MIN, Relaxed);
        let why: String = match verdict.how {
            _ if verdict.confirmed => {
                "confirmed after RT pressed fully and let go: a strong streak or 3 more steady edges; remembered \
                 for this vehicle"
                    .to_owned()
            }
            How::Remembered if resumed && previous == gb => "its gearbox updates again".to_owned(),
            How::Remembered => "the gearbox this vehicle had".to_owned(),
            How::Tracking => "its throttle follows the part-pressed RT".to_owned(),
            How::Edges => format!(
                "its throttle followed RT pressed fully and let go 3 times, {:?} ms behind it",
                verdict.lags
            ),
            How::Link if resumed && previous == gb => "its gearbox updates again (exact link)".to_owned(),
            How::Link => "exact link: this vehicle's drivetrain".to_owned(),
            How::Not if resumed => "its gearbox updates again".to_owned(),
            How::Not => "seen again".to_owned(),
        };
        log_found(gb, &b, &why);
    }
    // The vehicle-gearbox line and the calibration scan, once per vehicle: when first controlled.
    if (verdict.acquired && verdict.how != How::Remembered) || verdict.confirmed {
        queue_log(format!("vehicle {vehicle:#x} gearbox {gb:#x} (gearbox - vehicle = {})", signed_hex(gb, vehicle)));
        request_calibration(vehicle, gb);
    }
    // The game's own limits: another update of this gearbox may hold ours in them right now (a prediction sim).
    let (highest, lowest) =
        LIMITS.lock().unwrap_or_else(PoisonError::into_inner).game_limits(gb, (b.highest, b.lowest));
    let b = Box_ { highest, lowest, ..b };
    if !b.sane() {
        return;
    }
    // The gear count and the game's allowed range, re-read at every update (run 7: a box found with 1st only):
    // changes told, rate-limited; one load and compare when nothing changed.
    let shape = shape_of(&b);
    SHAPE.store(shape, Relaxed);
    let told = SHAPE_TOLD.load(Relaxed);
    if told != shape {
        let mut seen = SHAPES_SEEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(line) = shape_news(told, shape, SHAPE_TOLD_AT.load(Relaxed), now, seen.as_slice()) {
            // One overlapping update tells it.
            if SHAPE_TOLD.compare_exchange(told, shape, Relaxed, Relaxed).is_ok() {
                seen.add(shape);
                SHAPE_TOLD_AT.store(now, Relaxed);
                if let Some(line) = line {
                    queue_log(line);
                }
            }
        }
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
    // The estimate, the plan and the hold watch: safe to run several times per frame (run 6: the player's gearbox
    // updates ~126/s, ~4 per frame within 4 ms; see `per_update`).
    let out = {
        // Under the driver's lock: an overlapping update of this gearbox (a prediction sim on another thread) loads
        // and stores the estimate only after this one is done with it.
        let mut d = DRIVER.lock().unwrap_or_else(PoisonError::into_inner);
        let mut watch = HOLD_WATCH.lock().unwrap_or_else(PoisonError::into_inner);
        let mut memo = SpeedMemo {
            speed: f32::from_bits(SPEED.load(Relaxed)),
            at: SPEED_AT.load(Relaxed),
            idle: f32::from_bits(IDLE_SPEED.load(Relaxed)),
        };
        let out = per_update(&b, ratios, idle, redline, revs_now, now, &mut d, &mut memo, &mut watch);
        SPEED.store(memo.speed.to_bits(), Relaxed);
        SPEED_AT.store(memo.at, Relaxed);
        IDLE_SPEED.store(memo.idle.to_bits(), Relaxed);
        out
    };
    let (p, hold_target, gear) = (out.plan, out.hold_target, out.gear);
    // The game moving off a held gear between our updates (run 3: R and 1 every ~60 ms): what it sets, rate-limited.
    if let (Some(flips), Some(target), Some((hi, lo))) = (out.flips, hold_target, p.limits) {
        queue_log(format!(
            "hold: the game left the held index {target} {flips} times in 3 s (at entry engaged {}, wanted {}); \
             our limits {lo}..={hi}, the game's {}..={}; throttle {throttle:.2}, triggers LT {:.2} RT {:.2}",
            b.engaged,
            b.wanted,
            b.lowest,
            b.highest,
            f32::from_bits(TRIGGERS[0].load(Relaxed)),
            f32::from_bits(TRIGGERS[1].load(Relaxed)),
        ));
    }
    // The car's state for the runtime.
    CAR_RPM.store((revs_now * RPM).max(0.0).to_bits(), Relaxed);
    CAR_TOP.store((redline * RPM).max(0.0).to_bits(), Relaxed);
    CAR_GEAR.store(gear, Relaxed);
    SEQ_HELD.store(p.held.unwrap_or(i32::MIN), Relaxed);
    if LOGGED_GEAR.swap(gear, Relaxed) != gear {
        queue_log(format!("gear {}", gear_name(gear)));
    }
    if p.refused {
        REFUSED.store(true, Relaxed);
        queue_log("refused: that gear would over-rev".to_owned());
    }
    if let Some((asked, held)) = p.capped {
        queue_log(cap_line(asked, held));
    }
    if p.limits.is_none() && !p.cut && p.slip.is_none() {
        return;
    }
    let game = p.limits.map(|(highest, lowest)| {
        // Read, hold and write in one critical section: another update of this gearbox cannot slip in between.
        let mut guard = LIMITS.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the player's gearbox during its update; restored on return.
        unsafe {
            let game = guard.hold(gb, (rd(gb, HIGHEST), rd(gb, LOWEST)));
            wr(gb, HIGHEST, highest);
            wr(gb, LOWEST, lowest);
            game
        }
    });
    UNDER_WAY.with(|u| u.borrow_mut().push(UnderWay { ret: regs.ret, gb, limits: game, cut: p.cut, slip: p.slip }));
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
        if let Some(game) = u.limits {
            // The game's own, written back in the same critical section, by the last update of it to return.
            let mut guard = LIMITS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((highest, lowest)) = guard.release(u.gb, game) {
                wr(u.gb, HIGHEST, highest);
                wr(u.gb, LOWEST, lowest);
            }
        }
        // The clutch disengaged or neutral: no torque to the wheels for the rest of this step (the drivetrain
        // after the update reads the drive state); the game's own state goes back at the next update's entry.
        if u.cut {
            let own: i32 = rd(u.gb, DRIVE_STATE);
            let (ours, evicted) = {
                let mut cut = DRIVE.lock().unwrap_or_else(PoisonError::into_inner);
                let r = (cut.returned(u.gb, own, true), std::mem::take(&mut cut.evicted));
                DRIVE_ANY.store(cut.any(), SeqCst);
                r
            };
            if let Some(state) = ours {
                wr(u.gb, DRIVE_STATE, state);
            }
            static EVICTION_LOGGED: AtomicBool = AtomicBool::new(false);
            if evicted && !EVICTION_LOGGED.swap(true, Relaxed) {
                queue_log("drive state: more than 4 gearboxes waiting, the oldest keeps no torque until its next shift".to_owned());
            }
        }
        // The clutch slipping: the game's own "torque times the clutch" state, undone at the next update's entry.
        if let Some(share) = u.slip.filter(|_| !u.cut) {
            let own: i32 = rd(u.gb, DRIVE_STATE);
            let held: u8 = rd(u.gb, DRIVE_HELD);
            let own_clutch: f32 = rd(u.gb, DRIVE_CLUTCH);
            let ours = {
                let mut cut = DRIVE.lock().unwrap_or_else(PoisonError::into_inner);
                let r = cut.slipped(u.gb, own, held != 0, own_clutch, share);
                DRIVE_ANY.store(cut.any(), SeqCst);
                r
            };
            if let Some(value) = ours {
                wr(u.gb, DRIVE_CLUTCH, value);
                wr(u.gb, DRIVE_STATE, DRIVE_SLIP);
            }
            // At most one line every 2 s, for checking in game.
            static TOLD_AT: AtomicU64 = AtomicU64::new(0);
            let now = ms();
            if now.saturating_sub(TOLD_AT.load(Relaxed)) >= 2000 {
                TOLD_AT.store(now, Relaxed);
                queue_log(match ours {
                    Some(value) => format!("clutch bite: slipping at {value:.2} (the game's drive state {own}, held {held}, its clutch {own_clutch:.3})"),
                    None => format!("clutch bite: left alone (the game's drive state {own}, held {held}, its clutch {own_clutch:.3})"),
                });
            }
        }
    }
}

/// Waits (polling every 50 ms, up to 10 minutes) for the title image with the gearbox prologue, then hooks the
/// gearbox update. Call from a background thread. On timeout or other bytes: logs, returns `Err`, changes nothing.
/// With `steer_direct` (the ini at start) it also hooks the steering function ([`crate::steering`]; its own checks,
/// its own log lines, independent of the gearbox hook's outcome), and with `wheel_anim` the cabin wheel's call
/// ([`crate::wheel_anim`], the same way).
///
/// # Safety
/// Patches the title's code: call once, from our own thread.
/// The title image the gearbox is hooked in; 0 until then.
#[cfg(windows)]
pub(crate) fn image_base() -> usize {
    IMAGE_BASE.load(Relaxed) as usize
}

#[cfg(windows)]
pub unsafe fn install(steer_direct: bool, wheel_anim: bool) -> Result<(), String> {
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
    // The player-vehicle poller (memory reads only): the wheel works only while the player drives a car.
    crate::player::start(base);
    // SAFETY: called once, from this install thread (the caller's promise).
    unsafe { crate::steering::install(base, steer_direct) };
    // SAFETY: as above. With `wheel_anim` (the ini at start): the cabin wheel's call ([`crate::wheel_anim`]).
    unsafe { crate::wheel_anim::install(base, wheel_anim) };
    let stub = match callhook::after_stub(update_returned) {
        Ok(stub) => stub,
        Err(e) => return fail(format!("gearbox not hooked: no return stub ({e})")),
    };
    AFTER.store(stub, Relaxed);
    IMAGE_BASE.store(base as u64, Relaxed);
    // SAFETY: the image's code, its prologue just checked (`hook_entry` checks it again).
    if let Err(e) = unsafe { callhook::hook_entry(base + UPDATE, &UPDATE_PROLOGUE, update_entered) } {
        return fail(format!("gearbox not hooked: {e}"));
    }
    log::line(format!("gearbox hooked at base+{UPDATE:#x} (base {base:#x})"));
    log::line("electric (gearless) cars never reach the gearbox hook: steering and pedals work in them, no gearbox (phase 1 limit)");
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
    fn a_slipping_clutch_replaces_the_drive_and_gives_it_back() {
        let mut c = DriveCut::new();
        assert_eq!(c.slipped(7, 0, false, 1.0, 0.4), Some(0.4));
        assert_eq!(c.entered(7), Some(0));
        assert_eq!(c.entered_clutch(7), Some(1.0));
        assert_eq!(c.entered_clutch(7), None, "once");
        // The game's own slip stays under ours.
        assert_eq!(c.slipped(7, DRIVE_SLIP, false, 0.5, 0.4), Some(0.2));
        assert_eq!((c.entered(7), c.entered_clutch(7)), (Some(DRIVE_SLIP), Some(0.5)));
        // No torque of its own, or a field that is no clutch: untouched.
        for (own, held, value) in [(DRIVE_NONE, false, 1.0), (1, true, 1.0), (0, false, f32::NAN), (0, false, 900.0), (9, false, 1.0)] {
            assert_eq!(c.slipped(7, own, held, value, 0.4), None);
            assert!(!c.any());
        }
    }

    #[test]
    fn the_plan_slips_only_without_a_cut() {
        let b = gearbox();
        let mut d = Driver::new();
        d.command(GearCommand::Hold(2), false);
        d.slip = Some(0.3);
        assert_eq!(plan(&b, &mut d, |_| None).slip, Some(0.3));
        d.command(GearCommand::Hold(2), true);
        assert_eq!(plan(&b, &mut d, |_| None).slip, None);
        d.command(GearCommand::Hold(0), false);
        assert_eq!(plan(&b, &mut d, |_| None).slip, None, "neutral");
    }

    #[test]
    fn shifts_stay_in_the_forward_range_and_refuse_over_rev() {
        let b = gearbox();
        let free = |_| Some(0.5);
        assert_eq!(decide(&b, -1, 1, free), (3, 0));
        assert_eq!(decide(&b, 6, 2, free), (6, 0));
        // Down from first while rolling (first at half its top revs): neutral, then reverse refused, each step.
        assert_eq!(decide(&b, 1, -3, free), (SEQ_NEUTRAL, 2));
        // Down from 4 to 3 would land at 1.2 of 3rd's top revs: refused.
        assert_eq!(decide(&b, 4, -1, |g| Some(if g == 3 { 1.2 } else { 0.6 })), (4, 1));
        // Unknown revs: allowed.
        assert_eq!(decide(&b, 4, -1, |_| None), (3, 0));
        // In reverse (engaged 0), held unknown (switched to sequential while reversing): starts from reverse.
        let mut r = b;
        r.engaged = 0;
        assert_eq!(decide(&r, -1, 0, free), (0, 0));
    }

    #[test]
    fn limits_hold_the_gear_and_respect_the_games_own() {
        let b = gearbox();
        assert_eq!(limits(&b, 3), (3, 3));
        assert_eq!(limits(&b, 1), (1, 1), "first holds first: reverse is a shift down, not the brake");
        let mut capped = b;
        capped.highest = 2; // a mission caps the car at second
        assert_eq!(limits(&capped, 5), (2, 2));
        let mut no_reverse = b;
        no_reverse.reverse = -1;
        assert_eq!(limits(&no_reverse, 1), (1, 1));
    }

    #[test]
    fn sequential_goes_first_neutral_reverse_when_nearly_stopped() {
        let b = gearbox();
        // Stopped in first: the engine idles, first reads ~12% of its top revs.
        let stopped = |g| Some(if g == 1 { 0.12 } else { 0.05 });
        assert_eq!(decide(&b, 1, -1, stopped), (SEQ_NEUTRAL, 0), "down from first: neutral");
        assert_eq!(decide(&b, SEQ_NEUTRAL, -1, stopped), (0, 0), "down from neutral: reverse");
        assert_eq!(decide(&b, 2, -3, stopped), (0, 0), "2 -> 1 -> N -> R");
        assert_eq!(decide(&b, 2, -4, stopped), (0, 0), "the fourth step stays in R");
        assert_eq!(decide(&b, 0, 1, stopped), (SEQ_NEUTRAL, 0), "up from reverse: neutral");
        assert_eq!(decide(&b, 0, 2, stopped), (1, 0), "R -> N -> 1");
        assert_eq!(decide(&b, SEQ_NEUTRAL, 0, stopped), (SEQ_NEUTRAL, 0), "neutral held");
        assert_eq!(decide(&b, 0, 0, stopped), (0, 0), "reverse held");
        assert_eq!(decide(&b, SEQ_NEUTRAL, -1, |_| None), (0, 0), "unknown speed: allowed");
        // Rolling forward: first -> neutral is allowed, neutral -> reverse refused.
        let rolling = |g| Some(if g == 1 { 0.5 } else { 0.2 });
        assert_eq!(decide(&b, 1, -1, rolling), (SEQ_NEUTRAL, 0));
        assert_eq!(decide(&b, SEQ_NEUTRAL, -1, rolling), (SEQ_NEUTRAL, 1));
        // No reverse: down from neutral stays in neutral, nothing refused.
        let mut nr = b;
        nr.reverse = -1;
        assert_eq!(decide(&nr, 1, -2, stopped), (SEQ_NEUTRAL, 0));
    }

    #[test]
    fn up_from_neutral_takes_the_lowest_gear_the_speed_allows() {
        let b = gearbox();
        assert_eq!(decide(&b, SEQ_NEUTRAL, 1, |_| Some(0.05)), (1, 0), "at a stop: first");
        assert_eq!(decide(&b, SEQ_NEUTRAL, 1, |_| None), (1, 0), "unknown speed: first");
        // Coasting fast: first and second would over-rev, third would not.
        let fast = |g| Some(match g {
            1 => 2.5,
            2 => 1.4,
            3 => 0.9,
            _ => 0.6,
        });
        assert_eq!(decide(&b, SEQ_NEUTRAL, 1, fast), (3, 0));
        assert_eq!(decide(&b, SEQ_NEUTRAL, 2, fast), (4, 0), "a second step goes on up");
        // Every gear over-revs: the top gear.
        assert_eq!(decide(&b, SEQ_NEUTRAL, 1, |_| Some(3.0)), (6, 0));
    }

    #[test]
    fn down_to_reverse_uses_the_signed_speed_when_trusted() {
        let b = gearbox();
        // The revs say stopped, but the vehicle's own speed (trusted) wins: rolling at 5 km/h: refused.
        let idle = |g| Some(if g == 1 { 0.12 } else { 0.05 });
        let n = SEQ_NEUTRAL;
        assert_eq!(decide_with(&b, n, -1, idle, Some(false)), (n, 1));
        assert_eq!(decide_with(&b, n, -1, idle, Some(true)), (0, 0));
        // The revs say rolling (0.5), the speed says stopped: allowed.
        assert_eq!(decide_with(&b, n, -1, |_| Some(0.5), Some(true)), (0, 0));
        // No trusted speed: the revs, as `decide`.
        assert_eq!(decide_with(&b, n, -1, |_| Some(0.5), None), (n, 1));
        // Other downshifts keep the over-rev check whatever the speed says.
        assert_eq!(decide_with(&b, 4, -1, |g| Some(if g == 3 { 1.2 } else { 0.6 }), Some(true)), (4, 1));
    }

    #[test]
    fn gear_of_counts_like_a_driver() {
        let b = gearbox();
        assert_eq!((b.gear_of(0), b.gear_of(1), b.gear_of(2), b.gear_of(6)), (-1, 1, 2, 6));
        let mut no_reverse = b;
        no_reverse.reverse = -1;
        assert_eq!(no_reverse.gear_of(0), 0, "below first, no reverse: neutral");
        assert_eq!(b.shown(), b.gear_of(b.engaged));
    }

    #[test]
    fn sequential_plan_publishes_the_held_gear() {
        let mut b = gearbox();
        b.engaged = 1;
        let stopped = |g| Some(if g == 1 { 0.12 } else { 0.05 });
        let mut d = Driver::new();
        d.command(GearCommand::Sequential(-1), false);
        let p = plan(&b, &mut d, stopped);
        assert_eq!((p.held, p.neutral, p.cut), (Some(0), true, true), "down from first: neutral, the drive cut");
        assert_eq!(p.limits, Some(neutral_limits(&b)));
        d.command(GearCommand::Sequential(-1), false);
        let p = plan(&b, &mut d, stopped);
        assert_eq!(p.held, Some(-1), "down from neutral: R held, before the game engages it");
        assert_eq!((p.limits, p.neutral), (Some((0, 0)), false));
        d.command(GearCommand::Sequential(1), false);
        assert_eq!(plan(&b, &mut d, stopped).held, Some(0), "up from R: neutral");
        d.command(GearCommand::Sequential(1), false);
        assert_eq!(plan(&b, &mut d, stopped).held, Some(1));
        d.command(GearCommand::Sequential(1), false);
        assert_eq!(plan(&b, &mut d, stopped).held, Some(2));
        // H-pattern and automatic: nothing held to publish.
        d.command(GearCommand::Hold(3), false);
        assert_eq!(plan(&b, &mut d, stopped).held, None);
        d.command(GearCommand::Automatic, false);
        assert_eq!(plan(&b, &mut d, stopped).held, None);
        // A mission forbids reverse (lowest 1): R asked, first held by the limits: first is published.
        let mut capped = gearbox();
        capped.engaged = 1;
        capped.lowest = 1;
        let mut d = Driver::new();
        d.command(GearCommand::Sequential(-1), false);
        assert_eq!(plan(&capped, &mut d, stopped).held, Some(0), "first: neutral");
        d.command(GearCommand::Sequential(-1), false);
        let p = plan(&capped, &mut d, stopped);
        assert_eq!((p.limits, p.held), (Some((1, 1)), Some(1)));
    }

    #[test]
    fn limits_in_reverse_hold_reverse_inside_the_games_own() {
        let b = gearbox();
        assert_eq!(limits(&b, 0), (0, 0));
        let mut no_reverse_allowed = b;
        no_reverse_allowed.lowest = 1;
        assert_eq!(limits(&no_reverse_allowed, 0), (1, 1));
    }

    #[test]
    fn no_trigger_to_compare_is_no_evidence() {
        assert_eq!(evidence(0.6, f32::NAN, false), Evidence::Nothing);
        assert_eq!(evidence(0.0, f32::NAN, false), Evidence::Nothing);
        assert_eq!(evidence(1.0, f32::NAN, true), Evidence::Nothing);
        // Reversing with the pedals remapped (throttle on the game's LT): the player keeps its place, and the
        // throttle's edges (no trigger level) count for nobody.
        let mut f = finder();
        assert!(strong(&mut f, 0x1000, 20, 0).iter().any(|v| v.acquired));
        for i in 0..100 {
            let throttle = if i % 20 < 10 { 0.0 } else { 1.0 };
            assert!(see(&mut f, 0x1000, throttle, f32::NAN, false, 400 + i * STEP));
            assert!(!see(&mut f, 0x2000, throttle, f32::NAN, false, 400 + i * STEP));
        }
        assert!(f.candidates.iter().all(|c| c.edges == 0));
    }

    #[test]
    fn hold_watch_reports_a_game_flapping_off_the_held_gear() {
        let mut w = HoldWatch::default();
        // On the held gear: nothing.
        for i in 0..10 {
            assert_eq!(w.see(Some(0), 0, i * 16), None);
        }
        // A normal shift: the target changes, the engaged gear follows a moment later: nothing.
        for i in 10..20 {
            assert_eq!(w.see(Some(3), 2, i * 16), None);
        }
        for i in 20..30 {
            assert_eq!(w.see(Some(3), 3, i * 16), None);
        }
        // Neutral (no target): nothing, whatever the game engages.
        for i in 30..40 {
            assert_eq!(w.see(None, (i % 2) as i32, i * 16), None);
        }
        // Reverse held, the game puts first in every other update (~60 ms): told once (3 flips), then not
        // again for 3 s.
        let mut told = Vec::new();
        let mut t = 1000;
        for k in 0..40 {
            if let Some(n) = w.see(Some(0), if k % 2 == 0 { 0 } else { 1 }, t) {
                told.push((t, n));
            }
            t += 60;
        }
        assert_eq!(told, vec![(1000 + 5 * 60, 3)]);
        // Still flapping 3 s later: told again.
        let mut again = None;
        for k in 0..40 {
            if let Some(n) = w.see(Some(0), if k % 2 == 0 { 0 } else { 1 }, 4400 + k * 60) {
                again = Some(n);
                break;
            }
        }
        assert!(again.is_some_and(|n| n >= 3), "{again:?}");
    }

    fn finder() -> Finder {
        Finder::new()
    }

    #[test]
    fn with_the_link_only_its_gearbox_is_the_players_and_commanded_at_once() {
        let (me, other) = (0x1000u64, 0x2000u64);
        let lv = |gb: u64, link: u64| link_verdict(gb, HD, link, HD);
        assert_eq!(lv(me, 0), None, "no link: the finder decides");
        let mine = lv(me, me).expect("linked");
        assert_eq!(mine, Verdict { player: true, commanded: true, how: How::Link, ..Verdict::default() });
        assert_eq!(lv(other, me), Some(Verdict::default()), "any other gearbox: nobody's");
        // At the linked address, a gearbox with another handling (freed and reallocated since the poll): nobody's.
        assert_eq!(link_verdict(me, HD + 0x40, me, HD), Some(Verdict::default()));
        PLAYER.store(0, Relaxed);
        PLAYER_VEHICLE.store(0, Relaxed);
        PRESENT.store(false, Relaxed);
        PLAYER_SEEN.store(0, Relaxed);
        // Another gearbox is never claimed (never commanded); the linked one at its first update, no evidence.
        assert_eq!(claim(&lv(other, me).unwrap_or_default(), other, CAR, 5000), None);
        assert_eq!(PLAYER.load(Relaxed), 0);
        let c = claim(&mine, me, CAR, 5000).expect("the player's car");
        assert!(c.found && c.fresh, "{c:?}");
        assert_eq!(claim(&lv(other, me).unwrap_or_default(), other, CAR, 5016), None);
        assert_eq!(PLAYER.load(Relaxed), me, "still the linked one");
        assert!(!claim(&mine, me, CAR, 5032).expect("kept").found, "found once");
        PLAYER.store(0, Relaxed);
        PLAYER_VEHICLE.store(0, Relaxed);
        PRESENT.store(false, Relaxed);
    }

    #[test]
    fn with_the_link_the_diagnostic_never_asks_for_rt_presses() {
        let told = AtomicU64::new(0);
        assert_eq!(link_diagnostic(0xa0, false, 1000, &told), None, "just got in");
        assert_eq!(link_diagnostic(0xa0, true, 9000, &told), None, "electric: said by the link line already");
        let line = link_diagnostic(0xa0, false, 3000, &told).expect("3 s without an update");
        assert!(line.contains("0xa0") && !line.contains("RT"), "{line}");
        assert_eq!(link_diagnostic(0xa0, false, 6000, &told), None, "once per gearbox");
        assert!(link_diagnostic(0xb0, false, 3000, &told).is_some());
    }

    /// The player's vehicle in these tests.
    const CAR: u64 = 0x7000_0000;
    /// Its handle.
    const H: u32 = 0x0004_0007;
    /// The gearbox's handling pointer.
    const HD: u64 = 0x1_2340_0000;
    /// Physics updates about 60 times a second (ms).
    const STEP: u64 = 16;

    /// `f.see` for `gb` in the player's car: whether it is the player's.
    fn see(f: &mut Finder, gb: u64, throttle: f32, rt: f32, cut: bool, now: u64) -> bool {
        f.see(CAR, H, gb, HD, throttle, rt, cut, now).player
    }

    /// Strong evidence for `gb` for `n` updates from `t0`: the verdicts.
    fn strong(f: &mut Finder, gb: u64, n: u64, t0: u64) -> Vec<Verdict> {
        (0..n).map(|i| f.see(CAR, H, gb, HD, 0.47, 0.5, false, t0 + i * STEP)).collect()
    }

    #[test]
    fn the_player_is_the_car_following_a_partly_pressed_trigger() {
        let mut f = finder();
        let mut player = false;
        for i in 0..20u64 {
            let t = 0.3 + i as f32 * 0.01;
            // Smoothed: a little behind the trigger (seen 0.953 for 0.941, 0.773 for 0.796).
            player = see(&mut f, 0x1000, t - 0.03, t, false, i * STEP);
            assert!(!see(&mut f, 0x2000, 1.0, t, false, i * STEP), "an AI car at full throttle");
        }
        assert!(player);
        // The throttle stops following (run 4: the game's smoothing of a slammed trigger, the brake routed to RT
        // during a speed spike): still the player's car. Throttle evidence never drops it.
        for i in 0..200 {
            player = see(&mut f, 0x1000, 0.9, 0.4, false, 400 + i * STEP);
        }
        assert!(player);
        for i in 0..200 {
            let t = 4000 + i * STEP;
            // Braking (pedal RT 0) with the brake on the game's RT; then floored with the throttle lagging.
            assert!(see(&mut f, 0x1000, 1.0, 0.0, false, t));
            assert!(see(&mut f, 0x1000, 0.5, 1.0, false, t + 8));
        }
    }

    /// Another handle for the player's vehicle pointer: a later vehicle at the same address.
    const H2: u32 = H + 0x2_0000;

    #[test]
    fn the_players_car_goes_only_when_it_stops_updating_or_the_seat_changes_and_comes_back_at_once() {
        let (me, other) = (0x1000, 0x2000);
        let mut f = finder();
        assert!(strong(&mut f, me, 20, 0).iter().any(|v| v.acquired));
        // Its gearbox not updated for 1 s (others are): not the player's any more...
        for i in 0..70 {
            assert!(!see(&mut f, other, 0.0, 0.0, false, 400 + i * STEP));
        }
        assert_eq!(f.player, 0);
        // ...until it updates again: remembered, no evidence needed (RT released, throttle shut).
        assert_eq!(
            f.see(CAR, H, me, HD, 0.0, 0.0, false, 1600),
            Verdict { player: true, acquired: true, how: How::Remembered, commanded: true, ..Verdict::default() }
        );
        // Out of the car and back in: remembered too.
        assert_eq!(f.see(0, 0, me, HD, 0.0, 0.0, false, 1700), Verdict::default());
        assert_eq!(
            f.see(CAR, H, me, HD, 1.0, 1.0, false, 1800),
            Verdict { player: true, acquired: true, how: How::Remembered, commanded: true, ..Verdict::default() }
        );
        // A later vehicle at the same address (another handle): needs evidence.
        assert_eq!(f.see(CAR, H2, me, HD, 1.0, 1.0, false, 1900), Verdict::default());
        assert_eq!(f.player, 0);
    }

    #[test]
    fn a_pad_trigger_pressed_fully_and_let_go_acquires_by_edges() {
        let (me, parked, ai, late) = (0x1000, 0x2000, 0x3000, 0x4000);
        let mut f = finder();
        // RT full for 1 s, released 1 s, full again (a pad, run 4: RT 1.00 / 0.00, never part-way).
        let rt = |t: u64| if (t / 1000) % 2 == 0 { 1.0 } else { 0.0 };
        let mut acquired = None;
        for i in 0..200u64 {
            let t = i * STEP;
            // The player's throttle follows 100 ms late (the game smooths it); an AI car at full throttle, a parked
            // car, and a car changing its throttle 700 ms after the trigger.
            let mine = if t < 100 { 0.0 } else { rt(t - 100) };
            let v = f.see(CAR, H, me, HD, mine, rt(t), false, t);
            assert!(!see(&mut f, parked, 0.0, rt(t), false, t));
            assert!(!see(&mut f, ai, 1.0, rt(t), false, t));
            let theirs = if t < 700 { 0.0 } else { rt(t - 700) };
            assert!(!see(&mut f, late, theirs, rt(t), false, t));
            if v.acquired {
                acquired = Some((t, v.how));
                break;
            }
        }
        // Edges at 112 (up), 1104 (down), 2112 (up): acquired at the third.
        assert_eq!(acquired, Some((2112, How::Edges)));
    }

    #[test]
    fn an_edge_needs_the_trigger_first_and_ignores_the_games_cut() {
        let mut c = Candidate { level: Some(true), edges: 2, ..Candidate::new(1, 0) };
        let high = Some(Level { high: true, since: 1000 });
        // Shut by the game (a shift) under a full trigger: not an edge, the level stays full.
        see_edge(&mut c, 0.0, high, true, 1200);
        assert_eq!((c.level, c.edges), (Some(true), 2));
        // Shut with no cut while the trigger is full: an edge the trigger did not make: starts over.
        see_edge(&mut c, 0.0, high, false, 1300);
        assert_eq!((c.level, c.edges), (Some(false), 0));
        // Full again 300 ms after the trigger went full: matched. 500 ms after: not.
        let mut c2 = c;
        see_edge(&mut c2, 1.0, high, false, 1300);
        assert_eq!(c2.edges, 1);
        see_edge(&mut c, 1.0, high, false, 1500);
        assert_eq!(c.edges, 0);
        // No trigger level (reverse) or a throttle in between: nothing.
        let before = (c.level, c.edges);
        see_edge(&mut c, 0.0, None, false, 1600);
        see_edge(&mut c, 0.5, high, false, 1600);
        assert_eq!((c.level, c.edges), before);
    }

    /// RT full for 1 s, released 1 s, and so on (a pad, run 4: RT 1.00 / 0.00, never part-way).
    fn pad_rt(t: u64) -> f32 {
        if (t / 1000) % 2 == 0 { 1.0 } else { 0.0 }
    }

    /// A throttle following [`pad_rt`]'s k-th edge `lags[k % len]` ms late.
    fn follower(t: u64, lags: &[u64]) -> f32 {
        let k = t / 1000;
        if t >= k * 1000 + lags[k as usize % lags.len()] {
            pad_rt(k * 1000)
        } else if k == 0 {
            0.0
        } else {
            pad_rt(k * 1000 - 1)
        }
    }

    #[test]
    fn a_car_following_the_trigger_by_chance_is_never_acquired_by_edges() {
        // An electric player car (no gearbox of its own to be a rival) and a traffic car whose throttle changes
        // after each of the trigger's edges, but 50, 350, 200 ms late: lags too far apart to be the game's
        // smoothing. Never acquired.
        let mut f = finder();
        for i in 0..500u64 {
            let t = i * STEP;
            assert!(!see(&mut f, 0x3000, follower(t, &[50, 350, 200]), pad_rt(t), false, t), "{t} ms");
        }
        assert!(f.candidates.iter().any(|c| c.edges >= EDGES_NEEDED), "it did match the edges, lags apart");
        // Two cars following in step: each is the other's rival from its first edge.
        let mut f = finder();
        for i in 0..500u64 {
            let t = i * STEP;
            assert!(!see(&mut f, 0x1000, follower(t, &[100]), pad_rt(t), false, t), "{t} ms");
            assert!(!see(&mut f, 0x2000, follower(t, &[100]), pad_rt(t), false, t), "{t} ms");
        }
    }

    #[test]
    fn an_edges_acquisition_is_remembered_only_once_confirmed() {
        let me = 0x1000;
        // Run until acquired, then leave and get back in: not remembered (needs evidence again).
        let mut f = finder();
        let mut lags = None;
        for i in 0..200u64 {
            let t = i * STEP;
            let v = f.see(CAR, H, me, HD, follower(t, &[100]), pad_rt(t), false, t);
            if v.acquired {
                lags = Some((t, v.how, v.lags));
                break;
            }
        }
        let (t, how, lags) = lags.expect("acquired");
        assert_eq!((t, how), (2112, How::Edges));
        assert!(lags.iter().all(|&l| (96..=112).contains(&l)), "{lags:?}");
        assert_eq!(f.see(0, 0, me, HD, 1.0, 1.0, false, 2200), Verdict::default());
        assert_eq!(f.see(CAR, H, me, HD, 1.0, 1.0, false, 2300), Verdict::default(), "not remembered yet");
        // Kept through 3 more matching edges: confirmed, then remembered.
        let mut f = finder();
        let mut confirmed = None;
        for i in 0..400u64 {
            let t = i * STEP;
            let v = f.see(CAR, H, me, HD, follower(t, &[100]), pad_rt(t), false, t);
            if v.confirmed {
                confirmed = Some(t);
                break;
            }
        }
        assert_eq!(confirmed, Some(5104));
        assert_eq!(f.see(0, 0, me, HD, 1.0, 1.0, false, 5200), Verdict::default());
        assert_eq!(f.see(CAR, H, me, HD, 1.0, 1.0, false, 5300).how, How::Remembered);
        // A part-throttle streak confirms too.
        let mut f = finder();
        for i in 0..200u64 {
            let t = i * STEP;
            if f.see(CAR, H, me, HD, follower(t, &[100]), pad_rt(t), false, t).acquired {
                break;
            }
        }
        let v: Vec<_> = strong(&mut f, me, 20, 2200);
        assert!(v.iter().any(|v| v.confirmed), "{v:?}");
    }

    #[test]
    fn an_unconfirmed_edges_latch_is_never_controlled() {
        let me = 0x1000;
        // The finder: latched by edges, but not commanded until confirmed.
        let mut f = finder();
        let mut seen = Vec::new();
        for i in 0..400u64 {
            let t = i * STEP;
            let v = f.see(CAR, H, me, HD, follower(t, &[100]), pad_rt(t), false, t);
            if v.player {
                seen.push((t, v.acquired, v.commanded, v.confirmed));
            }
        }
        assert_eq!(seen.first(), Some(&(2112, true, false, false)), "latched, not commanded");
        assert!(seen.iter().filter(|s| s.0 < 5104).all(|s| !s.2), "never commanded before confirmation");
        assert!(seen.contains(&(5104, false, true, true)), "{:?}", seen.iter().find(|s| s.3));
        assert!(seen.iter().filter(|s| s.0 > 5104).all(|s| s.2));
        // The hook: an uncommanded verdict changes nothing (no player's car, so no plan, limits or cut); the
        // confirming one makes it the player's car through the found path.
        PLAYER.store(0, Relaxed);
        PLAYER_VEHICLE.store(0, Relaxed);
        PLAYER_SEEN.store(0, Relaxed);
        PRESENT.store(false, Relaxed);
        let tentative = Verdict { player: true, acquired: true, how: How::Edges, ..Verdict::default() };
        assert_eq!(claim(&tentative, me, CAR, 3000), None);
        assert_eq!((PLAYER.load(Relaxed), PLAYER_VEHICLE.load(Relaxed), PRESENT.load(Relaxed)), (0, 0, false));
        let car = |now| {
            presence(CAR, PLAYER_VEHICLE.load(Relaxed), PLAYER.load(Relaxed), PLAYER_SEEN.load(Relaxed), now, false)
        };
        assert!(car(3000).is_err());
        let held = Verdict { player: true, ..Verdict::default() };
        assert_eq!(claim(&held, me, CAR, 3500), None, "the latch's later updates: not controlled either");
        let confirming = Verdict { player: true, commanded: true, confirmed: true, ..Verdict::default() };
        let c = claim(&confirming, me, CAR, 5104).expect("controlled");
        assert!(c.found && c.fresh, "{c:?}");
        assert_eq!(car(5104), Ok(false));
        PLAYER.store(0, Relaxed);
        PLAYER_VEHICLE.store(0, Relaxed);
        PRESENT.store(false, Relaxed);
    }

    #[test]
    fn confirmation_is_as_strict_as_acquisition() {
        let (me, twin) = (0x1000, 0x2000);
        // Latched alone; then another car follows the trigger in step: its edges block the confirmation.
        let mut f = finder();
        let mut confirmed = false;
        for i in 0..500u64 {
            let t = i * STEP;
            confirmed |= f.see(CAR, H, me, HD, follower(t, &[100]), pad_rt(t), false, t).confirmed;
            if t > 2112 {
                assert!(!see(&mut f, twin, follower(t, &[100]), pad_rt(t), false, t));
            }
        }
        assert!(!confirmed);
        // A rival's edge ages out after 2 s: a car that matched once long ago blocks nothing.
        let mut c = Candidate { edges: 1, edge_at: 1000, seen: 5000, ..Candidate::new(twin, 0) };
        assert!(!edge_rival(&[c], me, 5050), "last edge 4 s ago");
        c.edge_at = 4000;
        assert!(edge_rival(&[c], me, 5050), "last edge 1 s ago");
    }

    #[test]
    fn a_link_needs_the_same_handling_too() {
        let me = 0x1000;
        let mut f = finder();
        assert!(strong(&mut f, me, 20, 0).iter().any(|v| v.acquired));
        assert_eq!(f.see(0, 0, me, HD, 0.0, 0.0, false, 400), Verdict::default());
        // The same vehicle and gearbox addresses, another handling (reused memory): needs evidence.
        assert_eq!(f.see(CAR, H, me, HD + 0x40, 0.0, 0.0, false, 500), Verdict::default());
        assert_eq!(f.see(CAR, H, me, HD, 0.0, 0.0, false, 600).how, How::Remembered);
    }

    #[test]
    fn in_an_electric_car_the_finder_gives_no_hint() {
        let f = finder();
        let early = diagnostic(&f, CAR, 0, 0.0, 1000).expect("driving");
        assert!(early.contains("press RT fully"), "{early}");
        let late = diagnostic(&f, CAR, 0, 0.0, 3000).expect("driving");
        assert!(late.contains("electric car, or the game was paused") && !late.contains("press RT"), "{late}");
    }

    #[test]
    fn a_downshift_waits_for_a_road_speed_estimate() {
        // Just found (or resumed): no estimate yet. Down from 4th to 1st at speed must not pass the over-rev check
        // blind: it waits (the game keeps its own gear), then is refused once the estimate says it over-revs.
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        let ratios = [-3.0, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];
        let speed = 0.9 * 0.7;
        let revs = |g| revs_at_speed(&ratios, speed, g);
        let mut d = Driver::new();
        d.speed_known = false;
        d.command(GearCommand::Hold(1), false);
        assert_eq!(plan(&b, &mut d, |_| None), Plan::default());
        assert_eq!((d.checked, d.refused_hold), (None, None));
        d.speed_known = true;
        let p = plan(&b, &mut d, revs);
        assert!(p.refused && p.neutral, "{p:?}");
        // An upshift needs no estimate.
        let mut d = Driver::new();
        d.speed_known = false;
        d.command(GearCommand::Hold(5), false);
        assert_eq!(plan(&b, &mut d, |_| None).limits, Some((5, 5)));
        // Sequential: a shift down is kept pending until the estimate is known.
        let mut d = Driver::new();
        d.speed_known = false;
        d.command(GearCommand::Sequential(-1), false);
        assert_eq!(plan(&b, &mut d, |_| None).limits, Some((4, 4)));
        assert_eq!(d.pending, -1);
        d.speed_known = true;
        d.command(GearCommand::Sequential(0), false);
        let p = plan(&b, &mut d, revs);
        assert_eq!(d.pending, 0);
        assert!(p.refused, "3rd at this speed over-revs: {p:?}");
    }

    #[test]
    fn the_estimate_comes_from_an_engaged_gear_only() {
        let b = gearbox();
        let ratios = [-3.0, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];
        // 2nd engaged at half the redline: (314 / 2.0) / (628.3 / 0.7).
        let (f, idle) = estimate(&b, &ratios, 78.54, 628.3, 314.0).expect("in gear");
        assert!((f - 0.175).abs() < 0.001 && (idle - 0.0437).abs() < 0.001, "{f} {idle}");
        let mut shifting = b;
        shifting.wanted = 3;
        assert_eq!(estimate(&shifting, &ratios, 78.54, 628.3, 314.0), None, "shifting");
        assert_eq!(estimate(&b, &ratios, 0.0, 628.3, 314.0), None, "not an engine");
    }

    #[test]
    fn the_car_is_lost_only_off_the_seat_or_after_a_second_without_updates() {
        const G: u64 = 0x1000;
        assert_eq!(presence(CAR, CAR, G, 1000, 1999, false), Ok(false));
        assert_eq!(presence(CAR, CAR, G, 1000, 2000, false), Err(Lost::Stale(1000)));
        assert_eq!(presence(0, CAR, G, 1000, 1001, false), Err(Lost::NotDriving));
        assert_eq!(presence(CAR + 0x10, CAR, G, 1000, 1001, false), Err(Lost::OtherVehicle));
        assert_eq!(presence(CAR, CAR, 0, 1000, 1001, false), Err(Lost::OtherVehicle));
        assert_eq!(Lost::Stale(1234).reason(), "its gearbox has not been updated for 1234 ms");
        assert!(Lost::NotDriving.reason().contains("seated driver"));
    }

    #[test]
    fn no_latch_while_not_the_seated_driver() {
        let mut f = finder();
        for i in 0..40 {
            let v = f.see(0, 0, 0x1000, HD, 0.47, 0.5, false, i * STEP);
            assert_eq!(v, Verdict::default(), "on foot / passenger / not a car: nothing considered");
        }
        assert!(f.candidates.is_empty());
        // Latched, then the player gets out: dropped at once; back in the same car, remembered at once.
        let got = strong(&mut f, 0x1000, 20, 1000);
        assert!(got.iter().any(|v| v.acquired));
        assert_eq!(f.see(0, 0, 0x1000, HD, 0.47, 0.5, false, 1400), Verdict::default());
        assert_eq!(f.player, 0);
        assert_eq!(f.see(CAR, H, 0x1000, HD, 0.0, 0.0, false, 1420).how, How::Remembered, "back in");
    }

    #[test]
    fn weak_evidence_never_acquires() {
        let mut f = finder();
        let (me, parked, ai) = (0x1000, 0x2000, 0x3000);
        let mut t = 0;
        let mut tick = |f: &mut Finder, rt: f32, mine: f32, theirs: f32| {
            t += STEP;
            (see(f, me, mine, rt, false, t), see(f, parked, 0.0, rt, false, t), see(f, ai, theirs, rt, false, t))
        };
        // Floored and released for a long time: the throttle agrees each time, but only weakly.
        for _ in 0..100 {
            assert_eq!(tick(&mut f, 1.0, 1.0, 1.0), (false, false, false));
        }
        for _ in 0..100 {
            assert_eq!(tick(&mut f, 0.0, 0.0, 1.0), (false, false, false));
        }
        assert_eq!(f.player, 0);
    }

    #[test]
    fn strong_evidence_needs_five_updates_over_200_ms() {
        // Five strong updates within 80 ms: not yet.
        let mut f = finder();
        assert!(strong(&mut f, 0x1000, 5, 0).iter().all(|v| !v.player));
        // Strong for 13 updates (192 ms): not yet; the 14th (208 ms after the first) acquires.
        let mut f = finder();
        let got = strong(&mut f, 0x1000, 14, 0);
        assert!(got[..13].iter().all(|v| !v.player), "{got:?}");
        assert_eq!(
            got[13],
            Verdict { player: true, acquired: true, how: How::Tracking, commanded: true, ..Verdict::default() }
        );
        // Kept afterwards, acquired only once.
        assert_eq!(
            f.see(CAR, H, 0x1000, HD, 0.47, 0.5, false, 14 * STEP),
            Verdict { player: true, acquired: false, how: How::Not, commanded: true, ..Verdict::default() }
        );
        // Five updates spread wide (60 ms apart) are enough.
        let mut f = finder();
        let v: Vec<_> = (0..5).map(|i| f.see(CAR, H, 0x1000, HD, 0.5, 0.5, false, i * 60)).collect();
        assert!(!v[3].player && v[4].acquired, "{v:?}");
        // A disagreement in the middle starts over.
        let mut f = finder();
        strong(&mut f, 0x1000, 10, 0);
        assert!(!see(&mut f, 0x1000, 0.0, 0.5, false, 170));
        let got = strong(&mut f, 0x1000, 13, 186);
        assert!(got.iter().all(|v| !v.player), "streak restarted at 186 ms: {got:?}");
        assert!(f.see(CAR, H, 0x1000, HD, 0.47, 0.5, false, 186 + 13 * STEP).acquired);
    }

    #[test]
    fn two_gearboxes_tracking_the_trigger_wait_until_one_diverges() {
        let mut f = finder();
        let (me, ai) = (0x1000, 0x2000);
        // Both follow the part-pressed trigger for half a second: ambiguous, nobody is acquired.
        for i in 0..30 {
            let t = i * STEP;
            assert_eq!(f.see(CAR, H, me, HD, 0.47, 0.5, false, t), Verdict::default());
            assert_eq!(f.see(CAR, H, ai, HD, 0.52, 0.5, false, t), Verdict::default());
        }
        // The AI car's throttle goes elsewhere: the one still tracking is acquired at its next update.
        let t = 30 * STEP;
        assert!(!see(&mut f, ai, 0.9, 0.5, false, t));
        assert_eq!(
            f.see(CAR, H, me, HD, 0.47, 0.5, false, t),
            Verdict { player: true, acquired: true, how: How::Tracking, commanded: true, ..Verdict::default() }
        );
        assert!(!see(&mut f, ai, 0.5, 0.5, false, t + STEP), "the AI car never takes over");
        assert!(see(&mut f, me, 0.47, 0.5, false, t + STEP));

        // A rival that stops being updated (gone) stops blocking after 100 ms.
        let mut f = finder();
        for i in 0..20 {
            f.see(CAR, H, me, HD, 0.47, 0.5, false, i * STEP);
            f.see(CAR, H, ai, HD, 0.47, 0.5, false, i * STEP);
        }
        let last = 19 * STEP;
        assert!(!see(&mut f, me, 0.47, 0.5, false, last + 96), "rival seen 96 ms ago");
        assert!(f.see(CAR, H, me, HD, 0.47, 0.5, false, last + 112).acquired, "rival gone for 112 ms");
    }

    #[test]
    fn a_shut_throttle_is_never_strong_evidence() {
        // A lightly pressed trigger (0.08) and a shut throttle (0.0) are within 0.1, but that is a parked car.
        assert_eq!(evidence(0.0, 0.08, false), Evidence::Against);
        assert_eq!(evidence(0.04, 0.08, false), Evidence::Against);
        assert_eq!(evidence(0.0, 0.08, true), Evidence::Nothing, "the game's own cut is not held against it");
        assert_eq!(evidence(0.06, 0.08, false), Evidence::Strong);
        // So a parked car is never acquired under a light trigger.
        let mut f = finder();
        for i in 0..40 {
            assert!(!see(&mut f, 0x2000, 0.0, 0.08, false, i * STEP));
        }
    }

    #[test]
    fn the_diagnostic_says_why_no_gearbox_is_acquired() {
        let mut f = finder();
        assert_eq!(diagnostic(&f, 0, 0, 0.5, 0), None, "not driving");
        let none = diagnostic(&f, CAR, 0, 0.0, 0).expect("driving");
        assert!(none.contains("no gearbox updated since getting in") && none.contains("hold RT part-way"), "{none}");
        // Two gearboxes tracking together: blocked by a rival.
        for i in 0..10 {
            f.see(CAR, H, 0x1000, HD, 0.47, 0.5, false, i * STEP);
            f.see(CAR, H, 0x2000, HD, 0.5, 0.5, false, i * STEP);
        }
        let now = 9 * STEP;
        let line = diagnostic(&f, CAR, now, 0.5, 0).expect("not acquired");
        assert!(line.contains("2 gearbox(es)"), "{line}");
        assert!(line.contains("strong 10 over 144 ms"), "{line}");
        assert!(line.contains("rival blocking: yes") && line.contains("RT 0.50"), "{line}");
        assert!(!line.contains("hold RT"), "{line}");
        // The rival diverges, the other is acquired: nothing more to say.
        f.see(CAR, H, 0x2000, HD, 0.9, 0.5, false, 20 * STEP);
        assert!(f.see(CAR, H, 0x1000, HD, 0.47, 0.5, false, 20 * STEP).acquired);
        assert_eq!(diagnostic(&f, CAR, 20 * STEP, 0.5, 0), None);
        // Another vehicle: the old candidates do not count.
        let other = diagnostic(&f, CAR + 0x1_0000, 20 * STEP, 0.5, 0).expect("new car");
        assert!(other.contains("no gearbox updated since getting in"), "{other}");
    }

    #[test]
    fn a_vehicle_change_drops_the_latch_and_the_candidates() {
        let mut f = finder();
        assert!(strong(&mut f, 0x1000, 20, 0).iter().any(|v| v.acquired));
        strong(&mut f, 0x2000, 3, 400);
        // Another car: the old gearbox is not the player's, nor half-way to it.
        let other = CAR + 0x1_0000;
        assert_eq!(f.see(other, H, 0x1000, HD, 0.47, 0.5, false, 500), Verdict::default());
        assert_eq!((f.vehicle, f.player), (other, 0));
        assert_eq!(f.candidates.len(), 1, "only the gearbox seen since the change");
    }

    #[test]
    fn a_red_light_keeps_the_player() {
        let mut f = finder();
        let (me, parked) = (0x1000, 0x2000);
        assert!(strong(&mut f, me, 20, 0).iter().any(|v| v.acquired));
        // Everyone at rest for a long time (the parked car too): still the player, the parked car never.
        for i in 0..500 {
            let t = 400 + i * STEP;
            assert!(see(&mut f, me, 0.0, 0.0, false, t));
            assert!(!see(&mut f, parked, 0.0, 0.0, false, t));
        }
        assert!(see(&mut f, me, 1.0, 1.0, false, 400 + 500 * STEP));
    }

    #[test]
    fn a_shift_or_the_limiter_shutting_the_throttle_keeps_the_player() {
        let mut f = finder();
        assert!(strong(&mut f, 0x1000, 20, 0).iter().any(|v| v.acquired));
        // Floored, but the game holds the throttle shut while it shifts: no loss.
        for i in 0..50 {
            assert!(see(&mut f, 0x1000, 0.0, 1.0, true, 400 + i * STEP));
        }
        // An AI car at full throttle all along never takes over.
        for i in 0..200 {
            let t = 1200 + i * STEP;
            assert!(!see(&mut f, 0x2000, 1.0, 1.0, false, t));
            assert!(see(&mut f, 0x1000, 1.0, 1.0, false, t));
        }
    }

    #[test]
    fn calibration_scan_finds_direct_and_containing_pointers() {
        let gb = 0x2_6cc6_af78;
        assert_eq!(scan_hit(gb, gb), Some(0));
        assert_eq!(scan_hit(gb - 0x78, gb), Some(0x78));
        assert_eq!(scan_hit(gb - 0x400, gb), None, "too far below");
        assert_eq!(scan_hit(gb + 8, gb), None, "above");
        assert_eq!(scan_hit(0, gb), None);
        let hits = scan(gb, |off| match off {
            0x10 => Some(gb),
            0x3ff8 => Some(gb - 0x100),
            0x18 => None,
            _ => Some(0x1234),
        });
        assert_eq!(hits, [(0x10, 0), (0x3ff8, 0x100)]);
        assert_eq!(signed_hex(0x1100, 0x1000), "+0x100");
        assert_eq!(signed_hex(0x1000, 0x1100), "-0x100");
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
    fn a_gear_above_the_highest_allowed_holds_the_highest_forward_gear_told_once() {
        // Run 7: a box with reverse and 1st only. 2nd asked: 1st held (drive in, never neutral), told once.
        let one = Box_ { engaged: 1, wanted: 1, gears: 2, highest: 1, lowest: 0, reverse: 0, first: 1 };
        let mut d = Driver::new();
        d.command(GearCommand::Hold(2), false);
        let p = plan(&one, &mut d, |_| Some(0.2));
        assert_eq!((p.limits, p.neutral, p.cut, p.capped), (Some((1, 1)), false, false, Some((2, 1))));
        assert_eq!(cap_line(2, 1), "gear 2 asked: above the highest gear this car allows, held in 1 (never neutral)");
        // The same request, update after update: told once.
        for _ in 0..4 {
            d.command(GearCommand::Hold(2), false);
            let p = plan(&one, &mut d, |_| Some(0.2));
            assert_eq!((p.limits, p.neutral, p.cut, p.capped), (Some((1, 1)), false, false, None));
        }
        // Another request: told again; a gear that fits says nothing; back to 2nd: told again.
        d.command(GearCommand::Hold(3), false);
        assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, Some((3, 1)));
        d.command(GearCommand::Hold(1), false);
        assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, None);
        d.command(GearCommand::Hold(2), false);
        assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, Some((2, 1)));
        // Neutral and reverse are never "above".
        for n in [0, -1] {
            d.command(GearCommand::Hold(n), false);
            assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, None, "Hold({n})");
        }
        // The game's own cap (a mission): 4th asked under highest 2, 2nd held.
        let mut capped = gearbox();
        capped.highest = 2;
        let mut d = Driver::new();
        d.command(GearCommand::Hold(4), false);
        let p = plan(&capped, &mut d, |_| Some(0.2));
        assert_eq!((p.limits, p.neutral, p.cut, p.capped), (Some((2, 2)), false, false, Some((4, 2))));

        // Sequential: a shift up from the top is held there, told per press (each press is a request).
        let mut d = Driver::new();
        d.command(GearCommand::Sequential(1), false);
        let p = plan(&one, &mut d, |_| Some(0.2));
        assert_eq!((p.limits, p.neutral, p.held, p.capped), (Some((1, 1)), false, Some(1), Some((2, 1))));
        d.command(GearCommand::Sequential(0), false);
        assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, None, "no press, nothing told");
        d.command(GearCommand::Sequential(1), false);
        assert_eq!(plan(&one, &mut d, |_| Some(0.2)).capped, Some((2, 1)), "pressed again");
        // Held above the game's highest (lowered under it): the highest, told once.
        let mut d = Driver::new();
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        d.command(GearCommand::Sequential(0), false);
        assert_eq!(plan(&b, &mut d, |_| Some(0.2)).capped, None);
        b.highest = 3;
        let p = plan(&b, &mut d, |_| Some(0.2));
        assert_eq!((p.limits, p.held, p.capped), (Some((3, 3)), Some(3), Some((4, 3))));
        assert_eq!(plan(&b, &mut d, |_| Some(0.2)).capped, None, "told once");
    }

    #[test]
    fn the_gear_count_is_reread_and_its_changes_told_rate_limited() {
        let one = Box_ { engaged: 1, wanted: 1, gears: 2, highest: 1, lowest: 0, reverse: 0, first: 1 };
        let seven = gearbox();
        let (s1, s7) = (shape_of(&one), shape_of(&seven));
        assert_ne!(s1, 0);
        assert_eq!((forward_count(s1), forward_count(s7), forward_count(0)), (Some(1), Some(6), None));
        let mut capped = seven;
        capped.highest = 2;
        assert_eq!(forward_count(shape_of(&capped)), Some(2), "the game's highest allowed counts");
        // The first shape for this car: remembered silently (the found line told it).
        assert_eq!(shape_news(0, s1, 0, 100, &[]), Some(None));
        assert_eq!(shape_news(s1, s1, 100, 200, &[s1]), None, "unchanged");
        // A change: told, at most every 2 s.
        assert_eq!(shape_news(s1, s7, 100, 1000, &[s1]), None, "within 2 s of the last");
        assert_eq!(
            shape_news(s1, s7, 100, 2100, &[s1]),
            Some(Some("gearbox: gear count now 7 (6 forward gear(s) allowed: indices 0..=6, first 1)".to_owned()))
        );
        // De-dup: a shape already seen for this car (told, or the found one) is remembered silently when it comes
        // back (a cap flapping on and off logs each shape once per car).
        assert_eq!(shape_news(s7, s1, 2100, 9000, &[s1, s7]), Some(None), "back to the found shape");
        assert_eq!(shape_news(s1, s7, 9000, 20000, &[s1, s7]), Some(None), "back to a told shape");
        assert_eq!(shape_news(s1, shape_of(&capped), 9000, 20000, &[s1, s7]).map(|l| l.is_some()), Some(true), "a new one");
        // What it keeps per car: each shape once, the oldest dropped past 8, cleared for the next car.
        let mut seen = ShapesSeen::new();
        for s in [s1, s7, s1, 0] {
            seen.add(s);
        }
        assert_eq!(seen.as_slice(), [s1, s7]);
        for s in 100..107 {
            seen.add(s);
        }
        assert_eq!(seen.as_slice().len(), SHAPES_KEPT);
        assert!(!seen.as_slice().contains(&s1) && seen.as_slice().contains(&s7) && seen.as_slice().contains(&106));
        seen.clear();
        assert!(seen.as_slice().is_empty());
    }

    #[test]
    fn over_rev_hold_goes_neutral_and_flags() {
        // Road speed at 90% of the top of 4th; first's ratio is 3x fourth's.
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        let ratios = [-3.0, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];
        // At the top of 4th the speed share is ratio[top] / ratio[4] = 0.7.
        let speed = 0.9 * 0.7;
        let revs = |g| revs_at_speed(&ratios, speed, g);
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
        let mut cut = DriveCut::new();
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

    const RATIOS_7: [f32; 7] = [-3.0, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];

    #[test]
    fn revving_in_neutral_at_a_stop_then_first_is_not_refused() {
        // Stopped in N after driving in 4th (the box kept on 4th), clutch disengaged, the engine revved high
        // for a launch: the road speed is ~0, so first is fine whatever the engine does.
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        let revs = |g| revs_at_speed(&RATIOS_7, 0.0, g);
        let mut d = Driver::new();
        d.command(GearCommand::Hold(0), true);
        assert!(plan(&b, &mut d, revs).neutral);
        d.command(GearCommand::Hold(1), true);
        let p = plan(&b, &mut d, revs);
        assert!(!p.refused && !p.neutral, "{p:?}");
        assert_eq!(p.limits, Some((1, 1)));
        assert!(p.cut, "clutch still disengaged");
    }

    #[test]
    fn downshift_at_high_road_speed_is_refused() {
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        // Near the top of 4th: speed share 0.95 * 0.7 / 1.0.
        let revs = |g| revs_at_speed(&RATIOS_7, 0.95 * 0.7, g);
        let mut d = Driver::new();
        d.command(GearCommand::Hold(4), false);
        assert!(!plan(&b, &mut d, revs).refused);
        d.command(GearCommand::Hold(1), false);
        let p = plan(&b, &mut d, revs);
        assert!(p.refused && p.neutral, "{p:?}");
        // Third would land at 0.95 * 1.5 = 1.43: refused too; fifth is an upshift: fine.
        d.command(GearCommand::Hold(3), false);
        assert!(plan(&b, &mut d, revs).refused);
        d.command(GearCommand::Hold(5), false);
        let p = plan(&b, &mut d, revs);
        assert!(!p.refused && !p.neutral, "{p:?}");
    }

    #[test]
    fn no_over_rev_check_again_while_the_gear_stays() {
        // Down to 3rd at a moderate speed: accepted (0.3 * 1.5 / 0.7 = 0.64).
        let mut b = gearbox();
        b.engaged = 4;
        b.wanted = 4;
        let mut d = Driver::new();
        d.command(GearCommand::Hold(3), false);
        let p = plan(&b, &mut d, |g| revs_at_speed(&RATIOS_7, 0.3, g));
        assert_eq!(p.limits, Some((3, 3)));
        // The game's own shift under way (engaged 4, wanted 3) and the estimate jumps (1.35 for 3rd):
        // the same target is not checked again.
        b.wanted = 3;
        for _ in 0..10 {
            d.command(GearCommand::Hold(3), false);
            let p = plan(&b, &mut d, |g| revs_at_speed(&RATIOS_7, 0.63, g));
            assert!(!p.refused && !p.neutral, "{p:?}");
            assert_eq!(p.limits, Some((3, 3)));
        }
    }

    #[test]
    fn two_gearboxes_cut_in_turn_are_both_restored() {
        let (a, b) = (0x7000_0000u64, 0x7000_1000u64);
        let mut cut = DriveCut::new();
        // The player's car changes from A to B while the drive is cut: A's state must not be lost.
        assert_eq!(cut.returned(a, 1, true), Some(DRIVE_NONE));
        assert_eq!(cut.returned(b, 4, true), Some(DRIVE_NONE));
        assert_eq!(cut.entered(b), Some(4));
        assert_eq!(cut.entered(a), Some(1));
        assert_eq!((cut.entered(a), cut.entered(b)), (None, None));
        // Full: the oldest is dropped (flagged for the log), the newest kept.
        for gb in 1..=5u64 {
            cut.returned(gb * 0x1000, gb as i32 % 5, true);
        }
        assert!(cut.evicted);
        assert_eq!(cut.entered(0x1000), None, "the oldest was dropped");
        assert_eq!(cut.entered(0x5000), Some(0));
        assert_eq!(cut.entered(0x2000), Some(2));
    }

    #[test]
    fn a_second_update_before_the_first_returns_keeps_the_games_drive_state() {
        let gb = 0x7000_0000u64;
        let mut cut = DriveCut::new();
        // Two updates of the same gearbox under way (a prediction sim on another thread): both entered, nothing
        // to restore; the first returns and cuts (the game's state 1 saved); the second returns and reads ours.
        assert_eq!((cut.entered(gb), cut.entered(gb)), (None, None));
        assert_eq!(cut.returned(gb, 1, true), Some(DRIVE_NONE));
        assert_eq!(cut.returned(gb, DRIVE_NONE, true), Some(DRIVE_NONE));
        assert_eq!(cut.entered(gb), Some(1), "the game's own, not ours");
        // One after the other (the same step twice): each restores, then cuts again.
        assert_eq!(cut.returned(gb, 2, true), Some(DRIVE_NONE));
        assert_eq!(cut.entered(gb), Some(2));
        assert_eq!(cut.returned(gb, 2, true), Some(DRIVE_NONE));
        assert_eq!(cut.entered(gb), Some(2));
        assert!(!cut.any());
    }

    #[test]
    fn limits_of_overlapping_updates_go_back_to_the_games() {
        let gb = 0x7000_0000u64;
        let mut g = LimitGuard::new();
        // A model of the hook's two critical sections on the gearbox's limits in memory.
        let mut mem = (6, 0);
        let enter = |g: &mut LimitGuard, mem: &mut (i32, i32), ours: (i32, i32)| {
            let game = g.hold(gb, *mem);
            *mem = ours;
            game
        };
        let leave = |g: &mut LimitGuard, mem: &mut (i32, i32), game: (i32, i32)| {
            if let Some(l) = g.release(gb, game) {
                *mem = l;
            }
        };
        // A and B overlap: A enters (writes ours 3..3), B enters (reads ours, keeps the game's 6..0), A returns
        // (ours stay: B is still under way), B returns (the game's back).
        let a = enter(&mut g, &mut mem, (3, 3));
        let b = enter(&mut g, &mut mem, (3, 3));
        assert_eq!((a, b), ((6, 0), (6, 0)), "B never takes ours for the game's");
        assert_eq!(g.game_limits(gb, mem), (6, 0), "a planning update sees the game's");
        assert_eq!(g.game_limits(0x7000_1000, (5, 1)), (5, 1), "another gearbox: as read");
        leave(&mut g, &mut mem, a);
        assert_eq!(mem, (3, 3), "A returning does not pull ours out under B");
        leave(&mut g, &mut mem, b);
        assert_eq!(mem, (6, 0), "the last to return puts the game's back");
        // B returns first: the same.
        let a = enter(&mut g, &mut mem, (2, 2));
        let b = enter(&mut g, &mut mem, (2, 2));
        leave(&mut g, &mut mem, b);
        assert_eq!(mem, (2, 2));
        leave(&mut g, &mut mem, a);
        assert_eq!(mem, (6, 0));
        // One after the other: each reads the game's; the game changing its own in between is respected.
        let a = enter(&mut g, &mut mem, (3, 3));
        leave(&mut g, &mut mem, a);
        mem = (6, 1);
        assert_eq!(g.game_limits(gb, mem), (6, 1));
        let b = enter(&mut g, &mut mem, (3, 3));
        leave(&mut g, &mut mem, b);
        assert_eq!(mem, (6, 1));
        // Not held (the guard was full): the fallback is written.
        assert_eq!(g.release(0x7000_2000, (4, 0)), Some((4, 0)));
    }

    #[test]
    fn game_thread_log_lines_are_queued_for_the_runtime() {
        queue_log("gear 3".to_owned());
        queue_log("refused: that gear would over-rev".to_owned());
        let mut got = Vec::new();
        drain_log(|l| got.push(l.to_owned()));
        assert_eq!(got, ["gear 3", "refused: that gear would over-rev"]);
        drain_log(|_| panic!("drained already"));
        for i in 0..LOG_QUEUE_MAX + 10 {
            queue_log(i.to_string());
        }
        let mut n = 0;
        drain_log(|_| n += 1);
        assert_eq!(n, LOG_QUEUE_MAX, "bounded");
    }

    #[test]
    fn a_linked_car_parks_instead_of_being_lost() {
        const G: u64 = 0x1000;
        // Run 6: a stopped car's gearbox stops updating. Linked, it is asleep, still the player's car.
        assert_eq!(presence(CAR, CAR, G, 1000, 1999, true), Ok(false));
        assert_eq!(presence(CAR, CAR, G, 1000, 2000, true), Ok(true), "asleep");
        assert_eq!(presence(CAR, CAR, G, 1000, 600_000, true), Ok(true), "parked for 10 minutes");
        // Without the link (the throttle finder) the 1 s rule stays.
        assert_eq!(presence(CAR, CAR, G, 1000, 2000, false), Err(Lost::Stale(1000)));
        // Off the seat or another vehicle: lost, linked or not.
        assert_eq!(presence(0, CAR, G, 1000, 5000, true), Err(Lost::NotDriving));
        assert_eq!(presence(CAR + 0x10, CAR, G, 1000, 1001, true), Err(Lost::OtherVehicle));
        assert_eq!(presence(CAR, CAR, 0, 1000, 1001, true), Err(Lost::OtherVehicle));
    }

    #[test]
    fn parked_and_awake_are_told_rate_limited() {
        let mut n = Nap::new();
        assert_eq!(n.wake(500), None, "never asleep");
        assert_eq!(n.sleep(1000).as_deref(), Some("car parked (gearbox asleep)"));
        assert_eq!(n.sleep(1004), None, "once per nap");
        assert_eq!(n.wake(3000).as_deref(), Some("car awake"));
        assert_eq!(n.wake(3004), None, "once");
        // Stop-and-go within 10 s of the last line: silent both ways (traffic lights).
        assert_eq!(n.sleep(5000), None);
        assert_eq!(n.wake(6000), None);
        assert_eq!(n.sleep(11_000).as_deref(), Some("car parked (gearbox asleep)"));
        // Lost (off the seat): a fresh start, nothing pending.
        n.reset();
        assert_eq!(n.wake(11_500), None);
    }

    #[test]
    fn a_linked_gearbox_waking_up_is_not_found_again() {
        const G: u64 = 0x1000;
        let link = Verdict { player: true, commanded: true, how: How::Link, ..Verdict::default() };
        assert!(!is_found(&link, G, G, true), "the same linked gearbox after a nap: awake, nothing reset");
        assert!(!is_found(&link, G, G, false));
        assert!(is_found(&link, 0, G, false), "first update");
        assert!(is_found(&link, G + 0x100, G, true), "another gearbox");
        // The finder's path keeps its rule: a gearbox resuming after a second is found again.
        let finder = Verdict { player: true, commanded: true, how: How::Remembered, ..Verdict::default() };
        assert!(is_found(&finder, G, G, true));
        assert!(!is_found(&finder, G, G, false));
        let acquired = Verdict { acquired: true, how: How::Tracking, ..finder };
        assert!(is_found(&acquired, G, G, false));
    }

    /// A frame-driven drive through the per-update path with `n` updates of the gearbox per 16 ms frame (all
    /// within 4 ms, as run 6 measured for the player's car): per frame, the last update's decision and the driver's
    /// pending shifts; the refusals and flip lines over the whole drive; the estimate after each frame.
    #[allow(clippy::type_complexity)]
    fn drive_substeps(n: u64) -> (Vec<(Option<(i32, i32)>, bool, bool, Option<i32>, i32, i32)>, u32, u32, Vec<f32>) {
        let ratios = [-3.0f32, 3.0, 2.0, 1.5, 1.0, 0.8, 0.7];
        let (idle, redline) = (78.54f32, 628.3f32);
        let mut b = Box_ { engaged: 1, wanted: 1, gears: 7, highest: 6, lowest: 0, reverse: 0, first: 1 };
        let mut d = Driver::new();
        let mut memo = SpeedMemo { speed: f32::NAN, at: 0, idle: 0.0 };
        let mut watch = HoldWatch::new();
        let mut speed = 0.05f32;
        let (mut frames, mut refusals, mut flips, mut speeds) = (Vec::new(), 0, 0, Vec::new());
        for f in 0..160u64 {
            let cmd = match f {
                0..=19 => GearCommand::Hold(1),
                20..=39 => GearCommand::Hold(2),
                40..=59 => GearCommand::Hold(3),
                // A downshift that over-revs at this speed: refused once, neutral until the command changes.
                60..=69 => GearCommand::Hold(1),
                70 | 75 | 80 => GearCommand::Sequential(1),
                90 => GearCommand::Sequential(-1),
                70..=129 => GearCommand::Sequential(0),
                _ => GearCommand::Hold(0),
            };
            d.command(cmd, (95..=99).contains(&f));
            let mut last = UpdateOut::default();
            for k in 0..n {
                let ratio = ratios[b.engaged as usize].abs();
                let revs_now = speed * redline * ratio / ratios[6];
                let out = per_update(&b, &ratios, idle, redline, revs_now, f * 16 + k, &mut d, &mut memo, &mut watch);
                refusals += u32::from(out.plan.refused);
                flips += u32::from(out.flips.is_some());
                last = out;
            }
            let p = last.plan;
            frames.push((p.limits, p.cut, p.neutral, p.held, last.gear, d.pending));
            speeds.push(memo.speed);
            // The game: shifts to the limits (at once), speeds up in gear with the drive in, else coasts.
            if let Some((hi, lo)) = p.limits {
                b.engaged = clamp(b.engaged, lo, hi);
                b.wanted = b.engaged;
            }
            speed = if !p.cut && b.engaged >= b.first { (speed + 0.006).min(0.95) } else { speed * 0.995 };
            // The game moving off held 2nd three times (run 3's flips): told once.
            if matches!(f, 30 | 32 | 34) {
                b.engaged = 1;
                b.wanted = 1;
            }
        }
        (frames, refusals, flips, speeds)
    }

    #[test]
    fn four_updates_per_frame_decide_exactly_as_one() {
        let one = drive_substeps(1);
        let four = drive_substeps(4);
        assert_eq!(one.1, 1, "the over-rev refused once");
        assert_eq!(one.2, 1, "the flips told once");
        assert!(one.0.iter().any(|f| f.3 == Some(6)), "sequential reached 6th: {:?}", one.0);
        assert!(one.0.iter().any(|f| f.2), "neutral after the refusal");
        assert_eq!(one.0, four.0, "per frame: limits, cut, neutral, held, gear, pending");
        assert_eq!((one.1, one.2), (four.1, four.2), "refusals and flip lines");
        for (f, (a, b)) in one.3.iter().zip(&four.3).enumerate() {
            assert!((a.is_nan() && b.is_nan()) || (a - b).abs() < 1e-6, "frame {f}: estimate {a} vs {b}");
        }
    }

    #[test]
    fn only_a_gearbox_claimed_in_this_seating_may_sleep() {
        const G: u64 = 0x5000;
        assert!(may_sleep(CAR, G, G, 4, 4));
        assert!(!may_sleep(CAR, G, G, 4, 6), "claimed before getting out and back in");
        assert!(!may_sleep(CAR, 0, G, 4, 4), "no link: the finder's 1 s rule");
        assert!(!may_sleep(CAR, G + 8, G, 4, 4), "the link is another gearbox");
        assert!(!may_sleep(0, G, G, 4, 4), "not driving");
        assert!(!may_sleep(CAR, G, 0, 4, 4), "nothing acquired");
    }

    #[test]
    fn back_in_a_parked_car_its_old_state_waits_for_an_update() {
        use crate::player::{test_link, test_publish, PlayerVehicle, VehicleKind};
        const G: u64 = 0x5000;
        let veh = PlayerVehicle { ptr: CAR as usize, handle: H, driver: true, kind: VehicleKind::Car };
        let link = Verdict { player: true, commanded: true, how: How::Link, ..Verdict::default() };
        while ms() < 1100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let clear = || {
            test_publish(None);
            test_link(0, 0);
            PLAYER.store(0, Relaxed);
            PLAYER_VEHICLE.store(0, Relaxed);
            PRESENT.store(false, Relaxed);
            ASLEEP.store(false, SeqCst);
            NAP.lock().unwrap_or_else(PoisonError::into_inner).reset();
        };
        clear();
        test_publish(Some(veh));
        test_link(G, HD);
        let t0 = ms();
        assert!(claim(&link, G, CAR, t0).is_some_and(|c| c.found && c.fresh));
        assert!(player_car().is_some(), "updated just now");
        // Stopped in it: asleep, still the player's car at speed 0.
        PLAYER_SEEN.store(t0.saturating_sub(1500), Relaxed);
        let parked = player_car().expect("parked: still the player's car");
        assert_eq!(parked.speed_fraction, 0.0);
        assert!(ASLEEP.load(SeqCst) && !gearbox_waiting());
        // Out, then back in (a new seating), the gearbox still asleep: nothing reported, not parked, waiting.
        test_publish(None);
        assert!(player_car().is_none());
        test_publish(Some(veh));
        test_link(G, HD);
        assert!(player_car().is_none(), "its old gear and revs are not reported");
        assert!(!ASLEEP.load(SeqCst), "no car parked line");
        assert!(gearbox_waiting());
        // It runs again: claimed (found afresh), the player's car.
        assert!(claim(&link, G, CAR, ms()).is_some_and(|c| c.fresh));
        assert!(player_car().is_some());
        assert!(!gearbox_waiting());
        clear();
    }
}
