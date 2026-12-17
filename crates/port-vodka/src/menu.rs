//! The in-game menu on the runtime thread: reads the keyboard (game window focused only), the real pads (XInput and
//! SDL, raw) and the wheel's hat and buttons, runs the menu ([`wheel_core::menu`]), writes the ini 300 ms after the
//! last change, says what to hide from the game this tick, and hands the overlay what to draw.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use wheel_core::bind::{self, Capture, Source};
use wheel_core::log;
use wheel_core::menu::{self, Event, Held, Lang, MarkTrigger, Mask, Masker, Menu, Nav, Pending, ITEMS, XI_MARK};
use wheel_core::settings::{self, Settings};
use wheel_core::types::RawWheel;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::overlay::{self, Frame};
use crate::{keys, sdl_hook, xinput_hook};

const VK_BACK: i32 = 0x08;
const VK_RETURN: i32 = 0x0D;
const VK_ESCAPE: i32 = 0x1B;
const VK_LEFT: i32 = 0x25;
const VK_UP: i32 = 0x26;
const VK_RIGHT: i32 = 0x27;
const VK_DOWN: i32 = 0x28;
/// How often the XInput slots with a pad are looked for again (a disconnected slot is slow to read).
const SLOT_SCAN: Duration = Duration::from_secs(2);

fn key_down(vk: i32) -> bool {
    // SAFETY: plain key-state query, no pointers.
    (unsafe { GetAsyncKeyState(vk) }) as u16 & 0x8000 != 0
}

/// The keyboard: arrows, Enter and the menu key; Escape and Backspace only when keys are hidden from the game
/// (`hidden`: else the game would get them too, Escape opening its pause menu).
fn keyboard(menu_key: u8, hidden: bool) -> Nav {
    Nav {
        esc: hidden && key_down(VK_ESCAPE),
        erase: hidden && key_down(VK_BACK),
        up: key_down(VK_UP),
        down: key_down(VK_DOWN),
        left: key_down(VK_LEFT),
        right: key_down(VK_RIGHT),
        accept: key_down(VK_RETURN),
        key: key_down(i32::from(menu_key)),
        ..Nav::default()
    }
}

/// What the menu sees this tick.
pub struct Tick<'a> {
    pub focused: bool,
    pub game: Option<HWND>,
    /// The user's settings (keys, the real wheel's button mapping, `menu_combo`).
    pub user: &'a Settings,
    /// The settings the wheel code runs with (the fake wheel's overlay in fake-wheel mode): for the mask.
    pub active: &'a Settings,
    /// The real wheel's raw read (`None` in fake-wheel mode: its pad is read as a pad).
    pub wheel: Option<&'a RawWheel>,
    /// The wheel's raw read this tick, real or fake (what is held, for the release latching).
    pub raw: Option<&'a RawWheel>,
    pub sdl_on: bool,
    pub xinput_hooked: bool,
    pub now_ms: u64,
    pub direct_installed: bool,
    /// Every controller's read, while an assignment is under way (else empty).
    pub sources: &'a [Source],
}

pub struct MenuRt {
    menu: Menu,
    /// The menu's copy of the settings: the user's, with its changes not yet written and reloaded.
    working: Settings,
    pending: Pending,
    /// The last write failed (told once until a write succeeds).
    write_failing: bool,
    masker: Masker,
    keys: keys::Keyboard,
    path: PathBuf,
    ui_langid: u16,
    lang: Lang,
    xi_slots: [bool; 4],
    next_scan: Instant,
    /// What the overlay was last given.
    sent: Option<(usize, Option<Frame>)>,
    /// The research build's step marker (`mark_key`, View + Up held on a pad), and one fired not yet taken.
    mark: MarkTrigger,
    marked: bool,
    /// The assignment under way (press-to-bind).
    capture: Option<Capture>,
}

impl MenuRt {
    pub fn new(path: PathBuf, user: &Settings) -> MenuRt {
        // SAFETY: plain query.
        let ui_langid = unsafe { GetUserDefaultUILanguage() };
        MenuRt {
            menu: Menu::default(),
            working: user.clone(),
            pending: Pending::default(),
            write_failing: false,
            masker: Masker::default(),
            keys: keys::Keyboard::default(),
            path,
            ui_langid,
            lang: menu::resolve_language(user.language, ui_langid),
            xi_slots: [false; 4],
            next_scan: Instant::now(),
            sent: None,
            mark: MarkTrigger::default(),
            marked: false,
            capture: None,
        }
    }

    /// An assignment is under way: the devices are to be read, and nothing driven.
    pub fn capturing(&self) -> bool {
        self.menu.waiting().is_some()
    }

    /// Writes an assignment (or a clearing) to the ini at once, and shows it.
    fn write_binding(&mut self, edits: &[(&'static str, String)]) {
        if edits.is_empty() {
            return;
        }
        match settings::write_keys(&self.path, edits) {
            Ok(()) => {
                for (k, v) in edits {
                    let _ = self.working.set(k, v);
                    log::line(format!("menu: {k} = {v}"));
                }
            }
            Err(e) => log::line(format!("menu: cannot write {}: {e}", self.path.display())),
        }
    }

    fn capture_tick(&mut self, t: &Tick) {
        let Some(target) = self.menu.waiting() else {
            self.capture = None;
            return;
        };
        let Some(c) = self.capture.as_mut() else { return };
        if !t.focused || c.timed_out(t.now_ms) {
            log::line("menu: assignment given up (no control moved, or the game lost focus)");
            self.capture = None;
            self.menu.bound();
            return;
        }
        let Some(found) = c.update(t.sources, &self.working, t.now_ms) else { return };
        log::line(format!("menu: {target:?} <- {:?} on {:?}", found.control, found.dev.name));
        let device = bind::device_text(&found, t.sources);
        let edits = bind::assign(target, &found, &device, &self.working);
        self.write_binding(&edits);
        self.capture = None;
        self.menu.bound();
    }

    pub fn is_open(&self) -> bool {
        self.menu.is_open()
    }

    /// Whether a step marker fired since the last call (`research = 1` only).
    pub fn take_mark(&mut self) -> bool {
        std::mem::take(&mut self.marked)
    }

    /// The step marker this tick: `mark_key` (game window focused) or View + Up held on a pad, with `research = 1`
    /// and the menu closed.
    fn mark_tick(&mut self, t: &Tick, pads: u16) {
        let research = t.user.research;
        let key = research && t.focused && key_down(i32::from(t.user.mark_key));
        let pad = if t.focused { pads } else { 0 };
        if self.mark.update(research && !self.menu.is_open(), key, pad, t.now_ms) {
            self.marked = true;
        }
    }

    /// The ini was reloaded: the menu shows it, unless changes of its own are still to be written (the menu stays
    /// open, on the same item).
    pub fn reloaded(&mut self, user: &Settings) {
        if self.pending.is_empty() {
            self.working = user.clone();
        }
        self.lang = menu::resolve_language(user.language, self.ui_langid);
    }

    /// The buttons held on every real pad (raw, before any masking), as XInput bits.
    fn pads(&mut self, sdl_on: bool, hooked: bool) -> u16 {
        let mut b = if sdl_on { sdl_hook::real_buttons() } else { 0 };
        if hooked {
            let now = Instant::now();
            if now >= self.next_scan {
                self.next_scan = now + SLOT_SCAN;
                let virt = xinput_hook::virtual_slot();
                for (i, on) in self.xi_slots.iter_mut().enumerate() {
                    *on = Some(i as u32) != virt && xinput_hook::real_state(i as u32).is_some();
                }
            }
            for (i, &on) in self.xi_slots.iter().enumerate() {
                if on {
                    if let Some(st) = xinput_hook::real_state(i as u32) {
                        b |= st.buttons;
                    }
                }
            }
        }
        b
    }

    /// One tick: the mask to apply to what reaches the game.
    pub fn tick(&mut self, t: &Tick) -> Mask {
        if overlay::failed() {
            if self.menu.close() {
                log::line("menu: closed");
            }
            self.keys.tick(false);
            self.flush(t.now_ms);
            // The overlay told closed too: it never redraws a frozen menu.
            let game = t.game.map_or(0, |h| h as usize);
            if self.sent.as_ref() != Some(&(game, None)) {
                overlay::set(game, None);
                self.sent = Some((game, None));
            }
            if t.user.research {
                // The step marker still works: only its View + Up are hidden (and latched until released).
                let pads = self.pads(t.sdl_on, t.xinput_hooked);
                self.mark_tick(t, pads);
                let held = Held { pad: pads & XI_MARK, ..Held::default() };
                return self.masker.update_with(false, held, t.active, menu::mark_mask(t.focused, pads));
            }
            self.masker.clear();
            return Mask::default();
        }
        // Read focused or not: a button held through a focus change is still released on time.
        let pads = self.pads(t.sdl_on, t.xinput_hooked);
        self.mark_tick(t, pads);
        let mut nav = Nav::default();
        let typed = self.keys.typed(t.focused && self.menu.is_open(), t.game);
        if t.focused {
            nav = keyboard(t.user.menu_key, self.keys.hiding()).or(menu::pad_nav(pads));
            // Not while a control is being assigned: a wheel button mapped to B would give it up.
            if let Some(w) = t.wheel.filter(|_| !self.capturing()) {
                nav = nav.or(menu::wheel_nav(w.buttons, w.pov, t.user));
            }
        }
        let events = self.menu.update_typed(&nav, &typed, t.now_ms, &mut self.working);
        // After the update: a key that closed the menu stays hidden until released.
        self.keys.tick(t.focused && self.menu.is_open());
        for e in events {
            match e {
                Event::Opened => {
                    overlay::start();
                    log::line("menu: opened");
                }
                Event::Closed => log::line("menu: closed"),
                Event::Changed(i) => {
                    if let Some(it) = ITEMS.get(i) {
                        self.pending.touch(it.key, t.now_ms);
                    }
                }
                Event::Bind(target) => {
                    if t.user.fake_wheel {
                        log::line("menu: controls cannot be assigned in fake-wheel mode");
                        self.menu.bound();
                    } else {
                        self.capture = Some(Capture::new(target, t.now_ms));
                    }
                }
                Event::BindCancelled => self.capture = None,
                Event::Clear(target) => {
                    let edits = bind::clear(target, &self.working);
                    self.write_binding(&edits);
                }
            }
        }
        self.capture_tick(t);
        self.flush(t.now_ms);

        let frame = self.menu.is_open().then(|| Frame {
            lang: self.lang,
            selected: self.menu.selected(),
            heading: self.menu.heading(self.lang),
            footer: self.menu.footer(self.lang, t.user.menu_key),
            rows: if self.menu.binding() {
                bind::rows(&self.working, self.lang, self.menu.waiting())
            } else {
                self.menu.rows(&self.working, self.lang, t.direct_installed)
            },
        });
        let game = t.game.map_or(0, |h| h as usize);
        let now = (game, frame);
        if self.sent.as_ref() != Some(&now) {
            overlay::set(now.0, now.1.clone());
            self.sent = Some(now);
        }
        let held = Held {
            pad: pads,
            wheel: t.raw.map_or(0, |r| r.buttons),
            hat: t.raw.is_some_and(|r| r.pov.is_some()),
        };
        // The step marker's View + Up (research = 1, game window focused, the menu closed): hidden from the game, latched like the menu's.
        let mark = menu::mark_mask(t.user.research && t.focused && !self.menu.is_open(), pads);
        self.masker.update_with(self.menu.is_open(), held, t.active, mark)
    }

    /// Writes the changes whose delay has passed.
    fn flush(&mut self, now_ms: u64) {
        let Some(keys) = self.pending.take_due(now_ms) else { return };
        let edits = menu::edits(&self.working, &keys);
        if edits.is_empty() {
            return;
        }
        match settings::write_keys(&self.path, &edits) {
            Ok(()) => {
                if std::mem::take(&mut self.write_failing) {
                    log::line("menu: the ini is written again");
                }
                for (k, v) in &edits {
                    log::line(format!("menu: {k} = {v}"));
                }
            }
            Err(e) => {
                // Kept for another try after the same delay; told once until a write succeeds.
                for k in keys {
                    self.pending.touch(k, now_ms);
                }
                if !std::mem::replace(&mut self.write_failing, true) {
                    log::line(format!("menu: cannot write {}: {e} (retrying)", self.path.display()));
                }
            }
        }
    }
}
