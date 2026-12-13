//! XInput import hooks on `vodka.exe`: a virtual pad slot, a hidden slot, rumble capture.
//!
//! The hooks chain to whatever the import slots held when patched (the system DLL, or Kerosene's
//! `xinput1_4.dll` proxy). Someone patching the slots after us (ViceHook) is detected and logged, not fought.
//! Whether that hook still chains through ours is then checked with a call counter on `XInputGetState` and
//! logged once either way (still chained, or no longer called).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use wheel_core::log;
use wheel_core::types::PadOut;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

use crate::iat;

const ERROR_SUCCESS: u32 = 0;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
const SLOTS: u32 = 4;
/// "No slot" in the slot atomics.
const NONE: u32 = u32::MAX;
/// No `XInputGetState` call through our hook for this long (game window focused) after a re-patch = the other
/// hook does not chain through ours.
const STALL: Duration = Duration::from_secs(4);

/// `XINPUT_STATE` (C layout: every field is part of it, read or not).
#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, Default)]
pub struct XInputState {
    pub packet: u32,
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// `XINPUT_VIBRATION`.
#[repr(C)]
struct Vibration {
    left: u16,
    right: u16,
}

type GetFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type SetFn = unsafe extern "system" fn(u32, *mut Vibration) -> u32;

/// What the import slots held when patched (0 until then; set before the slot is swapped).
static ORIG_GET: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET: AtomicUsize = AtomicUsize::new(0);
/// Addresses of the patched import slots (0 if not patched).
static GET_SLOT: AtomicUsize = AtomicUsize::new(0);
static SET_SLOT: AtomicUsize = AtomicUsize::new(0);
static GET_REPATCH_LOGGED: AtomicBool = AtomicBool::new(false);
static SET_REPATCH_LOGGED: AtomicBool = AtomicBool::new(false);
/// Calls into our `XInputGetState` hook.
static GET_CALLS: AtomicU64 = AtomicU64::new(0);
/// Whether the hook still chains after a re-patch (runtime thread only).
static CHAIN: Mutex<ChainWatch> = Mutex::new(ChainWatch::new());
static VIRTUAL: AtomicU32 = AtomicU32::new(NONE);
static HIDDEN: AtomicU32 = AtomicU32::new(NONE);
/// The slot the fake wheel reads: never used for the virtual pad.
static RESERVED: AtomicU32 = AtomicU32::new(NONE);
static HIDE_REFUSED_LOGGED: AtomicBool = AtomicBool::new(false);
/// The virtual pad, packed by [`pack`] (bit 63 clear: not connected).
static PAD: AtomicU64 = AtomicU64::new(0);
/// Motor speeds the game last sent to the virtual slot: left << 16 | right.
static RUMBLE: AtomicU32 = AtomicU32::new(0);
/// Packet counter for [`set_virtual`] (runtime thread only).
static PACKET: Mutex<Packet> = Mutex::new(Packet { last: None, n: 0 });

const PRESENT: u64 = 1 << 63;

/// First slot the original reports empty, never `reserved` (the fake wheel's pad slot, counted as occupied).
pub(crate) fn pick_virtual(connected: [bool; 4], reserved: Option<u32>) -> Option<u32> {
    (0..SLOTS).find(|&i| !connected[i as usize] && Some(i) != reserved)
}

/// The virtual slot after a re-check: kept while still empty and not reserved, else the first free one.
pub(crate) fn next_virtual(current: Option<u32>, connected: [bool; 4], reserved: Option<u32>) -> Option<u32> {
    match current {
        Some(c) if c < SLOTS && !connected[c as usize] && Some(c) != reserved => Some(c),
        _ => pick_virtual(connected, reserved),
    }
}

/// `dwPacketNumber` for the virtual pad: changes only when the reported state changes.
#[derive(Default)]
pub(crate) struct Packet {
    last: Option<PadOut>,
    n: u32,
}

impl Packet {
    pub(crate) fn next(&mut self, pad: PadOut) -> u32 {
        if self.last != Some(pad) {
            self.last = Some(pad);
            self.n = self.n.wrapping_add(1);
        }
        self.n
    }
}

/// What the call counter says about a hook that re-patched our import slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chain {
    /// Calls kept reaching our hook for `STALL` after the re-patch.
    StillChained,
    /// No call reached our hook for `STALL` while the game window was focused.
    NotCalled,
}

/// Watches the `XInputGetState` call counter after a re-patch. Each verdict is given at most once.
pub(crate) struct ChainWatch {
    /// When the re-patch was seen, the counter then, when it last advanced.
    start: Option<Instant>,
    last: u64,
    quiet_since: Option<Instant>,
    chained_told: bool,
    stalled_told: bool,
}

impl ChainWatch {
    pub(crate) const fn new() -> Self {
        ChainWatch { start: None, last: 0, quiet_since: None, chained_told: false, stalled_told: false }
    }

    /// One check: `calls` = counter now, `focused` = the game window exists and is focused (an unfocused game
    /// may stop polling, which says nothing about the chain).
    pub(crate) fn update(&mut self, calls: u64, now: Instant, focused: bool) -> Option<Chain> {
        let Some(start) = self.start else {
            self.start = Some(now);
            self.last = calls;
            self.quiet_since = Some(now);
            return None;
        };
        if calls != self.last {
            self.last = calls;
            self.quiet_since = Some(now);
            if !self.chained_told && now.saturating_duration_since(start) >= STALL {
                self.chained_told = true;
                return Some(Chain::StillChained);
            }
            return None;
        }
        if !focused {
            self.quiet_since = Some(now);
            return None;
        }
        let quiet = self.quiet_since.map_or(Duration::ZERO, |q| now.saturating_duration_since(q));
        if !self.stalled_told && quiet >= STALL {
            self.stalled_told = true;
            return Some(Chain::NotCalled);
        }
        None
    }
}

/// Packs a connected pad and a 15-bit packet number into one atomic word.
fn pack(pad: PadOut, packet: u32) -> u64 {
    PRESENT
        | (u64::from(packet & 0x7fff) << 48)
        | (u64::from(pad.lx as u16) << 32)
        | (u64::from(pad.rt) << 24)
        | (u64::from(pad.lt) << 16)
        | u64::from(pad.buttons)
}

fn unpack(v: u64) -> XInputState {
    XInputState {
        packet: ((v >> 48) & 0x7fff) as u32,
        buttons: v as u16,
        lt: (v >> 16) as u8,
        rt: (v >> 24) as u8,
        lx: (v >> 32) as u16 as i16,
        ..XInputState::default()
    }
}

fn slot_atomic(a: &AtomicU32) -> Option<u32> {
    let v = a.load(Relaxed);
    (v < SLOTS).then_some(v)
}

/// The original `XInputGetState` for `slot` (bypassing our hook): `None` when not connected or not hooked.
pub fn real_state(slot: u32) -> Option<XInputState> {
    let f = ORIG_GET.load(Relaxed);
    if f == 0 {
        return None;
    }
    let mut st = XInputState::default();
    // SAFETY: `f` is the pointer the import slot held before our patch: an `XInputGetState` with this ABI;
    // `st` is a valid XINPUT_STATE.
    let r = unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, &mut st) };
    (r == ERROR_SUCCESS).then_some(st)
}

unsafe extern "system" fn get_state(slot: u32, out: *mut XInputState) -> u32 {
    GET_CALLS.fetch_add(1, Relaxed);
    if slot_atomic(&HIDDEN) == Some(slot) {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    if slot_atomic(&VIRTUAL) == Some(slot) {
        let v = PAD.load(Relaxed);
        if v & PRESENT == 0 {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        if out.is_null() {
            return ERROR_BAD_ARGUMENTS;
        }
        // SAFETY: the caller passes a writable XINPUT_STATE (checked non-null), as XInputGetState requires.
        unsafe { out.write_unaligned(unpack(v)) };
        return ERROR_SUCCESS;
    }
    match ORIG_GET.load(Relaxed) {
        0 => ERROR_DEVICE_NOT_CONNECTED,
        // SAFETY: the saved original `XInputGetState`; arguments passed through unchanged.
        f => unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, out) },
    }
}

unsafe extern "system" fn set_state(slot: u32, vib: *mut Vibration) -> u32 {
    if slot_atomic(&VIRTUAL) == Some(slot) {
        if PAD.load(Relaxed) & PRESENT == 0 {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        if vib.is_null() {
            return ERROR_BAD_ARGUMENTS;
        }
        // SAFETY: the caller passes a readable XINPUT_VIBRATION (checked non-null).
        let v = unsafe { vib.read_unaligned() };
        RUMBLE.store((u32::from(v.left) << 16) | u32::from(v.right), Relaxed);
        return ERROR_SUCCESS;
    }
    match ORIG_SET.load(Relaxed) {
        0 => ERROR_DEVICE_NOT_CONNECTED,
        // SAFETY: the saved original `XInputSetState`; arguments passed through unchanged.
        f => unsafe { core::mem::transmute::<usize, SetFn>(f)(slot, vib) },
    }
}

fn connected() -> [bool; 4] {
    let mut c = [false; 4];
    for (i, slot) in c.iter_mut().enumerate() {
        *slot = real_state(i as u32).is_some();
    }
    c
}

fn set_virtual_slot(slot: Option<u32>) {
    let prev = slot_atomic(&VIRTUAL);
    if prev == slot {
        return;
    }
    VIRTUAL.store(slot.unwrap_or(NONE), Relaxed);
    RUMBLE.store(0, Relaxed);
    match slot {
        Some(n) => log::line(format!("virtual pad in slot {n}")),
        None => log::line("virtual pad: no free XInput slot, wheel not presented to the game"),
    }
}

/// The slot the fake wheel reads (`None` outside fake-wheel mode): never picked for the virtual pad. Call
/// before [`install`]; a change takes effect at the next [`check`].
pub fn reserve_slot(slot: Option<u32>) {
    RESERVED.store(slot.filter(|&s| s < SLOTS).unwrap_or(NONE), Relaxed);
}

/// Patches `vodka.exe`'s `XInputGetState` / `XInputSetState` imports and picks the virtual slot.
pub fn install() -> Result<(), String> {
    // SAFETY: a null name gives the process's exe module, always loaded.
    let exe = unsafe { GetModuleHandleW(core::ptr::null()) };
    let get_slot = iat::find(exe, "xinput", "XInputGetState")?;
    // The original first, then the virtual slot, then the swap: no call reaches our hook before both are set.
    ORIG_GET.store(iat::read(get_slot), Relaxed);
    let c = connected();
    log::line(format!("xinput: pads connected at install: {c:?}"));
    set_virtual_slot(pick_virtual(c, slot_atomic(&RESERVED)));
    let prev = iat::patch_slot(get_slot, get_state as GetFn as usize, &|p| ORIG_GET.store(p, Relaxed))?;
    GET_SLOT.store(get_slot, Relaxed);
    log::line(format!("xinput hooked: XInputGetState import at {get_slot:#x}, chaining to {prev:#x}"));
    match iat::patch(exe, "xinput", "XInputSetState", set_state as SetFn as usize, &|p| ORIG_SET.store(p, Relaxed)) {
        Ok(p) => {
            SET_SLOT.store(p.slot, Relaxed);
            log::line(format!("xinput hooked: XInputSetState import at {:#x}, chaining to {:#x}", p.slot, p.prev));
        }
        Err(e) => log::line(format!("xinput: XInputSetState not hooked ({e}), no game rumble on the wheel")),
    }
    Ok(())
}

/// Logs once if the slot no longer holds our hook; returns whether it was re-patched.
fn check_slot(slot: &AtomicUsize, ours: usize, name: &str, logged: &AtomicBool) -> bool {
    let addr = slot.load(Relaxed);
    if addr == 0 {
        return false;
    }
    let now = iat::read(addr);
    if now != ours && !logged.swap(true, Relaxed) {
        log::line(format!(
            "xinput: {name} import re-patched by another module (now {now:#x}); not re-patching, checking it chains through ours"
        ));
    }
    logged.load(Relaxed)
}

/// Every 2 s from the runtime: re-patch detection, the chain check (`focused` = the game window exists and is
/// focused) and the virtual slot re-check (a real pad that appeared in it, or fake-wheel mode reserving it,
/// moves the virtual pad to the next free slot).
pub fn check(focused: bool) {
    if check_slot(&GET_SLOT, get_state as GetFn as usize, "XInputGetState", &GET_REPATCH_LOGGED) {
        let verdict =
            CHAIN.lock().unwrap_or_else(PoisonError::into_inner).update(GET_CALLS.load(Relaxed), Instant::now(), focused);
        match verdict {
            Some(Chain::StillChained) => log::line("xinput: XInputGetState re-patched by another module, still chained through ours"),
            Some(Chain::NotCalled) => {
                log::line("xinput: XInputGetState hook no longer called (the other hook does not chain through ours)")
            }
            None => {}
        }
    }
    check_slot(&SET_SLOT, set_state as SetFn as usize, "XInputSetState", &SET_REPATCH_LOGGED);
    if ORIG_GET.load(Relaxed) != 0 {
        set_virtual_slot(next_virtual(slot_atomic(&VIRTUAL), connected(), slot_atomic(&RESERVED)));
    }
}

/// The virtual pad's state (`None`: reported as not connected).
pub fn set_virtual(pad: Option<PadOut>) {
    let v = match pad {
        Some(p) => pack(p, PACKET.lock().unwrap_or_else(PoisonError::into_inner).next(p)),
        None => 0,
    };
    PAD.store(v, Relaxed);
}

/// A slot reported as not connected to the game (the pad the fake wheel reads), or none. The virtual pad's
/// slot is never hidden (refused, logged once).
pub fn hide_slot(slot: Option<u32>) {
    let slot = slot.filter(|&s| s < SLOTS);
    let slot = match slot {
        Some(s) if slot_atomic(&VIRTUAL) == Some(s) => {
            if !HIDE_REFUSED_LOGGED.swap(true, Relaxed) {
                log::line(format!("xinput: not hiding slot {s}: it is the virtual pad's"));
            }
            None
        }
        other => other,
    };
    HIDDEN.store(slot.unwrap_or(NONE), Relaxed);
}

/// Motor speeds (left, right) the game last sent to the virtual pad.
pub fn take_rumble() -> (u16, u16) {
    let v = RUMBLE.load(Relaxed);
    ((v >> 16) as u16, v as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_slot_picks_first_empty() {
        assert_eq!(pick_virtual([true, false, false, false], None), Some(1));
        assert_eq!(pick_virtual([false, false, false, false], None), Some(0));
        assert_eq!(pick_virtual([true, true, false, true], None), Some(2));
        assert_eq!(pick_virtual([true, true, true, true], None), None);
    }

    #[test]
    fn fake_mode_never_takes_the_fake_slot() {
        assert_eq!(pick_virtual([false, false, false, false], Some(0)), Some(1));
        assert_eq!(pick_virtual([true, false, false, false], Some(0)), Some(1));
        assert_eq!(pick_virtual([false, true, true, true], Some(0)), None);
        assert_eq!(next_virtual(Some(0), [false, false, false, false], Some(0)), Some(1));
    }

    #[test]
    fn virtual_slot_moves_only_when_taken() {
        assert_eq!(next_virtual(Some(2), [true, false, false, false], None), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, false, false], None), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, true, true], None), None);
        assert_eq!(next_virtual(None, [true, true, false, true], None), Some(2));
    }

    #[test]
    fn packet_number_increments_only_on_change() {
        let mut p = Packet::default();
        let a = PadOut { buttons: 0, lt: 0, rt: 10, lx: 0 };
        let first = p.next(a);
        assert_eq!(p.next(a), first);
        let b = PadOut { rt: 11, ..a };
        assert_eq!(p.next(b), first.wrapping_add(1));
        assert_eq!(p.next(b), first.wrapping_add(1));
    }

    #[test]
    fn pad_round_trips_through_the_atomic_word() {
        let pad = PadOut { buttons: 0xF00F, lt: 7, rt: 250, lx: -32767 };
        let st = unpack(pack(pad, 0x1_2345));
        assert_eq!((st.buttons, st.lt, st.rt, st.lx, st.packet), (0xF00F, 7, 250, -32767, 0x2345));
        assert_eq!((st.ly, st.rx, st.ry), (0, 0, 0));
    }

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn chain_watch_reports_still_chained_once() {
        let t0 = Instant::now();
        let mut w = ChainWatch::new();
        assert_eq!(w.update(100, at(t0, 0), true), None);
        assert_eq!(w.update(600, at(t0, 2), true), None);
        assert_eq!(w.update(1100, at(t0, 4), true), Some(Chain::StillChained));
        assert_eq!(w.update(1600, at(t0, 6), true), None);
    }

    #[test]
    fn chain_watch_reports_a_stall_only_while_focused() {
        let t0 = Instant::now();
        let mut w = ChainWatch::new();
        assert_eq!(w.update(100, at(t0, 0), true), None);
        // unfocused: no calls is expected, the stall timer restarts
        assert_eq!(w.update(100, at(t0, 6), false), None);
        assert_eq!(w.update(100, at(t0, 8), true), None);
        assert_eq!(w.update(100, at(t0, 10), true), Some(Chain::NotCalled));
        assert_eq!(w.update(100, at(t0, 12), true), None);
    }
}
