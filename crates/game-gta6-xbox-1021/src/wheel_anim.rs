//! Cabin wheel animation (`wheel_anim = 1`): the steering wheel drawn in the cabin turns with the real wheel, degree
//! for degree. Evidence: `docs/research/research-wheel-anim.md`.
//!
//! The game turns the cabin wheel from its "Steering" value times the model's f32 at `*(V+0x20)+0x218` (`scale`, the
//! cabin-wheel angle at full Steering) in two places ([`SITES`]): the driver's update 0x143d6c9d0 (bone
//! `steeringwheel` 0x80, else `steering` 0x7f, axis 4, angle `−Steering × scale`, the call at 0x143d6cad3; the one
//! seen in game, run 1 of 2026-12-16) and the vehicle's update 0x143d00740 (bone 0x7f, axis 5, `+Steering × scale`,
//! the call at 0x143d00c4e). Each call is redirected to a thunk: for the vehicle the wheel drives, with a fresh
//! target, its angle argument (xmm3) becomes the real wheel's angle in that site's sign. Every other vehicle, bone and
//! caller is untouched.
//!
//! The routine runs on a game thread: atomics only, no lock, no allocation, no logging. The runtime publishes the
//! wheel's angle every tick ([`set_wheel_angle`]); the seat poller publishes [`PLAYER_V`] and logs what the hook saw.
//!
//! `wheel_anim = 0` at start: the call is **not redirected** (the title's code is left exactly as without it).
//! Turning it off later is immediate (PLAYER_V 0: pass-through); turning it on later needs a restart.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release, Ordering::SeqCst};

/// One call that turns the cabin wheel: where it is (RVAs from the preferred base), what it calls, the code checked
/// around it (from its first instruction to the end of the call), and the sign of its angle against Steering × scale.
pub(crate) struct Site {
    pub name: &'static str,
    pub call: usize,
    pub target: usize,
    pub context_at: usize,
    pub context: &'static [u8],
    /// +1: the game's angle is `Steering × scale`; −1: `−Steering × scale`.
    pub sign: f32,
    /// Whether the game's angle there is scaled by the model's `scale` (else it is an angle in its own right, and the
    /// real wheel's angle is set as it is, in the site's sign).
    pub scaled: bool,
}

/// The vehicle's update (0x143d00740), the call seen live (run 3 of 2026-12-16, the research probe: the only bone
/// rotation of the player's car): bone `steeringwheel` 0x80, axis 4, angle from the mailbox `[rsi+0x46c]` (set
/// elsewhere, FLT_MAX when empty, reset after the call), right positive (run 4: -103 deg steering left, +103 right).
const MAILBOX_CONTEXT: [u8; 0x3a] = [
    0xc5, 0xfa, 0x10, 0x9e, 0x6c, 0x04, 0x00, 0x00, // vmovss xmm3, [rsi+0x46c]
    0xc5, 0xf8, 0x2e, 0x1d, 0xd5, 0x62, 0x2c, 0x02, // vucomiss xmm3, [FLT_MAX]
    0x75, 0x02, // jnz
    0x7b, 0x30, // jnp (empty: skip)
    0x48, 0x89, 0xf9, // mov rcx, rdi
    0xba, 0x80, 0x00, 0x00, 0x00, // mov edx, 0x80
    0x41, 0xb8, 0x04, 0x00, 0x00, 0x00, // mov r8d, 4
    0xc6, 0x44, 0x24, 0x30, 0x00, // mov byte [rsp+0x30], 0
    0x48, 0xc7, 0x44, 0x24, 0x28, 0x00, 0x00, 0x00, 0x00, // mov qword [rsp+0x28], 0
    0xc6, 0x44, 0x24, 0x20, 0x01, // mov byte [rsp+0x20], 1
    0xe8, 0x7b, 0x9b, 0x58, 0x01, // call 0x14528a820
];

/// The driver's update (0x143d6c9d0): `xmm3 = −1 × Steering' × scale`, `SetComponentRotation` by bone index
/// (0x14528a840) for `steeringwheel` (else `steering`), axis 4.
const DRIVER_CONTEXT: [u8; 0x2b] = [
    0x48, 0x8b, 0x46, 0x20, // mov rax, [rsi+0x20]
    0xc5, 0xfa, 0x59, 0xc6, // vmulss xmm0, xmm0, xmm6   (xmm0 = -1.0)
    0x48, 0x89, 0xf1, // mov rcx, rsi
    0xc5, 0xfa, 0x59, 0x98, 0x18, 0x02, 0x00, 0x00, // vmulss xmm3, xmm0, [rax+0x218]
    0xb0, 0x01, // mov al, 1
    0x48, 0xc7, 0x44, 0x24, 0x28, 0x00, 0x00, 0x00, 0x00, // mov qword [rsp+0x28], 0
    0x88, 0x44, 0x24, 0x30, // mov [rsp+0x30], al
    0x88, 0x44, 0x24, 0x20, // mov [rsp+0x20], al
    0xe8, 0x68, 0xdd, 0x51, 0x01, // call 0x14528a840
];

/// The vehicle's update (0x143d00740): bone 0x7f, axis 5, `xmm3 = Steering × scale`, `SetComponentRotation` by
/// hierarchy id (0x14528a820).
const VEHICLE_CONTEXT: [u8; 0x32] = [
    0x48, 0x8b, 0x47, 0x20, // mov rax, [rdi+0x20]
    0x48, 0x89, 0xf9, // mov rcx, rdi
    0xba, 0x7f, 0x00, 0x00, 0x00, // mov edx, 0x7f
    0x41, 0xb8, 0x05, 0x00, 0x00, 0x00, // mov r8d, 5
    0xc5, 0xc2, 0x59, 0x98, 0x18, 0x02, 0x00, 0x00, // vmulss xmm3, xmm7, [rax+0x218]
    0xc6, 0x44, 0x24, 0x30, 0x00, // mov byte [rsp+0x30], 0
    0x48, 0xc7, 0x44, 0x24, 0x28, 0x00, 0x00, 0x00, 0x00, // mov qword [rsp+0x28], 0
    0xc6, 0x44, 0x24, 0x20, 0x01, // mov byte [rsp+0x20], 1
    0xe8, 0xcd, 0x9b, 0x58, 0x01, // call 0x14528a820
];

pub(crate) const SITES: [Site; 3] = [
    Site {
        name: "driver",
        call: 0x03d6_cad3,
        target: 0x0528_a840,
        context_at: 0x03d6_caad,
        context: &DRIVER_CONTEXT,
        sign: -1.0,
        scaled: true,
    },
    Site {
        name: "vehicle",
        call: 0x03d0_0c4e,
        target: 0x0528_a820,
        context_at: 0x03d0_0c21,
        context: &VEHICLE_CONTEXT,
        sign: 1.0,
        scaled: true,
    },
    Site {
        name: "steeringwheel",
        call: 0x03d0_0ca0,
        target: 0x0528_a820,
        context_at: 0x03d0_0c6b,
        context: &MAILBOX_CONTEXT,
        sign: -1.0,
        scaled: false,
    },
];
/// The hands: the driver's animation update (0x14548b890) reads the vehicle's Steering (GetSteering, `call 0x144fe3410`
/// at 0x14548b92c, `ebp` = the vehicle's `[V+0x9c]`) and eases the hands' phase toward `0.5 - 0.5 × Steering /
/// factor`; it gives the anim network the wheel's max angle (float 0x39d4b9c3, degrees: 135 for the Buffalo and the
/// Bus, 360 when a model has none) at 0x14548bbfb (the value at `[r8]`; the call before it, at 0x14548bbdb, has
/// `ecx = [V+0x9c]` and marks the thread); the wheel angle is `max × (2 × phase - 1)`. For the player's vehicle the
/// max becomes the real wheel's half range and the hands' Steering `-angle / half range`: the game's animation is
/// asked for the rim the mod turns ([`hands_steering_for`]).
const HANDS_STEER_CALL: usize = 0x0548_b92c;
const HANDS_STEER_TARGET: usize = 0x04fe_3410;
const HANDS_STEER_AT: usize = 0x0548_b903;
const HANDS_STEER_CONTEXT: [u8; 0x2e] = [
    0x8b, 0xaa, 0x9c, 0x00, 0x00, 0x00, // mov ebp, [rdx+0x9c]
    0x48, 0x89, 0xce, // mov rsi, rcx
    0x48, 0x89, 0xd7, // mov rdi, rdx
    0x89, 0xe9, // mov ecx, ebp
    0xe8, 0x6a, 0x7e, 0xa2, 0xff, // call 0x144eb3780
    0x48, 0x85, 0xc0, // test rax, rax
    0x0f, 0x84, 0xb7, 0x03, 0x00, 0x00, // jz
    0x89, 0xe9, // mov ecx, ebp
    0x49, 0x89, 0xc6, // mov r14, rax
    0xe8, 0xe7, 0x73, 0xa3, 0xff, // call 0x144ec2d10
    0x48, 0x89, 0xc1, // mov rcx, rax
    0xe8, 0xdf, 0x7a, 0xb5, 0xff, // call 0x144fe3410 (GetSteering)
];
const HANDS_ID_CALL: usize = 0x0548_bbdb;
const HANDS_ID_TARGET: usize = 0x00bb_e510;
const HANDS_ID_AT: usize = 0x0548_bbcc;
const HANDS_ID_CONTEXT: [u8; 0x14] = [
    0x8b, 0x8f, 0x9c, 0x00, 0x00, 0x00, // mov ecx, [rdi+0x9c]
    0x8a, 0x97, 0xfa, 0x00, 0x00, 0x00, // mov dl, [rdi+0xfa]
    0x41, 0x89, 0xe8, // mov r8d, ebp
    0xe8, 0x30, 0x29, 0x73, 0xfb, // call 0x140bbe510
];
const HANDS_PARAM_CALL: usize = 0x0548_bbfb;
const HANDS_PARAM_TARGET: usize = 0x0017_c310;
const HANDS_PARAM_AT: usize = 0x0548_bbe0;
const HANDS_PARAM_CONTEXT: [u8; 0x20] = [
    0x4c, 0x8d, 0x44, 0x24, 0x34, // lea r8, [rsp+0x34]
    0xba, 0xc3, 0xb9, 0xd4, 0x39, // mov edx, 0x39d4b9c3
    0x4c, 0x89, 0xe1, // mov rcx, r12
    0x66, 0x41, 0xb9, 0x02, 0x00, // mov r9w, 2
    0xc5, 0xf8, 0x28, 0xf0, // vmovaps xmm6, xmm0
    0xc4, 0xc1, 0x7a, 0x11, 0x00, // vmovss [r8], xmm0
    0xe8, 0x10, 0x07, 0xcf, 0xfa, // call 0x14017c310
];
const HANDS_PARAM: u32 = 0x39d4_b9c3;
/// The player's vehicle's `[V+0x9c]` (low 32 bits) with bit 32 set; 0: none.
static PLAYER_ID: AtomicU64 = AtomicU64::new(0);
/// The thread whose animation update is the player's right now (0: none).
static HANDS_TID: AtomicU32 = AtomicU32::new(0);
/// The real wheel's half range (f32 bits, radians; 0: unknown).
static WHEEL_HALF: AtomicU32 = AtomicU32::new(0);
/// What the hands' update last saw and gave for the player (f32 bits): the game's Steering and max angle (degrees),
/// and the Steering given.
static HANDS_S0: AtomicU32 = AtomicU32::new(0);
static HANDS_MAX0: AtomicU32 = AtomicU32::new(0);
static HANDS_S: AtomicU32 = AtomicU32::new(0);

/// The runtime, every tick: the wheel's whole range (degrees lock to lock, `wheel_range_deg`).
pub fn set_wheel_range(deg: f32) {
    let half = if deg.is_finite() && deg > 0.0 { (deg / 2.0).to_radians() } else { 0.0 };
    WHEEL_HALF.store(half.to_bits(), Relaxed);
}

/// The Steering the hands' animation is given for the rim angle set in the cabin (`set`, rad, the mailbox's sign:
/// right positive), with `half` the wheel's half range (rad) given as the max: `-set / half`, within ±1 (the game's
/// own wheel is `-max × Steering`, left positive). None (the game's own) with no usable half range.
pub(crate) fn hands_steering_for(set: f32, half: f32) -> Option<f32> {
    if !set.is_finite() || !half.is_finite() || half < 0.1 {
        return None;
    }
    Some((-set / half).clamp(-1.0, 1.0))
}

/// The rim angle set for the player's vehicle now (rad, the mailbox's sign), if the cabin wheel follows the wheel.
fn rim_now() -> Option<f32> {
    let v = PLAYER_V.load(Relaxed);
    let when = ANGLE_AT.load(Acquire);
    let angle = f32::from_bits(ANGLE.load(Relaxed));
    decide(v, v, crate::player::ms(), when, angle, 1.0, SITES[2].sign)
}

#[cfg(windows)]
fn thread_id() -> u32 {
    // SAFETY: no arguments, no state.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Before `call 0x140bbe510` (ecx = the vehicle's `[V+0x9c]`): marks this thread when it is the player's vehicle.
///
/// # Safety
/// Called by the call-site thunk with its saved registers.
#[cfg(windows)]
unsafe extern "C" fn hands_id_called(regs: *mut crate::gearbox::hook::Regs) {
    // SAFETY: the thunk's saved registers.
    let id = unsafe { (*regs).rcx } as u32;
    let player = PLAYER_ID.load(Relaxed);
    let tid = thread_id();
    if player != 0 && player as u32 == id {
        HANDS_TID.store(tid, Relaxed);
    } else if HANDS_TID.load(Relaxed) == tid {
        HANDS_TID.store(0, Relaxed);
    }
}

/// The filter on the hands' Steering read (see [`HANDS_STEER_CALL`]): `id` is the vehicle's `[V+0x9c]` (ebp), `s` the
/// game's Steering. Atomics only.
///
/// # Safety
/// Called by the filter stub on a game thread.
#[cfg(windows)]
unsafe extern "C" fn hands_steering(id: u32, s: f32) -> f32 {
    let player = PLAYER_ID.load(Relaxed);
    if player == 0 || player as u32 != id {
        return s;
    }
    HANDS_S0.store(s.to_bits(), Relaxed);
    let half = f32::from_bits(WHEEL_HALF.load(Relaxed));
    let used = rim_now().and_then(|set| hands_steering_for(set, half)).unwrap_or(s);
    HANDS_S.store(used.to_bits(), Relaxed);
    used
}

/// Before `call 0x14017c310` (the anim network float, `rdx` its name, `[r8]` its value): on the marked thread, the
/// wheel's max angle given to the hands is the real wheel's half range.
///
/// # Safety
/// Called by the call-site thunk with its saved registers; `r8` points at the caller's f32 (`lea r8,[rsp+0x34]`).
#[cfg(windows)]
unsafe extern "C" fn hands_param_called(regs: *mut crate::gearbox::hook::Regs) {
    // SAFETY: the thunk's saved registers.
    let (name, at) = unsafe { ((*regs).rdx as u32, (*regs).r8) };
    let tid = thread_id();
    if name != HANDS_PARAM || HANDS_TID.load(Relaxed) != tid {
        return;
    }
    HANDS_TID.store(0, Relaxed);
    // SAFETY: the caller's stack slot, just written (`vmovss [r8], xmm0`).
    let max0 = unsafe { (at as *const f32).read_unaligned() };
    HANDS_MAX0.store(max0.to_bits(), Relaxed);
    let half = f32::from_bits(WHEEL_HALF.load(Relaxed));
    if rim_now().is_none() || hands_steering_for(0.0, half).is_none() {
        return;
    }
    // SAFETY: as above; the game reads it back through r8 in the call.
    unsafe { (at as *mut f32).write_unaligned(half.to_degrees()) };
}

/// The image base the sites were hooked in (the routine tells them apart by their return address).
static BASE: AtomicU64 = AtomicU64::new(0);
/// Every call through a thunk (any vehicle), and the last `rcx` seen: for the research line.
static CALLS: AtomicU32 = AtomicU32::new(0);
static LAST_RCX: AtomicU64 = AtomicU64::new(0);
/// The site that last set an angle (index in [`SITES`] + 1; 0: none).
static LAST_SITE: AtomicU32 = AtomicU32::new(0);
/// In the vehicle: its model info. In the model info: the cabin-wheel angle (rad) at full Steering.
pub(crate) const VEH_MODEL: u64 = 0x20;
pub(crate) const MODEL_WHEEL_SCALE: u64 = 0x218;
/// A target older than this (ms) is not applied.
pub(crate) const FRESH_MS: u64 = 100;
/// The counters are logged once after this much driving (ms) of a vehicle.
pub(crate) const COUNT_MS: u64 = 5_000;
/// A scale outside this (rad, absolute) is not a cabin-wheel scale: the game's angle is kept.
const SCALE_MAX: f32 = 20.0;
/// The largest angle set (rad, each way): 3 turns (a 2160-degree wheel), far past any real wheel.
const ANGLE_MAX: f32 = 6.0 * std::f32::consts::PI;

/// The vehicle the wheel drives while the cabin wheel should follow it, else 0.
pub(crate) static PLAYER_V: AtomicU64 = AtomicU64::new(0);
/// The real wheel's angle (f32 bits, radians from the centre, right positive) and when it was written (ms on
/// [`crate::player::ms`]; 0: none).
static ANGLE: AtomicU32 = AtomicU32::new(0);
static ANGLE_AT: AtomicU64 = AtomicU64::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// What the hook last saw for the player's vehicle: the game's own angle (f32 bits, rad), the model's scale (f32
/// bits), the angle it set (f32 bits), and the vehicle.
static LAST_GAME: AtomicU32 = AtomicU32::new(0);
static LAST_SCALE: AtomicU32 = AtomicU32::new(0);
static LAST_SET: AtomicU32 = AtomicU32::new(0);
static APPLIED_V: AtomicU64 = AtomicU64::new(0);
static COUNTS: Counts = Counts::new();

/// The runtime, every tick: the real wheel's angle from the centre (degrees, right positive), or None when the cabin
/// wheel should not follow it (`wheel_anim = 0`, not driving, no input read this tick, the test pilot). None clears
/// [`PLAYER_V`] at once.
pub fn set_wheel_angle(deg: Option<f32>) {
    match deg.filter(|d| d.is_finite()) {
        Some(d) => {
            ANGLE.store(d.to_radians().to_bits(), Relaxed);
            // The time last (Release); the hook loads it first (Acquire), then the angle.
            ANGLE_AT.store(crate::player::ms().max(1), Release);
        }
        None => {
            ANGLE_AT.store(0, SeqCst);
            PLAYER_V.store(0, SeqCst);
        }
    }
}

/// Whether the call is redirected (`wheel_anim = 1` at start, the code as expected).
pub fn wheel_anim_installed() -> bool {
    INSTALLED.load(Relaxed)
}

/// The rule for [`PLAYER_V`]: the vehicle the wheel drives (`wheel_vehicle`, 0: none) while the runtime sends an
/// angle (`want`) and the game's auto-drive is off; else 0.
pub(crate) fn player_v(want: bool, wheel_vehicle: u64, autodrive: bool) -> u64 {
    if want && !autodrive { wheel_vehicle } else { 0 }
}

/// The poller, on every seat change: PLAYER_V cleared at once.
pub(crate) fn seat_changed() {
    PLAYER_V.store(0, SeqCst);
}

/// The angle (xmm3) to set, or None to keep the game's: `rcx` is the player's vehicle (non-zero), the angle
/// (`angle`, rad, right positive) was written less than [`FRESH_MS`] before `now`, and the model's `scale` is a
/// non-zero number within [`SCALE_MAX`]. The site's angle is `sign × Steering × scale` with Steering positive to the
/// left (`sign`: [`Site::sign`]), so the angle set is `−angle × sign × sign(scale)`: the cabin wheel turns the way the
/// game turns it for that side.
pub(crate) fn decide(rcx: u64, player_v: u64, now: u64, at: u64, angle: f32, scale: f32, sign: f32) -> Option<f32> {
    if player_v == 0 || rcx != player_v {
        return None;
    }
    if at == 0 || now.saturating_sub(at) >= FRESH_MS || !angle.is_finite() {
        return None;
    }
    if !scale.is_finite() || scale == 0.0 || scale.abs() > SCALE_MAX {
        return None;
    }
    Some((-angle * sign.signum() * scale.signum()).clamp(-ANGLE_MAX, ANGLE_MAX))
}

/// The site index for a return address `ret` in the image at `base` (the call's end), if it is one of [`SITES`].
pub(crate) fn site_of(ret: u64, base: u64) -> Option<usize> {
    let rva = ret.checked_sub(base)? as usize;
    SITES.iter().position(|s| s.call + 5 == rva)
}

/// The hook's counts for the player's vehicle: angles set, and calls left to the game (stale target, odd scale).
pub(crate) struct Counts {
    set: AtomicU32,
    kept: AtomicU32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CountSnap {
    pub set: u32,
    pub kept: u32,
}

impl Counts {
    pub(crate) const fn new() -> Self {
        Counts { set: AtomicU32::new(0), kept: AtomicU32::new(0) }
    }

    pub(crate) fn take(&self) -> CountSnap {
        CountSnap { set: self.set.swap(0, Relaxed), kept: self.kept.swap(0, Relaxed) }
    }
}

/// The poller's news: the first angle set for each vehicle (with the model's scale), and the counters once after
/// [`COUNT_MS`].
#[derive(Debug, Default)]
pub(crate) struct News {
    v: u64,
    since: u64,
    applied_told: bool,
    counts_told: bool,
}

impl News {
    /// One poll at `now` (ms): PLAYER_V `v`, the last vehicle the hook set an angle for, the model's scale as the
    /// hook last read it (rad). Returns the lines to log.
    pub(crate) fn tick(&mut self, v: u64, applied: u64, scale: f32, now: u64, counts: &Counts) -> Vec<String> {
        let mut out = Vec::new();
        if v == 0 {
            if self.v != 0 {
                *self = News::default();
            }
            return out;
        }
        if v != self.v {
            *self = News { v, since: now, ..News::default() };
            let _ = counts.take();
        }
        if !self.applied_told && applied == v {
            self.applied_told = true;
            out.push(format!(
                "wheel anim: the cabin wheel follows the wheel in vehicle {v:#x} (the game's own range: {:.0} deg at \
                 full steering)",
                scale.to_degrees()
            ));
        }
        if !self.counts_told && now.saturating_sub(self.since) >= COUNT_MS {
            self.counts_told = true;
            let c = counts.take();
            let secs = (now.saturating_sub(self.since) as f32 / 1000.0).max(0.001);
            out.push(format!(
                "wheel anim: over {secs:.1} s: {} angles set ({:.0}/s), {} left to the game",
                c.set,
                c.set as f32 / secs,
                c.kept
            ));
        }
        out
    }
}

/// The seat poller, every poll: PLAYER_V published, the news logged. `autodrive`: the game drives.
pub(crate) fn poll(news: &mut News, wheel_vehicle: u64, autodrive: bool, now: u64) -> Vec<String> {
    PROBE_V.store(wheel_vehicle, Relaxed);
    let want = ANGLE_AT.load(SeqCst) != 0;
    let v = player_v(want, wheel_vehicle, autodrive);
    PLAYER_V.store(v, SeqCst);
    let mut id = [0u8; 4];
    let id = if v != 0 && crate::image::read_into(v as usize + 0x9c, &mut id) {
        u64::from(u32::from_le_bytes(id)) | 1 << 32
    } else {
        0
    };
    PLAYER_ID.store(id, Relaxed);
    news.tick(v, APPLIED_V.load(Relaxed), f32::from_bits(LAST_SCALE.load(Relaxed)), now, &COUNTS)
}

/// Research probe (`research = 1` at start): the entry of `SetComponentRotation` by bone index (0x14528a840, every
/// bone rotation of every entity goes through it, 0x14528a820 jumps into it). For the vehicle the player sits in
/// ([`PROBE_V`]), each caller (return address) gets a slot: its bone index, axis, last angle and call count.
const PROBE_FN: usize = 0x0528_a840;
const PROBE_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
static PROBE_V: AtomicU64 = AtomicU64::new(0);
static PROBE_ALL: AtomicU32 = AtomicU32::new(0);
const SLOTS: usize = 12;
static SLOT_RET: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static SLOT_ARGS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static SLOT_ANGLE: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static SLOT_N: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];

/// The probe's routine: atomics only.
///
/// # Safety
/// Called by the entry thunk of 0x14528a840 with its saved registers.
#[cfg(windows)]
unsafe extern "C" fn bone_rotation_entered(regs: *mut crate::gearbox::hook::Regs) {
    PROBE_ALL.fetch_add(1, Relaxed);
    let v = PROBE_V.load(Relaxed);
    // SAFETY: the thunk's saved registers.
    let r = unsafe { *regs };
    if v == 0 || r.rcx != v {
        return;
    }
    // SAFETY: the thunk's save slot for xmm3.
    let angle = unsafe { crate::gearbox::hook::saved_xmm_f32(regs, 3) };
    let args = ((r.rdx as u32 & 0xffff) << 8) | (r.r8 as u32 & 0xff);
    for i in 0..SLOTS {
        let cur = SLOT_RET[i].load(Relaxed);
        let mine = cur == r.ret
            || (cur == 0 && SLOT_RET[i].compare_exchange(0, r.ret, Relaxed, Relaxed).map_or_else(|c| c == r.ret, |_| true));
        if mine {
            SLOT_ARGS[i].store(args, Relaxed);
            SLOT_ANGLE[i].store(angle.to_bits(), Relaxed);
            SLOT_N[i].fetch_add(1, Relaxed);
            return;
        }
    }
}

/// The probe's part of the research line: `bones: all=N [ret+rva idx/axis angle×n …]`.
fn probe_text() -> String {
    let base = BASE.load(Relaxed);
    let mut s = format!("bones: all={}", PROBE_ALL.swap(0, Relaxed));
    for i in 0..SLOTS {
        let ret = SLOT_RET[i].load(Relaxed);
        if ret == 0 {
            break;
        }
        let a = SLOT_ARGS[i].load(Relaxed);
        s.push_str(&format!(
            " [{:#x} b{}/x{} {:+.1}d x{}]",
            ret.wrapping_sub(base),
            a >> 8,
            a & 0xff,
            f32::from_bits(SLOT_ANGLE[i].load(Relaxed)).to_degrees(),
            SLOT_N[i].swap(0, Relaxed)
        ));
    }
    s
}

/// For the research line: `cabin: calls=12 v=0x… last=0x… site=driver game=+12.3 set=-145.0 scale=90 deg` (the
/// calls through the thunks since the last line, any vehicle; the player's vehicle and the last `rcx`).
pub(crate) fn research_text() -> String {
    let d = |a: &AtomicU32| f32::from_bits(a.load(Relaxed)).to_degrees();
    let site = match LAST_SITE.load(Relaxed) {
        0 => "-",
        n => SITES.get(n as usize - 1).map_or("?", |s| s.name),
    };
    format!(
        "cabin: calls={} v={:#x} last={:#x} site={site} game={:+.1} set={:+.1} scale={:.0} deg {}",
        CALLS.swap(0, Relaxed),
        PLAYER_V.load(Relaxed),
        LAST_RCX.load(Relaxed),
        d(&LAST_GAME),
        d(&LAST_SET),
        d(&LAST_SCALE),
        format!(
            "hands: steer={:+.3} given={:+.3} max={:.0}->{:.0}deg {}",
            f32::from_bits(HANDS_S0.load(Relaxed)),
            f32::from_bits(HANDS_S.load(Relaxed)),
            f32::from_bits(HANDS_MAX0.load(Relaxed)),
            d(&WHEEL_HALF),
            probe_text()
        )
    )
}

/// The hook's routine: see the module. Atomics only.
///
/// # Safety
/// Called by the call-site thunk with its saved registers, before `SetComponentRotation(V, id, axis, angle)`: `rcx`
/// is a vehicle whose model info the game has just read (`[[rcx+0x20]+0x218]`).
#[cfg(windows)]
unsafe extern "C" fn rotation_called(regs: *mut crate::gearbox::hook::Regs) {
    let v = PLAYER_V.load(Relaxed);
    // SAFETY: the thunk's saved registers.
    let (rcx, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    CALLS.fetch_add(1, Relaxed);
    LAST_RCX.store(rcx, Relaxed);
    if v == 0 || rcx != v {
        return;
    }
    let Some(site) = site_of(ret, BASE.load(Relaxed)) else { return };
    let scale = if SITES[site].scaled {
        // SAFETY: the game read the same two words just before the call (`mov rax,[rdi+0x20]; vmulss …,[rax+0x218]`).
        unsafe {
            let model = ((rcx + VEH_MODEL) as *const u64).read_unaligned();
            ((model + MODEL_WHEEL_SCALE) as *const f32).read_unaligned()
        }
    } else {
        1.0
    };
    let at = ANGLE_AT.load(Acquire);
    let angle = f32::from_bits(ANGLE.load(Relaxed));
    // SAFETY: the thunk's save slot for xmm3.
    let game = unsafe { crate::gearbox::hook::saved_xmm_f32(regs, 3) };
    LAST_GAME.store(game.to_bits(), Relaxed);
    LAST_SCALE.store(scale.to_bits(), Relaxed);
    match decide(rcx, v, crate::player::ms(), at, angle, scale, SITES[site].sign) {
        Some(a) => {
            // SAFETY: the thunk's save slot for xmm3, restored into the register after this returns.
            unsafe { crate::gearbox::hook::set_saved_xmm_f32(regs, 3, a) };
            LAST_SET.store(a.to_bits(), Relaxed);
            LAST_SITE.store(site as u32 + 1, Relaxed);
            COUNTS.set.fetch_add(1, Relaxed);
            if APPLIED_V.load(Relaxed) != v {
                APPLIED_V.store(v, Relaxed);
            }
        }
        None => {
            COUNTS.kept.fetch_add(1, Relaxed);
        }
    }
}

/// Redirects the cabin-wheel call in the image at `base` when `wheel_anim` (at start) asks for it, after checking
/// the code around it; logs the outcome.
///
/// # Safety
/// Patches the title's code: call once, from the install thread, as the other hooks are.
#[cfg(windows)]
pub(crate) unsafe fn install(base: usize, wheel_anim: bool) {
    use wheel_core::log;
    if !wheel_anim {
        log::line("wheel anim: not installed (wheel_anim = 0; set wheel_anim = 1 and restart the game to use it)");
        return;
    }
    BASE.store(base as u64, Relaxed);
    if crate::research::on() {
        let mut found = [0u8; 8];
        if crate::image::read_into(base + PROBE_FN, &mut found) && found == PROBE_PROLOGUE {
            // SAFETY: the image's code, its prologue just checked (as the steering hook's, same bytes).
            match unsafe { crate::gearbox::hook::hook_entry(base + PROBE_FN, &PROBE_PROLOGUE, bone_rotation_entered) } {
                Ok(()) => log::line(format!("wheel anim: research probe on bone rotations at base+{PROBE_FN:#x}")),
                Err(e) => log::line(format!("wheel anim: research probe not installed ({e})")),
            }
        }
    }
    for s in &SITES {
        let mut found = vec![0u8; s.context.len()];
        if !crate::image::read_into(base + s.context_at, &mut found) || found != s.context {
            log::line(format!(
                "wheel anim: {} call unavailable (the code at base+{:#x} is not the expected cabin-wheel update: \
                 another build?); the game's own animation stays there",
                s.name, s.context_at
            ));
            continue;
        }
        // SAFETY: the image's code, the call just checked (`redirect_call` checks it again).
        match unsafe { crate::gearbox::hook::redirect_call(base + s.call, base + s.target, rotation_called) } {
            Ok(()) => {
                INSTALLED.store(true, Relaxed);
                log::line(format!("wheel anim: cabin wheel ({} call) hooked at base+{:#x} (wheel_anim = 1)", s.name, s.call));
            }
            Err(e) => log::line(format!("wheel anim: {} call unavailable (not hooked: {e})", s.name)),
        }
    }
    let mut found = [0u8; HANDS_STEER_CONTEXT.len()];
    if !crate::image::read_into(base + HANDS_STEER_AT, &mut found) || found != HANDS_STEER_CONTEXT {
        log::line(format!(
            "wheel anim: hands (steering call) unavailable (the code at base+{HANDS_STEER_AT:#x} is not the expected \
             driver animation: another build?); the hands keep the game's animation"
        ));
        return;
    }
    let hands: [(&str, usize, usize, usize, &[u8], crate::gearbox::hook::Before); 2] = [
        ("vehicle id", HANDS_ID_CALL, HANDS_ID_TARGET, HANDS_ID_AT, &HANDS_ID_CONTEXT, hands_id_called),
        ("parameter", HANDS_PARAM_CALL, HANDS_PARAM_TARGET, HANDS_PARAM_AT, &HANDS_PARAM_CONTEXT, hands_param_called),
    ];
    for (name, call, target, at, context, before) in hands {
        let mut found = vec![0u8; context.len()];
        if !crate::image::read_into(base + at, &mut found) || found != context {
            log::line(format!(
                "wheel anim: hands ({name} call) unavailable (the code at base+{at:#x} is not the expected driver \
                 animation: another build?); the hands keep the game's animation"
            ));
            return;
        }
        // SAFETY: the image's code, the call just checked (`redirect_call` checks it again).
        match unsafe { crate::gearbox::hook::redirect_call(base + call, base + target, before) } {
            Ok(()) => log::line(format!("wheel anim: hands ({name} call) hooked at base+{call:#x}")),
            Err(e) => {
                log::line(format!("wheel anim: hands ({name} call) unavailable (not hooked: {e})"));
                return;
            }
        }
    }
    // Last, once the max angle is set: the Steering the hands are given (both, or the hands keep the game's own).
    // SAFETY: the image's code, checked with the others above (`filter_call_f32` checks the call again);
    // GetSteering takes rcx only.
    match unsafe {
        crate::gearbox::hook::filter_call_f32(base + HANDS_STEER_CALL, base + HANDS_STEER_TARGET, hands_steering)
    } {
        Ok(()) => log::line(format!("wheel anim: hands (steering call) hooked at base+{HANDS_STEER_CALL:#x}")),
        Err(e) => log::line(format!("wheel anim: hands (steering call) unavailable (not hooked: {e})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: u64 = 0x2_0000_4560;

    #[test]
    fn the_angle_is_set_for_the_players_vehicle_with_a_fresh_target() {
        let d = |rcx, now| decide(rcx, V, now, 1000, 1.5, 1.2, 1.0);
        assert_eq!(d(V, 1000), Some(-1.5), "right (+1.5 rad) is the game's negative with a positive scale");
        assert_eq!(d(V, 1099), Some(-1.5));
        assert_eq!(d(V, 1100), None, "100 ms old: the game's angle");
        assert_eq!(d(V + 0x10, 1000), None, "another vehicle");
        assert_eq!(decide(0, 0, 1000, 1000, 1.5, 1.2, 1.0), None, "no player vehicle");
        assert_eq!(decide(V, V, 1000, 0, 1.5, 1.2, 1.0), None, "no target written");
        assert_eq!(decide(V, V, 999, 1000, 1.5, 1.2, 1.0), Some(-1.5), "a clock read just before the write");
    }

    #[test]
    fn the_sign_follows_the_models_scale_and_odd_scales_are_left_to_the_game() {
        assert_eq!(decide(V, V, 1000, 1000, -0.5, 1.2, 1.0), Some(0.5), "left: positive, as the game's steering");
        assert_eq!(decide(V, V, 1000, 1000, -0.5, -1.2, 1.0), Some(-0.5), "a negative scale turns the other way");
        for scale in [0.0, f32::NAN, f32::INFINITY, 25.0, -25.0] {
            assert_eq!(decide(V, V, 1000, 1000, 1.0, scale, 1.0), None, "scale {scale}");
        }
        assert_eq!(decide(V, V, 1000, 1000, f32::NAN, 1.2, 1.0), None);
    }

    #[test]
    fn a_900_degree_wheel_turns_the_cabin_wheel_450_degrees_and_huge_angles_are_capped() {
        let a = decide(V, V, 1000, 1000, 450f32.to_radians(), 1.0, 1.0).unwrap();
        assert!((a.to_degrees() + 450.0).abs() < 1e-3, "{}", a.to_degrees());
        assert_eq!(decide(V, V, 1000, 1000, 100.0, 1.0, 1.0), Some(-ANGLE_MAX));
    }

    #[test]
    fn player_v_is_the_drivers_vehicle_only_while_wanted_and_no_auto_drive() {
        assert_eq!(player_v(true, V, false), V);
        assert_eq!(player_v(false, V, false), 0, "wheel_anim = 0, no input, the test pilot");
        assert_eq!(player_v(true, 0, false), 0, "on foot or a passenger");
        assert_eq!(player_v(true, V, true), 0, "auto-drive: the game's animation");
    }

    #[test]
    fn the_news_tells_the_first_angle_and_the_counters_once() {
        let c = Counts::new();
        let mut n = News::default();
        assert!(n.tick(0, 0, 0.0, 0, &c).is_empty());
        assert!(n.tick(V, 0, 1.0, 1000, &c).is_empty(), "not applied yet");
        let lines = n.tick(V, V, 90f32.to_radians(), 1100, &c);
        assert_eq!(
            lines,
            vec![format!(
                "wheel anim: the cabin wheel follows the wheel in vehicle {V:#x} (the game's own range: 90 deg at full \
                 steering)"
            )]
        );
        for _ in 0..300 {
            c.set.fetch_add(1, Relaxed);
        }
        c.kept.fetch_add(2, Relaxed);
        assert!(n.tick(V, V, 1.0, 5999, &c).is_empty());
        assert_eq!(n.tick(V, V, 1.0, 6000, &c), vec!["wheel anim: over 5.0 s: 300 angles set (60/s), 2 left to the game".to_owned()]);
        assert!(n.tick(V, V, 1.0, 9000, &c).is_empty(), "once");
        assert!(n.tick(0, V, 1.0, 9050, &c).is_empty());
        assert_eq!(n.tick(V + 0x10, V + 0x10, 1.0, 9100, &c).len(), 1, "another vehicle: told again");
    }

    #[test]
    fn the_hands_are_asked_for_the_rim_over_the_wheels_whole_range() {
        let half = 450f32.to_radians(); // a 900-degree wheel
        let s = |deg: f32| hands_steering_for(deg.to_radians(), half).unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(near(s(-180.0), 0.4), "180 left (the mailbox's sign: negative): Steering 0.4, left positive");
        assert!(near(s(450.0), -1.0), "full right");
        assert!(near(s(0.0), 0.0));
        assert_eq!(s(-500.0), 1.0, "past the range: its end");
        assert_eq!(hands_steering_for(1.0, 0.0), None, "no range known");
        assert_eq!(hands_steering_for(f32::NAN, half), None);
        set_wheel_range(900.0);
        assert!(near(f32::from_bits(WHEEL_HALF.load(Relaxed)), half));
        set_wheel_range(f32::NAN);
        assert_eq!(f32::from_bits(WHEEL_HALF.load(Relaxed)), 0.0);
    }

    #[test]
    fn the_hands_calls_are_the_ones_checked() {
        use crate::gearbox::hook::is_call_to;
        let c = &HANDS_ID_CONTEXT;
        assert!(is_call_to(&c[c.len() - 5..], HANDS_ID_CALL, HANDS_ID_TARGET));
        assert_eq!(HANDS_ID_AT + c.len(), HANDS_ID_CALL + 5);
        let c = &HANDS_PARAM_CONTEXT;
        assert!(is_call_to(&c[c.len() - 5..], HANDS_PARAM_CALL, HANDS_PARAM_TARGET));
        assert_eq!(HANDS_PARAM_AT + c.len(), HANDS_PARAM_CALL + 5);
        assert_eq!(u32::from_le_bytes(c[6..10].try_into().unwrap()), HANDS_PARAM, "mov edx, the parameter's name");
        let c = &HANDS_STEER_CONTEXT;
        assert!(is_call_to(&c[c.len() - 5..], HANDS_STEER_CALL, HANDS_STEER_TARGET), "the call to GetSteering");
        assert_eq!(HANDS_STEER_AT + c.len(), HANDS_STEER_CALL + 5);
        assert_eq!(&c[..6], &[0x8b, 0xaa, 0x9c, 0, 0, 0], "ebp = the vehicle's [V+0x9c], what the filter is given");
    }

    #[test]
    fn the_driver_site_negates_the_angle() {
        assert_eq!(decide(V, V, 1000, 1000, 1.5, 1.2, -1.0), Some(1.5), "right: positive where the game negates");
        assert_eq!(decide(V, V, 1000, 1000, -0.5, -1.2, -1.0), Some(0.5));
    }

    #[test]
    fn each_checked_code_ends_with_the_call_to_the_rotation() {
        for s in &SITES {
            let call = &s.context[s.context.len() - 5..];
            assert!(crate::gearbox::hook::is_call_to(call, s.call, s.target), "{}: the rel32 reaches the target", s.name);
            assert_eq!(s.context_at + s.context.len(), s.call + 5, "{}: the context ends right after the call", s.name);
        }
        assert_eq!(site_of(0x1_4000_0000 + 0x03d6_cad8, 0x1_4000_0000), Some(0));
        assert_eq!(site_of(0x1_4000_0000 + 0x03d0_0c53, 0x1_4000_0000), Some(1));
        assert_eq!(site_of(0x1_4000_0000 + 0x03d0_0ca5, 0x1_4000_0000), Some(2));
        assert_eq!(site_of(0x1_4000_0000 + 0x03d0_0c4e, 0x1_4000_0000), None);
        assert_eq!(site_of(5, 0x1_4000_0000), None);
    }

    /// The real routine through the real call-site thunk: our code calls a function with the game's arguments
    /// (`V`, id, axis, angle) that returns the angle it got; a fake vehicle has its model's scale at +0x218.
    #[cfg(windows)]
    #[test]
    fn the_thunk_replaces_the_angle_for_the_player_vehicle_only() {
        extern "C" fn rotate(_v: u64, _id: u32, _axis: u32, angle: f32) -> f32 {
            angle
        }
        let model = vec![0u8; 0x300].into_boxed_slice();
        let model_at = model.as_ptr() as u64;
        // SAFETY: our buffer.
        unsafe { ((model_at + MODEL_WHEEL_SCALE) as *mut f32).write_unaligned(1.5) };
        let mut veh = vec![0u8; 0x100].into_boxed_slice();
        veh[VEH_MODEL as usize..VEH_MODEL as usize + 8].copy_from_slice(&model_at.to_le_bytes());
        let veh_at = veh.as_ptr() as u64;
        let other = vec![0u8; 0x100].into_boxed_slice();
        let target = rotate as *const () as usize;
        // sub rsp,0x28; call rotate; add rsp,0x28; ret
        let page = crate::gearbox::hook::test_code_page_at(target, |page| {
            let mut code = vec![0x48, 0x83, 0xEC, 0x28, 0xE8, 0, 0, 0, 0, 0x48, 0x83, 0xC4, 0x28, 0xC3];
            let rel = (target as i64 - (page as i64 + 9)) as i32;
            code[5..9].copy_from_slice(&rel.to_le_bytes());
            code
        });
        // SAFETY: our page, not running.
        unsafe { crate::gearbox::hook::redirect_call(page + 4, target, rotation_called) }.unwrap();
        // The call returns to page + 9: as if it were the vehicle site (sign +1).
        BASE.store((page + 9 - (SITES[1].call + 5)) as u64, Relaxed);
        type Rot = extern "C" fn(u64, u32, u32, f32) -> f32;
        // SAFETY: the code above, Windows x64 convention.
        let f: Rot = unsafe { std::mem::transmute(page) };
        set_wheel_angle(Some(90.0));
        PLAYER_V.store(veh_at, SeqCst);
        let _ = COUNTS.take();
        let got = f(veh_at, 0x7f, 5, 0.25);
        assert!((got + 90f32.to_radians()).abs() < 1e-5, "90 deg right: the game's -pi/2 ({got})");
        assert_eq!(f(other.as_ptr() as u64, 0x7f, 5, 0.25), 0.25, "another vehicle: untouched");
        assert_eq!(f32::from_bits(LAST_GAME.load(Relaxed)), 0.25, "the game's own angle is kept for the log");
        assert_eq!(COUNTS.take(), CountSnap { set: 1, kept: 0 });
        set_wheel_angle(None);
        assert_eq!(f(veh_at, 0x7f, 5, 0.25), 0.25, "not wanted any more: untouched");
        APPLIED_V.store(0, Relaxed);
        drop((model, veh, other));
    }
}
