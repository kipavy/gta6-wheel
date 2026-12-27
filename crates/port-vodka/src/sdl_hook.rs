//! SDL3 gamepad wrappers on VODKA's own SDL binding (`input_path = auto | sdl`).
//!
//! VODKA 0.7.0 loads `SDL3.dll` itself and resolves each SDL function it uses by name with `GetProcAddress`, an
//! import of `vodka.exe` (`gameinput/sdl.rs`, `Api::load`; research-vodka-sdl.md §1). Every `GetProcAddress` import
//! slot of `vodka.exe` is hooked; when the module asked is `SDL3.dll` and the name is one of [`WRAPPED`], the real
//! export is kept and our wrapper returned in its place. Everything else passes through untouched.
//!
//! The wrappers run on VODKA's "gameinput: sdl" thread every 1 ms: atomics only, no lock, nothing allocated by us
//! (the one array `SDL_GetGamepads` hands out comes from SDL's own `SDL_malloc`, as SDL's does), no logging. They:
//! - list the virtual gamepad ([`VIRTUAL_ID`], named [`VIRTUAL_NAME`]) after SDL's pads only while the runtime
//!   presents it (the wheel or the fake wheel driving a car), and only when every wrapper is bound (the sentinel
//!   handle must never reach a real SDL function); `SDL_OpenGamepad` of it gives a sentinel handle (an address of
//!   ours) and its axes and buttons are the runtime's pad in SDL units;
//! - pass real pads through, keep their raw values (the fake wheel reads them) and, while masking is on, read their
//!   left stick X and triggers (and LB) as 0;
//! - keep the `SDL_RumbleGamepad` speeds of every pad, whichever pad VODKA sends them to (it routes rumble to the
//!   last pad used): the force feedback's rumble input is the strongest request still running.
//!
//! VODKA merges its pads into one for the title. A build that gives the title each pad on its own (LarpMoreBetter; any
//! exe but `vodka.exe`) may have it follow another pad than ours: there the real pads also read as the wheel's pad
//! ([`Wrap::over`]), which on a merging build would change nothing.
//!
//! Real pads are never hidden. A PlayStation pad read by VODKA's own HID reader never goes through SDL: it cannot be
//! masked (the runtime says so once).

use core::ffi::{c_char, c_int, c_void, CStr};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use wheel_core::takeover::PadDrive;
use wheel_core::types::PadOut;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};

use crate::iat;
use crate::xinput_hook::{Hook, PadCell, XInputState, MAX_DEPTH};

/// Our gamepad's `SDL_JoystickID`. SDL numbers its devices from 1 up, one per connection: never this high.
pub(crate) const VIRTUAL_ID: u32 = 0x7fff_0001;
/// Our gamepad's name: nothing PlayStation-like (VODKA would turn its HID reader off for a PlayStation pad).
pub(crate) const VIRTUAL_NAME: &CStr = c"gta6_wheel virtual wheel";

/// The SDL functions wrapped, by index in [`Wrap`]'s table.
pub(crate) const WRAPPED: [&str; 8] = [
    "SDL_GetGamepads",
    "SDL_OpenGamepad",
    "SDL_CloseGamepad",
    "SDL_GamepadConnected",
    "SDL_GetGamepadName",
    "SDL_GetGamepadButton",
    "SDL_GetGamepadAxis",
    "SDL_RumbleGamepad",
];
pub(crate) const LIST: usize = 0;
pub(crate) const OPEN: usize = 1;
pub(crate) const CLOSE: usize = 2;
pub(crate) const CONNECTED: usize = 3;
pub(crate) const NAME: usize = 4;
pub(crate) const BUTTON: usize = 5;
pub(crate) const AXIS: usize = 6;
pub(crate) const RUMBLE: usize = 7;
/// Resolved by us (never wrapped): the array `SDL_GetGamepads` returns is SDL's to allocate and free.
pub(crate) const MALLOC: usize = 8;
pub(crate) const FREE: usize = 9;
pub(crate) const FNS: usize = 10;

pub(crate) type ListFn = unsafe extern "C" fn(*mut c_int) -> *mut u32;
pub(crate) type OpenFn = unsafe extern "C" fn(u32) -> *mut c_void;
pub(crate) type CloseFn = unsafe extern "C" fn(*mut c_void);
pub(crate) type ConnectedFn = unsafe extern "C" fn(*mut c_void) -> bool;
pub(crate) type NameFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;
pub(crate) type ButtonFn = unsafe extern "C" fn(*mut c_void, c_int) -> bool;
pub(crate) type AxisFn = unsafe extern "C" fn(*mut c_void, c_int) -> i16;
pub(crate) type RumbleFn = unsafe extern "C" fn(*mut c_void, u16, u16, u32) -> bool;
pub(crate) type MallocFn = unsafe extern "C" fn(usize) -> *mut c_void;
pub(crate) type FreeFn = unsafe extern "C" fn(*mut c_void);
type GpaFn = unsafe extern "system" fn(HMODULE, *const u8) -> usize;

/// Mask: the real pads' left stick X and both triggers read 0.
pub(crate) const MASK_DRIVE: u8 = 1;
/// Mask: the real pads' LB reads 0 (the fake wheel's clutch).
pub(crate) const MASK_LB: u8 = 2;
/// Mask: the real pads' left stick Y reads 0 (real wheel: VODKA takes the whole stick pushed furthest, so LY
/// drift would beat small wheel angles).
pub(crate) const MASK_LY: u8 = 4;

/// Things seen on VODKA's thread, for the runtime to tell once ([`Wrap::events`]).
pub(crate) const EV_LISTED: u32 = 1;
pub(crate) const EV_OPENED: u32 = 2;
/// Our pad could not be listed: no `SDL_malloc`, or it failed.
pub(crate) const EV_NO_ALLOC: u32 = 4;
/// SDL itself listed our id: left to SDL, our pad not listed.
pub(crate) const EV_COLLISION: u32 = 8;
/// More real pads open than tracked (their raw values and rumble are not kept; masking still works).
pub(crate) const EV_TABLE_FULL: u32 = 16;
/// A real SDL pad named as a PlayStation one (SDL reads Sony pads: masked like the others).
pub(crate) const EV_SONY_SDL: u32 = 32;

/// Real pads tracked (VODKA opens 4 at most).
const PADS: usize = 8;
/// A list longer than this is not SDL's (left as it is).
const MAX_LIST: usize = 256;
/// SDL's LB (`SDL_GAMEPAD_BUTTON_LEFT_SHOULDER`).
const SDL_LB: c_int = 9;

/// `SDL_GamepadButton` -> XInput button bit (guide, misc, paddles and touchpad have none).
const SDL_TO_XI: [(c_int, u16); 14] = [
    (0, 0x1000),  // south: A
    (1, 0x2000),  // east: B
    (2, 0x4000),  // west: X
    (3, 0x8000),  // north: Y
    (4, 0x0020),  // back: VIEW
    (6, 0x0010),  // start: MENU
    (7, 0x0040),  // left stick: L3
    (8, 0x0080),  // right stick: R3
    (9, 0x0100),  // left shoulder: LB
    (10, 0x0200), // right shoulder: RB
    (11, 0x0001), // d-pad up
    (12, 0x0002), // d-pad down
    (13, 0x0004), // d-pad left
    (14, 0x0008), // d-pad right
];

fn xi_bit(button: c_int) -> u16 {
    SDL_TO_XI.iter().find(|p| p.0 == button).map_or(0, |p| p.1)
}

/// An XInput trigger (0..255) in SDL units (0..32767).
pub(crate) fn trigger_to_sdl(v: u8) -> i16 {
    ((u32::from(v) * 32767 + 127) / 255) as i16
}

/// An SDL trigger (0..32767) as an XInput one (0..255).
pub(crate) fn trigger_from_sdl(v: i16) -> u8 {
    let v = u32::try_from(v).unwrap_or(0);
    ((v * 255 + 16383) / 32767).min(255) as u8
}

/// Our pad's `SDL_GetGamepadAxis`: sticks as they are with Y down-positive (SDL's), triggers 0..32767.
pub(crate) fn virtual_axis(st: &XInputState, axis: c_int) -> i16 {
    match axis {
        0 => st.lx,
        1 => st.ly.saturating_neg(),
        2 => st.rx,
        3 => st.ry.saturating_neg(),
        4 => trigger_to_sdl(st.lt),
        5 => trigger_to_sdl(st.rt),
        _ => 0,
    }
}

/// Our pad's `SDL_GetGamepadButton`.
pub(crate) fn virtual_button(buttons: u16, button: c_int) -> bool {
    let bit = xi_bit(button);
    bit != 0 && buttons & bit != 0
}

/// A real pad's raw SDL values (bit n of `buttons`: SDL button n) as a pad in XInput units.
pub(crate) fn pad_from_raw(buttons: u32, axes: [i16; 6]) -> PadOut {
    let [lx, ly, rx, ry, lt, rt] = axes;
    let xi = SDL_TO_XI
        .iter()
        .filter(|&&(b, _)| u32::try_from(b).ok().and_then(|b| 1u32.checked_shl(b)).is_some_and(|m| buttons & m != 0))
        .fold(0u16, |m, &(_, x)| m | x);
    PadOut {
        buttons: xi,
        lt: trigger_from_sdl(lt),
        rt: trigger_from_sdl(rt),
        lx,
        ly: ly.saturating_neg(),
        rx,
        ry: ry.saturating_neg(),
    }
}

fn masked_axis(mask: u8, axis: c_int) -> bool {
    (mask & MASK_DRIVE != 0 && matches!(axis, 0 | 4 | 5)) || (mask & MASK_LY != 0 && axis == 1)
}

fn masked_button(mask: u8, button: c_int) -> bool {
    mask & MASK_LB != 0 && button == SDL_LB
}

/// VODKA's PlayStation test on a pad name (`sdl.rs` `is_playstation_name`), without allocating.
pub(crate) fn is_playstation_name(name: &[u8]) -> bool {
    let has = |word: &[u8]| name.windows(word.len()).any(|w| w.eq_ignore_ascii_case(word));
    [&b"dualsense"[..], &b"dualshock"[..], &b"playstation"[..], &b"ps5"[..], &b"ps4"[..], &b"sony"[..]].iter().any(|w| has(w))
}

/// Whether a path names the file `file` (lower case), any case, any folder.
fn names_file(path: &[u16], file: &[u8]) -> bool {
    let name = path.rsplit(|&c| c == u16::from(b'\\') || c == u16::from(b'/')).next().unwrap_or(&[]);
    name.len() == file.len() && name.iter().zip(file).all(|(&c, &b)| u8::try_from(c).is_ok_and(|c| c.to_ascii_lowercase() == b))
}

/// Whether a module path names `SDL3.dll` (any case, any folder).
pub(crate) fn is_sdl3_path(path: &[u16]) -> bool {
    names_file(path, b"sdl3.dll")
}

/// Whether the build running the game may give the title each pad on its own: any exe but `vodka.exe`, which merges
/// them (an unreadable path counts as VODKA).
pub(crate) fn separate_pads(exe: &[u16]) -> bool {
    !exe.is_empty() && !names_file(exe, b"vodka.exe")
}

/// The index of a wrapped SDL function by its exact name.
pub(crate) fn wrapped_index(name: &[u8]) -> Option<usize> {
    WRAPPED.iter().position(|w| w.as_bytes() == name)
}

/// `LARP_DUALSENSE=native`: VODKA drops every host pad, ours included, while a PlayStation pad reports.
pub(crate) fn dualsense_native(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.trim().eq_ignore_ascii_case("native"))
}

/// VODKA's `ps_pads_to_hid` (`sdl.rs`, `playstation.rs` `parse_dualsense_mode`): whether PlayStation pads are kept
/// from SDL for its own HID reader, from `LARP_DUALSENSE` and `LARP_DS_SDL`.
pub(crate) fn ps_pads_to_hid(dualsense: Option<&str>, ds_sdl: Option<&str>) -> bool {
    let sdl_requested = ds_sdl.is_some_and(|v| v.trim() == "1");
    match dualsense.map(str::trim) {
        None => !sdl_requested,
        Some(v) if v == "0" || ["off", "false", "no"].iter().any(|o| v.eq_ignore_ascii_case(o)) => false,
        Some(v) if v.eq_ignore_ascii_case("native") => true,
        // "1" (Both) and anything else (Auto).
        Some(_) => !sdl_requested,
    }
}

/// Motor speeds a pad was last asked for, and until when (ms on [`clock_ms`]'s clock; 0: stopped).
struct Motors {
    speeds: AtomicU32,
    until: AtomicU64,
}

impl Motors {
    const fn new() -> Self {
        Motors { speeds: AtomicU32::new(0), until: AtomicU64::new(0) }
    }

    /// As SDL: 0, 0 stops; a duration of 0 holds the speeds until the next request.
    fn set(&self, low: u16, high: u16, duration_ms: u32, now_ms: u64) {
        let until = match (low, high, duration_ms) {
            (0, 0, _) => 0,
            (_, _, 0) => u64::MAX,
            _ => now_ms.saturating_add(u64::from(duration_ms)),
        };
        self.until.store(until, Relaxed);
        self.speeds.store((u32::from(low) << 16) | u32::from(high), Relaxed);
    }

    fn get(&self, now_ms: u64) -> (u16, u16) {
        if now_ms >= self.until.load(Relaxed) {
            return (0, 0);
        }
        let v = self.speeds.load(Relaxed);
        ((v >> 16) as u16, v as u16)
    }

    fn clear(&self) {
        self.until.store(0, Relaxed);
        self.speeds.store(0, Relaxed);
    }
}

/// A real pad VODKA opened: its handle (0: free), its raw buttons (bit n: SDL button n) and axes, its rumble.
struct Entry {
    handle: AtomicUsize,
    buttons: AtomicU32,
    axes: [AtomicU32; 6],
    rumble: Motors,
}

impl Entry {
    const fn new() -> Self {
        Entry {
            handle: AtomicUsize::new(0),
            buttons: AtomicU32::new(0),
            axes: [const { AtomicU32::new(0) }; 6],
            rumble: Motors::new(),
        }
    }

    fn reset(&self) {
        self.buttons.store(0, Relaxed);
        for a in &self.axes {
            a.store(0, Relaxed);
        }
        self.rumble.clear();
    }

    fn pad(&self) -> PadOut {
        let axes: [i16; 6] = std::array::from_fn(|i| self.axes.get(i).map_or(0, |a| a.load(Relaxed) as u16 as i16));
        pad_from_raw(self.buttons.load(Relaxed), axes)
    }
}

/// The wrappers' state: the real SDL functions, the virtual pad, the mask, the real pads, the counters.
pub(crate) struct Wrap {
    real: [AtomicUsize; FNS],
    /// The virtual pad; its present bit says whether it is listed.
    pad: PadCell,
    packet: AtomicU32,
    mask: AtomicU8,
    /// Buttons (XInput bits) every real pad reads as released: the in-game menu's navigation, while it is open.
    menu: AtomicU32,
    pads: [Entry; PADS],
    virtual_rumble: Motors,
    /// `SDL_GetGamepads` calls (VODKA's SDL thread ticking).
    calls: AtomicU64,
    events: AtomicU32,
    /// VODKA has our pad open (set by `SDL_OpenGamepad` of it, cleared by `SDL_CloseGamepad`).
    opened: AtomicBool,
    /// The real pads also read as the wheel's pad ([`Wrap::over`]).
    overlay: AtomicBool,
    /// Its address is the virtual pad's handle.
    marker: AtomicU8,
}

impl Wrap {
    pub(crate) const fn new() -> Self {
        Wrap {
            real: [const { AtomicUsize::new(0) }; FNS],
            pad: PadCell::new(),
            packet: AtomicU32::new(0),
            mask: AtomicU8::new(0),
            menu: AtomicU32::new(0),
            pads: [const { Entry::new() }; PADS],
            virtual_rumble: Motors::new(),
            calls: AtomicU64::new(0),
            events: AtomicU32::new(0),
            opened: AtomicBool::new(false),
            overlay: AtomicBool::new(false),
            marker: AtomicU8::new(0),
        }
    }

    fn f(&self, i: usize) -> usize {
        self.real.get(i).map_or(0, |a| a.load(Relaxed))
    }

    pub(crate) fn set_real(&self, i: usize, p: usize) {
        if let Some(a) = self.real.get(i) {
            a.store(p, SeqCst);
        }
    }

    /// Every wrapper bound (our pad's handle can then never reach a real SDL function), and `SDL_free`.
    fn all_bound(&self) -> bool {
        (0..WRAPPED.len()).all(|i| self.f(i) != 0)
    }

    fn sentinel(&self) -> *mut c_void {
        &self.marker as *const AtomicU8 as *mut c_void
    }

    fn note(&self, ev: u32) {
        if self.events.load(Relaxed) & ev != ev {
            self.events.fetch_or(ev, Relaxed);
        }
    }

    pub(crate) fn events(&self) -> u32 {
        self.events.load(Relaxed)
    }

    pub(crate) fn calls(&self) -> u64 {
        self.calls.load(Relaxed)
    }

    fn present(&self) -> bool {
        self.pad.present() && self.all_bound() && self.events() & EV_COLLISION == 0
    }

    /// The virtual pad (`None`: not listed, real pads untouched by it). Runtime thread.
    pub(crate) fn set_virtual(&self, pad: Option<PadOut>) {
        let n = self.packet.fetch_add(1, Relaxed).wrapping_add(1);
        self.pad.store(pad, n);
    }

    /// `drive`: the real pads' LX and triggers read 0; `lb`: their LB too; `ly`: their LY too.
    pub(crate) fn set_mask(&self, drive: bool, lb: bool, ly: bool) {
        let m = if drive { MASK_DRIVE } else { 0 } | if lb { MASK_LB } else { 0 } | if ly { MASK_LY } else { 0 };
        self.mask.store(m, Relaxed);
    }

    /// The buttons (XInput bits) every real pad reads as released, whether the wheel is presented or not (0: none).
    pub(crate) fn set_menu_mask(&self, buttons: u16) {
        self.menu.store(u32::from(buttons), Relaxed);
    }

    /// The buttons held on any real pad VODKA has open, raw (before masking), as XInput bits.
    pub(crate) fn real_buttons(&self) -> u16 {
        self.pads.iter().filter(|e| e.handle.load(Relaxed) != 0).fold(0, |m, e| m | e.pad().buttons)
    }

    /// `acc` with the driving inputs of every real pad VODKA has open, raw (before masking).
    pub(crate) fn real_drive(&self, acc: PadDrive) -> PadDrive {
        self.pads.iter().filter(|e| e.handle.load(Relaxed) != 0).fold(acc, |a, e| {
            let p = e.pad();
            a.with(p.lx, p.lt, p.rt)
        })
    }

    /// VODKA has our pad open and the runtime presents it: only then is the wheel in the game.
    pub(crate) fn virtual_open(&self) -> bool {
        self.opened.load(Relaxed) && self.present()
    }

    /// The mask in force: none unless our pad is in the game (a collision, no `SDL_malloc`, a partial bind or
    /// VODKA's slots all taken never mute the real pads with no wheel to replace them).
    fn mask(&self) -> u8 {
        if self.virtual_open() {
            self.mask.load(Relaxed)
        } else {
            0
        }
    }

    /// Whether the real pads also read as the wheel's pad (a build that does not merge the pads for the title).
    pub(crate) fn set_overlay(&self, on: bool) {
        self.overlay.store(on, Relaxed);
    }

    /// The wheel's pad, to be read on the real pads too: only with [`Wrap::set_overlay`] and while our pad is in the
    /// game.
    fn over(&self) -> Option<XInputState> {
        if self.overlay.load(Relaxed) && self.virtual_open() {
            self.pad.load()
        } else {
            None
        }
    }

    fn entry(&self, gp: *mut c_void) -> Option<&Entry> {
        let h = gp as usize;
        if h == 0 {
            return None;
        }
        self.pads.iter().find(|e| e.handle.load(Relaxed) == h)
    }

    /// The entry of a real pad, taken on first sight.
    fn claim(&self, gp: *mut c_void) -> Option<&Entry> {
        if let Some(e) = self.entry(gp) {
            return Some(e);
        }
        let h = gp as usize;
        if h == 0 {
            return None;
        }
        for e in &self.pads {
            if e.handle.compare_exchange(0, h, SeqCst, Relaxed).is_ok() {
                e.reset();
                return Some(e);
            }
        }
        self.note(EV_TABLE_FULL);
        None
    }

    /// `SDL_GetGamepads`.
    ///
    /// # Safety
    /// As SDL's: `count` null or writable.
    pub(crate) unsafe fn list(&self, count: *mut c_int) -> *mut u32 {
        self.calls.fetch_add(1, Relaxed);
        let f = self.f(LIST);
        if f == 0 {
            if !count.is_null() {
                // SAFETY: the caller's writable count.
                unsafe { count.write(0) };
            }
            return core::ptr::null_mut();
        }
        // SAFETY: SDL's SDL_GetGamepads (bound from SDL3.dll), the caller's argument.
        let list = unsafe { core::mem::transmute::<usize, ListFn>(f)(count) };
        if list.is_null() || !self.present() {
            return list;
        }
        let n = if count.is_null() {
            // SAFETY: SDL's array is 0-terminated.
            (0..MAX_LIST).find(|&i| unsafe { list.add(i).read() } == 0).unwrap_or(MAX_LIST)
        } else {
            // SAFETY: the caller's count, just written by SDL.
            usize::try_from(unsafe { count.read() }).unwrap_or(0)
        };
        if n >= MAX_LIST {
            return list;
        }
        // SAFETY: SDL's array of `n` ids.
        let ids = unsafe { core::slice::from_raw_parts(list, n) };
        if ids.contains(&VIRTUAL_ID) {
            self.note(EV_COLLISION);
            return list;
        }
        let (malloc, free) = (self.f(MALLOC), self.f(FREE));
        if malloc == 0 || free == 0 {
            self.note(EV_NO_ALLOC);
            return list;
        }
        // SAFETY: SDL's SDL_malloc; room for the ids, ours and the terminator.
        let new = unsafe { core::mem::transmute::<usize, MallocFn>(malloc)((n + 2) * 4) }.cast::<u32>();
        if new.is_null() {
            self.note(EV_NO_ALLOC);
            return list;
        }
        // SAFETY: `new` holds n + 2 ids, `list` n; then SDL's array is given back to SDL_free (VODKA frees ours with
        // it, as it would SDL's).
        unsafe {
            core::ptr::copy_nonoverlapping(list, new, n);
            new.add(n).write(VIRTUAL_ID);
            new.add(n + 1).write(0);
            core::mem::transmute::<usize, FreeFn>(free)(list.cast());
            if !count.is_null() {
                count.write((n + 1) as c_int);
            }
        }
        self.note(EV_LISTED);
        new
    }

    /// `SDL_OpenGamepad`.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn open(&self, id: u32) -> *mut c_void {
        if id == VIRTUAL_ID && self.events() & EV_COLLISION == 0 {
            if self.present() {
                self.note(EV_OPENED);
                self.opened.store(true, Relaxed);
                return self.sentinel();
            }
            return core::ptr::null_mut();
        }
        let f = self.f(OPEN);
        if f == 0 {
            return core::ptr::null_mut();
        }
        // SAFETY: SDL's SDL_OpenGamepad, a real id.
        let gp = unsafe { core::mem::transmute::<usize, OpenFn>(f)(id) };
        if !gp.is_null() {
            let _ = self.claim(gp);
        }
        gp
    }

    /// `SDL_CloseGamepad`.
    ///
    /// # Safety
    /// As SDL's: an open gamepad.
    pub(crate) unsafe fn close(&self, gp: *mut c_void) {
        if gp == self.sentinel() {
            self.virtual_rumble.clear();
            self.opened.store(false, Relaxed);
            return;
        }
        if let Some(e) = self.entry(gp) {
            e.rumble.clear();
            e.handle.store(0, SeqCst);
        }
        let f = self.f(CLOSE);
        if f != 0 {
            // SAFETY: SDL's SDL_CloseGamepad, a real handle.
            unsafe { core::mem::transmute::<usize, CloseFn>(f)(gp) };
        }
    }

    /// `SDL_GamepadConnected`.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn connected(&self, gp: *mut c_void) -> bool {
        if gp == self.sentinel() {
            return self.present();
        }
        match self.f(CONNECTED) {
            0 => false,
            // SAFETY: SDL's SDL_GamepadConnected, a real handle.
            f => unsafe { core::mem::transmute::<usize, ConnectedFn>(f)(gp) },
        }
    }

    /// `SDL_GetGamepadName`.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn name(&self, gp: *mut c_void) -> *const c_char {
        if gp == self.sentinel() {
            return VIRTUAL_NAME.as_ptr();
        }
        let f = self.f(NAME);
        if f == 0 {
            return core::ptr::null();
        }
        // SAFETY: SDL's SDL_GetGamepadName, a real handle.
        let name = unsafe { core::mem::transmute::<usize, NameFn>(f)(gp) };
        // SAFETY: SDL's terminated name, or null.
        if !name.is_null() && is_playstation_name(unsafe { CStr::from_ptr(name) }.to_bytes()) {
            self.note(EV_SONY_SDL);
        }
        name
    }

    /// `SDL_GetGamepadButton`.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn button(&self, gp: *mut c_void, button: c_int) -> bool {
        if gp == self.sentinel() {
            return self.pad.load().is_some_and(|st| virtual_button(st.buttons, button));
        }
        let f = self.f(BUTTON);
        if f == 0 {
            return false;
        }
        // SAFETY: SDL's SDL_GetGamepadButton, a real handle.
        let raw = unsafe { core::mem::transmute::<usize, ButtonFn>(f)(gp, button) };
        if let (Some(e), Some(bit)) = (self.claim(gp), u32::try_from(button).ok().and_then(|b| 1u32.checked_shl(b))) {
            // Only VODKA's SDL thread writes an entry: no read-modify-write needed.
            let cur = e.buttons.load(Relaxed);
            let new = if raw { cur | bit } else { cur & !bit };
            if new != cur {
                e.buttons.store(new, Relaxed);
            }
        }
        (raw && !masked_button(self.mask(), button) && (self.menu.load(Relaxed) as u16) & xi_bit(button) == 0)
            || self.over().is_some_and(|st| virtual_button(st.buttons, button))
    }

    /// `SDL_GetGamepadAxis`.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn axis(&self, gp: *mut c_void, axis: c_int) -> i16 {
        if gp == self.sentinel() {
            return self.pad.load().map_or(0, |st| virtual_axis(&st, axis));
        }
        let f = self.f(AXIS);
        if f == 0 {
            return 0;
        }
        // SAFETY: SDL's SDL_GetGamepadAxis, a real handle.
        let raw = unsafe { core::mem::transmute::<usize, AxisFn>(f)(gp, axis) };
        if let Some(a) = self.claim(gp).and_then(|e| usize::try_from(axis).ok().and_then(|i| e.axes.get(i))) {
            a.store(u32::from(raw as u16), Relaxed);
        }
        let own = if masked_axis(self.mask(), axis) { 0 } else { raw };
        // The left stick and the triggers: the wheel's or the pad's own, whichever is pushed further.
        match self.over().filter(|_| matches!(axis, 0 | 1 | 4 | 5)).map(|st| virtual_axis(&st, axis)) {
            Some(v) if v.unsigned_abs() >= own.unsigned_abs() => v,
            _ => own,
        }
    }

    /// `SDL_RumbleGamepad`, at `now_ms` on [`clock_ms`]'s clock.
    ///
    /// # Safety
    /// As SDL's.
    pub(crate) unsafe fn rumble(&self, gp: *mut c_void, low: u16, high: u16, duration_ms: u32, now_ms: u64) -> bool {
        if gp == self.sentinel() {
            self.virtual_rumble.set(low, high, duration_ms, now_ms);
            return true;
        }
        if let Some(e) = self.claim(gp) {
            e.rumble.set(low, high, duration_ms, now_ms);
        }
        match self.f(RUMBLE) {
            0 => false,
            // SAFETY: SDL's SDL_RumbleGamepad, a real handle.
            f => unsafe { core::mem::transmute::<usize, RumbleFn>(f)(gp, low, high, duration_ms) },
        }
    }

    /// The strongest rumble still running on any pad (low, high).
    pub(crate) fn take_rumble(&self, now_ms: u64) -> (u16, u16) {
        self.pads
            .iter()
            .filter(|e| e.handle.load(Relaxed) != 0)
            .map(|e| e.rumble.get(now_ms))
            .fold(self.virtual_rumble.get(now_ms), |(l, h), (a, b)| (l.max(a), h.max(b)))
    }

    /// The first real pad VODKA has open, raw (before masking), in XInput units.
    pub(crate) fn real_pad(&self) -> Option<PadOut> {
        self.pads.iter().find(|e| e.handle.load(Relaxed) != 0).map(Entry::pad)
    }
}

// ---- The process-wide wrapper, the GetProcAddress hook and the extern wrappers ----

static WRAP: Wrap = Wrap::new();
const GPA_SLOTS: usize = 4;
static GPA: [Hook; GPA_SLOTS] =
    [Hook::new(&GPA_DEPTH), Hook::new(&GPA_DEPTH), Hook::new(&GPA_DEPTH), Hook::new(&GPA_DEPTH)];
/// The `SDL3.dll` module (0: not seen yet) and the last other module asked an `SDL_` name (not looked up again).
static SDL_MODULE: AtomicUsize = AtomicUsize::new(0);
static OTHER_MODULE: AtomicUsize = AtomicUsize::new(0);
/// Bit i: `WRAPPED[i]` wrapped; and wrapped around another module's function (a mod that hooked GetProcAddress too).
static BOUND: AtomicU32 = AtomicU32::new(0);
static FOREIGN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static GPA_DEPTH: Cell<usize> = const { Cell::new(0) };
    static SDL_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Milliseconds since the first call (the rumble clock).
fn clock_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The module containing `addr` (0: none).
fn module_of(addr: usize) -> usize {
    let mut m: HMODULE = core::ptr::null_mut();
    // SAFETY: the flags make the address a lookup key only (no refcount change); `m` is a valid out pointer.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            addr as *const u16,
            &mut m,
        )
    };
    if ok == 0 {
        0
    } else {
        m as usize
    }
}

fn module_path(m: usize, buf: &mut [u16]) -> usize {
    // SAFETY: a module handle (or 0: the exe) and a buffer of the length given.
    let n = unsafe { GetModuleFileNameW(m as HMODULE, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n >= buf.len() {
        0
    } else {
        n
    }
}

fn module_name(m: usize) -> String {
    let mut buf = [0u16; 1024];
    let n = module_path(m, &mut buf);
    String::from_utf16_lossy(buf.get(..n).unwrap_or(&[]))
}

fn is_sdl3(module: HMODULE) -> bool {
    let m = module as usize;
    if m == 0 {
        return false;
    }
    if SDL_MODULE.load(Relaxed) == m {
        return true;
    }
    if OTHER_MODULE.load(Relaxed) == m {
        return false;
    }
    let mut buf = [0u16; 1024];
    let n = module_path(m, &mut buf);
    let yes = n > 0 && is_sdl3_path(buf.get(..n).unwrap_or(&[]));
    if yes {
        SDL_MODULE.store(m, Relaxed);
    } else {
        OTHER_MODULE.store(m, Relaxed);
    }
    yes
}

/// `name` resolved in `module` as VODKA's own call would be (0: not found), whichever module answers for it.
///
/// # Safety
/// `gpa` is the real `GetProcAddress`.
unsafe fn resolve(gpa: usize, module: HMODULE, name: &CStr) -> usize {
    // SAFETY: the real GetProcAddress, a loaded module and a terminated name.
    unsafe { core::mem::transmute::<usize, GpaFn>(gpa)(module, name.as_ptr().cast()) }
}

fn wrapper(i: usize) -> usize {
    match i {
        LIST => w_list as ListFn as usize,
        OPEN => w_open as OpenFn as usize,
        CLOSE => w_close as CloseFn as usize,
        CONNECTED => w_connected as ConnectedFn as usize,
        NAME => w_name as NameFn as usize,
        BUTTON => w_button as ButtonFn as usize,
        AXIS => w_axis as AxisFn as usize,
        RUMBLE => w_rumble as RumbleFn as usize,
        _ => 0,
    }
}

/// What our `GetProcAddress` returns for an export the real one resolved to `real`: our wrapper for a wrapped SDL3
/// function, else `real`. `real` may belong to another mod that hooked `GetProcAddress` before us and wraps SDL as we
/// do: ours goes around it (VODKA would have called it all the same), and our pad's handle stops at ours, so neither it
/// nor SDL ever sees it.
///
/// # Safety
/// `name` as `GetProcAddress` takes it (an ordinal or a terminated string); `gpa` the real `GetProcAddress`.
unsafe fn wrap_export(module: HMODULE, name: *const u8, real: usize, gpa: usize) -> usize {
    if (name as usize) >> 16 == 0 {
        return real; // an ordinal
    }
    // Cheap first: only "SDL_" names (each byte read only if the one before is not the terminator).
    // SAFETY: a terminated string.
    let sdl = unsafe { name.read() == b'S' && name.add(1).read() == b'D' && name.add(2).read() == b'L' && name.add(3).read() == b'_' };
    if !sdl {
        return real;
    }
    // SAFETY: a terminated string.
    let Some(i) = wrapped_index(unsafe { CStr::from_ptr(name.cast()) }.to_bytes()) else {
        return real;
    };
    if !is_sdl3(module) {
        return real;
    }
    let ours = wrapper(i);
    if ours == 0 {
        return real;
    }
    if module_of(real) != module as usize {
        FOREIGN.fetch_or(1 << i, Relaxed);
    }
    if WRAP.f(MALLOC) == 0 {
        // SAFETY: the real GetProcAddress.
        WRAP.set_real(MALLOC, unsafe { resolve(gpa, module, c"SDL_malloc") });
    }
    if WRAP.f(FREE) == 0 {
        // SAFETY: the real GetProcAddress.
        WRAP.set_real(FREE, unsafe { resolve(gpa, module, c"SDL_free") });
    }
    WRAP.set_real(i, real);
    BOUND.fetch_or(1 << i, Relaxed);
    ours
}

unsafe extern "system" fn gpa<const N: usize>(module: HMODULE, name: *const u8) -> usize {
    let Some(hook) = GPA.get(N) else { return 0 };
    let depth = hook.enter();
    let r = if depth < MAX_DEPTH {
        match hook.orig(depth) {
            0 => 0,
            orig => {
                // SAFETY: what the import slot held before us (the real GetProcAddress or a module chaining to it);
                // the caller's arguments.
                let real = unsafe { core::mem::transmute::<usize, GpaFn>(orig)(module, name) };
                // Only the outermost call wraps (a nested one comes back through a module chaining to our hook).
                if depth == 0 && real != 0 {
                    // SAFETY: the caller's name; `orig` resolves names in loaded modules as GetProcAddress does.
                    unsafe { wrap_export(module, name, real, orig) }
                } else {
                    real
                }
            }
        }
    } else {
        0
    };
    hook.leave();
    r
}

/// Runs a wrapper's body unless this thread is already too deep in our wrappers (a chain that loops).
fn guarded<R>(fallback: R, body: impl FnOnce() -> R) -> R {
    let depth = SDL_DEPTH
        .try_with(|d| {
            let v = d.get();
            d.set(v.saturating_add(1));
            v
        })
        .unwrap_or(MAX_DEPTH);
    let r = if depth < MAX_DEPTH { body() } else { fallback };
    let _ = SDL_DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
    r
}

unsafe extern "C" fn w_list(count: *mut c_int) -> *mut u32 {
    // SAFETY: the caller's argument, as SDL_GetGamepads takes it.
    guarded(core::ptr::null_mut(), || unsafe { WRAP.list(count) })
}

unsafe extern "C" fn w_open(id: u32) -> *mut c_void {
    // SAFETY: as SDL_OpenGamepad.
    guarded(core::ptr::null_mut(), || unsafe { WRAP.open(id) })
}

unsafe extern "C" fn w_close(gp: *mut c_void) {
    // SAFETY: as SDL_CloseGamepad.
    guarded((), || unsafe { WRAP.close(gp) })
}

unsafe extern "C" fn w_connected(gp: *mut c_void) -> bool {
    // SAFETY: as SDL_GamepadConnected.
    guarded(false, || unsafe { WRAP.connected(gp) })
}

unsafe extern "C" fn w_name(gp: *mut c_void) -> *const c_char {
    // SAFETY: as SDL_GetGamepadName.
    guarded(core::ptr::null(), || unsafe { WRAP.name(gp) })
}

unsafe extern "C" fn w_button(gp: *mut c_void, button: c_int) -> bool {
    // SAFETY: as SDL_GetGamepadButton.
    guarded(false, || unsafe { WRAP.button(gp, button) })
}

unsafe extern "C" fn w_axis(gp: *mut c_void, axis: c_int) -> i16 {
    // SAFETY: as SDL_GetGamepadAxis.
    guarded(0, || unsafe { WRAP.axis(gp, axis) })
}

unsafe extern "C" fn w_rumble(gp: *mut c_void, low: u16, high: u16, duration_ms: u32) -> bool {
    // SAFETY: as SDL_RumbleGamepad.
    guarded(false, || unsafe { WRAP.rumble(gp, low, high, duration_ms, clock_ms()) })
}

/// Hooks every `GetProcAddress` import of `vodka.exe` (before VODKA's input hub binds SDL3, at the title's first
/// `GameInputCreate`). Each slot must point into a loaded module (the system's, or a module chaining to it).
pub fn install() -> Result<String, String> {
    let _ = clock_ms();
    // SAFETY: a null name gives the process's exe module, always loaded.
    let exe = unsafe { GetModuleHandleW(core::ptr::null()) };
    let slots = iat::find_all(exe, "", "GetProcAddress")?;
    let mut done = Vec::new();
    let mut skipped = Vec::new();
    for (n, &slot) in slots.iter().enumerate() {
        let Some(hook) = GPA.get(n) else {
            skipped.push(format!("{slot:#x} (more than {GPA_SLOTS} slots)"));
            continue;
        };
        let cur = iat::read(slot);
        let owner = module_of(cur);
        if owner == 0 {
            skipped.push(format!("{slot:#x} (holds {cur:#x}, outside any module)"));
            continue;
        }
        let ours = match n {
            0 => gpa::<0> as GpaFn as usize,
            1 => gpa::<1> as GpaFn as usize,
            2 => gpa::<2> as GpaFn as usize,
            _ => gpa::<3> as GpaFn as usize,
        };
        match hook.install(slot, ours) {
            Ok(prev) => done.push(format!("{slot:#x} -> {prev:#x} in {}", module_name(owner))),
            Err(e) => skipped.push(format!("{slot:#x} ({e})")),
        }
    }
    let skipped = if skipped.is_empty() { String::new() } else { format!("; not hooked: {}", skipped.join(", ")) };
    if done.is_empty() {
        return Err(format!("no GetProcAddress import hooked{skipped}"));
    }
    let mut buf = [0u16; 1024];
    let n = module_path(0, &mut buf);
    let apart = separate_pads(buf.get(..n).unwrap_or(&[]));
    WRAP.set_overlay(apart);
    let apart = if apart { "; not vodka.exe: while you drive, your pads read as the wheel too" } else { "" };
    Ok(format!("sdl: GetProcAddress hooked ({}){skipped}{apart}", done.join(", ")))
}

/// The virtual pad while the wheel (or fake wheel) drives (`None`: not listed). Runtime thread.
pub fn set_virtual(pad: Option<PadOut>) {
    WRAP.set_virtual(pad);
}

/// Masking of the real pads while our pad is open in VODKA (`drive`: LX and triggers; `lb`: LB; `ly`: LY).
pub fn set_mask(drive: bool, lb: bool, ly: bool) {
    WRAP.set_mask(drive, lb, ly);
}

/// The buttons (XInput bits) every real SDL pad reads as released while the in-game menu is open (0: none).
pub fn set_menu_mask(buttons: u16) {
    WRAP.set_menu_mask(buttons);
}

/// The buttons held on any real SDL pad, raw (for the in-game menu).
pub fn real_buttons() -> u16 {
    WRAP.real_buttons()
}

/// `acc` with the driving inputs of every real SDL pad, raw (for the gamepad takeover).
pub fn real_drive(acc: PadDrive) -> PadDrive {
    WRAP.real_drive(acc)
}

/// VODKA has the wheel's SDL gamepad open (and it is presented).
pub fn virtual_open() -> bool {
    WRAP.virtual_open()
}

/// `SDL_GetGamepads` calls through our wrapper so far (VODKA's SDL thread ticks every 1 ms).
pub fn calls() -> u64 {
    WRAP.calls()
}

/// The first real SDL pad, raw (for the fake wheel).
pub fn real_pad() -> Option<PadOut> {
    WRAP.real_pad()
}

/// The strongest rumble the title still runs on any SDL pad (low, high).
pub fn take_rumble() -> (u16, u16) {
    WRAP.take_rumble(clock_ms())
}

/// [`EV_LISTED`] and co.
pub fn events() -> u32 {
    WRAP.events()
}

/// Whether `SDL3.dll` is loaded in the process.
pub fn sdl3_loaded() -> bool {
    let name: Vec<u16> = "SDL3.dll".encode_utf16().chain([0]).collect();
    // SAFETY: a terminated name; no reference is taken.
    !unsafe { GetModuleHandleW(name.as_ptr()) }.is_null()
}

/// What was bound: wrapped and missing functions, those of another module, `SDL_malloc` / `SDL_free`.
pub fn bound_summary() -> String {
    let (b, r) = (BOUND.load(Relaxed), FOREIGN.load(Relaxed));
    let pick = |mask: u32| -> Vec<&str> {
        WRAPPED.iter().enumerate().filter(|&(i, _)| mask & (1 << i) != 0).map(|(_, n)| *n).collect()
    };
    let all = (1u32 << WRAPPED.len()) - 1;
    let missing = pick(all & !b);
    let mut s = format!("{} of {} SDL functions wrapped", pick(b).len(), WRAPPED.len());
    if r != 0 {
        s += &format!("; another mod's, wrapped around it: {}", pick(r).join(", "));
    }
    if !missing.is_empty() {
        s += &format!("; never asked: {}", missing.join(", "));
    }
    if WRAP.f(MALLOC) == 0 || WRAP.f(FREE) == 0 {
        s += "; SDL_malloc/SDL_free not found (the wheel cannot be listed)";
    }
    if !WRAP.all_bound() {
        s += "; the wheel is not presented as an SDL gamepad (not every function is wrapped)";
    }
    s
}

/// Whether a PlayStation pad (Sony, USB vendor 0x054C) is connected as a HID gamepad.
pub fn sony_pad_connected() -> bool {
    use windows_sys::Win32::UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICEINFO, RID_DEVICE_INFO, RIM_TYPEHID,
    };
    let size = core::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
    let mut n = 0u32;
    // SAFETY: a null list asks only for the count.
    if unsafe { GetRawInputDeviceList(core::ptr::null_mut(), &mut n, size) } == u32::MAX || n == 0 {
        return false;
    }
    // SAFETY: plain data; all-zero is a valid value.
    let mut list: Vec<RAWINPUTDEVICELIST> = vec![unsafe { core::mem::zeroed() }; n as usize + 8];
    let mut cap = list.len() as u32;
    // SAFETY: room for `cap` entries.
    let got = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut cap, size) };
    if got == u32::MAX {
        return false;
    }
    list.iter().take(got as usize).filter(|d| d.dwType == RIM_TYPEHID).any(|d| {
        // SAFETY: plain data; all-zero is a valid value.
        let mut info: RID_DEVICE_INFO = unsafe { core::mem::zeroed() };
        info.cbSize = core::mem::size_of::<RID_DEVICE_INFO>() as u32;
        let mut cb = info.cbSize;
        // SAFETY: a device handle from the list, a buffer of the size given.
        let r = unsafe { GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICEINFO, (&mut info as *mut RID_DEVICE_INFO).cast(), &mut cb) };
        if r == u32::MAX || info.dwType != RIM_TYPEHID {
            return false;
        }
        // SAFETY: a HID device's info is the `hid` member.
        let hid = unsafe { info.Anonymous.hid };
        // Generic desktop joystick (4) or gamepad (5).
        hid.dwVendorId == 0x054C && hid.usUsagePage == 1 && matches!(hid.usUsage, 4 | 5)
    })
}

/// What [`Health`] has to tell (each once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HealthNews {
    /// VODKA calls through our SDL wrapper (the calls so far).
    Sdl(u64),
    /// 10 s of VODKA polling XInput with nothing through the SDL wrapper: VODKA is on XInput.
    XinputOnly,
    /// No XInput hooks (`input_path = sdl`) and nothing through the SDL wrapper after 30 s of focused game window.
    NoSdl,
    /// `input_path = auto`: 30 s of focused game window with nothing through the SDL wrapper and no XInput call: VODKA
    /// bound SDL3 before our hook was in.
    TooLate,
}

/// The SDL wrapper's health, from its call counter and the XInput hook's, watched by the runtime.
#[derive(Default)]
pub(crate) struct Health {
    sdl_last: u64,
    sdl_moved: Option<Instant>,
    sdl_told: bool,
    xi_start: Option<(Instant, u64)>,
    xi_told: bool,
    late_told: bool,
    idle: Duration,
    last: Option<Instant>,
    none_told: bool,
    live: bool,
}

/// The SDL wrapper counts as in use while its counter moved this recently.
const LIVE_FOR: Duration = Duration::from_secs(1);
/// More `XInputGetState` calls than VODKA's startup probe: it polls XInput.
const XI_POLLING: u64 = 16;
const XI_WAIT: Duration = Duration::from_secs(10);
const XI_MIN_CALLS: u64 = 50;
const NO_SDL_AFTER: Duration = Duration::from_secs(30);

impl Health {
    /// One check: `sdl` / `xi` the call counters, `focused` the game window, `xinput_hooked` the XInput hooks on.
    pub(crate) fn update(&mut self, sdl: u64, xi: u64, now: Instant, focused: bool, xinput_hooked: bool) -> Option<HealthNews> {
        let dt = self.last.map_or(Duration::ZERO, |l| now.saturating_duration_since(l));
        self.last = Some(now);
        if sdl != self.sdl_last {
            self.sdl_last = sdl;
            self.sdl_moved = Some(now);
        }
        self.live = self.sdl_moved.is_some_and(|t| now.saturating_duration_since(t) < LIVE_FOR);
        if sdl > 0 {
            if !self.sdl_told {
                self.sdl_told = true;
                return Some(HealthNews::Sdl(sdl));
            }
            return None;
        }
        if xinput_hooked {
            if xi == 0 {
                if focused {
                    self.idle += dt;
                }
                if !self.late_told && self.idle >= NO_SDL_AFTER {
                    self.late_told = true;
                    return Some(HealthNews::TooLate);
                }
            }
            if xi >= XI_POLLING {
                let (t0, c0) = *self.xi_start.get_or_insert((now, xi));
                if !self.xi_told && now.saturating_duration_since(t0) >= XI_WAIT && xi.saturating_sub(c0) >= XI_MIN_CALLS {
                    self.xi_told = true;
                    return Some(HealthNews::XinputOnly);
                }
            }
        } else {
            if focused {
                self.idle += dt;
            }
            if !self.none_told && self.idle >= NO_SDL_AFTER {
                self.none_told = true;
                return Some(HealthNews::NoSdl);
            }
        }
        None
    }

    /// VODKA is reading pads through our SDL wrapper now.
    pub(crate) fn live(&self) -> bool {
        self.live
    }
}

#[cfg(test)]
#[path = "sdl_hook_tests.rs"]
mod tests;
