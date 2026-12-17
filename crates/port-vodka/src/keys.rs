//! The keyboard while the in-game menu is open: hidden from the game, and typed text for the menu's search.
//!
//! VODKA reads the keyboard with `GetAsyncKeyState` (its GameInput keyboard, its mouse-and-keyboard pad and its native
//! actions), imported by `vodka.exe`: those import slots are pointed at [`hooked`], which answers "up" for the keys
//! hidden now. Our own reads go through this DLL's imports and still see every key.
//!
//! The hooks use atomics only (no lock, no allocation, no thread-local).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};

use wheel_core::log;
use wheel_core::menu::{add_key, has_key, maskable, KeyMask, Keys};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, MAPVK_VK_TO_VSC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::iat;

type KeyFn = unsafe extern "system" fn(i32) -> i16;

/// The keys hidden now, and when that was last said: the runtime stopping never leaves the keyboard dead.
static HIDDEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SAID_MS: AtomicU64 = AtomicU64::new(0);
const STALE_MS: u64 = 1000;

const SLOTS: usize = 4;
static ORIG: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];

fn now_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

fn hidden(vk: i32) -> bool {
    let Ok(vk) = u8::try_from(vk) else { return false };
    let set = HIDDEN.get(usize::from(vk >> 6)).is_some_and(|w| w.load(Relaxed) >> (vk & 63) & 1 != 0);
    set && now_ms().saturating_sub(SAID_MS.load(Relaxed)) < STALE_MS
}

fn publish(k: &Keys) {
    SAID_MS.store(now_ms(), Relaxed);
    for (w, &v) in HIDDEN.iter().zip(k) {
        w.store(v, Relaxed);
    }
}

unsafe extern "system" fn hooked<const N: usize>(vk: i32) -> i16 {
    let orig = ORIG.get(N).map_or(0, |o| o.load(Relaxed));
    if orig == 0 {
        return 0;
    }
    // SAFETY: what the import slot held before us (user32's GetAsyncKeyState or a hook chaining to it).
    let r = unsafe { core::mem::transmute::<usize, KeyFn>(orig)(vk) };
    if hidden(vk) {
        0
    } else {
        r
    }
}

/// Hooks `vodka.exe`'s `GetAsyncKeyState` imports; whether every one is hooked.
fn install() -> bool {
    // SAFETY: a null name gives the process's exe module, always loaded.
    let exe = unsafe { GetModuleHandleW(core::ptr::null()) };
    let slots = match iat::find_all(exe, "", "GetAsyncKeyState") {
        Ok(s) => s,
        Err(e) => {
            log::line(format!("menu: keys cannot be hidden from the game ({e}); no search, no Escape or Backspace"));
            return false;
        }
    };
    if slots.len() > SLOTS {
        log::line(format!("menu: {} GetAsyncKeyState imports; keys cannot be hidden from the game", slots.len()));
        return false;
    }
    let ours: [KeyFn; SLOTS] = [hooked::<0>, hooked::<1>, hooked::<2>, hooked::<3>];
    let mut all = true;
    for ((&slot, orig), f) in slots.iter().zip(&ORIG).zip(ours) {
        if let Err(e) = iat::patch_slot(slot, f as usize, &|p| orig.store(p, SeqCst)) {
            log::line(format!("menu: GetAsyncKeyState not hooked ({e}); no search, no Escape or Backspace"));
            all = false;
        }
    }
    if all {
        log::line(format!("menu: GetAsyncKeyState hooked ({} imports)", slots.len()));
    }
    all
}

fn down(vk: u8) -> bool {
    // SAFETY: plain key-state query, no pointers.
    (unsafe { GetAsyncKeyState(i32::from(vk)) }) as u16 & 0x8000 != 0
}

fn held(which: impl Fn(u8) -> bool) -> Keys {
    let mut k: Keys = [0; 4];
    for vk in (0..=255u8).filter(|&vk| which(vk) && down(vk)) {
        add_key(&mut k, vk);
    }
    k
}

/// Keys that can type a character: space, digits, letters, the numpad and the layout's punctuation keys.
fn printable(vk: u8) -> bool {
    matches!(vk, 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2)
}

#[derive(Default)]
pub struct Keyboard {
    mask: KeyMask,
    /// `None`: not tried yet. Tried the first time the menu opens.
    installed: Option<bool>,
    /// Keys are hidden or latched: the mask has to be followed.
    active: bool,
    prev: Keys,
}

impl Keyboard {
    /// Keys are hidden from the game while the menu is open.
    pub fn hiding(&self) -> bool {
        self.installed == Some(true)
    }

    /// Says what is hidden from the game this tick. `open`: the menu is open and the game window focused.
    pub fn tick(&mut self, open: bool) {
        if open && self.installed.is_none() {
            self.installed = Some(install());
        }
        if !self.hiding() || !(open || self.active) {
            return;
        }
        let k = self.mask.update(open, &held(maskable));
        publish(&k);
        self.active = k != [0; 4];
    }

    /// The characters typed since the last call, in the game window's keyboard layout (AZERTY gives AZERTY). Nothing
    /// unless `listening` and the keys are hidden from the game; a key already held when listening begins types nothing.
    pub fn typed(&mut self, listening: bool, game: Option<HWND>) -> String {
        let mut out = String::new();
        if !self.hiding() {
            return out;
        }
        if !listening {
            self.prev = [u64::MAX; 4];
            return out;
        }
        let now = held(printable);
        let prev = std::mem::replace(&mut self.prev, now);
        if now == [0; 4] || now == prev {
            return out;
        }
        // Shortcuts type nothing (Ctrl, Alt, and with them AltGr).
        if down(0x11) || down(0x12) {
            return out;
        }
        // SAFETY: plain queries; a null or stale window gives thread 0, whose layout is this thread's.
        let layout = unsafe {
            GetKeyboardLayout(game.map_or(0, |h| GetWindowThreadProcessId(h, core::ptr::null_mut())))
        };
        let mut state = [0u8; 256];
        if down(0x10) {
            if let Some(shift) = state.get_mut(0x10) {
                *shift = 0x80;
            }
        }
        for vk in (0..=255u8).filter(|&vk| has_key(&now, vk) && !has_key(&prev, vk)) {
            let mut buf = [0u16; 8];
            // SAFETY: a 256-byte key state and an 8-unit buffer; flag 4 leaves the keyboard state (dead keys) alone.
            let n = unsafe {
                let scan = MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, layout);
                ToUnicodeEx(u32::from(vk), scan, state.as_ptr(), buf.as_mut_ptr(), buf.len() as i32, 4, layout)
            };
            // Negative: a dead key (^, ¨); the search ignores accents anyway.
            if let Some(units) = usize::try_from(n).ok().and_then(|n| buf.get(..n)) {
                out.push_str(&String::from_utf16_lossy(units));
            }
        }
        out
    }
}
