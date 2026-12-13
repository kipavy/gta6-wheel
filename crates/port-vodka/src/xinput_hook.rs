//! XInput import hooks on `vodka.exe`: a virtual pad slot, a hidden slot, rumble capture.
//!
//! The hooks chain to whatever the import slots held when patched (the system DLL, or Kerosene's
//! `xinput1_4.dll` proxy). Someone patching the slots after us (ViceHook) is detected and logged, not fought:
//! it saved our pointer as its original, so calls still go through us.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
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

/// What the import slots held when patched (0 until then).
static ORIG_GET: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET: AtomicUsize = AtomicUsize::new(0);
/// Addresses of the patched import slots (0 if not patched).
static GET_SLOT: AtomicUsize = AtomicUsize::new(0);
static SET_SLOT: AtomicUsize = AtomicUsize::new(0);
static GET_REPATCH_LOGGED: AtomicBool = AtomicBool::new(false);
static SET_REPATCH_LOGGED: AtomicBool = AtomicBool::new(false);
static VIRTUAL: AtomicU32 = AtomicU32::new(NONE);
static HIDDEN: AtomicU32 = AtomicU32::new(NONE);
/// The virtual pad, packed by [`pack`] (bit 63 clear: not connected).
static PAD: AtomicU64 = AtomicU64::new(0);
/// Motor speeds the game last sent to the virtual slot: left << 16 | right.
static RUMBLE: AtomicU32 = AtomicU32::new(0);
/// Packet counter for [`set_virtual`] (runtime thread only).
static PACKET: Mutex<Packet> = Mutex::new(Packet { last: None, n: 0 });

const PRESENT: u64 = 1 << 63;

/// First slot the original reports empty.
pub(crate) fn pick_virtual(connected: [bool; 4]) -> Option<u32> {
    (0..SLOTS).find(|&i| !connected[i as usize])
}

/// The virtual slot after a re-check: kept while still empty, else the first empty one.
pub(crate) fn next_virtual(current: Option<u32>, connected: [bool; 4]) -> Option<u32> {
    match current {
        Some(c) if c < SLOTS && !connected[c as usize] => Some(c),
        _ => pick_virtual(connected),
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
        None => log::line("virtual pad: no free XInput slot (4 pads connected), wheel not presented to the game"),
    }
}

/// Patches `vodka.exe`'s `XInputGetState` / `XInputSetState` imports and picks the virtual slot.
pub fn install() -> Result<(), String> {
    // SAFETY: a null name gives the process's exe module, always loaded.
    let exe = unsafe { GetModuleHandleW(core::ptr::null()) };
    let get_slot = iat::find(exe, "xinput", "XInputGetState")?;
    let prev = iat::patch(exe, "xinput", "XInputGetState", get_state as GetFn as usize)?;
    ORIG_GET.store(prev, Relaxed);
    GET_SLOT.store(get_slot, Relaxed);
    log::line(format!("xinput hooked: XInputGetState import at {get_slot:#x}, chaining to {prev:#x}"));
    match iat::find(exe, "xinput", "XInputSetState") {
        Ok(set_slot) => match iat::patch(exe, "xinput", "XInputSetState", set_state as SetFn as usize) {
            Ok(prev) => {
                ORIG_SET.store(prev, Relaxed);
                SET_SLOT.store(set_slot, Relaxed);
                log::line(format!("xinput hooked: XInputSetState import at {set_slot:#x}, chaining to {prev:#x}"));
            }
            Err(e) => log::line(format!("xinput: XInputSetState not hooked ({e}), no game rumble on the wheel")),
        },
        Err(e) => log::line(format!("xinput: XInputSetState not hooked ({e}), no game rumble on the wheel")),
    }
    let c = connected();
    log::line(format!("xinput: pads connected at install: {c:?}"));
    set_virtual_slot(pick_virtual(c));
    Ok(())
}

fn check_slot(slot: &AtomicUsize, ours: usize, name: &str, logged: &AtomicBool) {
    let addr = slot.load(Relaxed);
    if addr == 0 {
        return;
    }
    let now = iat::read(addr);
    if now != ours && !logged.swap(true, Relaxed) {
        log::line(format!(
            "xinput: {name} import re-patched by another module (now {now:#x}); not re-patching, its hook should chain through ours"
        ));
    }
}

/// Every 2 s from the runtime: re-patch detection and the virtual slot re-check (a real pad that appeared in
/// it moves the virtual pad to the next empty slot).
pub fn check() {
    check_slot(&GET_SLOT, get_state as GetFn as usize, "XInputGetState", &GET_REPATCH_LOGGED);
    check_slot(&SET_SLOT, set_state as SetFn as usize, "XInputSetState", &SET_REPATCH_LOGGED);
    if ORIG_GET.load(Relaxed) != 0 {
        set_virtual_slot(next_virtual(slot_atomic(&VIRTUAL), connected()));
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

/// A slot reported as not connected to the game (the pad the fake wheel reads), or none.
pub fn hide_slot(slot: Option<u32>) {
    HIDDEN.store(slot.filter(|&s| s < SLOTS).unwrap_or(NONE), Relaxed);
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
        assert_eq!(pick_virtual([true, false, false, false]), Some(1));
        assert_eq!(pick_virtual([false, false, false, false]), Some(0));
        assert_eq!(pick_virtual([true, true, false, true]), Some(2));
        assert_eq!(pick_virtual([true, true, true, true]), None);
    }

    #[test]
    fn virtual_slot_moves_only_when_taken() {
        assert_eq!(next_virtual(Some(2), [true, false, false, false]), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, false, false]), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, true, true]), None);
        assert_eq!(next_virtual(None, [true, true, false, true]), Some(2));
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
}
