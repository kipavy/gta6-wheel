//! Direct steering (`steer_direct = 1`, phase 2): the player's steering value set where the game turns it into
//! road-wheel angles, so the wheels follow the wheel 1:1 (no pad curve, no speed-sensitive reduction, no smoothing,
//! no steering-assist offset). Evidence: `.superpowers/sdd/2026-12-14-wheel-mod-phase15/research-phase2.md` §A.
//!
//! The game's 0x145135ca0 (`SetSteerAngles(O, steer, steer2, offset, mode, wheelVel*)`) takes rcx = the vehicle's
//! component 0x32 (O, the link's `Drivetrain.comp`), xmm1 = the steering (-1..1 of the vehicle's lock D+0x08), xmm3 =
//! the assist offset added to it, and at entry `[rsp+0x28]` the mode (0 caster, 1/2 driven, 3 the game's own direct
//! set). Its entry is hooked as the gearbox update is ([`crate::gearbox`]'s `hook_entry`): for the player's O only,
//! in modes 1 and 2 only, with a fresh target, the thunk's saved xmm1 becomes the target and xmm3 0. Everything else
//! passes through untouched. The slew limit, Ackermann, toe and the ±2·lock clamp still apply after it.
//!
//! The hook runs on the game's physics thread (and its prediction sims): atomics only, no lock, no allocation, no
//! logging. The runtime publishes the target every tick ([`set_steer_direct`]); the seat poller publishes
//! [`PLAYER_O`] and logs what the hook counted.
//!
//! `steer_direct = 0` at start: the hook is **not installed** (the title's code is left exactly as without it), the
//! safer of the two options: an installed hook that passes through still runs our thunk on every call of every
//! vehicle; not installing it cannot change anything. Turning it on later needs a restart (patching a function the
//! physics thread may be running is not safe); turning it off later is immediate (PLAYER_O 0: pass-through).

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release, Ordering::SeqCst};

/// The steering function (RVA from the preferred base).
pub(crate) const STEER_SET: usize = 0x0513_5ca0;
/// `push r15; push r14; push r13; push r12` (as the gearbox update's).
pub(crate) const STEER_SET_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
/// A target older than this (ms) is not applied.
pub(crate) const FRESH_MS: u64 = 100;
/// The counters are logged once after this much direct driving (ms) of a vehicle.
pub(crate) const COUNT_MS: u64 = 5_000;
/// At entry the hook sees the stack from its saved registers: `Regs::ret` (the return address, at entry rsp) is at
/// `regs + 0x40`, and the fifth argument (the mode) at entry `rsp + 0x28`.
const MODE_FROM_REGS: usize = 0x40 + 0x28;

/// The player's O (component 0x32 of the vehicle the wheel drives) while direct steering is wanted, else 0.
pub(crate) static PLAYER_O: AtomicU64 = AtomicU64::new(0);
/// The target steering (f32 bits, -1..1 of the full lock) and when it was written (ms on [`crate::player::ms`]; 0:
/// none, the runtime does not want direct steering).
static TARGET: AtomicU32 = AtomicU32::new(0);
static TARGET_AT: AtomicU64 = AtomicU64::new(0);
/// The lock (degrees) the target was computed with, for the log.
static LOCK_DEG: AtomicU32 = AtomicU32::new(0);
/// The single switch for auto-drive: when the game's auto-drive is detected (later), set it and direct steering
/// stands aside (PLAYER_O 0) so the game steers.
static AUTODRIVE: AtomicBool = AtomicBool::new(false);
/// The hook is in place.
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// The last O the hook overrode (for the "direct for vehicle" line).
static APPLIED_O: AtomicU64 = AtomicU64::new(0);
static COUNTS: Counts = Counts::new();

/// The runtime, every tick: the target steering `s` in the wheel's convention (-1..1 of the game's full lock,
/// **positive = right**, the sign of the stick's LX for the same input) and the lock (degrees) it was computed with,
/// or None when direct steering is not wanted (`steer_direct = 0`, not driving, no wheel input, the test pilot, no
/// mapping). Stored in the game's convention ([`game_steer`]). None clears [`PLAYER_O`] at once.
pub fn set_steer_direct(target: Option<(f32, f32)>) {
    match target {
        Some((s, lock_deg)) => {
            TARGET.store(game_steer(s).to_bits(), Relaxed);
            LOCK_DEG.store(lock_deg.to_bits(), Relaxed);
            // The time last, a Release store: a hook that loads it first (Acquire), then the target, sees this target
            // (or a newer one) whenever it sees this time.
            TARGET_AT.store(crate::player::ms().max(1), Release);
        }
        None => {
            TARGET_AT.store(0, SeqCst);
            PLAYER_O.store(0, SeqCst);
        }
    }
}

/// The game's steering (the hooked function's xmm1, Y+0x1b8, Y+0x1bc "desired") is **positive to the left**: the
/// opposite sign of the pad's LX and of the wheel (positive = right). Run 15, stock path: LX -1.000 (cmd_steer, full
/// left) gave desired +1.000 and wheels(deg) +21.3/+18.1; direct with xmm1 = +1 gave wheels +38.4, xmm1 = -1 gave
/// -38.4. So xmm1 = -s for a wheel-convention s. (Phase 2a published s unconverted: the car steered the wrong way.)
pub(crate) fn game_steer(s: f32) -> f32 {
    -s
}

/// The game's steering `g` (left positive) in the wheel's convention (right positive): the same negation as
/// [`game_steer`], the other way.
pub(crate) fn wheel_steer(g: f32) -> f32 {
    -g
}

/// The game's auto-drive is on (detected by [`crate::autodrive`] on the seat poller): direct steering stands aside
/// while it is.
pub(crate) fn set_autodrive(on: bool) {
    AUTODRIVE.store(on, SeqCst);
    if on {
        PLAYER_O.store(0, SeqCst);
    }
}

/// Whether the game's auto-drive is on (as last set by [`set_autodrive`]).
pub(crate) fn autodrive() -> bool {
    AUTODRIVE.load(SeqCst)
}

/// Whether the hook is installed (`steer_direct = 1` at start, the prologue as expected).
pub fn direct_installed() -> bool {
    INSTALLED.load(Relaxed)
}

/// The rule for [`PLAYER_O`]: the vehicle's O while the runtime wants direct steering (a target written, `want`),
/// the player is the seated driver of a car or quad (`wheel_vehicle` non-zero), its link resolved `comp`, and the
/// game's auto-drive is off; else 0.
pub(crate) fn player_o(want: bool, wheel_vehicle: u64, comp: u64, autodrive: bool) -> u64 {
    if want && wheel_vehicle != 0 && !autodrive { comp } else { 0 }
}

/// The poller, on every seat change it publishes: PLAYER_O cleared at once (before the new vehicle is published).
pub(crate) fn seat_changed() {
    PLAYER_O.store(0, SeqCst);
}

/// The poller, every poll: PLAYER_O for the vehicle the wheel drives (0: none) and its component 0x32 (0: no link).
pub(crate) fn publish(wheel_vehicle: u64, comp: u64) {
    let want = TARGET_AT.load(SeqCst) != 0;
    PLAYER_O.store(player_o(want, wheel_vehicle, comp, AUTODRIVE.load(SeqCst)), SeqCst);
}

/// The hook's decision: the steering to set (the target clamped to -1..1) when `rcx` is the player's O (non-zero),
/// the mode is 1 or 2, and the target (`at` ms, 0 none) was written less than [`FRESH_MS`] before `now`; else None
/// (pass through). Mode 3 is the game's own direct set: never touched.
pub(crate) fn decide(rcx: u64, player_o: u64, mode: u32, now: u64, at: u64, target: f32) -> Option<f32> {
    if player_o == 0 || rcx != player_o || !(mode == 1 || mode == 2) {
        return None;
    }
    if at == 0 || now.saturating_sub(at) >= FRESH_MS || !target.is_finite() {
        return None;
    }
    Some(target.clamp(-1.0, 1.0))
}

/// The hook's counts for the player's O (relaxed atomics): overrides, and calls passed through by mode (0..=3, then
/// any other).
pub(crate) struct Counts {
    overrides: AtomicU32,
    passes: [AtomicU32; 5],
}

/// What [`Counts::take`] gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CountSnap {
    pub overrides: u32,
    pub passes: [u32; 5],
}

impl Counts {
    pub(crate) const fn new() -> Self {
        Counts {
            overrides: AtomicU32::new(0),
            passes: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
        }
    }

    pub(crate) fn overridden(&self) {
        self.overrides.fetch_add(1, Relaxed);
    }

    pub(crate) fn passed(&self, mode: u32) {
        self.passes[(mode as usize).min(4)].fetch_add(1, Relaxed);
    }

    /// The counts since the last take (counting starts over).
    pub(crate) fn take(&self) -> CountSnap {
        CountSnap {
            overrides: self.overrides.swap(0, Relaxed),
            passes: [0, 1, 2, 3, 4].map(|k| self.passes[k].swap(0, Relaxed)),
        }
    }
}

/// The counters line over `secs` seconds.
pub(crate) fn counts_line(c: &CountSnap, secs: f32) -> String {
    let secs = secs.max(0.001);
    let p = c.passes;
    format!(
        "steering: direct counters over {secs:.1} s: {} overrides ({:.0}/s); passed through by mode: 0={} 1={} 2={} \
         3={} other={}",
        c.overrides,
        c.overrides as f32 / secs,
        p[0],
        p[1],
        p[2],
        p[3],
        p[4]
    )
}

/// The poller's news about direct steering: the first override of each vehicle, and the counters once after
/// [`COUNT_MS`] of it.
#[derive(Debug, Default)]
pub(crate) struct News {
    /// The O being followed, since when (ms), and whether its first override and its counters were told.
    o: u64,
    since: u64,
    applied_told: bool,
    counts_told: bool,
}

impl News {
    /// One poll at `now` (ms): PLAYER_O `o`, the vehicle `veh`, the last O the hook overrode `applied`, the lock
    /// (degrees) and the counters. Returns the lines to log.
    pub(crate) fn tick(&mut self, o: u64, veh: u64, applied: u64, lock_deg: f32, now: u64, counts: &Counts) -> Vec<String> {
        let mut out = Vec::new();
        if o == 0 {
            // Off (on foot, a passenger, turned off): the next O starts over, and its counts too.
            if self.o != 0 {
                *self = News::default();
            }
            return out;
        }
        if o != self.o {
            *self = News { o, since: now, ..News::default() };
            let _ = counts.take();
        }
        if !self.applied_told && applied == o {
            self.applied_told = true;
            out.push(format!("steering: direct for vehicle {veh:#x} (lock {lock_deg:.1} deg)"));
        }
        if !self.counts_told && now.saturating_sub(self.since) >= COUNT_MS {
            self.counts_told = true;
            out.push(counts_line(&counts.take(), now.saturating_sub(self.since) as f32 / 1000.0));
        }
        out
    }
}

/// The seat poller, every poll: PLAYER_O published and the news logged.
pub(crate) fn poll(news: &mut News, wheel_vehicle: u64, comp: u64, now: u64) -> Vec<String> {
    publish(wheel_vehicle, comp);
    news.tick(
        PLAYER_O.load(SeqCst),
        wheel_vehicle,
        APPLIED_O.load(Relaxed),
        f32::from_bits(LOCK_DEG.load(Relaxed)),
        now,
        &COUNTS,
    )
}

/// For the research line: `direct=+0.512 lock*direct=19.6 deg` while direct steering applies (the target and the
/// lock in radians), else `direct=off`.
pub(crate) fn research_text(lock_rad: Option<f32>) -> String {
    let o = PLAYER_O.load(Relaxed);
    let at = TARGET_AT.load(Acquire);
    let fresh = o != 0 && at != 0 && crate::player::ms().saturating_sub(at) < FRESH_MS;
    if !fresh {
        return "direct=off".to_owned();
    }
    let s = f32::from_bits(TARGET.load(Relaxed)).clamp(-1.0, 1.0);
    match lock_rad {
        Some(l) => format!("direct={s:+.3} lock*direct={:.1} deg", (l * s).to_degrees()),
        None => format!("direct={s:+.3} lock*direct=?"),
    }
}

/// The hook's routine: see the module. Atomics only.
///
/// # Safety
/// Called by the entry thunk with its saved registers, at the entry of 0x145135ca0 (or a function with the same
/// stack layout: the fifth argument at entry `rsp + 0x28`).
#[cfg(windows)]
unsafe extern "C" fn steer_entered(regs: *mut crate::gearbox::hook::Regs) {
    let o = PLAYER_O.load(Relaxed);
    // SAFETY: the thunk's saved registers.
    let rcx = unsafe { (*regs).rcx };
    if o == 0 || rcx != o {
        return;
    }
    // SAFETY: entry rsp + 0x28, the caller's fifth argument slot (the stack above the return address).
    let mode = unsafe { ((regs as *const u8).add(MODE_FROM_REGS) as *const u32).read_unaligned() };
    // The time first (Acquire), then the target: the writer's "time last" protocol, read in reverse.
    let at = TARGET_AT.load(Acquire);
    let target = f32::from_bits(TARGET.load(Relaxed));
    match decide(rcx, o, mode, crate::player::ms(), at, target) {
        Some(s) => {
            // SAFETY: the thunk's own save slots for xmm1 and xmm3, restored into the registers after this returns.
            unsafe {
                crate::gearbox::hook::set_saved_xmm_f32(regs, 1, s);
                crate::gearbox::hook::set_saved_xmm_f32(regs, 3, 0.0);
            }
            COUNTS.overridden();
            if APPLIED_O.load(Relaxed) != o {
                APPLIED_O.store(o, Relaxed);
            }
        }
        None => COUNTS.passed(mode),
    }
}

/// Hooks the steering function in the image at `base` when `steer_direct` (at start) asks for it; logs the outcome.
///
/// # Safety
/// Patches the title's code: call once, from the install thread, as the gearbox hook is.
#[cfg(windows)]
pub(crate) unsafe fn install(base: usize, steer_direct: bool) {
    use wheel_core::log;
    if !steer_direct {
        log::line(
            "steering: direct steering hook not installed (steer_direct = 0; set steer_direct = 1 and restart the game \
             to try it)",
        );
        return;
    }
    let mut found = [0u8; 8];
    if !crate::image::read_into(base + STEER_SET, &mut found) || found != STEER_SET_PROLOGUE {
        log::line(format!("steering: direct steering unavailable (prologue mismatch at base+{STEER_SET:#x})"));
        return;
    }
    // SAFETY: the image's code, its prologue just checked (`hook_entry` checks it again).
    match unsafe { crate::gearbox::hook::hook_entry(base + STEER_SET, &STEER_SET_PROLOGUE, steer_entered) } {
        Ok(()) => {
            INSTALLED.store(true, Relaxed);
            log::line(format!(
                "steering: direct steering hook installed at base+{STEER_SET:#x} (steer_direct = {})",
                u8::from(steer_direct)
            ));
        }
        Err(e) => log::line(format!("steering: direct steering unavailable (hook not installed: {e})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const O: u64 = 0x2_0000_1230;

    #[test]
    fn the_override_applies_to_the_players_o_in_modes_1_and_2_with_a_fresh_target() {
        let d = |rcx, mode, now| decide(rcx, O, mode, now, 1000, 0.25);
        assert_eq!(d(O, 1, 1000), Some(0.25));
        assert_eq!(d(O, 2, 1050), Some(0.25));
        // Another vehicle's O, or no player O: passed through.
        assert_eq!(d(O + 0x10, 1, 1000), None);
        assert_eq!(decide(0, 0, 1, 1000, 1000, 0.25), None, "no player O: rcx 0 is not a match");
        assert_eq!(decide(O, 0, 1, 1000, 1000, 0.25), None);
        // Mode 0 (caster), 3 (the game's own direct set) and anything else: never touched.
        for mode in [0, 3, 4, u32::MAX] {
            assert_eq!(d(O, mode, 1000), None, "mode {mode}");
        }
    }

    #[test]
    fn the_target_must_be_written_less_than_100_ms_ago() {
        let d = |now| decide(O, O, 1, now, 1000, 0.5);
        assert_eq!(d(1099), Some(0.5), "99 ms");
        assert_eq!(d(1100), None, "100 ms");
        assert_eq!(d(1101), None, "101 ms");
        assert_eq!(decide(O, O, 1, 1000, 0, 0.5), None, "no target written");
        // A clock read just before the target was written: fresh.
        assert_eq!(decide(O, O, 2, 999, 1000, 0.5), Some(0.5));
    }

    #[test]
    fn the_wheel_s_right_is_the_game_s_negative_steering() {
        // Run 15: LX full left (-1) gave the game's desired +1 and positive wheel angles; xmm1 = +1 gave +38.4 deg.
        assert_eq!(game_steer(1.0), -1.0, "full right on the wheel: the game's -1");
        assert_eq!(game_steer(-0.25), 0.25, "left: positive for the game");
        assert_eq!(game_steer(0.0), 0.0);
        set_autodrive(false);
        set_steer_direct(Some((0.4, 38.4)));
        assert_eq!(f32::from_bits(TARGET.load(SeqCst)), -0.4, "stored in the game's sign");
        set_steer_direct(None);
    }

    #[test]
    fn the_games_left_positive_steering_is_the_wheels_negative() {
        // The auto-drive's steering, desired +1 (full left in run 15): the wheel's full left, -1.
        assert_eq!(wheel_steer(1.0), -1.0);
        assert_eq!(wheel_steer(-0.3), 0.3, "the game's right");
        for s in [-1.0f32, -0.4, 0.0, 0.7] {
            assert_eq!(wheel_steer(game_steer(s)), s, "round trip");
        }
    }

    #[test]
    fn the_target_is_clamped_to_the_full_lock() {
        let d = |t| decide(O, O, 1, 1000, 1000, t);
        assert_eq!(d(1.7), Some(1.0));
        assert_eq!(d(-3.0), Some(-1.0));
        assert_eq!(d(-1.0), Some(-1.0));
        assert_eq!(d(f32::NAN), None, "no number: passed through");
        assert_eq!(d(f32::INFINITY), None);
    }

    #[test]
    fn player_o_is_the_drivers_o_only_while_wanted_and_no_auto_drive() {
        const VEH: u64 = 0x1_0000_0040;
        assert_eq!(player_o(true, VEH, O, false), O);
        assert_eq!(player_o(false, VEH, O, false), 0, "steer_direct = 0, the test pilot, no input: not wanted");
        assert_eq!(player_o(true, 0, O, false), 0, "on foot or a passenger: no wheel vehicle");
        assert_eq!(player_o(true, VEH, 0, false), 0, "no link: no O");
        assert_eq!(player_o(true, VEH, O, true), 0, "auto-drive: the game steers");
    }

    /// The statics, as the runtime and the poller drive them (tests run on one thread in this crate).
    #[test]
    fn player_o_is_published_by_the_poller_and_cleared_at_once() {
        const VEH: u64 = 0x1_0000_0040;
        let mut news = News::default();
        set_autodrive(false);
        set_steer_direct(None);
        let _ = poll(&mut news, VEH, O, 0);
        assert_eq!(PLAYER_O.load(SeqCst), 0, "steer_direct = 0 (the runtime sends None)");
        set_steer_direct(Some((0.3, 38.4)));
        let _ = poll(&mut news, VEH, O, 0);
        assert_eq!(PLAYER_O.load(SeqCst), O, "the seated driver, wanted, linked");
        // A seat change: cleared at once, before the next poll.
        seat_changed();
        assert_eq!(PLAYER_O.load(SeqCst), 0);
        // On foot or as a passenger: the poller's wheel vehicle is 0.
        let _ = poll(&mut news, 0, 0, 0);
        assert_eq!(PLAYER_O.load(SeqCst), 0);
        let _ = poll(&mut news, VEH, O, 0);
        assert_eq!(PLAYER_O.load(SeqCst), O);
        // The test pilot (or steer_direct turned off): the runtime sends None, cleared at once.
        set_steer_direct(None);
        assert_eq!(PLAYER_O.load(SeqCst), 0);
        let _ = poll(&mut news, VEH, O, 0);
        assert_eq!(PLAYER_O.load(SeqCst), 0, "and not published again");
        // Auto-drive: cleared at once, not published while on.
        set_steer_direct(Some((0.3, 38.4)));
        let _ = poll(&mut news, VEH, O, 0);
        set_autodrive(true);
        assert_eq!(PLAYER_O.load(SeqCst), 0);
        let _ = poll(&mut news, VEH, O, 0);
        assert_eq!(PLAYER_O.load(SeqCst), 0);
        set_autodrive(false);
        set_steer_direct(None);
    }

    #[test]
    fn the_news_tells_the_first_override_and_the_counters_once() {
        let c = Counts::new();
        let mut n = News::default();
        assert!(n.tick(0, 0, 0, 0.0, 0, &c).is_empty());
        // Counts from before the vehicle are dropped when it starts.
        c.overridden();
        assert!(n.tick(O, 0xa0, 0, 38.4, 1000, &c).is_empty(), "not applied yet");
        let lines = n.tick(O, 0xa0, O, 38.4, 1100, &c);
        assert_eq!(lines, vec!["steering: direct for vehicle 0xa0 (lock 38.4 deg)".to_owned()]);
        for _ in 0..600 {
            c.overridden();
        }
        c.passed(3);
        c.passed(0);
        c.passed(7);
        assert!(n.tick(O, 0xa0, O, 38.4, 5999, &c).is_empty());
        let lines = n.tick(O, 0xa0, O, 38.4, 6000, &c);
        assert_eq!(
            lines,
            vec!["steering: direct counters over 5.0 s: 600 overrides (120/s); passed through by mode: 0=1 1=0 2=0 \
                  3=1 other=1"
                .to_owned()]
        );
        assert!(n.tick(O, 0xa0, O, 38.4, 12_000, &c).is_empty(), "once");
        // Off, then another vehicle: told again.
        assert!(n.tick(0, 0, O, 38.4, 12_050, &c).is_empty());
        let lines = n.tick(O + 0x10, 0xb0, O + 0x10, 40.0, 12_100, &c);
        assert_eq!(lines, vec!["steering: direct for vehicle 0xb0 (lock 40.0 deg)".to_owned()]);
    }

    /// The real hook through the real thunk, on a function of ours with the same prologue and the same arguments:
    /// `push r15; push r14; push r13; push r12 | vaddss xmm0, xmm1, xmm3 | pop r12; pop r13; pop r14; pop r15; ret`
    /// (it returns steer + offset, as the game's pre-slew angle is lock × (xmm1 + xmm3)).
    #[cfg(windows)]
    #[test]
    fn the_hook_sets_xmm1_and_xmm3_through_the_thunk() {
        let mut code = STEER_SET_PROLOGUE.to_vec();
        code.extend([0xC5, 0xF2, 0x58, 0xC3]);
        code.extend([0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0xC3]);
        let entry = crate::gearbox::hook::test_code_page(steer_entered as *const () as usize, &code);
        // SAFETY: our page, not running.
        unsafe { crate::gearbox::hook::hook_entry(entry, &STEER_SET_PROLOGUE, steer_entered) }.unwrap();
        type SetSteer = extern "C" fn(u64, f32, f32, f32, u32, u64) -> f32;
        // SAFETY: the code above, with the Windows x64 convention.
        let f: SetSteer = unsafe { std::mem::transmute(entry) };
        set_autodrive(false);
        set_steer_direct(Some((0.7, 38.4)));
        PLAYER_O.store(O, SeqCst);
        let _ = COUNTS.take();
        assert_eq!(f(O, 0.3, 0.0, 0.1, 1, 0), -0.7, "mode 1: steer = the target in the game's sign (0.7 right = -0.7), offset 0");
        assert_eq!(f(O, 0.3, 0.0, 0.1, 2, 0), -0.7, "mode 2");
        assert_eq!(f(O, 0.3, 0.0, 0.1, 3, 0), 0.3 + 0.1, "mode 3: untouched");
        assert_eq!(f(O, 0.3, 0.0, 0.1, 0, 0), 0.3 + 0.1, "mode 0: untouched");
        assert_eq!(f(O + 0x10, 0.3, 0.0, 0.1, 1, 0), 0.3 + 0.1, "another vehicle: untouched");
        set_steer_direct(Some((1.8, 38.4)));
        PLAYER_O.store(O, SeqCst);
        assert_eq!(f(O, 0.3, 0.0, 0.1, 1, 0), -1.0, "clamped (1.8 right: the full lock right, -1 for the game)");
        let c = COUNTS.take();
        assert_eq!(c, CountSnap { overrides: 3, passes: [1, 0, 0, 1, 0] });
        assert_eq!(APPLIED_O.load(Relaxed), O);
        // Not wanted any more: PLAYER_O 0, everything passes through (not even counted).
        set_steer_direct(None);
        assert_eq!(f(O, 0.3, 0.0, 0.1, 1, 0), 0.3 + 0.1);
        assert_eq!(COUNTS.take(), CountSnap::default());
        APPLIED_O.store(0, Relaxed);
    }
}
